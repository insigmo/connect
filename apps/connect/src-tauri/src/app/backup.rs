//! The recovery phrase, backups and restoring, as the interface sees them.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

use connect_messenger::{
    BackupProgress, FoundBackup, LostFiles,
    storage::{
        BackupSecret, Error as BackupError, LocalFolder, PHRASE_WORDS, Phrase, PhraseError,
        Repository,
    },
};
use connect_store::Store;
use serde::{Deserialize, Serialize};
use tokio::task::spawn_blocking;
use zeroize::Zeroizing;

use super::App;
use crate::{
    dto::{AppEvent, Status},
    error::{Code, Failure},
    profile::{Folder, RECORD},
};

/// Settings in the database. They belong to this device and not into the backup.
const FOLDER: &str = "backup-folder";
const LAST: &str = "backup-last";
const OF_THIS_DEVICE: &[&str] = &[RECORD, FOLDER, LAST];

/// Words that the user has to repeat, to show that the phrase was written down.
const REPEATED_WORDS: usize = 3;

/// The interface draws a bar, which needs no more than this.
const PROGRESS_PAUSE: Duration = Duration::from_millis(100);

/// What the app remembers between two steps of the user.
#[derive(Default)]
pub(super) struct Pending {
    phrase: Option<NewPhrase>,
    /// Where to look for a backup to restore.
    source: Option<PathBuf>,
    found: Option<Arc<Found>>,
}

struct NewPhrase {
    phrase: Phrase,
    repeated: [usize; REPEATED_WORDS],
}

struct Found {
    backup: FoundBackup,
    secret: BackupSecret,
    folder: PathBuf,
}

/// The last backup that this device has made.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LastBackupDto {
    pub(crate) at: u64,
    /// Files that this device could not read.
    pub(crate) unreadable_files: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BackupDto {
    /// Whether this system has a place for backups yet.
    pub(crate) available: bool,
    pub(crate) has_phrase: bool,
    /// Name of the folder, without the way to it.
    pub(crate) folder: Option<String>,
    pub(crate) last: Option<LastBackupDto>,
}

/// A new phrase. This is the only time that the interface gets it.
#[derive(Serialize)]
pub(crate) struct PhraseDto {
    pub(crate) words: Vec<&'static str>,
    /// Which words to ask for, counted from 0.
    pub(crate) repeated: [usize; REPEATED_WORDS],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(
    tag = "result",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub(crate) enum FindDto {
    Found {
        created_at: u64,
        size: u64,
    },
    /// A misspelt word, counted from 1.
    UnknownWord {
        number: usize,
    },
}

impl App {
    fn pending<T>(&self, change: impl FnOnce(&mut Pending) -> T) -> T {
        change(&mut self.state().backup)
    }

    fn profile_folder(&self) -> Result<Arc<Folder>, Code> {
        let folder = self.state().folder.clone();
        Ok(folder.ok_or(Failure::Internal)?)
    }

    async fn backup_secret(&self) -> Result<Option<BackupSecret>, Code> {
        let (folder, storage) = (self.profile_folder()?, self.storage.clone());
        let load = spawn_blocking(move || folder.backup_secret(storage.as_ref()));
        Ok(load.await.map_err(|_| Failure::Internal)??)
    }

    async fn backup_folder(&self) -> Result<Option<PathBuf>, Code> {
        let read = |store: &Store| store.setting(FOLDER);
        let path = self.messenger()?.read(read).await?;
        let path = path.and_then(|path| String::from_utf8(path).ok());
        Ok(path.filter(|path| !path.is_empty()).map(PathBuf::from))
    }

    pub(crate) async fn backup(&self) -> Result<BackupDto, Code> {
        let last = self.messenger()?.read(|store| store.setting(LAST)).await?;
        let folder = self.backup_folder().await?;
        Ok(BackupDto {
            available: cfg!(desktop),
            has_phrase: self.backup_secret().await?.is_some(),
            folder: folder.as_deref().map(folder_name),
            last: last.and_then(|last| serde_json::from_slice(&last).ok()),
        })
    }

    /// Makes a phrase. It counts only after
    /// [`confirm_phrase`](Self::confirm_phrase).
    pub(crate) fn new_phrase(&self) -> Result<PhraseDto, Code> {
        if self.messenger()?.is_locked() {
            return Err(Code::Locked);
        }
        let phrase = Phrase::generate()?;
        let new = PhraseDto {
            words: phrase.words(),
            repeated: some_words()?,
        };
        let repeated = new.repeated;
        self.pending(|pending| pending.phrase = Some(NewPhrase { phrase, repeated }));
        Ok(new)
    }

    /// Forgets a phrase that the user did not confirm.
    pub(crate) fn forget_phrase(&self) {
        self.pending(|pending| pending.phrase = None);
    }

    /// Uses the new phrase from now on, if the user knows the words asked for. A
    /// backup with an earlier phrase stays where it is, and a folder has to be
    /// chosen again.
    pub(crate) async fn confirm_phrase(&self, words: Zeroizing<Vec<String>>) -> Result<(), Code> {
        let secret = self.pending(|pending| {
            let new = pending.phrase.as_ref().ok_or(Failure::Internal)?;
            let known = new.phrase.words();
            let expected = new.repeated.iter().map(|&index| known[index]);
            let typed = words.iter().map(|word| word.trim().to_lowercase());
            if typed.eq(expected) {
                Ok(new.phrase.secret())
            } else {
                Err(Code::WrongWords)
            }
        })?;
        // First what fails if the profile has moved to another device.
        let messenger = self.messenger()?;
        messenger.save_setting(FOLDER, Vec::new()).await?;
        messenger.save_setting(LAST, Vec::new()).await?;
        let (folder, storage) = (self.profile_folder()?, self.storage.clone());
        let save = move || folder.save_backup_secret(storage.as_ref(), &secret);
        let saved = spawn_blocking(save).await;
        saved.map_err(|_| Failure::Internal)??;
        self.forget_phrase();
        Ok(())
    }

    /// Uses `path` for backups from now on.
    #[cfg_attr(mobile, allow(dead_code, reason = "phones have no folder to choose"))]
    pub(crate) async fn set_backup_folder(&self, path: PathBuf) -> Result<(), Code> {
        let secret = self.backup_secret().await?.ok_or(Code::NoPhrase)?;
        let text = path.to_str().ok_or(Code::BackupStorage)?.to_owned();
        let check = move || {
            let folder = LocalFolder::create(&path).map_err(BackupError::Storage)?;
            // The backup of another phrase is noticed now and not hours later.
            match Repository::open(Arc::new(folder), &secret) {
                Ok(_) | Err(BackupError::NoBackup) => Ok(()),
                Err(error) => Err(error),
            }
        };
        let checked = spawn_blocking(check).await;
        checked.map_err(|_| Failure::Internal)??;
        let messenger = self.messenger()?;
        messenger.save_setting(FOLDER, text.into_bytes()).await?;
        Ok(messenger.save_setting(LAST, Vec::new()).await?)
    }

    /// Writes a backup and returns when it is complete.
    pub(crate) async fn back_up(self: &Arc<Self>) -> Result<LastBackupDto, Code> {
        let messenger = self.messenger()?;
        let secret = self.backup_secret().await?.ok_or(Code::NoPhrase)?;
        let path = self.backup_folder().await?.ok_or(Code::NoBackupFolder)?;
        let folder = spawn_blocking(move || LocalFolder::create(&path)).await;
        let folder = folder.map_err(|_| Failure::Internal)?;
        let folder = Arc::new(folder.map_err(|_| Code::BackupStorage)?);
        let report = self.progress();
        let written = messenger.back_up(folder, secret, OF_THIS_DEVICE, report);
        let summary = written.await?;
        let last = LastBackupDto {
            at: summary.created_at,
            unreadable_files: summary.unreadable_files,
        };
        messenger.save_setting(LAST, to_json(last)?).await?;
        Ok(last)
    }

    /// Tells the interface about the progress, but not about every step.
    fn progress(self: &Arc<Self>) -> impl Fn(BackupProgress) + Send + Sync + 'static {
        let app = self.clone();
        let last = std::sync::Mutex::new(None::<Instant>);
        move |BackupProgress { done, total }| {
            let mut last = last
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let is_soon = last.is_some_and(|last| last.elapsed() < PROGRESS_PAUSE);
            if !is_soon || done == total {
                *last = Some(Instant::now());
                (app.report)(AppEvent::BackupProgress { done, total });
            }
        }
    }

    /// Remembers where the backup is that the user wants to restore, and returns the
    /// name to show.
    #[cfg_attr(mobile, allow(dead_code, reason = "phones have no folder to choose"))]
    pub(crate) fn set_restore_folder(&self, path: PathBuf) -> String {
        let name = folder_name(&path);
        self.pending(|pending| {
            pending.source = Some(path);
            pending.found = None;
        });
        name
    }

    /// Opens the backup in the chosen folder. Nothing is restored yet.
    pub(crate) async fn find_backup(&self, phrase: Zeroizing<String>) -> Result<FindDto, Code> {
        let folder = self.pending(|pending| pending.source.clone());
        let folder = folder.ok_or(Code::NoBackupFolder)?;
        let phrase = match Phrase::parse(&phrase) {
            Ok(phrase) => phrase,
            Err(PhraseError::UnknownWord { number }) => {
                return Ok(FindDto::UnknownWord { number });
            }
            Err(PhraseError::WordCount { .. }) => return Err(Code::WordCount),
            Err(PhraseError::Checksum) => return Err(Code::WrongWords),
        };
        let find = move || {
            let secret = phrase.secret();
            let storage = LocalFolder::open(&folder).map_err(|error| match error.kind() {
                std::io::ErrorKind::NotFound => BackupError::NoBackup,
                _ => BackupError::Storage(error),
            })?;
            let backup = FoundBackup::open(Arc::new(storage), &secret)?;
            Ok::<_, BackupError>(Found {
                backup,
                secret,
                folder,
            })
        };
        let found = spawn_blocking(find).await;
        let found = found.map_err(|_| Failure::Internal)??;
        let answer = FindDto::Found {
            created_at: found.backup.created_at(),
            size: found.backup.size(),
        };
        self.pending(|pending| pending.found = Some(Arc::new(found)));
        Ok(answer)
    }

    /// Restores the backup that was [found](Self::find_backup) and opens the
    /// profile. Returns how many files could not be had, which is an error unless
    /// `without_damaged` allows it.
    pub(crate) async fn restore_backup(
        self: &Arc<Self>,
        without_damaged: bool,
    ) -> Result<usize, Code> {
        let _changing = self.changing.lock().await;
        if self.status() != Status::New {
            return Err(Failure::Internal.into());
        }
        let found = self.pending(|pending| pending.found.clone());
        let found = found.ok_or(Code::NoBackup)?;
        let lost_files = if without_damaged {
            LostFiles::Skip
        } else {
            LostFiles::Refuse
        };
        let last = LastBackupDto {
            at: found.backup.created_at(),
            unreadable_files: 0,
        };
        // This device goes on with the same backup.
        let path = found.folder.to_str().unwrap_or_default().to_owned();
        let settings = [(FOLDER, path.into_bytes()), (LAST, to_json(last)?)];
        let (folder, storage) = (self.profile_folder()?, self.storage.clone());
        let report = self.progress();
        let restore = move || {
            let Found { backup, secret, .. } = &*found;
            folder.restore(
                storage.as_ref(),
                backup,
                secret,
                lost_files,
                &settings,
                &report,
            )
        };
        let restored = spawn_blocking(restore).await;
        let (profile, missing_files) = restored.map_err(|_| Failure::Internal)??;
        self.pending(|pending| *pending = Pending::default());
        self.run(profile).await?;
        Ok(missing_files)
    }
}

fn to_json(last: LastBackupDto) -> Result<Vec<u8>, Failure> {
    serde_json::to_vec(&last).map_err(|_| Failure::Internal)
}

/// The last part of a path, or all of it for a disk.
fn folder_name(path: &Path) -> String {
    let name = path.file_name().unwrap_or(path.as_os_str());
    name.to_string_lossy().into_owned()
}

/// Different words in their order.
fn some_words() -> Result<[usize; REPEATED_WORDS], Failure> {
    let mut random = [0; REPEATED_WORDS];
    getrandom::fill(&mut random).map_err(|_| Failure::Internal)?;
    let part = PHRASE_WORDS / REPEATED_WORDS;
    let mut index = 0;
    Ok(random.map(|byte: u8| {
        let word = index * part + usize::from(byte) % part;
        index += 1;
        word
    }))
}
