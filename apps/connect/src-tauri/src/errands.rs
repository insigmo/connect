//! What the app has to do on Android while it may have no window.
//!
//! When the user removes the app from the list of recent ones, Android ends the
//! activity with the page, but not the service that keeps the connections. Tauri
//! reaches its plugins only through an activity, so whatever has to work without
//! one waits here until a thread of the Kotlin side fetches it. The other half is
//! `AppCore.kt`.

#![allow(unsafe_code, reason = "exported functions")]

use std::{
    path::PathBuf,
    sync::{
        Mutex, OnceLock, PoisonError,
        mpsc::{Receiver, Sender, channel},
    },
};

use jni::{
    EnvUnowned,
    errors::ThrowRuntimeExAndDefault,
    objects::{JClass, JString},
};
use serde::Serialize;
use tauri::{AppHandle, async_runtime};

use crate::app::notice::NoticeDto;

/// Everything that the Kotlin side can be asked for.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "do", rename_all = "camelCase")]
pub(crate) enum Errand {
    Notice {
        notice: NoticeDto,
    },
    NoticeGone {
        talk: String,
    },
    /// Whether the app has to go on without a screen.
    Background {
        on: bool,
    },
    /// Shows the call with this number above everything else.
    Call {
        id: i64,
        name: String,
        video: bool,
    },
}

struct Queue {
    sender: Sender<Errand>,
    receiver: Mutex<Receiver<Errand>>,
}

static APP: OnceLock<AppHandle> = OnceLock::new();
static QUEUE: OnceLock<Queue> = OnceLock::new();

fn queue() -> &'static Queue {
    QUEUE.get_or_init(|| {
        let (sender, receiver) = channel();
        Queue {
            sender,
            receiver: Mutex::new(receiver),
        }
    })
}

pub(crate) fn prepare(handle: &AppHandle) {
    let _ = APP.set(handle.clone());
}

pub(crate) fn ask(errand: Errand) {
    // The other end is as old as the process.
    let _ = queue().sender.send(errand);
}

/// Waits for the next errand and returns it as JSON. Needs a thread of its own.
#[unsafe(no_mangle)]
extern "system" fn Java_dev_connect_messenger_AppCore_nextErrand<'a>(
    mut env: EnvUnowned<'a>,
    _class: JClass<'a>,
) -> JString<'a> {
    let receiver = queue().receiver.lock();
    let errand = receiver.unwrap_or_else(PoisonError::into_inner).recv();
    let text = errand
        .ok()
        .and_then(|errand| serde_json::to_string(&errand).ok());
    env.with_env(|env| env.new_string(text.unwrap_or_default()))
        .resolve::<ThrowRuntimeExAndDefault>()
}

/// A page for an activity that came after the first one of this process. Returns at
/// once: the thread that draws must not wait for a window that it creates itself.
#[unsafe(no_mangle)]
extern "system" fn Java_dev_connect_messenger_AppCore_openWindow(_env: EnvUnowned, _class: JClass) {
    let Some(handle) = APP.get() else {
        return;
    };
    async_runtime::spawn(async move {
        if let Err(error) = crate::open_window(handle, PathBuf::new()) {
            eprintln!("no new window: {error}");
        }
    });
}
