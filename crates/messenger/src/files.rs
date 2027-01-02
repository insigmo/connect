//! Keeps the content store and the messages in agreement.
//!
//! The two are stored separately, so a crash can come between them. The order of
//! the steps makes sure that this leaves at most a file that no message uses or
//! a message whose file has to be fetched again, and [`reconcile`] repairs both
//! at the next start.

use std::{
    collections::HashSet,
    fmt::Write,
    fs::{self, File},
    io::{self, ErrorKind, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
};

use connect_core::{
    content_store::{self, ContentHash, ContentStore, OwnerId},
    group_log::{EntryHash, GroupId},
    identity::ProfileId,
};
use connect_store::{FileState, FileUse, GroupFileUse, MessageId, MessageRef, Store, StoreError};

use crate::Error;

/// Owners with this beginning are messages. Others, such as sticker sets, are
/// left alone.
const OWNER_PREFIX: &str = "msg:";
const GROUP_OWNER_PREFIX: &str = "grp:";
/// A message to a group that is being written. None of them outlives a start.
const NEW_OWNER_PREFIX: &str = "new:";
const PARTIAL_SUFFIX: &str = ".part";

/// The name under which a message uses its files.
pub(crate) fn owner_id(contact: &ProfileId, message: MessageRef) -> OwnerId {
    let direction = if message.author == *contact { 'i' } else { 'o' };
    let mut name = format!("{OWNER_PREFIX}{contact}:{direction}:");
    for byte in message.id.as_bytes() {
        let _ = write!(name, "{byte:02x}");
    }
    OwnerId::new(name).expect("103 bytes are within the limit")
}

/// The same for a message in a group. A part of the two names is enough to tell them
/// apart.
pub(crate) fn group_owner_id(group: &GroupId, message: &EntryHash) -> OwnerId {
    let group = short_hex(group.as_bytes());
    let message = short_hex(message.as_bytes());
    OwnerId::new(format!("{GROUP_OWNER_PREFIX}{group}:{message}"))
        .expect("101 bytes are within the limit")
}

pub(crate) fn new_message_owner_id() -> Result<OwnerId, StoreError> {
    let random = short_hex(MessageId::generate()?.as_bytes());
    Ok(OwnerId::new(format!("{NEW_OWNER_PREFIX}{random}")).expect("36 bytes are within the limit"))
}

/// Up to 24 bytes as text.
pub(crate) fn short_hex(bytes: &[u8]) -> String {
    let mut text = String::new();
    for byte in bytes.iter().take(24) {
        let _ = write!(text, "{byte:02x}");
    }
    text
}

/// Messages and the files they use.
pub(crate) type Uses = Vec<(MessageRef, ContentHash)>;

/// The files of one message.
pub(crate) fn used_by(
    store: &Store,
    contact: &ProfileId,
    message: MessageRef,
) -> Result<Uses, StoreError> {
    let found = store.message(contact, message)?;
    let attachments = found.map_or_else(Vec::new, |found| found.content.attachments);
    Ok(attachments.iter().map(|a| (message, a.hash)).collect())
}

/// Where a file is collected while it is fetched. Every contact has a file of
/// their own: a finished download of one must not speed up another's, because
/// that would reveal what other conversations contain.
pub(crate) fn partial_path(downloads: &Path, contact: &ProfileId, hash: &ContentHash) -> PathBuf {
    downloads.join(partial_name(contact, hash))
}

/// The same for a group. What one member has sent can be continued with another one, but
/// never with a file from somewhere else.
pub(crate) fn group_partial_path(downloads: &Path, group: &GroupId, hash: &ContentHash) -> PathBuf {
    downloads.join(group_partial_name(group, hash))
}

fn group_partial_name(group: &GroupId, hash: &ContentHash) -> String {
    let mut group = short_hex(group.as_bytes());
    group.truncate(31);
    format!("g{group}-{hash}{PARTIAL_SUFFIX}")
}

fn partial_name(contact: &ProfileId, hash: &ContentHash) -> String {
    format!("{}{hash}{PARTIAL_SUFFIX}", partial_prefix(contact))
}

fn partial_prefix(contact: &ProfileId) -> String {
    // Half of the profile id is enough to tell contacts apart and keeps the
    // path short, which matters on Windows.
    let mut prefix = contact.to_string();
    prefix.truncate(32);
    prefix.push('-');
    prefix
}

/// Withdraws a message's use of its files. An error is not worth stopping for:
/// the next start tries again.
pub(crate) fn release(
    files: &mut ContentStore,
    contact: &ProfileId,
    uses: &[(MessageRef, ContentHash)],
) {
    for (message, hash) in uses {
        let _ = files.release(hash, &owner_id(contact, *message));
    }
}

/// The use of a file by a message, in a conversation with a contact or in a group.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Use {
    Contact(FileUse),
    Group(GroupFileUse),
}

impl Use {
    pub(crate) fn all(store: &Store) -> Result<Vec<Self>, StoreError> {
        let contacts = store.file_uses()?.into_iter().map(Self::Contact);
        let groups = store.group_file_uses()?.into_iter().map(Self::Group);
        Ok(contacts.chain(groups).collect())
    }

    pub(crate) fn hash(&self) -> ContentHash {
        match self {
            Self::Contact(used) => used.hash,
            Self::Group(used) => used.hash,
        }
    }

    pub(crate) fn state(&self) -> FileState {
        match self {
            Self::Contact(used) => used.state,
            Self::Group(used) => used.state,
        }
    }

    /// The name under which the content store knows it.
    pub(crate) fn owner(&self) -> OwnerId {
        match self {
            Self::Contact(used) => owner_id(&used.contact, used.message),
            Self::Group(used) => group_owner_id(&used.group, &used.message),
        }
    }

    fn partial_name(&self) -> String {
        match self {
            Self::Contact(used) => partial_name(&used.contact, &used.hash),
            Self::Group(used) => group_partial_name(&used.group, &used.hash),
        }
    }

    /// Records that the file is gone.
    pub(crate) fn lost(&self, store: &mut Store) -> Result<(), StoreError> {
        match self {
            Self::Contact(used) => store.file_lost(&used.contact, used.message, &used.hash)?,
            Self::Group(used) => store.group_file_lost(&used.group, &used.message, &used.hash)?,
        };
        Ok(())
    }
}

/// Repairs what a crash left behind and creates the folder for downloads.
pub(crate) fn reconcile(
    store: &mut Store,
    files: &mut ContentStore,
    downloads: &Path,
) -> Result<(), Error> {
    let uses = Use::all(store)?;
    let expected: HashSet<(ContentHash, OwnerId)> = uses
        .iter()
        .filter(|used| used.state() == FileState::Available)
        .map(|used| (used.hash(), used.owner()))
        .collect();
    let prefixes = [OWNER_PREFIX, GROUP_OWNER_PREFIX, NEW_OWNER_PREFIX];
    let is_message = |owner: &OwnerId| prefixes.iter().any(|p| owner.as_str().starts_with(p));
    let recorded: HashSet<(ContentHash, OwnerId)> = files
        .references()
        .filter(|(_, owner)| is_message(owner))
        .map(|(hash, owner)| (*hash, owner.clone()))
        .collect();

    for (hash, owner) in recorded.difference(&expected) {
        files.release(hash, owner)?;
    }
    for used in &uses {
        let hash = used.hash();
        let is_present = files.contains(&hash) && recorded.contains(&(hash, used.owner()));
        if used.state() == FileState::Available && !is_present {
            used.lost(store)?;
        }
    }

    fs::create_dir_all(downloads)?;
    let wanted: HashSet<String> = Use::all(store)?
        .iter()
        .filter(|wanted| wanted.state() == FileState::Waiting)
        .map(Use::partial_name)
        .collect();
    remove_partials(downloads, |name| !wanted.contains(name))
}

/// Deletes everything that was collected from a contact.
pub(crate) fn remove_partials_of(downloads: &Path, contact: &ProfileId) -> Result<(), Error> {
    let prefix = partial_prefix(contact);
    remove_partials(downloads, |name| name.starts_with(&prefix))
}

fn remove_partials(downloads: &Path, unwanted: impl Fn(&str) -> bool) -> Result<(), Error> {
    for entry in fs::read_dir(downloads)? {
        let entry = entry?;
        if let Some(name) = entry.file_name().to_str()
            && name.ends_with(PARTIAL_SUFFIX)
            && unwanted(name)
        {
            remove_if_exists(&entry.path())?;
        }
    }
    Ok(())
}

pub(crate) fn remove_if_exists(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// Opens the file at `path` for collecting and returns how much of it is there
/// already. A file longer than `size` cannot be right and starts from nothing.
pub(crate) fn open_partial(path: &Path, size: u64) -> io::Result<(File, u64)> {
    let file = File::options()
        .create(true)
        .write(true)
        .truncate(false)
        .open(path)?;
    let mut len = file.metadata()?.len();
    if len > size {
        file.set_len(0)?;
        len = 0;
    }
    Ok((file, len))
}

pub(crate) fn write_part(file: &mut File, offset: u64, data: &[u8]) -> io::Result<()> {
    file.seek(SeekFrom::Start(offset))?;
    io::Write::write_all(file, data)
}

/// Reads up to `len` bytes from `offset` on.
pub(crate) fn read_part(path: &Path, offset: u64, len: u32) -> io::Result<Vec<u8>> {
    let mut file = File::open(path)?;
    file.seek(SeekFrom::Start(offset))?;
    let mut data = Vec::with_capacity(len as usize);
    file.take(len.into()).read_to_end(&mut data)?;
    Ok(data)
}

/// Whether the collected file was wrong or gone, as opposed to a failure of the
/// disk.
pub(crate) fn is_bad_content(error: &content_store::StoreError) -> bool {
    matches!(error, content_store::StoreError::HashMismatch { .. })
}
