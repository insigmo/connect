//! What members write into their message chains.

use std::fmt;

use connect_core::group_log::EntryHash;
use serde::{Deserialize, Serialize};

use super::{
    board::Stroke,
    rules::{GroupRules, is_channel_name},
};
use crate::{
    Attachment, InvalidContent, MAX_ATTACHMENTS, MAX_REACTION_LEN, MAX_TEXT_LEN, StoreError,
    event::{Redacted, is_file_name},
};

/// Most texts of one message, with the first one.
pub const MAX_GROUP_VERSIONS: usize = 1000;

/// What a member writes in a message to a group.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupContent {
    /// The text, or the caption of the attachments.
    pub text: String,
    /// Files in the order chosen by the author.
    pub attachments: Vec<Attachment>,
    /// The message that this one answers.
    pub reply_to: Option<EntryHash>,
    /// The channel it was written in, or nothing. It follows the change it is part
    /// of, which older versions pass over.
    #[serde(skip)]
    pub channel: Option<String>,
}

impl GroupContent {
    /// A message that is only text.
    #[must_use]
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            ..Self::default()
        }
    }
}

impl fmt::Debug for GroupContent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GroupContent")
            .field("text", &Redacted(&self.text))
            .field("attachments", &self.attachments)
            .field("reply_to", &self.reply_to)
            .field("channel", &self.channel.as_deref().map(Redacted))
            .finish()
    }
}

/// One entry of a message chain. A message is named by the hash of its entry.
///
/// Changes of one author are ordered by their place in the chains, so they need no
/// numbers of their own.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum GroupAction {
    Message(GroupContent),
    /// The complete new text of one of the author's messages.
    Edit {
        target: EntryHash,
        text: String,
    },
    /// Removes one of the author's messages for good. The entries named here lose their
    /// content everywhere: the message and its edits.
    Delete {
        target: EntryHash,
        edits: Vec<EntryHash>,
    },
    /// The author's reaction to any message, or nothing to take the last one back.
    Reaction {
        target: EntryHash,
        reaction: Option<String>,
    },
    /// Pins a message for the whole group, or takes the pin away. Older versions keep
    /// the entry without effect.
    Pin {
        target: Option<EntryHash>,
        /// One more than the highest that the author knows. The highest counts.
        revision: u32,
    },
    /// Other rules for the group, of an administrator. Older versions keep the
    /// entry without effect.
    Rules {
        /// An encoded `GroupRules`, so that a later version can add to it.
        rules: Vec<u8>,
        /// As for a pin.
        revision: u32,
    },
    /// A line on the board of the group. Older versions keep the entry without
    /// effect, as the next one.
    Draw(Stroke),
    /// Takes strokes off the board.
    Erase {
        targets: Vec<EntryHash>,
    },
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct GroupChange {
    /// Makes it impossible to check a guess about a deleted text.
    salt: [u8; 16],
    /// When the author claims to have made the change, in Unix seconds.
    pub(crate) sent_at: u64,
    pub(crate) action: GroupAction,
    /// A message that is to make no sound. It follows the rest in one byte, which
    /// older versions pass over.
    #[serde(skip)]
    pub(crate) quiet: bool,
}

impl GroupChange {
    pub(crate) fn new(action: GroupAction, sent_at: u64) -> Result<Self, StoreError> {
        let mut salt = [0; 16];
        getrandom::fill(&mut salt).map_err(StoreError::Random)?;
        Ok(Self {
            salt,
            sent_at,
            action,
            quiet: false,
        })
    }

    pub(crate) fn encode(&self) -> Vec<u8> {
        // As for the events of conversations: nothing can go wrong in memory.
        let mut bytes = postcard::to_stdvec(self).expect("in-memory types always serialise");
        let channel = match &self.action {
            GroupAction::Message(content) => content.channel.as_ref(),
            _ => None,
        };
        // What follows: whether it is quiet, and then the channel.
        if self.quiet || channel.is_some() {
            bytes.push(u8::from(self.quiet));
        }
        if let Some(channel) = channel {
            let name = postcard::to_stdvec(channel).expect("in-memory types always serialise");
            bytes.extend(name);
        }
        bytes
    }

    /// Returns nothing if a newer version wrote it or if it breaks a rule. Such an
    /// entry is kept for the others and has no effect.
    pub(crate) fn decode(payload: &[u8]) -> Option<Self> {
        let (mut change, later_fields) = postcard::take_from_bytes::<Self>(payload).ok()?;
        change.quiet = later_fields.first() == Some(&1);
        if let GroupAction::Message(content) = &mut change.action {
            let name = later_fields.get(1..).filter(|rest| !rest.is_empty());
            let name = name.and_then(|rest| postcard::take_from_bytes::<String>(rest).ok());
            content.channel = name
                .map(|(name, _)| name)
                .filter(|name| is_channel_name(name));
        }
        change.action.validate().is_ok().then_some(change)
    }
}

impl GroupAction {
    pub(crate) fn validate(&self) -> Result<(), InvalidContent> {
        let check = |valid: bool, error| if valid { Ok(()) } else { Err(error) };
        let is_short = |text: &str| check(text.len() <= MAX_TEXT_LEN, InvalidContent::TextTooLong);
        match self {
            Self::Message(GroupContent {
                text, attachments, ..
            }) => {
                let is_empty = text.is_empty() && attachments.is_empty();
                check(!is_empty, InvalidContent::Empty)?;
                is_short(text)?;
                let few = attachments.len() <= MAX_ATTACHMENTS;
                check(few, InvalidContent::TooManyAttachments)?;
                let named = attachments.iter().all(|a| is_file_name(&a.file_name));
                check(named, InvalidContent::FileName)
            }
            Self::Edit { text, .. } => is_short(text),
            Self::Pin { .. } | Self::Erase { .. } => Ok(()),
            Self::Draw(stroke) => check(stroke.is_valid(), InvalidContent::Stroke),
            Self::Rules { rules, .. } => check(
                GroupRules::decode(rules).is_some(),
                InvalidContent::TextTooLong,
            ),
            Self::Delete { edits, .. } => check(
                edits.len() < MAX_GROUP_VERSIONS,
                InvalidContent::TooManyEdits,
            ),
            Self::Reaction { reaction, .. } => {
                let is_fine = |r: &String| !r.is_empty() && r.len() <= MAX_REACTION_LEN;
                let valid = reaction.as_ref().is_none_or(is_fine);
                check(valid, InvalidContent::Reaction)
            }
        }
    }

    /// Whether this removes the content of the entry `hash`.
    pub(crate) fn erases(&self, hash: &EntryHash) -> bool {
        matches!(self, Self::Delete { target, edits } if target == hash || edits.contains(hash))
    }
}

#[cfg(test)]
mod tests {
    use super::super::rules::MAX_CHANNEL_LEN;
    use connect_core::{content_store::ContentHash, group_log::MAX_PAYLOAD_LEN};

    use super::*;
    use crate::MAX_FILE_NAME_LEN;

    #[test]
    fn everything_that_is_allowed_fits_into_an_entry() {
        let file = |number| Attachment {
            hash: ContentHash::from_bytes([number; 32]),
            file_name: "x".repeat(MAX_FILE_NAME_LEN),
            size: u64::MAX,
        };
        let hash = EntryHash::from_bytes([1; 32]);
        let largest = GroupAction::Message(GroupContent {
            text: "x".repeat(MAX_TEXT_LEN),
            attachments: vec![file(1); MAX_ATTACHMENTS],
            reply_to: Some(hash),
            channel: Some("x".repeat(MAX_CHANNEL_LEN)),
        });
        let delete = GroupAction::Delete {
            target: hash,
            edits: vec![hash; MAX_GROUP_VERSIONS - 1],
        };
        for action in [largest, delete] {
            let change = GroupChange::new(action, u64::MAX).unwrap();
            let payload = change.encode();
            assert!(payload.len() <= MAX_PAYLOAD_LEN);
            assert!(GroupChange::decode(&payload) == Some(change));
        }
    }

    #[test]
    fn the_channel_follows_where_older_versions_do_not_look() {
        let content = GroupContent {
            channel: Some("News".to_owned()),
            ..GroupContent::text("hello")
        };
        let mut change = GroupChange::new(GroupAction::Message(content), 1).unwrap();
        for quiet in [false, true] {
            change.quiet = quiet;
            let payload = change.encode();
            assert!(GroupChange::decode(&payload).as_ref() == Some(&change));
            let (_, later) = postcard::take_from_bytes::<GroupChange>(&payload).unwrap();
            assert_eq!(later.first(), Some(&u8::from(quiet)));
        }
    }

    #[test]
    fn bad_and_unknown_changes_are_none() {
        let target = EntryHash::from_bytes([1; 32]);
        for action in [
            GroupAction::Message(GroupContent::default()),
            GroupAction::Reaction {
                target,
                reaction: Some(String::new()),
            },
        ] {
            let change = GroupChange::new(action, 1).unwrap();
            assert!(GroupChange::decode(&change.encode()).is_none());
        }
        let mut payload = vec![0; 16];
        payload.extend([1, 200, 1]);
        assert!(GroupChange::decode(&payload).is_none());
    }
}
