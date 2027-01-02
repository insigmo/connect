//! One file handed to a stranger who has its code, without making them a contact.
//!
//! The code is an [`Invite`] that its issuer has not registered for contact requests.
//! Whoever follows it connects to the invite address, through a relay, so neither side
//! learns the IP address of the other, and the keys are agreed as everywhere, safe
//! against a quantum computer. The taker shows the secret of the invite; who they are
//! does not matter and is not asked.
//!
//! The taker sends the secret and the giver answers with a [`FileHeader`]. The content
//! follows once the taker, having seen what it is, asks for it, and the taker confirms
//! that it arrived whole.

use std::{fmt, time::Duration};

use connect_core::invite::{Invite, InviteSecret};
use knocknock::{
    PeerConnection,
    iroh::endpoint::{RecvStream, SendStream},
};
use serde::{Deserialize, Serialize};
use tokio::{sync::OwnedSemaphorePermit, time::timeout};
use zeroize::Zeroizing;

use crate::{
    ConnectError, ContactError, FILE_ALPN, InviteEndpoint, MessageError,
    connection::{
        CLOSE_DONE, CLOSE_REFUSED, RECEIVE_WINDOW, read_frame, read_part, write_frame, write_part,
    },
    invite_endpoint::{decode, encode},
};

/// The largest piece of the content that is read or written at once.
pub const FILE_PIECE: usize = 64 * 1024;
/// Longest file name, in bytes.
const MAX_NAME_LEN: usize = 255;
const MAX_ASK_LEN: usize = 64;
const MAX_HEADER_LEN: usize = 512;
/// How long the taker may look at the name and size before deciding.
const DECISION_TIME: Duration = Duration::from_mins(5);
/// What the taker says to have the content.
pub(crate) const SEND: &[u8] = b"send";
/// What the taker says once the whole file is there.
pub(crate) const RECEIVED: &[u8] = b"received";

#[derive(Serialize, Deserialize)]
pub(crate) struct AskWire {
    pub(crate) secret: InviteSecret,
}

/// What a file is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileHeader {
    /// Without any folder.
    pub name: String,
    /// In bytes.
    pub size: u64,
    /// The BLAKE3 hash of the content.
    pub hash: [u8; 32],
}

impl FileHeader {
    /// A name that names a file and nothing else. The giver is a stranger.
    fn is_well_formed(&self) -> bool {
        let name = self.name.as_str();
        !name.is_empty()
            && name.len() <= MAX_NAME_LEN
            && name != "."
            && name != ".."
            && !name
                .chars()
                .any(|c| c.is_control() || c == '/' || c == '\\')
    }
}

impl InviteEndpoint {
    /// Asks the issuer of a file code for its file.
    ///
    /// # Errors
    ///
    /// Returns [`ContactError`] if the issuer cannot be reached, refuses (the code was
    /// used or withdrawn) or does not answer properly.
    pub async fn fetch_file(&self, invite: &Invite) -> Result<FileDownload, ContactError> {
        if invite.issuer() == self.proof.profile() {
            return Err(ContactError::OwnInvite);
        }
        let conn = self
            .within_limit(async {
                let route = self.route_to(invite)?;
                let connecting = self.inner.connect_with(route, &[FILE_ALPN], None);
                Ok(connecting.await.map_err(ConnectError::from)?)
            })
            .await?;
        // Strangers may send little to this device; this one was asked for a file.
        conn.set_receive_window(RECEIVE_WINDOW);
        let (mut send, mut recv) = conn.open_bi().await?;
        let header: FileHeader = self
            .within_limit(async {
                let secret = invite.secret().clone();
                let ask = Zeroizing::new(encode(&AskWire { secret })?);
                write_part(&mut send, &ask).await?;
                decode(&read_part(&mut recv, MAX_HEADER_LEN).await?)
            })
            .await?;
        if !header.is_well_formed() {
            return Err(ContactError::Malformed);
        }
        Ok(FileDownload {
            endpoint: self.clone(),
            conn,
            send,
            recv,
            left: header.size,
            is_asked: false,
            header,
            hasher: blake3::Hasher::new(),
        })
    }
}

/// A file that is coming from a stranger.
pub struct FileDownload {
    endpoint: InviteEndpoint,
    conn: PeerConnection,
    send: SendStream,
    recv: RecvStream,
    header: FileHeader,
    left: u64,
    is_asked: bool,
    hasher: blake3::Hasher,
}

impl FileDownload {
    /// What is coming.
    #[must_use]
    pub fn header(&self) -> &FileHeader {
        &self.header
    }

    /// The next piece of the content, nothing once all of it has come. The first call
    /// asks the giver to send it; dropping this before that takes nothing.
    ///
    /// # Errors
    ///
    /// Returns [`ContactError`] if the connection fails, or at the end if what came is
    /// not what was announced: then all of it is to be thrown away.
    pub async fn piece(&mut self) -> Result<Option<Vec<u8>>, ContactError> {
        if !self.is_asked {
            let send = &mut self.send;
            self.endpoint
                .within_limit(async { Ok(write_part(send, SEND).await?) })
                .await?;
            self.is_asked = true;
        }
        if self.left == 0 {
            let hash = self.hasher.finalize();
            if *hash.as_bytes() != self.header.hash {
                return Err(ContactError::Malformed);
            }
            return Ok(None);
        }
        let len = usize::try_from(self.left).map_or(FILE_PIECE, |left| left.min(FILE_PIECE));
        let mut piece = vec![0; len];
        let recv = &mut self.recv;
        let read = self
            .endpoint
            .within_limit(async { Ok(recv.read(&mut piece).await.map_err(MessageError::from)?) })
            .await?;
        let Some(read) = read.filter(|read| *read > 0) else {
            return Err(ContactError::Malformed);
        };
        piece.truncate(read);
        self.left -= read as u64;
        self.hasher.update(&piece);
        Ok(Some(piece))
    }

    /// Tells the giver that the file is stored here.
    pub async fn received(mut self) {
        // The file is here even if the giver does not hear of it.
        let _ = self
            .endpoint
            .within_limit(async {
                write_frame(&mut self.send, RECEIVED).await?;
                self.conn.closed().await;
                Ok(())
            })
            .await;
    }
}

impl fmt::Debug for FileDownload {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FileDownload").finish_non_exhaustive()
    }
}

/// A stranger who shows a code and wants its file. Dropping it refuses them.
pub struct FileAsk {
    endpoint: InviteEndpoint,
    conn: PeerConnection,
    send: SendStream,
    recv: RecvStream,
    secret: InviteSecret,
    _permit: OwnedSemaphorePermit,
}

impl FileAsk {
    pub(crate) async fn read(
        conn: PeerConnection,
        endpoint: InviteEndpoint,
        permit: OwnedSemaphorePermit,
    ) -> Result<Self, ContactError> {
        let (send, mut recv) = conn.accept_bi().await?;
        let bytes = Zeroizing::new(read_part(&mut recv, MAX_ASK_LEN).await?);
        let ask: AskWire = decode(&bytes)?;
        Ok(Self {
            endpoint,
            conn,
            send,
            recv,
            secret: ask.secret,
            _permit: permit,
        })
    }

    /// The secret they show: it says which file they mean.
    #[must_use]
    pub fn secret(&self) -> &InviteSecret {
        &self.secret
    }

    /// There is no such file for them.
    pub fn refuse(self) {
        self.conn.close(CLOSE_REFUSED, b"");
    }

    /// Announces the file and waits until they ask for its content.
    ///
    /// # Errors
    ///
    /// Returns [`ContactError`] if the connection fails, or if they do not ask for the
    /// content within a few minutes.
    pub async fn begin(&mut self, header: &FileHeader) -> Result<(), ContactError> {
        let send = &mut self.send;
        self.endpoint
            .within_limit(async { Ok(write_part(send, &encode(header)?).await?) })
            .await?;
        let said = timeout(DECISION_TIME, read_part(&mut self.recv, SEND.len()))
            .await
            .map_err(|_| ConnectError::Timeout)??;
        if said != SEND {
            return Err(ContactError::Malformed);
        }
        Ok(())
    }

    /// Sends the next piece of the content, at most [`FILE_PIECE`] bytes.
    ///
    /// # Errors
    ///
    /// Returns [`ContactError`] if the connection fails.
    pub async fn piece(&mut self, piece: &[u8]) -> Result<(), ContactError> {
        let send = &mut self.send;
        self.endpoint
            .within_limit(async { Ok(send.write_all(piece).await.map_err(MessageError::from)?) })
            .await
    }

    /// Ends the content and waits until the taker says that it arrived.
    ///
    /// # Errors
    ///
    /// Returns [`ContactError`] if it is not confirmed.
    pub async fn finish(mut self) -> Result<(), ContactError> {
        let (send, recv) = (&mut self.send, &mut self.recv);
        let said = self
            .endpoint
            .within_limit(async {
                send.finish().map_err(|_| MessageError::Incomplete)?;
                Ok(read_frame(recv, RECEIVED.len()).await?)
            })
            .await?;
        self.conn.close(CLOSE_DONE, b"");
        if said != RECEIVED {
            return Err(ContactError::Malformed);
        }
        Ok(())
    }
}

impl fmt::Debug for FileAsk {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FileAsk").finish_non_exhaustive()
    }
}
