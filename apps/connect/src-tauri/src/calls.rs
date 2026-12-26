//! Camera, microphone, codecs and screen of a call.
//!
//! The messenger agrees on a call and runs its media. Something has to serve them,
//! and that differs from system to system: [`Devices`] is the place for it. As long
//! as a system has none, [`system`] says so, the app tells callers that it cannot
//! make calls, and the interface tells the user.

use std::sync::Arc;

use connect_messenger::{CallState, CallSupport, call::Call};

/// The devices of one system.
pub(crate) trait Devices: Send + Sync {
    /// What a call may use.
    fn support(&self) -> CallSupport;

    /// Whether sound and pictures are only imitated, which the user has to know.
    fn are_imitated(&self) -> bool {
        false
    }

    /// Serves an active call until [`Call::end_reason`] has a value. Returns at once.
    /// It is asked once for each call.
    fn serve(&self, call: Arc<Call>, state: &CallState);

    /// The call, its microphone or its camera has changed.
    fn changed(&self, _state: &CallState) {}
}

/// The devices of this system, or nothing while the app cannot use them.
#[cfg(not(feature = "imitated-calls"))]
pub(crate) fn system() -> Option<Arc<dyn Devices>> {
    None
}

/// Development builds can imitate the devices, to try everything around them.
#[cfg(feature = "imitated-calls")]
pub(crate) fn system() -> Option<Arc<dyn Devices>> {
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
