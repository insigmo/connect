//! The Connect application: a window around `connect-messenger`.
//!
//! The interface in `../src` runs in a webview without access to anything but
//! the commands of this crate. It gets no keys, no paths and no content from the
//! network. Everything that needs a decision happens here or in the messenger.
//!
//! # Starting
//!
//! `connect-app [--profile <folder>] [--relays <relays>] [--loopback] [<invite>]`
//!
//! `<relays>` are addresses with commas between them, `none`, or
//! `public-for-development`. A second start with the same profile only brings
//! the window of the first to the front and passes on the invite.
//!
//! # Name and identifier
//!
//! Both are in `tauri.conf.json` and nowhere else. The identifier also names the
//! default folder and the entries in the key storage, so a change of it after a
//! release would separate users from their profiles.

mod app;
mod calls;
#[cfg(desktop)]
mod chat_window;
mod commands;
mod dto;
#[cfg(target_os = "android")]
mod errands;
mod error;
mod files;
#[cfg(desktop)]
mod mini;
mod options;
mod password;
#[cfg(mobile)]
#[cfg_attr(target_os = "ios", path = "iphone.rs")]
mod phone;
mod profile;
mod secrets;
#[cfg(desktop)]
mod tray;
mod voice;

use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use connect_core::content_store::ContentHash;
use tauri::{
    AppHandle, DragDropEvent, Emitter, Manager, RunEvent, Url, WebviewUrl, WebviewWindowBuilder,
    Window, WindowEvent, async_runtime,
    http::{Response, StatusCode, header},
    webview::NewWindowResponse,
};

use crate::{
    app::App,
    dto::{AppEvent, Status},
    error::Failure,
    options::Options,
};

const WINDOW: &str = "main";
/// Begins the label of a window of one conversation. The rest names the
/// conversation as everywhere else in the interface.
const CHAT_WINDOW: &str = "chat-";
/// The one event for the interface. Its payload says what happened.
const EVENT: &str = "connect";
/// Scheme under which the webview gets stored pictures and those about to be sent.
const PICTURE: &str = "picture";

/// Runs the application until the user closes it.
///
/// # Panics
///
/// Panics if the system cannot show a window at all.
#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let options = Options::read(std::env::args_os().skip(1), |name| std::env::var_os(name));
    let mut context = tauri::generate_context!();
    let service = context.config().identifier.clone();
    let profile = options
        .as_ref()
        .ok()
        .and_then(|options| options.profile.clone());
    if let Some(folder) = &profile {
        // A second start is recognised by the identifier. Different profiles may
        // run side by side.
        let suffix = short_hash(folder);
        context.config_mut().identifier = format!("{service}.p{suffix}");
    }

    let builder = tauri::Builder::default();
    #[cfg(desktop)]
    let builder = builder.plugin(tauri_plugin_single_instance::init(
        |handle, arguments, _| {
            show_window(handle);
            // There is no app yet while the first one is still starting.
            let app = handle.try_state::<Arc<App>>();
            if let (Some(app), Some(link)) = (app, options::invite_among(&arguments)) {
                app.open_invite(link);
            }
        },
    ));
    #[cfg(desktop)]
    let builder = builder.plugin(tauri_plugin_notification::init());
    #[cfg(mobile)]
    let builder = builder.plugin(phone::plugin());
    let application = builder
        .plugin(tauri_plugin_dialog::init())
        .register_asynchronous_uri_scheme_protocol(PICTURE, |context, request, responder| {
            let app = context.app_handle().state::<Arc<App>>().inner().clone();
            let id = request.uri().path().trim_start_matches('/').to_owned();
            let range = request.headers().get(header::RANGE);
            let range = range.and_then(|value| asked_range(value.to_str().ok()?));
            async_runtime::spawn(async move {
                let served = app.picture(&id, range).await;
                responder.respond(media_response(served, range.is_some()));
            });
        })
        .invoke_handler(commands::behind_the_password(commands::handler!()))
        .on_window_event(on_window_event)
        .setup(move |setup| {
            let handle = setup.handle().clone();
            let folder = match profile {
                Some(folder) => folder,
                None => handle.path().app_local_data_dir()?.join("profile"),
            };
            let webview_data = folder.join("webview");
            #[cfg(desktop)]
            setup.manage(chat_window::WebviewData(webview_data.clone()));
            #[cfg(not(target_os = "android"))]
            let storage = secrets::system_storage(&service);
            #[cfg(target_os = "android")]
            let storage: Arc<dyn secrets::SecretStorage> = {
                // One app has one entry per profile, so the service is not needed.
                let _ = service;
                Arc::new(handle.state::<phone::Phone>().inner().clone())
            };
            // On a phone nobody gives arguments or an environment.
            #[cfg(mobile)]
            let options = Options::read([], |name| {
                phone::test_setting(&handle, name).map(Into::into)
            });
            let problem = options.is_err().then_some(Failure::BadConfiguration);
            // The files in it are not encrypted.
            #[cfg(target_os = "ios")]
            let problem = problem.or(phone::keep_out_of_backups(&folder).err());
            // With unusable options the app only says so.
            let options = options.unwrap_or_else(|_| fallback_options());
            #[cfg(all(target_os = "android", debug_assertions))]
            calls::prepare_trials(options.relays.clone());
            let devices = calls::system(&handle);
            let events = handle.clone();
            let report = move |event| report(&events, event);
            let app = App::new(options, folder, storage, devices, report);
            #[cfg(target_os = "ios")]
            app.use_microphone(voice::apple::open());
            setup.manage(app.clone());
            setup.manage(Closing::default());
            #[cfg(desktop)]
            setup.manage(tray::Tray::default());
            #[cfg(desktop)]
            setup.manage(mini::Before::default());
            open_window(&handle, webview_data)?;
            forget_copies(&handle);
            #[cfg(target_os = "android")]
            {
                watch_network(&handle, &app);
                errands::prepare(&handle);
            }
            async_runtime::spawn(async move {
                match problem {
                    None => app.start().await,
                    Some(code) => app.set_status(Status::Failed { code }),
                }
            });
            Ok(())
        })
        .build(context)
        .expect("the window system is available");
    application.run(on_run_event);
}

/// Where the app makes copies of files for a while, on the way in or out. Every profile
/// has a folder of its own, because the identifier names it.
fn copies_folder(handle: &AppHandle) -> Option<PathBuf> {
    let cache = handle.path().app_cache_dir().ok()?;
    Some(cache.join("outgoing"))
}

/// Deletes the copies that were still needed when the app was ended.
fn forget_copies(handle: &AppHandle) {
    if let Some(folder) = copies_folder(handle) {
        let _ = std::fs::remove_dir_all(folder);
    }
    #[cfg(target_os = "ios")]
    phone::forget_picked_files();
}

#[cfg(target_os = "android")]
fn watch_network(handle: &AppHandle, app: &Arc<App>) {
    let phone = handle.state::<phone::Phone>().inner().clone();
    let app = app.clone();
    async_runtime::spawn(async move {
        let changed = move || {
            let app = app.clone();
            async_runtime::spawn(async move { app.network_changed().await });
        };
        if phone.watch_network(changed).await.is_err() {
            eprintln!("changes of the network will not be noticed");
        }
    });
}

/// Tells the interface what has happened, and the system what concerns it.
fn report(events: &AppHandle, event: AppEvent) {
    #[cfg(desktop)]
    if let AppEvent::Call { call } = &event
        && call.phase == dto::CallPhaseDto::Incoming
        && let Some(window) = events.get_webview_window(WINDOW)
    {
        // The app has no sound of its own yet, so the taskbar has to do.
        let attention = Some(tauri::UserAttentionType::Critical);
        let _ = window.request_user_attention(attention);
    }
    #[cfg(desktop)]
    if matches!(&event, AppEvent::Notice { notice } if !notice.quiet)
        && let Some(window) = events.get_webview_window(WINDOW)
    {
        let attention = Some(tauri::UserAttentionType::Informational);
        let _ = window.request_user_attention(attention);
    }
    // The page of a phone sleeps while nobody sees it.
    #[cfg(target_os = "android")]
    if pass_to_phone(&event) {
        return;
    }
    // It fails only while the app is closing.
    let _ = events.emit(EVENT, event);
}

/// Lets the system show what the page cannot. Returns whether that was all.
#[cfg(target_os = "android")]
fn pass_to_phone(event: &AppEvent) -> bool {
    use errands::Errand;

    errands::ask(match event.clone() {
        AppEvent::Notice { notice } => Errand::Notice { notice },
        AppEvent::NoticeGone { talk } => Errand::NoticeGone { talk },
        AppEvent::Background { on } => Errand::Background { on },
        _ => return false,
    });
    true
}

/// The options of an app that will not start. They must do nothing by themselves.
fn fallback_options() -> Options {
    Options {
        profile: None,
        relays: connect_net::Relays::None,
        fixed_relays: true,
        loopback: true,
        invite: None,
    }
}

/// Differs between folders and is short enough for a part of a name.
fn short_hash(folder: &std::path::Path) -> String {
    let bytes = folder.as_os_str().as_encoded_bytes();
    // Reading from memory cannot fail.
    let hash = ContentHash::of_reader(bytes).map_or([0; 32], |hash| *hash.as_bytes());
    dto::hex(&hash[..8])
}

fn open_window(handle: &AppHandle, webview_data: PathBuf) -> tauri::Result<()> {
    let window = WebviewWindowBuilder::new(handle, WINDOW, WebviewUrl::default())
        .on_navigation(is_own_page)
        .on_new_window(|_, _| NewWindowResponse::Deny);
    #[cfg(desktop)]
    let window = window
        .title(handle.config().product_name.clone().unwrap_or_default())
        .inner_size(1100.0, 760.0)
        .min_inner_size(375.0, 480.0)
        .data_directory(webview_data);
    #[cfg(mobile)]
    drop(webview_data);
    window.build()?;
    Ok(())
}

/// The webview shows this app and nothing else.
fn is_own_page(url: &Url) -> bool {
    match (url.scheme(), url.host_str()) {
        ("tauri", _) | ("http" | "https", Some("tauri.localhost")) => true,
        ("http", Some("127.0.0.1")) => cfg!(debug_assertions) && url.port() == Some(5183),
        _ => false,
    }
}

/// The first part of a `Range` header: a player asks for a sound or a video in pieces.
fn asked_range(value: &str) -> Option<(u64, Option<u64>)> {
    let (start, last) = value.strip_prefix("bytes=")?.split_once('-')?;
    let last = last.split(',').next().and_then(|last| last.parse().ok());
    Some((start.parse().ok()?, last))
}

fn media_response(served: Option<files::Served>, is_part: bool) -> Response<Vec<u8>> {
    let response = Response::builder()
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .header(header::CONTENT_SECURITY_POLICY, "default-src 'none'")
        // The webview must not keep copies of its own.
        .header(header::CACHE_CONTROL, "no-store");
    let response = match served {
        Some(served) => {
            let response = response
                .header(header::CONTENT_TYPE, served.kind)
                .header(header::ACCEPT_RANGES, "bytes");
            let end = served.start + served.content.len() as u64;
            // Also unasked, if not everything is in this piece.
            if is_part || end < served.total {
                let (start, total) = (served.start, served.total);
                let range = format!("bytes {start}-{}/{total}", end.saturating_sub(1));
                response
                    .status(StatusCode::PARTIAL_CONTENT)
                    .header(header::CONTENT_RANGE, range)
                    .body(served.content)
            } else {
                response.body(served.content)
            }
        }
        None => response.status(StatusCode::NOT_FOUND).body(Vec::new()),
    };
    // Every part of it is a constant that is known to be valid.
    response.unwrap_or_default()
}

/// The conversation that a pressed notice names, see `Notices.kt`.
#[cfg_attr(
    not(any(target_os = "macos", target_os = "ios", target_os = "android")),
    allow(dead_code)
)]
fn talk_of(url: &Url) -> Option<String> {
    let id = url.path().trim_start_matches('/');
    let is_id = id.len() == 64 && id.bytes().all(|byte| byte.is_ascii_hexdigit());
    match (url.scheme(), url.host_str()) {
        ("connect", Some("talk")) if is_id => Some(id.to_owned()),
        ("connect", Some("group")) if is_id => Some(format!("group:{id}")),
        _ => None,
    }
}

fn show_window(handle: &AppHandle) {
    if let Some(window) = handle.get_webview_window(WINDOW) {
        #[cfg(desktop)]
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
}

#[cfg(desktop)]
fn hide_window(handle: &AppHandle) {
    if let Some(window) = handle.get_webview_window(WINDOW) {
        let _ = window.hide();
    }
}

/// Whether the app has begun to close.
#[derive(Default)]
struct Closing(AtomicBool);

/// Stops the messenger and then ends the process. The window is gone at once.
fn close(handle: &AppHandle) {
    if handle.state::<Closing>().0.swap(true, Ordering::Relaxed) {
        return;
    }
    for window in handle.webview_windows().values() {
        let _ = window.hide();
    }
    let handle = handle.clone();
    async_runtime::spawn(async move {
        let app = handle.state::<Arc<App>>().inner().clone();
        app.stop().await;
        handle.exit(0);
    });
}

/// The conversation to which a window is given up, nothing for the main one.
fn talk_of_window(label: &str) -> Option<String> {
    label.strip_prefix(CHAT_WINDOW).map(str::to_owned)
}

fn on_window_event(window: &Window, event: &WindowEvent) {
    let handle = window.app_handle();
    let app = handle.state::<Arc<App>>().inner().clone();
    match event {
        // A window of one conversation just closes.
        #[cfg(desktop)]
        WindowEvent::CloseRequested { .. } if window.label() != WINDOW => app.set_visible(false),
        #[cfg(desktop)]
        WindowEvent::CloseRequested { api, .. } => {
            api.prevent_close();
            if handle.state::<tray::Tray>().keeps_running() {
                hide_window(handle);
                app.set_visible(false);
            } else {
                close(handle);
            }
        }
        #[cfg(desktop)]
        WindowEvent::Focused(false) => app.set_visible(false),
        WindowEvent::Focused(true) => {
            app.set_visible(true);
            async_runtime::spawn(async move { app.came_to_front().await });
        }
        #[cfg(mobile)]
        WindowEvent::Suspended | WindowEvent::Destroyed => {
            app.set_visible(false);
            // A phone gives an app no microphone in the background.
            app.interrupt_recording();
        }
        #[cfg(mobile)]
        WindowEvent::Resumed => {
            app.set_visible(true);
            #[cfg(target_os = "android")]
            async_runtime::spawn(async move { app.came_to_front().await });
            // iOS may have taken the sockets away, even after a short pause.
            #[cfg(target_os = "ios")]
            async_runtime::spawn(async move { app.network_changed().await });
        }
        #[cfg(desktop)]
        WindowEvent::DragDrop(DragDropEvent::Enter { .. }) => {
            app.files_over(talk_of_window(window.label()), true);
        }
        #[cfg(desktop)]
        WindowEvent::DragDrop(DragDropEvent::Leave) => {
            app.files_over(talk_of_window(window.label()), false);
        }
        WindowEvent::DragDrop(DragDropEvent::Drop { paths, .. }) => {
            let talk = talk_of_window(window.label());
            #[cfg(desktop)]
            app.files_over(talk.clone(), false);
            let paths = paths.clone();
            async_runtime::spawn(async move { app.files_dropped(talk, paths).await });
        }
        _ => {}
    }
}

fn on_run_event(handle: &AppHandle, event: RunEvent) {
    match event {
        // Without a code the user ended the app in another way than by closing
        // the window.
        RunEvent::ExitRequested {
            code: None, api, ..
        } if cfg!(desktop) => {
            api.prevent_exit();
            close(handle);
        }
        // The window is gone, but the messages still have to arrive. If the user wants
        // none, nothing keeps the process, and Android ends it.
        #[cfg(target_os = "android")]
        RunEvent::ExitRequested {
            code: None, api, ..
        } => api.prevent_exit(),
        // A press on the icon in the Dock brings a hidden window back.
        #[cfg(target_os = "macos")]
        RunEvent::Reopen { .. } => show_window(handle),
        #[cfg(any(target_os = "macos", target_os = "ios", target_os = "android"))]
        RunEvent::Opened { urls } => {
            let app = handle.state::<Arc<App>>().inner().clone();
            if let Some(talk) = urls.iter().find_map(talk_of) {
                return app.open_talk(talk);
            }
            let urls: Vec<_> = urls.iter().map(ToString::to_string).collect();
            if let Some(link) = options::invite_among(&urls) {
                show_window(handle);
                app.open_invite(link);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_webview_stays_on_its_own_page() {
        let is_own = |url: &str| is_own_page(&url.parse().unwrap());
        assert!(is_own("tauri://localhost/") && is_own("http://tauri.localhost/index.html"));
        for foreign in [
            "https://example.org/",
            "http://tauri.localhost.example.org/",
            "http://127.0.0.1:80/",
            "file:///C:/x.html",
            "data:text/html,x",
            "about:blank",
        ] {
            assert!(!is_own(foreign), "{foreign}");
        }
    }

    #[test]
    fn a_notice_leads_to_one_conversation() {
        let id = "ab".repeat(32);
        let talk = |url: String| talk_of(&url.parse().unwrap());
        assert_eq!(talk(format!("connect://talk/{id}")), Some(id.clone()));
        assert_eq!(
            talk(format!("connect://group/{id}")),
            Some(format!("group:{id}"))
        );
        for other in ["connect://invite/Ag", "connect://talk/x", "https://talk/"] {
            assert_eq!(talk(other.into()), None, "{other}");
        }
    }

    #[test]
    fn a_picture_is_served_as_nothing_else() {
        let served = |content: &[u8], total| files::Served {
            kind: "image/png",
            content: content.to_vec(),
            start: 0,
            total,
        };
        let found = media_response(Some(served(&[1], 1)), false);
        assert_eq!(found.status(), StatusCode::OK);
        assert_eq!(found.headers()[header::CONTENT_TYPE], "image/png");
        assert_eq!(found.headers()[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
        let part = media_response(Some(served(&[1, 2], 9)), true);
        assert_eq!(part.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(part.headers()[header::CONTENT_RANGE], "bytes 0-1/9");
        let missing = media_response(None, false);
        assert_eq!(missing.status(), StatusCode::NOT_FOUND);
        assert!(missing.body().is_empty());
        assert_eq!(asked_range("bytes=5-"), Some((5, None)));
        assert_eq!(asked_range("bytes=5-7, 9-"), Some((5, Some(7))));
        assert_eq!(asked_range("bytes=-7"), None);
    }

    #[test]
    fn folders_have_different_short_names() {
        let [one, other] = ["a", "b"].map(|name| short_hash(name.as_ref()));
        assert_eq!(one.len(), 16);
        assert_ne!(one, other);
    }

    /// The name and the identifier of the app are written once.
    #[test]
    fn the_configuration_is_strict() {
        let text = include_str!("../tauri.conf.json");
        let config: serde_json::Value = serde_json::from_str(text).unwrap();
        let policy = &config["app"]["security"]["csp"];
        assert_eq!(policy["default-src"], "'none'");
        for (_, sources) in policy.as_object().unwrap() {
            let sources = sources.as_str().unwrap();
            assert!(
                !sources.contains("unsafe") && !sources.contains('*'),
                "{sources}"
            );
            assert!(!sources.contains("https:"), "{sources}");
        }
        // Sound and video come from bytes that the page has got from a command, or from
        // stored files that the protocol of the app checks before it hands them over.
        let media = "blob: picture: http://picture.localhost";
        assert_eq!(policy["media-src"], media);
        let capability = include_str!("../capabilities/main.json");
        let capability: serde_json::Value = serde_json::from_str(capability).unwrap();
        let allowed = ["core:event:allow-listen", "core:event:allow-unlisten"];
        assert_eq!(capability["permissions"], serde_json::json!(allowed));
        assert!(capability.get("remote").is_none());
    }

    /// Xcode does not read the configuration, so these are written twice.
    #[test]
    fn the_project_for_the_iphone_says_the_same() {
        let read = |text| serde_json::from_str::<serde_json::Value>(text).unwrap();
        let config = read(include_str!("../tauri.conf.json"));
        let package = read(include_str!("../../package.json"));
        let plist = include_str!("../Info.plist");
        let project = include_str!("../gen/apple/project.yml");
        let (_, camera) = plist.split_once("<string>").unwrap();
        let (camera, _) = camera.split_once("</string>").unwrap();
        for line in [
            format!("PRODUCT_NAME: {}", config["productName"].as_str().unwrap()),
            format!(
                "PRODUCT_BUNDLE_IDENTIFIER: {}",
                config["identifier"].as_str().unwrap()
            ),
            format!("MARKETING_VERSION: {}", package["version"]),
            format!("NSCameraUsageDescription: {camera}"),
            // Without a reason iOS ends an app that opens the microphone.
            "NSMicrophoneUsageDescription: ".into(),
        ] {
            assert!(project.contains(&line), "{line}");
        }
    }
}
