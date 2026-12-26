//! Commands for the recovery phrase, backups and restoring.

#[cfg(desktop)]
use tauri::WebviewWindow;
use zeroize::Zeroizing;

use super::Shared;
use crate::{
    app::backup::{BackupDto, FindDto, LastBackupDto, PhraseDto},
    error::Code,
};
#[cfg(desktop)]
use {
    super::{into_path, test_answer},
    crate::error::Failure,
    tauri_plugin_dialog::{DialogExt, FilePath},
    tokio::sync::oneshot,
};

#[tauri::command]
pub(crate) async fn backup(app: Shared<'_>) -> Result<BackupDto, Code> {
    app.backup().await
}

#[tauri::command]
pub(crate) fn new_phrase(app: Shared<'_>) -> Result<PhraseDto, Code> {
    app.new_phrase()
}

#[tauri::command]
pub(crate) fn forget_phrase(app: Shared<'_>) {
    app.forget_phrase();
}

#[tauri::command]
pub(crate) async fn confirm_phrase(app: Shared<'_>, words: Vec<String>) -> Result<(), Code> {
    app.confirm_phrase(Zeroizing::new(words)).await
}

#[tauri::command]
pub(crate) async fn back_up(app: Shared<'_>) -> Result<LastBackupDto, Code> {
    app.back_up().await
}

#[tauri::command]
pub(crate) async fn find_backup(app: Shared<'_>, phrase: String) -> Result<FindDto, Code> {
    app.find_backup(Zeroizing::new(phrase)).await
}

#[tauri::command]
pub(crate) async fn restore_backup(app: Shared<'_>, without_damaged: bool) -> Result<usize, Code> {
    app.restore_backup(without_damaged).await
}

/// Asks where to put backups. Returns `false` if the user cancelled.
#[cfg(desktop)]
#[tauri::command]
pub(crate) async fn choose_backup_folder(
    app: Shared<'_>,
    window: WebviewWindow,
) -> Result<bool, Code> {
    let Some(folder) = ask_for_folder(&window).await? else {
        return Ok(false);
    };
    app.set_backup_folder(into_path(folder)?).await?;
    Ok(true)
}

/// Asks where a backup is and returns the name of the folder.
#[cfg(desktop)]
#[tauri::command]
pub(crate) async fn choose_restore_folder(
    app: Shared<'_>,
    window: WebviewWindow,
) -> Result<Option<String>, Code> {
    let Some(folder) = ask_for_folder(&window).await? else {
        return Ok(None);
    };
    Ok(Some(app.set_restore_folder(into_path(folder)?)))
}

#[cfg(desktop)]
async fn ask_for_folder(window: &WebviewWindow) -> Result<Option<FilePath>, Code> {
    if let Some(folder) = test_answer(window, "CONNECT_TEST_BACKUP") {
        return Ok(Some(folder));
    }
    let (answer, answered) = oneshot::channel();
    let dialog = window.dialog().file().set_parent(window);
    dialog.pick_folder(move |folder| {
        // An error means that the app is closing.
        let _ = answer.send(folder);
    });
    Ok(answered.await.map_err(|_| Failure::Internal)?)
}

/// Phones will have their cloud instead, and their interface does not offer this.
#[cfg(mobile)]
#[tauri::command]
pub(crate) fn choose_backup_folder(_app: Shared<'_>) -> Result<bool, Code> {
    Err(Code::BackupStorage)
}

/// As for [`choose_backup_folder`].
#[cfg(mobile)]
#[tauri::command]
pub(crate) fn choose_restore_folder(_app: Shared<'_>) -> Result<Option<String>, Code> {
    Err(Code::BackupStorage)
}
