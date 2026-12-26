//! Measures delays inside of a call. Not in a release.
//!
//! Sound: a short click is put into the call at one place, and the time until it
//! is heard at another place is the delay between them. Pictures: if the other
//! side sends back what it gets, a picture is recognised by its bytes.

use std::{
    collections::{HashMap, VecDeque},
    hash::{DefaultHasher, Hash, Hasher},
    time::{Duration, Instant},
};

const PAUSE: Duration = Duration::from_secs(2);
/// A click that was not heard by then is lost.
const LIMIT: Duration = Duration::from_millis(1500);
/// 5 ms of 3 kHz.
const CLICK: usize = 240;
const LOUD: i16 = 16_000;
/// Quieter than that is noise.
const LEAST: u16 = 1_200;
/// Louder than the noise before it by this factor.
const CONTRAST: u16 = 4;
const RATE: u32 = 48_000;
const REMEMBERED: usize = 600;

/// Where the click goes in, and where it is expected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum Way {
    /// No clicks.
    #[default]
    Off,
    /// Out of the loudspeaker and into the microphone of the same phone.
    Air,
    /// Into the encoder, to the other side, which sends it back, and out of the
    /// decoder.
    Network,
}

#[derive(Debug, Default)]
pub(super) struct Probe {
    way: Way,
    clicked: Option<Instant>,
    is_awaited: bool,
    noise: u16,
    /// From the click to when it was heard.
    pub(super) delays: Vec<Duration>,
    /// Loudest sample of each click that was heard.
    pub(super) peaks: Vec<u16>,
    /// Clicks that were never heard.
    pub(super) lost: u32,
    /// How long recorded sound took to get here.
    pub(super) recording: Duration,
    /// When the pictures sent last were captured, by their fingerprints.
    sent: HashMap<u64, Instant>,
    order: VecDeque<u64>,
}

fn peak(samples: &[i16]) -> u16 {
    let loudness = samples.iter().map(|sample| sample.unsigned_abs());
    loudness.max().unwrap_or(0)
}

fn fingerprint(frame: &[u8]) -> u64 {
    let mut hasher = DefaultHasher::new();
    frame.hash(&mut hasher);
    hasher.finish()
}

impl Probe {
    /// Begins to measure sound anew.
    pub(super) fn start(&mut self, way: Way) {
        *self = Self {
            way,
            sent: std::mem::take(&mut self.sent),
            order: std::mem::take(&mut self.order),
            ..Self::default()
        };
    }

    /// The microphone gave these samples, the first one at `captured`, which is
    /// `age` ago.
    pub(super) fn recorded(&mut self, samples: &mut [i16], captured: Instant, age: Duration) {
        self.recording = age;
        match self.way {
            Way::Off => {}
            Way::Air => self.listen(samples, captured),
            Way::Network => {
                // Nothing in the room may be mistaken for the click.
                samples.fill(0);
                self.click(samples, captured + age);
            }
        }
    }

    /// These samples go to the loudspeaker.
    pub(super) fn played(&mut self, samples: &mut [i16], now: Instant) {
        match self.way {
            Way::Off => {}
            Way::Air => {
                samples.fill(0);
                self.click(samples, now);
            }
            Way::Network => self.listen(samples, now),
        }
    }

    fn click(&mut self, samples: &mut [i16], now: Instant) {
        let is_early = |at: Instant| now.saturating_duration_since(at) < PAUSE;
        if self.clicked.is_some_and(is_early) {
            return;
        }
        self.lost += u32::from(self.is_awaited);
        self.clicked = Some(now);
        self.is_awaited = true;
        for (n, sample) in samples.iter_mut().take(CLICK).enumerate() {
            // One wave has 16 samples.
            *sample = if n % 16 < 8 { LOUD } else { -LOUD };
        }
    }

    fn listen(&mut self, samples: &[i16], first: Instant) {
        let loudest = peak(samples);
        let Some(clicked) = self.clicked.filter(|_| self.is_awaited) else {
            self.noise = loudest.max(self.noise / 2);
            return;
        };
        let threshold = LEAST.max(self.noise.saturating_mul(CONTRAST));
        let is_loud = |sample: &i16| sample.unsigned_abs() > threshold;
        let Some(place) = samples.iter().position(is_loud) else {
            return;
        };
        let place = u32::try_from(place).unwrap_or(0);
        let heard = first + Duration::from_secs(1) * place / RATE;
        if let Some(delay) = heard.checked_duration_since(clicked)
            && delay < LIMIT
        {
            self.delays.push(delay);
            self.peaks.push(loudest);
            self.is_awaited = false;
        }
    }

    pub(super) fn picture_sent(&mut self, frame: &[u8], captured: Instant) {
        let print = fingerprint(frame);
        if self.sent.insert(print, captured).is_none() {
            self.order.push_back(print);
        }
        if self.order.len() > REMEMBERED
            && let Some(oldest) = self.order.pop_front()
        {
            self.sent.remove(&oldest);
        }
    }

    /// Time since this picture was captured here, if it was.
    pub(super) fn picture_came_back(&self, frame: &[u8]) -> Option<Duration> {
        self.sent.get(&fingerprint(frame)).map(Instant::elapsed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BLOCK: Duration = Duration::from_millis(20);

    #[test]
    fn a_click_measures_the_delay() {
        let start = Instant::now();
        let mut probe = Probe::default();
        probe.start(Way::Network);
        let mut line = VecDeque::from(vec![vec![0_i16; 960]; 4]);
        for n in 0..500 {
            let now = start + BLOCK * n;
            let mut samples = vec![300; 960];
            probe.recorded(&mut samples, now, Duration::ZERO);
            line.push_back(samples);
            let mut heard = line.pop_front().unwrap();
            probe.played(&mut heard, now);
        }
        assert_eq!((probe.delays.len(), probe.lost), (5, 0));
        assert!(probe.delays.iter().all(|delay| *delay == BLOCK * 4));
        assert!(probe.peaks.iter().all(|peak| *peak == LOUD.unsigned_abs()));
    }

    #[test]
    fn noise_is_no_click_and_a_lost_one_is_counted() {
        let start = Instant::now();
        let mut probe = Probe::default();
        probe.start(Way::Air);
        for n in 0..250 {
            let now = start + BLOCK * n;
            probe.played(&mut [0; 960], now);
            probe.recorded(&mut [900; 960], now, Duration::ZERO);
        }
        assert_eq!((probe.delays.len(), probe.lost), (0, 2));
    }

    #[test]
    fn a_picture_is_recognised_and_old_ones_are_forgotten() {
        let mut probe = Probe::default();
        let at = Instant::now();
        for n in 0..=u32::try_from(REMEMBERED).unwrap() {
            probe.picture_sent(&n.to_be_bytes(), at);
        }
        assert!(probe.picture_came_back(&5_u32.to_be_bytes()).is_some());
        assert!(probe.picture_came_back(&0_u32.to_be_bytes()).is_none());
        assert_eq!(probe.sent.len(), REMEMBERED);
    }
}
