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
    identity::ProfileId,
};
use connect_store::{FileState, FileUse, MessageRef, Store, StoreError};

use crate::Error;

/// Owners with this beginning are messages. Others, such as sticker sets, are
/// left alone.
const OWNER_PREFIX: &str = "msg:";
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

/// Repairs what a crash left behind and creates the folder for downloads.
pub(crate) fn reconcile(
    store: &mut Store,
    files: &mut ContentStore,
    downloads: &Path,
) -> Result<(), Error> {
    let uses = store.file_uses()?;
    let expected: HashSet<(ContentHash, OwnerId)> = uses
        .iter()
        .filter(|used| used.state == FileState::Available)
        .map(|used| (used.hash, owner_id(&used.contact, used.message)))
        .collect();
    let recorded: HashSet<(ContentHash, OwnerId)> = files
        .references()
        .filter(|(_, owner)| owner.as_str().starts_with(OWNER_PREFIX))
        .map(|(hash, owner)| (*hash, owner.clone()))
        .collect();

    for (hash, owner) in recorded.difference(&expected) {
        files.release(hash, owner)?;
    }
    for FileUse {
        contact,
        message,
        hash,
        state,
    } in &uses
    {
        let is_present =
            files.contains(hash) && recorded.contains(&(*hash, owner_id(contact, *message)));
        if *state == FileState::Available && !is_present {
            store.file_lost(contact, *message, hash)?;
        }
    }

    fs::create_dir_all(downloads)?;
    let wanted: HashSet<String> = store
        .file_uses()?
        .iter()
        .filter(|wanted| wanted.state == FileState::Waiting)
        .map(|wanted| partial_name(&wanted.contact, &wanted.hash))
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
