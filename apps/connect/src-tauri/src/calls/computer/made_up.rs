//! A made-up camera, microphone and loudspeaker, for tests and for development on a
//! computer whose own ones must stay off. Codecs, network and window are the real ones.

use std::{
    collections::HashSet,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    thread::sleep,
    time::{Duration, Instant},
};

use connect_windows::{DeviceError, DeviceName, Graphics, camera::Shot, picture::test_picture};

use super::hardware::{
    Area, Display, Hardware, Kind, Pictures, Player, Recorder, SAMPLES, WindowDisplay,
};

/// What the made-up devices do, and what has become of them.
#[derive(Debug, Default)]
pub(super) struct State {
    /// These do not work at the moment.
    pub(super) broken: Vec<(Kind, DeviceError)>,
    /// Devices in use now.
    pub(super) in_use: Vec<Kind>,
    /// How often each was opened, and with which choice.
    pub(super) opened: Vec<(Kind, Option<String>)>,
    /// When the pictures were taken, by their number.
    pub(super) taken: Vec<Instant>,
    /// When the loudspeaker got sound that is not silence, and how loud it was.
    pub(super) heard: Vec<(Instant, i16)>,
}

pub(super) type Shared = Arc<Mutex<State>>;

pub(super) fn lock(state: &Shared) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Remembers that a device is in use, as long as it exists.
struct Use(Kind, Shared);

impl Use {
    fn begin(kind: Kind, wanted: Option<&str>, state: &Shared) -> Result<Self, DeviceError> {
        let mut now = lock(state);
        now.opened.push((kind, wanted.map(Into::into)));
        now.check(kind)?;
        now.in_use.push(kind);
        Ok(Self(kind, state.clone()))
    }

    fn check(&self) -> Result<(), DeviceError> {
        lock(&self.1).check(self.0)
    }
}

impl Drop for Use {
    fn drop(&mut self) {
        let mut now = lock(&self.1);
        let index = now.in_use.iter().position(|kind| *kind == self.0);
        if let Some(index) = index {
            now.in_use.swap_remove(index);
        }
    }
}

impl State {
    fn check(&self, kind: Kind) -> Result<(), DeviceError> {
        let broken = self.broken.iter().find(|(broken, _)| *broken == kind);
        broken.map_or(Ok(()), |(_, error)| Err(*error))
    }
}

/// Something that happens at regular times.
struct Pace {
    next: Instant,
    pause: Duration,
}

impl Pace {
    fn new(pause: Duration) -> Self {
        Self {
            next: Instant::now(),
            pause,
        }
    }

    /// Waits for the next time and returns it.
    fn wait(&mut self) -> Instant {
        self.next += self.pause;
        sleep(self.next.saturating_duration_since(Instant::now()));
        self.next
    }
}

const SOUND: Duration = Duration::from_millis(20);

struct TestPictures {
    lines: usize,
    rate: u32,
    pace: Pace,
    used: Use,
}

impl Pictures for TestPictures {
    fn next(&mut self) -> Result<Shot, DeviceError> {
        let captured = self.pace.wait();
        self.used.check()?;
        let number = {
            let mut state = lock(&self.used.1);
            state.taken.push(captured);
            state.taken.len() - 1
        };
        let number = u32::try_from(number).unwrap_or(u32::MAX);
        let picture = test_picture(self.lines * 16 / 9, self.lines, number);
        Ok(Shot {
            picture: Arc::new(picture),
            captured,
        })
    }

    fn rate(&self) -> u32 {
        self.rate
    }
}

/// Loudness of the tone.
pub(super) const LOUD: f64 = 6_000.0;

/// A tone that comes and goes, so that nobody takes it for noise.
struct Tone {
    at: u32,
    pace: Pace,
    used: Use,
}

impl Recorder for Tone {
    fn read(&mut self, samples: &mut [i16; SAMPLES]) -> Result<Instant, DeviceError> {
        let end = self.pace.wait();
        self.used.check()?;
        for sample in samples.iter_mut() {
            let time = f64::from(self.at) / 48_000.0;
            let is_on = self.at % 24_000 < 12_000;
            let wave = (time * 440.0 * std::f64::consts::TAU).sin();
            #[allow(clippy::cast_possible_truncation, reason = "far below the limit")]
            let value = (wave * LOUD) as i16;
            *sample = if is_on { value } else { 0 };
            self.at = self.at.wrapping_add(1);
        }
        Ok(end.checked_sub(SOUND).unwrap_or(end))
    }
}

/// Nobody hears it.
struct Nowhere {
    pace: Pace,
    used: Use,
}

/// What an ordinary loudspeaker needs.
const DELAY: Duration = Duration::from_millis(30);

impl Player for Nowhere {
    fn wait(&mut self) -> Result<(), DeviceError> {
        self.pace.wait();
        self.used.check()
    }

    fn play(&mut self, samples: &[i16; SAMPLES]) -> Result<Duration, DeviceError> {
        let loudest = samples.iter().map(|sample| sample.saturating_abs()).max();
        let loudest = loudest.unwrap_or(0);
        if loudest > 1_000 {
            lock(&self.used.1).heard.push((Instant::now(), loudest));
        }
        Ok(DELAY)
    }
}

type MakeDisplay = Box<dyn Fn(Option<&Graphics>) -> Box<dyn Display> + Send + Sync>;

pub(super) struct MadeUp {
    pub(super) state: Shared,
    display: MakeDisplay,
    lines: usize,
    rate: u32,
}

impl MadeUp {
    /// The pictures of the call appear in the window.
    #[cfg_attr(not(feature = "test-devices"), allow(dead_code))]
    pub(super) fn in_window(area: Area) -> Self {
        let display = move |graphics: Option<&Graphics>| -> Box<dyn Display> {
            Box::new(WindowDisplay::new(area.clone(), graphics))
        };
        Self::new(1080, 60, display)
    }

    pub(super) fn new(
        lines: usize,
        rate: u32,
        display: impl Fn(Option<&Graphics>) -> Box<dyn Display> + Send + Sync + 'static,
    ) -> Self {
        Self {
            state: Shared::default(),
            display: Box::new(display),
            lines,
            rate,
        }
    }
}

impl Hardware for MadeUp {
    fn list(&self, kind: Kind) -> Vec<DeviceName> {
        let broken: HashSet<_> = lock(&self.state).broken.iter().map(|one| one.0).collect();
        if broken.contains(&kind) {
            return Vec::new();
        }
        let device = |number| DeviceName {
            id: format!("{kind:?} {number}"),
            name: format!("Test {number}"),
        };
        vec![device(1), device(2)]
    }

    fn camera(
        &self,
        wanted: Option<&str>,
        _lines: u32,
        _per_second: u32,
    ) -> Result<Box<dyn Pictures>, DeviceError> {
        Ok(Box::new(TestPictures {
            lines: self.lines,
            rate: self.rate,
            used: Use::begin(Kind::Camera, wanted, &self.state)?,
            pace: Pace::new(Duration::from_secs(1) / self.rate),
        }))
    }

    fn microphone(&self, wanted: Option<&str>) -> Result<Box<dyn Recorder>, DeviceError> {
        Ok(Box::new(Tone {
            at: 0,
            used: Use::begin(Kind::Microphone, wanted, &self.state)?,
            pace: Pace::new(SOUND),
        }))
    }

    fn speaker(&self, wanted: Option<&str>) -> Result<Box<dyn Player>, DeviceError> {
        Ok(Box::new(Nowhere {
            used: Use::begin(Kind::Speaker, wanted, &self.state)?,
            pace: Pace::new(SOUND),
        }))
    }

    fn display(&self, graphics: Option<&Graphics>) -> Box<dyn Display> {
        (self.display)(graphics)
    }
}
