//! Where a backup lies.

use std::{
    fmt::Debug,
    fs::{self, File},
    io::{self, ErrorKind, Read, Write},
    path::{Path, PathBuf},
};

use connect_core::content_store::retry_while_busy;

/// Name of the folder that [`LocalFolder`] makes inside of the chosen one.
const FOLDER: &str = "connect-backup";
const UNFINISHED: &str = ".tmp";

/// Longest name that is ever passed to a [`Storage`].
pub const MAX_NAME_LEN: usize = 64;

/// One stored object.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// Its name.
    pub name: String,
    /// Its size in bytes.
    pub size: u64,
}

/// A place that keeps named objects: a folder or an account in a cloud.
///
/// It is not trusted. It sees only encrypted objects, and what it changes is
/// noticed. Names consist of `a` to `z`, `0` to `9` and `-` and are at most
/// [`MAX_NAME_LEN`] long.
///
/// The methods block, so they are called on a thread that may wait.
pub trait Storage: Debug + Send + Sync {
    /// Everything that is stored. Objects with names that
    /// [`write`](Self::write) never got may be left out.
    ///
    /// # Errors
    ///
    /// Fails if the storage cannot be reached.
    fn list(&self) -> io::Result<Vec<Entry>>;

    /// The object of this name, or nothing if there is none. Of an object longer
    /// than `max_len` only the beginning is needed.
    ///
    /// # Errors
    ///
    /// Fails if the storage cannot be reached.
    fn read(&self, name: &str, max_len: u64) -> io::Result<Option<Vec<u8>>>;

    /// Stores an object in place of an earlier one of this name. An interruption
    /// leaves either the old state or the new one, and never a part of an object
    /// under its name. When this returns, the object is safe.
    ///
    /// # Errors
    ///
    /// Fails if the storage cannot be reached or is full.
    fn write(&self, name: &str, content: &[u8]) -> io::Result<()>;

    /// Deletes an object. One that is not there counts as deleted.
    ///
    /// # Errors
    ///
    /// Fails if the storage cannot be reached.
    fn remove(&self, name: &str) -> io::Result<()>;
}

/// A backup in a folder of this computer, for example on an external disk.
///
/// The objects lie in a folder of their own, `connect-backup`, inside of the one
/// that the user has chosen. Other files are never touched.
#[derive(Debug, Clone)]
pub struct LocalFolder {
    path: PathBuf,
}

impl LocalFolder {
    /// Uses the folder `chosen` for new backups. It has to exist: a missing one
    /// probably means that its disk is not connected.
    ///
    /// # Errors
    ///
    /// Fails if `chosen` is not a folder or cannot be written.
    pub fn create(chosen: &Path) -> io::Result<Self> {
        let folder = Self::inside(chosen)?;
        match fs::create_dir(&folder.path) {
            Err(error) if error.kind() != ErrorKind::AlreadyExists => return Err(error),
            _ => {}
        }
        folder.remove_unfinished()?;
        Ok(folder)
    }

    /// Finds an existing backup in `chosen`, to read it. Nothing is written.
    ///
    /// # Errors
    ///
    /// Fails with [`ErrorKind::NotFound`] if there is none.
    pub fn open(chosen: &Path) -> io::Result<Self> {
        let folder = Self::inside(chosen)?;
        if folder.path.is_dir() {
            Ok(folder)
        } else {
            Err(ErrorKind::NotFound.into())
        }
    }

    /// The user may point at the backup itself instead of the folder around it.
    fn inside(chosen: &Path) -> io::Result<Self> {
        if !fs::metadata(chosen)?.is_dir() {
            return Err(ErrorKind::NotADirectory.into());
        }
        let is_itself = chosen.file_name().is_some_and(|name| name == FOLDER);
        let path = if is_itself {
            chosen.to_owned()
        } else {
            chosen.join(FOLDER)
        };
        Ok(Self { path })
    }

    /// Removes what an interruption left.
    fn remove_unfinished(&self) -> io::Result<()> {
        for entry in fs::read_dir(&self.path)? {
            let entry = entry?;
            let name = entry.file_name();
            let object = name.to_str().and_then(|name| name.strip_suffix(UNFINISHED));
            if object.is_some_and(is_name) {
                // It only takes up space.
                let _ = fs::remove_file(entry.path());
            }
        }
        Ok(())
    }

    fn object(&self, name: &str) -> io::Result<PathBuf> {
        if is_name(name) {
            Ok(self.path.join(name))
        } else {
            Err(ErrorKind::InvalidInput.into())
        }
    }
}

fn is_name(name: &str) -> bool {
    let is_allowed = |byte: u8| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'-');
    (1..=MAX_NAME_LEN).contains(&name.len()) && name.bytes().all(is_allowed)
}

impl Storage for LocalFolder {
    fn list(&self) -> io::Result<Vec<Entry>> {
        let mut entries = Vec::new();
        for entry in fs::read_dir(&self.path)? {
            let entry = entry?;
            let metadata = entry.metadata()?;
            if let Some(name) = entry.file_name().to_str().filter(|name| is_name(name))
                && metadata.is_file()
            {
                entries.push(Entry {
                    name: name.to_owned(),
                    size: metadata.len(),
                });
            }
        }
        Ok(entries)
    }

    fn read(&self, name: &str, max_len: u64) -> io::Result<Option<Vec<u8>>> {
        let file = match File::open(self.object(name)?) {
            Ok(file) => file,
            Err(error) if error.kind() == ErrorKind::NotFound => {
                // Without the folder nothing can be said about what is in it.
                fs::metadata(&self.path)?;
                return Ok(None);
            }
            Err(error) => return Err(error),
        };
        let len = file.metadata()?.len().min(max_len);
        let mut content = Vec::with_capacity(usize::try_from(len).unwrap_or(0));
        file.take(max_len).read_to_end(&mut content)?;
        Ok(Some(content))
    }

    fn write(&self, name: &str, content: &[u8]) -> io::Result<()> {
        let target = self.object(name)?;
        let unfinished = self.path.join(format!("{name}{UNFINISHED}"));
        let written = File::create(&unfinished)
            .and_then(|mut file| {
                file.write_all(content)?;
                file.sync_all()
            })
            .and_then(|()| retry_while_busy(|| fs::rename(&unfinished, &target)));
        if written.is_err() {
            let _ = fs::remove_file(&unfinished);
        }
        written?;
        // Makes the new name survive a power cut, where the system lets us.
        if cfg!(unix) {
            File::open(&self.path)?.sync_all()?;
        }
        Ok(())
    }

    fn remove(&self, name: &str) -> io::Result<()> {
        let path = self.object(name)?;
        match retry_while_busy(|| fs::remove_file(&path)) {
            Err(error) if error.kind() != ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_keeps_objects_and_leaves_other_files_alone() {
        let dir = tempfile::tempdir().unwrap();
        let missing = LocalFolder::open(dir.path()).unwrap_err();
        assert_eq!(missing.kind(), ErrorKind::NotFound);
        let folder = LocalFolder::create(dir.path()).unwrap();
        fs::write(folder.path.join("Notes.txt"), "mine").unwrap();

        folder.write("a-1", b"one").unwrap();
        folder.write("a-1", b"other").unwrap();
        assert_eq!(folder.read("a-1", 100).unwrap().unwrap(), b"other");
        assert_eq!(folder.read("a-1", 3).unwrap().unwrap(), b"oth");
        assert!(folder.read("b", 100).unwrap().is_none());
        let entry = Entry {
            name: "a-1".into(),
            size: 5,
        };
        assert_eq!(folder.list().unwrap(), [entry]);
        folder.remove("a-1").unwrap();
        folder.remove("a-1").unwrap();
        assert!(folder.list().unwrap().is_empty());

        // The backup itself can be chosen as well.
        fs::write(folder.path.join("b-2.tmp"), "half").unwrap();
        let same = LocalFolder::create(&folder.path).unwrap();
        assert_eq!(same.path, folder.path);
        assert!(!folder.path.join("b-2.tmp").exists());
        assert_eq!(fs::read(folder.path.join("Notes.txt")).unwrap(), b"mine");
    }

    #[test]
    fn a_name_cannot_leave_the_folder() {
        let dir = tempfile::tempdir().unwrap();
        let folder = LocalFolder::create(dir.path()).unwrap();
        for name in ["", "..", "../x", "a/b", "a\\b", "C:x", "A", "x.tmp"] {
            assert!(folder.write(name, b"x").is_err(), "{name}");
            assert!(folder.read(name, 1).is_err(), "{name}");
            assert!(folder.remove(name).is_err(), "{name}");
        }
        assert!(folder.write(&"a".repeat(MAX_NAME_LEN + 1), b"x").is_err());
    }

    #[test]
    fn a_missing_disk_is_not_an_empty_backup() {
        let dir = tempfile::tempdir().unwrap();
        assert!(LocalFolder::create(&dir.path().join("gone")).is_err());
        let folder = LocalFolder::create(dir.path()).unwrap();
        fs::remove_dir(&folder.path).unwrap();
        assert!(folder.list().is_err());
        assert!(folder.read("a", 1).is_err());
    }
}
