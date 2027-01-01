//! Recording a voice message and listening to one.

use tauri::{AppHandle, ipc::Response};

use super::Shared;
use crate::{
    dto::PickedFile,
    error::{Code, Failure},
    voice::VoiceDto,
};

#[tauri::command]
pub(crate) fn can_record(app: Shared<'_>) -> bool {
    app.can_record()
}

#[tauri::command]
pub(crate) async fn start_recording(app: Shared<'_>) -> Result<(), Code> {
    app.start_recording().await
}

#[tauri::command]
pub(crate) async fn finish_recording(
    app: Shared<'_>,
    handle: AppHandle,
    name: String,
) -> Result<PickedFile, Code> {
    let folder = crate::copies_folder(&handle).ok_or(Failure::Internal)?;
    app.finish_recording(folder, name).await
}

#[tauri::command]
pub(crate) fn cancel_recording(app: Shared<'_>) {
    app.cancel_recording();
}

#[tauri::command]
pub(crate) async fn voice(app: Shared<'_>, id: String) -> Result<Option<VoiceDto>, Code> {
    Ok(app.voice(&id).await)
}

/// The page makes an address of its own for the bytes, so that it can jump within them on
/// every system.
#[tauri::command]
pub(crate) async fn voice_sound(
    app: Shared<'_>,
    id: String,
    plain: bool,
) -> Result<Response, Code> {
    app.voice_sound(&id, plain).await.map(Response::new)
}
