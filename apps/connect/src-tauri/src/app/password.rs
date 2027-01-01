//! The password over the profile: setting it, locking the app and opening it.
//!
//! While the app runs, a lock only hides the profile: messages still arrive.
//! After a restart nothing happens before the password, because the keys are
//! sealed with it.

use std::{sync::Arc, time::Duration};

use tokio::{task::spawn_blocking, time::sleep};
use zeroize::Zeroizing;

use super::App;
use crate::{
    dto::{AppEvent, ProtectionDto, Status},
    error::{Code, Failure},
    password::{self, Lock, MIN_LENGTH, Opened},
    profile::Folder,
    secrets,
};

/// After a wrong password, so that guessing at the screen is slow.
const AFTER_A_WRONG_ONE: Duration = Duration::from_secs(1);
/// Whether there is a panic password. The stored keys do not tell.
const PANIC_SET: &str = "panic-password";

type Password = Zeroizing<String>;

impl App {
    /// Hides the profile behind the password, if there is one.
    pub(crate) fn lock(&self) {
        {
            let mut state = self.state();
            if !state.is_protected || state.is_covered || state.running.is_none() {
                return;
            }
            state.is_covered = true;
        }
        self.cancel_recording();
        let status = Status::Password;
        (self.report)(AppEvent::Status { status });
    }

    /// Opens what the password closes. The panic password wipes it instead.
    pub(crate) async fn unlock(self: &Arc<Self>, password: Password) -> Result<(), Code> {
        let _changing = self.changing.lock().await;
        if self.status() != Status::Password {
            return Ok(());
        }
        let (folder, storage) = (self.profile_folder()?, self.storage.clone());
        let stored = folder.clone();
        let opened = spawn_blocking(move || {
            let (_, saved) = stored.stored_keys(storage.as_ref())?;
            password::open(&saved, &password)
        });
        match opened.await.map_err(|_| Failure::Internal)?? {
            Opened::Wrong => {
                sleep(AFTER_A_WRONG_ONE).await;
                Err(Code::WrongPassword)
            }
            Opened::Panic => self.wipe(folder).await,
            Opened::Keys(keys) => self.uncover(folder, keys).await,
        }
    }

    async fn uncover(
        self: &Arc<Self>,
        folder: Arc<Folder>,
        keys: Zeroizing<Vec<u8>>,
    ) -> Result<(), Code> {
        let running = {
            let mut state = self.state();
            state.is_covered = false;
            state.running.is_some().then_some(state.status)
        };
        if let Some(status) = running {
            (self.report)(AppEvent::Status { status });
            return Ok(());
        }
        let storage = self.storage.clone();
        let opened = spawn_blocking(move || folder.open_with(storage.as_ref(), &keys));
        let opened = opened.await.map_err(|_| Failure::Internal);
        let outcome = match opened.and_then(|profile| profile) {
            Ok(Some(profile)) => self.run(profile).await,
            Ok(None) => Err(Failure::DataUnreadable),
            Err(failure) => Err(failure),
        };
        if let Err(code) = outcome {
            self.set_status(Status::Failed { code });
        }
        Ok(outcome?)
    }

    /// Deletes the profile with its keys from this device.
    pub(super) async fn wipe(&self, folder: Arc<Folder>) -> Result<(), Code> {
        self.close_messenger().await;
        let storage = self.storage.clone();
        let erased = spawn_blocking(move || folder.erase(storage.as_ref())).await;
        {
            let mut state = self.state();
            state.is_covered = false;
            state.is_protected = false;
            state.last_seen.clear();
            state.opened_talk = None;
        }
        let outcome = erased.map_err(|_| Failure::Internal).and_then(|done| done);
        // The next start goes on with what is left.
        let status = match outcome {
            Ok(()) => Status::New,
            Err(code) => Status::Failed { code },
        };
        self.set_status(status);
        Ok(outcome?)
    }

    pub(crate) async fn protection(&self) -> Result<ProtectionDto, Code> {
        let messenger = self.messenger()?;
        let panic = messenger.read(|store| store.setting(PANIC_SET)).await?;
        Ok(ProtectionDto {
            password: self.state().is_protected,
            panic: panic.is_some_and(|value| value == [1]),
        })
    }

    /// Sets, changes or removes the password. `current` is needed if there is one.
    pub(crate) async fn set_password(
        &self,
        current: Option<Password>,
        new: Option<Password>,
    ) -> Result<(), Code> {
        let _changing = self.changing.lock().await;
        let messenger = self.messenger()?;
        check_length(new.as_ref())?;
        let (folder, storage) = (self.profile_folder()?, self.storage.clone());
        let is_set = new.is_some();
        let done = spawn_blocking(move || {
            let (id, saved) = folder.stored_keys(storage.as_ref())?;
            let (keys, lock) = unseal(saved, current.as_ref())?;
            let is_first = lock.is_none();
            let saved = match new {
                Some(new) => {
                    let lock = match lock {
                        Some(lock) => lock,
                        None => Lock::new()?,
                    };
                    if !is_first && lock.is_panic(&new)? {
                        return Err(Code::SamePassword);
                    }
                    Zeroizing::new(lock.seal(&keys, &new)?)
                }
                None => keys,
            };
            secrets::save(storage.as_ref(), &id, &saved)?;
            Ok(is_first)
        });
        let is_first = done.await.map_err(|_| Failure::Internal)??;
        self.state().is_protected = is_set;
        // A new lock has no panic password, whatever the profile remembers.
        if is_first || !is_set {
            messenger.save_setting(PANIC_SET, vec![0]).await?;
        }
        Ok(())
    }

    /// Sets, changes or removes the panic password of a protected profile.
    pub(crate) async fn set_panic_password(
        &self,
        current: Password,
        panic: Option<Password>,
    ) -> Result<(), Code> {
        let _changing = self.changing.lock().await;
        let messenger = self.messenger()?;
        check_length(panic.as_ref())?;
        if panic.as_ref() == Some(&current) {
            return Err(Code::SamePassword);
        }
        let (folder, storage) = (self.profile_folder()?, self.storage.clone());
        let is_set = panic.is_some();
        let done = spawn_blocking(move || {
            let (id, saved) = folder.stored_keys(storage.as_ref())?;
            let (keys, lock) = unseal(saved, Some(&current))?;
            // Without a password there is no screen to enter it at.
            let mut lock = lock.ok_or(Failure::Internal)?;
            lock.set_panic(panic.as_ref().map(|panic| panic.as_str()))?;
            let saved = lock.seal(&keys, &current)?;
            Ok::<_, Code>(secrets::save(storage.as_ref(), &id, &saved)?)
        });
        done.await.map_err(|_| Failure::Internal)??;
        Ok(messenger
            .save_setting(PANIC_SET, vec![u8::from(is_set)])
            .await?)
    }
}

fn check_length(password: Option<&Password>) -> Result<(), Code> {
    match password {
        Some(password) if password.chars().count() < MIN_LENGTH => Err(Code::WeakPassword),
        _ => Ok(()),
    }
}

/// The keys in what is stored, and the lock if there is one.
fn unseal(
    saved: Zeroizing<Vec<u8>>,
    password: Option<&Password>,
) -> Result<(Zeroizing<Vec<u8>>, Option<Lock>), Code> {
    if saved.first() != Some(&password::SEALED) {
        return Ok((saved, None));
    }
    let password = password.map_or("", |password| password.as_str());
    match password::open(&saved, password)? {
        Opened::Keys(keys) => Ok((keys, Some(Lock::of(&saved)?))),
        // The panic password wipes at the lock screen only.
        Opened::Panic | Opened::Wrong => Err(Code::WrongPassword),
    }
}
