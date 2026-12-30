//! Files on their way in and out. The interface never sees or names a path: it
//! holds tokens for the files that the user picked.

use std::{
    collections::HashMap,
    fs::File,
    io::{self, Read},
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard, PoisonError},
};

use connect_messenger::OutgoingFile;

use crate::{
    dto::{PickedFile, hex},
    error::Code,
};

/// Larger pictures are shown as files, so that one message cannot fill the memory.
const MAX_PICTURE_LEN: u64 = 32 * 1024 * 1024;

/// Files that the user chose while the app has been running.
#[derive(Default)]
pub(crate) struct Paths(Mutex<HashMap<String, Chosen>>);

#[derive(Clone)]
struct Chosen {
    path: PathBuf,
    /// What the other person will see as the name.
    name: String,
    /// Made by the app because the original has no path. It is deleted when the
    /// app forgets it.
    is_copy: bool,
}

impl Paths {
    fn known(&self) -> MutexGuard<'_, HashMap<String, Chosen>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn add(&self, path: PathBuf) -> Result<String, Code> {
        let name = file_name(&path)?;
        self.insert(Chosen {
            path,
            name,
            is_copy: false,
        })
    }

    /// Takes a copy that the app has made of what the user picked. `name` comes
    /// from another app.
    pub(crate) fn add_copy(
        &self,
        path: PathBuf,
        name: &str,
        size: u64,
    ) -> Result<PickedFile, Code> {
        let name = safe_name(name);
        let token = self.insert(Chosen {
            path,
            name: name.clone(),
            is_copy: true,
        })?;
        Ok(PickedFile { token, name, size })
    }

    /// Takes a file of the content store, where it stays. `name` is what the message
    /// called it.
    pub(crate) fn add_stored(&self, path: PathBuf, name: &str) -> Result<PickedFile, Code> {
        let metadata = path.metadata().map_err(|_| Code::FileUnavailable)?;
        let name = safe_name(name);
        let token = self.insert(Chosen {
            path,
            name: name.clone(),
            is_copy: false,
        })?;
        let size = metadata.len();
        Ok(PickedFile { token, name, size })
    }

    fn insert(&self, chosen: Chosen) -> Result<String, Code> {
        let token = random_name()?;
        self.known().insert(token.clone(), chosen);
        Ok(token)
    }

    fn chosen(&self, token: &str) -> Result<Chosen, Code> {
        let chosen = self.known().get(token).cloned();
        chosen.ok_or(Code::FileUnavailable)
    }

    pub(crate) fn get(&self, token: &str) -> Result<PathBuf, Code> {
        self.chosen(token).map(|chosen| chosen.path)
    }

    pub(crate) fn forget(&self, tokens: &[String]) {
        for token in tokens {
            let forgotten = self.known().remove(token);
            if let Some(Chosen {
                path,
                is_copy: true,
                ..
            }) = forgotten
            {
                // What is left behind is removed at the next start.
                let _ = std::fs::remove_file(path);
            }
        }
    }

    /// Takes files that the user picked. Folders are left out.
    pub(crate) fn pick(&self, paths: Vec<PathBuf>) -> Result<Vec<PickedFile>, Code> {
        let mut picked = Vec::new();
        for path in paths {
            let metadata = path.metadata().map_err(|_| Code::FileUnavailable)?;
            if !metadata.is_file() {
                continue;
            }
            picked.push(PickedFile {
                name: file_name(&path)?,
                size: metadata.len(),
                token: self.add(path)?,
            });
        }
        Ok(picked)
    }

    pub(crate) fn outgoing(&self, tokens: &[String]) -> Result<Vec<OutgoingFile>, Code> {
        let file = |token: &String| {
            let Chosen { path, name, .. } = self.chosen(token)?;
            Ok(OutgoingFile { path, name })
        };
        tokens.iter().map(file).collect()
    }
}

/// A name that nobody can guess.
pub(crate) fn random_name() -> Result<String, Code> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).map_err(|_| Code::FileUnavailable)?;
    Ok(hex(&bytes))
}

pub(crate) fn file_name(path: &Path) -> Result<String, Code> {
    let name = path.file_name().ok_or(Code::BadFileName)?;
    Ok(name.to_string_lossy().into_owned())
}

/// The name to suggest for a copy of a received file. The sender chose it, so
/// nothing in it may lead to another folder or make it look like another kind of
/// file.
pub(crate) fn safe_name(name: &str) -> String {
    let is_kept = |c: &char| {
        let reverses = matches!(c, '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
        !c.is_control() && !reverses
    };
    let replace = |c| if r#"<>:"/\|?*"#.contains(c) { '_' } else { c };
    let clean: String = name.chars().filter(is_kept).map(replace).collect();
    // Windows drops dots and spaces at the end by itself.
    let clean = clean.trim().trim_end_matches(['.', ' ']);
    if clean.is_empty() {
        "file".to_owned()
    } else {
        clean.to_owned()
    }
}

/// Copies a stored file to where the user wants it. On Android only the system's
/// own interface can write there. That of iOS takes a copy with the right name.
#[cfg(any(test, not(target_os = "android")))]
pub(crate) fn copy_out(from: &Path, to: &Path) -> io::Result<()> {
    let mut source = File::open(from)?;
    // Not `fs::copy`, which would pass on that stored files are read-only.
    let mut target = File::create(to)?;
    io::copy(&mut source, &mut target)?;
    target.sync_all()?;
    mark_as_foreign(to);
    Ok(())
}

/// Tells Windows that the file came from someone else, so that it warns before a
/// program is run. File systems without such marks refuse, which does no harm.
#[cfg(any(test, not(target_os = "android")))]
fn mark_as_foreign(path: &Path) {
    if cfg!(target_os = "windows") {
        let mut mark = path.as_os_str().to_owned();
        mark.push(":Zone.Identifier");
        let _ = std::fs::write(mark, "[ZoneTransfer]\r\nZoneId=3\r\n");
    }
}

/// A stored picture with its media type, or nothing if the content is not one of
/// the few formats that a webview only draws. The name of a file proves nothing.
pub(crate) fn read_picture(path: &Path) -> io::Result<Option<(&'static str, Vec<u8>)>> {
    let mut file = File::open(path)?;
    if file.metadata()?.len() > MAX_PICTURE_LEN {
        return Ok(None);
    }
    let mut content = Vec::new();
    file.read_to_end(&mut content)?;
    Ok(picture_type(&content).map(|kind| (kind, content)))
}

fn picture_type(content: &[u8]) -> Option<&'static str> {
    match content {
        [0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1A, b'\n', ..] => Some("image/png"),
        [0xFF, 0xD8, 0xFF, ..] => Some("image/jpeg"),
        [b'G', b'I', b'F', b'8', b'7' | b'9', b'a', ..] => Some("image/gif"),
        [
            b'R',
            b'I',
            b'F',
            b'F',
            _,
            _,
            _,
            _,
            b'W',
            b'E',
            b'B',
            b'P',
            ..,
        ] => Some("image/webp"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn picked_files_are_known_only_by_token() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("отчёт.txt");
        fs::write(&path, "four").unwrap();
        let paths = Paths::default();
        let picked = paths.pick(vec![path.clone(), dir.path().into()]).unwrap();
        // The folder is left out.
        let [file] = picked.as_slice() else {
            panic!("{picked:?}");
        };
        assert_eq!((file.name.as_str(), file.size), ("отчёт.txt", 4));
        let tokens = [file.token.clone()];
        let outgoing = paths.outgoing(&tokens).unwrap();
        assert!(outgoing[0].path == path && outgoing[0].name == "отчёт.txt");

        // A path is not a token.
        let path = [path.to_string_lossy().into_owned()];
        assert_eq!(paths.outgoing(&path).err(), Some(Code::FileUnavailable));
        paths.forget(&tokens);
        assert_eq!(paths.outgoing(&tokens).err(), Some(Code::FileUnavailable));
    }

    #[test]
    fn a_copy_is_deleted_when_it_is_not_needed_any_more() {
        let dir = tempfile::tempdir().unwrap();
        let [copy, original] = ["copy", "original"].map(|name| dir.path().join(name));
        for path in [&copy, &original] {
            fs::write(path, "four").unwrap();
        }
        let paths = Paths::default();
        let file = paths.add_copy(copy.clone(), "../фото.jpg", 4).unwrap();
        assert_eq!((file.name.as_str(), file.size), (".._фото.jpg", 4));
        let tokens = [file.token, paths.add(original.clone()).unwrap()];
        let outgoing = paths.outgoing(&tokens).unwrap();
        assert!(outgoing[0].path == copy && outgoing[0].name == ".._фото.jpg");

        paths.forget(&tokens);
        assert!(!copy.exists() && original.exists());
        assert_eq!(paths.outgoing(&tokens).err(), Some(Code::FileUnavailable));
    }

    #[test]
    fn a_suggested_name_is_harmless() {
        let cases = [
            ("отчёт 1.pdf", "отчёт 1.pdf"),
            ("..\\..\\start.exe", ".._.._start.exe"),
            ("photo\u{202e}gpj.exe", "photogpj.exe"),
            ("a:b\n.txt. ", "a_b.txt"),
            ("...", "file"),
            ("", "file"),
        ];
        for (name, expected) in cases {
            assert_eq!(safe_name(name), expected);
        }
    }

    #[test]
    fn a_copy_replaces_the_target_and_is_marked() {
        let dir = tempfile::tempdir().unwrap();
        let (from, to) = (dir.path().join("from"), dir.path().join("to.exe"));
        fs::write(&from, "new").unwrap();
        fs::write(&to, "older and longer").unwrap();
        copy_out(&from, &to).unwrap();
        assert_eq!(fs::read(&to).unwrap(), b"new");
        if cfg!(target_os = "windows") {
            let mark = fs::read_to_string(dir.path().join("to.exe:Zone.Identifier"));
            assert!(mark.unwrap().contains("ZoneId=3"));
        }
    }

    #[test]
    fn only_the_content_decides_what_a_picture_is() {
        assert_eq!(picture_type(b"\x89PNG\r\n\x1a\nrest"), Some("image/png"));
        assert_eq!(picture_type(b"\xFF\xD8\xFF\xE0"), Some("image/jpeg"));
        assert_eq!(picture_type(b"GIF89a"), Some("image/gif"));
        assert_eq!(picture_type(b"RIFF\0\0\0\0WEBP"), Some("image/webp"));
        for other in [
            &b""[..],
            b"<svg onload=alert(1)>",
            b"<html>",
            b"RIFF\0\0\0\0WAVE",
        ] {
            assert_eq!(picture_type(other), None);
        }
    }
}
