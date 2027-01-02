//! A file handed over by a code.

use tauri::AppHandle;

use super::Shared;
use crate::{
    dto::{FileCodeDto, IncomingFileDto, OfferStateDto},
    error::{Code, Failure},
};

#[tauri::command]
pub(crate) async fn offer_file(app: Shared<'_>, token: String) -> Result<FileCodeDto, Code> {
    app.offer_file(token).await
}

#[tauri::command]
pub(crate) fn offer_state(app: Shared<'_>, link: String) -> Result<OfferStateDto, Code> {
    app.offer_state(&link)
}

#[tauri::command]
pub(crate) fn withdraw_file(app: Shared<'_>, link: String, token: String) -> Result<(), Code> {
    app.withdraw_file(&link, token)
}

#[tauri::command]
pub(crate) async fn ask_for_file(app: Shared<'_>, link: String) -> Result<IncomingFileDto, Code> {
    app.ask_for_file(&link).await
}

#[tauri::command]
pub(crate) async fn take_file(app: Shared<'_>, handle: AppHandle) -> Result<String, Code> {
    let folder = crate::copies_folder(&handle).ok_or(Failure::Internal)?;
    app.take_file(folder).await
}

#[tauri::command]
pub(crate) fn leave_file(app: Shared<'_>) {
    app.leave_file();
}
