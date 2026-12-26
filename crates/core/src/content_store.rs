//! Files stored once, under the BLAKE3 hash of their content.
//!
//! Layout of the store's directory:
//!
//! - `objects/<hash>`: finished files, never changed after creation;
//! - `tmp/`: unfinished writes, emptied when the store is opened;
//! - `index`: who uses which file, and which file is the compressed form of
//!   which original;
//! - `lock`: held while the store is open.
//!
//! Files are not encrypted. Finished files and the index are flushed to disk
//! before being renamed into place. On Unix the directory is flushed too. On
//! Windows the standard library offers no such flush, so a power cut may undo
//! the last change, though it does not leave a half-written index.
//!
//! Virus scanners and indexers on Windows can hold a new file for a moment. The
//! store then retries for up to half a second before giving up.
//!
//! The whole index is rewritten on every change, which suits thousands of files
//! and not millions.

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    fs::{self, File, TryLockError},
    io::{self, ErrorKind, Read, Write},
    path::{Path, PathBuf},
    str::FromStr,
    thread,
    time::Duration,
};

use serde::{Deserialize, Serialize};

use crate::{envelope, file_lock::try_lock};

const INDEX_MAGIC: &[u8; 8] = b"CNCTIDX\x01";
const CHECKSUM_LEN: usize = 32;
const COPY_BUFFER_LEN: usize = 64 * 1024;

/// Longest [`OwnerId`], in bytes.
pub const MAX_OWNER_ID_LEN: usize = 128;

/// BLAKE3 hash of a file's content, which is also its name in the store.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ContentHash([u8; 32]);

impl ContentHash {
    /// Hashes everything `reader` yields, without storing it.
    ///
    /// # Errors
    ///
    /// Returns the reader's error.
    pub fn of_reader(mut reader: impl Read) -> io::Result<Self> {
        let mut hasher = blake3::Hasher::new();
        io::copy(&mut reader, &mut hasher)?;
        Ok(hasher.finalize().into())
    }

    /// Wraps a hash received from elsewhere.
    #[must_use]
    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    /// The raw hash.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl From<blake3::Hash> for ContentHash {
    fn from(hash: blake3::Hash) -> Self {
        Self(hash.into())
    }
}

/// Lowercase hexadecimal, the file's name in the store.
impl fmt::Display for ContentHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        crate::write_hex(f, &self.0)
    }
}

impl fmt::Debug for ContentHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ContentHash({self})")
    }
}

/// The text is not 64 hexadecimal digits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("not a 64-digit hexadecimal hash")]
pub struct ParseHashError;

impl FromStr for ContentHash {
    type Err = ParseHashError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        blake3::Hash::from_hex(text)
            .map(Self::from)
            .map_err(|_| ParseHashError)
    }
}

/// Names one user of a file, for example one message or one sticker set.
///
/// The caller chooses the scheme and has to keep the names unique: two things
/// sharing a name count as one reference.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct OwnerId(String);

/// An owner name is empty or too long.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("owner id must be 1 to {MAX_OWNER_ID_LEN} bytes")]
pub struct InvalidOwnerId;

impl OwnerId {
    /// Accepts any text of 1 to [`MAX_OWNER_ID_LEN`] bytes.
    ///
    /// # Errors
    ///
    /// Returns [`InvalidOwnerId`] for any other length.
    pub fn new(name: impl Into<String>) -> Result<Self, InvalidOwnerId> {
        let name = name.into();
        if name.is_empty() || name.len() > MAX_OWNER_ID_LEN {
            return Err(InvalidOwnerId);
        }
        Ok(Self(name))
    }

    /// The name.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Why a store operation failed. Unless a variant says otherwise, the store is
/// as it was before the call.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum StoreError {
    /// The disk or file system failed. An import may leave an unlisted file, see
    /// [`ContentStore::remove_orphans`]. If flushing a directory failed, the
    /// change was made but may not survive a power cut.
    #[error("cannot {action}: {source}")]
    Io {
        /// What was being done.
        action: &'static str,
        /// The system's error.
        source: io::Error,
    },
    /// The source being imported failed.
    #[error("cannot read the data to import: {0}")]
    Source(io::Error),
    /// Another [`ContentStore`] has this directory open.
    #[error("the store is already open")]
    Locked,
    /// The index is damaged or was written by an unknown version. Nothing was
    /// changed or deleted. If it is damaged, who uses which file has to be
    /// rebuilt from a backup or the messages.
    #[error("the store index is damaged or of an unknown version")]
    IndexCorrupt,
    /// There are files but no index. Nothing was changed or deleted.
    #[error("the store has files but its index is missing")]
    IndexMissing,
    /// The imported data does not have the expected hash. It was discarded.
    #[error("expected content {expected} but received {actual}")]
    HashMismatch {
        /// The hash the caller asked for.
        expected: ContentHash,
        /// The hash of the received data.
        actual: ContentHash,
    },
    /// The source has more data than the caller allowed. It was discarded.
    #[error("the data to import is larger than {max} bytes")]
    TooLarge {
        /// The caller's limit.
        max: u64,
    },
    /// The store does not hold this file.
    #[error("content {0} is not in the store")]
    NotFound(ContentHash),
    /// The index lists this file but it is gone from the disk. Importing the
    /// same content again repairs it.
    #[error("the file of content {0} is missing from the disk")]
    FileMissing(ContentHash),
}

fn io_error(action: &'static str) -> impl FnOnce(io::Error) -> StoreError {
    move |source| StoreError::Io { action, source }
}

/// What [`ContentStore::release`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReleaseOutcome {
    /// The owner had no reference to this file. Nothing changed.
    NotReferenced,
    /// Others still use the file.
    StillReferenced,
    /// That was the last reference and the file is deleted.
    Removed,
    /// That was the last reference, but the system refused to delete the file,
    /// for example because it is open. The store no longer lists it;
    /// [`ContentStore::remove_orphans`] will delete it later.
    RemovalPending,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Object {
    size: u64,
    /// Never empty: an object leaves the index with its last owner.
    owners: BTreeSet<OwnerId>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Index {
    objects: BTreeMap<ContentHash, Object>,
    /// Original hash to compressed hash. The latter is always in `objects`.
    compressed: BTreeMap<ContentHash, ContentHash>,
}

impl Index {
    /// Magic with format version, checksum of the body, body.
    fn encode(&self) -> Vec<u8> {
        let body = envelope::to_bytes(self);
        [
            INDEX_MAGIC.as_slice(),
            blake3::hash(&body).as_bytes(),
            &body,
        ]
        .concat()
    }

    /// Fails on anything but an intact index of this version.
    fn decode(bytes: &[u8]) -> Option<Self> {
        let rest = bytes.strip_prefix(INDEX_MAGIC)?;
        let (checksum, body) = rest.split_first_chunk::<CHECKSUM_LEN>()?;
        if blake3::hash(body) != *checksum {
            return None;
        }
        match postcard::take_from_bytes(body) {
            Ok((index, [])) => Some(index),
            _ => None,
        }
    }
}

/// Deletes an unfinished file unless it was moved into place.
struct TempFile {
    path: PathBuf,
}

impl TempFile {
    /// Picks a new name, so that a leftover held by another process is never
    /// in the way.
    fn new(root: &Path) -> Result<Self, StoreError> {
        let id = crate::random_bytes::<16>()
            .map_err(|error| io_error("name a temporary file")(io::Error::other(error)))?;
        let path = tmp_dir(root).join(format!("{:032x}", u128::from_le_bytes(*id)));
        Ok(Self { path })
    }

    fn move_to(self, target: &Path) -> io::Result<()> {
        retry_while_busy(|| fs::rename(&self.path, target))
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        // After a successful rename there is nothing left to delete. After a
        // failure the next opening of the store tries again.
        let _ = delete_file(&self.path);
    }
}

/// A directory of files stored once each. See the [module](self) for the layout.
///
/// Only one `ContentStore` can have a directory open, across processes too.
/// Imports take `&mut self`, so they run one at a time.
#[derive(Debug)]
pub struct ContentStore {
    root: PathBuf,
    index: Index,
    /// Holds the lock until the store is dropped.
    _lock: File,
}

impl ContentStore {
    /// Opens the store in `root`, creating it if needed, and deletes writes
    /// that a crash left unfinished. A leftover that cannot be deleted is kept
    /// until the next time.
    ///
    /// Stored files are not read, so damage to them is not noticed here.
    ///
    /// # Errors
    ///
    /// [`StoreError::Locked`] if it is already open, [`StoreError::IndexCorrupt`]
    /// or [`StoreError::IndexMissing`] if the index cannot be trusted, and
    /// [`StoreError::Io`] for failures of the file system.
    pub fn open(root: impl Into<PathBuf>) -> Result<Self, StoreError> {
        let root = root.into();
        for directory in [objects_dir(&root), tmp_dir(&root)] {
            fs::create_dir_all(directory).map_err(io_error("create the store directories"))?;
        }
        let lock = File::create(root.join("lock")).map_err(io_error("create the lock file"))?;
        try_lock(&lock).map_err(|error| match error {
            TryLockError::WouldBlock => StoreError::Locked,
            TryLockError::Error(source) => io_error("lock the store")(source),
        })?;

        // Read before cleaning anything, so that a damaged store stays as it is.
        let index = match fs::read(index_path(&root)) {
            Ok(bytes) => Some(Index::decode(&bytes).ok_or(StoreError::IndexCorrupt)?),
            Err(error) if error.kind() == ErrorKind::NotFound => None,
            Err(error) => return Err(io_error("read the index")(error)),
        };
        if index.is_none() && !stored_files(&root)?.is_empty() {
            return Err(StoreError::IndexMissing);
        }
        for entry in fs::read_dir(tmp_dir(&root)).map_err(io_error("list unfinished files"))? {
            let path = entry.map_err(io_error("list unfinished files"))?.path();
            // It only takes up space, which is no reason to refuse to open.
            let _ = delete_file(&path);
        }

        let is_new = index.is_none();
        let mut store = Self {
            root,
            index: index.unwrap_or_default(),
            _lock: lock,
        };
        if is_new {
            // Written before any file, so that a missing index always means loss.
            store.commit(Index::default())?;
        }
        Ok(store)
    }

    /// Copies everything `reader` yields into the store and records that
    /// `owner` uses it. If the same content is already there, the copy is
    /// discarded and only the reference is added.
    ///
    /// There is no size limit: use
    /// [`import_expected`](Self::import_expected) for data from a peer.
    ///
    /// # Errors
    ///
    /// [`StoreError::Source`] if `reader` fails and [`StoreError::Io`] if the
    /// store cannot be written.
    pub fn import(
        &mut self,
        reader: impl Read,
        owner: &OwnerId,
    ) -> Result<ContentHash, StoreError> {
        self.import_checked(reader, owner, None, u64::MAX)
    }

    /// Like [`import`](Self::import), but accepts only content with the hash
    /// `expected` and at most `max_len` bytes. Anything else leaves nothing
    /// behind.
    ///
    /// # Errors
    ///
    /// As for [`import`](Self::import), and [`StoreError::HashMismatch`] or
    /// [`StoreError::TooLarge`] for unexpected content.
    pub fn import_expected(
        &mut self,
        reader: impl Read,
        expected: ContentHash,
        max_len: u64,
        owner: &OwnerId,
    ) -> Result<(), StoreError> {
        self.import_checked(reader, owner, Some(expected), max_len)
            .map(|_| ())
    }

    /// Moves the finished file at `path` into the store instead of copying it,
    /// if it has the hash `expected`, and records that `owner` uses it. If the
    /// same content is already there, the file is deleted.
    ///
    /// `path` must be on the same file system as the store, and nothing may
    /// write to the file any more.
    ///
    /// # Errors
    ///
    /// [`StoreError::Source`] if the file cannot be read,
    /// [`StoreError::HashMismatch`] for unexpected content, and
    /// [`StoreError::Io`] if the store cannot be written. After the first two
    /// the file is still at `path`; after the last it may be gone.
    pub fn import_file(
        &mut self,
        path: &Path,
        expected: ContentHash,
        owner: &OwnerId,
    ) -> Result<(), StoreError> {
        // Opened for writing because Windows flushes only such files.
        let file = File::options()
            .read(true)
            .write(true)
            .open(path)
            .map_err(StoreError::Source)?;
        let actual = ContentHash::of_reader(&file).map_err(StoreError::Source)?;
        if actual != expected {
            return Err(StoreError::HashMismatch { expected, actual });
        }
        let size = file.metadata().map_err(StoreError::Source)?.len();
        file.sync_all().map_err(io_error("flush a file"))?;
        drop(file);
        let file = TempFile {
            path: path.to_owned(),
        };
        self.insert(file, expected, size, owner)
    }

    fn import_checked(
        &mut self,
        reader: impl Read,
        owner: &OwnerId,
        expected: Option<ContentHash>,
        max_len: u64,
    ) -> Result<ContentHash, StoreError> {
        let temp = TempFile::new(&self.root)?;
        let (hash, size) = copy_and_hash(reader, &temp.path, max_len)?;
        if let Some(expected) = expected.filter(|&expected| expected != hash) {
            return Err(StoreError::HashMismatch {
                expected,
                actual: hash,
            });
        }
        self.insert(temp, hash, size, owner)?;
        Ok(hash)
    }

    /// Puts a complete, flushed file whose hash is known into place.
    fn insert(
        &mut self,
        file: TempFile,
        hash: ContentHash,
        size: u64,
        owner: &OwnerId,
    ) -> Result<(), StoreError> {
        // A file of the wrong size was damaged from outside: replace it.
        let target = self.object_path(&hash);
        if !fs::metadata(&target).is_ok_and(|found| found.is_file() && found.len() == size) {
            file.move_to(&target)
                .map_err(io_error("move a file into the store"))?;
            sync_dir(&objects_dir(&self.root))?;
        }

        let mut index = self.index.clone();
        index
            .objects
            .entry(hash)
            .or_insert_with(|| Object {
                size,
                owners: BTreeSet::new(),
            })
            .owners
            .insert(owner.clone());
        self.commit(index)
    }

    /// Records that `owner` uses a file already in the store. Returns `false`
    /// if that was already recorded.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] or [`StoreError::FileMissing`] if there is no
    /// such file, and [`StoreError::Io`] if the index cannot be written.
    pub fn add_reference(
        &mut self,
        hash: &ContentHash,
        owner: &OwnerId,
    ) -> Result<bool, StoreError> {
        self.path(hash)?;
        let mut index = self.index.clone();
        let added = index
            .objects
            .get_mut(hash)
            .is_some_and(|object| object.owners.insert(owner.clone()));
        if added {
            self.commit(index)?;
        }
        Ok(added)
    }

    /// Withdraws `owner`'s reference and deletes the file if it was the last.
    ///
    /// # Errors
    ///
    /// [`StoreError::Io`] if the index cannot be written; the reference and the
    /// file then remain.
    pub fn release(
        &mut self,
        hash: &ContentHash,
        owner: &OwnerId,
    ) -> Result<ReleaseOutcome, StoreError> {
        let mut index = self.index.clone();
        let Some(object) = index.objects.get_mut(hash) else {
            return Ok(ReleaseOutcome::NotReferenced);
        };
        if !object.owners.remove(owner) {
            return Ok(ReleaseOutcome::NotReferenced);
        }
        if !object.owners.is_empty() {
            self.commit(index)?;
            return Ok(ReleaseOutcome::StillReferenced);
        }
        index.objects.remove(hash);
        index.compressed.retain(|_, compressed| compressed != hash);
        // Index first: a crash in between leaves an unused file, not a
        // reference to a deleted one.
        self.commit(index)?;
        Ok(match delete_file(&self.object_path(hash)) {
            Ok(()) => ReleaseOutcome::Removed,
            Err(_) => ReleaseOutcome::RemovalPending,
        })
    }

    /// Remembers that `compressed` is the compressed form of `original`, so a
    /// repeated send can reuse it. A previous entry for `original` is replaced.
    ///
    /// The original itself need not be in the store. The entry is not a
    /// reference and disappears together with the compressed file. That
    /// `compressed` really came from `original` is the caller's claim.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] or [`StoreError::FileMissing`] if the
    /// compressed file is not in the store, and [`StoreError::Io`] if the index
    /// cannot be written.
    pub fn record_compressed(
        &mut self,
        original: ContentHash,
        compressed: ContentHash,
    ) -> Result<(), StoreError> {
        self.path(&compressed)?;
        let mut index = self.index.clone();
        index.compressed.insert(original, compressed);
        self.commit(index)
    }

    /// The compressed form of `original`, if one is recorded and on disk.
    #[must_use]
    pub fn compressed_for(&self, original: &ContentHash) -> Option<ContentHash> {
        let compressed = *self.index.compressed.get(original)?;
        self.path(&compressed).ok().map(|_| compressed)
    }

    /// Whether the store lists this file and it is on disk.
    #[must_use]
    pub fn contains(&self, hash: &ContentHash) -> bool {
        self.path(hash).is_ok()
    }

    /// How many owners use the file. Zero if the store does not list it.
    #[must_use]
    pub fn reference_count(&self, hash: &ContentHash) -> usize {
        self.index
            .objects
            .get(hash)
            .map_or(0, |object| object.owners.len())
    }

    /// Size of the file in bytes, or nothing if the store does not list it.
    #[must_use]
    pub fn size(&self, hash: &ContentHash) -> Option<u64> {
        self.index.objects.get(hash).map(|object| object.size)
    }

    /// Every recorded use of a file, for comparing the store with what the
    /// caller knows about the owners.
    pub fn references(&self) -> impl Iterator<Item = (&ContentHash, &OwnerId)> {
        let objects = self.index.objects.iter();
        objects.flat_map(|(hash, object)| object.owners.iter().map(move |owner| (hash, owner)))
    }

    /// Where the file is, for reading only. Changing it damages the store. Its
    /// content is not checked: see [`verify`](Self::verify).
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] if the store does not list it and
    /// [`StoreError::FileMissing`] if it is gone from the disk.
    pub fn path(&self, hash: &ContentHash) -> Result<PathBuf, StoreError> {
        if !self.index.objects.contains_key(hash) {
            return Err(StoreError::NotFound(*hash));
        }
        let path = self.object_path(hash);
        if path.is_file() {
            Ok(path)
        } else {
            Err(StoreError::FileMissing(*hash))
        }
    }

    /// Reads the whole file and returns whether its content is undamaged.
    ///
    /// # Errors
    ///
    /// As for [`path`](Self::path), and [`StoreError::Io`] if reading fails.
    pub fn verify(&self, hash: &ContentHash) -> Result<bool, StoreError> {
        let file = File::open(self.path(hash)?).map_err(io_error("open a stored file"))?;
        let actual = ContentHash::of_reader(file).map_err(io_error("read a stored file"))?;
        Ok(actual == *hash)
    }

    /// Deletes stored files that the index does not list and returns how many.
    ///
    /// They appear if the app crashes between storing a file and recording its
    /// owner, or between the two steps of deletion. This is never done
    /// automatically: after an older index is restored, newer files look
    /// exactly the same.
    ///
    /// # Errors
    ///
    /// [`StoreError::Io`] if a file cannot be listed or deleted. Files handled
    /// before the failure stay deleted.
    pub fn remove_orphans(&mut self) -> Result<usize, StoreError> {
        let mut removed = 0;
        for hash in stored_files(&self.root)? {
            if !self.index.objects.contains_key(&hash) {
                delete_file(&self.object_path(&hash)).map_err(io_error("delete an unused file"))?;
                removed += 1;
            }
        }
        Ok(removed)
    }

    fn object_path(&self, hash: &ContentHash) -> PathBuf {
        objects_dir(&self.root).join(hash.to_string())
    }

    /// Writes `index` durably, then makes it current.
    fn commit(&mut self, index: Index) -> Result<(), StoreError> {
        let temp = TempFile::new(&self.root)?;
        File::create(&temp.path)
            .and_then(|mut file| {
                file.write_all(&index.encode())?;
                file.sync_all()
            })
            .map_err(io_error("write the index"))?;
        temp.move_to(&index_path(&self.root))
            .map_err(io_error("replace the index"))?;
        // The new index is in place from here on, even if the flush fails.
        self.index = index;
        sync_dir(&self.root)
    }
}

fn objects_dir(root: &Path) -> PathBuf {
    root.join("objects")
}

fn tmp_dir(root: &Path) -> PathBuf {
    root.join("tmp")
}

fn index_path(root: &Path) -> PathBuf {
    root.join("index")
}

/// Deletes a file. One that is already gone counts as deleted.
fn delete_file(path: &Path) -> io::Result<()> {
    match retry_while_busy(|| fs::remove_file(path)) {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

/// Repeats `operation` while Windows says that another process is using the
/// file, for 450 ms in total.
///
/// # Errors
///
/// Returns the last error of `operation`.
pub fn retry_while_busy(mut operation: impl FnMut() -> io::Result<()>) -> io::Result<()> {
    const ACCESS_DENIED: i32 = 5;
    const SHARING_VIOLATION: i32 = 32;

    for attempt in 1..10 {
        match operation() {
            Err(error)
                if cfg!(windows)
                    && matches!(
                        error.raw_os_error(),
                        Some(ACCESS_DENIED | SHARING_VIOLATION)
                    ) =>
            {
                thread::sleep(Duration::from_millis(10 * attempt));
            }
            result => return result,
        }
    }
    operation()
}

/// Hashes of all finished files. Files with other names are not ours.
fn stored_files(root: &Path) -> Result<Vec<ContentHash>, StoreError> {
    let mut hashes = Vec::new();
    for entry in fs::read_dir(objects_dir(root)).map_err(io_error("list stored files"))? {
        let name = entry.map_err(io_error("list stored files"))?.file_name();
        if let Some(hash) = name.to_str().and_then(|name| name.parse().ok()) {
            hashes.push(hash);
        }
    }
    Ok(hashes)
}

/// Copies `reader` to a new file at `path`, flushed to disk and closed.
fn copy_and_hash(
    mut reader: impl Read,
    path: &Path,
    max_len: u64,
) -> Result<(ContentHash, u64), StoreError> {
    let mut file = File::create(path).map_err(io_error("create a file"))?;
    let mut hasher = blake3::Hasher::new();
    let mut buffer = vec![0; COPY_BUFFER_LEN];
    let mut size = 0_u64;
    loop {
        let count = match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(count) => count,
            Err(error) if error.kind() == ErrorKind::Interrupted => continue,
            Err(error) => return Err(StoreError::Source(error)),
        };
        size = size.saturating_add(count as u64);
        if size > max_len {
            return Err(StoreError::TooLarge { max: max_len });
        }
        hasher.update(&buffer[..count]);
        file.write_all(&buffer[..count])
            .map_err(io_error("write a file"))?;
    }
    file.sync_all().map_err(io_error("flush a file"))?;
    Ok((hasher.finalize().into(), size))
}

/// Makes renames in `directory` survive a power cut, where the system lets us.
fn sync_dir(directory: &Path) -> Result<(), StoreError> {
    if cfg!(unix) {
        File::open(directory)
            .and_then(|opened| opened.sync_all())
            .map_err(io_error("flush a directory"))?;
    }
    Ok(())
}
