//! The folder of a profile: creating it and opening it again.
//!
//! | Name | Content |
//! |---|---|
//! | `id` | Random name of the profile's entry in the key storage |
//! | `lock` | Held while the app runs |
//! | `messages.db` | Database, encrypted |
//! | `files`, `downloads` | Files of the conversations |
//! | `restoring`, `restored` | A profile that is put together from a backup |
//! | `arriving` | A profile that comes from another device |
//! | `erasing` | There while the profile is being deleted |
//! | `webview` | What the webview keeps, such as the chosen theme |
//!
//! The keys belong to the `id`, not to the place of the folder. Two profiles can
//! therefore never use each other's keys, and a folder may be moved.

mod arrival;
mod restore;

pub(crate) use restore::{BACKUP_SECRET, kept_secret, secret_to_keep};

use std::{
    fs::{self, File, TryLockError},
    io,
    path::{Path, PathBuf},
};

use connect_core::{
    contact_request::is_valid_name, content_store::ContentStore, file_lock::try_lock,
    identity::DeviceRecord,
};
use connect_messenger::{CallSupport, Config};
use connect_store::{Store, StoreError};
use zeroize::Zeroizing;

use crate::{
    app::backup::OF_THIS_DEVICE,
    dto::{from_hex, hex, now},
    error::{Code, Failure},
    secrets::{Keys, SecretStorage, Unavailable},
};

/// Settings in the database.
pub(crate) const NAME: &str = "name";
pub(crate) const RECORD: &str = "device-record";

/// The generation of a profile that has never moved.
const FIRST_GENERATION: u64 = 1;

/// A profile's folder, which no other process uses.
#[derive(Debug)]
pub(crate) struct Folder {
    path: PathBuf,
    /// Released when the process ends, however that happens.
    _lock: File,
}

/// A profile that is ready to start.
pub(crate) struct Profile {
    keys: Keys,
    name: String,
    record: DeviceRecord,
    store: Store,
    files: ContentStore,
    downloads: PathBuf,
}

impl From<io::Error> for Failure {
    fn from(_: io::Error) -> Self {
        Self::DataUnreadable
    }
}

impl Folder {
    /// Takes the folder, creating it if needed.
    pub(crate) fn open(path: PathBuf) -> Result<Self, Failure> {
        fs::create_dir_all(&path)?;
        let lock = File::create(path.join("lock"))?;
        match try_lock(&lock) {
            Ok(()) => Ok(Self { path, _lock: lock }),
            Err(TryLockError::WouldBlock) => Err(Failure::ProfileInUse),
            Err(TryLockError::Error(error)) => Err(error.into()),
        }
    }

    /// Where everything of the profile is.
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    fn database(&self) -> PathBuf {
        self.path.join("messages.db")
    }

    /// Opens the profile, or returns nothing if none was completely created.
    pub(crate) fn load(&self, storage: &dyn SecretStorage) -> Result<Option<Profile>, Failure> {
        self.finish_erasing(storage)?;
        self.finish_arrival(storage)?;
        self.finish_restoring()?;
        let has_data = self.database().try_exists()?;
        let keys = match self.id()? {
            Some(id) => Keys::load(storage, &id)?,
            None => None,
        };
        match keys {
            // Creation never began, or stopped before there was any data.
            _ if !has_data => Ok(None),
            // Starting over would make the conversations unreadable for good.
            None => Err(Failure::KeysMissing),
            Some(keys) => {
                let store = Store::open(&self.database(), &keys.database, keys.profile.public())?;
                self.complete(storage, keys, store)
            }
        }
    }

    /// The name of the profile's keys in the key storage, and what is stored there.
    pub(crate) fn stored_keys(
        &self,
        storage: &dyn SecretStorage,
    ) -> Result<(String, Zeroizing<Vec<u8>>), Failure> {
        let id = self.id()?.ok_or(Failure::KeysMissing)?;
        let saved = storage
            .load(&id)
            .map_err(|Unavailable| Failure::KeyStorageUnavailable)?;
        Ok((id, saved.ok_or(Failure::KeysMissing)?))
    }

    /// Opens the profile with keys that a password has unsealed.
    pub(crate) fn open_with(
        &self,
        storage: &dyn SecretStorage,
        keys: &[u8],
    ) -> Result<Option<Profile>, Failure> {
        let keys = Keys::decode(keys)?;
        let store = Store::open(&self.database(), &keys.database, keys.profile.public())?;
        self.complete(storage, keys, store)
    }

    /// Creates the profile, or finishes what an interrupted attempt began.
    pub(crate) fn create(&self, storage: &dyn SecretStorage, name: &str) -> Result<Profile, Code> {
        if !is_valid_name(name) {
            return Err(Code::InvalidName);
        }
        let id = match self.id()? {
            Some(id) => id,
            None => self.create_id()?,
        };
        let keys = match Keys::load(storage, &id)? {
            Some(keys) => keys,
            // Also reached if the data appeared after `load`, which cannot
            // happen while the folder is locked.
            None if self.database().try_exists().map_err(Failure::from)? => {
                return Err(Failure::KeysMissing.into());
            }
            None => {
                let keys = Keys::generate()?;
                keys.save(storage, &id)?;
                keys
            }
        };
        let owner = keys.profile.public();
        let mut store = match Store::create(&self.database(), &keys.database, owner) {
            Err(StoreError::AlreadyExists) => Store::open(&self.database(), &keys.database, owner),
            created => created,
        }
        .map_err(Failure::from)?;
        if store.setting(RECORD).map_err(Failure::from)?.is_none() {
            let node = keys.device.node_id();
            let record = DeviceRecord::issue(&keys.profile, node, FIRST_GENERATION, now());
            let stored = store.set_setting(RECORD, &record.encode());
            stored.map_err(Failure::from)?;
        }
        // Last, because the profile counts as created once it has a name.
        let stored = store.set_setting(NAME, name.as_bytes());
        stored.map_err(Failure::from)?;
        let profile = self.complete(storage, keys, store)?;
        Ok(profile.ok_or(Failure::Internal)?)
    }

    fn complete(
        &self,
        storage: &dyn SecretStorage,
        keys: Keys,
        mut store: Store,
    ) -> Result<Option<Profile>, Failure> {
        let (Some(name), Some(record)) = (store.setting(NAME)?, store.setting(RECORD)?) else {
            return Ok(None);
        };
        self.take_in_backup_secret(storage, &mut store)?;
        Ok(Some(Profile {
            name: String::from_utf8(name).map_err(|_| Failure::DataDamaged)?,
            record: DeviceRecord::decode(&record).map_err(|_| Failure::DataDamaged)?,
            keys,
            store,
            files: ContentStore::open(self.path.join("files"))?,
            downloads: self.path.join("downloads"),
        }))
    }

    /// The profile's name in the key storage, if there is a usable one.
    fn id(&self) -> Result<Option<String>, Failure> {
        let text = match fs::read_to_string(id_path(&self.path)) {
            Ok(text) => text,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) if error.kind() == io::ErrorKind::InvalidData => String::new(),
            Err(error) => return Err(error.into()),
        };
        Ok(from_hex::<16>(&text).map(|_| text))
    }

    fn create_id(&self) -> Result<String, Failure> {
        let id = new_id()?;
        fs::write(id_path(&self.path), &id)?;
        Ok(id)
    }
}

fn new_id() -> Result<String, Failure> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).map_err(|_| Failure::Internal)?;
    Ok(hex(&bytes))
}

fn id_path(folder: &Path) -> PathBuf {
    folder.join("id")
}

impl Profile {
    pub(crate) fn into_config(
        self,
        network: connect_net::Config,
        calls: Option<CallSupport>,
    ) -> Config {
        Config {
            profile: self.keys.profile,
            name: self.name,
            device_key: self.keys.device,
            record: self.record,
            invite_key: self.keys.invite,
            network,
            beacon: None,
            store: self.store,
            files: self.files,
            downloads: self.downloads,
            calls,
            device_settings: OF_THIS_DEVICE,
        }
    }
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;
    use crate::secrets::tests::Memory;

    fn folder(dir: &TempDir) -> Folder {
        Folder::open(dir.path().join("profile")).unwrap()
    }

    fn owner(profile: &Profile) -> connect_core::identity::ProfileId {
        profile.keys.profile.public()
    }

    #[test]
    fn a_profile_is_opened_again_with_the_same_keys() {
        let (dir, storage) = (tempfile::tempdir().unwrap(), Memory::default());
        assert!(folder(&dir).load(&storage).unwrap().is_none());
        let created = folder(&dir).create(&storage, "Ира").unwrap();
        let (id, record) = (owner(&created), created.record.clone());
        drop(created);
        let loaded = folder(&dir).load(&storage).unwrap().unwrap();
        assert_eq!((owner(&loaded), &loaded.record), (id, &record));
        assert_eq!(loaded.name, "Ира");
    }

    #[test]
    fn two_folders_share_one_storage_but_no_keys() {
        let storage = Memory::default();
        let dirs = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
        let [one, other] = dirs.each_ref().map(|dir| {
            let created = folder(dir).create(&storage, "Same name");
            owner(&created.unwrap())
        });
        assert_ne!(one, other);
        assert_eq!(storage.entries.lock().unwrap().len(), 2);
    }

    #[test]
    fn a_folder_is_used_once_at_a_time() {
        let dir = tempfile::tempdir().unwrap();
        let first = folder(&dir);
        let second = Folder::open(dir.path().join("profile"));
        assert_eq!(second.err(), Some(Failure::ProfileInUse));
        drop(first);
        drop(folder(&dir));
    }

    #[test]
    fn data_without_keys_is_reported_and_left_alone() {
        let (dir, storage) = (tempfile::tempdir().unwrap(), Memory::default());
        drop(folder(&dir).create(&storage, "Ира"));
        let database = dir.path().join("profile").join("messages.db");
        let before = fs::read(&database).unwrap();

        storage.entries.lock().unwrap().clear();
        let folder = folder(&dir);
        assert_eq!(folder.load(&storage).err(), Some(Failure::KeysMissing));
        let created = folder.create(&storage, "Ира").err();
        assert_eq!(created, Some(Failure::KeysMissing.into()));
        assert_eq!(fs::read(&database).unwrap(), before);
        assert!(storage.entries.lock().unwrap().is_empty());
    }

    #[test]
    fn a_locked_storage_stops_the_app() {
        let dir = tempfile::tempdir().unwrap();
        let locked = Memory {
            is_locked: true,
            ..Memory::default()
        };
        let created = folder(&dir).create(&locked, "Ира").err();
        assert_eq!(created, Some(Failure::KeyStorageUnavailable.into()));
        // Neither the keys nor data without them were written.
        assert!(!dir.path().join("profile").join("messages.db").exists());
        assert_eq!(
            folder(&dir).load(&locked).err(),
            Some(Failure::KeyStorageUnavailable)
        );
    }

    #[test]
    fn an_interrupted_creation_goes_on_with_the_same_keys() {
        let (dir, storage) = (tempfile::tempdir().unwrap(), Memory::default());
        let created = folder(&dir).create(&storage, "Ира").unwrap();
        let id = owner(&created);
        drop(created);
        for entry in fs::read_dir(dir.path().join("profile")).unwrap() {
            let entry = entry.unwrap();
            if entry
                .file_name()
                .to_string_lossy()
                .starts_with("messages.db")
            {
                fs::remove_file(entry.path()).unwrap();
            }
        }
        let folder = folder(&dir);
        assert!(folder.load(&storage).unwrap().is_none());
        let again = folder.create(&storage, "Ира").unwrap();
        assert_eq!(owner(&again), id);
    }

    #[test]
    fn a_bad_name_creates_nothing() {
        let (dir, storage) = (tempfile::tempdir().unwrap(), Memory::default());
        for name in ["", "  ", "a\nb"] {
            assert_eq!(
                folder(&dir).create(&storage, name).err(),
                Some(Code::InvalidName)
            );
        }
        assert!(storage.entries.lock().unwrap().is_empty());
    }
}
