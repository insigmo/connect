//! What only the interfaces of iOS can do. It takes the place of `phone.rs`,
//! which is for Android, and has the same names where both can do a thing.
//!
//! There is no Swift half: `objc2` reaches the same interfaces, and the compiler
//! checks the calls even on a computer without Xcode.

// Objective-C cannot promise what Rust wants to know. Every use says why it holds.
#![allow(unsafe_code)]

use std::{
    path::{Path, PathBuf},
    sync::Mutex,
};

use block2::RcBlock;
use objc2::{
    MainThreadMarker, MainThreadOnly,
    rc::Retained,
    runtime::{AnyObject, Bool},
};
use objc2_foundation::{
    NSArray, NSDictionary, NSError, NSNumber, NSString, NSURL, NSURLIsExcludedFromBackupKey,
};
use objc2_ui_kit::{
    UIActivityType, UIActivityTypeSaveToCameraRoll, UIActivityViewController, UIApplication,
    UIUserInterfaceStyle, UIWindow,
};
use tauri::{
    AppHandle, Manager, Wry,
    plugin::{Builder, TauriPlugin},
};
use tokio::sync::oneshot;

use crate::error::{Code, Failure};

/// The choice "Save to Files" of the system. It has no public constant.
const SAVE_TO_FILES: &str = "com.apple.DocumentManagerUICore.SaveToFiles";

/// The phone, as far as this app uses it.
#[derive(Clone)]
pub(crate) struct Phone(AppHandle);

/// Makes [`Phone`] available as a state of the app.
pub(crate) fn plugin() -> TauriPlugin<Wry> {
    Builder::new("phone")
        .setup(|handle, _| {
            handle.manage(Phone(handle.clone()));
            Ok(())
        })
        .build()
}

/// Answers a question that the main thread was asked. A block of the system may be
/// called more than once, but only the first answer counts.
struct Answer<T>(Mutex<Option<oneshot::Sender<T>>>);

impl<T> Answer<T> {
    fn new() -> (Self, oneshot::Receiver<T>) {
        let (sender, receiver) = oneshot::channel();
        (Self(Mutex::new(Some(sender))), receiver)
    }

    fn give(&self, answer: T) {
        let sender = self.0.lock().ok().and_then(|mut sender| sender.take());
        if let Some(sender) = sender {
            // Nobody waits any more while the app is closing.
            let _ = sender.send(answer);
        }
    }
}

/// What the user can pass on.
enum Item {
    Text(String),
    File(PathBuf),
}

impl Phone {
    /// Lets the user choose an app that gets `text`.
    pub(crate) async fn share(&self, text: &str) -> Result<(), Code> {
        self.offer(Item::Text(text.to_owned())).await.map(drop)
    }

    /// Lets the user choose what to do with the file at `path`, for example to
    /// save it. Returns whether they have saved it. The file is not needed
    /// afterwards.
    pub(crate) async fn save(&self, path: &Path) -> Result<bool, Code> {
        let chosen = self.offer(Item::File(path.to_owned())).await?;
        Ok(chosen.is_some_and(|chosen| is_saving(&chosen)))
    }

    /// Shows the system's sheet for passing things on. Returns the name of what
    /// the user did, or nothing if they closed it.
    async fn offer(&self, item: Item) -> Result<Option<String>, Code> {
        let (answer, answered) = Answer::new();
        self.on_main_thread(move |main| {
            // Without a window the answer is dropped, which ends the waiting.
            show_sheet(main, item, answer);
        })?;
        answered.await.map_err(|_| Failure::Internal.into())
    }

    /// Opens an address that is known to be one of the web.
    pub(crate) async fn open_web_address(&self, url: &str) -> Result<(), Code> {
        let url = url.to_owned();
        let (answer, answered) = Answer::new();
        self.on_main_thread(move |main| {
            let Some(url) = NSURL::URLWithString(&NSString::from_str(&url)) else {
                return;
            };
            let done = RcBlock::new(move |is_open: Bool| answer.give(is_open.as_bool()));
            // SAFETY: an empty dictionary has no options of a wrong type.
            unsafe {
                UIApplication::sharedApplication(main).openURL_options_completionHandler(
                    &url,
                    &NSDictionary::new(),
                    Some(&done),
                );
            }
        })?;
        match answered.await {
            Ok(true) => Ok(()),
            _ => Err(Code::BadLink),
        }
    }

    /// Gives the bars of the system, its keyboard and its dialogs the theme of
    /// the interface. The page is behind the bars, so the look needs nothing here.
    pub(crate) async fn set_theme(
        &self,
        theme: &str,
        _look: &str,
        _chat: bool,
    ) -> Result<(), Code> {
        let style = match theme {
            "light" => UIUserInterfaceStyle::Light,
            "dark" => UIUserInterfaceStyle::Dark,
            _ => UIUserInterfaceStyle::Unspecified,
        };
        let (answer, answered) = Answer::new();
        self.on_main_thread(move |main| {
            for window in windows(main) {
                window.setOverrideUserInterfaceStyle(style);
            }
            answer.give(());
        })?;
        answered.await.map_err(|_| Failure::Internal.into())
    }

    fn on_main_thread(
        &self,
        work: impl FnOnce(MainThreadMarker) + Send + 'static,
    ) -> Result<(), Code> {
        let run = self.0.run_on_main_thread(move || {
            if let Some(main) = MainThreadMarker::new() {
                work(main);
            }
        });
        run.map_err(|_| Failure::Internal.into())
    }
}

// The app has one window. Asking its scene for it would only be longer.
#[allow(deprecated)]
fn windows(main: MainThreadMarker) -> Retained<NSArray<UIWindow>> {
    UIApplication::sharedApplication(main).windows()
}

fn show_sheet(main: MainThreadMarker, item: Item, answer: Answer<Option<String>>) -> Option<()> {
    let window = windows(main).firstObject()?;
    let mut page = window.rootViewController()?;
    while let Some(above) = page.presentedViewController() {
        page = above;
    }
    let item: Retained<AnyObject> = match item {
        Item::Text(text) => NSString::from_str(&text).into(),
        Item::File(path) => NSURL::from_file_path(path)?.into(),
    };
    let items = NSArray::from_retained_slice(&[item]);
    // SAFETY: texts and addresses of files are what the sheet takes.
    let sheet = unsafe {
        UIActivityViewController::initWithActivityItems_applicationActivities(
            UIActivityViewController::alloc(main),
            &items,
            None,
        )
    };
    let done = RcBlock::new(
        move |kind: *mut UIActivityType, is_done: Bool, _: *mut NSArray, _: *mut NSError| {
            // SAFETY: the system passes a valid text or null.
            let kind = unsafe { kind.as_ref() }.map(ToString::to_string);
            answer.give(kind.filter(|_| is_done.as_bool()));
        },
    );
    // SAFETY: the pointer is valid, and the sheet makes a copy of the block.
    unsafe { sheet.setCompletionWithItemsHandler(RcBlock::as_ptr(&done)) };
    // A large screen shows the sheet next to something, and fails without it.
    if let Some(place) = sheet.popoverPresentationController() {
        place.setSourceView(page.view().as_deref());
    }
    page.presentViewController_animated_completion(&sheet, true, None);
    Some(())
}

fn is_saving(kind: &str) -> bool {
    // SAFETY: a constant of the system that never changes.
    let camera_roll = unsafe { UIActivityTypeSaveToCameraRoll };
    kind == SAVE_TO_FILES || kind == camera_roll.to_string()
}

/// Creates the folder `path` and keeps it and everything in it out of the backups
/// in iCloud and on a computer. To be called at every start, before anything is
/// written there.
pub(crate) fn keep_out_of_backups(path: &Path) -> Result<(), Failure> {
    std::fs::create_dir_all(path).map_err(|_| Failure::Internal)?;
    let folder = NSURL::from_directory_path(path).ok_or(Failure::Internal)?;
    let yes = NSNumber::new_bool(true);
    // SAFETY: the value of this key is a number that means yes or no.
    let excluded =
        unsafe { folder.setResourceValue_forKey_error(Some(&yes), NSURLIsExcludedFromBackupKey) };
    excluded.map_err(|error| {
        eprintln!("backups would contain the profile: error {}", error.code());
        Failure::Internal
    })
}

/// Deletes what the dialog for files has copied for this app and nobody has sent.
pub(crate) fn forget_picked_files() {
    let Ok(entries) = std::fs::read_dir(std::env::temp_dir()) else {
        return;
    };
    for entry in entries.flatten() {
        // The system names the folder after the app, with this end.
        if entry.file_name().to_string_lossy().ends_with("-Inbox") {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// A setting for tests, by the name that the environment has on a computer. Xcode
/// and `simctl` can give an environment to a development build. Nobody can give
/// one to an app that its user starts.
pub(crate) fn test_setting(_handle: &AppHandle, name: &str) -> Option<String> {
    if cfg!(debug_assertions) {
        std::env::var(name).ok()
    } else {
        None
    }
}
