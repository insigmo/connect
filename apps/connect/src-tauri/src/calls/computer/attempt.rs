//! Work with a device, on a thread that can be left behind.
//!
//! Windows has no limit for the time that it takes to open a device or to answer
//! afterwards: a microphone was seen to need 20 s and the first picture of a camera 28 s.
//! Nothing can interrupt that. So the call only watches the thread that waits, and goes on
//! without it if need be. Whoever is left behind lets go of the device as soon as Windows
//! answers.

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{Receiver, RecvTimeoutError, channel},
    },
    thread,
    time::{Duration, Instant},
};

use connect_windows::DeviceError;

struct State {
    begun: Instant,
    /// When the device has last given or taken something, in milliseconds since then.
    answered: AtomicU64,
    works: AtomicBool,
    is_left: AtomicBool,
}

/// The side of the thread that uses the device.
pub(super) struct Turn(Arc<State>);

impl Turn {
    /// The device has given or taken something. `false` if nobody waits for that any more:
    /// then the thread must not touch the call again.
    #[must_use]
    pub(super) fn goes_on(&self) -> bool {
        let now = u64::try_from(self.0.begun.elapsed().as_millis()).unwrap_or(u64::MAX);
        self.0.answered.store(now, Ordering::Relaxed);
        self.0.works.store(true, Ordering::Relaxed);
        !self.0.is_left.load(Ordering::Relaxed)
    }
}

/// The side of the call. Dropping it leaves the thread behind.
pub(super) struct Attempt {
    state: Arc<State>,
    end: Receiver<DeviceError>,
}

impl Attempt {
    /// `work` opens the device, uses it, and returns why it has stopped.
    pub(super) fn begin(
        name: &str,
        work: impl FnOnce(&Turn) -> DeviceError + Send + 'static,
    ) -> Self {
        let state = Arc::new(State {
            begun: Instant::now(),
            answered: AtomicU64::new(0),
            works: AtomicBool::new(false),
            is_left: AtomicBool::new(false),
        });
        let turn = Turn(state.clone());
        let (ended, end) = channel();
        // Without a thread nobody is left who could send, which counts as a failure.
        let _ = thread::Builder::new().name(name.into()).spawn(move || {
            let problem = work(&turn);
            // The device is released by now.
            let _ = ended.send(problem);
        });
        Self { state, end }
    }

    /// Why it has ended, if it does so within the time.
    pub(super) fn wait(&self, limit: Duration) -> Option<DeviceError> {
        match self.end.recv_timeout(limit) {
            Ok(problem) => Some(problem),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => Some(DeviceError::Failed(0)),
        }
    }

    /// Whether the device has answered at least once.
    pub(super) fn works(&self) -> bool {
        self.state.works.load(Ordering::Relaxed)
    }

    /// How long the device has not answered.
    pub(super) fn silence(&self) -> Duration {
        let answered = Duration::from_millis(self.state.answered.load(Ordering::Relaxed));
        self.state.begun.elapsed().saturating_sub(answered)
    }
}

impl Drop for Attempt {
    fn drop(&mut self) {
        self.state.is_left.store(true, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MOMENT: Duration = Duration::from_millis(50);
    const LONG: Duration = Duration::from_secs(10);

    #[test]
    fn the_end_of_the_work_is_told() {
        let attempt = Attempt::begin("test", |turn| {
            assert!(turn.goes_on());
            DeviceError::Busy
        });
        assert_eq!(attempt.wait(LONG), Some(DeviceError::Busy));
        assert!(attempt.works());
        let attempt = Attempt::begin("test", |_| panic!("on purpose"));
        assert_eq!(attempt.wait(LONG), Some(DeviceError::Failed(0)));
    }

    #[test]
    fn whoever_hangs_is_left_behind_and_learns_it() {
        let (answer, windows) = channel::<()>();
        let (told, went_on) = channel();
        let attempt = Attempt::begin("test", move |turn| {
            let _ = windows.recv();
            let _ = told.send(turn.goes_on());
            DeviceError::Changed
        });
        assert_eq!(attempt.wait(MOMENT), None);
        assert!(!attempt.works() && attempt.silence() >= MOMENT / 2);
        drop(attempt);
        answer.send(()).unwrap();
        assert_eq!(went_on.recv_timeout(LONG), Ok(false));
    }
}
