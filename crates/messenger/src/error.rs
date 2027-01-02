use connect_core::{RandomError, content_store, invite::CreateInviteError};
use connect_net::BindError;
use connect_store::StoreError;

/// Why the messenger could not start or carry out a command.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// The messenger was stopped.
    #[error("the messenger has stopped")]
    Stopped,
    /// The profile has moved to another device, so this one may only be read.
    #[error("the profile has moved to another device")]
    Locked,
    /// The profile is on its way to another device, so nothing can be changed here at
    /// the moment.
    #[error("the profile is on its way to another device")]
    Moving,
    /// The profile was not given to another device.
    #[error("there is no such move")]
    NoMove,
    /// The device record or the database belongs to another profile than the key.
    #[error("the configuration mixes several profiles")]
    WrongProfile,
    /// The owner's name is empty, too long or has control characters.
    #[error("the name is not acceptable")]
    InvalidName,
    /// A picture of the owner is not a JPEG of the allowed size.
    #[error("the picture is not acceptable")]
    InvalidPhoto,
    /// What is said about oneself is too long, or holds control characters.
    #[error("the words about oneself are too long")]
    InvalidAbout,
    /// Invites need a relay and none is configured.
    #[error("invites need a relay")]
    NoRelay,
    /// This person has not asked to become a contact.
    #[error("no such contact request")]
    UnknownRequest,
    /// The message has no such file, or the file is there already.
    #[error("there is no such file to fetch")]
    UnknownFile,
    /// This device cannot make calls.
    #[error("this device cannot make calls")]
    NoCalls,
    /// There is a call with someone else.
    #[error("there is another call")]
    InCall,
    /// The call is over, or not in the phase for the command.
    #[error("no such call")]
    UnknownCall,
    /// The network could not be set up.
    #[error(transparent)]
    Network(#[from] BindError),
    /// An invite could not be made.
    #[error(transparent)]
    CreateInvite(#[from] CreateInviteError),
    /// The system could not supply secure random bytes.
    #[error(transparent)]
    Random(#[from] RandomError),
    /// The database refused or failed.
    #[error(transparent)]
    Store(#[from] StoreError),
    /// The content store refused or failed.
    #[error(transparent)]
    Files(#[from] content_store::StoreError),
    /// Another backup is being written.
    #[error("a backup is being written already")]
    BackupRunning,
    /// The backup could not be written or read.
    #[error(transparent)]
    Backup(#[from] connect_backup::Error),
    /// A file in the backup is missing or damaged. The conversations are not
    /// affected, so the rest can be restored without it.
    #[error("a file in the backup is missing or damaged")]
    BackupFileDamaged,
    /// The file of a code could not be had.
    #[error(transparent)]
    FileCode(#[from] connect_net::ContactError),
    /// Access to a file outside of the content store failed.
    #[error("file access failed: {0}")]
    Io(#[from] std::io::Error),
}
