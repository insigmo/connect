//! What makes the conversations convenient: how they are arranged, what was begun to
//! write, and files that do not come from a dialog.

use tauri::{
    AppHandle,
    ipc::{InvokeBody, Request},
};

use super::Shared;
use crate::{
    app::shelf::ShelfDto,
    dto::{NetworkReportDto, PickedFile, bytes_from_hex},
    error::{Code, Failure},
};

/// Header with the name of a pasted file, as UTF-8 in hexadecimal digits.
const NAME: &str = "x-name";

#[tauri::command]
pub(crate) async fn shelf(app: Shared<'_>) -> Result<ShelfDto, Code> {
    app.shelf().await
}

#[tauri::command]
pub(crate) async fn save_shelf(app: Shared<'_>, shelf: ShelfDto) -> Result<(), Code> {
    app.save_shelf(&shelf).await
}

#[tauri::command]
pub(crate) fn tell_typing(app: Shared<'_>, contact: String) -> Result<(), Code> {
    app.tell_typing(&contact)
}

/// A file of a message, to be sent once more.
#[tauri::command]
pub(crate) async fn pick_stored(
    app: Shared<'_>,
    hash: String,
    name: String,
) -> Result<PickedFile, Code> {
    app.pick_stored(&hash, &name).await
}

/// The bytes that a command got as the body of its request.
fn body(request: &Request<'_>) -> Result<Vec<u8>, Code> {
    match request.body() {
        InvokeBody::Raw(content) => Ok(content.clone()),
        // The webview of Android cannot pass on bytes, so they come as numbers.
        InvokeBody::Json(content) => {
            Ok(serde_json::from_value(content.clone()).map_err(|_| Failure::Internal)?)
        }
    }
}

/// What the owner says about themselves to the contacts.
#[tauri::command]
pub(crate) async fn set_about(app: Shared<'_>, about: String) -> Result<(), Code> {
    app.set_about(&about).await
}

#[tauri::command]
pub(crate) async fn network_report(app: Shared<'_>) -> Result<NetworkReportDto, Code> {
    app.network_report().await
}

/// Whether to look for contacts in the local network, from the next start on.
#[tauri::command]
pub(crate) async fn set_find_moved(app: Shared<'_>, on: bool) -> Result<(), Code> {
    app.set_find_moved(on).await
}

#[tauri::command]
pub(crate) async fn set_local_discovery(app: Shared<'_>, on: bool) -> Result<(), Code> {
    app.set_local_discovery(on).await
}

/// The relays of the user, used from the next start on.
#[tauri::command]
pub(crate) async fn set_relays(app: Shared<'_>, relays: String) -> Result<(), Code> {
    app.set_relays(&relays).await
}

/// The picture of the owner, as the webview has made it from a file.
#[tauri::command]
pub(crate) async fn set_photo(app: Shared<'_>, request: Request<'_>) -> Result<(), Code> {
    app.set_photo(body(&request)?).await
}

/// The content of the clipboard. It is the body of the request, because as JSON it would
/// be several times as long.
#[tauri::command]
pub(crate) async fn paste_file(
    app: Shared<'_>,
    handle: AppHandle,
    request: Request<'_>,
) -> Result<PickedFile, Code> {
    let name = request.headers().get(NAME);
    let name = name
        .and_then(|name| name.to_str().ok())
        .and_then(bytes_from_hex)
        .and_then(|name| String::from_utf8(name).ok())
        .ok_or(Code::BadFileName)?;
    let content = body(&request)?;
    let folder = crate::copies_folder(&handle).ok_or(Failure::Internal)?;
    app.paste(folder, name, content).await
}
