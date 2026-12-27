//! Camera, microphone, codecs and screen of a call.
//!
//! The messenger agrees on a call and runs its media. Something has to serve them,
//! and that differs from system to system: [`Devices`] is the place for it. As long
//! as a system has none, [`system`] says so, the app tells callers that it cannot
//! make calls, and the interface tells the user.

#[cfg(any(test, target_os = "android"))]
mod on_screen;
#[cfg(any(test, target_os = "android"))]
mod screen;

use std::sync::Arc;

use connect_messenger::{CallState, CallSupport, Messenger, call::Call};
use tauri::AppHandle;

#[cfg(test)]
pub(crate) use on_screen::ScreenDevices;
#[cfg(target_os = "android")]
pub(crate) use screen::Party;
#[cfg(all(target_os = "android", debug_assertions))]
pub(crate) use screen::trial::prepare as prepare_trials;
#[cfg(test)]
pub(crate) use screen::{Action, look, press};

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

    /// Serves an active call until [`Call::end_reason`] has a value. Returns at once.
    /// It is asked once for each call.
    fn serve(&self, call: Arc<Call>, state: &CallState);

    /// The call, its microphone or its camera has changed.
    fn changed(&self, _state: &CallState) {}
}

/// The devices of this system, or nothing while the app cannot use them.
#[cfg(not(any(feature = "imitated-calls", target_os = "android")))]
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

/// Development builds can imitate the devices, to try everything around them.
#[cfg(feature = "imitated-calls")]
pub(crate) fn system(_handle: &AppHandle) -> Option<Arc<dyn Devices>> {
    Some(Arc::new(imitated::Imitated))
}

#[cfg(all(feature = "imitated-calls", not(debug_assertions)))]
compile_error!("a release must not contain imitated calls");

#[cfg(any(test, feature = "imitated-calls"))]
pub(crate) mod imitated {
    use std::time::{Duration, Instant};

    use connect_messenger::call::synthetic;

    use super::{Arc, Call, CallState, CallSupport, Devices};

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
    }
}
