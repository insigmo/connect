//! A made-up camera, microphone and loudspeaker, for tests and for development on a
//! computer whose own ones must stay off. Codecs, network and window are the real ones.

use std::{
    collections::{HashSet, VecDeque},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    thread::sleep,
    time::{Duration, Instant},
};

use connect_windows::{DeviceError, DeviceName, Graphics, camera::Shot, picture::test_picture};

use super::hardware::{
    Area, Display, Ear, Hardware, Kind, Pictures, Player, Recorder, SAMPLES, WindowDisplay,
};

/// What the made-up devices do, and what has become of them.
#[derive(Debug, Default)]
pub(super) struct State {
    /// These do not work at the moment.
    pub(super) broken: Vec<(Kind, DeviceError)>,
    /// Windows does not answer if one of these is opened.
    pub(super) hanging: Vec<Kind>,
    /// The microphone hears the loudspeaker instead of the tone.
    pub(super) room: Option<Room>,
    /// Devices in use now.
    pub(super) in_use: Vec<Kind>,
    /// How often each was opened, and with which choice.
    pub(super) opened: Vec<(Kind, Option<String>)>,
    /// When the pictures were taken, by their number.
    pub(super) taken: Vec<Instant>,
    /// When the loudspeaker got sound that is not silence, and how loud it was.
    pub(super) heard: Vec<(Instant, i16)>,
    /// The power of every 20 ms that the loudspeaker got.
    pub(super) powers: Vec<f64>,
}

/// Loudspeaker and microphone of a computer in the same room.
#[derive(Debug, Default)]
pub(super) struct Room {
    /// Another program plays something as well.
    pub(super) other: Option<Voice>,
    /// The person on this side does not speak, but this one does into the microphone.
    pub(super) own: Option<Voice>,
    /// Windows lets this program listen to the loudspeaker.
    pub(super) can_listen: bool,
    /// On the way through the air, and to whoever listens to the loudspeaker.
    pub(super) air: VecDeque<i16>,
    pub(super) played: VecDeque<i16>,
    /// The power of every 20 ms in the microphone.
    pub(super) recorded: Vec<f64>,
}

impl Room {
    fn play(&mut self, samples: &[i16; SAMPLES]) {
        let mut mixed = *samples;
        if let Some(other) = &mut self.other {
            for sample in &mut mixed {
                *sample = sample.saturating_add(other.next());
            }
        }
        if self.air.is_empty() {
            // The way takes 50 ms.
            self.air.resize(2_400, 0);
        }
        self.air.extend(mixed);
        self.played.extend(mixed);
    }

    fn record(&mut self, samples: &mut [i16; SAMPLES]) {
        for sample in samples.iter_mut() {
            *sample = self.air.pop_front().unwrap_or(0) / 3;
            if let Some(own) = &mut self.own {
                *sample = sample.saturating_add(own.next());
            }
        }
        self.recorded.push(power(samples));
    }
}

pub(super) fn power(samples: &[i16]) -> f64 {
    #[allow(clippy::cast_precision_loss, reason = "a few hundred")]
    let count = samples.len() as f64;
    let sum: f64 = samples.iter().map(|one| f64::from(*one).powi(2)).sum();
    sum / count
}

/// Noise in syllables, which a canceller takes for speech.
#[derive(Debug)]
pub(super) struct Voice {
    random: u32,
    low: f64,
    at: u32,
    /// Samples in a syllable. Two voices need different ones.
    syllable: u32,
    pub(super) loudness: f64,
}

impl Voice {
    #[cfg(test)]
    pub(super) fn new(random: u32, syllable: u32) -> Self {
        Self {
            random,
            low: 0.0,
            at: 0,
            syllable,
            loudness: 25_000.0,
        }
    }

    fn next(&mut self) -> i16 {
        self.random = self
            .random
            .wrapping_mul(1_664_525)
            .wrapping_add(1_013_904_223);
        let noise = f64::from(self.random >> 16) / 32_768.0 - 1.0;
        let phase = f64::from(self.at % self.syllable) / f64::from(self.syllable);
        let number = self.at / self.syllable;
        self.at = self.at.wrapping_add(1);
        let is_pause = number % 4 == 3;
        let loudness = (phase * std::f64::consts::PI).sin();
        self.low += (noise - self.low) * (0.05 + 0.05 * f64::from(number % 3));
        #[allow(clippy::cast_possible_truncation, reason = "far below the limit")]
        let sample = (self.low * loudness * self.loudness) as i16;
        if is_pause { 0 } else { sample }
    }
}

pub(super) type Shared = Arc<Mutex<State>>;

pub(super) fn lock(state: &Shared) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Remembers that a device is in use, as long as it exists.
struct Use(Kind, Shared);

impl Use {
    fn begin(kind: Kind, wanted: Option<&str>, state: &Shared) -> Result<Self, DeviceError> {
        while lock(state).hanging.contains(&kind) {
            sleep(SOUND);
        }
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

    fn name(&self) -> &'static str {
        "a test picture"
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
        let start = end.checked_sub(SOUND).unwrap_or(end);
        if let Some(room) = &mut lock(&self.used.1).room {
            room.record(samples);
            return Ok(start);
        }
        for sample in samples.iter_mut() {
            let time = f64::from(self.at) / 48_000.0;
            let is_on = self.at % 24_000 < 12_000;
            let wave = (time * 440.0 * std::f64::consts::TAU).sin();
            #[allow(clippy::cast_possible_truncation, reason = "far below the limit")]
            let value = (wave * LOUD) as i16;
            *sample = if is_on { value } else { 0 };
            self.at = self.at.wrapping_add(1);
        }
        Ok(start)
    }

    fn name(&self) -> &'static str {
        "a tone"
    }
}

/// Listens to the loudspeaker in a room.
struct AtTheWall(Shared);

impl Ear for AtTheWall {
    fn read(&mut self, samples: &mut Vec<i16>) -> Result<(), DeviceError> {
        sleep(SOUND / 2);
        if let Some(room) = &mut lock(&self.0).room {
            samples.extend(room.played.drain(..));
        }
        Ok(())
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
        let mut state = lock(&self.used.1);
        state.powers.push(power(samples));
        if let Some(room) = &mut state.room {
            room.play(samples);
        }
        Ok(DELAY)
    }

    fn id(&self) -> &'static str {
        "nowhere"
    }

    fn name(&self) -> &'static str {
        "nowhere"
    }

    fn is_silent(&self) -> bool {
        false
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

    fn playback(&self, _speaker: &str) -> Result<Box<dyn Ear>, DeviceError> {
        let can_listen = (lock(&self.state).room.as_ref()).is_some_and(|room| room.can_listen);
        if can_listen {
            Ok(Box::new(AtTheWall(self.state.clone())))
        } else {
            Err(DeviceError::Missing)
        }
    }

    fn display(&self, graphics: Option<&Graphics>) -> Box<dyn Display> {
        (self.display)(graphics)
    }
}
