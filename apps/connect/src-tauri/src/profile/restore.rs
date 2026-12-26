//! Creating a profile from a backup, and the secret of the backup.
//!
//! The profile is put together in the folder `restoring`. Once complete, that is
//! renamed to `restored`, and from then on its content is moved to its place,
//! after an interruption at the next start. So there is either a whole profile or
//! none, and never one with the wrong record.

use std::{fs, io, path::Path};

use connect_core::content_store::retry_while_busy;
use connect_messenger::{
    BackupProgress, Destination, FoundBackup, LostFiles, Restored, storage::BackupSecret,
};
use connect_net::{DeviceKey, InviteKey};
use connect_store::DatabaseKey;
use zeroize::Zeroizing;

use super::{Folder, Profile, RECORD, new_id};
use crate::{
    error::{Code, Failure},
    secrets::{Keys, SecretStorage, Unavailable},
};

const UNFINISHED: &str = "restoring";
pub(super) const COMPLETE: &str = "restored";

/// What a profile consists of, the database last: with it the profile exists.
const PARTS: [&str; 5] = [
    "id",
    "files",
    "messages.db.key-check",
    "messages.db-wal",
    "messages.db",
];

const SECRET_VERSION: u8 = 1;

/// The entry in the key storage next to that of the keys.
pub(super) fn secret_name(id: &str) -> String {
    format!("{id}.backup")
}

fn save_secret(
    storage: &dyn SecretStorage,
    id: &str,
    secret: &BackupSecret,
) -> Result<(), Failure> {
    let mut bytes = Zeroizing::new(Vec::with_capacity(33));
    bytes.push(SECRET_VERSION);
    bytes.extend_from_slice(secret.as_bytes());
    storage
        .save(&secret_name(id), &bytes)
        .map_err(|Unavailable| Failure::KeyStorageUnavailable)
}

impl Folder {
    /// The secret of this profile's backup, if the user has a phrase.
    pub(crate) fn backup_secret(
        &self,
        storage: &dyn SecretStorage,
    ) -> Result<Option<BackupSecret>, Failure> {
        let Some(id) = self.id()? else {
            return Ok(None);
        };
        let saved = storage
            .load(&secret_name(&id))
            .map_err(|Unavailable| Failure::KeyStorageUnavailable)?;
        let Some(saved) = saved else {
            return Ok(None);
        };
        let [SECRET_VERSION, secret @ ..] = saved.as_slice() else {
            return Err(Failure::KeysDamaged);
        };
        let secret = secret.try_into().map_err(|_| Failure::KeysDamaged)?;
        Ok(Some(BackupSecret::from_bytes(secret)))
    }

    /// Keeps the secret, but not the phrase that it comes from.
    pub(crate) fn save_backup_secret(
        &self,
        storage: &dyn SecretStorage,
        secret: &BackupSecret,
    ) -> Result<(), Failure> {
        let id = self.id()?.ok_or(Failure::KeysMissing)?;
        save_secret(storage, &id, secret)
    }

    /// Creates the profile of a backup on this device, with new keys for everything
    /// but the profile itself. `settings` are stored in its database. Returns also
    /// how many files could not be had.
    pub(crate) fn restore(
        &self,
        storage: &dyn SecretStorage,
        found: &FoundBackup,
        secret: &BackupSecret,
        lost_files: LostFiles,
        settings: &[(&'static str, Vec<u8>)],
        report: &(dyn Fn(BackupProgress) + Send + Sync),
    ) -> Result<(Profile, usize), Code> {
        if self.database().try_exists().map_err(Failure::from)? {
            return Err(Failure::Internal.into());
        }
        let unfinished = self.path.join(UNFINISHED);
        remove_folder(&unfinished).map_err(Failure::from)?;
        let assembled = self.assemble(storage, found, secret, lost_files, settings, report);
        let lost = match assembled {
            Ok(lost) => lost,
            Err(code) => {
                // The files in it are not encrypted.
                let _ = remove_folder(&unfinished);
                return Err(code);
            }
        };
        self.finish_restoring()?;
        let profile = self.load(storage)?.ok_or(Failure::Internal)?;
        Ok((profile, lost))
    }

    fn assemble(
        &self,
        storage: &dyn SecretStorage,
        found: &FoundBackup,
        secret: &BackupSecret,
        lost_files: LostFiles,
        settings: &[(&'static str, Vec<u8>)],
        report: &(dyn Fn(BackupProgress) + Send + Sync),
    ) -> Result<usize, Code> {
        let unfinished = self.path.join(UNFINISHED);
        fs::create_dir(&unfinished).map_err(Failure::from)?;
        let keys = Keys {
            profile: found.profile(),
            device: DeviceKey::generate(),
            invite: InviteKey::generate(),
            database: DatabaseKey::generate().map_err(Failure::from)?,
        };
        let destination = Destination {
            database: unfinished.join("messages.db"),
            database_key: DatabaseKey::from_bytes(keys.database.as_bytes()),
            files: unfinished.join("files"),
        };
        let restored = found.restore(&destination, lost_files, report)?;
        let Restored {
            mut store,
            lost_files,
        } = restored;
        let record = found.issue_record(keys.device.node_id());
        let record = record.map_err(|_| Failure::Internal)?.encode();
        let settings = settings.iter().map(|(name, value)| (*name, value));
        for (name, value) in settings.chain([(RECORD, &record)]) {
            store.set_setting(name, value).map_err(Failure::from)?;
        }
        drop(store);

        // Only now, so that failed attempts leave nothing in the key storage.
        let id = new_id()?;
        fs::write(unfinished.join("id"), &id).map_err(Failure::from)?;
        keys.save(storage, &id)?;
        save_secret(storage, &id, secret)?;
        let complete = self.path.join(COMPLETE);
        retry_while_busy(|| fs::rename(&unfinished, &complete)).map_err(Failure::from)?;
        Ok(lost_files)
    }

    /// Moves a restored profile to its place, or goes on with that, and deletes
    /// what an interrupted restoring left.
    pub(super) fn finish_restoring(&self) -> Result<(), Failure> {
        remove_folder(&self.path.join(UNFINISHED))?;
        let complete = self.path.join(COMPLETE);
        if !complete.try_exists()? {
            return Ok(());
        }
        let is_waiting = complete.join("messages.db").try_exists()?;
        if is_waiting && self.database().try_exists()? {
            // This cannot happen. Conversations are never written over.
            return Err(Failure::DataDamaged);
        }
        for part in PARTS {
            let (source, target) = (complete.join(part), self.path.join(part));
            if source.try_exists()? {
                // Leftovers of a profile whose creation was interrupted.
                if target.is_dir() {
                    remove_folder(&target)?;
                } else if target.try_exists()? {
                    fs::remove_file(&target)?;
                }
                retry_while_busy(|| fs::rename(&source, &target))?;
            }
        }
        Ok(remove_folder(&complete)?)
    }
}

pub(super) fn remove_folder(path: &Path) -> io::Result<()> {
    match retry_while_busy(|| fs::remove_dir_all(path)) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}
