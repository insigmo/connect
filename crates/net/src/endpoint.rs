use std::{fmt, net::SocketAddr, sync::Arc, time::Duration};

use connect_core::{
    DecodeError,
    identity::{DeviceRecord, NodeId, ProfileId, ProfileKey},
    quantum::{End, QuantumId, QuantumKey, QuantumProof},
};
use iroh::{
    RelayMode, RelayUrl,
    endpoint::{
        Builder, ConnectError as IrohConnectError, ConnectOptions, ConnectingError,
        ConnectionError, PortmapperConfig, QuicTransportConfig, RecvStream, SendStream, VarInt,
        presets,
    },
};
use tokio::{
    sync::{OwnedSemaphorePermit, Semaphore},
    time::{Instant, timeout, timeout_at},
};

use crate::{
    ALPN, CloseReason, Connection, DeviceKey, MessageError, PROVEN_ALPN, PeerAddress,
    connection::{self, CLOSE_REFUSED, read_frame, read_part, write_frame, write_part},
    key,
    media::{CallAwareFactory, Shared},
    quantum::PostQuantumOnly,
    relay::{Refusals, RelayState, knock, watched_check},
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

/// Tells the app in a local network from other programs that use iroh.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub(crate) const LOCAL_SERVICE: &str = "connect-p2p";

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
    pub(crate) fn into_mode(self) -> RelayMode {
        match self {
            Self::None => RelayMode::Disabled,
            Self::Urls(urls) => RelayMode::custom(urls),
            Self::PublicForDevelopment => RelayMode::Default,
        }
    }
}

/// Without IP transports iroh opens no UDP socket, and it neither looks for this
/// device's IP addresses nor has any to offer to a peer.
pub(crate) fn relay_only(builder: Builder) -> Builder {
    builder
        .clear_ip_transports()
        .portmapper_config(PortmapperConfig::Disabled)
}

/// What every endpoint at the address of a device has in common, and its relays.
/// Protocols and the transport are up to the caller.
pub(crate) fn builder(
    key: DeviceKey,
    config: Config,
    refusals: &Arc<Refusals>,
) -> Result<(Builder, Vec<RelayUrl>), BindError> {
    let relay_mode = config.relays.into_mode();
    let relays: Vec<RelayUrl> = relay_mode.relay_map().urls();
    let mut builder = iroh::Endpoint::builder(presets::Minimal)
        .secret_key(key.into_inner())
        .relay_mode(relay_mode)
        .hooks(PostQuantumOnly)
        .ca_tls_config(watched_check(refusals));
    // Never where the address is to be hidden, and not for a test on one computer.
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    if config.local_discovery
        && config.paths == Paths::DirectOrRelay
        && (config.bind.is_empty() || !config.bind.iter().all(|addr| addr.ip().is_loopback()))
    {
        builder = builder.address_lookup(
            iroh_mdns_address_lookup::MdnsAddressLookup::builder().service_name(LOCAL_SERVICE),
        );
    }
    if config.paths == Paths::RelayOnly {
        if relays.is_empty() {
            return Err(BindError::NoRelays);
        }
        builder = relay_only(builder);
    } else if !config.bind.is_empty() {
        if config.bind.iter().all(|addr| addr.ip().is_loopback()) {
            builder = builder.portmapper_config(PortmapperConfig::Disabled);
        }
        builder = builder.clear_ip_transports();
        for addr in config.bind {
            builder = builder
                .bind_addr(addr)
                .map_err(|error| BindError::Network(Box::new(error)))?;
        }
    }
    Ok((builder, relays))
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

impl From<ConnectingError> for ConnectError {
    fn from(error: ConnectingError) -> Self {
        match error {
            ConnectingError::ConnectionError { source, .. } => source.into(),
            // By the only hook there is, `PostQuantumOnly`.
            ConnectingError::LocallyRejected { .. } => Self::NotPostQuantum,
            other => Self::Unreachable(Box::new(other)),
        }
    }
}

impl From<IrohConnectError> for ConnectError {
    fn from(error: IrohConnectError) -> Self {
        match error {
            IrohConnectError::Connecting { source, .. } => source.into(),
            IrohConnectError::Connection { source, .. } => source.into(),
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
    pub(crate) inner: iroh::Endpoint,
    node: NodeId,
    credentials: Arc<Credentials>,
    relays: Arc<[RelayUrl]>,
    refusals: Arc<Refusals>,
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
        Self::bind_with(key, profile, record, config, |builder| builder).await
    }

    /// `adjust` lets tests trust the certificate of a local relay.
    pub(crate) async fn bind_with(
        key: DeviceKey,
        profile: &ProfileKey,
        record: &DeviceRecord,
        config: Config,
        adjust: impl FnOnce(Builder) -> Builder,
    ) -> Result<Self, BindError> {
        let node = key.node_id();
        if record.node() != node || record.profile() != profile.public() {
            return Err(BindError::WrongRecord);
        }
        let connect_timeout = config.connect_timeout;
        let refusals = Arc::new(Refusals::default());
        let (builder, relays) = builder(key, config, &refusals)?;
        let builder = builder
            .alpns(protocols())
            .transport_config(transport_config(&Arc::default()));
        let inner = adjust(builder)
            .bind()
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
            relays: relays.into(),
            refusals,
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
        !self.relays.is_empty() && timeout(limit, self.inner.online()).await.is_ok()
    }

    /// To be called when the device may have another network or other addresses.
    /// Computers notice that by themselves, Android tells only its apps. A call
    /// without a change does no harm.
    pub async fn network_changed(&self) {
        self.inner.network_change().await;
    }

    /// What is known about the relays now. Useful after
    /// [`wait_for_relay`](Self::wait_for_relay) failed, to tell the user why.
    #[must_use]
    pub fn relay_state(&self) -> RelayState {
        if self.relays.is_empty() {
            RelayState::NotConfigured
        } else if self.inner.addr().relay_urls().next().is_some() {
            RelayState::Connected
        } else {
            self.refusals.state()
        }
    }

    /// Like [`relay_state`](Self::relay_state), but looks closer if no relay has
    /// answered: it connects to one of them to see its certificate and hangs up
    /// without sending anything. This takes up to 5 seconds.
    ///
    /// Call it once after [`wait_for_relay`](Self::wait_for_relay) failed, not in
    /// a loop. It never makes a relay usable.
    pub async fn diagnose_relay(&self) -> RelayState {
        let state = self.relay_state();
        let (RelayState::NoAnswer, Some(relay)) = (state, self.relays.first()) else {
            return state;
        };
        // The check of certificates in it reports to `refusals`.
        knock(relay, self.inner.tls_config().clone()).await;
        self.relay_state()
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
        let options = ConnectOptions::new().with_transport_config(transport_config(&media));
        let options = options.with_additional_alpns(vec![ALPN.to_vec()]);
        let connecting = async {
            let connecting = self
                .inner
                .connect_with_opts(address.to_iroh(), PROVEN_ALPN, options);
            Ok::<_, IrohConnectError>(connecting.await?.await?)
        };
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
        let inner = self.inner.accept().await?;
        Some(Incoming {
            inner,
            endpoint: self.clone(),
            _permit: permit,
        })
    }

    /// Closes all connections, tells the peers, and stops the endpoint. Takes a
    /// few seconds at most when a peer does not respond.
    pub async fn close(&self) {
        self.inner.close().await;
    }

    async fn authenticate(
        &self,
        conn: iroh::endpoint::Connection,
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
    inner: iroh::endpoint::Incoming,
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
        let config = (self.endpoint.inner)
            .create_server_config_builder(protocols())
            .set_transport_config(transport_config(&media))
            .build();
        let accepting = self.inner.accept_with(Arc::new(config))?;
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

/// The protocols this device accepts, the preferred one first.
pub(crate) fn protocols() -> Vec<Vec<u8>> {
    vec![PROVEN_ALPN.to_vec(), ALPN.to_vec()]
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
    conn: &iroh::endpoint::Connection,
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
fn channel_binding(conn: &iroh::endpoint::Connection) -> Result<[u8; 32], ConnectError> {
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
    conn: &iroh::endpoint::Connection,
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

fn check_record(
    conn: &iroh::endpoint::Connection,
    bytes: &[u8],
) -> Result<DeviceRecord, ConnectError> {
    let record = DeviceRecord::decode(bytes)?;
    if key::node_id(conn.remote_id()) == Some(record.node()) {
        Ok(record)
    } else {
        Err(ConnectError::WrongNode)
    }
}

/// Limits what a peer can make this device hold in memory. Message streams are
/// allowed only after authentication, see [`Connection::new`].
///
/// Each connection has its own configuration, because `media` belongs to it.
fn transport_config(media: &Arc<Shared>) -> QuicTransportConfig {
    QuicTransportConfig::builder()
        .congestion_controller_factory(Arc::new(CallAwareFactory(media.clone())))
        .max_concurrent_bidi_streams(VarInt::from_u32(1))
        .max_concurrent_uni_streams(VarInt::from_u32(0))
        .receive_window(VarInt::from_u32(connection::RECEIVE_WINDOW))
        .send_window(u64::from(connection::RECEIVE_WINDOW))
        .datagram_receive_buffer_size(Some(connection::DATAGRAM_BUFFER))
        .datagram_send_buffer_size(connection::DATAGRAM_BUFFER)
        .build()
}
