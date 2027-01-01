//! The user's own stickers: pictures that are sent again and again. Copies of them
//! are kept beside the conversations, so that they stay when a message goes, and
//! are erased with the profile.

use std::{fs, path::PathBuf, time::SystemTime};

use connect_core::content_store::ContentHash;
use tauri::async_runtime::spawn_blocking;

use super::App;
use crate::{
    dto::PickedFile,
    error::{Code, Failure},
    files,
};

/// The folder of the stickers, in the folder of the profile.
pub(crate) const FOLDER: &str = "stickers";
const MAX_STICKERS: usize = 200;
const MAX_LEN: u64 = 2 * 1024 * 1024;
/// How the files of the formats that a sticker may have are named.
const FORMATS: [(&str, &str); 4] = [
    ("image/png", "png"),
    ("image/jpeg", "jpg"),
    ("image/gif", "gif"),
    ("image/webp", "webp"),
];

/// Whether this names a sticker, and nothing outside of their folder.
fn is_name(name: &str) -> bool {
    name.split_once('.').is_some_and(|(hash, format)| {
        hash.len() == 16
            && hash.bytes().all(|byte| byte.is_ascii_hexdigit())
            && FORMATS.iter().any(|(_, known)| *known == format)
    })
}

impl App {
    fn stickers_folder(&self) -> Result<PathBuf, Code> {
        Ok(self.profile_folder()?.path().join(FOLDER))
    }

    fn sticker_path(&self, name: &str) -> Result<PathBuf, Code> {
        if !is_name(name) {
            return Err(Code::FileUnavailable);
        }
        Ok(self.stickers_folder()?.join(name))
    }

    /// The names of the stickers, the newest first.
    pub(crate) async fn stickers(&self) -> Result<Vec<String>, Code> {
        let folder = self.stickers_folder()?;
        let list = move || {
            let entries = match fs::read_dir(folder) {
                Ok(entries) => entries,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
                Err(_) => return Err(Code::Storage),
            };
            let mut found: Vec<(SystemTime, String)> = entries
                .filter_map(|entry| {
                    let entry = entry.ok()?;
                    let name = entry
                        .file_name()
                        .into_string()
                        .ok()
                        .filter(|name| is_name(name))?;
                    let added = entry.metadata().and_then(|metadata| metadata.modified());
                    Some((added.unwrap_or(SystemTime::UNIX_EPOCH), name))
                })
                .collect();
            found.sort_by(|a, b| b.cmp(a));
            Ok(found.into_iter().map(|(_, name)| name).collect())
        };
        spawn_blocking(list).await.map_err(|_| Failure::Internal)?
    }

    /// Keeps a copy of a stored picture, or of a picked one, as a sticker.
    pub(crate) async fn add_sticker(&self, id: &str) -> Result<(), Code> {
        if self.stickers().await?.len() >= MAX_STICKERS {
            return Err(Code::TooManyStickers);
        }
        let source = self.file_of(id).await?;
        let folder = self.stickers_folder()?;
        let copy = move || {
            let length = source.metadata().map_err(|_| Code::FileUnavailable)?.len();
            if length > MAX_LEN {
                return Err(Code::NotSticker);
            }
            let picture = files::read_media(&source, None).map_err(|_| Code::FileUnavailable)?;
            let picture = picture.ok_or(Code::NotSticker)?;
            let format = FORMATS.iter().find(|(kind, _)| *kind == picture.kind);
            let (_, format) = format.ok_or(Code::NotSticker)?;
            let hash = ContentHash::of_reader(picture.content.as_slice());
            let hash = hash.map_err(|_| Failure::Internal)?.to_string();
            fs::create_dir_all(&folder).map_err(|_| Code::Storage)?;
            let name = format!("{}.{format}", &hash[..16]);
            fs::write(folder.join(name), &picture.content).map_err(|_| Code::Storage)
        };
        spawn_blocking(copy).await.map_err(|_| Failure::Internal)?
    }

    pub(crate) fn remove_sticker(&self, name: &str) -> Result<(), Code> {
        match fs::remove_file(self.sticker_path(name)?) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(Code::Storage),
            _ => Ok(()),
        }
    }

    /// Takes a sticker to send it. The other side knows it by how it is named.
    pub(crate) fn pick_sticker(&self, name: &str) -> Result<PickedFile, Code> {
        let path = self.sticker_path(name)?;
        self.paths.add_stored(path, &format!("sticker-{name}"))
    }

    /// A sticker, for the webview to draw.
    pub(super) async fn shown_sticker(&self, name: &str) -> Option<files::Served> {
        let path = self.sticker_path(name).ok()?;
        let read = spawn_blocking(move || files::read_media(&path, None));
        read.await.ok()?.ok()?
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_cannot_lead_outside_of_the_folder() {
        assert!(is_name("0123456789abcdef.webp"));
        for other in [
            "../messages.db",
            "0123456789abcdef.exe",
            "0123456789abcde.png",
            "0123456789abcdeg.png",
            "0123456789abcdef.png/..",
        ] {
            assert!(!is_name(other), "{other}");
        }
    }
}
