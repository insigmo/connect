//! What members of a group say to each other, over an ordinary connection between two
//! contacts or over a [`MemberLink`](connect_net::MemberLink).
//!
//! The rules are those of the [protocol](crate::protocol): unknown kinds and fields after
//! the known ones are ignored.
//!
//! | Kind | Message | Meaning |
//! |---|---|---|
//! | `0x0400` | [`GroupHave`] | How long the chains are that the sender has |
//! | `0x0401` | [`GroupRequest`] | Asks for entries of a chain |
//! | `0x0402` | [`GroupEntries`] | The answer, possibly empty |
//! | `0x0403` | [`GroupFileRequest`] | Asks for a part of a file |
//! | `0x0404` | [`GroupFilePart`] | The answer |
//! | `0x0405` | [`GroupFileUnavailable`] | The other answer, without a reason |
//!
//! A `GroupHave` names only what has changed since the last one. For the author of a
//! chain it is the acknowledgement as well.

use connect_core::{
    content_store::ContentHash,
    group_log::{ChainId, GroupId, GroupNonce},
    identity::ProfileId,
};
use connect_store::GroupItem;
use serde::{Deserialize, Serialize};

use crate::protocol::{MAX_PART_LEN, Violation, frame, read};

/// Entries are sent in portions of about this size, in bytes. One that is larger comes
/// alone.
pub(crate) const PORTION_LEN: usize = 128 * 1024;

const HAVE: u16 = 0x0400;
const REQUEST: u16 = 0x0401;
const ENTRIES: u16 = 0x0402;
const FILE_REQUEST: u16 = 0x0403;
const FILE_PART: u16 = 0x0404;
const FILE_UNAVAILABLE: u16 = 0x0405;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct GroupHave {
    pub group: GroupId,
    /// These two let a contact who has never heard of the group find out who made it.
    pub creator: ProfileId,
    pub nonce: GroupNonce,
    pub heads: Vec<(ChainId, u64)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct GroupRequest {
    pub group: GroupId,
    pub chain: ChainId,
    /// The first entry that is missing.
    pub from: u64,
}

/// See [`GroupItem`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct WireItem {
    entry: Vec<u8>,
    payload: Option<Vec<u8>>,
    deletion: Option<(Vec<u8>, Vec<u8>)>,
}

impl From<GroupItem> for WireItem {
    fn from(item: GroupItem) -> Self {
        Self {
            entry: item.entry,
            payload: item.payload,
            deletion: item.deletion,
        }
    }
}

impl From<WireItem> for GroupItem {
    fn from(item: WireItem) -> Self {
        Self {
            entry: item.entry,
            payload: item.payload,
            deletion: item.deletion,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct GroupEntries {
    pub group: GroupId,
    pub chain: ChainId,
    pub items: Vec<WireItem>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct GroupFileRequest {
    pub group: GroupId,
    pub hash: ContentHash,
    pub offset: u64,
    pub len: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct GroupFilePart {
    pub group: GroupId,
    pub hash: ContentHash,
    pub offset: u64,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct GroupFileUnavailable {
    pub group: GroupId,
    pub hash: ContentHash,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum GroupWire {
    Have(GroupHave),
    Request(GroupRequest),
    Entries(GroupEntries),
    FileRequest(GroupFileRequest),
    FilePart(GroupFilePart),
    FileUnavailable(GroupFileUnavailable),
}

impl GroupWire {
    pub(crate) fn encode(&self) -> Vec<u8> {
        match self {
            Self::Have(body) => frame(HAVE, body),
            Self::Request(body) => frame(REQUEST, body),
            Self::Entries(body) => frame(ENTRIES, body),
            Self::FileRequest(body) => frame(FILE_REQUEST, body),
            Self::FilePart(body) => frame(FILE_PART, body),
            Self::FileUnavailable(body) => frame(FILE_UNAVAILABLE, body),
        }
    }

    /// Returns nothing for a kind that is not one of these.
    pub(crate) fn decode(kind: u16, body: &[u8]) -> Result<Option<Self>, Violation> {
        Ok(Some(match kind {
            HAVE => Self::Have(read(body)?),
            REQUEST => Self::Request(read(body)?),
            ENTRIES => Self::Entries(read(body)?),
            FILE_REQUEST => {
                let request: GroupFileRequest = read(body)?;
                if !(1..=MAX_PART_LEN).contains(&request.len) {
                    return Err(Violation);
                }
                Self::FileRequest(request)
            }
            FILE_PART => {
                let part: GroupFilePart = read(body)?;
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

/// What somebody who connects over a link sends first: their newest card, as an entry of
/// a group in which both are.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct LinkGreeting {
    pub group: GroupId,
    pub entry: Vec<u8>,
    pub payload: Vec<u8>,
}

#[cfg(test)]
mod tests {
    use connect_core::{
        group_log::{ChainKind, MAX_ENTRY_LEN, MAX_PAYLOAD_LEN},
        group_state::MAX_STARTS,
        identity::ProfileKey,
    };

    use super::*;
    use crate::protocol::Message;

    fn chain() -> ChainId {
        ChainId {
            author: ProfileKey::from_secret_bytes(&[1; 32]).public(),
            period: u32::MAX,
            generation: u64::MAX,
            kind: ChainKind::Messages,
        }
    }

    #[test]
    fn the_largest_messages_fit() {
        let group = GroupId::from_bytes([1; 32]);
        let entry = || vec![1; MAX_ENTRY_LEN];
        let item = WireItem {
            entry: entry(),
            payload: None,
            deletion: Some((entry(), vec![1; MAX_PAYLOAD_LEN])),
        };
        let large = [
            GroupWire::Have(GroupHave {
                group,
                creator: chain().author,
                nonce: [1; 16],
                heads: vec![(chain(), u64::MAX); 2 * MAX_STARTS],
            }),
            GroupWire::Entries(GroupEntries {
                group,
                chain: chain(),
                items: vec![item],
            }),
        ];
        for message in large {
            let bytes = Message::Group(message.clone()).encode();
            assert!(bytes.len() <= connect_net::MAX_MESSAGE_LEN);
            assert_eq!(Message::decode(&bytes), Ok(Some(Message::Group(message))));
        }
    }

    #[test]
    fn groups_follow_the_rules_of_the_protocol() {
        let request = |len| {
            Message::Group(GroupWire::FileRequest(GroupFileRequest {
                group: GroupId::from_bytes([1; 32]),
                hash: ContentHash::from_bytes([2; 32]),
                offset: 7,
                len,
            }))
        };
        let mut bytes = request(5).encode();
        for len in 2..bytes.len() {
            assert_eq!(Message::decode(&bytes[..len]), Err(Violation));
        }
        bytes.extend([1, 2, 3]);
        assert_eq!(Message::decode(&bytes), Ok(Some(request(5))));
        for len in [0, MAX_PART_LEN + 1] {
            assert_eq!(Message::decode(&request(len).encode()), Err(Violation));
        }
        assert_eq!(Message::decode(&[0x04, 0xff, 1]), Ok(None));
    }
}
