use std::{
    fmt,
    sync::Arc,
    time::{Duration, Instant},
};

use bytes::Bytes;
use connect_core::{
    identity::{DeviceRecord, NodeId, ProfileId},
    quantum::QuantumId,
};
use iroh::{
    TransportAddr,
    endpoint::{
        ConnectionError, Path, PathId, ReadError, ReadExactError, ReadToEndError, RecvStream,
        SendDatagramError, SendStream, TransportErrorCode, VarInt, WriteError,
    },
};

use tokio::time::sleep;

use crate::media::{MediaControl, Shared};

/// Largest message, in bytes.
pub const MAX_MESSAGE_LEN: usize = 256 * 1024;

/// Unread stream data accepted from a peer, over all of its streams.
pub(crate) const RECEIVE_WINDOW: u32 = 2 * 1024 * 1024;

/// Queued datagrams in each direction, in bytes: about a quarter of a second at
/// 8 Mbit/s. Older media is not worth sending.
pub(crate) const DATAGRAM_BUFFER: usize = 256 * 1024;

/// Messages a peer may have in flight at the same time.
pub(crate) const MAX_MESSAGE_STREAMS: u32 = 16;

/// Largest signal, in bytes.
pub const MAX_SIGNAL_LEN: usize = 1024;

/// Signals a peer may have in flight at the same time.
const MAX_SIGNAL_STREAMS: u32 = 8;

pub(crate) const CLOSE_DONE: VarInt = VarInt::from_u32(0);
pub(crate) const CLOSE_REFUSED: VarInt = VarInt::from_u32(1);
const STOP_TOO_LARGE: VarInt = VarInt::from_u32(1);

/// TLS alert "no application protocol".
const TLS_NO_PROTOCOL: u8 = 120;

/// Why a connection ended.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum CloseReason {
    /// This side closed it.
    #[error("closed by this device")]
    Local,
    /// The peer closed it.
    #[error("closed by the peer")]
    ByPeer,
    /// The peer did not accept this device's handshake.
    #[error("the peer refused the handshake")]
    Refused,
    /// The peer speaks another version of the protocol.
    #[error("the peer uses an incompatible protocol version")]
    IncompatibleVersion,
    /// Nothing was heard from the peer for too long.
    #[error("the peer stopped responding")]
    TimedOut,
    /// A failure in the transport itself.
    #[error("transport failure: {0}")]
    Transport(String),
}

impl From<ConnectionError> for CloseReason {
    fn from(error: ConnectionError) -> Self {
        let no_protocol = TransportErrorCode::crypto(TLS_NO_PROTOCOL);
        match error {
            ConnectionError::LocallyClosed => Self::Local,
            ConnectionError::ApplicationClosed(close) if close.error_code == CLOSE_REFUSED => {
                Self::Refused
            }
            ConnectionError::ApplicationClosed(_) => Self::ByPeer,
            ConnectionError::TimedOut => Self::TimedOut,
            ConnectionError::ConnectionClosed(close) if close.error_code == no_protocol => {
                Self::IncompatibleVersion
            }
            ConnectionError::TransportError(error) if error.code == no_protocol => {
                Self::IncompatibleVersion
            }
            other => Self::Transport(other.to_string()),
        }
    }
}

/// Why a message was not sent or received.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum MessageError {
    /// The message is longer than allowed.
    #[error("message is larger than the allowed {max} bytes")]
    TooLarge {
        /// The limit that was exceeded.
        max: usize,
    },
    /// The other side gave up before the whole message was transferred, or sent
    /// something that is not a message. The connection still works.
    #[error("message was not transferred completely")]
    Incomplete,
    /// The connection has ended.
    #[error("connection ended: {0}")]
    Closed(#[from] CloseReason),
}

impl From<ConnectionError> for MessageError {
    fn from(error: ConnectionError) -> Self {
        Self::Closed(error.into())
    }
}

impl From<ReadError> for MessageError {
    fn from(error: ReadError) -> Self {
        match error {
            ReadError::ConnectionLost(error) => error.into(),
            _ => Self::Incomplete,
        }
    }
}

impl From<WriteError> for MessageError {
    fn from(error: WriteError) -> Self {
        match error {
            WriteError::ConnectionLost(error) => error.into(),
            _ => Self::Incomplete,
        }
    }
}

/// Why a datagram was not queued.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum DatagramError {
    /// It does not fit the current path; see [`Connection::max_datagram_len`].
    #[error("datagram does not fit the current path")]
    TooLarge,
    /// The peer does not take datagrams.
    #[error("the peer does not accept datagrams")]
    Unsupported,
    /// The connection has ended.
    #[error("connection ended: {0}")]
    Closed(#[from] CloseReason),
}

impl From<SendDatagramError> for DatagramError {
    fn from(error: SendDatagramError) -> Self {
        match error {
            SendDatagramError::TooLarge => Self::TooLarge,
            SendDatagramError::ConnectionLost(error) => Self::Closed(error.into()),
            SendDatagramError::UnsupportedByPeer | SendDatagramError::Disabled => Self::Unsupported,
        }
    }
}

/// How packets travel to the peer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PathKind {
    /// Straight to the peer's IP address.
    Direct,
    /// Through a relay server.
    Relay,
}

/// The path in use at one moment.
///
/// `Debug` output leaves out the address.
#[derive(Clone, PartialEq, Eq)]
pub struct PathInfo {
    /// Direct or relayed.
    pub kind: PathKind,
    /// Smoothed estimate of the round-trip time.
    pub rtt: Duration,
    remote: String,
}

impl PathInfo {
    /// The peer's IP address and port, or the relay's URL.
    #[must_use]
    pub fn remote(&self) -> &str {
        &self.remote
    }
}

impl From<&Path<'_>> for PathInfo {
    fn from(path: &Path<'_>) -> Self {
        let (kind, remote) = match path.remote_addr() {
            TransportAddr::Ip(addr) => (PathKind::Direct, addr.to_string()),
            TransportAddr::Relay(url) => (PathKind::Relay, url.to_string()),
            // Other transports exist only if a caller installs one.
            other => (PathKind::Relay, format!("{other:?}")),
        };
        Self {
            kind,
            rtt: path.rtt(),
            remote,
        }
    }
}

impl fmt::Debug for PathInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PathInfo")
            .field("kind", &self.kind)
            .field("rtt", &self.rtt)
            .finish_non_exhaustive()
    }
}

/// A connection to a device whose id and profile are proven.
///
/// Clones share the connection. It closes when the last clone is dropped.
#[derive(Clone)]
pub struct Connection {
    pub(crate) inner: iroh::endpoint::Connection,
    record: DeviceRecord,
    proven: Option<QuantumId>,
    media: Arc<Shared>,
}

impl Connection {
    pub(crate) fn new(
        inner: iroh::endpoint::Connection,
        record: DeviceRecord,
        proven: Option<QuantumId>,
        media: Arc<Shared>,
    ) -> Self {
        inner.set_max_concurrent_uni_streams(VarInt::from_u32(MAX_MESSAGE_STREAMS));
        inner.set_max_concurrent_bi_streams(VarInt::from_u32(MAX_SIGNAL_STREAMS));
        Self {
            inner,
            record,
            proven,
            media,
        }
    }

    /// The key of the peer's profile that a quantum computer cannot forge, which
    /// the peer has proven to hold on this connection. `None` from an app that
    /// does not know such keys.
    ///
    /// Like the profile, it is proven to be the peer's, not to be the one of a
    /// known contact: compare it with the remembered one.
    #[must_use]
    pub fn quantum_id(&self) -> Option<QuantumId> {
        self.proven
    }

    /// The person on the other side. The caller decides whether this is a known
    /// contact; until then treat the peer as a stranger.
    #[must_use]
    pub fn profile(&self) -> ProfileId {
        self.record.profile()
    }

    /// The device on the other side.
    #[must_use]
    pub fn node_id(&self) -> NodeId {
        self.record.node()
    }

    /// The record the peer presented. It is genuine but may be outdated: compare
    /// it with the stored one using [`DeviceRecord::evaluate`].
    #[must_use]
    pub fn record(&self) -> &DeviceRecord {
        &self.record
    }

    /// Sends one message reliably, at most [`MAX_MESSAGE_LEN`] bytes.
    ///
    /// Returns when the message is queued, which is no proof of delivery:
    /// closing the connection right after discards it. Waits while the peer has
    /// too many unread messages, and during a call for its turn. If the caller
    /// stops waiting, the peer drops the partial message.
    ///
    /// # Errors
    ///
    /// Returns [`MessageError`] if the message is too large, the peer rejected
    /// it or the connection has ended.
    pub async fn send_message(&self, message: &[u8]) -> Result<(), MessageError> {
        if message.len() > MAX_MESSAGE_LEN {
            return Err(MessageError::TooLarge {
                max: MAX_MESSAGE_LEN,
            });
        }
        let mut stream = self.inner.open_uni().await?;
        write_len(&mut stream, message.len()).await?;
        let mut rest = message;
        while !rest.is_empty() {
            match self.media.admit(rest.len(), Instant::now()) {
                Ok(admitted) => {
                    let (piece, later) = rest.split_at(admitted.min(rest.len()));
                    stream.write_all(piece).await?;
                    rest = later;
                }
                Err(wait) => sleep(wait).await,
            }
        }
        stream.finish().map_err(|_| MessageError::Incomplete)
    }

    /// Waits for the next message. Messages arrive in the order in which the
    /// peer began to send them.
    ///
    /// Call it from one loop that is not cancelled: cancelling can lose the
    /// message being received. There is no time limit, so a peer can delay its
    /// own later messages by not finishing one.
    ///
    /// # Errors
    ///
    /// Returns [`MessageError`]. Only [`MessageError::Closed`] is final; after
    /// the others the next message can still be received.
    pub async fn recv_message(&self) -> Result<Vec<u8>, MessageError> {
        let mut stream = self.inner.accept_uni().await?;
        read_frame(&mut stream, MAX_MESSAGE_LEN).await
    }

    /// Waits until `len` bytes of a file may be sent, and counts them as sent.
    ///
    /// Without a call that is at once. During one, files get only what
    /// [`Rates::files`](crate::Rates::files) grants. Ask before a part of a file
    /// is begun: a part that has begun holds up the messages behind it, so it is
    /// not slowed down any more. Can be cancelled; then nothing is counted.
    pub async fn file_turn(&self, len: usize) {
        while let Err(wait) = self.media.admit_file(len, Instant::now()) {
            sleep(wait).await;
        }
    }

    /// Sends a few bytes, at most [`MAX_SIGNAL_LEN`], that do not wait behind
    /// messages: neither here, nor on the way, nor at the peer. For the control of
    /// a call, which has to work while a file is on its way.
    ///
    /// The peer has to know about signals: an older one never reads them. As with
    /// messages, success is no proof of delivery.
    ///
    /// # Errors
    ///
    /// Returns [`MessageError`] as [`send_message`](Self::send_message) does.
    pub async fn send_signal(&self, signal: &[u8]) -> Result<(), MessageError> {
        if signal.len() > MAX_SIGNAL_LEN {
            return Err(MessageError::TooLarge {
                max: MAX_SIGNAL_LEN,
            });
        }
        // Messages use streams of the other kind, so the two cannot be confused
        // and have separate limits.
        let (mut stream, _) = self.inner.open_bi().await?;
        // Fails only if the connection has ended, which writing reports.
        let _ = stream.set_priority(1);
        write_frame(&mut stream, signal).await
    }

    /// Waits for the next signal. They arrive in the order in which the peer began
    /// to send them. As for [`recv_message`](Self::recv_message), call it from one
    /// loop that is not cancelled.
    ///
    /// # Errors
    ///
    /// Returns [`MessageError`]. Only [`MessageError::Closed`] is final.
    pub async fn recv_signal(&self) -> Result<Vec<u8>, MessageError> {
        let (_, mut stream) = self.inner.accept_bi().await?;
        read_frame(&mut stream, MAX_SIGNAL_LEN).await
    }

    /// Queues a datagram, which may be lost, delayed or reordered on the way.
    ///
    /// When the queue is full, the oldest datagrams in it are dropped. Check
    /// [`datagram_queue_space`](Self::datagram_queue_space) to avoid that.
    ///
    /// # Errors
    ///
    /// Returns [`DatagramError`] if it is too large for the path or the
    /// connection has ended.
    pub fn send_datagram(&self, data: impl Into<Bytes>) -> Result<(), DatagramError> {
        Ok(self.inner.send_datagram(data.into())?)
    }

    /// Waits for the next datagram. When the caller is too slow, the oldest ones
    /// are dropped. Can be cancelled without loss.
    ///
    /// # Errors
    ///
    /// Returns [`CloseReason`] once the connection has ended.
    pub async fn recv_datagram(&self) -> Result<Bytes, CloseReason> {
        Ok(self.inner.read_datagram().await?)
    }

    /// Largest datagram that fits now. It changes together with the path.
    /// `None` if the peer does not take datagrams.
    #[must_use]
    pub fn max_datagram_len(&self) -> Option<usize> {
        self.inner.max_datagram_size()
    }

    /// Bytes that can be queued for sending before old datagrams are dropped.
    #[must_use]
    pub fn datagram_queue_space(&self) -> usize {
        self.inner.datagram_send_buffer_space()
    }

    /// Bytes of datagrams that wait for permission to be sent, from congestion
    /// control or pacing.
    #[must_use]
    pub fn datagram_queue_len(&self) -> usize {
        // A few bytes of bookkeeping are never reported as free.
        const BOOKKEEPING: usize = 64;
        let used = DATAGRAM_BUFFER.saturating_sub(self.datagram_queue_space());
        if used <= BOOKKEEPING { 0 } else { used }
    }

    /// Datagrams that have left this device so far, over all paths. Those that
    /// were queued but dropped again are missing here.
    #[must_use]
    pub fn datagrams_sent(&self) -> u64 {
        self.inner.stats().frame_tx.datagram
    }

    /// Hands the control over the sending rate to a call. Without it, ordinary
    /// congestion control applies, which slows down at every loss and so ruins a
    /// call on a radio link.
    ///
    /// Returns `None` while an earlier [`MediaControl`] of this connection
    /// exists.
    #[must_use]
    pub fn start_media(&self) -> Option<MediaControl> {
        MediaControl::new(&self.media, &self.inner)
    }

    /// The path in use now. `None` for a moment while no path is selected, and
    /// after the connection has ended.
    #[must_use]
    pub fn path(&self) -> Option<PathInfo> {
        let paths = self.inner.paths();
        let selected = paths.iter().find(Path::is_selected);
        selected.as_ref().map(PathInfo::from)
    }

    /// Follows changes of the path in use, starting with the current one.
    #[must_use]
    pub fn path_changes(&self) -> PathChanges<'_> {
        PathChanges {
            conn: self,
            last: None,
        }
    }

    /// Waits until the connection has ended.
    pub async fn closed(&self) -> CloseReason {
        self.inner.closed().await.into()
    }

    /// Closes the connection at once. Data not yet delivered is discarded.
    pub fn close(&self) {
        self.inner.close(CLOSE_DONE, b"");
    }

    /// Whether the connection has ended, whichever side ended it.
    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.inner.close_reason().is_some()
    }
}

impl fmt::Debug for Connection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Connection")
            .field("profile", &self.profile())
            .field("node", &self.node_id())
            .finish_non_exhaustive()
    }
}

/// Reports when a connection moves to another path. See
/// [`Connection::path_changes`].
#[derive(Debug)]
pub struct PathChanges<'a> {
    conn: &'a Connection,
    last: Option<PathId>,
}

impl PathChanges<'_> {
    /// Waits until the path in use differs from the last one returned. Returns
    /// `None` once the connection has ended.
    ///
    /// Nothing is queued: a slow caller gets the latest path and may miss short
    /// ones in between. Can be cancelled without losing a change.
    pub async fn next(&mut self) -> Option<PathInfo> {
        let last = self.last;
        let mut stream = self.conn.inner.paths_stream();
        let path = stream
            .wait_any(|path| path.is_selected() && Some(path.id()) != last)
            .await?;
        self.last = Some(path.id());
        Some(PathInfo::from(&path))
    }
}

/// Writes the length, the payload and the end of the stream. The length lets the
/// reader tell a cancelled write from a complete one.
pub(crate) async fn write_frame(
    stream: &mut SendStream,
    payload: &[u8],
) -> Result<(), MessageError> {
    write_part(stream, payload).await?;
    stream.finish().map_err(|_| MessageError::Incomplete)
}

/// Writes the length and the payload and leaves the stream open for more.
pub(crate) async fn write_part(
    stream: &mut SendStream,
    payload: &[u8],
) -> Result<(), MessageError> {
    write_len(stream, payload.len()).await?;
    Ok(stream.write_all(payload).await?)
}

async fn write_len(stream: &mut SendStream, len: usize) -> Result<(), MessageError> {
    let len = u32::try_from(len).map_err(|_| MessageError::TooLarge {
        max: MAX_MESSAGE_LEN,
    })?;
    Ok(stream.write_all(&len.to_be_bytes()).await?)
}

/// Reads what [`write_frame`] wrote, including the end of the stream.
pub(crate) async fn read_frame(
    stream: &mut RecvStream,
    max: usize,
) -> Result<Vec<u8>, MessageError> {
    let len = read_len(stream, max).await?;
    match stream.read_to_end(len).await {
        Ok(payload) if payload.len() == len => Ok(payload),
        Ok(_) | Err(ReadToEndError::TooLong) => Err(MessageError::Incomplete),
        Err(ReadToEndError::Read(error)) => Err(error.into()),
    }
}

/// Reads one payload and does not wait for the end of the stream.
pub(crate) async fn read_part(
    stream: &mut RecvStream,
    max: usize,
) -> Result<Vec<u8>, MessageError> {
    let mut payload = vec![0; read_len(stream, max).await?];
    read_exact(stream, &mut payload).await?;
    Ok(payload)
}

async fn read_exact(stream: &mut RecvStream, buffer: &mut [u8]) -> Result<(), MessageError> {
    stream
        .read_exact(buffer)
        .await
        .map_err(|error| match error {
            ReadExactError::ReadError(error) => error.into(),
            ReadExactError::FinishedEarly(_) => MessageError::Incomplete,
        })
}

async fn read_len(stream: &mut RecvStream, max: usize) -> Result<usize, MessageError> {
    let mut header = [0; 4];
    read_exact(stream, &mut header).await?;
    let len = usize::try_from(u32::from_be_bytes(header)).unwrap_or(usize::MAX);
    if len > max {
        // Fails only if the stream has already ended, which is just as good.
        let _ = stream.stop(STOP_TOO_LARGE);
        return Err(MessageError::TooLarge { max });
    }
    Ok(len)
}
