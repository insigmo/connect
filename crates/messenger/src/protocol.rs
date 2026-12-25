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
//! | `0x03..` | | Kept for calls |
//! | `0x04..` | | Kept for groups |
//!
//! The recipient of a file always asks for it, so nothing is transferred that
//! it does not need. Parts are answered in the order of the requests.
//!
//! [`Connection::send_message`]: connect_net::Connection::send_message

use connect_core::content_store::ContentHash;
use connect_store::EventId;
use serde::{Deserialize, Serialize};

/// Number of this protocol. It grows when a new kind or field appears that the
/// other side should know about before it is used.
pub(crate) const VERSION: u16 = 1;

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

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Message {
    Hello(Hello),
    Outdated(Outdated),
    Event(ConversationEvent),
    Acknowledgement(Acknowledgement),
    FileRequest(FileRequest),
    FilePart(FilePart),
    FileUnavailable(FileUnavailable),
}

/// The peer sent something that no version of this protocol allows.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Violation;

impl Message {
    pub(crate) fn encode(&self) -> Vec<u8> {
        match self {
            Self::Hello(body) => frame(HELLO, body),
            Self::Outdated(body) => frame(OUTDATED, body),
            Self::Event(body) => frame(EVENT, body),
            Self::Acknowledgement(body) => frame(ACKNOWLEDGEMENT, body),
            Self::FileRequest(body) => frame(FILE_REQUEST, body),
            Self::FilePart(body) => frame(FILE_PART, body),
            Self::FileUnavailable(body) => frame(FILE_UNAVAILABLE, body),
        }
    }

    /// Returns nothing for a message that a newer version may understand.
    pub(crate) fn decode(bytes: &[u8]) -> Result<Option<Self>, Violation> {
        let (kind, body) = bytes.split_first_chunk().ok_or(Violation)?;
        Ok(Some(match u16::from_be_bytes(*kind) {
            HELLO => Self::Hello(read(body)?),
            OUTDATED => Self::Outdated(read(body)?),
            EVENT => Self::Event(read(body)?),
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
            _ => return Ok(None),
        }))
    }
}

fn frame(kind: u16, body: &impl Serialize) -> Vec<u8> {
    // Appending to a Vec cannot fail and these types use no serde feature that
    // postcard lacks, so no input can reach this panic.
    postcard::to_extend(body, kind.to_be_bytes().to_vec()).expect("in-memory types serialise")
}

fn read<'a, T: Deserialize<'a>>(body: &'a [u8]) -> Result<T, Violation> {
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
    fn the_largest_event_fits_into_one_message() {
        let event = Message::Event(ConversationEvent {
            id: EventId::from_bytes([1; 16]),
            event: vec![0; connect_store::MAX_EVENT_LEN],
        });
        assert!(event.encode().len() <= connect_net::MAX_MESSAGE_LEN);
    }
}
