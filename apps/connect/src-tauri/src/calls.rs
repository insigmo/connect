//! Camera, microphone, codecs and screen of a call.
//!
//! The messenger agrees on a call and runs its media. Something has to serve them,
//! and that differs from system to system: [`Devices`] is the place for it. As long
//! as a system has none, [`system`] says so, the app tells callers that it cannot
//! make calls, and the interface tells the user.

#[cfg(target_os = "windows")]
#[cfg_attr(feature = "imitated-calls", allow(dead_code))]
mod computer;
#[cfg(any(test, target_os = "android"))]
mod on_screen;
#[cfg(any(test, target_os = "android", target_os = "windows"))]
mod picture;
#[cfg(any(test, target_os = "android"))]
mod screen;
#[cfg(any(test, target_os = "android", target_os = "windows"))]
mod sound;
// Only Windows and Android feed it: nothing else can call.
#[cfg_attr(
    not(any(test, target_os = "windows", target_os = "android")),
    allow(dead_code)
)]
mod tape;

use std::sync::Arc;

use connect_messenger::{CallState, CallSupport, Messenger, call::Call};
use tauri::AppHandle;

use crate::{
    dto::{CallDevicesDto, DeviceKindDto},
    voice::microphone::Open,
};

#[cfg(all(test, target_os = "windows"))]
pub(crate) use computer::ComputerDevices;
#[cfg(test)]
pub(crate) use on_screen::ScreenDevices;
#[cfg(target_os = "android")]
pub(crate) use screen::samples_of;
#[cfg(all(target_os = "android", debug_assertions))]
pub(crate) use screen::trial::prepare as prepare_trials;
#[cfg(test)]
pub(crate) use screen::{Action, look, press};

pub(crate) use tape::{Part, Tape};

/// The devices of one system.
pub(crate) trait Devices: Send + Sync {
    /// What a call may use. It may take a moment, so it is not called where nobody
    /// may wait.
    fn support(&self) -> CallSupport;

    /// Whether sound and pictures are only imitated, which the user has to know.
    fn are_imitated(&self) -> bool {
        false
    }

    /// Whether they show calls themselves, above the interface.
    fn have_screen(&self) -> bool {
        false
    }

    /// The profile is open. What the user presses on their screen goes to this
    /// messenger.
    fn attach(&self, _messenger: &Messenger) {}

    /// The user wants to see the screen of the call again.
    fn show(&self) {}

    /// Where they put what is heard in a call, if they can record it.
    fn tape(&self) -> Option<Tape> {
        None
    }

    /// Serves an active call until [`Call::end_reason`] has a value. Returns at once.
    /// It is asked once for each call.
    fn serve(&self, call: Arc<Call>, state: &CallState);

    /// The call, its microphone or its camera has changed.
    fn changed(&self, _state: &CallState) {}

    /// Where the interface leaves room for video, in pixels of the window: left, top,
    /// width and height. Without it nothing is shown.
    fn place_video(&self, _rectangle: Option<[i32; 4]>) {}

    /// The devices that the user can choose from, if there is a choice. It may take a
    /// moment.
    fn describe(&self) -> Option<CallDevicesDto> {
        None
    }

    /// The user prefers this device, or leaves it to the system.
    fn choose(&self, _kind: DeviceKindDto, _id: Option<String>) {}

    /// Opens the microphone for a voice message. Nothing if that is not possible.
    fn microphone(&self) -> Option<Open> {
        None
    }
}

#[cfg(any(test, target_os = "android", target_os = "windows"))]
/// The best step that needs neither more lines nor more pictures per second.
fn best_step(lines: u32, per_second: u32) -> connect_messenger::call::media::VideoStep {
    use connect_messenger::call::media::VideoStep;

    let steps = [
        VideoStep::P1080F60,
        VideoStep::P1080F30,
        VideoStep::P720F30,
        VideoStep::P540F30,
        VideoStep::P360F30,
        VideoStep::P360F15,
    ];
    let fits = |step: &VideoStep| step.height() <= lines && step.frame_rate() <= per_second;
    steps.into_iter().find(fits).unwrap_or(VideoStep::P180F15)
}

/// The devices of this system, or nothing while the app cannot use them.
#[cfg(not(any(
    feature = "imitated-calls",
    target_os = "android",
    target_os = "windows"
)))]
pub(crate) fn system(_handle: &AppHandle) -> Option<Arc<dyn Devices>> {
    None
}

/// Camera, sound and the call screen of a phone.
#[cfg(all(target_os = "android", not(feature = "imitated-calls")))]
#[allow(clippy::unnecessary_wraps, reason = "other systems have none")]
pub(crate) fn system(handle: &AppHandle) -> Option<Arc<dyn Devices>> {
    use tauri::Manager;

    let phone = handle.state::<crate::phone::Phone>().inner().clone();
    Some(Arc::new(on_screen::ScreenDevices::of_phone(phone)))
}

/// Camera, sound and video of a computer.
#[cfg(all(target_os = "windows", not(feature = "imitated-calls")))]
#[allow(clippy::unnecessary_wraps, reason = "other systems have none")]
pub(crate) fn system(handle: &AppHandle) -> Option<Arc<dyn Devices>> {
    use tauri::Manager;

    let handle = handle.clone();
    // The area for video belongs to the thread of the window.
    let on_window = move |work: Box<dyn FnOnce(isize) + Send>| {
        let app = handle.clone();
        let run = move || {
            let window = app.get_webview_window(crate::WINDOW);
            if let Some(Ok(window)) = window.map(|window| window.hwnd()) {
                work(window.0 as isize);
            }
        };
        // It fails only while the app is closing.
        let _ = handle.run_on_main_thread(run);
    };
    Some(Arc::new(computer::ComputerDevices::new(on_window)))
}

/// Development builds can imitate the devices, to try everything around them.
#[cfg(feature = "imitated-calls")]
pub(crate) fn system(_handle: &AppHandle) -> Option<Arc<dyn Devices>> {
    Some(Arc::new(imitated::Imitated))
}

#[cfg(all(feature = "imitated-calls", not(debug_assertions)))]
compile_error!("a release must not contain imitated calls");

#[cfg(all(feature = "test-devices", not(debug_assertions)))]
compile_error!("a release must not contain made-up devices");

#[cfg(any(test, feature = "imitated-calls"))]
pub(crate) mod imitated {
    use std::time::{Duration, Instant};

    use connect_messenger::call::synthetic;

    use super::{Arc, Call, CallState, CallSupport, Devices, Open};
    use crate::voice::microphone;

    /// Longer than anybody tries a call without sound.
    const LONGEST: Duration = Duration::from_hours(1);

    /// Sends frames of the right size without any content.
    pub(crate) struct Imitated;

    impl Devices for Imitated {
        fn support(&self) -> CallSupport {
            CallSupport::default()
        }

        fn are_imitated(&self) -> bool {
            true
        }

        fn serve(&self, call: Arc<Call>, _state: &CallState) {
            std::thread::spawn(move || synthetic::run(&call, Instant::now(), LONGEST));
        }

        fn microphone(&self) -> Option<Open> {
            Some(microphone::made_up())
        }
    }
}
