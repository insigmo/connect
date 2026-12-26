//! Moving a profile directly to a new device.
//!
//! The new device has no profile yet. It waits as an [`Arrival`] and shows a
//! [`MoveCode`]. The old device reads the code and sends everything, see
//! [`Messenger::start_move`](crate::Messenger::start_move).
//!
//! # Order
//!
//! 1. The new device accepts whoever presents the secret of its code, and from then
//!    on only that device. The old one knows from the code which device it talks to.
//! 2. The old device lists its content and the new one asks for what it does not
//!    have. Meanwhile the old device works as always. This is repeated until little
//!    is left.
//! 3. The old device pauses: it leaves all contacts and accepts no changes. Contacts
//!    keep what they want to send. It lists its content for the last time.
//! 4. The new device puts the profile together, checks it and says that it is
//!    complete.
//! 5. The old device writes down that it has given the profile away. Only then it
//!    sends the profile key.
//! 6. The new device signs the next record, stores everything and begins to act for
//!    the profile. It confirms with the record, and the old device locks.
//!
//! Without the key the new device can do nothing, and with the note of step 5 the
//! old one does nothing any more, also after a restart. So there is no moment at
//! which both act. Whatever fails before step 5 lets the old device go on as if
//! nothing had happened. After it the old device repeats steps 3 to 5 until the new
//! one confirms. If that will never happen because the new device is lost, the owner
//! can [take the profile back](crate::Messenger::take_back).
//!
//! # Protocol
//!
//! One stream with frames in the postcard format. The old device begins with
//! [`Hello`] and gets a [`Reply`]. Then it sends an [`Answer::Listing`], and the new
//! device [`Request`]s until it sends [`Request::Complete`], as often as needed. The
//! last two frames are [`Answer::Release`] and [`Request::Taken`].

mod arrival;
mod outgoing;

pub use arrival::{Arrival, ArrivalConfig, ArrivalPhase, ArrivalState, Arrived, Confirmation};
pub use outgoing::{MovePhase, MoveState};
pub(crate) use outgoing::{Moves, Outgoing, drive};

use std::{collections::HashSet, fmt, str::FromStr};

use connect_core::{content_store::ContentHash, move_secret::MoveSecret};
use connect_net::{MAX_MOVE_FRAME_LEN, MessageError, MoveConnection, MoveReceiver, PeerAddress};
use connect_store::StoreError;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use zeroize::{Zeroize, ZeroizeOnDrop};

/// Number of the protocol.
const VERSION: u16 = 1;

/// Largest part of a file or of a piece in one frame.
const PART_LEN: u32 = 256 * 1024;
const _: () = assert!(PART_LEN as usize + 16 <= MAX_MOVE_FRAME_LEN);

/// Largest list, for about a million and a half of files.
const MAX_LISTING_LEN: u64 = 64 * 1024 * 1024;

/// Largest piece of the database. Real ones have at most a few megabytes.
const MAX_PIECE_LEN: u64 = 256 * 1024 * 1024;

/// How many bytes have been transferred.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MoveProgress {
    /// Bytes on the new device.
    pub done: u64,
    /// Bytes in total, as far as known.
    pub total: u64,
}

/// Why a move does not go on. Unless it says otherwise, the device tries again by
/// itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum MoveProblem {
    /// There is no connection to the other device.
    Unreachable,
    /// The connection ended in the middle.
    Interrupted,
    /// The new device does not accept the code: it has expired, was used by another
    /// device or belongs to an earlier start of the app. The move is over unless the
    /// owner reads a new code.
    CodeRefused,
    /// The app on the new device is older than the one on the old device and has to
    /// be updated.
    NewDeviceOutdated,
    /// This device cannot read or write its own data, for example because the disk
    /// is full.
    Storage,
    /// What arrived cannot be used.
    Unusable,
}

/// What the new device shows and the old one reads: where the new device is, and a
/// secret that is good for one move within a few minutes.
///
/// Its text contains the secret and the IP addresses of the device.
#[derive(Clone, PartialEq, Eq)]
pub struct MoveCode {
    address: PeerAddress,
    secret: MoveSecret,
}

/// The text is not a [`MoveCode`] of this version.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum InvalidMoveCode {
    /// It is something else, or a part is missing.
    #[error("not a code for moving a profile")]
    Malformed,
    /// A newer version of the app made it.
    #[error("the code was made by a newer version")]
    NewerVersion,
}

/// Not a link: nothing outside of the app may begin a move.
const PREFIX: &str = "connect-move:";
const CODE_VERSION: &str = "1";

/// More addresses would make the picture hard to read.
const MAX_CODE_RELAYS: usize = 2;
const MAX_CODE_DIRECT: usize = 8;

impl MoveCode {
    fn new(address: &PeerAddress, secret: MoveSecret) -> Self {
        let mut relays = address.relays().to_vec();
        relays.truncate(MAX_CODE_RELAYS);
        let mut direct = address.direct().to_vec();
        direct.truncate(MAX_CODE_DIRECT);
        Self {
            address: PeerAddress::new(address.node(), relays, direct),
            secret,
        }
    }

    /// The code as text, for a picture or for copying by hand.
    #[must_use]
    pub fn to_text(&self) -> String {
        let secret = self.secret.to_text();
        format!("{PREFIX}{CODE_VERSION}.{}.{}", *secret, self.address)
    }
}

impl FromStr for MoveCode {
    type Err = InvalidMoveCode;

    /// Reads what [`to_text`](Self::to_text) wrote. Spaces and line breaks are
    /// ignored, because they get into copied text.
    fn from_str(text: &str) -> Result<Self, InvalidMoveCode> {
        const MAX_LEN: usize = 4096;
        if text.len() > MAX_LEN {
            return Err(InvalidMoveCode::Malformed);
        }
        let text: String = text.chars().filter(|c| !c.is_whitespace()).collect();
        let malformed = InvalidMoveCode::Malformed;
        let content = text.strip_prefix(PREFIX).ok_or(malformed)?;
        let (version, content) = content.split_once('.').ok_or(malformed)?;
        if version != CODE_VERSION {
            let is_number = version.parse::<u16>().is_ok();
            return Err(if is_number {
                InvalidMoveCode::NewerVersion
            } else {
                malformed
            });
        }
        let (secret, address) = content.split_once('.').ok_or(malformed)?;
        Ok(Self {
            secret: MoveSecret::from_text(secret).ok_or(malformed)?,
            address: address.parse().map_err(|_| malformed)?,
        })
    }
}

/// Shows neither the secret nor the addresses.
impl fmt::Debug for MoveCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MoveCode")
            .field("node", &self.address.node())
            .finish_non_exhaustive()
    }
}

/// The first frame of the old device.
#[derive(Serialize, Deserialize)]
struct Hello {
    version: u16,
    /// Version of the tables from which the pieces are made.
    schema: u32,
    secret: MoveSecret,
    /// The device record of the old device. It names the profile and proves that the
    /// device at the other end belongs to it.
    record: Vec<u8>,
    /// What the owner calls themselves, to be shown on the new device.
    name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum Reply {
    Welcome,
    Refused(Refusal),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum Refusal {
    /// The secret is not valid. The reason is not given.
    Code,
    /// The new device cannot read what the old one would send.
    Outdated,
}

/// A file or a piece of the database.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
struct Blob {
    hash: ContentHash,
    len: u64,
}

/// Everything that belongs to the profile at one moment.
#[derive(Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Listing {
    /// The old device has paused, so nothing will be added.
    is_final: bool,
    /// In the order in which they have to be put together.
    pieces: Vec<Blob>,
    files: Vec<Blob>,
}

impl Listing {
    fn total(&self) -> u64 {
        let blobs = self.pieces.iter().chain(&self.files);
        blobs.fold(0, |sum, blob| sum.saturating_add(blob.len))
    }
}

/// What the new device says after the reply.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Request {
    /// How much is missing. First after a listing.
    Missing { bytes: u64 },
    /// Asks for a piece, by its place in the listing.
    Piece { index: u32 },
    /// Asks for a file from `offset` on.
    File { index: u32, offset: u64 },
    /// Everything in the listing is stored. After the final one: the profile is
    /// complete and checked.
    Complete,
    /// The new device acts for the profile now, with this record.
    Taken { record: Vec<u8> },
}

/// What the old device says after the reply. Requests are answered in their order,
/// each with parts and an end.
#[derive(Serialize, Deserialize)]
enum Answer {
    /// The bytes of a [`Listing`] follow as parts.
    Listing {
        len: u64,
    },
    Part(Vec<u8>),
    End,
    /// The file is gone or cannot be read.
    Unavailable,
    Release(ReleasedKey),
}

/// The secret key of the profile on its way.
#[derive(Zeroize, ZeroizeOnDrop, Serialize, Deserialize)]
struct ReleasedKey([u8; 32]);

fn encode(frame: &impl Serialize) -> Vec<u8> {
    postcard::to_stdvec(frame).expect("serialising to memory cannot fail")
}

fn decode<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, Broken> {
    match postcard::take_from_bytes(bytes) {
        Ok((frame, [])) => Ok(frame),
        _ => Err(Broken::Protocol),
    }
}

async fn tell(conn: &mut MoveConnection, frame: &impl Serialize) -> Result<(), Broken> {
    Ok(conn.send(&encode(frame)).await?)
}

async fn hear<T: DeserializeOwned>(receiver: &mut MoveReceiver) -> Result<T, Broken> {
    decode(&receiver.recv().await?)
}

/// Why a connection cannot go on.
#[derive(Debug)]
enum Broken {
    Connection,
    /// The peer does not follow the protocol.
    Protocol,
    /// Something of this device.
    Own(crate::Error),
}

impl From<MessageError> for Broken {
    fn from(error: MessageError) -> Self {
        match error {
            MessageError::Closed(_) => Self::Connection,
            _ => Self::Protocol,
        }
    }
}

macro_rules! own_errors {
    ($($error:ty),+) => {$(
        impl From<$error> for Broken {
            fn from(error: $error) -> Self {
                Self::Own(error.into())
            }
        }
    )+};
}
own_errors!(crate::Error, StoreError, std::io::Error);

impl Broken {
    fn problem(&self) -> MoveProblem {
        match self {
            Self::Connection => MoveProblem::Interrupted,
            Self::Protocol => MoveProblem::Unusable,
            Self::Own(_) => MoveProblem::Storage,
        }
    }
}

/// A place at which a test can stop a device, to see what happens if the app ends
/// right there.
#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Step {
    /// Old and new: the new device has accepted the old one.
    Welcomed,
    /// Old: an attempt has failed, and nothing follows from it yet.
    Stopped,
    /// Old: a part of a file is on its way.
    PartSent,
    /// Old: no contact is connected any more.
    Paused,
    /// Old: the new device has everything.
    Finished,
    /// Old: the note about the release is stored, the key not sent.
    Released,
    /// Old: the key is sent.
    KeySent,
    /// New: a part of a file is on the disk.
    PartStored,
    /// New: everything has arrived and is not put together.
    Collected,
    /// New: the profile is put together, and the old device does not know it.
    Assembled,
    /// New: the key is there and not stored.
    KeyReceived,
}

#[cfg(test)]
pub(crate) struct Checkpoint {
    stop_at: tokio::sync::watch::Sender<Option<Step>>,
    waits: tokio::sync::watch::Sender<Option<Step>>,
}

#[cfg(test)]
impl Default for Checkpoint {
    fn default() -> Self {
        Self {
            stop_at: tokio::sync::watch::Sender::new(None),
            waits: tokio::sync::watch::Sender::new(None),
        }
    }
}

#[cfg(test)]
impl Checkpoint {
    /// Called by the code under test.
    async fn pass(&self, step: Step) {
        let mut stop_at = self.stop_at.subscribe();
        if *stop_at.borrow() == Some(step) {
            self.waits.send_replace(Some(step));
            let _ = stop_at.wait_for(|stop| *stop != Some(step)).await;
        }
    }

    pub(crate) fn stop_at(&self, step: Step) {
        self.stop_at.send_replace(Some(step));
    }

    pub(crate) fn go_on(&self) {
        self.stop_at.send_replace(None);
    }

    pub(crate) async fn reached(&self, step: Step) {
        let mut waits = self.waits.subscribe();
        let _ = waits.wait_for(|waits| *waits == Some(step)).await;
    }
}

/// Takes every blob once, however often it is listed.
fn unique(blobs: &[Blob]) -> impl Iterator<Item = (u32, Blob)> {
    let mut seen = HashSet::new();
    let numbered = (0..).zip(blobs.iter().copied());
    numbered.filter(move |(_, blob)| seen.insert(blob.hash))
}

#[cfg(test)]
mod tests {
    use connect_net::DeviceKey;

    use super::*;

    fn code() -> MoveCode {
        let node = DeviceKey::from_secret_bytes(&[1; 32]).node_id();
        let relays = [
            "https://a.example",
            "https://b.example",
            "https://c.example",
        ];
        let relays = relays.map(|relay| relay.parse().unwrap()).to_vec();
        let direct = (1..=20).map(|port| ([192, 168, 1, 7], port).into());
        let address = PeerAddress::new(node, relays, direct.collect());
        MoveCode::new(&address, MoveSecret::generate().unwrap())
    }

    #[test]
    fn a_code_survives_as_text_and_stays_short() {
        let code = code();
        let text = code.to_text();
        assert_eq!(text.parse(), Ok(code.clone()));
        assert!(text.len() < 450, "{}", text.len());
        assert_eq!(code.address.relays().len(), MAX_CODE_RELAYS);
        assert_eq!(code.address.direct().len(), MAX_CODE_DIRECT);
        let (start, end) = text.split_at(40);
        assert_eq!(format!(" {start}\r\n {end}\n").parse(), Ok(code.clone()));

        let shown = format!("{code:?}");
        assert!(!shown.contains(code.secret.to_text().as_str()) && !shown.contains("192"));
    }

    #[test]
    fn other_text_is_no_code() {
        let text = code().to_text();
        let newer = text.replacen("connect-move:1.", "connect-move:2.", 1);
        assert_eq!(
            newer.parse::<MoveCode>(),
            Err(InvalidMoveCode::NewerVersion)
        );
        for bad in [
            "",
            "connect-move:",
            "connect-move:x.y",
            "connect://invite/AgX",
            &text[1..],
            &text[..text.len() - 1],
            &text.replace("connect-move:", "connect://move/"),
            &"a".repeat(10_000),
        ] {
            let read = bad.parse::<MoveCode>();
            assert_eq!(read, Err(InvalidMoveCode::Malformed), "{bad}");
        }
    }
}
