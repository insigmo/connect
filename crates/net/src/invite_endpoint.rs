use std::{fmt, future::Future, sync::Arc, time::Duration};

use connect_core::{
    DecodeError,
    contact_request::is_valid_name,
    identity::{DeviceRecord, InviteAddress, InviteAddressProof, ProfileId},
    invite::{Invite, InviteSecret},
};
use iroh::{
    EndpointAddr, RelayUrl,
    endpoint::{
        Builder, ConnectionError, QuicTransportConfig, RecvStream, SendStream, VarInt, presets,
    },
};
use serde::{Deserialize, Serialize};
use tokio::{
    sync::{OwnedSemaphorePermit, Semaphore},
    time::timeout,
};
use zeroize::Zeroizing;

use crate::{
    BindError, CloseReason, ConnectError, FILE_ALPN, FileAsk, INVITE_ALPN, InviteKey, MEMBER_ALPN,
    MessageError, PeerAddress, ReceivedLink, Relays,
    connection::{
        CLOSE_DONE, CLOSE_REFUSED, RECEIVE_WINDOW, read_frame, read_part, write_frame, write_part,
    },
    endpoint::relay_only,
    key,
    quantum::PostQuantumOnly,
};

/// Most relays named in an [`Introduction`].
pub const MAX_INTRODUCTION_RELAYS: usize = 4;

/// Strangers that may be connected at the same time.
const MAX_STRANGERS: usize = 32;

const MAX_RELAY_URL_LEN: usize = 255;
const MAX_REQUEST_LEN: usize = 512;
/// Above a device record and the largest allowed list of relays.
const MAX_INTRODUCTION_LEN: usize = 1536;

/// Unread data accepted from a stranger. Every message fits.
const WINDOW: u32 = 4096;

/// Why a contact request could not be made, received or answered.
///
/// A refusal is not an error: see [`Answer::Refused`].
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ContactError {
    /// The invite names a relay that this device does not use. Whoever wrote the
    /// invite may run that relay to learn the IP addresses of those who follow
    /// it, so no connection was attempted.
    #[error("the invite names a relay that this device does not use")]
    UnknownRelay,
    /// The invite was issued by this very profile.
    #[error("this is an invite of one's own")]
    OwnInvite,
    /// The name does not satisfy [`is_valid_name`].
    #[error("the name is not acceptable")]
    InvalidName,
    /// The introduction belongs to another profile than it should. On the
    /// receiving side the peer sent it; on the sending side nothing was sent.
    #[error("the introduction belongs to another profile")]
    WrongProfile,
    /// The peer's proof of its invite address is malformed or its signature does
    /// not match.
    #[error("bad proof of the invite address: {0}")]
    BadProof(#[source] DecodeError),
    /// The peer presented a valid proof for another address. It may be replaying
    /// one that it received from its owner.
    #[error("the proof belongs to another invite address")]
    WrongAddress,
    /// The peer sent something that is not a message of this protocol.
    #[error("malformed message")]
    Malformed,
    /// The connection failed, or the peer did not answer in time.
    #[error(transparent)]
    Connection(#[from] ConnectError),
}

impl From<MessageError> for ContactError {
    fn from(error: MessageError) -> Self {
        ConnectError::from(error).into()
    }
}

impl From<ConnectionError> for ContactError {
    fn from(error: ConnectionError) -> Self {
        ConnectError::from(error).into()
    }
}

/// How an approved contact reaches this device from now on.
///
/// It names the device, so it is sent only after approval.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Introduction {
    record: DeviceRecord,
    relays: Vec<RelayUrl>,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct IntroductionWire {
    record: Vec<u8>,
    relays: Vec<String>,
}

impl Introduction {
    /// `record` is the device record of this profile and `relays` are those of
    /// its ordinary [`Endpoint`](crate::Endpoint), best first. Relays beyond
    /// [`MAX_INTRODUCTION_RELAYS`] and those with a URL over 255 bytes are left
    /// out.
    #[must_use]
    pub fn new(record: DeviceRecord, mut relays: Vec<RelayUrl>) -> Self {
        relays.retain(|url| url.as_str().len() <= MAX_RELAY_URL_LEN);
        relays.truncate(MAX_INTRODUCTION_RELAYS);
        Self { record, relays }
    }

    /// The person's device record. It is genuine but not necessarily the newest
    /// one: compare it with a stored one using [`DeviceRecord::evaluate`].
    #[must_use]
    pub fn record(&self) -> &DeviceRecord {
        &self.record
    }

    /// Where to connect, using [`Endpoint::connect`](crate::Endpoint::connect).
    /// The two devices then learn each other's IP addresses.
    #[must_use]
    pub fn address(&self) -> PeerAddress {
        PeerAddress::new(self.record.node(), self.relays.clone(), Vec::new())
    }

    pub(crate) fn to_wire(&self) -> IntroductionWire {
        IntroductionWire {
            record: self.record.encode(),
            relays: self.relays.iter().map(ToString::to_string).collect(),
        }
    }

    pub(crate) fn from_wire(
        wire: &IntroductionWire,
        sender: ProfileId,
    ) -> Result<Self, ContactError> {
        let record = DeviceRecord::decode(&wire.record).map_err(ConnectError::from)?;
        if record.profile() != sender {
            return Err(ContactError::WrongProfile);
        }
        if wire.relays.len() > MAX_INTRODUCTION_RELAYS
            || wire.relays.iter().any(|url| url.len() > MAX_RELAY_URL_LEN)
        {
            return Err(ContactError::Malformed);
        }
        let relays = wire
            .relays
            .iter()
            .map(|url| url.parse().map_err(|_| ContactError::Malformed))
            .collect::<Result<_, _>>()?;
        Ok(Self { record, relays })
    }
}

/// What the issuer of an invite answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    /// The user on the other side has not decided yet. Ask again later with the
    /// same invite, even if it has expired in the meantime.
    Waiting,
    /// Both sides now know each other's device.
    Approved(Introduction),
    /// The request was refused. The reason is not given, and it may be a
    /// temporary one.
    Refused,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct RequestWire<'a> {
    pub(crate) secret: InviteSecret,
    #[serde(borrow)]
    pub(crate) proof: &'a [u8],
    pub(crate) name: &'a str,
}

#[derive(Serialize, Deserialize)]
pub(crate) enum ReplyWire {
    Waiting,
    Approved(IntroductionWire),
}

/// Where this profile meets strangers, on either side of an invite and in groups.
///
/// It has a key of its own, uses only relays and opens no socket on which a peer
/// could reach the device directly. Clones share the same endpoint. Call
/// [`close`](Self::close) before dropping the last clone.
///
/// # Protocol
///
/// The person who follows an invite makes a [`request`](Self::request), which
/// carries the secret of the invite, their name and an [`InviteAddressProof`]
/// for the key that QUIC has authenticated. The issuer
/// [`receive`](Self::receive)s it and answers "waiting", "approved" or not at
/// all, by closing the connection as refused. Nobody has to stay connected while
/// the user decides: the same request, repeated later, brings the outcome. With
/// an approval the issuer sends an [`Introduction`], and only then the other
/// side sends its own.
///
/// Members of a group who are no contacts meet here too, with another protocol; see
/// [`MemberLink`](crate::MemberLink).
///
/// # What each side learns
///
/// - From the invite alone: the issuer's profile, invite address and relay.
///   Anyone who has the address can see whether it is online.
/// - From a request the issuer learns the person's profile, name and invite
///   address. The person learns only "waiting" or "refused".
/// - After approval: each other's device and its relays, and with the first
///   ordinary connection the IP addresses.
/// - The relay operator sees both IP addresses, both invite addresses, the times
///   and sizes, and that this is a contact request, because the protocol name is
///   not hidden from it. It does not see profiles, names or secrets. A device
///   that uses the same relay for its ordinary endpoint lets the operator link
///   the invite address to the device.
#[derive(Clone)]
pub struct InviteEndpoint {
    pub(crate) inner: iroh::Endpoint,
    pub(crate) proof: InviteAddressProof,
    pub(crate) relays: Vec<RelayUrl>,
    step_limit: Duration,
    strangers: Arc<Semaphore>,
}

impl InviteEndpoint {
    /// Opens the endpoint at the address that belongs to `key` and is confirmed
    /// by `proof`.
    ///
    /// `step_limit` is the time a peer has for each step: to connect, to send its
    /// request or answer, and to confirm an approval. Choose at least a few
    /// seconds, since everything goes through a relay.
    ///
    /// # Errors
    ///
    /// Returns [`BindError`] if the proof is for another address, there is no
    /// relay or the network cannot be set up.
    pub async fn bind(
        key: InviteKey,
        proof: &InviteAddressProof,
        relays: Relays,
        step_limit: Duration,
    ) -> Result<Self, BindError> {
        Self::bind_with(key, proof, relays, step_limit, |builder| builder).await
    }

    /// `adjust` lets tests trust the certificate of a local relay.
    pub(crate) async fn bind_with(
        key: InviteKey,
        proof: &InviteAddressProof,
        relays: Relays,
        step_limit: Duration,
        adjust: impl FnOnce(Builder) -> Builder,
    ) -> Result<Self, BindError> {
        if proof.address() != key.address() {
            return Err(BindError::WrongProof);
        }
        let relay_mode = relays.into_mode();
        let relays: Vec<RelayUrl> = relay_mode.relay_map().urls();
        if relays.is_empty() {
            return Err(BindError::NoRelays);
        }
        let builder = iroh::Endpoint::builder(presets::Minimal)
            .secret_key(key.into_inner())
            .alpns(vec![
                INVITE_ALPN.to_vec(),
                MEMBER_ALPN.to_vec(),
                FILE_ALPN.to_vec(),
            ])
            .relay_mode(relay_mode)
            .hooks(PostQuantumOnly)
            .transport_config(transport_config());
        let inner = adjust(relay_only(builder))
            .bind()
            .await
            .map_err(|error| BindError::Network(Box::new(error)))?;
        Ok(Self {
            inner,
            proof: proof.clone(),
            relays,
            step_limit,
            strangers: Arc::new(Semaphore::new(MAX_STRANGERS)),
        })
    }

    /// The address to name in invites.
    #[must_use]
    pub fn address(&self) -> InviteAddress {
        self.proof.address()
    }

    /// The relay to name in invites. `None` until
    /// [`wait_for_relay`](Self::wait_for_relay) succeeds.
    #[must_use]
    pub fn relay_hint(&self) -> Option<String> {
        let address = self.inner.addr();
        address.relay_urls().next().map(ToString::to_string)
    }

    /// See [`Endpoint::network_changed`](crate::Endpoint::network_changed).
    pub async fn network_changed(&self) {
        self.inner.network_change().await;
    }

    /// Waits until strangers can reach this endpoint. Returns `false` if that did
    /// not happen within `limit`.
    pub async fn wait_for_relay(&self, limit: Duration) -> bool {
        timeout(limit, self.inner.online()).await.is_ok()
    }

    /// Asks the issuer of `invite` to become a contact, or asks again for the
    /// outcome of an earlier request.
    ///
    /// Call it only after the user has agreed to add the issuer: an issuer can
    /// approve at once, and then `introduction`, which names this device, is sent
    /// in the same call. Whether the invite has expired is not checked here,
    /// because an earlier request may still be waiting; see
    /// [`Invite::is_expired`].
    ///
    /// Only the relays given to [`bind`](Self::bind) are used, whatever the
    /// invite says.
    ///
    /// Once this returns an approval, store it. If the issuer missed
    /// `introduction` because the connection broke, the first ordinary
    /// connection delivers the same record.
    ///
    /// # Errors
    ///
    /// Returns [`ContactError`] if the request cannot be made or the issuer does
    /// not answer properly. The request can then be repeated.
    pub async fn request(
        &self,
        invite: &Invite,
        name: &str,
        introduction: &Introduction,
    ) -> Result<Answer, ContactError> {
        let own_profile = self.proof.profile();
        if invite.issuer() == own_profile {
            return Err(ContactError::OwnInvite);
        }
        if introduction.record.profile() != own_profile {
            return Err(ContactError::WrongProfile);
        }
        if !is_valid_name(name) {
            return Err(ContactError::InvalidName);
        }
        let conn = self
            .within_limit(async {
                let connecting = self.inner.connect(self.route_to(invite)?, INVITE_ALPN);
                Ok(connecting.await.map_err(ConnectError::from)?)
            })
            .await?;
        match self.exchange(&conn, invite, name, introduction).await {
            Err(ContactError::Connection(ConnectError::Closed(CloseReason::Refused))) => {
                Ok(Answer::Refused)
            }
            result => {
                conn.close(CLOSE_DONE, b"");
                result
            }
        }
    }

    /// All of this device's relays and no other: the issuer may have moved to
    /// another one since the invite was made.
    pub(crate) fn route_to(&self, invite: &Invite) -> Result<EndpointAddr, ContactError> {
        if let Some(hint) = invite.relay_hint() {
            let url: RelayUrl = hint.parse().map_err(|_| ContactError::UnknownRelay)?;
            if !self.relays.contains(&url) {
                return Err(ContactError::UnknownRelay);
            }
        }
        let addr = EndpointAddr::new(key::invite_endpoint_id(invite.address()));
        let relays = self.relays.iter().cloned();
        Ok(relays.fold(addr, EndpointAddr::with_relay_url))
    }

    async fn exchange(
        &self,
        conn: &iroh::endpoint::Connection,
        invite: &Invite,
        name: &str,
        introduction: &Introduction,
    ) -> Result<Answer, ContactError> {
        let (mut send, mut recv) = conn.open_bi().await?;
        let reply = self
            .within_limit(async {
                let request = Zeroizing::new(encode(&RequestWire {
                    secret: invite.secret().clone(),
                    proof: &self.proof.encode(),
                    name,
                })?);
                write_part(&mut send, &request).await?;
                Ok(read_part(&mut recv, MAX_INTRODUCTION_LEN).await?)
            })
            .await?;
        let peer = match decode(&reply)? {
            ReplyWire::Waiting => return Ok(Answer::Waiting),
            ReplyWire::Approved(wire) => Introduction::from_wire(&wire, invite.issuer())?,
        };
        // The approval is valid even if the issuer does not hear the rest.
        let _ = self
            .within_limit(async {
                write_frame(&mut send, &encode(&introduction.to_wire())?).await?;
                conn.closed().await;
                Ok(())
            })
            .await;
        Ok(Answer::Approved(peer))
    }

    /// Waits for the next stranger. Returns `None` once the endpoint is closed.
    ///
    /// Finish each one with [`IncomingRequest::meet`] in its own task, so that a
    /// slow peer does not hold up the others. While 32 of them are unfinished,
    /// this method waits and further attempts stay in a bounded queue. It can be
    /// cancelled without losing a connection.
    pub async fn receive(&self) -> Option<IncomingRequest> {
        let permit = self.strangers.clone().acquire_owned().await.ok()?;
        let inner = self.inner.accept().await?;
        Some(IncomingRequest {
            inner,
            endpoint: self.clone(),
            permit,
        })
    }

    /// Closes all connections, tells the peers, and stops the endpoint. Takes a
    /// few seconds at most when a peer does not respond.
    pub async fn close(&self) {
        self.inner.close().await;
    }

    pub(crate) async fn within_limit<T>(
        &self,
        step: impl Future<Output = Result<T, ContactError>>,
    ) -> Result<T, ContactError> {
        timeout(self.step_limit, step)
            .await
            .unwrap_or(Err(ConnectError::Timeout.into()))
    }
}

impl fmt::Debug for InviteEndpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("InviteEndpoint")
            .field("address", &self.address())
            .finish_non_exhaustive()
    }
}

/// A stranger whose request has not been read yet. Dropping it refuses the
/// connection.
pub struct IncomingRequest {
    inner: iroh::endpoint::Incoming,
    endpoint: InviteEndpoint,
    permit: OwnedSemaphorePermit,
}

/// What a stranger wants.
#[derive(Debug)]
pub enum Stranger {
    /// To become a contact.
    Request(ReceivedRequest),
    /// To talk about a group.
    Member(ReceivedLink),
    /// The file of a code.
    File(FileAsk),
}

impl IncomingRequest {
    /// Finds out what the stranger wants, and checks that their profile confirms the
    /// address they come from. They have been told nothing yet.
    ///
    /// # Errors
    ///
    /// Returns [`ContactError`] if the peer does not send anything proper in time. It
    /// then sees the same refusal as for a wrong secret.
    pub async fn meet(self) -> Result<Stranger, ContactError> {
        let endpoint = self.endpoint;
        let conn = endpoint
            .within_limit(async { Ok(self.inner.accept()?.await.map_err(ConnectError::from)?) })
            .await?;
        if conn.alpn() == MEMBER_ALPN {
            let reading = ReceivedLink::read(conn.clone(), endpoint.clone(), self.permit);
            let result = endpoint.within_limit(reading).await;
            if result.is_err() {
                conn.close(CLOSE_REFUSED, b"");
            }
            return result.map(Stranger::Member);
        }
        if conn.alpn() == FILE_ALPN {
            let reading = FileAsk::read(conn.clone(), endpoint.clone(), self.permit);
            let result = endpoint.within_limit(reading).await;
            if result.is_err() {
                conn.close(CLOSE_REFUSED, b"");
            }
            return result.map(Stranger::File);
        }
        let request = Self::read_request(conn, endpoint, self.permit).await;
        request.map(Stranger::Request)
    }

    async fn read_request(
        conn: iroh::endpoint::Connection,
        endpoint: InviteEndpoint,
        permit: OwnedSemaphorePermit,
    ) -> Result<ReceivedRequest, ContactError> {
        let result = endpoint
            .within_limit(async {
                let (send, mut recv) = conn.accept_bi().await?;
                let bytes = Zeroizing::new(read_part(&mut recv, MAX_REQUEST_LEN).await?);
                let request: RequestWire = decode(&bytes)?;
                let proof =
                    InviteAddressProof::decode(request.proof).map_err(ContactError::BadProof)?;
                if proof.address().as_bytes() != conn.remote_id().as_bytes() {
                    return Err(ContactError::WrongAddress);
                }
                if !is_valid_name(request.name) {
                    return Err(ContactError::InvalidName);
                }
                let name = request.name.to_owned();
                Ok((send, recv, proof.profile(), name, request.secret))
            })
            .await;
        match result {
            Ok((send, recv, profile, name, secret)) => Ok(ReceivedRequest {
                conn,
                send,
                recv,
                profile,
                name,
                secret,
                endpoint,
                _permit: permit,
            }),
            Err(error) => {
                conn.close(CLOSE_REFUSED, b"");
                Err(error)
            }
        }
    }
}

impl fmt::Debug for IncomingRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IncomingRequest").finish_non_exhaustive()
    }
}

/// A request whose sender is authenticated but not known.
///
/// Pass it to
/// [`ContactRequests::receive`](connect_core::contact_request::ContactRequests::receive),
/// store the result, and answer at once with [`refuse`](Self::refuse),
/// [`wait`](Self::wait) or [`approve`](Self::approve). Do not keep it while the
/// user decides. If it is dropped, the peer sees a failure and may try again.
pub struct ReceivedRequest {
    conn: iroh::endpoint::Connection,
    send: SendStream,
    recv: RecvStream,
    profile: ProfileId,
    name: String,
    secret: InviteSecret,
    endpoint: InviteEndpoint,
    _permit: OwnedSemaphorePermit,
}

impl ReceivedRequest {
    /// Who is asking. Proven, because the profile confirmed the peer's address.
    #[must_use]
    pub fn profile(&self) -> ProfileId {
        self.profile
    }

    /// What the person calls themselves. Not proven by anything.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The secret that was presented.
    #[must_use]
    pub fn secret(&self) -> &InviteSecret {
        &self.secret
    }

    /// Refuses the request. The peer cannot tell the reason: use this for a wrong
    /// secret, a used-up invite and the user's own refusal alike.
    pub fn refuse(self) {
        self.conn.close(CLOSE_REFUSED, b"");
    }

    /// Tells the peer that the user has not decided yet, and waits until the peer
    /// has received that or its time is up.
    pub async fn wait(mut self) {
        // If this fails, the peer asks again. There is nothing else to do.
        let _ = self
            .endpoint
            .within_limit(async {
                write_frame(&mut self.send, &encode(&ReplyWire::Waiting)?).await?;
                self.conn.closed().await;
                Ok(())
            })
            .await;
    }

    /// Tells the peer that the user approved the request, and returns the peer's
    /// introduction. Call it only after the user's decision: `introduction` names
    /// this device.
    ///
    /// # Errors
    ///
    /// Returns [`ContactError`] if `introduction` belongs to another profile than
    /// this endpoint, or if the peer does not send its own properly. In the second
    /// case the peer may already know this device. The approval stays valid: the
    /// peer asks again or connects to the device, and its record comes then.
    pub async fn approve(
        mut self,
        introduction: &Introduction,
    ) -> Result<Introduction, ContactError> {
        if introduction.record.profile() != self.endpoint.proof.profile() {
            return Err(ContactError::WrongProfile);
        }
        let peer = self
            .endpoint
            .within_limit(async {
                let reply = encode(&ReplyWire::Approved(introduction.to_wire()))?;
                write_frame(&mut self.send, &reply).await?;
                let bytes = read_frame(&mut self.recv, MAX_INTRODUCTION_LEN).await?;
                Introduction::from_wire(&decode(&bytes)?, self.profile)
            })
            .await?;
        self.conn.close(CLOSE_DONE, b"");
        Ok(peer)
    }
}

impl fmt::Debug for ReceivedRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ReceivedRequest")
            .field("profile", &self.profile)
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

pub(crate) fn encode(message: &impl Serialize) -> Result<Vec<u8>, ContactError> {
    postcard::to_stdvec(message).map_err(|_| ContactError::Malformed)
}

pub(crate) fn decode<'a, T: Deserialize<'a>>(bytes: &'a [u8]) -> Result<T, ContactError> {
    match postcard::take_from_bytes(bytes) {
        Ok((message, [])) => Ok(message),
        _ => Err(ContactError::Malformed),
    }
}

/// One small stream and nothing else. More is allowed only after somebody was let in, see
/// [`MemberLink`](crate::MemberLink).
pub(crate) fn transport_config() -> QuicTransportConfig {
    QuicTransportConfig::builder()
        .max_concurrent_bidi_streams(VarInt::from_u32(1))
        .max_concurrent_uni_streams(VarInt::from_u32(0))
        .receive_window(VarInt::from_u32(WINDOW))
        // What this device sends is its own decision.
        .send_window(u64::from(RECEIVE_WINDOW))
        .datagram_receive_buffer_size(None)
        .build()
}
