//! What the interface can ask for. Everything else is out of its reach.

// Tauri hands over every argument by value.
#![allow(clippy::needless_pass_by_value)]

use std::{path::PathBuf, sync::Arc};

use tauri::{AppHandle, State, Theme, Url, WebviewWindow};
use tauri_plugin_dialog::{DialogExt, FilePath};
use tokio::sync::oneshot;

use crate::{
    app::App,
    dto::{
        DraftDto, FoundDto, InviteDto, InviteKindDto, MessageDto, NetworkState, Overview,
        PageStartDto, PickedFile, ReadInviteDto, ReferenceDto, SettingsDto, Status,
    },
    error::{Code, Failure},
    files::safe_name,
};

type Shared<'a> = State<'a, Arc<App>>;

/// All commands, for [`tauri::Builder::invoke_handler`].
macro_rules! handler {
    () => {
        tauri::generate_handler![
            crate::commands::status,
            crate::commands::create_profile,
            crate::commands::network,
            crate::commands::retry_now,
            crate::commands::overview,
            crate::commands::approve_request,
            crate::commands::decline_request,
            crate::commands::forget_followed,
            crate::commands::rename_contact,
            crate::commands::block_contact,
            crate::commands::unblock_contact,
            crate::commands::remove_contact,
            crate::commands::messages,
            crate::commands::search,
            crate::commands::send,
            crate::commands::edit,
            crate::commands::remove,
            crate::commands::react,
            crate::commands::mark_read,
            crate::commands::pick_files,
            crate::commands::forget_files,
            crate::commands::request_file,
            crate::commands::save_file,
            crate::commands::show_saved,
            crate::commands::invites,
            crate::commands::create_invite,
            crate::commands::revoke_invite,
            crate::commands::read_invite,
            crate::commands::follow_invite,
            crate::commands::take_opened_invite,
            crate::commands::settings,
            crate::commands::set_name,
            crate::commands::set_download_limit,
            crate::commands::set_theme,
            crate::commands::open_link,
        ]
    };
}
pub(crate) use handler;

#[tauri::command]
pub(crate) fn status(app: Shared<'_>) -> Status {
    app.status()
}

#[tauri::command]
pub(crate) async fn create_profile(app: Shared<'_>, name: String) -> Result<(), Code> {
    app.create_profile(name).await
}

#[tauri::command]
pub(crate) fn network(app: Shared<'_>) -> NetworkState {
    app.network()
}

#[tauri::command]
pub(crate) async fn retry_now(app: Shared<'_>) -> Result<(), Code> {
    app.retry_now().await
}

#[tauri::command]
pub(crate) async fn overview(app: Shared<'_>) -> Result<Overview, Code> {
    app.overview().await
}

#[tauri::command]
pub(crate) async fn approve_request(app: Shared<'_>, id: String) -> Result<(), Code> {
    app.approve_request(&id).await
}

#[tauri::command]
pub(crate) async fn decline_request(app: Shared<'_>, id: String) -> Result<(), Code> {
    app.decline_request(&id).await
}

#[tauri::command]
pub(crate) async fn forget_followed(app: Shared<'_>, id: String) -> Result<(), Code> {
    app.forget_followed(&id).await
}

#[tauri::command]
pub(crate) async fn rename_contact(app: Shared<'_>, id: String, name: String) -> Result<(), Code> {
    app.rename_contact(&id, name).await
}

#[tauri::command]
pub(crate) async fn block_contact(app: Shared<'_>, id: String) -> Result<(), Code> {
    app.block_contact(&id).await
}

#[tauri::command]
pub(crate) async fn unblock_contact(app: Shared<'_>, id: String) -> Result<(), Code> {
    app.unblock_contact(&id).await
}

#[tauri::command]
pub(crate) async fn remove_contact(app: Shared<'_>, id: String) -> Result<(), Code> {
    app.remove_contact(&id).await
}

#[tauri::command]
pub(crate) async fn messages(
    app: Shared<'_>,
    contact: String,
    start: PageStartDto,
    limit: usize,
) -> Result<Vec<MessageDto>, Code> {
    app.messages(&contact, start, limit).await
}

#[tauri::command]
pub(crate) async fn search(
    app: Shared<'_>,
    query: String,
    contact: Option<String>,
    before: Option<i64>,
) -> Result<Vec<FoundDto>, Code> {
    app.search(query, contact.as_deref(), before).await
}

#[tauri::command]
pub(crate) async fn send(app: Shared<'_>, contact: String, draft: DraftDto) -> Result<(), Code> {
    app.send(&contact, draft).await
}

#[tauri::command]
pub(crate) async fn edit(
    app: Shared<'_>,
    contact: String,
    id: String,
    text: String,
) -> Result<(), Code> {
    app.edit(&contact, &id, text).await
}

#[tauri::command]
pub(crate) async fn remove(app: Shared<'_>, contact: String, id: String) -> Result<(), Code> {
    app.remove(&contact, &id).await
}

#[tauri::command]
pub(crate) async fn react(
    app: Shared<'_>,
    contact: String,
    message: ReferenceDto,
    reaction: Option<String>,
) -> Result<(), Code> {
    app.react(&contact, &message, reaction).await
}

#[tauri::command]
pub(crate) async fn mark_read(app: Shared<'_>, contact: String, through: i64) -> Result<(), Code> {
    app.mark_read(&contact, through).await
}

#[tauri::command]
pub(crate) async fn pick_files(
    app: Shared<'_>,
    window: WebviewWindow,
) -> Result<Vec<PickedFile>, Code> {
    let paths = match test_answer("CONNECT_TEST_PICK") {
        Some(path) => vec![path],
        None => ask_for_files(&window).await?,
    };
    app.pick(paths).await
}

async fn ask_for_files(window: &WebviewWindow) -> Result<Vec<PathBuf>, Code> {
    let (answer, answered) = oneshot::channel();
    let dialog = window.dialog().file();
    #[cfg(desktop)]
    let dialog = dialog.set_parent(window);
    dialog.pick_files(move |paths| {
        // An error means that the app is closing.
        let _ = answer.send(paths);
    });
    let paths = answered.await.map_err(|_| Failure::Internal)?;
    paths
        .unwrap_or_default()
        .into_iter()
        .map(into_path)
        .collect()
}

/// On Android the user picks something that has no path. Reading it comes with
/// the app for Android.
fn into_path(path: FilePath) -> Result<PathBuf, Code> {
    path.into_path().map_err(|_| Code::FileUnavailable)
}

#[tauri::command]
pub(crate) fn forget_files(app: Shared<'_>, tokens: Vec<String>) {
    app.forget_files(&tokens);
}

#[tauri::command]
pub(crate) async fn request_file(
    app: Shared<'_>,
    contact: String,
    message: String,
    hash: String,
) -> Result<(), Code> {
    app.request_file(&contact, &message, &hash).await
}

#[tauri::command]
pub(crate) async fn save_file(
    app: Shared<'_>,
    window: WebviewWindow,
    hash: String,
    name: String,
) -> Result<Option<String>, Code> {
    let name = safe_name(&name);
    let target = match test_answer("CONNECT_TEST_SAVE") {
        Some(folder) => Some(folder.join(&name)),
        None => ask_for_target(&window, name).await?,
    };
    match target {
        Some(target) => app.save_file(&hash, target).await.map(Some),
        None => Ok(None),
    }
}

async fn ask_for_target(window: &WebviewWindow, name: String) -> Result<Option<PathBuf>, Code> {
    let (answer, answered) = oneshot::channel();
    let dialog = window.dialog().file().set_file_name(name);
    #[cfg(desktop)]
    let dialog = dialog.set_parent(window);
    dialog.save_file(move |path| {
        let _ = answer.send(path);
    });
    let path = answered.await.map_err(|_| Failure::Internal)?;
    path.map(into_path).transpose()
}

/// Answers a dialog in the place of a user, for tests of the whole app. Only
/// development builds listen to it.
fn test_answer(variable: &str) -> Option<PathBuf> {
    if cfg!(debug_assertions) {
        std::env::var_os(variable).map(PathBuf::from)
    } else {
        None
    }
}

/// Shows a saved copy in its folder. The app never opens a received file.
#[tauri::command]
pub(crate) async fn show_saved(app: Shared<'_>, token: String) -> Result<(), Code> {
    let path = app.saved_path(&token)?;
    let shown = tokio::task::spawn_blocking(move || opener::reveal(path));
    let shown = shown.await.map_err(|_| Failure::Internal)?;
    shown.map_err(|_| Code::FileUnavailable)
}

#[tauri::command]
pub(crate) async fn invites(app: Shared<'_>) -> Result<Vec<InviteDto>, Code> {
    app.invites().await
}

#[tauri::command]
pub(crate) async fn create_invite(app: Shared<'_>, kind: InviteKindDto) -> Result<InviteDto, Code> {
    app.create_invite(kind).await
}

#[tauri::command]
pub(crate) async fn revoke_invite(app: Shared<'_>, link: String) -> Result<(), Code> {
    app.revoke_invite(&link).await
}

#[tauri::command]
pub(crate) async fn read_invite(app: Shared<'_>, text: String) -> Result<ReadInviteDto, Code> {
    app.read_invite(&text).await
}

#[tauri::command]
pub(crate) async fn follow_invite(
    app: Shared<'_>,
    text: String,
    name: Option<String>,
) -> Result<(), Code> {
    app.follow_invite(&text, name).await
}

#[tauri::command]
pub(crate) fn take_opened_invite(app: Shared<'_>) -> Option<String> {
    app.take_opened_invite()
}

#[tauri::command]
pub(crate) async fn settings(app: Shared<'_>) -> Result<SettingsDto, Code> {
    app.settings().await
}

#[tauri::command]
pub(crate) async fn set_name(app: Shared<'_>, name: String) -> Result<(), Code> {
    app.set_name(name).await
}

#[tauri::command]
pub(crate) async fn set_download_limit(app: Shared<'_>, bytes: u64) -> Result<(), Code> {
    app.set_download_limit(bytes).await
}

/// Gives the frame of the window the theme that the interface has.
#[tauri::command]
pub(crate) fn set_theme(handle: AppHandle, theme: String) {
    handle.set_theme(match theme.as_str() {
        "light" => Some(Theme::Light),
        "dark" => Some(Theme::Dark),
        _ => None,
    });
}

/// Opens a web address in the browser, after the user has seen and confirmed it.
#[tauri::command]
pub(crate) async fn open_link(url: String) -> Result<(), Code> {
    let url = web_address(&url)?;
    let opened = tokio::task::spawn_blocking(move || opener::open(url.as_str()));
    let opened = opened.await.map_err(|_| Failure::Internal)?;
    opened.map_err(|_| Code::BadLink)
}

/// Anything but a web address could start a program.
fn web_address(text: &str) -> Result<Url, Code> {
    let url = Url::parse(text).map_err(|_| Code::BadLink)?;
    let is_web = matches!(url.scheme(), "http" | "https");
    // `https://bank.example@evil.example` leads to the second one.
    let is_plain = url.username().is_empty() && url.password().is_none();
    if is_web && is_plain && url.has_host() {
        Ok(url)
    } else {
        Err(Code::BadLink)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_web_addresses_are_opened() {
        assert!(web_address("https://a.example/x?y#z").is_ok());
        for bad in [
            "file:///C:/Windows/System32/calc.exe",
            "C:\\Windows\\System32\\calc.exe",
            "javascript:alert(1)",
            "ms-settings:",
            "connect://invite/x",
            "https://bank.example@evil.example/",
            "",
        ] {
            assert_eq!(web_address(bad).err(), Some(Code::BadLink), "{bad}");
        }
    }
}
