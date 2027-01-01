//! Commands about the user's own stickers.

use super::Shared;
use crate::{dto::PickedFile, error::Code};

#[tauri::command]
pub(crate) async fn stickers(app: Shared<'_>) -> Result<Vec<String>, Code> {
    app.stickers().await
}

#[tauri::command]
pub(crate) async fn add_sticker(app: Shared<'_>, id: String) -> Result<(), Code> {
    app.add_sticker(&id).await
}

#[tauri::command]
pub(crate) async fn remove_sticker(app: Shared<'_>, name: String) -> Result<(), Code> {
    app.remove_sticker(&name)
}

#[tauri::command]
pub(crate) async fn pick_sticker(app: Shared<'_>, name: String) -> Result<PickedFile, Code> {
    app.pick_sticker(&name)
}
