//! What contacts send each other in a 1:1 conversation.

use std::fmt;

use connect_core::{content_store::ContentHash, identity::ProfileId};
use serde::{Deserialize, Serialize};

use crate::StoreError;

/// Longest message text or caption, in bytes.
pub const MAX_TEXT_LEN: usize = 64 * 1024;
/// Most attachments of one message.
pub const MAX_ATTACHMENTS: usize = 100;
/// Longest attachment file name, in bytes.
pub const MAX_FILE_NAME_LEN: usize = 255;
/// Longest reaction, in bytes. One emoji can consist of many code points.
pub const MAX_REACTION_LEN: usize = 64;
/// Most messages that one [`Change::Read`] names.
pub const MAX_READ_MESSAGES: usize = 256;
/// Longest encoded event, in bytes: the largest message with ample room for
/// the fixed fields.
pub const MAX_EVENT_LEN: usize = MAX_TEXT_LEN + MAX_ATTACHMENTS * (MAX_FILE_NAME_LEN + 44) + 256;

// Version 1 did not tell the size of a file.
const EVENT_VERSION: u8 = 2;

macro_rules! random_id {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        pub struct $name([u8; 16]);

        impl $name {
            /// Picks a new random id.
            ///
            /// # Errors
            ///
            /// Returns [`StoreError::Random`] if the system cannot supply
            /// random bytes.
            pub fn generate() -> Result<Self, StoreError> {
                let mut bytes = [0; 16];
                getrandom::fill(&mut bytes).map_err(StoreError::Random)?;
                Ok(Self(bytes))
            }

            /// Wraps an existing id.
            #[must_use]
            pub fn from_bytes(bytes: [u8; 16]) -> Self {
                Self(bytes)
            }

            /// The raw id.
            #[must_use]
            pub fn as_bytes(&self) -> &[u8; 16] {
                &self.0
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                let number = u128::from_be_bytes(self.0);
                write!(f, concat!(stringify!($name), "({:032x})"), number)
            }
        }
    };
}

random_id! {
    /// Names a message among those of its author in one conversation. The
    /// author chooses it.
    MessageId
}

random_id! {
    /// Names one [`Event`], so that the recipient can acknowledge it.
    EventId
}

/// Shows only the length of private text.
pub(crate) struct Redacted<'a>(pub(crate) &'a str);

impl fmt::Debug for Redacted<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "<{} bytes>", self.0.len())
    }
}

/// Points to a message of either person in a conversation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct MessageRef {
    /// Who wrote the message.
    pub author: ProfileId,
    /// The id that the author gave it.
    pub id: MessageId,
}

/// A file named in a message. The file itself lives in the content store.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attachment {
    /// Hash of the file's content.
    pub hash: ContentHash,
    /// Name to show, without any folder.
    pub file_name: String,
    /// Size of the file in bytes, as claimed by the author.
    pub size: u64,
}

impl fmt::Debug for Attachment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Attachment")
            .field("hash", &self.hash)
            .field("file_name", &Redacted(&self.file_name))
            .field("size", &self.size)
            .finish()
    }
}

/// What a person writes in a message.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageContent {
    /// The text, or the caption of the attachments.
    pub text: String,
    /// Files in the order chosen by the author.
    pub attachments: Vec<Attachment>,
    /// The message that this one answers.
    pub reply_to: Option<MessageRef>,
}

impl MessageContent {
    /// A message that is only text.
    #[must_use]
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            ..Self::default()
        }
    }
}

impl fmt::Debug for MessageContent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MessageContent")
            .field("text", &Redacted(&self.text))
            .field("attachments", &self.attachments)
            .field("reply_to", &self.reply_to)
            .finish()
    }
}

/// One change of a conversation.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Change {
    /// A new message of the sender.
    Message {
        /// The new message's id.
        id: MessageId,
        /// What it says.
        content: MessageContent,
    },
    /// New text of one of the sender's messages.
    Edit {
        /// The message to change.
        target: MessageRef,
        /// Counts the edits of this message from one. The highest wins.
        revision: u32,
        /// The complete new text.
        text: String,
    },
    /// Removal of one of the sender's messages, for good.
    Delete {
        /// The message to remove.
        target: MessageRef,
    },
    /// The sender's reaction to any message. Everyone has at most one reaction
    /// per message.
    Reaction {
        /// The message reacted to.
        target: MessageRef,
        /// Counts this person's reactions to this message from one. The
        /// highest wins.
        revision: u32,
        /// The new reaction, or nothing to take the last one back.
        reaction: Option<String>,
    },
    /// The sender has read these messages of the recipient.
    Read {
        /// The messages that were read.
        messages: Vec<MessageId>,
    },
    /// Pins a message of the conversation for both sides, or takes the pin away.
    /// Versions before 4 of the protocol do not know it.
    Pin {
        /// The message, or nothing.
        target: Option<MessageRef>,
        /// One more than the highest that the sender knows. The highest wins.
        revision: u32,
    },
}

impl fmt::Debug for Change {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Message { id, content } => f
                .debug_struct("Message")
                .field("id", id)
                .field("content", content)
                .finish(),
            Self::Edit {
                target,
                revision,
                text,
            } => f
                .debug_struct("Edit")
                .field("target", target)
                .field("revision", revision)
                .field("text", &Redacted(text))
                .finish(),
            Self::Delete { target } => f.debug_struct("Delete").field("target", target).finish(),
            Self::Reaction {
                target,
                revision,
                reaction,
            } => f
                .debug_struct("Reaction")
                .field("target", target)
                .field("revision", revision)
                .field("reaction", &reaction.as_deref().map(Redacted))
                .finish(),
            Self::Read { messages } => f.debug_struct("Read").field("messages", messages).finish(),
            Self::Pin { target, revision } => f
                .debug_struct("Pin")
                .field("target", target)
                .field("revision", revision)
                .finish(),
        }
    }
}

/// A change on its way from one contact to another.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Event {
    /// The id to acknowledge.
    pub id: EventId,
    /// When the sender claims to have made the change, in Unix seconds.
    pub sent_at: u64,
    /// What happened.
    pub change: Change,
}

/// Why bytes are not an event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum EventDecodeError {
    /// Longer than [`MAX_EVENT_LEN`].
    #[error("event is larger than {MAX_EVENT_LEN} bytes")]
    TooLarge,
    /// Made by an unknown, probably newer, version.
    #[error("unsupported event version {0}")]
    UnsupportedVersion(u8),
    /// Truncated, followed by other bytes or otherwise unreadable.
    #[error("malformed event")]
    Malformed,
}

impl Event {
    /// The event as bytes, to send over an authenticated, encrypted
    /// connection. They are neither signed nor encrypted.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        to_bytes(self)
    }

    /// Reads an event from untrusted bytes. [`Store::receive`] checks whether
    /// its content is acceptable.
    ///
    /// # Errors
    ///
    /// Returns [`EventDecodeError`] for oversized, malformed or unsupported
    /// input.
    ///
    /// [`Store::receive`]: crate::Store::receive
    pub fn decode(bytes: &[u8]) -> Result<Self, EventDecodeError> {
        if bytes.len() > MAX_EVENT_LEN {
            return Err(EventDecodeError::TooLarge);
        }
        let (&version, body) = bytes.split_first().ok_or(EventDecodeError::Malformed)?;
        if version != EVENT_VERSION {
            return Err(EventDecodeError::UnsupportedVersion(version));
        }
        match postcard::take_from_bytes(body) {
            Ok((event, [])) => Ok(event),
            _ => Err(EventDecodeError::Malformed),
        }
    }
}

fn to_bytes(event: &Event) -> Vec<u8> {
    // Appending to a Vec cannot fail and these types use no serde feature that
    // postcard lacks, so no input can reach this panic.
    postcard::to_extend(event, vec![EVENT_VERSION]).expect("in-memory types always serialise")
}

/// Which rule some content breaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum InvalidContent {
    /// A message without text and attachments.
    #[error("the message is empty")]
    Empty,
    /// The text is longer than [`MAX_TEXT_LEN`].
    #[error("the text is longer than {MAX_TEXT_LEN} bytes")]
    TextTooLong,
    /// More than [`MAX_ATTACHMENTS`] files.
    #[error("more than {MAX_ATTACHMENTS} attachments")]
    TooManyAttachments,
    /// A line on a board with too many points, outside of it or of no known colour.
    #[error("not a line that fits on a board")]
    Stroke,
    /// Empty, too long, a folder, or with separators or control characters.
    #[error("not a plain file name of 1 to {MAX_FILE_NAME_LEN} bytes")]
    FileName,
    /// The reaction is empty or longer than [`MAX_REACTION_LEN`].
    #[error("a reaction must have 1 to {MAX_REACTION_LEN} bytes")]
    Reaction,
    /// The message was changed too often.
    #[error("the message was changed too often")]
    TooManyEdits,
    /// More than [`MAX_READ_MESSAGES`] messages in one [`Change::Read`].
    #[error("more than {MAX_READ_MESSAGES} messages marked as read at once")]
    TooManyRead,
    /// Edits and reactions are numbered from one.
    #[error("revision zero does not exist")]
    Revision,
    /// A reference to a message by someone outside the conversation.
    #[error("the author does not take part in the conversation")]
    ForeignAuthor,
    /// The contact's name is empty or too long.
    #[error("a name must have 1 to {} bytes", crate::MAX_CONTACT_NAME_LEN)]
    ContactName,
}

/// Checks everything about `change` that needs no database.
pub(crate) fn validate(
    change: &Change,
    owner: &ProfileId,
    contact: &ProfileId,
) -> Result<(), InvalidContent> {
    let check = |valid: bool, error| if valid { Ok(()) } else { Err(error) };
    let check_author = |target: &MessageRef| {
        let known = target.author == *owner || target.author == *contact;
        check(known, InvalidContent::ForeignAuthor)
    };
    match change {
        Change::Message { content, .. } => {
            let MessageContent {
                text,
                attachments,
                reply_to,
            } = content;
            check(
                !text.is_empty() || !attachments.is_empty(),
                InvalidContent::Empty,
            )?;
            check(text.len() <= MAX_TEXT_LEN, InvalidContent::TextTooLong)?;
            check(
                attachments.len() <= MAX_ATTACHMENTS,
                InvalidContent::TooManyAttachments,
            )?;
            check(
                attachments.iter().all(|a| is_file_name(&a.file_name)),
                InvalidContent::FileName,
            )?;
            reply_to.as_ref().map_or(Ok(()), check_author)
        }
        Change::Edit {
            target,
            revision,
            text,
        } => {
            check(text.len() <= MAX_TEXT_LEN, InvalidContent::TextTooLong)?;
            check(*revision > 0, InvalidContent::Revision)?;
            check_author(target)
        }
        Change::Delete { target } => check_author(target),
        Change::Reaction {
            target,
            revision,
            reaction,
        } => {
            let valid = reaction
                .as_ref()
                .is_none_or(|r| !r.is_empty() && r.len() <= MAX_REACTION_LEN);
            check(valid, InvalidContent::Reaction)?;
            check(*revision > 0, InvalidContent::Revision)?;
            check_author(target)
        }
        Change::Read { messages } => check(
            messages.len() <= MAX_READ_MESSAGES,
            InvalidContent::TooManyRead,
        ),
        Change::Pin { target, .. } => target.map_or(Ok(()), |target| {
            let takes_part = target.author == *owner || target.author == *contact;
            check(takes_part, InvalidContent::ForeignAuthor)
        }),
    }
}

/// A received name may later be used to save the file, so it must not lead to
/// another folder.
pub(crate) fn is_file_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_FILE_NAME_LEN
        && name != "."
        && name != ".."
        && !name.contains(|c: char| c == '/' || c == '\\' || c.is_control())
}
