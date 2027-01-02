//! What the interface can ask for. Everything else is out of its reach.

// Tauri hands over every argument by value.
#![allow(clippy::needless_pass_by_value)]

pub(crate) mod backup;
pub(crate) mod groups;
pub(crate) mod handover;
pub(crate) mod moving;
pub(crate) mod notice;
pub(crate) mod shelf;
pub(crate) mod stickers;
pub(crate) mod tray;
pub(crate) mod voice;

#[cfg(not(target_os = "android"))]
use std::path::PathBuf;
use std::sync::Arc;

#[cfg(desktop)]
use tauri::Theme;
use tauri::ipc::Response;
use tauri::{AppHandle, Manager, Runtime, State, Url, WebviewWindow, ipc::Invoke};
use tauri_plugin_dialog::{DialogExt, FilePath};
use tokio::sync::oneshot;
use zeroize::Zeroizing;

#[cfg(desktop)]
use crate::app::export::open_export as open_export_file;
use crate::{
    app::{
        App,
        scheduled::{Repeat, ScheduledDto},
    },
    dto::{
        CallDevicesDto, CallDto, CallQualityDto, CallsDto, DeviceKindDto, DraftDto, FoundDto,
        InviteDto, InviteKindDto, MessageDto, NetworkState, Overview, PageStartDto, PickedFile,
        PrivacyDto, ReadInviteDto, ReferenceDto, SavedDto, SettingsDto, Status,
    },
    error::{Code, Failure},
    files::safe_name,
};
#[cfg(mobile)]
use crate::{files::random_name, phone::Phone};

/// A file that is larger is no saved conversation.
#[cfg(desktop)]
const MAX_EXPORT_LEN: u64 = 256 * 1024 * 1024;

#[cfg(target_os = "ios")]
use crate::files::{copy_out, file_name};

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
            crate::commands::clear_chat,
            crate::commands::waiting,
            crate::commands::stickers::stickers,
            crate::commands::stickers::add_sticker,
            crate::commands::stickers::remove_sticker,
            crate::commands::stickers::pick_sticker,
            crate::commands::picture_content,
            crate::commands::read_text,
            crate::commands::scheduled,
            crate::commands::schedule,
            crate::commands::unschedule,
            crate::commands::export_chat,
            crate::commands::open_export,
            crate::commands::messages,
            crate::commands::search,
            crate::commands::send,
            crate::commands::edit,
            crate::commands::remove,
            crate::commands::react,
            crate::commands::mark_read,
            crate::commands::pin_message,
            crate::commands::pick_files,
            crate::commands::shelf::pick_stored,
            crate::commands::shelf::paste_file,
            crate::commands::shelf::set_photo,
            crate::commands::shelf::set_about,
            crate::commands::shelf::network_report,
            crate::commands::shelf::set_relays,
            crate::commands::shelf::set_local_discovery,
            crate::commands::shelf::set_find_moved,
            crate::commands::shelf::shelf,
            crate::commands::shelf::save_shelf,
            crate::commands::shelf::tell_typing,
            crate::commands::voice::can_record,
            crate::commands::voice::start_recording,
            crate::commands::voice::finish_recording,
            crate::commands::voice::cancel_recording,
            crate::commands::voice::voice,
            crate::commands::voice::voice_sound,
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
            crate::commands::handover::offer_file,
            crate::commands::handover::offer_state,
            crate::commands::handover::withdraw_file,
            crate::commands::handover::ask_for_file,
            crate::commands::handover::take_file,
            crate::commands::handover::leave_file,
            crate::commands::settings,
            crate::commands::set_name,
            crate::commands::set_download_limit,
            crate::commands::set_privacy,
            crate::commands::unlock,
            crate::commands::lock,
            crate::commands::set_password,
            crate::commands::set_panic_password,
            crate::commands::safety_number,
            crate::commands::set_theme,
            crate::commands::tray::tray,
            crate::commands::tray::open_chat_window,
            crate::commands::tray::set_call_mini,
            crate::commands::notice::set_notices,
            crate::commands::notice::take_opened_talk,
            crate::commands::notice::notice_access,
            crate::commands::notice::ask_notice_access,
            crate::commands::notice::show_notice,
            crate::commands::open_link,
            crate::commands::share_text,
            crate::commands::calls,
            crate::commands::call,
            crate::commands::call_quality,
            crate::commands::show_call,
            crate::commands::place_video,
            crate::commands::call_devices,
            crate::commands::choose_call_device,
            crate::commands::start_call,
            crate::commands::accept_call,
            crate::commands::end_call,
            crate::commands::set_call_muted,
            crate::commands::set_call_camera,
            crate::commands::set_call_recording,
            crate::commands::call_history,
            crate::commands::groups::create_group,
            crate::commands::groups::saved_messages,
            crate::commands::groups::pin_in_group,
            crate::commands::groups::group_board,
            crate::commands::groups::draw_on_board,
            crate::commands::groups::erase_from_board,
            crate::commands::groups::set_group_rules,
            crate::commands::groups::group_history,
            crate::commands::groups::add_to_group,
            crate::commands::groups::remove_from_group,
            crate::commands::groups::set_group_admin,
            crate::commands::groups::rename_group,
            crate::commands::groups::join_group,
            crate::commands::groups::leave_group,
            crate::commands::groups::delete_group,
            crate::commands::groups::group_messages,
            crate::commands::groups::send_to_group,
            crate::commands::groups::edit_in_group,
            crate::commands::groups::delete_in_group,
            crate::commands::groups::react_in_group,
            crate::commands::groups::mark_group_read,
            crate::commands::groups::request_group_file,
            crate::commands::groups::group_recipients,
            crate::commands::groups::group_gaps,
            crate::commands::groups::set_member_blocked,
            crate::commands::backup::backup,
            crate::commands::backup::new_phrase,
            crate::commands::backup::forget_phrase,
            crate::commands::backup::confirm_phrase,
            crate::commands::backup::choose_backup_folder,
            crate::commands::backup::back_up,
            crate::commands::backup::choose_restore_folder,
            crate::commands::backup::find_backup,
            crate::commands::backup::restore_backup,
            crate::commands::moving::outgoing_move,
            crate::commands::moving::check_move_code,
            crate::commands::moving::start_move,
            crate::commands::moving::cancel_move,
            crate::commands::moving::take_back_profile,
            crate::commands::moving::erase_profile,
            crate::commands::moving::arrival,
            crate::commands::moving::prepare_arrival,
            crate::commands::moving::move_code,
            crate::commands::moving::cancel_arrival,
            #[cfg(debug_assertions)]
            crate::commands::test_path,
        ]
    };
}
pub(crate) use handler;

/// Refuses every command but those of the password screen while the password has
/// not been entered. In one place, so that a new command is closed from the
/// start.
pub(crate) fn behind_the_password<R: Runtime>(
    handler: impl Fn(Invoke<R>) -> bool + Send + Sync + 'static,
) -> impl Fn(Invoke<R>) -> bool + Send + Sync + 'static {
    move |invoke| {
        let status = invoke.message.webview_ref().state::<Arc<App>>().status();
        if status == Status::Password && !is_open_to_all(invoke.message.command()) {
            invoke.resolver.reject(Code::from(Failure::PasswordNeeded));
            return true;
        }
        handler(invoke)
    }
}

fn is_open_to_all(command: &str) -> bool {
    matches!(
        command,
        "status" | "unlock" | "lock" | "network" | "set_theme" | "tray"
    )
}

#[tauri::command]
pub(crate) async fn unlock(app: Shared<'_>, password: String) -> Result<(), Code> {
    app.unlock(Zeroizing::new(password)).await
}

#[tauri::command]
pub(crate) fn lock(app: Shared<'_>) {
    app.lock();
}

#[tauri::command]
pub(crate) async fn set_password(
    app: Shared<'_>,
    current: Option<String>,
    next: Option<String>,
) -> Result<(), Code> {
    app.set_password(current.map(Zeroizing::new), next.map(Zeroizing::new))
        .await
}

#[tauri::command]
pub(crate) async fn set_panic_password(
    app: Shared<'_>,
    current: String,
    panic: Option<String>,
) -> Result<(), Code> {
    app.set_panic_password(Zeroizing::new(current), panic.map(Zeroizing::new))
        .await
}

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

/// Not used by the interface and not part of a release.
#[cfg(debug_assertions)]
#[tauri::command]
pub(crate) fn test_path(app: Shared<'_>, id: String) -> Result<Option<String>, Code> {
    app.path(&id)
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

/// Saves a conversation where the user chooses. False if they chose nowhere.
#[tauri::command]
pub(crate) async fn export_chat(
    app: Shared<'_>,
    window: WebviewWindow,
    contact: String,
    name: String,
    password: Option<String>,
) -> Result<bool, Code> {
    let password = password.map(Zeroizing::new);
    let kind = if password.is_some() {
        "connect-export"
    } else {
        "json"
    };
    let content = app.export_chat(&contact, password).await?;
    give(&window, safe_name(&format!("{name}.{kind}")), content).await
}

/// Opens a file that was saved under a password, and saves what is in it.
#[cfg(desktop)]
#[tauri::command]
pub(crate) async fn open_export(window: WebviewWindow, password: String) -> Result<bool, Code> {
    let password = Zeroizing::new(password);
    let picked = match test_answer(&window, "CONNECT_TEST_OPEN") {
        Some(path) => Some(path),
        None => ask_for_files(&window).await?.into_iter().next(),
    };
    let Some(picked) = picked else {
        return Ok(false);
    };
    let path = into_path(picked)?;
    let opened = tokio::task::spawn_blocking(move || {
        let size = std::fs::metadata(&path)
            .map_err(|_| Code::FileUnavailable)?
            .len();
        if size > MAX_EXPORT_LEN {
            return Err(Code::FileUnavailable);
        }
        let file = std::fs::read(&path).map_err(|_| Code::FileUnavailable)?;
        open_export_file(&file, &password)
    });
    let json = opened.await.map_err(|_| Failure::Internal)??;
    give(&window, "connect-export.json".into(), json.to_vec()).await
}

#[cfg(mobile)]
#[tauri::command]
pub(crate) async fn open_export(password: String) -> Result<bool, Code> {
    drop(Zeroizing::new(password));
    Err(Code::FileUnavailable)
}

/// Saves content that the app has made as a file, where the user chooses.
#[cfg(desktop)]
async fn give(window: &WebviewWindow, name: String, content: Vec<u8>) -> Result<bool, Code> {
    let target = match test_answer(window, "CONNECT_TEST_SAVE") {
        Some(folder) => Some(inside(folder, &name)),
        None => ask_for_target(window, name).await?,
    };
    let Some(target) = target else {
        return Ok(false);
    };
    let path = into_path(target)?;
    let written = tokio::task::spawn_blocking(move || std::fs::write(path, content));
    let written = written.await.map_err(|_| Failure::Internal)?;
    written.map(|()| true).map_err(|_| Code::Storage)
}

/// A phone passes a file on only from a copy of its own, which is removed after.
#[cfg(mobile)]
async fn give(window: &WebviewWindow, name: String, content: Vec<u8>) -> Result<bool, Code> {
    let folder = crate::copies_folder(window.app_handle()).ok_or(Failure::Internal)?;
    let folder = folder.join(random_name()?);
    std::fs::create_dir_all(&folder).map_err(|_| Code::Storage)?;
    let copy = folder.join(&name);
    let given = match std::fs::write(&copy, content) {
        Ok(()) => pass_on(window, &copy, name).await,
        Err(_) => Err(Code::Storage),
    };
    // What is left behind is removed at the next start.
    let _ = std::fs::remove_dir_all(folder);
    given
}

#[cfg(target_os = "ios")]
async fn pass_on(
    window: &WebviewWindow,
    copy: &std::path::Path,
    _name: String,
) -> Result<bool, Code> {
    let phone = window.state::<Phone>().inner().clone();
    phone.save(copy).await
}

#[cfg(target_os = "android")]
async fn pass_on(
    window: &WebviewWindow,
    copy: &std::path::Path,
    name: String,
) -> Result<bool, Code> {
    let Some(target) = ask_for_target(window, name).await? else {
        return Ok(false);
    };
    let phone = window.state::<Phone>().inner().clone();
    phone.copy_out(copy, &target.to_string()).await?;
    Ok(true)
}

#[tauri::command]
pub(crate) async fn scheduled(app: Shared<'_>) -> Result<Vec<ScheduledDto>, Code> {
    app.scheduled().await
}

#[tauri::command]
pub(crate) async fn schedule(
    app: Shared<'_>,
    talk: String,
    text: String,
    at: u64,
    repeat: Repeat,
) -> Result<(), Code> {
    app.schedule(&talk, text, at, repeat).await
}

#[tauri::command]
pub(crate) async fn unschedule(app: Shared<'_>, id: String) -> Result<(), Code> {
    app.unschedule(&id).await
}

#[tauri::command]
pub(crate) async fn read_text(app: Shared<'_>, hash: String) -> Result<String, Code> {
    app.read_text(&hash).await
}

/// The bytes of a stored or picked picture, for the webview to make a smaller one of.
#[tauri::command]
pub(crate) async fn picture_content(app: Shared<'_>, id: String) -> Result<Response, Code> {
    let served = app.picture(&id, None).await;
    let picture = served.filter(|served| served.kind.starts_with("image/"));
    picture
        .map(|served| Response::new(served.content))
        .ok_or(Code::FileUnavailable)
}

#[tauri::command]
pub(crate) async fn waiting(app: Shared<'_>) -> Result<Vec<FoundDto>, Code> {
    app.waiting().await
}

#[tauri::command]
pub(crate) async fn clear_chat(app: Shared<'_>, id: String) -> Result<(), Code> {
    app.clear_chat(&id).await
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
    since: Option<u64>,
    until: Option<u64>,
) -> Result<Vec<FoundDto>, Code> {
    let period = connect_store::Period { since, until };
    app.search(query, contact.as_deref(), before, period).await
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
pub(crate) async fn pin_message(
    app: Shared<'_>,
    contact: String,
    message: Option<ReferenceDto>,
) -> Result<(), Code> {
    app.pin_message(&contact, message.as_ref()).await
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
    let files = match test_answer(&window, "CONNECT_TEST_PICK") {
        Some(file) => vec![file],
        None => ask_for_files(&window).await?,
    };
    take(&app, &window, files).await
}

#[cfg(desktop)]
async fn take(
    app: &Arc<App>,
    _window: &WebviewWindow,
    files: Vec<FilePath>,
) -> Result<Vec<PickedFile>, Code> {
    let paths: Result<_, _> = files.into_iter().map(into_path).collect();
    app.pick(paths?).await
}

/// The dialog of iOS has made a copy of each file for this app.
#[cfg(target_os = "ios")]
async fn take(
    app: &Arc<App>,
    _window: &WebviewWindow,
    files: Vec<FilePath>,
) -> Result<Vec<PickedFile>, Code> {
    let take = |file| {
        let path = into_path(file)?;
        let name = file_name(&path)?;
        let metadata = path.metadata().map_err(|_| Code::FileUnavailable)?;
        app.add_copy(path, &name, metadata.len())
    };
    files.into_iter().map(take).collect()
}

/// Android names what the user picked by an address, not by a path.
#[cfg(target_os = "android")]
async fn take(
    app: &Arc<App>,
    window: &WebviewWindow,
    files: Vec<FilePath>,
) -> Result<Vec<PickedFile>, Code> {
    let phone = window.state::<Phone>().inner().clone();
    let folder = crate::copies_folder(window.app_handle()).ok_or(Failure::Internal)?;
    let mut picked: Vec<PickedFile> = Vec::new();
    for file in files {
        let copied = async {
            std::fs::create_dir_all(&folder).map_err(|_| Code::Storage)?;
            let path = folder.join(random_name()?);
            let copied = phone.copy_in(&file.to_string(), &path).await?;
            app.add_copy(path, &copied.name, copied.size)
        };
        match copied.await {
            Ok(file) => picked.push(file),
            Err(code) => {
                let tokens: Vec<_> = picked.into_iter().map(|file| file.token).collect();
                app.forget_files(&tokens);
                return Err(code);
            }
        }
    }
    Ok(picked)
}

async fn ask_for_files(window: &WebviewWindow) -> Result<Vec<FilePath>, Code> {
    let (answer, answered) = oneshot::channel();
    let dialog = window.dialog().file();
    #[cfg(desktop)]
    let dialog = dialog.set_parent(window);
    dialog.pick_files(move |paths| {
        // An error means that the app is closing.
        let _ = answer.send(paths);
    });
    let files = answered.await.map_err(|_| Failure::Internal)?;
    Ok(files.unwrap_or_default())
}

#[cfg(not(target_os = "android"))]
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

/// Offers a copy to the user, who may save it or pass it on.
#[cfg(target_os = "ios")]
#[tauri::command]
pub(crate) async fn save_file(
    app: Shared<'_>,
    window: WebviewWindow,
    hash: String,
    name: String,
) -> Result<Option<SavedDto>, Code> {
    let source = app.stored_file(&hash).await?;
    let folder = crate::copies_folder(window.app_handle()).ok_or(Failure::Internal)?;
    let folder = folder.join(random_name()?);
    std::fs::create_dir_all(&folder).map_err(|_| Code::Storage)?;
    let copy = folder.join(safe_name(&name));
    let target = copy.clone();
    let copied = tokio::task::spawn_blocking(move || copy_out(&source, &target)).await;
    let saved = match copied {
        Ok(Ok(())) => {
            let phone = window.state::<Phone>().inner().clone();
            phone.save(&copy).await
        }
        _ => Err(Code::Storage),
    };
    // What is left behind is removed at the next start.
    let _ = std::fs::remove_dir_all(folder);
    Ok(saved?.then_some(SavedDto { token: None }))
}

#[cfg(not(target_os = "ios"))]
#[tauri::command]
pub(crate) async fn save_file(
    app: Shared<'_>,
    window: WebviewWindow,
    hash: String,
    name: String,
) -> Result<Option<SavedDto>, Code> {
    let name = safe_name(&name);
    let target = match test_answer(&window, "CONNECT_TEST_SAVE") {
        Some(folder) => Some(inside(folder, &name)),
        None => ask_for_target(&window, name).await?,
    };
    match target {
        Some(target) => save(&app, &window, &hash, target).await.map(Some),
        None => Ok(None),
    }
}

#[cfg(desktop)]
async fn save(
    app: &Arc<App>,
    _window: &WebviewWindow,
    hash: &str,
    target: FilePath,
) -> Result<SavedDto, Code> {
    let token = app.save_file(hash, into_path(target)?).await?;
    Ok(SavedDto { token: Some(token) })
}

#[cfg(target_os = "android")]
async fn save(
    app: &Arc<App>,
    window: &WebviewWindow,
    hash: &str,
    target: FilePath,
) -> Result<SavedDto, Code> {
    let phone = window.state::<Phone>().inner().clone();
    let source = app.stored_file(hash).await?;
    phone.copy_out(&source, &target.to_string()).await?;
    Ok(SavedDto { token: None })
}

#[cfg(not(target_os = "ios"))]
async fn ask_for_target(window: &WebviewWindow, name: String) -> Result<Option<FilePath>, Code> {
    let (answer, answered) = oneshot::channel();
    let dialog = window.dialog().file().set_file_name(name);
    #[cfg(desktop)]
    let dialog = dialog.set_parent(window);
    dialog.save_file(move |path| {
        let _ = answer.send(path);
    });
    Ok(answered.await.map_err(|_| Failure::Internal)?)
}

/// Answers a dialog in the place of a user, for tests of the whole app. Only
/// development builds listen to it.
#[cfg(desktop)]
fn test_answer(_window: &WebviewWindow, variable: &str) -> Option<FilePath> {
    if cfg!(debug_assertions) {
        std::env::var_os(variable).map(|path| PathBuf::from(path).into())
    } else {
        None
    }
}

#[cfg(mobile)]
fn test_answer(window: &WebviewWindow, variable: &str) -> Option<FilePath> {
    let address = crate::phone::test_setting(window.app_handle(), variable)?;
    Url::parse(&address).ok().map(FilePath::Url)
}

/// The file `name` in the folder that a test has chosen.
#[cfg(not(target_os = "ios"))]
fn inside(folder: FilePath, name: &str) -> FilePath {
    match folder {
        FilePath::Path(path) => path.join(name).into(),
        FilePath::Url(mut url) => {
            if let Ok(mut parts) = url.path_segments_mut() {
                parts.pop_if_empty().push(name);
            }
            FilePath::Url(url)
        }
    }
}

/// Shows a saved copy in its folder. The app never opens a received file.
#[cfg(desktop)]
#[tauri::command]
pub(crate) async fn show_saved(app: Shared<'_>, token: String) -> Result<(), Code> {
    let path = app.saved_path(&token)?;
    let shown = tokio::task::spawn_blocking(move || opener::reveal(path));
    let shown = shown.await.map_err(|_| Failure::Internal)?;
    shown.map_err(|_| Code::FileUnavailable)
}

/// Phones have no such command, and no token for it is ever given out.
#[cfg(mobile)]
#[tauri::command]
pub(crate) fn show_saved(app: Shared<'_>, token: String) -> Result<(), Code> {
    app.saved_path(&token).and(Err(Code::FileUnavailable))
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

#[tauri::command]
pub(crate) async fn safety_number(app: Shared<'_>, id: String) -> Result<Option<String>, Code> {
    app.safety_number(&id).await
}

#[tauri::command]
pub(crate) async fn set_privacy(app: Shared<'_>, privacy: PrivacyDto) -> Result<(), Code> {
    app.set_privacy(privacy).await
}

/// What calls can do on this device.
#[tauri::command]
pub(crate) fn calls(app: Shared<'_>) -> CallsDto {
    app.calls()
}

/// The call that is going on.
#[tauri::command]
pub(crate) fn call(app: Shared<'_>) -> Result<Option<CallDto>, Code> {
    app.call()
}

#[tauri::command]
pub(crate) fn call_quality(app: Shared<'_>, id: String) -> Result<Option<CallQualityDto>, Code> {
    app.call_quality(&id)
}

/// Brings the call screen of the system back.
#[tauri::command]
pub(crate) async fn show_call(app: Shared<'_>) -> Result<(), Code> {
    app.show_call();
    Ok(())
}

/// Where the page leaves room for video, in pixels: left, top, width and height.
#[tauri::command]
pub(crate) fn place_video(app: Shared<'_>, rectangle: Option<[i32; 4]>) {
    app.place_video(rectangle);
}

/// Cameras, microphones and loudspeakers, and what is wrong with them.
#[tauri::command]
pub(crate) async fn call_devices(app: Shared<'_>) -> Result<Option<CallDevicesDto>, Code> {
    Ok(app.call_devices().await)
}

// Not `async` would mean outside of the runtime that stores the choice.
#[tauri::command]
pub(crate) async fn choose_call_device(
    app: Shared<'_>,
    kind: DeviceKindDto,
    id: Option<String>,
) -> Result<(), Code> {
    app.choose_call_device(kind, id);
    Ok(())
}

#[tauri::command]
pub(crate) async fn start_call(app: Shared<'_>, contact: String, video: bool) -> Result<(), Code> {
    app.start_call(&contact, video).await
}

// Not `async` would mean outside of the runtime in which the media run.
#[tauri::command]
pub(crate) async fn accept_call(app: Shared<'_>, id: String, video: bool) -> Result<(), Code> {
    app.accept_call(&id, video)
}

#[tauri::command]
pub(crate) async fn end_call(app: Shared<'_>, id: String) -> Result<(), Code> {
    app.end_call(&id)
}

#[tauri::command]
pub(crate) async fn set_call_muted(app: Shared<'_>, id: String, muted: bool) -> Result<(), Code> {
    app.set_call_muted(&id, muted)
}

#[tauri::command]
pub(crate) async fn set_call_camera(app: Shared<'_>, id: String, camera: bool) -> Result<(), Code> {
    app.set_call_camera(&id, camera)
}

#[tauri::command]
pub(crate) async fn set_call_recording(app: Shared<'_>, id: String, on: bool) -> Result<(), Code> {
    app.set_call_recording(&id, on)
}

#[tauri::command]
pub(crate) async fn call_history(
    app: Shared<'_>,
    before: Option<i64>,
) -> Result<Vec<FoundDto>, Code> {
    app.call_history(before).await
}

/// Gives the bars of the system the theme and the look that the interface has.
#[cfg(mobile)]
#[tauri::command]
pub(crate) async fn set_theme(
    handle: AppHandle,
    theme: String,
    look: String,
    chat: bool,
) -> Result<(), Code> {
    let phone = handle.state::<Phone>().inner().clone();
    phone.set_theme(&theme, &look, chat).await
}

/// Gives the frame of the window the theme that the interface has.
#[cfg(desktop)]
#[tauri::command]
pub(crate) fn set_theme(handle: AppHandle, theme: String) {
    handle.set_theme(match theme.as_str() {
        "light" => Some(Theme::Light),
        "dark" => Some(Theme::Dark),
        _ => None,
    });
}

/// Opens a web address in the browser, after the user has seen and confirmed it.
#[cfg(mobile)]
#[tauri::command]
pub(crate) async fn open_link(handle: AppHandle, url: String) -> Result<(), Code> {
    let url = web_address(&url)?;
    let phone = handle.state::<Phone>().inner().clone();
    phone.open_web_address(url.as_str()).await
}

/// Lets the user choose an app that gets the text.
#[cfg(mobile)]
#[tauri::command]
pub(crate) async fn share_text(handle: AppHandle, text: String) -> Result<(), Code> {
    let phone = handle.state::<Phone>().inner().clone();
    phone.share(&text).await
}

/// Computers have nothing like it, and their interface does not offer it.
#[cfg(desktop)]
#[tauri::command]
pub(crate) fn share_text(_text: String) -> Result<(), Code> {
    Err(Failure::Internal.into())
}

/// Opens a web address in the browser, after the user has seen and confirmed it.
#[cfg(desktop)]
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

    #[test]
    fn nothing_of_the_profile_is_open_before_the_password() {
        assert!(is_open_to_all("unlock"));
        for command in [
            "overview",
            "messages",
            "search",
            "send",
            "settings",
            "set_password",
            "back_up",
            "start_move",
        ] {
            assert!(!is_open_to_all(command), "{command}");
        }
    }
}
