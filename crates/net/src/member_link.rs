use std::fmt;

use connect_core::identity::{InviteAddress, InviteAddressProof, ProfileId};
use iroh::{
    EndpointAddr, RelayUrl,
    endpoint::{ConnectError as IrohConnectError, ConnectOptions, SendStream, VarInt},
};
use serde::{Deserialize, Serialize};
use tokio::sync::OwnedSemaphorePermit;

use crate::{
    CloseReason, ConnectError, ContactError, InviteEndpoint, MAX_MESSAGE_LEN, MEMBER_ALPN,
    MessageError,
    connection::{
        CLOSE_DONE, CLOSE_REFUSED, MAX_MESSAGE_STREAMS, RECEIVE_WINDOW, read_frame, write_frame,
    },
    invite_endpoint::{decode, encode, transport_config},
    key,
};

/// Longest greeting of a [`MemberLink`], in bytes.
pub const MAX_GREETING_LEN: usize = 2048;
/// A greeting with the proof of the address.
const MAX_OPENING_LEN: usize = MAX_GREETING_LEN + 256;

#[derive(Serialize, Deserialize)]
pub(crate) struct OpeningWire<'a> {
    #[serde(borrow)]
    pub(crate) proof: &'a [u8],
    pub(crate) greeting: &'a [u8],
}

/// A connection between two people who are in a group together and are no contacts of
/// each other.
///
/// It goes from one [`InviteEndpoint`] to another, so only through a relay: neither side
/// learns the device or the IP address of the other. Both profiles are proven. It closes
/// when the last clone is dropped.
#[derive(Clone)]
pub struct MemberLink {
    pub(crate) inner: iroh::endpoint::Connection,
    profile: ProfileId,
}

impl MemberLink {
    fn new(inner: iroh::endpoint::Connection, profile: ProfileId) -> Self {
        // Until now the peer could send no more than its greeting.
        inner.set_receive_window(VarInt::from_u32(RECEIVE_WINDOW));
        inner.set_max_concurrent_uni_streams(VarInt::from_u32(MAX_MESSAGE_STREAMS));
        Self { inner, profile }
    }

    /// The person on the other side.
    #[must_use]
    pub fn profile(&self) -> ProfileId {
        self.profile
    }

    /// Sends one message reliably, at most [`MAX_MESSAGE_LEN`] bytes. As for
    /// [`Connection::send_message`](crate::Connection::send_message), success is no proof
    /// of delivery.
    ///
    /// # Errors
    ///
    /// Returns [`MessageError`] if the message is too large, the peer rejected it or the
    /// connection has ended.
    pub async fn send_message(&self, message: &[u8]) -> Result<(), MessageError> {
        if message.len() > MAX_MESSAGE_LEN {
            return Err(MessageError::TooLarge {
                max: MAX_MESSAGE_LEN,
            });
        }
        let mut stream = self.inner.open_uni().await?;
        write_frame(&mut stream, message).await
    }

    /// Waits for the next message, in the order in which the peer began to send them.
    /// Call it from one loop that is not cancelled.
    ///
    /// # Errors
    ///
    /// Returns [`MessageError`]. Only [`MessageError::Closed`] is final.
    pub async fn recv_message(&self) -> Result<Vec<u8>, MessageError> {
        let mut stream = self.inner.accept_uni().await?;
        read_frame(&mut stream, MAX_MESSAGE_LEN).await
    }

    /// Waits until the connection has ended.
    pub async fn closed(&self) -> CloseReason {
        self.inner.closed().await.into()
    }

    /// Closes the connection at once. Data not yet delivered is discarded.
    pub fn close(&self) {
        self.inner.close(CLOSE_DONE, b"");
    }
}

impl fmt::Debug for MemberLink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MemberLink")
            .field("profile", &self.profile)
            .finish_non_exhaustive()
    }
}

/// Somebody who says to be in a group with the owner. Their profile is proven. They have
/// been told nothing yet. If it is dropped, the peer sees a failure.
pub struct ReceivedLink {
    conn: iroh::endpoint::Connection,
    send: SendStream,
    profile: ProfileId,
    address: InviteAddress,
    greeting: Vec<u8>,
    endpoint: InviteEndpoint,
    _permit: OwnedSemaphorePermit,
}

impl ReceivedLink {
    /// Reads what the peer sends first.
    pub(crate) async fn read(
        conn: iroh::endpoint::Connection,
        endpoint: InviteEndpoint,
        permit: OwnedSemaphorePermit,
    ) -> Result<Self, ContactError> {
        let (send, mut recv) = conn.accept_bi().await?;
        let bytes = read_frame(&mut recv, MAX_OPENING_LEN).await?;
        let OpeningWire { proof, greeting } = decode(&bytes)?;
        let proof = InviteAddressProof::decode(proof).map_err(ContactError::BadProof)?;
        if proof.address().as_bytes() != conn.remote_id().as_bytes() {
            return Err(ContactError::WrongAddress);
        }
        Ok(Self {
            send,
            profile: proof.profile(),
            address: proof.address(),
            greeting: greeting.to_vec(),
            endpoint,
            conn,
            _permit: permit,
        })
    }

    /// Who it is.
    #[must_use]
    pub fn profile(&self) -> ProfileId {
        self.profile
    }

    /// The address from which they connect.
    #[must_use]
    pub fn address(&self) -> InviteAddress {
        self.address
    }

    /// What they have sent to show that they are welcome.
    #[must_use]
    pub fn greeting(&self) -> &[u8] {
        &self.greeting
    }

    /// Turns them away. They cannot tell the reason.
    pub fn refuse(self) {
        self.conn.close(CLOSE_REFUSED, b"");
    }

    /// Lets them in.
    ///
    /// # Errors
    ///
    /// Returns [`ContactError`] if the connection breaks.
    pub async fn accept(mut self) -> Result<MemberLink, ContactError> {
        let endpoint = &self.endpoint;
        let send = &mut self.send;
        endpoint
            .within_limit(async { Ok(write_frame(send, &[]).await?) })
            .await?;
        Ok(MemberLink::new(self.conn, self.profile))
    }
}

impl fmt::Debug for ReceivedLink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ReceivedLink")
            .field("profile", &self.profile)
            .finish_non_exhaustive()
    }
}

impl InviteEndpoint {
    /// Connects to a member of a group at the address that they have told the group.
    /// `greeting` has to show that the owner is welcome, at most [`MAX_GREETING_LEN`]
    /// bytes.
    ///
    /// Only the relays given to [`bind`](Self::bind) are used, whatever `relays` says.
    ///
    /// # Errors
    ///
    /// Returns [`ContactError::UnknownRelay`] without having connected if none of `relays`
    /// is known here: whoever runs an unknown one could learn the IP address. Returns
    /// other errors if the peer cannot be reached or does not let the owner in.
    pub async fn connect_member(
        &self,
        proof: &InviteAddressProof,
        relays: &[String],
        greeting: &[u8],
    ) -> Result<MemberLink, ContactError> {
        let is_known = |relay: &String| {
            let relay = relay.parse::<RelayUrl>();
            relay.is_ok_and(|relay| self.relays.contains(&relay))
        };
        if !relays.is_empty() && !relays.iter().any(is_known) {
            return Err(ContactError::UnknownRelay);
        }
        if proof.profile() == self.proof.profile() {
            return Err(ContactError::OwnInvite);
        }
        let addr = EndpointAddr::new(key::invite_endpoint_id(proof.address()));
        let addr = self
            .relays
            .iter()
            .cloned()
            .fold(addr, EndpointAddr::with_relay_url);
        let options = ConnectOptions::new().with_transport_config(transport_config());
        let conn = self
            .within_limit(async {
                let connecting = self.inner.connect_with_opts(addr, MEMBER_ALPN, options);
                let handshake = async { Ok::<_, IrohConnectError>(connecting.await?.await?) };
                Ok(handshake.await.map_err(ConnectError::from)?)
            })
            .await?;
        let opening = async {
            let (mut send, mut recv) = conn.open_bi().await?;
            let opening = encode(&OpeningWire {
                proof: &self.proof.encode(),
                greeting,
            })?;
            write_frame(&mut send, &opening).await?;
            read_frame(&mut recv, 0).await?;
            Ok(())
        };
        match self.within_limit(opening).await {
            Ok(()) => Ok(MemberLink::new(conn, proof.profile())),
            Err(error) => {
                conn.close(CLOSE_DONE, b"");
                Err(error)
            }
        }
    }
}
