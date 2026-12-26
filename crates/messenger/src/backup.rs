//! Writing the content of a profile into a backup and reading it from there.

use std::{
    collections::HashSet,
    fmt,
    fs::File,
    io::Cursor,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use connect_backup::{BackupSecret, BlobRef, Content, Repository, Storage, Writer};
use connect_core::{
    content_store::{self, ContentHash, ContentStore},
    identity::{DeviceRecord, NodeId, ProfileKey, SuccessorError},
};
use connect_store::Store;
use tokio::{runtime::Handle, task::spawn_blocking};

use crate::{
    Destination, Error, Messenger,
    context::{Context, now},
    snapshot::{Assembly, Snapshot},
};

/// How far a backup or its restoring has got.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BackupProgress {
    /// Bytes done.
    pub done: u64,
    /// Bytes in total.
    pub total: u64,
}

/// What a finished backup consists of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BackupSummary {
    /// When it was made, in Unix seconds.
    pub created_at: u64,
    /// Bytes that were new and had to be written.
    pub written_bytes: u64,
    /// Files that are not in the backup because this device itself cannot read
    /// them any more.
    pub unreadable_files: usize,
}

/// What to do about files that are missing or damaged in a backup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LostFiles {
    /// Stop with [`Error::BackupFileDamaged`].
    Refuse,
    /// Go on without them. Those of the contacts are asked for again.
    Skip,
}

/// A profile that was put together from a backup.
#[derive(Debug)]
pub struct Restored {
    /// The new database.
    pub store: Store,
    /// Files that could not be had.
    pub lost_files: usize,
}

/// Counts bytes and tells about them.
struct Counter<'a> {
    done: AtomicU64,
    total: u64,
    report: &'a (dyn Fn(BackupProgress) + Send + Sync),
}

impl Counter<'_> {
    fn add(&self, bytes: u64) {
        let done = self.done.fetch_add(bytes, Ordering::Relaxed) + bytes;
        let total = self.total;
        (self.report)(BackupProgress { done, total });
    }
}

impl Messenger {
    /// Writes the profile key, the contacts, the conversations and the files into
    /// the backup in `storage`. What is there already is not written again. If it
    /// is interrupted, the last backup stays usable, and the next attempt goes on
    /// from there.
    ///
    /// The settings named in `without_settings` are left out: those that belong to
    /// this device, above all its record. The device key never gets here.
    ///
    /// `report` is called from time to time, on another thread.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Locked`] if the profile has moved to another device,
    /// [`Error::BackupRunning`] while there is another call, [`Error::Backup`] if
    /// the storage fails or belongs to somebody else, or another [`Error`].
    pub async fn back_up(
        &self,
        storage: Arc<dyn Storage>,
        secret: BackupSecret,
        without_settings: &'static [&'static str],
        report: impl Fn(BackupProgress) + Send + Sync + 'static,
    ) -> Result<BackupSummary, Error> {
        if self.is_locked() {
            return Err(Error::Locked);
        }
        let context = self.context.clone();
        let running = context.backing_up.clone().try_lock_owned();
        let running = running.map_err(|_| Error::BackupRunning)?;
        let runtime = Handle::current();
        let write = move || {
            // Until the work is over, even if nobody waits for it any more.
            let _running = running;
            let repository = Repository::open_or_create(storage, &secret)?;
            let collector = Collector { context, runtime };
            collector.back_up(&repository, without_settings, &report)
        };
        spawn_blocking(write).await.map_err(|_| Error::Stopped)?
    }
}

/// A file of the content store.
struct StoredFile {
    blob: BlobRef,
    path: PathBuf,
}

struct Collector {
    context: Arc<Context>,
    runtime: Handle,
}

impl Collector {
    fn back_up(
        &self,
        repository: &Repository,
        without_settings: &'static [&'static str],
        report: &(dyn Fn(BackupProgress) + Send + Sync),
    ) -> Result<BackupSummary, Error> {
        let created_at = now();
        let profile = self.context.profile.secret_bytes();
        let generation = self.context.record.generation();
        let mut writer = repository.writer(&profile, generation)?;

        let previous = writer.previous().map(|content| &content.conversations);
        let previous = previous.into_iter().flatten();
        let known = previous.filter(|blob| writer.contains(blob)).copied();
        let known: HashSet<BlobRef> = known.collect();
        let take = move |store: &mut Store| {
            Snapshot::take(store, without_settings, |hash, len| {
                known.contains(&BlobRef { hash: *hash, len })
            })
        };
        let Snapshot { pieces, files } = self.runtime.block_on(self.context.db.run(take))??;
        let count = files.len();
        let files = self.stored(files)?;

        let is_new = |blob: &&BlobRef| !writer.contains(blob);
        let piece_blobs: Vec<_> = pieces
            .iter()
            .map(|piece| BlobRef {
                hash: piece.hash,
                len: piece.len,
            })
            .collect();
        let blobs = piece_blobs
            .iter()
            .chain(files.iter().map(|file| &file.blob));
        let counter = Counter {
            done: AtomicU64::new(0),
            total: blobs.filter(is_new).map(|blob| blob.len).sum(),
            report,
        };
        for (piece, blob) in pieces.into_iter().zip(&piece_blobs) {
            if let Some(content) = piece.content
                && !writer.contains(blob)
            {
                writer.add(*blob, Cursor::new(content))?;
                counter.add(blob.len);
            }
        }
        let mut added = Vec::with_capacity(files.len());
        for file in files {
            if self.add_file(&mut writer, &file, &counter)? {
                added.push(file.blob);
            }
        }
        if *self.context.is_locked.borrow() {
            return Err(Error::Locked);
        }
        let unreadable_files = count - added.len();
        let summary = writer.commit(created_at, piece_blobs, added)?;
        Ok(BackupSummary {
            created_at,
            written_bytes: summary.written_bytes,
            unreadable_files,
        })
    }

    /// Finds the files in the content store. One can be gone because its message was
    /// deleted a moment ago.
    fn stored(&self, hashes: Vec<ContentHash>) -> Result<Vec<StoredFile>, Error> {
        let find = move |files: &mut ContentStore| {
            let find = |hash: ContentHash| {
                let len = files.size(&hash)?;
                let path = files.path(&hash).ok()?;
                let blob = BlobRef { hash, len };
                Some(StoredFile { blob, path })
            };
            hashes.into_iter().filter_map(find).collect()
        };
        self.runtime.block_on(self.context.files.run(find))
    }

    /// Returns `false` if the file cannot be read or is damaged. It must not keep
    /// everything else out of the backup.
    fn add_file(
        &self,
        writer: &mut Writer<'_>,
        file: &StoredFile,
        counter: &Counter<'_>,
    ) -> Result<bool, Error> {
        if writer.contains(&file.blob) {
            return Ok(true);
        }
        if *self.context.is_locked.borrow() {
            return Err(Error::Locked);
        }
        let added = match File::open(&file.path) {
            Ok(source) => writer.add(file.blob, source),
            Err(error) => Err(connect_backup::Error::Source(error)),
        };
        counter.add(file.blob.len);
        match added {
            Ok(()) => Ok(true),
            Err(connect_backup::Error::Source(_) | connect_backup::Error::SourceDamaged) => {
                Ok(false)
            }
            Err(error) => Err(error.into()),
        }
    }
}

/// A backup that was opened with its phrase, on a device without a profile.
///
/// The methods block, because they read from the storage.
pub struct FoundBackup {
    repository: Repository,
    content: Content,
}

/// Shows nothing of the content.
impl fmt::Debug for FoundBackup {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FoundBackup")
            .field("content", &self.content)
            .finish_non_exhaustive()
    }
}

impl FoundBackup {
    /// Opens the newest backup in `storage`.
    ///
    /// # Errors
    ///
    /// Returns the errors of [`Repository::open`] and [`Repository::latest`].
    pub fn open(
        storage: Arc<dyn Storage>,
        secret: &BackupSecret,
    ) -> Result<Self, connect_backup::Error> {
        let repository = Repository::open(storage, secret)?;
        let content = repository.latest()?.content;
        Ok(Self {
            repository,
            content,
        })
    }

    /// When it was made, in Unix seconds. Show it to the user before anything is
    /// restored: only they can notice that a storage offers an old backup.
    #[must_use]
    pub fn created_at(&self) -> u64 {
        self.content.created_at
    }

    /// Bytes to read.
    #[must_use]
    pub fn size(&self) -> u64 {
        let blobs = self.content.conversations.iter().chain(&self.content.files);
        blobs.map(|blob| blob.len).sum()
    }

    /// The key of the profile.
    #[must_use]
    pub fn profile(&self) -> ProfileKey {
        ProfileKey::from_secret_bytes(&self.content.profile)
    }

    /// Signs the record of this device, which is `node` from now on. The device that
    /// had the profile before locks when it learns about it. See
    /// [`DeviceRecord::issue_after_restore`].
    ///
    /// # Errors
    ///
    /// Returns [`SuccessorError::GenerationExhausted`].
    pub fn issue_record(&self, node: NodeId) -> Result<DeviceRecord, SuccessorError> {
        let Content {
            generation,
            created_at,
            ..
        } = self.content;
        DeviceRecord::issue_after_restore(&self.profile(), node, generation, created_at, now())
    }

    /// Puts the database and the files together at `destination`. After an error
    /// what is there is incomplete and has to be deleted.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Backup`] if the storage fails or a part of the conversations
    /// is missing or damaged, [`Error::BackupFileDamaged`] if that is so for a file
    /// and `lost_files` does not allow it, or another [`Error`] if the device's own
    /// disk fails.
    pub fn restore(
        &self,
        destination: &Destination,
        lost_files: LostFiles,
        report: &(dyn Fn(BackupProgress) + Send + Sync),
    ) -> Result<Restored, Error> {
        let counter = Counter {
            done: AtomicU64::new(0),
            total: self.size(),
            report,
        };
        let pieces = self.content.conversations.iter().map(|blob| {
            let content = self.repository.read(*blob)?;
            counter.add(blob.len);
            Ok::<_, Error>(content.to_vec())
        });
        let owner = self.profile().public();
        let mut assembly = Assembly::begin(destination, owner, pieces)?;
        let mut lost = 0;
        for BlobRef { hash, len } in self.content.files.iter().copied() {
            if assembly.needs(&hash) {
                let content = self.repository.reader(BlobRef { hash, len });
                match assembly.add_file(hash, len, content).map_err(read_error) {
                    Err(Error::BackupFileDamaged) if lost_files == LostFiles::Skip => {
                        assembly.give_up(&hash)?;
                        lost += 1;
                    }
                    added => added?,
                }
            }
            counter.add(len);
        }
        Ok(Restored {
            store: assembly.finish(),
            lost_files: lost,
        })
    }
}

/// Tells a damaged file from a storage that cannot be reached, for which it would be
/// wrong to go on without the file.
fn read_error(error: content_store::StoreError) -> Error {
    match error {
        content_store::StoreError::Source(error) => {
            match connect_backup::Error::from_reader(error) {
                connect_backup::Error::Missing | connect_backup::Error::Damaged => {
                    Error::BackupFileDamaged
                }
                error => error.into(),
            }
        }
        error => error.into(),
    }
}
