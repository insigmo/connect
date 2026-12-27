use std::{fmt, sync::Arc, time::Duration};

use connect_core::identity::NodeId;
use iroh::endpoint::{
    ConnectError as IrohConnectError, ConnectOptions, QuicTransportConfig, RecvStream, SendStream,
    VarInt,
};
use tokio::time::{Instant, timeout, timeout_at};

use crate::{
    BindError, CloseReason, Config, ConnectError, DeviceKey, Endpoint, MOVE_ALPN, MessageError,
    PeerAddress,
    connection::{CLOSE_DONE, CLOSE_REFUSED, read_part, write_part},
    endpoint, key,
};

/// Largest frame of a [`MoveConnection`], in bytes: a part of a file of 256 KiB and
/// a few bytes around it.
pub const MAX_MOVE_FRAME_LEN: usize = 256 * 1024 + 64;

/// Unread data accepted from the peer. Enough for 80 MB/s in a home network and for
/// 160 Mbit/s over a delay of 400 ms.
const WINDOW: u32 = 8 * 1024 * 1024;

/// A device that has no profile yet and waits for one.
///
/// It has the [`DeviceKey`] that the device keeps afterwards, so the old device can
/// check that it talks to the device whose code its owner has seen. It speaks only
/// [`MOVE_ALPN`]: contacts cannot connect here. Close it before an ordinary
/// [`Endpoint`] with the same key is opened.
///
/// Anyone who knows the address can connect. Who the peer is and whether it is
/// welcome has to be found out on the [`MoveConnection`].
#[derive(Clone)]
pub struct MoveEndpoint {
    inner: iroh::Endpoint,
    node: NodeId,
    has_relays: bool,
    connect_timeout: Duration,
}

impl MoveEndpoint {
    /// Opens the endpoint of the device that owns `key`.
    ///
    /// # Errors
    ///
    /// Returns [`BindError`] if the settings contradict each other or the network
    /// cannot be set up.
    pub async fn bind(key: DeviceKey, config: Config) -> Result<Self, BindError> {
        let node = key.node_id();
        let connect_timeout = config.connect_timeout;
        let (builder, relays) = endpoint::builder(key, config, &Arc::default())?;
        let inner = builder
            .alpns(vec![MOVE_ALPN.to_vec()])
            .transport_config(transport_config())
            .bind()
            .await
            .map_err(|error| BindError::Network(Box::new(error)))?;
        Ok(Self {
            inner,
            node,
            has_relays: !relays.is_empty(),
            connect_timeout,
        })
    }

    /// This device's id.
    #[must_use]
    pub fn node_id(&self) -> NodeId {
        self.node
    }

    /// Where this device can be reached now, see
    /// [`Endpoint::address`].
    #[must_use]
    pub fn address(&self) -> PeerAddress {
        PeerAddress::from_iroh(self.node, &self.inner.addr())
    }

    /// See [`Endpoint::wait_for_relay`].
    pub async fn wait_for_relay(&self, limit: Duration) -> bool {
        self.has_relays && timeout(limit, self.inner.online()).await.is_ok()
    }

    /// See [`Endpoint::network_changed`].
    pub async fn network_changed(&self) {
        self.inner.network_change().await;
    }

    /// Waits for the next connection. Returns `None` once the endpoint is closed.
    /// It can be cancelled without losing a connection.
    pub async fn receive(&self) -> Option<IncomingMove> {
        let inner = self.inner.accept().await?;
        Some(IncomingMove {
            inner,
            limit: self.connect_timeout,
        })
    }

    /// Closes all connections, tells the peers, and stops the endpoint.
    pub async fn close(&self) {
        self.inner.close().await;
    }
}

impl fmt::Debug for MoveEndpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MoveEndpoint")
            .field("node", &self.node)
            .finish_non_exhaustive()
    }
}

impl Endpoint {
    /// Connects to a new device that waits at a [`MoveEndpoint`]. Success proves
    /// that it is the device which `address` names. It has learned the id of this
    /// device and nothing else.
    ///
    /// The peer notices the connection only with the first frame.
    ///
    /// # Errors
    ///
    /// Returns [`ConnectError`] if the device cannot be reached in time.
    /// [`CloseReason::IncompatibleVersion`] means that it does not wait for a
    /// profile, for example because it has one.
    pub async fn connect_to_move(
        &self,
        address: &PeerAddress,
    ) -> Result<MoveConnection, ConnectError> {
        let options = ConnectOptions::new().with_transport_config(transport_config());
        let connecting = async {
            let handshake = async {
                let connecting =
                    self.inner
                        .connect_with_opts(address.to_iroh(), MOVE_ALPN, options);
                Ok::<_, IrohConnectError>(connecting.await?.await?)
            };
            let conn = handshake.await?;
            let (send, recv) = conn.open_bi().await?;
            MoveConnection::new(conn, send, recv)
        };
        timeout(self.connect_timeout, connecting)
            .await
            .unwrap_or(Err(ConnectError::Timeout))
    }
}

/// An incoming connection whose sender is not known yet. Dropping it refuses the
/// connection.
pub struct IncomingMove {
    inner: iroh::endpoint::Incoming,
    limit: Duration,
}

impl IncomingMove {
    /// Completes the handshake and waits until the peer begins to send.
    ///
    /// # Errors
    ///
    /// Returns [`ConnectError`] if the peer does not do that in time.
    pub async fn accept(self) -> Result<MoveConnection, ConnectError> {
        let deadline = Instant::now() + self.limit;
        let accepting = async {
            let conn = self.inner.accept()?.await?;
            let (send, recv) = conn.accept_bi().await?;
            MoveConnection::new(conn, send, recv)
        };
        timeout_at(deadline, accepting)
            .await
            .unwrap_or(Err(ConnectError::Timeout))
    }
}

impl fmt::Debug for IncomingMove {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IncomingMove").finish_non_exhaustive()
    }
}

/// An encrypted connection between an old and a new device: frames in both
/// directions, reliable and in order. It closes when it is dropped.
pub struct MoveConnection {
    inner: iroh::endpoint::Connection,
    peer: NodeId,
    sender: MoveSender,
    receiver: MoveReceiver,
}

/// The way to the other device.
pub struct MoveSender(SendStream);

/// The way from the other device.
pub struct MoveReceiver(RecvStream);

impl MoveConnection {
    fn new(
        inner: iroh::endpoint::Connection,
        send: SendStream,
        recv: RecvStream,
    ) -> Result<Self, ConnectError> {
        let peer = key::node_id(inner.remote_id()).ok_or(ConnectError::WrongNode)?;
        Ok(Self {
            inner,
            peer,
            sender: MoveSender(send),
            receiver: MoveReceiver(recv),
        })
    }

    /// The device on the other side, proven by the encryption.
    #[must_use]
    pub fn peer(&self) -> NodeId {
        self.peer
    }

    /// Both directions, for using them at the same time.
    pub fn split(&mut self) -> (&mut MoveSender, &mut MoveReceiver) {
        (&mut self.sender, &mut self.receiver)
    }

    /// See [`MoveSender::send`].
    ///
    /// # Errors
    ///
    /// See [`MoveSender::send`].
    pub async fn send(&mut self, frame: &[u8]) -> Result<(), MessageError> {
        self.sender.send(frame).await
    }

    /// See [`MoveReceiver::recv`].
    ///
    /// # Errors
    ///
    /// See [`MoveReceiver::recv`].
    pub async fn recv(&mut self) -> Result<Vec<u8>, MessageError> {
        self.receiver.recv().await
    }

    /// Waits until the connection has ended.
    pub async fn closed(&self) -> CloseReason {
        self.inner.closed().await.into()
    }

    /// Closes the connection at once. Data not yet delivered is discarded: let the
    /// side close that has received the last frame.
    pub fn close(&self) {
        self.inner.close(CLOSE_DONE, b"");
    }

    /// Closes the connection, so that the peer sees [`CloseReason::Refused`].
    pub fn refuse(&self) {
        self.inner.close(CLOSE_REFUSED, b"");
    }
}

impl Drop for MoveConnection {
    fn drop(&mut self) {
        self.close();
    }
}

impl fmt::Debug for MoveConnection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MoveConnection")
            .field("peer", &self.peer)
            .finish_non_exhaustive()
    }
}

impl MoveSender {
    /// Sends one frame of at most [`MAX_MOVE_FRAME_LEN`] bytes. Returns when it is
    /// queued, which is no proof of delivery. If the caller stops waiting, the
    /// connection cannot be used any more.
    ///
    /// # Errors
    ///
    /// Returns [`MessageError`] if the frame is too large or the connection has
    /// ended.
    pub async fn send(&mut self, frame: &[u8]) -> Result<(), MessageError> {
        if frame.len() > MAX_MOVE_FRAME_LEN {
            return Err(MessageError::TooLarge {
                max: MAX_MOVE_FRAME_LEN,
            });
        }
        write_part(&mut self.0, frame).await
    }
}

impl fmt::Debug for MoveSender {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("MoveSender(..)")
    }
}

impl MoveReceiver {
    /// Waits for the next frame, without a time limit. If the caller stops waiting,
    /// the connection cannot be used any more.
    ///
    /// # Errors
    ///
    /// Returns [`MessageError`] if the peer sends no proper frame or the connection
    /// has ended.
    pub async fn recv(&mut self) -> Result<Vec<u8>, MessageError> {
        read_part(&mut self.0, MAX_MOVE_FRAME_LEN).await
    }
}

impl fmt::Debug for MoveReceiver {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("MoveReceiver(..)")
    }
}

/// One stream that may use the whole connection.
fn transport_config() -> QuicTransportConfig {
    QuicTransportConfig::builder()
        .max_concurrent_bidi_streams(VarInt::from_u32(1))
        .max_concurrent_uni_streams(VarInt::from_u32(0))
        .stream_receive_window(VarInt::from_u32(WINDOW))
        .receive_window(VarInt::from_u32(WINDOW))
        .send_window(u64::from(WINDOW))
        .datagram_receive_buffer_size(None)
        .build()
}
