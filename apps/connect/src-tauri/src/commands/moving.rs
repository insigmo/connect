//! Commands for moving the profile to another device, on both sides.

use zeroize::Zeroizing;

use super::Shared;
use crate::{
    app::{
        App,
        moving::{ArrivalDto, MoveCodeDto, MoveDto},
    },
    error::Code,
};

#[tauri::command]
pub(crate) fn outgoing_move(app: Shared<'_>) -> Result<Option<MoveDto>, Code> {
    app.outgoing_move()
}

#[tauri::command]
pub(crate) fn check_move_code(text: String) -> Result<(), Code> {
    App::check_move_code(&Zeroizing::new(text))
}

/// After the owner has confirmed it.
#[tauri::command]
pub(crate) async fn start_move(app: Shared<'_>, text: String) -> Result<(), Code> {
    app.start_move(&Zeroizing::new(text)).await
}

#[tauri::command]
pub(crate) async fn cancel_move(app: Shared<'_>) -> Result<(), Code> {
    app.cancel_move().await
}

/// After the owner has confirmed that the new device is lost.
#[tauri::command]
pub(crate) async fn take_back_profile(app: Shared<'_>) -> Result<(), Code> {
    app.take_back().await
}

/// After the owner has confirmed it.
#[tauri::command]
pub(crate) async fn erase_profile(app: Shared<'_>) -> Result<(), Code> {
    app.erase().await
}

#[tauri::command]
pub(crate) fn arrival(app: Shared<'_>) -> Option<ArrivalDto> {
    app.arrival()
}

#[tauri::command]
pub(crate) async fn prepare_arrival(app: Shared<'_>) -> Result<(), Code> {
    app.prepare_arrival().await
}

#[tauri::command]
pub(crate) async fn move_code(app: Shared<'_>) -> Result<MoveCodeDto, Code> {
    app.move_code().await
}

#[tauri::command]
pub(crate) async fn cancel_arrival(app: Shared<'_>) -> Result<(), Code> {
    app.cancel_arrival().await
}
