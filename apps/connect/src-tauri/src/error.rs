//! What the interface is told when something fails. It gets a code and has the
//! text for it; details never leave this side.

use connect_core::{DecodeError, content_store};
use connect_messenger::{Error, storage::Error as BackupError};
use connect_net::{CloseReason, ConnectError, ContactError};
use connect_store::{InvalidContent, StoreError, Withheld};
use serde::Serialize;

/// Why the app cannot open the profile. It stops and changes nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Failure {
    KeyStorageUnavailable,
    KeysMissing,
    KeysDamaged,
    ProfileInUse,
    DataDamaged,
    DataTooNew,
    DataUnreadable,
    BadConfiguration,
    Network,
    Internal,
    /// The keys are sealed with a password, which has not been entered. Nothing
    /// is wrong with the profile.
    PasswordNeeded,
}

/// Why a command failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Code {
    Locked,
    Stopped,
    InvalidName,
    InvalidPhoto,
    InvalidAbout,
    InvalidRelay,
    NoRelay,
    BadInvite,
    InviteTooNew,
    OwnInvite,
    /// The code of a file was used, withdrawn or is too old.
    FileCodeDead,
    /// The file of a code did not come.
    FileNotFetched,
    UnknownRequest,
    UnknownContact,
    NotApproved,
    UnknownMessage,
    MessageDeleted,
    TextTooLong,
    TooManyFiles,
    BadFileName,
    FileUnavailable,
    Storage,
    BadLink,
    /// This device cannot make calls.
    NoCalls,
    InCall,
    UnknownCall,
    NoMicrophone,
    /// Another program does not share it.
    MicrophoneBusy,
    MicrophoneDenied,
    /// The user has just answered the question of the system, and can begin now.
    MicrophoneAllowed,
    /// The user has no recovery phrase yet.
    NoPhrase,
    /// The text has not as many words as a phrase.
    WordCount,
    /// The words are not those of the phrase, or do not belong together.
    WrongWords,
    /// The phrase is a right one, but of another backup.
    WrongPhrase,
    NoBackupFolder,
    NoBackup,
    BackupDamaged,
    /// Only files are damaged, so the rest can be restored.
    BackupFilesDamaged,
    BackupTooNew,
    /// The folder of the backup cannot be used.
    BackupStorage,
    /// Another profile or a newer device writes there.
    BackupInUse,
    BackupRunning,
    /// The profile is on its way to another device.
    Moving,
    /// There is no move that could be cancelled or taken back.
    NoMove,
    /// The list of messages that wait for their time is full.
    TooManyScheduled,
    /// A sticker is a picture of at most 2 MiB.
    NotSticker,
    TooManyStickers,
    BadMove,
    UnknownGroup,
    /// The user does not belong to the group, or has not agreed to.
    NotInGroup,
    /// The user still belongs to the group.
    StillInGroup,
    /// The group asks for a pause between messages.
    SlowMode,
    /// A file is larger than the rules of the group allow.
    FileAgainstRules,
    /// A word that the rules of the group do not allow.
    WordAgainstRules,
    /// The rules of the group keep this person out.
    Banned,
    AlreadyMember,
    GroupFull,
    /// The role in the group does not allow it.
    NotAllowed,
    MoveCodeTooNew,
    WrongPassword,
    /// Shorter than a password may be.
    WeakPassword,
    /// The password and the panic password must differ.
    SamePassword,
    /// Written like the others, as one word.
    #[serde(untagged)]
    Failure(Failure),
}

impl From<Failure> for Code {
    fn from(failure: Failure) -> Self {
        Self::Failure(failure)
    }
}

impl From<StoreError> for Failure {
    fn from(error: StoreError) -> Self {
        match error {
            StoreError::InUse => Self::ProfileInUse,
            StoreError::WrongKey
            | StoreError::Damaged
            | StoreError::WrongKeyOrDamaged
            | StoreError::WrongOwner => Self::DataDamaged,
            StoreError::NewerVersion { .. } => Self::DataTooNew,
            StoreError::Io(_) | StoreError::Database(_) => Self::DataUnreadable,
            _ => Self::Internal,
        }
    }
}

impl From<content_store::StoreError> for Failure {
    fn from(error: content_store::StoreError) -> Self {
        match error {
            content_store::StoreError::Locked => Self::ProfileInUse,
            content_store::StoreError::IndexCorrupt | content_store::StoreError::IndexMissing => {
                Self::DataDamaged
            }
            _ => Self::DataUnreadable,
        }
    }
}

/// For the start of the messenger.
impl From<Error> for Failure {
    fn from(error: Error) -> Self {
        match error {
            Error::WrongProfile => Self::DataDamaged,
            Error::Network(_) => Self::Network,
            Error::Store(error) => error.into(),
            Error::Files(error) => error.into(),
            Error::Io(_) => Self::DataUnreadable,
            _ => Self::Internal,
        }
    }
}

impl From<Error> for Code {
    fn from(error: Error) -> Self {
        match error {
            Error::Stopped => Self::Stopped,
            Error::Locked => Self::Locked,
            Error::Moving => Self::Moving,
            Error::NoMove => Self::NoMove,
            Error::Network(_) => Self::Failure(Failure::Network),
            Error::InvalidName => Self::InvalidName,
            Error::InvalidPhoto => Self::InvalidPhoto,
            Error::InvalidAbout => Self::InvalidAbout,
            Error::NoRelay => Self::NoRelay,
            Error::UnknownRequest => Self::UnknownRequest,
            Error::NoCalls => Self::NoCalls,
            Error::InCall => Self::InCall,
            Error::UnknownCall => Self::UnknownCall,
            Error::Store(error) => error.into(),
            Error::Files(content_store::StoreError::Io { .. }) => Self::Storage,
            Error::BackupRunning => Self::BackupRunning,
            Error::BackupFileDamaged => Self::BackupFilesDamaged,
            Error::Backup(error) => error.into(),
            Error::UnknownFile | Error::Files(_) | Error::Io(_) => Self::FileUnavailable,
            Error::FileCode(ContactError::OwnInvite) => Self::OwnInvite,
            Error::FileCode(ContactError::Connection(ConnectError::Closed(
                CloseReason::Refused,
            ))) => Self::FileCodeDead,
            Error::FileCode(_) => Self::FileNotFetched,
            _ => Self::Failure(Failure::Internal),
        }
    }
}

impl From<BackupError> for Code {
    fn from(error: BackupError) -> Self {
        match error {
            BackupError::Storage(_) => Self::BackupStorage,
            BackupError::NoBackup => Self::NoBackup,
            BackupError::WrongPhrase => Self::WrongPhrase,
            BackupError::NewerVersion { .. } => Self::BackupTooNew,
            BackupError::Missing | BackupError::Damaged => Self::BackupDamaged,
            BackupError::OtherProfile
            | BackupError::OtherDevice
            | BackupError::ChangedMeanwhile => Self::BackupInUse,
            _ => Self::Failure(Failure::Internal),
        }
    }
}

impl From<StoreError> for Code {
    fn from(error: StoreError) -> Self {
        match error {
            StoreError::UnknownContact => Self::UnknownContact,
            StoreError::ContactNotApproved => Self::NotApproved,
            StoreError::OwnProfile => Self::OwnInvite,
            StoreError::UnknownMessage | StoreError::NotAuthor => Self::UnknownMessage,
            StoreError::MessageDeleted => Self::MessageDeleted,
            StoreError::UnknownGroup => Self::UnknownGroup,
            StoreError::NotInGroup | StoreError::NotInvited => Self::NotInGroup,
            StoreError::StillInGroup => Self::StillInGroup,
            StoreError::AgainstRules(Withheld::TooSoon) => Self::SlowMode,
            StoreError::AgainstRules(Withheld::FileTooLarge) => Self::FileAgainstRules,
            StoreError::AgainstRules(Withheld::Word) => Self::WordAgainstRules,
            StoreError::Banned => Self::Banned,
            StoreError::GroupDenied(denied) => denied.into(),
            StoreError::InvalidContent(InvalidContent::TextTooLong) => Self::TextTooLong,
            StoreError::InvalidContent(InvalidContent::TooManyAttachments) => Self::TooManyFiles,
            StoreError::InvalidContent(InvalidContent::FileName) => Self::BadFileName,
            StoreError::InvalidContent(InvalidContent::ContactName) => Self::InvalidName,
            StoreError::Io(_) | StoreError::Database(_) | StoreError::Damaged => Self::Storage,
            _ => Self::Failure(Failure::Internal),
        }
    }
}

/// For the text of an invite.
impl From<DecodeError> for Code {
    fn from(error: DecodeError) -> Self {
        match error {
            DecodeError::UnsupportedVersion(_) => Self::InviteTooNew,
            _ => Self::BadInvite,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_are_the_words_that_the_interface_knows() {
        let json = |code: Code| serde_json::to_value(code).unwrap();
        assert_eq!(json(Code::NoRelay), "noRelay");
        assert_eq!(json(Code::NoMicrophone), "noMicrophone");
        assert_eq!(
            json(Failure::KeyStorageUnavailable.into()),
            "keyStorageUnavailable"
        );
    }

    #[test]
    fn a_failed_command_names_its_reason() {
        let code = |error: StoreError| Code::from(Error::Store(error));
        assert_eq!(code(StoreError::UnknownContact), Code::UnknownContact);
        assert_eq!(code(InvalidContent::TextTooLong.into()), Code::TextTooLong);
        assert_eq!(Failure::from(StoreError::WrongKey), Failure::DataDamaged);
    }
}
