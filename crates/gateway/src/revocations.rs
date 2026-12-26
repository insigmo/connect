//! The names of revoked permissions, in memory and in a file.
//!
//! This is all that the gateway keeps. A name is random and leads neither to a
//! phone nor to a contact. It is forgotten when every permission it can belong to
//! has run out.
//!
//! The file has one line per name: 32 hexadecimal digits, a space, and the time
//! until which it is kept.

use std::{
    collections::HashMap,
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{Mutex, PoisonError, RwLock},
};

use connect_push::{MAX_CLOCK_SKEW, RevocationId, VALIDITY};

use crate::StartError;

/// About 100 MB of memory. A flood of invented revocations stops here, and the
/// ones already stored stay in force.
const MAX_ENTRIES: usize = 1_000_000;

const DAY: u64 = 24 * 60 * 60;

pub(crate) struct Revocations {
    known: RwLock<HashMap<RevocationId, u64>>,
    file: Mutex<File>,
    /// Keeps a second gateway away from the file.
    _lock: File,
}

/// A revocation was not stored.
#[derive(Debug, thiserror::Error)]
pub(crate) enum RevokeError {
    #[error("the list of revocations is full")]
    Full,
    #[error("cannot write the list of revocations: {0}")]
    Io(#[from] io::Error),
}

impl Revocations {
    /// Reads the file, or makes an empty one, and drops what has run out.
    pub(crate) fn open(path: &Path, now: u64) -> Result<Self, StartError> {
        let failed = |source| StartError::File {
            path: path.into(),
            source,
        };
        let lock = File::create(with_suffix(path, ".lock")).map_err(failed)?;
        lock.try_lock().map_err(|error| failed(error.into()))?;
        let text = match fs::read_to_string(path) {
            Ok(text) => text,
            Err(error) if error.kind() == io::ErrorKind::NotFound => String::new(),
            Err(error) => return Err(failed(error)),
        };
        // The last line has no end if the computer stopped while it was written.
        // Such a revocation was never confirmed to the phone.
        let complete = text.rfind('\n').map_or("", |end| &text[..end]);
        let mut known = HashMap::new();
        for line in complete.lines() {
            let (id, until) = parse(line).ok_or(StartError::Contents {
                path: path.into(),
                problem: "damaged list of revocations",
            })?;
            if until > now {
                known.insert(id, until);
            }
        }
        let file = rewrite(path, &known).map_err(failed)?;
        Ok(Self {
            known: RwLock::new(known),
            file: Mutex::new(file),
            _lock: lock,
        })
    }

    pub(crate) fn contains(&self, id: RevocationId) -> bool {
        let known = self.known.read().unwrap_or_else(PoisonError::into_inner);
        known.contains_key(&id)
    }

    /// Stores a name. It is on the disk when this returns.
    pub(crate) fn add(&self, id: RevocationId, now: u64) -> Result<(), RevokeError> {
        // Only one at a time gets past this line, so nothing changes `known`
        // between the checks and the insertion.
        let mut file = self.file.lock().unwrap_or_else(PoisonError::into_inner);
        // A whole day, so that the file does not tell when someone was blocked.
        let until = (now + VALIDITY + MAX_CLOCK_SKEW).next_multiple_of(DAY);
        {
            let mut known = self.known.write().unwrap_or_else(PoisonError::into_inner);
            if known.contains_key(&id) {
                return Ok(());
            }
            if known.len() >= MAX_ENTRIES {
                known.retain(|_, until| *until > now);
            }
            if known.len() >= MAX_ENTRIES {
                return Err(RevokeError::Full);
            }
        }
        let before = file.metadata()?.len();
        let line = line(id, until);
        if let Err(error) = file
            .write_all(line.as_bytes())
            .and_then(|()| file.sync_data())
        {
            // Half a line would damage the next one.
            let _ = file.set_len(before);
            return Err(error.into());
        }
        let mut known = self.known.write().unwrap_or_else(PoisonError::into_inner);
        known.insert(id, until);
        Ok(())
    }
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    name.into()
}

/// Replaces the file as a whole, so that a stop in between loses nothing, and
/// opens it for more lines.
fn rewrite(path: &Path, known: &HashMap<RevocationId, u64>) -> io::Result<File> {
    let new = with_suffix(path, ".new");
    let mut file = File::create(&new)?;
    let lines: String = known.iter().map(|(&id, &until)| line(id, until)).collect();
    file.write_all(lines.as_bytes())?;
    file.sync_all()?;
    drop(file);
    fs::rename(&new, path)?;
    OpenOptions::new().append(true).open(path)
}

fn line(id: RevocationId, until: u64) -> String {
    format!("{:032x} {until}\n", u128::from_be_bytes(id.0))
}

fn parse(line: &str) -> Option<(RevocationId, u64)> {
    let (id, until) = line.split_once(' ')?;
    if id.len() != 32 {
        return None;
    }
    let id = u128::from_str_radix(id, 16).ok()?;
    Some((RevocationId(id.to_be_bytes()), until.parse().ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_800_000_000;

    fn id(number: u8) -> RevocationId {
        RevocationId([number; 16])
    }

    #[test]
    fn revocations_survive_a_restart_until_they_run_out() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("revoked");
        let list = Revocations::open(&path, NOW).unwrap();
        list.add(id(1), NOW).unwrap();
        list.add(id(1), NOW).unwrap();
        list.add(id(2), NOW + 10 * DAY).unwrap();
        assert!(list.contains(id(1)) && !list.contains(id(3)));
        drop(list);
        assert_eq!(fs::read_to_string(&path).unwrap().lines().count(), 2);

        let list = Revocations::open(&path, NOW + VALIDITY).unwrap();
        assert!(list.contains(id(1)) && list.contains(id(2)));
        drop(list);

        let list = Revocations::open(&path, NOW + VALIDITY + 3 * DAY).unwrap();
        assert!(!list.contains(id(1)) && list.contains(id(2)));
        assert_eq!(fs::read_to_string(&path).unwrap().lines().count(), 1);
    }

    #[test]
    fn a_line_cut_off_by_a_crash_is_dropped() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("revoked");
        let whole = line(id(1), NOW + DAY);
        fs::write(&path, format!("{whole}{}", &whole[..20])).unwrap();
        let list = Revocations::open(&path, NOW).unwrap();
        list.add(id(2), NOW).unwrap();
        drop(list);
        let list = Revocations::open(&path, NOW).unwrap();
        assert!(list.contains(id(1)) && list.contains(id(2)));
    }

    #[test]
    fn a_damaged_file_stops_the_start() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("revoked");
        fs::write(&path, "something else\n").unwrap();
        assert!(matches!(
            Revocations::open(&path, NOW),
            Err(StartError::Contents { .. })
        ));
        // And nothing was lost.
        assert_eq!(fs::read_to_string(&path).unwrap(), "something else\n");
    }

    #[test]
    fn two_gateways_cannot_share_a_file() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("revoked");
        let _first = Revocations::open(&path, NOW).unwrap();
        assert!(matches!(
            Revocations::open(&path, NOW),
            Err(StartError::File { .. })
        ));
    }
}
