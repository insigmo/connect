//! Creating a profile that comes from another device, and erasing one that has gone
//! to another device.
//!
//! What arrives is collected in the folder `arriving`, whose keys are kept in an
//! entry of their own, without a profile key. The profile exists on this device from
//! the moment when the key storage has all of its keys: the database has the new
//! record by then. The rest is only renaming, in the same way as after a restored
//! backup, and is made up for at the next start.

use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

use connect_core::{
    content_store::retry_while_busy,
    identity::{DeviceRecord, ProfileKey},
};
use connect_messenger::{ArrivalConfig, Destination};
use connect_net::{DeviceKey, InviteKey};
use connect_store::{DatabaseKey, Store};
use zeroize::Zeroizing;

use super::{
    Folder, RECORD, id_path, new_id,
    restore::{COMPLETE, remove_folder, secret_name},
};
use crate::{
    dto::from_hex,
    error::Failure,
    secrets::{Keys, SecretStorage, Unavailable},
};

const ARRIVING: &str = "arriving";
/// It exists while a profile is being erased, and names its keys.
const ERASING: &str = "erasing";

const KEYS_VERSION: u8 = 1;
const KEY_LEN: usize = 32;

/// The keys of a device that waits for a profile.
struct NewKeys {
    device: DeviceKey,
    invite: InviteKey,
    database: DatabaseKey,
}

impl NewKeys {
    /// The entry in the key storage next to the later one of all keys.
    fn name(id: &str) -> String {
        format!("{id}.arriving")
    }

    fn generate() -> Result<Self, Failure> {
        Ok(Self {
            device: DeviceKey::generate(),
            invite: InviteKey::generate(),
            database: DatabaseKey::generate()?,
        })
    }

    fn save(&self, storage: &dyn SecretStorage, id: &str) -> Result<(), Failure> {
        let mut bytes = Zeroizing::new(Vec::with_capacity(1 + 3 * KEY_LEN));
        bytes.push(KEYS_VERSION);
        bytes.extend_from_slice(self.device.secret_bytes().as_slice());
        bytes.extend_from_slice(self.invite.secret_bytes().as_slice());
        bytes.extend_from_slice(self.database.as_bytes());
        storage
            .save(&Self::name(id), &bytes)
            .map_err(|Unavailable| Failure::KeyStorageUnavailable)
    }

    fn load(storage: &dyn SecretStorage, id: &str) -> Result<Option<Self>, Failure> {
        let saved = storage
            .load(&Self::name(id))
            .map_err(|Unavailable| Failure::KeyStorageUnavailable)?;
        let Some(saved) = saved else {
            return Ok(None);
        };
        let [KEYS_VERSION, keys @ ..] = saved.as_slice() else {
            return Ok(None);
        };
        let ([device, invite, database], []) = keys.as_chunks::<KEY_LEN>() else {
            return Ok(None);
        };
        Ok(Some(Self {
            device: DeviceKey::from_secret_bytes(device),
            invite: InviteKey::from_secret_bytes(invite),
            database: DatabaseKey::from_bytes(database),
        }))
    }
}

/// The name of the keys in `folder`, if there is a usable one.
fn id_in(folder: &Path) -> Result<Option<String>, Failure> {
    match fs::read(id_path(folder)) {
        Ok(bytes) => {
            let text = String::from_utf8(bytes).ok();
            Ok(text.filter(|text| from_hex::<16>(text).is_some()))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

impl Folder {
    fn arriving(&self) -> PathBuf {
        self.path.join(ARRIVING)
    }

    /// Whether a profile has begun to arrive.
    pub(crate) fn is_arriving(&self) -> Result<bool, Failure> {
        Ok(self.arriving().try_exists()?)
    }

    /// Prepares this device for a profile, or goes on with one that has begun to
    /// arrive.
    pub(crate) fn prepare_arrival(
        &self,
        storage: &dyn SecretStorage,
        network: connect_net::Config,
    ) -> Result<ArrivalConfig, Failure> {
        if self.database().try_exists()? {
            return Err(Failure::Internal);
        }
        let arriving = self.arriving();
        let known = match id_in(&arriving)? {
            Some(id) => NewKeys::load(storage, &id)?,
            None => None,
        };
        let keys = if let Some(keys) = known {
            keys
        } else {
            // Without its keys nothing in the folder can be used.
            remove_folder(&arriving)?;
            fs::create_dir(&arriving)?;
            let (id, keys) = (new_id()?, NewKeys::generate()?);
            fs::write(id_path(&arriving), &id)?;
            keys.save(storage, &id)?;
            keys
        };
        Ok(ArrivalConfig {
            device_key: keys.device,
            network,
            collected: arriving.join("collected"),
            destination: Destination {
                database: arriving.join("messages.db"),
                database_key: keys.database,
                files: arriving.join("files"),
            },
        })
    }

    /// Makes the arrived profile the one of this device. After success it stays so,
    /// whatever happens. [`load`](Self::load) opens it.
    pub(crate) fn keep_arrived(
        &self,
        storage: &dyn SecretStorage,
        profile: ProfileKey,
        record: &DeviceRecord,
        mut store: Store,
    ) -> Result<(), Failure> {
        let id = id_in(&self.arriving())?.ok_or(Failure::KeysMissing)?;
        let keys = NewKeys::load(storage, &id)?.ok_or(Failure::KeysMissing)?;
        store.set_setting(RECORD, &record.encode())?;
        drop(store);
        let keys = Keys {
            profile,
            device: keys.device,
            invite: keys.invite,
            database: keys.database,
        };
        keys.save(storage, &id)
    }

    /// Gives up a profile that has not arrived completely.
    pub(crate) fn forget_arrival(&self, storage: &dyn SecretStorage) -> Result<(), Failure> {
        let arriving = self.arriving();
        if let Some(id) = id_in(&arriving)? {
            if Keys::load(storage, &id)?.is_some() {
                // It is the profile of this device already.
                return Err(Failure::Internal);
            }
            forget(storage, &NewKeys::name(&id))?;
        }
        Ok(remove_folder(&arriving)?)
    }

    /// Passes a profile that has arrived completely on to
    /// [`finish_restoring`](Self::finish_restoring).
    pub(super) fn finish_arrival(&self, storage: &dyn SecretStorage) -> Result<(), Failure> {
        let arriving = self.arriving();
        let Some(id) = id_in(&arriving)? else {
            return Ok(());
        };
        if Keys::load(storage, &id)?.is_none() {
            return Ok(());
        }
        // Not needed any more. If the storage refuses, the entry does no harm.
        let _ = storage.forget(&NewKeys::name(&id));
        let complete = self.path.join(COMPLETE);
        Ok(retry_while_busy(|| fs::rename(&arriving, &complete))?)
    }

    /// Deletes the profile with its keys, conversations and files from this device.
    /// It must not be open.
    pub(crate) fn erase(&self, storage: &dyn SecretStorage) -> Result<(), Failure> {
        let id = self.id()?.unwrap_or_default();
        let mut marker = fs::File::create(self.path.join(ERASING))?;
        marker.write_all(id.as_bytes())?;
        marker.sync_all()?;
        drop(marker);
        self.finish_erasing(storage)
    }

    /// Goes on with [`erase`](Self::erase) after an interruption. Half of a profile
    /// is of no use, and its keys must not be used for a new one.
    pub(super) fn finish_erasing(&self, storage: &dyn SecretStorage) -> Result<(), Failure> {
        let marker = self.path.join(ERASING);
        let id = match fs::read_to_string(&marker) {
            Ok(id) => id,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error.into()),
        };
        if !id.is_empty() {
            forget(storage, &id)?;
            forget(storage, &secret_name(&id))?;
        }
        for name in [
            "messages.db",
            "messages.db-wal",
            "messages.db-shm",
            "messages.db.key-check",
            "messages.db.new",
            "id",
        ] {
            remove_file(&self.path.join(name))?;
        }
        for name in ["files", "downloads", crate::app::stickers::FOLDER, COMPLETE] {
            remove_folder(&self.path.join(name))?;
        }
        Ok(remove_file(&marker)?)
    }
}

fn forget(storage: &dyn SecretStorage, name: &str) -> Result<(), Failure> {
    storage
        .forget(name)
        .map_err(|Unavailable| Failure::KeyStorageUnavailable)
}

fn remove_file(path: &Path) -> io::Result<()> {
    match retry_while_busy(|| fs::remove_file(path)) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}
