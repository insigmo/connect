use std::{fmt, net::SocketAddr, sync::Arc, time::Duration};

use connect_core::{
    DecodeError,
    identity::{DeviceRecord, NodeId, ProfileId, ProfileKey},
    quantum::{End, QuantumId, QuantumKey, QuantumProof},
};
use knocknock::{
    DialError, PeerConnection, PeerEndpoint, Reach, RelayState,
    iroh::{
        RelayMode, RelayUrl,
        endpoint::{ConnectionError, Incoming as QuicIncoming, RecvStream, SendStream},
        tls::CaTlsConfig,
    },
};
use tokio::{
    sync::{OwnedSemaphorePermit, Semaphore},
    time::{Instant, timeout_at},
};

use crate::{
    CloseReason, Connection, DeviceKey, MessageError, PROVEN_ALPN, PeerAddress,
    connection::{CLOSE_REFUSED, read_frame, read_part, write_frame, write_part},
    key,
    media::Shared,
    transport,
};

/// Incoming connections that may be in the handshake at the same time.
const MAX_PENDING_HANDSHAKES: usize = 64;

/// Above the size of any device record of the format this crate speaks.
const MAX_RECORD_LEN: usize = 256;

/// Above the size of any proof of an ML-DSA-65 key: a key of 1952 bytes, a
/// signature of 3309 and their lengths.
const MAX_PROOF_LEN: usize = 5300;

/// What the two ends of a connection derive their shared secret for proofs with.
pub(crate) const PROOF_LABEL: &[u8] = b"connect/quantum-proof";

/// Which relay servers to use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Relays {
    /// No relay. Only devices that can reach each other directly will connect.
    None,
    /// These relay servers.
    Urls(Vec<RelayUrl>),
    /// The public servers run by the authors of iroh, for **development only**.
    /// They limit traffic, promise no availability, and their operator sees the
    /// IP addresses of users.
    PublicForDevelopment,
}

impl Relays {
    /// Each once.
    pub(crate) fn into_urls(self) -> Vec<RelayUrl> {
        let mode = match self {
            Self::None => RelayMode::Disabled,
            Self::Urls(urls) => RelayMode::custom(urls),
            Self::PublicForDevelopment => RelayMode::Default,
        };
        mode.relay_map().urls()
    }
}

/// How an endpoint at the address of a device is reached.
pub(crate) fn reach(config: Config) -> Result<Reach, BindError> {
    let mut reach = Reach::new(config.relays.into_urls());
    reach.paths = match config.paths {
        Paths::DirectOrRelay => knocknock::Paths::DirectOrRelay,
        Paths::RelayOnly if reach.relays.is_empty() => return Err(BindError::NoRelays),
        Paths::RelayOnly => knocknock::Paths::RelayOnly,
    };
    reach.bind = config.bind;
    // Ignored where the address is to be hidden, and for a test on one computer.
    if config.local_discovery && cfg!(not(any(target_os = "android", target_os = "ios"))) {
        reach.local_discovery = Some(transport::LOCAL_SERVICE);
    }
    Ok(reach)
}

/// Which paths a connection may take.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Paths {
    /// Direct when possible, otherwise through a relay. The peer learns this
    /// device's IP addresses.
    DirectOrRelay,
    /// Only through a relay. The peer does not learn an IP address.
    RelayOnly,
}

/// Settings of an [`Endpoint`].
#[derive(Debug, Clone)]
pub struct Config {
    /// Which relay servers to use.
    pub relays: Relays,
    /// Which paths a connection may take.
    pub paths: Paths,
    /// Local addresses to listen on, at most one IPv4 and one IPv6. Empty means
    /// every network interface. If all are loopback addresses, the router is not
    /// asked for a port mapping.
    pub bind: Vec<SocketAddr>,
    /// Time limit for one connection attempt in either direction, including the
    /// exchange of device records.
    pub connect_timeout: Duration,
    /// Whether to look for devices in the local network and to be found there,
    /// by multicast DNS. Everyone in that network then sees the id of this
    /// device. Only computers can, and only with [`Paths::DirectOrRelay`].
    pub local_discovery: bool,
}

impl Config {
    /// Every network interface, direct or relayed paths, 15 seconds to connect.
    #[must_use]
    pub fn new(relays: Relays) -> Self {
        Self {
            relays,
            paths: Paths::DirectOrRelay,
            bind: Vec::new(),
            connect_timeout: Duration::from_secs(15),
            local_discovery: false,
        }
    }
}

/// Why an [`Endpoint`] could not start.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum BindError {
    /// The device record names another device than the key does, or another
    /// profile.
    #[error("the device record was issued for another device")]
    WrongRecord,
    /// The invite address proof names another address than the key does.
    #[error("the proof was issued for another invite address")]
    WrongProof,
    /// [`Paths::RelayOnly`] or an invite endpoint was combined with no relays.
    #[error("relay-only paths need at least one relay")]
    NoRelays,
    /// The network could not be set up, for example because a port is taken.
    #[error("cannot open the network endpoint: {0}")]
    Network(#[source] Box<dyn std::error::Error + Send + Sync>),
}

/// Why no authenticated connection was made.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ConnectError {
    /// The attempt took longer than [`Config::connect_timeout`].
    #[error("the device did not answer in time")]
    Timeout,
    /// No attempt could be made, for example because no address is known.
    #[error("cannot reach the device: {0}")]
    Unreachable(#[source] Box<dyn std::error::Error + Send + Sync>),
    /// The connection ended before both sides were authenticated.
    #[error("connection ended during the handshake: {0}")]
    Closed(#[source] CloseReason),
    /// The peer sent an oversized or incomplete handshake message.
    #[error("bad handshake message: {0}")]
    BadMessage(#[source] MessageError),
    /// The peer's device record is malformed or its signature does not match.
    #[error("bad device record: {0}")]
    BadRecord(#[from] DecodeError),
    /// The peer presented a valid record of another device. It may be replaying
    /// a record that it received from its owner.
    #[error("the device record belongs to another device")]
    WrongNode,
    /// The peer asked for keys that a quantum computer could recover later. This app
    /// never does, so the peer is another program.
    #[error("the peer does not protect the connection against quantum computers")]
    NotPostQuantum,
    /// The peer's proof of the key that a quantum computer cannot forge is
    /// malformed, or was not made for this connection.
    #[error("the peer did not prove its second key")]
    BadProof,
}

impl From<MessageError> for ConnectError {
    fn from(error: MessageError) -> Self {
        match error {
            MessageError::Closed(reason) => reason.into(),
            other => Self::BadMessage(other),
        }
    }
}

impl From<CloseReason> for ConnectError {
    fn from(reason: CloseReason) -> Self {
        match reason {
            CloseReason::TimedOut => Self::Timeout,
            other => Self::Closed(other),
        }
    }
}

impl From<ConnectionError> for ConnectError {
    fn from(error: ConnectionError) -> Self {
        CloseReason::from(error).into()
    }
}

impl From<DialError> for ConnectError {
    fn from(error: DialError) -> Self {
        match error {
            DialError::NotPostQuantum => Self::NotPostQuantum,
            DialError::Lost(reason) => reason.into(),
            DialError::Unreachable(reason) => Self::Unreachable(reason),
            other => Self::Unreachable(Box::new(other)),
        }
    }
}

/// This device on the network. Clones share the same endpoint.
///
/// Call [`close`](Self::close) before dropping the last clone. Otherwise peers
/// notice only after a timeout that the device is gone.
#[derive(Clone)]
pub struct Endpoint {
    pub(crate) inner: PeerEndpoint,
    node: NodeId,
    credentials: Arc<Credentials>,
    pub(crate) connect_timeout: Duration,
    handshakes: Arc<Semaphore>,
}

impl Endpoint {
    /// Opens the network endpoint of the device that owns `key`, for the owner of
    /// `profile`.
    ///
    /// `record` is shown to every peer that completes the encrypted handshake,
    /// with a signature of the second key of `profile`.
    ///
    /// # Errors
    ///
    /// Returns [`BindError`] if the record is for another device or profile, the
    /// settings contradict each other or the network cannot be set up.
    pub async fn bind(
        key: DeviceKey,
        profile: &ProfileKey,
        record: &DeviceRecord,
        config: Config,
    ) -> Result<Self, BindError> {
        Self::bind_with(key, profile, record, config, None).await
    }

    /// `trusted` lets tests trust the certificate of a local relay.
    pub(crate) async fn bind_with(
        key: DeviceKey,
        profile: &ProfileKey,
        record: &DeviceRecord,
        config: Config,
        trusted: Option<CaTlsConfig>,
    ) -> Result<Self, BindError> {
        let node = key.node_id();
        if record.node() != node || record.profile() != profile.public() {
            return Err(BindError::WrongRecord);
        }
        let connect_timeout = config.connect_timeout;
        let mut reach = reach(config)?;
        reach.relay_certificates = trusted;
        let quic = transport::with_call(&Arc::default());
        let inner = PeerEndpoint::bind(&transport::DEVICE, key.into_inner(), reach, Some(quic))
            .await
            .map_err(|error| BindError::Network(Box::new(error)))?;

        Ok(Self {
            inner,
            node,
            credentials: Arc::new(Credentials {
                record: record.encode(),
                profile: profile.public(),
                quantum: profile.quantum(),
            }),
            connect_timeout,
            handshakes: Arc::new(Semaphore::new(MAX_PENDING_HANDSHAKES)),
        })
    }

    /// This device's id.
    #[must_use]
    pub fn node_id(&self) -> NodeId {
        self.node
    }

    /// Where this device can be reached now. It changes with the network, and it
    /// names no relay until [`wait_for_relay`](Self::wait_for_relay) succeeds.
    #[must_use]
    pub fn address(&self) -> PeerAddress {
        PeerAddress::from_iroh(self.node, &self.inner.addr())
    }

    /// Waits until the device can be reached through a relay. Returns `false` if
    /// that did not happen within `limit`, and at once if no relays are set.
    pub async fn wait_for_relay(&self, limit: Duration) -> bool {
        self.inner.wait_for_relay(limit).await
    }

    /// To be called when the device may have another network or other addresses.
    /// Computers notice that by themselves, Android tells only its apps. A call
    /// without a change does no harm.
    pub async fn network_changed(&self) {
        self.inner.network_changed().await;
    }

    /// What is known about the relays now. Useful after
    /// [`wait_for_relay`](Self::wait_for_relay) failed, to tell the user why.
    #[must_use]
    pub fn relay_state(&self) -> RelayState {
        self.inner.relay_state()
    }

    /// Like [`relay_state`](Self::relay_state), but looks closer if no relay has
    /// answered: it connects to one of them to see its certificate and hangs up
    /// without sending anything. This takes up to 5 seconds.
    ///
    /// Call it once after [`wait_for_relay`](Self::wait_for_relay) failed, not in
    /// a loop. It never makes a relay usable.
    pub async fn diagnose_relay(&self) -> RelayState {
        self.inner.diagnose_relay().await
    }

    /// Connects to a device and exchanges device records with it.
    ///
    /// Success proves the peer's device and profile, not that the profile is a
    /// known contact. That decision is the caller's; see the crate
    /// documentation.
    ///
    /// # Errors
    ///
    /// Returns [`ConnectError`] if the device cannot be reached in time or does
    /// not present a valid record of its own.
    pub async fn connect(&self, address: &PeerAddress) -> Result<Connection, ConnectError> {
        let deadline = Instant::now() + self.connect_timeout;
        let media = Arc::default();
        let connecting = self.inner.connect_with(
            address.to_iroh(),
            transport::DEVICE.alpns,
            Some(transport::with_call(&media)),
        );
        let conn = timeout_at(deadline, connecting)
            .await
            .map_err(|_| ConnectError::Timeout)??;
        self.authenticate(conn, media, deadline, End::Dialer).await
    }

    /// Waits for the next incoming connection. Returns `None` once the endpoint
    /// is closed.
    ///
    /// Finish each one with [`Incoming::accept`] in its own task, so that a slow
    /// peer does not hold up the others. While 64 of them are unfinished, this
    /// method waits and further attempts stay in a bounded queue. It can be
    /// cancelled without losing a connection.
    pub async fn accept(&self) -> Option<Incoming> {
        let permit = self.handshakes.clone().acquire_owned().await.ok()?;
        let inner = self.inner.accept_incoming().await?;
        Some(Incoming {
            inner,
            endpoint: self.clone(),
            _permit: permit,
        })
    }

    /// Closes all connections, tells the peers, and stops the endpoint. Takes a
    /// few seconds at most when a peer does not respond.
    pub async fn close(&self) {
        self.inner.clone().close().await;
    }

    async fn authenticate(
        &self,
        conn: PeerConnection,
        media: Arc<Shared>,
        deadline: Instant,
        end: End,
    ) -> Result<Connection, ConnectError> {
        let result = timeout_at(deadline, exchange_records(&conn, &self.credentials, end))
            .await
            .unwrap_or(Err(ConnectError::Timeout));
        match result {
            Ok((record, proven)) => Ok(Connection::new(conn, record, proven, media)),
            Err(error) => {
                conn.close(CLOSE_REFUSED, b"");
                Err(error)
            }
        }
    }
}

impl fmt::Debug for Endpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Endpoint")
            .field("node", &self.node)
            .finish_non_exhaustive()
    }
}

/// An incoming connection whose sender is not known yet. Dropping it refuses the
/// connection.
pub struct Incoming {
    inner: QuicIncoming,
    endpoint: Endpoint,
    _permit: OwnedSemaphorePermit,
}

impl Incoming {
    /// Completes the handshake and exchanges device records.
    ///
    /// The peer's record is checked before this device's own record is sent.
    /// Success proves the peer's device and profile, not that the profile is a
    /// known contact. That decision is the caller's; see the crate
    /// documentation.
    ///
    /// # Errors
    ///
    /// Returns [`ConnectError`] if the peer does not present a valid record of
    /// its own in time.
    pub async fn accept(self) -> Result<Connection, ConnectError> {
        let deadline = Instant::now() + self.endpoint.connect_timeout;
        let media = Arc::default();
        let accepting = self
            .endpoint
            .inner
            .finish_accept_with(self.inner, Some(transport::with_call(&media)));
        let conn = timeout_at(deadline, accepting)
            .await
            .map_err(|_| ConnectError::Timeout)??;
        self.endpoint
            .authenticate(conn, media, deadline, End::Listener)
            .await
    }
}

impl fmt::Debug for Incoming {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Incoming").finish_non_exhaustive()
    }
}

/// What a device shows to a peer.
struct Credentials {
    /// The encoded device record.
    record: Vec<u8>,
    profile: ProfileId,
    quantum: QuantumKey,
}

/// The dialer opens a stream and sends its record. The listener checks it and
/// answers with its own on the same stream. With [`PROVEN_ALPN`] each record is
/// followed by a proof of the second key.
async fn exchange_records(
    conn: &PeerConnection,
    own: &Arc<Credentials>,
    end: End,
) -> Result<(DeviceRecord, Option<QuantumId>), ConnectError> {
    let binding = (conn.alpn() == PROVEN_ALPN)
        .then(|| channel_binding(conn))
        .transpose()?;
    let proof = match binding {
        Some(binding) => {
            let own = own.clone();
            let proof = aside(move || own.quantum.prove(own.profile, end, &binding)).await?;
            Some(postcard::to_stdvec(&proof).map_err(|_| ConnectError::BadProof)?)
        }
        None => None,
    };
    match end {
        End::Dialer => {
            let (mut send, mut recv) = conn.open_bi().await?;
            write_credentials(&mut send, &own.record, proof.as_deref()).await?;
            read_credentials(conn, &mut recv, binding, end.other()).await
        }
        End::Listener => {
            let (mut send, mut recv) = conn.accept_bi().await?;
            let peer = read_credentials(conn, &mut recv, binding, end.other()).await?;
            write_credentials(&mut send, &own.record, proof.as_deref()).await?;
            Ok(peer)
        }
    }
}

/// Does a piece of work on a thread of its own. A signature of the second key
/// takes long enough to hold up the packets of every other connection, and with
/// them the search for a direct path.
async fn aside<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, ConnectError> {
    let done = tokio::task::spawn_blocking(work).await;
    // It ends early only when the runtime shuts down.
    done.map_err(|_| ConnectError::BadProof)
}

/// A secret that only the two ends of this connection have.
fn channel_binding(conn: &PeerConnection) -> Result<[u8; 32], ConnectError> {
    let mut binding = [0; 32];
    conn.export_keying_material(&mut binding, PROOF_LABEL, b"")
        .map_err(|_| ConnectError::BadProof)?;
    Ok(binding)
}

async fn write_credentials(
    send: &mut SendStream,
    record: &[u8],
    proof: Option<&[u8]>,
) -> Result<(), MessageError> {
    match proof {
        Some(proof) => {
            write_part(send, record).await?;
            write_frame(send, proof).await
        }
        None => write_frame(send, record).await,
    }
}

/// Reads the record of the peer, which is at the end `peer` of the connection,
/// and its proof if there is a `binding` for one.
async fn read_credentials(
    conn: &PeerConnection,
    recv: &mut RecvStream,
    binding: Option<[u8; 32]>,
    peer: End,
) -> Result<(DeviceRecord, Option<QuantumId>), ConnectError> {
    let Some(binding) = binding else {
        let record = check_record(conn, &read_frame(recv, MAX_RECORD_LEN).await?)?;
        return Ok((record, None));
    };
    let record = check_record(conn, &read_part(recv, MAX_RECORD_LEN).await?)?;
    let bytes = read_frame(recv, MAX_PROOF_LEN).await?;
    let proof: QuantumProof = postcard::from_bytes(&bytes).map_err(|_| ConnectError::BadProof)?;
    let profile = record.profile();
    let proven = aside(move || proof.verify(profile, peer, &binding))
        .await?
        .ok_or(ConnectError::BadProof)?;
    Ok((record, Some(proven)))
}

fn check_record(conn: &PeerConnection, bytes: &[u8]) -> Result<DeviceRecord, ConnectError> {
    let record = DeviceRecord::decode(bytes)?;
    if key::node_id(conn.peer()) == Some(record.node()) {
        Ok(record)
    } else {
        Err(ConnectError::WrongNode)
    }
}
