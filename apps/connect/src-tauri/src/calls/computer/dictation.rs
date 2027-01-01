//! The microphone of a computer for a voice message: the one that the user has chosen for
//! calls, without the noise of the room.

use std::{
    sync::Arc,
    thread::sleep,
    time::{Duration, Instant},
};

use connect_windows::{DeviceError, set_low_latency_thread};

use super::{
    echo::Cleaner,
    hardware::{Hardware, Recorder, SAMPLES},
};
use crate::voice::microphone::{Microphone, Problem};

/// While a headset is being connected, Windows may change its mind more than once.
const PATIENCE: Duration = Duration::from_secs(3);
const PAUSE: Duration = Duration::from_millis(50);

pub(super) struct Dictation {
    hardware: Arc<dyn Hardware>,
    wanted: Option<String>,
    recorder: Box<dyn Recorder>,
    cleaner: Cleaner,
}

impl Dictation {
    /// Has to be called on the thread that records.
    pub(super) fn open(
        hardware: Arc<dyn Hardware>,
        wanted: Option<String>,
    ) -> Result<Self, Problem> {
        set_low_latency_thread(true);
        Ok(Self {
            recorder: open(&*hardware, wanted.as_deref())?,
            hardware,
            wanted,
            cleaner: Cleaner::new(),
        })
    }
}

fn open(hardware: &dyn Hardware, wanted: Option<&str>) -> Result<Box<dyn Recorder>, Problem> {
    let start = Instant::now();
    loop {
        let recorder = match hardware.microphone(wanted) {
            // The chosen headset is not plugged in.
            Err(DeviceError::Missing) if wanted.is_some() => hardware.microphone(None),
            result => result,
        };
        match recorder {
            Err(DeviceError::Changed) if start.elapsed() < PATIENCE => sleep(PAUSE),
            result => return result.map_err(problem),
        }
    }
}

fn problem(error: DeviceError) -> Problem {
    match error {
        DeviceError::Missing => Problem::Missing,
        DeviceError::Busy => Problem::Busy,
        DeviceError::Denied => Problem::Denied,
        error => {
            eprintln!("voice: the microphone does not work: {error}");
            Problem::Failed
        }
    }
}

impl Microphone for Dictation {
    fn read(&mut self, samples: &mut [i16; SAMPLES]) -> Result<(), Problem> {
        while let Err(error) = self.recorder.read(samples) {
            if error != DeviceError::Changed {
                return Err(problem(error));
            }
            // The user has plugged in a headset and goes on speaking.
            self.recorder = open(&*self.hardware, self.wanted.as_deref())?;
        }
        self.cleaner.clean(samples);
        Ok(())
    }
}
