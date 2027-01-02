//! What two approved contacts say to each other.
//!
//! Every message of [`Connection::send_message`] is a kind, two bytes with the
//! high one first, and a body in the postcard format. Two rules let versions
//! differ:
//!
//! - A message of an unknown kind is ignored.
//! - Bytes after the known fields of a body are ignored, so a later version may
//!   append fields.
//!
//! Anything else that cannot be read is a violation and ends the connection.
//!
//! | Kind | Message | Meaning |
//! |---|---|---|
//! | `0x0001` | [`Hello`] | First message of each side |
//! | `0x0002` | [`Outdated`] | Instead of a hello: the peer's profile has moved on |
//! | `0x0100` | [`ConversationEvent`] | An event of the delivery queue |
//! | `0x0101` | [`Acknowledgement`] | Events that are stored |
//! | `0x0200` | [`FileRequest`] | Asks for a part of a file |
//! | `0x0201` | [`FilePart`] | The answer |
//! | `0x0202` | [`FileUnavailable`] | The other answer, without a reason |
//! | `0x04..` | [`GroupWire`] | What concerns [groups](crate::groups) |
//! | `0x0602` | [`Whereabouts`] | How to find the sender after a change of device |
//!
//! The control of calls follows the same rules, but travels as signals, see
//! [`Connection::send_signal`], so that it does not wait behind files:
//!
//! | Kind | Signal | Meaning |
//! |---|---|---|
//! | `0x0300` | [`Offer`] | The sender calls |
//! | `0x0301` | [`Signal::Ringing`] | The other device has told its owner |
//! | `0x0302` | [`Accept`] | The call begins |
//! | `0x0303` | [`End`] | The call is over, or was refused, with the reason |
//! | `0x0304` | [`Sources`] | Whether microphone and camera are on |
//! | `0x0305` | [`Recording`] | Whether the sender keeps what is heard in the call |
//! | `0x0500` | [`Signal::Typing`] | The sender is writing a message |
//!
//! Version 1 knows no signals and never reads them, so nothing is sent to it. An app that does
//! not know [`Signal::Typing`] ignores it, so it has no version of its own.
//!
//! The recipient of a file always asks for it, so nothing is transferred that
//! it does not need. Parts are answered in the order of the requests.
//!
//! [`Connection::send_message`]: connect_net::Connection::send_message
//! [`Connection::send_signal`]: connect_net::Connection::send_signal

use connect_core::content_store::ContentHash;
use connect_store::EventId;
use serde::{Deserialize, Serialize};

use crate::groups::wire::GroupWire;

/// Number of this protocol. It grows when a new kind or field appears that the
/// other side should know about before it is used.
pub(crate) const VERSION: u16 = 6;

/// The first version that shows that the other side records a call. Nobody may record
/// a call with an older one.
pub(crate) const FIRST_WITH_RECORDING: u16 = 6;

/// The first version that keeps what it takes to find a contact who has moved.
/// An older one is not given it.
pub(crate) const FIRST_WITH_WHEREABOUTS: u16 = 5;

/// The first version that knows a pinned message. A pin is not sent to an older one.
pub(crate) const FIRST_WITH_PINS: u16 = 4;

/// The first version that can make calls.
pub(crate) const FIRST_WITH_CALLS: u16 = 2;

/// The first version that knows groups. Nothing about them is sent to an older one.
pub(crate) const FIRST_WITH_GROUPS: u16 = 3;

/// More codecs than this in an offer are ignored.
const MAX_CODECS: usize = 16;

/// Largest part of a file in one message.
pub(crate) const MAX_PART_LEN: u32 = 64 * 1024;

/// File requests that may wait for an answer at the same time. More of them are
/// a violation.
pub(crate) const MAX_FILE_REQUESTS: usize = 64;

/// Events that may wait for an acknowledgement at the same time.
pub(crate) const MAX_UNACKNOWLEDGED: usize = 32;

const HELLO: u16 = 0x0001;
const OUTDATED: u16 = 0x0002;
const EVENT: u16 = 0x0100;
const ACKNOWLEDGEMENT: u16 = 0x0101;
const FILE_REQUEST: u16 = 0x0200;
const FILE_PART: u16 = 0x0201;
const FILE_UNAVAILABLE: u16 = 0x0202;
const OFFER: u16 = 0x0300;
const RINGING: u16 = 0x0301;
const ACCEPT: u16 = 0x0302;
const END: u16 = 0x0303;
const SOURCES: u16 = 0x0304;
const RECORDING: u16 = 0x0305;
const TYPING: u16 = 0x0500;
const PHOTO: u16 = 0x0600;
const CARD: u16 = 0x0601;
const WHEREABOUTS: u16 = 0x0602;

/// The most characters that somebody says about themselves.
pub const MAX_ABOUT_CHARS: usize = 200;

/// What the sender says about themselves.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Card {
    /// Nothing if they no longer say anything.
    pub about: String,
}

/// Whether this may be said about oneself, or nothing.
pub(crate) fn is_about(text: &str) -> bool {
    text.chars().count() <= MAX_ABOUT_CHARS && !text.chars().any(|c| c.is_control() && c != '\n')
}

/// The largest picture of oneself that is sent or kept.
const MAX_PHOTO_LEN: usize = 48 * 1024;

/// What the sender shows as their picture.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Photo {
    /// A JPEG, or nothing if they no longer show one.
    pub jpeg: Vec<u8>,
}

/// Whether this may be somebody's picture, or the absence of one.
pub(crate) fn is_photo(bytes: &[u8]) -> bool {
    bytes.is_empty() || bytes.len() <= MAX_PHOTO_LEN && bytes.starts_with(&[0xFF, 0xD8, 0xFF])
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Hello {
    pub version: u16,
    /// What the sender calls themselves.
    pub name: String,
    /// The text form of the sender's `PeerAddress`.
    pub address: String,
}

/// Carries the newer record itself. It is signed by the recipient's own
/// profile, so a contact cannot make a device lock itself without cause.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Outdated {
    pub record: Vec<u8>,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ConversationEvent {
    /// Repeated outside of `event`, so that it can be acknowledged even if this
    /// version cannot read the rest.
    pub id: EventId,
    pub event: Vec<u8>,
    /// The message in it is to make no sound. It follows the rest in one byte, which
    /// older versions pass over.
    #[serde(skip)]
    pub quiet: bool,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Acknowledgement {
    pub event: EventId,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct FileRequest {
    pub hash: ContentHash,
    pub offset: u64,
    pub len: u32,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct FilePart {
    pub hash: ContentHash,
    pub offset: u64,
    pub data: Vec<u8>,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct FileUnavailable {
    pub hash: ContentHash,
}

/// What finds the notes that the sender writes for the recipient, see
/// [`connect_net::BeaconPointer`].
#[derive(PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Whereabouts {
    pub key: [u8; 32],
    pub secret: [u8; 32],
}

impl Whereabouts {
    pub(crate) fn pointer(&self) -> [u8; 64] {
        let mut pointer = [0; 64];
        pointer[..32].copy_from_slice(&self.key);
        pointer[32..].copy_from_slice(&self.secret);
        pointer
    }
}

impl From<[u8; 64]> for Whereabouts {
    fn from(pointer: [u8; 64]) -> Self {
        let mut told = Self {
            key: [0; 32],
            secret: [0; 32],
        };
        told.key.copy_from_slice(&pointer[..32]);
        told.secret.copy_from_slice(&pointer[32..]);
        told
    }
}

impl std::fmt::Debug for Whereabouts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Whereabouts").finish_non_exhaustive()
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Message {
    Hello(Hello),
    Outdated(Outdated),
    Event(ConversationEvent),
    Acknowledgement(Acknowledgement),
    FileRequest(FileRequest),
    FilePart(FilePart),
    FileUnavailable(FileUnavailable),
    Photo(Photo),
    Card(Card),
    Group(GroupWire),
    Whereabouts(Whereabouts),
}

/// Names a call on the way. The caller picks it at random.
pub(crate) type WireId = [u8; 16];

/// Codecs and pictures are plain numbers, so that a newer version can add some.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Offer {
    pub id: WireId,
    /// Tells the datagrams of this call from those of earlier ones on the
    /// connection: `Config::call`.
    pub number: u16,
    pub video: bool,
    /// What the caller can both encode and decode, the best first.
    pub codecs: Vec<u8>,
    /// The largest picture for which the caller has a decoder.
    pub best_video: u8,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Accept {
    pub id: WireId,
    /// Repeats the number of the offer that is meant, in case there were several.
    pub number: u16,
    /// Whether the camera of the called person is on.
    pub video: bool,
    /// One of the offered codecs, or 0 if there is none in common.
    pub codec: u8,
    pub best_video: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct End {
    pub id: WireId,
    /// One of [`reason`]. An unknown one ends the call as well.
    pub reason: u8,
}

/// Why a call is over.
pub(crate) mod reason {
    /// One of the two hung up.
    pub(crate) const HUNG_UP: u8 = 1;
    pub(crate) const DECLINED: u8 = 2;
    /// The called person is in another call.
    pub(crate) const BUSY: u8 = 3;
    /// The caller gave up.
    pub(crate) const CANCELLED: u8 = 4;
    pub(crate) const TIMEOUT: u8 = 5;
    /// The device cannot make calls.
    pub(crate) const UNSUPPORTED: u8 = 6;
    /// Both called at once, and the call of the recipient goes on.
    pub(crate) const REPLACED: u8 = 7;
    pub(crate) const FAILED: u8 = 8;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Sources {
    pub id: WireId,
    pub muted: bool,
    pub camera: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Recording {
    pub id: WireId,
    pub on: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Signal {
    Offer(Offer),
    Ringing(WireId),
    Accept(Accept),
    End(End),
    Sources(Sources),
    Recording(Recording),
    /// Repeated while the person goes on. Nothing says that they have stopped.
    Typing,
}

impl Signal {
    pub(crate) fn encode(&self) -> Vec<u8> {
        match self {
            Self::Offer(body) => frame(OFFER, body),
            Self::Ringing(id) => frame(RINGING, id),
            Self::Accept(body) => frame(ACCEPT, body),
            Self::End(body) => frame(END, body),
            Self::Sources(body) => frame(SOURCES, body),
            Self::Recording(body) => frame(RECORDING, body),
            Self::Typing => frame(TYPING, &()),
        }
    }

    /// Returns nothing for a signal that a newer version may understand.
    pub(crate) fn decode(bytes: &[u8]) -> Result<Option<Self>, Violation> {
        let (kind, body) = bytes.split_first_chunk().ok_or(Violation)?;
        Ok(Some(match u16::from_be_bytes(*kind) {
            OFFER => {
                let mut offer: Offer = read(body)?;
                offer.codecs.truncate(MAX_CODECS);
                Self::Offer(offer)
            }
            RINGING => Self::Ringing(read(body)?),
            ACCEPT => Self::Accept(read(body)?),
            END => Self::End(read(body)?),
            SOURCES => Self::Sources(read(body)?),
            RECORDING => Self::Recording(read(body)?),
            TYPING => Self::Typing,
            _ => return Ok(None),
        }))
    }
}

/// The peer sent something that no version of this protocol allows.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Violation;

impl Message {
    pub(crate) fn encode(&self) -> Vec<u8> {
        match self {
            Self::Hello(body) => frame(HELLO, body),
            Self::Outdated(body) => frame(OUTDATED, body),
            Self::Event(body) => {
                let mut bytes = frame(EVENT, body);
                if body.quiet {
                    bytes.push(1);
                }
                bytes
            }
            Self::Acknowledgement(body) => frame(ACKNOWLEDGEMENT, body),
            Self::FileRequest(body) => frame(FILE_REQUEST, body),
            Self::FilePart(body) => frame(FILE_PART, body),
            Self::FileUnavailable(body) => frame(FILE_UNAVAILABLE, body),
            Self::Photo(body) => frame(PHOTO, body),
            Self::Card(body) => frame(CARD, body),
            Self::Group(message) => message.encode(),
            Self::Whereabouts(body) => frame(WHEREABOUTS, body),
        }
    }

    /// Returns nothing for a message that a newer version may understand.
    pub(crate) fn decode(bytes: &[u8]) -> Result<Option<Self>, Violation> {
        let (kind, body) = bytes.split_first_chunk().ok_or(Violation)?;
        Ok(Some(match u16::from_be_bytes(*kind) {
            HELLO => Self::Hello(read(body)?),
            OUTDATED => Self::Outdated(read(body)?),
            EVENT => {
                let (mut event, later_fields) =
                    postcard::take_from_bytes::<ConversationEvent>(body).map_err(|_| Violation)?;
                event.quiet = later_fields.first() == Some(&1);
                Self::Event(event)
            }
            ACKNOWLEDGEMENT => Self::Acknowledgement(read(body)?),
            FILE_REQUEST => {
                let request: FileRequest = read(body)?;
                if !(1..=MAX_PART_LEN).contains(&request.len) {
                    return Err(Violation);
                }
                Self::FileRequest(request)
            }
            FILE_PART => {
                let part: FilePart = read(body)?;
                if part.data.is_empty() || part.data.len() > MAX_PART_LEN as usize {
                    return Err(Violation);
                }
                Self::FilePart(part)
            }
            FILE_UNAVAILABLE => Self::FileUnavailable(read(body)?),
            WHEREABOUTS => Self::Whereabouts(read(body)?),
            CARD => {
                let card: Card = read(body)?;
                // A newer version may allow more.
                if !is_about(&card.about) {
                    return Ok(None);
                }
                Self::Card(card)
            }
            PHOTO => {
                let photo: Photo = read(body)?;
                // Another kind of picture may be what a newer version sends.
                if !is_photo(&photo.jpeg) {
                    return Ok(None);
                }
                Self::Photo(photo)
            }
            kind => return Ok(GroupWire::decode(kind, body)?.map(Self::Group)),
        }))
    }
}

pub(crate) fn frame(kind: u16, body: &impl Serialize) -> Vec<u8> {
    // Appending to a Vec cannot fail and these types use no serde feature that
    // postcard lacks, so no input can reach this panic.
    postcard::to_extend(body, kind.to_be_bytes().to_vec()).expect("in-memory types serialise")
}

pub(crate) fn read<'a, T: Deserialize<'a>>(body: &'a [u8]) -> Result<T, Violation> {
    match postcard::take_from_bytes(body) {
        Ok((message, _later_fields)) => Ok(message),
        Err(_) => Err(Violation),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(len: u32) -> Message {
        Message::FileRequest(FileRequest {
            hash: ContentHash::from_bytes([7; 32]),
            offset: 5,
            len,
        })
    }

    #[test]
    fn a_newer_version_can_add_kinds_and_fields() {
        assert_eq!(Message::decode(&[0x03, 0x00, 1, 2, 3]), Ok(None));
        assert_eq!(Message::decode(&[0xff, 0xff]), Ok(None));

        let mut bytes = request(10).encode();
        assert_eq!(bytes[..2], [0x02, 0x00]);
        bytes.extend([1, 2, 3]);
        assert_eq!(Message::decode(&bytes), Ok(Some(request(10))));
    }

    #[test]
    fn signals_follow_the_same_rules() {
        let id = [7; 16];
        let offer = Offer {
            id,
            number: 3,
            video: true,
            codecs: vec![1; 300],
            best_video: 6,
        };
        let mut shortened = offer.clone();
        shortened.codecs.truncate(MAX_CODECS);
        let accept = Accept {
            id,
            number: 3,
            video: false,
            codec: 1,
            best_video: 6,
        };
        let (muted, camera) = (true, false);
        let cases = [
            (Signal::Offer(offer), Signal::Offer(shortened)),
            (Signal::Ringing(id), Signal::Ringing(id)),
            (Signal::Accept(accept.clone()), Signal::Accept(accept)),
            (
                Signal::End(End { id, reason: 99 }),
                Signal::End(End { id, reason: 99 }),
            ),
            (
                Signal::Sources(Sources { id, muted, camera }),
                Signal::Sources(Sources { id, muted, camera }),
            ),
            (
                Signal::Recording(Recording { id, on: true }),
                Signal::Recording(Recording { id, on: true }),
            ),
        ];
        for (signal, expected) in cases {
            let mut bytes = signal.encode();
            assert!(bytes.len() <= connect_net::MAX_SIGNAL_LEN);
            for len in [0, 1, 2, bytes.len() - 1] {
                assert_eq!(Signal::decode(&bytes[..len]), Err(Violation), "{len}");
            }
            bytes.extend([1, 2, 3]);
            assert_eq!(Signal::decode(&bytes), Ok(Some(expected)));
        }
        assert_eq!(Signal::decode(&[0x03, 0xff, 1]), Ok(None));
        assert_eq!(Signal::Typing.encode(), [0x05, 0x00]);
        assert_eq!(Signal::decode(&[0x05, 0x00, 1]), Ok(Some(Signal::Typing)));
        // As a message it is one of an unknown kind.
        assert_eq!(Message::decode(&Signal::Ringing(id).encode()), Ok(None));
    }

    #[test]
    fn unreadable_messages_are_violations() {
        let whole = request(10).encode();
        for len in [0, 1, 2, whole.len() - 1] {
            assert_eq!(Message::decode(&whole[..len]), Err(Violation), "{len}");
        }
        for len in [0, MAX_PART_LEN + 1] {
            assert_eq!(Message::decode(&request(len).encode()), Err(Violation));
        }
    }

    #[test]
    fn a_quiet_event_says_so_after_the_rest() {
        let event = |quiet| {
            Message::Event(ConversationEvent {
                id: EventId::from_bytes([1; 16]),
                event: vec![7; 3],
                quiet,
            })
        };
        let (loud, quiet) = (event(false).encode(), event(true).encode());
        // A version that knows nothing of it reads the same and passes over the rest.
        assert_eq!(quiet[..loud.len()], loud[..]);
        assert_eq!(Message::decode(&loud), Ok(Some(event(false))));
        assert_eq!(Message::decode(&quiet), Ok(Some(event(true))));
    }

    #[test]
    fn the_largest_event_fits_into_one_message() {
        let event = Message::Event(ConversationEvent {
            id: EventId::from_bytes([1; 16]),
            event: vec![0; connect_store::MAX_EVENT_LEN],
            quiet: true,
        });
        assert!(event.encode().len() <= connect_net::MAX_MESSAGE_LEN);
    }
}
