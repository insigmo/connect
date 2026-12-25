//! Locks that keep a folder with one user at a time, on every system.

use std::fs::{File, TryLockError};

/// Like [`File::try_lock`], which always fails on Android because the standard
/// library does not offer locks there. The lock ends when the file is closed,
/// also by a crash.
///
/// # Errors
///
/// [`TryLockError::WouldBlock`] if someone else holds the lock, in this process
/// or in another one, and [`TryLockError::Error`] if the system cannot lock.
#[cfg(not(target_os = "android"))]
pub fn try_lock(file: &File) -> Result<(), TryLockError> {
    file.try_lock()
}

/// Like `File::try_lock`, which always fails on Android because the standard
/// library does not offer locks there. The lock ends when the file is closed,
/// also by a crash.
///
/// # Errors
///
/// [`TryLockError::WouldBlock`] if someone else holds the lock, in this process
/// or in another one, and [`TryLockError::Error`] if the system cannot lock.
#[cfg(target_os = "android")]
pub fn try_lock(file: &File) -> Result<(), TryLockError> {
    use rustix::{
        fs::{FlockOperation, flock},
        io::Errno,
    };
    // The same call that the standard library makes on Linux.
    flock(file, FlockOperation::NonBlockingLockExclusive).map_err(|error| match error {
        Errno::WOULDBLOCK => TryLockError::WouldBlock,
        error => TryLockError::Error(error.into()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lock_is_held_until_the_file_is_closed() {
        let dir = tempfile::tempdir().unwrap();
        let open = || File::create(dir.path().join("lock")).unwrap();
        let first = open();
        try_lock(&first).unwrap();
        let second = open();
        assert!(matches!(try_lock(&second), Err(TryLockError::WouldBlock)));
        drop(first);
        try_lock(&second).unwrap();
    }
}
