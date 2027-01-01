//! Where the sound of a voice message comes from. Every system opens its microphone in its
//! own way; the recording is the same.

use std::sync::Arc;

use super::FRAME;
use crate::error::{Code, Failure};

/// A microphone that records until this is dropped. It stays on the thread that opened it.
pub(crate) trait Microphone {
    /// Waits for the next 20 ms of 48 kHz.
    fn read(&mut self, samples: &mut [i16; FRAME]) -> Result<(), Problem>;
}

/// Opens the microphone. It may take long, so it has a thread of its own.
pub(crate) type Open = Arc<dyn Fn() -> Result<Box<dyn Microphone>, Problem> + Send + Sync>;

/// Why nothing can be recorded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code, reason = "no system has all of these problems")]
pub(crate) enum Problem {
    Missing,
    Busy,
    /// The system or the user does not let the app record.
    Denied,
    /// The user has just allowed it. Meanwhile the finger has left the button.
    Allowed,
    Failed,
}

impl From<Problem> for Code {
    fn from(problem: Problem) -> Self {
        match problem {
            Problem::Missing => Self::NoMicrophone,
            Problem::Busy => Self::MicrophoneBusy,
            Problem::Denied => Self::MicrophoneDenied,
            Problem::Allowed => Self::MicrophoneAllowed,
            Problem::Failed => Self::Failure(Failure::Internal),
        }
    }
}

/// A tone in place of a microphone, for tests and for development on a computer whose own
/// one must stay off.
#[cfg(any(test, feature = "imitated-calls"))]
pub(crate) fn made_up() -> Open {
    Arc::new(|| {
        Ok(Box::new(Tone {
            at: 0,
            next: std::time::Instant::now(),
        }))
    })
}

#[cfg(any(test, feature = "imitated-calls"))]
struct Tone {
    at: u32,
    next: std::time::Instant,
}

#[cfg(any(test, feature = "imitated-calls"))]
impl Microphone for Tone {
    /// Syllables of half a second, each louder than the one before.
    fn read(&mut self, samples: &mut [i16; FRAME]) -> Result<(), Problem> {
        self.next += std::time::Duration::from_millis(20);
        std::thread::sleep(
            self.next
                .saturating_duration_since(std::time::Instant::now()),
        );
        for sample in samples {
            let time = f64::from(self.at) / 48_000.0;
            let syllable = self.at / 24_000 % 4;
            let shape = (time.fract() * 2.0).fract() * std::f64::consts::PI;
            let wave = (time * 220.0 * std::f64::consts::TAU).sin() * shape.sin();
            #[allow(clippy::cast_possible_truncation, reason = "far below the limit")]
            let value = (wave * 2_500.0 * f64::from(syllable + 1)) as i16;
            *sample = value;
            self.at = self.at.wrapping_add(1);
        }
        Ok(())
    }
}
