//! Recovery phrase and encrypted, incremental backups for Connect.
//!
//! This crate knows how a backup is written and read, and not what a conversation
//! is: `connect-messenger` collects the content and puts it back. A [`Storage`] is
//! where the backup lies; [`LocalFolder`] is the first one.
//!
//! # Format, version 1
//!
//! A backup is a set of objects with names, all of them small enough to be kept
//! in memory.
//!
//! | Name | Content |
//! |---|---|
//! | `header` | Format version and the random id of the backup, not encrypted |
//! | `manifest-<number>` | What one backup consists of. The highest number counts |
//! | 64 hexadecimal digits | A part of a [blob](BlobRef) |
//!
//! A blob is a file or a piece of the conversations. It is cut into parts of at
//! most 8 MiB. The manifest lists the blobs by the BLAKE3 hash of their content,
//! and holds the profile key.
//!
//! - **Keys.** The [`Phrase`] gives the [`BackupSecret`]. From that and the id of
//!   the backup BLAKE3 derives one key for encryption, one for names and one that
//!   shows whether the phrase is right. Two backups never share a key.
//! - **Encryption.** Every object but the header is
//!   `nonce (24) | ciphertext | tag (16)` with XChaCha20-Poly1305 and a random
//!   nonce. Its name and the format version are authenticated with it, so an
//!   object under the name of another one is refused.
//! - **Names.** The name of a part is a keyed hash of the blob's hash, its length
//!   and the number of the part. Unchanged content has the same name and is not
//!   written again, and nobody without the key can tell whether a known file is
//!   in the backup.
//! - **Sizes.** Before encryption the content is padded to one of a few sizes: at
//!   least 16 KiB, and at most 12% more than needed ("Padmé").
//!
//! # Order of writing
//!
//! First all new parts, then the manifest, and only then the parts and manifests
//! that are no longer needed are removed. An interruption at any point leaves the
//! last complete backup usable, and what was written already is not written again.
//!
//! # What the storage can do
//!
//! It sees that this is a backup of Connect, how often and when it is written, how
//! many parts there are, their padded sizes, and which of them are new, gone or
//! read. It cannot read or change anything unnoticed. One thing it can do: show the
//! whole backup as it was at an earlier time. A new device cannot know better, so
//! the user is shown the time of the backup before it is restored.

mod phrase;
mod repository;
mod storage;

use std::io;

pub use phrase::{BackupSecret, PHRASE_WORDS, Phrase, PhraseError};
pub use repository::{
    Backup, BlobReader, BlobRef, Content, FORMAT_VERSION, Repository, Summary, Writer,
};
pub use storage::{Entry, LocalFolder, MAX_NAME_LEN, Storage};

/// Why a backup could not be written or read. No variant contains anything from
/// the backup.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// The storage cannot be reached, is full or refuses access.
    #[error("the storage of the backup failed: {0}")]
    Storage(io::Error),
    /// There is no complete backup here.
    #[error("there is no backup here")]
    NoBackup,
    /// The backup was made with another phrase.
    #[error("the phrase does not belong to this backup")]
    WrongPhrase,
    /// A newer version of the application made the backup.
    #[error("the backup has format {found}, this application knows format {FORMAT_VERSION}")]
    NewerVersion {
        /// Format of the backup.
        found: u16,
    },
    /// Something that belongs to the backup is not there.
    #[error("a part of the backup is missing")]
    Missing,
    /// Something in the backup is not what was written: it was damaged, swapped
    /// with another part or replaced by an older one.
    #[error("a part of the backup is damaged or was replaced")]
    Damaged,
    /// The backup belongs to another profile.
    #[error("the backup belongs to another profile")]
    OtherProfile,
    /// A device that has taken over the profile writes this backup now.
    #[error("a newer device of this profile uses this backup")]
    OtherDevice,
    /// Another device wrote a backup at the same time.
    #[error("the backup was changed by someone else in the meantime")]
    ChangedMeanwhile,
    /// The data to back up cannot be read.
    #[error("cannot read the data to back up: {0}")]
    Source(io::Error),
    /// The data to back up does not have the hash under which it is listed.
    #[error("the data to back up is damaged")]
    SourceDamaged,
    /// There is more in the backup than the format can list.
    #[error("the backup is too large")]
    TooLarge,
    /// The system could not supply secure random bytes.
    #[error("secure random source failed: {0}")]
    Random(getrandom::Error),
}

impl Error {
    /// Takes an error of a [`BlobReader`] out of the [`io::Error`] around it.
    #[must_use]
    pub fn from_reader(error: io::Error) -> Self {
        error.downcast::<Self>().unwrap_or_else(Self::Storage)
    }
}
