//! Errors of the store.

use rusqlite::ErrorCode;

use connect_core::group_state::GroupDenied;

use crate::InvalidContent;

/// Why a store operation failed. The failed operation changed nothing.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum StoreError {
    /// The rules of the group do not allow the message.
    #[error("the rules of the group do not allow this")]
    AgainstRules(crate::Withheld),
    /// The rules of the group keep this person out.
    #[error("the rules of the group keep this person out")]
    Banned,
    /// There is no database at this path.
    #[error("the database does not exist")]
    NotFound,
    /// Something is already stored at the path of the new database.
    #[error("the database already exists")]
    AlreadyExists,
    /// Another process, or another [`Store`](crate::Store), has it open.
    #[error("the database is in use")]
    InUse,
    /// The database was made with another key.
    #[error("the key does not belong to this database")]
    WrongKey,
    /// The content is not what was written. Nothing was deleted or repaired.
    #[error("the database is damaged")]
    Damaged,
    /// The database cannot be read, and the file that tells the two reasons
    /// apart is missing or unreadable.
    #[error("the key is wrong or the database is damaged")]
    WrongKeyOrDamaged,
    /// A newer version of the application made the database.
    #[error("the database has version {found}, this application supports up to {supported}")]
    NewerVersion {
        /// Version of the database.
        found: i64,
        /// Newest version that this crate can read.
        supported: i64,
    },
    /// The database belongs to another profile than the one given.
    #[error("the database belongs to another profile")]
    WrongOwner,
    /// This build of the application cannot encrypt databases.
    #[error("database encryption is not available in this build")]
    EncryptionUnavailable,
    /// The profile is not among the contacts.
    #[error("no such contact")]
    UnknownContact,
    /// Nothing can be sent to a contact who is not approved.
    #[error("the contact is not approved")]
    ContactNotApproved,
    /// The owner cannot be their own contact.
    #[error("this is the owner's own profile")]
    OwnProfile,
    /// The conversation has no such message.
    #[error("no such message")]
    UnknownMessage,
    /// The message was deleted.
    #[error("the message was deleted")]
    MessageDeleted,
    /// Only the author may edit or delete a message.
    #[error("only the author may change a message")]
    NotAuthor,
    /// The owner already used this id in this conversation.
    #[error("the message id is already used")]
    MessageIdInUse,
    /// The message was changed as often as the format allows.
    #[error("no revision numbers are left")]
    RevisionsExhausted,
    /// The owner knows no such group.
    #[error("no such group")]
    UnknownGroup,
    /// The owner does not belong to the group, or has not agreed to.
    #[error("the owner does not belong to the group")]
    NotInGroup,
    /// Only a group that the owner has left can be deleted.
    #[error("the owner still belongs to the group")]
    StillInGroup,
    /// Nobody has invited the owner to the group, or they have joined it already.
    #[error("there is no invitation to the group")]
    NotInvited,
    /// The rules of the group do not allow it.
    #[error(transparent)]
    GroupDenied(#[from] GroupDenied),
    /// The content breaks a limit or rule.
    #[error(transparent)]
    InvalidContent(#[from] InvalidContent),
    /// The system could not supply secure random bytes.
    #[error("secure random source failed: {0}")]
    Random(getrandom::Error),
    /// As before, for the identifier of a group.
    #[error("secure random source failed")]
    NoRandomBytes,
    /// Access to a file failed.
    #[error("file access failed: {0}")]
    Io(#[from] std::io::Error),
    /// The database engine failed, for example because the disk is full.
    #[error(transparent)]
    Database(DatabaseError),
}

/// A failure inside the database engine.
#[derive(Debug, thiserror::Error)]
#[error("database operation failed: {0}")]
pub struct DatabaseError(rusqlite::Error);

impl From<rusqlite::Error> for StoreError {
    fn from(error: rusqlite::Error) -> Self {
        match &error {
            // A stored value does not have the form that this crate wrote.
            rusqlite::Error::FromSqlConversionFailure(..)
            | rusqlite::Error::IntegralValueOutOfRange(..)
            | rusqlite::Error::InvalidColumnType(..) => Self::Damaged,
            _ => match error.sqlite_error_code() {
                Some(ErrorCode::NotADatabase | ErrorCode::DatabaseCorrupt) => Self::Damaged,
                Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked) => Self::InUse,
                _ => Self::Database(DatabaseError(error)),
            },
        }
    }
}
