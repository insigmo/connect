//! The keys of a profile and where they are kept.
//!
//! They are in the key storage of the system and nowhere else. If it does not
//! answer, the app stops: a file would be readable by every program of the user.

#[cfg(not(target_os = "android"))]
use std::sync::Arc;

use connect_core::identity::ProfileKey;
use connect_net::{DeviceKey, InviteKey};
use connect_store::DatabaseKey;
use zeroize::Zeroizing;

use crate::{error::Failure, password};

const VERSION: u8 = 1;
const KEY_LEN: usize = 32;
const LEN: usize = 1 + 4 * KEY_LEN;

/// The system's storage refused, is locked or does not exist.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Unavailable;

/// Keeps small secrets. There is one implementation for Android, in `phone.rs`, and
/// one for all other systems.
pub(crate) trait SecretStorage: Send + Sync {
    /// The secret of this name, or nothing if none was saved.
    fn load(&self, name: &str) -> Result<Option<Zeroizing<Vec<u8>>>, Unavailable>;

    /// Saves a secret in place of an earlier one.
    fn save(&self, name: &str, secret: &[u8]) -> Result<(), Unavailable>;

    /// Destroys a secret. Its name is not used again. A storage that cannot delete
    /// entries keeps an empty one.
    fn forget(&self, name: &str) -> Result<(), Unavailable> {
        match self.load(name)? {
            Some(_) => self.save(name, &[]),
            None => Ok(()),
        }
    }
}

/// Everything secret about a profile on this device.
pub(crate) struct Keys {
    pub(crate) profile: ProfileKey,
    pub(crate) device: DeviceKey,
    pub(crate) invite: InviteKey,
    pub(crate) database: DatabaseKey,
}

impl Keys {
    pub(crate) fn generate() -> Result<Self, Failure> {
        Ok(Self {
            profile: ProfileKey::generate().map_err(|_| Failure::Internal)?,
            device: DeviceKey::generate(),
            invite: InviteKey::generate(),
            database: DatabaseKey::generate()?,
        })
    }

    /// One entry holds all keys, so that a crash cannot leave some of them.
    pub(crate) fn save(&self, storage: &dyn SecretStorage, name: &str) -> Result<(), Failure> {
        let mut bytes = Zeroizing::new(Vec::with_capacity(LEN));
        bytes.push(VERSION);
        bytes.extend_from_slice(self.profile.secret_bytes().as_slice());
        bytes.extend_from_slice(self.device.secret_bytes().as_slice());
        bytes.extend_from_slice(self.invite.secret_bytes().as_slice());
        bytes.extend_from_slice(self.database.as_bytes());

        save(storage, name, &bytes)
    }

    pub(crate) fn load(storage: &dyn SecretStorage, name: &str) -> Result<Option<Self>, Failure> {
        let saved = storage
            .load(name)
            .map_err(|Unavailable| Failure::KeyStorageUnavailable)?;
        saved.map(|bytes| Self::decode(&bytes)).transpose()
    }

    /// Reads keys that are not sealed.
    pub(crate) fn decode(bytes: &[u8]) -> Result<Self, Failure> {
        if bytes.first() == Some(&password::SEALED) {
            return Err(Failure::PasswordNeeded);
        }
        let [VERSION, keys @ ..] = bytes else {
            return Err(Failure::KeysDamaged);
        };
        let ([profile, device, invite, database], []) = keys.as_chunks::<KEY_LEN>() else {
            return Err(Failure::KeysDamaged);
        };
        Ok(Self {
            profile: ProfileKey::from_secret_bytes(profile),
            device: DeviceKey::from_secret_bytes(device),
            invite: InviteKey::from_secret_bytes(invite),
            database: DatabaseKey::from_bytes(database),
        })
    }
}

/// Stores the keys of a profile, sealed or not. The profile is lost without them,
/// so it makes sure that they are there.
pub(crate) fn save(storage: &dyn SecretStorage, name: &str, keys: &[u8]) -> Result<(), Failure> {
    let is_saved = storage.save(name, keys).is_ok()
        && storage
            .load(name)
            .is_ok_and(|saved| saved.is_some_and(|saved| saved.as_slice() == keys));
    if is_saved {
        Ok(())
    } else {
        Err(Failure::KeyStorageUnavailable)
    }
}

/// The key storage of this system. `service` separates this app from others.
#[cfg(not(target_os = "android"))]
pub(crate) fn system_storage(service: &str) -> Arc<dyn SecretStorage> {
    Arc::new(system::Keyring::new(service))
}

#[cfg(not(target_os = "android"))]
mod system {
    use std::{collections::HashMap, sync::Arc};

    use keyring_core::{CredentialStore, Entry, Error};
    use zeroize::Zeroizing;

    use super::{SecretStorage, Unavailable};

    /// Credential Manager on Windows, Keychain on macOS and iOS, Secret Service on
    /// Linux.
    pub(super) struct Keyring {
        service: String,
    }

    impl Keyring {
        pub(super) fn new(service: &str) -> Self {
            Self {
                service: service.to_owned(),
            }
        }

        /// Connects each time: on Linux the storage may start later than the app.
        fn entry(&self, name: &str) -> Result<Entry, Unavailable> {
            let store = store().map_err(|error| report(&error))?;
            // By default Windows copies entries to the other computers of the same
            // domain account, but a device key must not leave its device.
            let modifiers = if cfg!(target_os = "windows") {
                HashMap::from([("persistence", "Local")])
            } else if cfg!(target_os = "ios") {
                // Never in iCloud, and useless in a backup that is restored on
                // another phone. The app has to work while the phone is locked,
                // but not before its user has unlocked it once.
                HashMap::from([("access-policy", "after-first-unlock-this-device-only")])
            } else {
                HashMap::new()
            };
            Entry::new_in_store_with_modifiers(&store, &self.service, name, &modifiers)
                .map_err(|error| report(&error))
        }
    }

    impl SecretStorage for Keyring {
        fn load(&self, name: &str) -> Result<Option<Zeroizing<Vec<u8>>>, Unavailable> {
            match self.entry(name)?.get_secret() {
                Ok(secret) => Ok(Some(Zeroizing::new(secret))),
                Err(Error::NoEntry) => Ok(None),
                Err(error) => Err(report(&error)),
            }
        }

        fn save(&self, name: &str, secret: &[u8]) -> Result<(), Unavailable> {
            let entry = self.entry(name)?;
            entry.set_secret(secret).map_err(|error| report(&error))
        }

        fn forget(&self, name: &str) -> Result<(), Unavailable> {
            match self.entry(name)?.delete_credential() {
                Ok(()) | Err(Error::NoEntry) => Ok(()),
                Err(error) => Err(report(&error)),
            }
        }
    }

    #[cfg(target_os = "windows")]
    fn store() -> Result<Arc<CredentialStore>, Error> {
        let store: Arc<CredentialStore> = windows_native_keyring_store::Store::new()?;
        Ok(store)
    }

    #[cfg(target_os = "macos")]
    fn store() -> Result<Arc<CredentialStore>, Error> {
        let store: Arc<CredentialStore> = apple_native_keyring_store::keychain::Store::new()?;
        Ok(store)
    }

    #[cfg(target_os = "ios")]
    fn store() -> Result<Arc<CredentialStore>, Error> {
        let store: Arc<CredentialStore> = apple_native_keyring_store::protected::Store::new()?;
        Ok(store)
    }

    #[cfg(target_os = "linux")]
    fn store() -> Result<Arc<CredentialStore>, Error> {
        let store: Arc<CredentialStore> = zbus_secret_service_keyring_store::Store::new()?;
        Ok(store)
    }

    fn report(error: &Error) -> Unavailable {
        // These two carry the secret itself.
        if !matches!(error, Error::BadEncoding(_) | Error::BadDataFormat(..)) {
            eprintln!("the key storage failed: {error}");
        }
        Unavailable
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::{collections::HashMap, sync::Mutex};

    use super::*;

    /// Keeps secrets in memory, or refuses like a locked storage.
    #[derive(Default)]
    pub(crate) struct Memory {
        pub(crate) entries: Mutex<HashMap<String, Vec<u8>>>,
        pub(crate) is_locked: bool,
        /// Claims to save without doing so.
        pub(crate) forgets: bool,
        pub(crate) refused: Mutex<String>,
    }

    impl Memory {
        /// From now on nothing can be saved under this name.
        pub(crate) fn refuse(&self, name: &str) {
            name.clone_into(&mut self.refused.lock().unwrap());
        }
    }

    impl SecretStorage for Memory {
        fn load(&self, name: &str) -> Result<Option<Zeroizing<Vec<u8>>>, Unavailable> {
            if self.is_locked {
                return Err(Unavailable);
            }
            let entries = self.entries.lock().unwrap();
            Ok(entries.get(name).cloned().map(Zeroizing::new))
        }

        fn save(&self, name: &str, secret: &[u8]) -> Result<(), Unavailable> {
            if self.is_locked || *self.refused.lock().unwrap() == name {
                return Err(Unavailable);
            }
            if !self.forgets {
                let mut entries = self.entries.lock().unwrap();
                entries.insert(name.to_owned(), secret.to_vec());
            }
            Ok(())
        }

        fn forget(&self, name: &str) -> Result<(), Unavailable> {
            if self.is_locked {
                return Err(Unavailable);
            }
            self.entries.lock().unwrap().remove(name);
            Ok(())
        }
    }

    #[test]
    fn keys_come_back_as_they_were_saved() {
        let storage = Memory::default();
        assert!(Keys::load(&storage, "a").unwrap().is_none());
        let keys = Keys::generate().unwrap();
        keys.save(&storage, "a").unwrap();
        let loaded = Keys::load(&storage, "a").unwrap().unwrap();
        assert_eq!(loaded.profile.public(), keys.profile.public());
        assert_eq!(loaded.device.node_id(), keys.device.node_id());
        assert_eq!(loaded.invite.address(), keys.invite.address());
        assert_eq!(loaded.database.as_bytes(), keys.database.as_bytes());
        assert!(Keys::load(&storage, "b").unwrap().is_none());
    }

    #[test]
    fn a_storage_that_loses_the_keys_is_noticed_at_once() {
        for storage in [
            Memory {
                forgets: true,
                ..Memory::default()
            },
            Memory {
                is_locked: true,
                ..Memory::default()
            },
        ] {
            let saved = Keys::generate().unwrap().save(&storage, "a");
            assert_eq!(saved, Err(Failure::KeyStorageUnavailable));
        }
    }

    #[test]
    fn damaged_keys_are_not_taken_for_missing_ones() {
        let storage = Memory::default();
        Keys::generate().unwrap().save(&storage, "a").unwrap();
        let good = storage.entries.lock().unwrap()["a"].clone();
        let mut other_version = good.clone();
        other_version[0] = 3;
        for bad in [
            vec![],
            good[..LEN - 1].to_vec(),
            [good.as_slice(), &[0]].concat(),
            other_version,
        ] {
            storage.save("a", &bad).unwrap();
            assert_eq!(Keys::load(&storage, "a").err(), Some(Failure::KeysDamaged));
        }
    }

    /// Uses the real storage of this computer, under a name of its own, and
    /// removes the entry afterwards. CI has no storage on Linux.
    #[cfg(target_os = "windows")]
    #[test]
    fn the_storage_of_windows_keeps_a_secret_on_this_computer() {
        let service = "dev.connect.messenger.test";
        let name = format!("test-{}", std::process::id());
        let storage = system_storage(service);
        assert_eq!(storage.load(&name), Ok(None));
        let secret = [0xFF; LEN];
        storage.save(&name, &secret).unwrap();
        let loaded = storage.load(&name).unwrap().unwrap();

        let store = windows_native_keyring_store::Store::new().unwrap();
        let store: Arc<keyring_core::CredentialStore> = store;
        let entry = keyring_core::Entry::new_in_store(&store, service, &name).unwrap();
        let attributes = entry.get_attributes().unwrap();
        storage.forget(&name).unwrap();
        storage.forget(&name).unwrap();
        assert_eq!(*loaded, secret);
        assert_eq!(attributes["persistence"].to_lowercase(), "local");
        assert_eq!(storage.load(&name), Ok(None));
    }
}
