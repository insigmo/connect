//! Encrypted local database of the Connect messenger: contacts, 1:1
//! conversations, the delivery queue, invites, contact requests and groups.
//!
//! This crate does no networking and has no user interface. Callers supply the
//! current time as whole seconds since the Unix epoch.
//!
//! # Delivery
//!
//! Every change made here for a contact is stored together with an [`Event`]
//! in that contact's queue, in one transaction. The network layer
//!
//! 1. asks [`Store::contacts_due`] who has something waiting,
//! 2. sends what [`Store::outgoing`] returns, in that order,
//! 3. calls [`Store::acknowledge`] when the recipient confirms an event, or
//!    [`Store::sending_failed`] when the contact could not be reached.
//!
//! The recipient passes the event to [`Store::receive`] and confirms it only
//! if [`ReceiveOutcome::should_acknowledge`] says so. A crash at any point
//! leads at most to sending an event again, and receiving an event again
//! changes nothing. Events carry no signature: the caller must know from the
//! authenticated connection who sent them.
//!
//! Attached files live in the content store of `connect-core` and are fetched
//! apart from the messages: [`Store::next_wanted_file`] says what is missing.
//!
//! # Groups
//!
//! What members write in a [`Group`] is not queued for each of them. It is signed and
//! kept as [chains](connect_core::group_log), and whoever misses something takes it from
//! any other member, see [`Store::wanted_group_entries`].
//!
//! # Encryption
//!
//! The database is `SQLite` with `SQLCipher`: every page of the database and of
//! its write-ahead log is encrypted with AES-256-CBC and authenticated with
//! HMAC-SHA512. The caller's 32-byte key is used directly, without a password
//! derivation, so it has to be random. File sizes and the times of writes stay
//! visible. Someone who can write to the disk can put back an older copy of
//! the files unnoticed.
//!
//! Why this combination:
//!
//! - `SQLCipher` is the long-established way to encrypt a whole `SQLite` file,
//!   and `rusqlite` bundles it, so this crate needs no `unsafe` code of its
//!   own. Encrypting single fields would leave names, times and the search
//!   index readable.
//! - The cryptographic primitives come from AWS-LC through `aws-lc-sqlcipher`,
//!   which needs a C compiler and nothing else. The usual choice, a vendored
//!   OpenSSL, needs Perl on Windows and does not support building for Android
//!   from Windows.
//! - Licences: `SQLCipher` is BSD-3-Clause, `rusqlite` MIT, `aws-lc-sqlcipher`
//!   MIT and BSD-3-Clause, AWS-LC a set of permissive ones (ISC, Apache-2.0,
//!   MIT, BSD-3-Clause). All may be combined with MPL-2.0 code.
//!
//! `SQLCipher` learns about AWS-LC through the variable `LIBSQLITE3_FLAGS`,
//! which `.cargo/config.toml` sets for every build started inside the
//! repository. A build without it fails. Should a program without encryption
//! come about in another way, creating and opening a database fail with
//! [`StoreError::EncryptionUnavailable`] before anything is written.
//!
//! The file format is that of standard `SQLCipher` 4 with a raw key.
//!
//! # Files
//!
//! Next to the database `name` there can be `name-wal`, the write-ahead log,
//! which holds recent changes and must never be separated from the database;
//! `name.key-check`, which tells a wrong key from a damaged database; and
//! `name.new`, left by an interrupted [`Store::create`].

// Links the cryptographic primitives that SQLCipher calls.
use aws_lc_sqlcipher as _;

mod calls;
mod contacts;
mod copy;
mod database;
mod error;
mod event;
mod files;
mod followed;
mod groups;
mod messages;
mod moving;
mod outbox;
mod schema;
mod search;
mod settings;

pub use calls::{CallOutcome, CallRecord, OpenCall};
pub use contacts::{AddContactOutcome, Contact, ContactState, MAX_CONTACT_NAME_LEN, photo_mark};
pub use database::{DatabaseKey, Store};
pub use error::{DatabaseError, StoreError};
pub use event::{
    Attachment, Change, Event, EventDecodeError, EventId, InvalidContent, MAX_ATTACHMENTS,
    MAX_EVENT_LEN, MAX_FILE_NAME_LEN, MAX_REACTION_LEN, MAX_READ_MESSAGES, MAX_TEXT_LEN,
    MessageContent, MessageId, MessageRef,
};
pub use files::{DEFAULT_INCOMING_FILE_LIMIT, FileState, FileUse, WantedFile};
pub use followed::{FollowState, FollowedInvite};
pub use groups::{
    Accepted, BOARD_COLORS, BOARD_HEIGHT, BOARD_WIDTH, Deed, Drawn, Group, GroupContent,
    GroupEvent, GroupFileUse, GroupItem, GroupLimits, GroupMember, GroupMessage, GroupNews,
    GroupRules, GroupSigner, GroupStanding, MAX_BANNED, MAX_CHANNEL_LEN, MAX_CHANNELS,
    MAX_GROUP_VERSIONS, MAX_RULE_WORD_LEN, MAX_RULE_WORDS, MAX_SLOW_SECONDS, MAX_STROKE_POINTS,
    MAX_STROKE_WIDTH, MAX_WELCOME_LEN, OfferOutcome, SignedCard, Stroke, UnusedGroupFiles, Wanted,
    WantedEntries, WantedGroupFile, Withheld,
};
pub use messages::{
    MAX_PAGE_LEN, Message, MessageStatus, PageStart, Position, Reaction, ReceiveOutcome, Rejection,
};
pub use moving::Staging;
pub use outbox::{FIRST_RETRY_DELAY_SECS, MAX_RETRY_DELAY_SECS};
pub use schema::SCHEMA_VERSION;
pub use search::Period;
