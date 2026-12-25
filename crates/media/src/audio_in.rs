//! Jitter buffer for audio.
//!
//! The playout delay is measured, not configured: it is the delay within which
//! 99% of the frames that arrive at all have arrived, counting repeated copies.
//! More loss makes more frames arrive as copies, so the delay grows by itself
//! as far as the copies are worth it. The measurement covers five seconds,
//! which also follows two sound cards whose clocks run at different speeds.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use crate::{
    packet::Audio,
    time::{AUDIO_FRAME, MS, Micros, quantile},
};

/// Frames ahead of playout that are kept: two seconds.
const MAX_AHEAD: u32 = 100;
/// Frames of delay history: five seconds.
const HISTORY: usize = 250;
const ON_TIME: f64 = 0.99;
/// The delay is at most this much longer than any in the latest frames.
const LATEST: usize = 75;
const LATEST_MARGIN: Micros = 60 * MS;
/// Delay on top of the measured one, as the measurement is a guess at first.
const MARGIN: Micros = 5 * MS;
const START_MARGIN: Micros = 20 * MS;
/// Excess delay that is played off faster, and that is cut out.
const SPEED_UP: Micros = 15 * MS;
const DROP: Micros = 60 * MS;
const JUMP: Micros = 300 * MS;
/// Lowest number of frames between two cuts.
const DROP_GAP: u32 = 5;

/// What to play for the next 20 ms.
#[derive(Debug, Clone, PartialEq)]
pub enum AudioPlayout {
    /// Decode and play this frame.
    Frame {
        /// The encoded frame, empty if the peer sent silence.
        data: Vec<u8>,
        /// Suggested speed, between 0.95 and 1.1. A player that can change the
        /// speed without changing the pitch should follow it and then simply
        /// ask for the next frame earlier or later. Ignoring it is allowed:
        /// larger deviations are corrected by dropping or inserting a frame.
        speed: f32,
    },
    /// Nothing to play: let the decoder conceal the gap.
    Conceal,
    /// The peer has not sent any audio yet: play silence.
    Idle,
}

/// Counters for the statistics.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct AudioCounters {
    pub played: u64,
    /// Played frames that arrived only as a copy.
    pub recovered: u64,
    pub concealed: u64,
    pub dropped: u64,
    pub late: u64,
}

#[derive(Debug)]
struct Buffered {
    data: Vec<u8>,
    capture: Micros,
    copy: bool,
}

#[derive(Debug, Default)]
pub(crate) struct AudioReceiver {
    buffer: BTreeMap<u32, Buffered>,
    /// The next frame to play.
    next: Option<u32>,
    /// Frames that have arrived, to tell a copy from news.
    seen: BTreeSet<u32>,
    /// Arrival time minus nominal time of the latest frames.
    delays: VecDeque<Micros>,
    /// 20 ms pauses played while nothing was there. Missing frames that turn up
    /// as lost afterwards have already been waited for.
    waited: u32,
    since_drop: u32,
    /// Delay requested for the sake of the video.
    extra: Micros,
    offset: Option<Micros>,
    pub counters: AudioCounters,
}

fn nominal(frame: u32) -> Micros {
    Micros::from(frame) * AUDIO_FRAME
}

impl AudioReceiver {
    pub fn insert(&mut self, now: Micros, audio: &Audio<'_>) {
        let capture = Micros::from(audio.capture_ms) * MS;
        self.insert_frame(now, audio.frame, capture, audio.data, false);
        for &(back, data) in &audio.copies {
            let back = u32::from(back);
            let capture = capture - nominal(back);
            self.insert_frame(now, audio.frame.saturating_sub(back), capture, data, true);
        }
    }

    fn insert_frame(&mut self, now: Micros, frame: u32, capture: Micros, data: &[u8], copy: bool) {
        let expected = self.next.or(self.buffer.keys().next().copied());
        if expected.is_some_and(|next| frame.abs_diff(next) > MAX_AHEAD) {
            if copy || expected.is_some_and(|next| frame < next) {
                return;
            }
            // A jump far ahead: start over from there.
            let counters = self.counters;
            *self = Self {
                counters,
                extra: self.extra,
                ..Self::default()
            };
        }
        if !self.seen.insert(frame) {
            return;
        }
        while self.seen.len() > 2 * MAX_AHEAD as usize {
            self.seen.pop_first();
        }
        if self.delays.len() >= HISTORY {
            self.delays.pop_front();
        }
        self.delays.push_back(now - nominal(frame));
        if self.next.is_some_and(|next| frame < next) {
            self.counters.late += 1;
            return;
        }
        let data = data.to_vec();
        self.buffer.insert(
            frame,
            Buffered {
                data,
                capture,
                copy,
            },
        );
    }

    /// Wanted delay of playout behind the nominal time of a frame.
    fn goal(&self) -> Micros {
        let mut delays: Vec<Micros> = self.delays.iter().copied().collect();
        let margin = if delays.len() < 50 {
            START_MARGIN
        } else {
            MARGIN
        };
        // A queue that has drained must not be remembered for five seconds.
        let latest = self.delays.iter().rev().take(LATEST).max().copied();
        let delay = quantile(&mut delays, ON_TIME)
            .unwrap_or(0)
            .min(latest.unwrap_or(0) + LATEST_MARGIN);
        delay + margin + self.extra
    }

    /// The frame to play now. Called whenever the sound card needs 20 ms more.
    pub fn poll(&mut self, now: Micros) -> AudioPlayout {
        let goal = self.goal();
        let mut next = match (self.next, self.buffer.first_key_value()) {
            (Some(next), _) => next,
            (None, Some((&first, _))) if now - nominal(first) >= goal - AUDIO_FRAME / 2 => first,
            _ => return AudioPlayout::Idle,
        };
        self.since_drop = self.since_drop.saturating_add(1);
        let mut excess = now - nominal(next) - goal;

        if excess > JUMP {
            // After a stall. One cut is better than a lasting delay.
            let last = self.buffer.last_key_value().map_or(next, |(&last, _)| last);
            while next < last && excess > 0 {
                next += 1;
                excess -= AUDIO_FRAME;
                self.counters.dropped += u64::from(self.buffer.contains_key(&(next - 1)));
            }
            self.waited = 0;
        }
        while !self.buffer.contains_key(&next) && self.buffer.range(next..).next().is_some() {
            // Lost. If there is delay to spare or its time was already spent
            // waiting, no pause is needed for it.
            if self.waited == 0 && excess <= SPEED_UP {
                break;
            }
            self.waited = self.waited.saturating_sub(1);
            excess -= AUDIO_FRAME;
            next += 1;
        }
        if excess > DROP && self.since_drop > DROP_GAP && self.buffer.len() > 1 {
            self.buffer.remove(&next);
            next += 1;
            excess -= AUDIO_FRAME;
            self.since_drop = 0;
            self.counters.dropped += 1;
        }
        self.discard_before(next);
        self.next = Some(next);

        if excess < -MARGIN - AUDIO_FRAME / 2 && self.counters.played > 0 {
            // The delay is too short: insert a pause.
            self.counters.concealed += 1;
            return AudioPlayout::Conceal;
        }
        let Some(frame) = self.buffer.remove(&next) else {
            self.counters.concealed += 1;
            if self.buffer.is_empty() {
                self.waited = self.waited.saturating_add(1);
            } else {
                self.next = Some(next.saturating_add(1));
            }
            return AudioPlayout::Conceal;
        };
        self.waited = 0;
        self.next = Some(next.saturating_add(1));
        self.counters.played += 1;
        self.counters.recovered += u64::from(frame.copy);
        self.offset = Some(now - frame.capture);
        let speed = if excess > SPEED_UP {
            1.1
        } else if excess < -MARGIN {
            0.95
        } else {
            1.0
        };
        AudioPlayout::Frame {
            data: frame.data,
            speed,
        }
    }

    fn discard_before(&mut self, next: u32) {
        while (self.buffer.first_key_value()).is_some_and(|(&frame, _)| frame < next) {
            self.buffer.pop_first();
        }
    }

    /// Playout time minus capture time of the last frame, including the unknown
    /// difference of the clocks.
    pub fn offset(&self) -> Option<Micros> {
        self.offset
    }

    pub fn set_extra(&mut self, extra: Micros) {
        self.extra = extra;
    }

    pub fn extra(&self) -> Micros {
        self.extra
    }

    /// Spread between the fastest and nearly the slowest arrival.
    pub fn jitter(&self) -> Micros {
        let mut delays: Vec<Micros> = self.delays.iter().copied().collect();
        let least = delays.iter().min().copied().unwrap_or(0);
        quantile(&mut delays, 0.95).map_or(0, |most| most - least)
    }

    /// Time a frame waits in the buffer, on top of the fastest arrival.
    pub fn delay(&self) -> Micros {
        let least = self.delays.iter().min().copied().unwrap_or(0);
        (self.goal() - least).max(0)
    }
}

#[cfg(test)]
mod tests {
    use proptest::{collection::vec, prelude::*};

    use super::*;

    fn packet(frame: u32, data: &[u8]) -> Audio<'_> {
        Audio {
            frame,
            capture_ms: frame.wrapping_mul(20),
            data,
            copies: Vec::new(),
        }
    }

    /// Plays `count` frames whose arrival and playout times come from functions
    /// of the frame number. Returns frames played and pauses.
    fn play(
        count: u32,
        arrival: impl Fn(u32) -> Option<Micros>,
        period: Micros,
    ) -> (AudioReceiver, usize, usize) {
        let mut receiver = AudioReceiver::default();
        let mut arrivals: Vec<(Micros, u32)> =
            (0..count).filter_map(|n| Some((arrival(n)?, n))).collect();
        arrivals.sort_unstable();
        let mut arrivals = arrivals.into_iter().peekable();
        let (mut frames, mut pauses) = (0, 0);
        let mut now = 0;
        while now < nominal(count) {
            while let Some((at, frame)) = arrivals.next_if(|(at, _)| *at <= now) {
                receiver.insert(at, &packet(frame, &[1]));
            }
            let mut step = period;
            match receiver.poll(now) {
                AudioPlayout::Frame { speed, .. } => {
                    frames += 1;
                    #[expect(clippy::cast_possible_truncation, reason = "about 20 ms")]
                    let stretched = (crate::time::seconds(period) * 1e6 / f64::from(speed)) as i64;
                    step = stretched;
                }
                AudioPlayout::Conceal => pauses += 1,
                AudioPlayout::Idle => {}
            }
            now += step;
        }
        (receiver, frames, pauses)
    }

    #[test]
    fn steady_audio_plays_without_pauses() {
        let (receiver, frames, pauses) = play(500, |n| Some(nominal(n) + 40 * MS), AUDIO_FRAME);
        assert!(frames >= 494, "{frames}");
        assert_eq!(pauses, 0);
        assert!(receiver.delay() <= 10 * MS);
    }

    #[test]
    fn jitter_is_absorbed() {
        let jitter = |n: u32| Micros::from(n * 7919 % 61) * MS;
        let (receiver, frames, pauses) = play(
            1500,
            |n| Some(nominal(n) + 40 * MS + jitter(n)),
            AUDIO_FRAME,
        );
        assert!(frames >= 1470, "{frames}");
        assert!(pauses <= 15, "{pauses}");
        assert!(receiver.delay() < 80 * MS);
    }

    #[test]
    fn sound_cards_may_run_at_different_speeds() {
        // 500 ppm apart, far more than real devices, for five minutes: 150 ms.
        for period in [AUDIO_FRAME - 10, AUDIO_FRAME + 10] {
            let (receiver, frames, pauses) = play(15_000, |n| Some(nominal(n) + 40 * MS), period);
            assert!(frames >= 14_970, "{frames}");
            assert!(pauses <= 15, "{pauses}");
            assert!(receiver.delay() < 20 * MS, "{}", receiver.delay());
        }
    }

    #[test]
    fn a_stall_is_followed_by_a_return_to_a_short_delay() {
        // Nothing arrives between 4 s and 5 s, then everything at once.
        let arrival = |n| {
            let at = nominal(n) + 40 * MS;
            let stalled = (4000 * MS..5000 * MS).contains(&at);
            Some(if stalled { 5000 * MS } else { at })
        };
        let (receiver, _, pauses) = play(1000, arrival, AUDIO_FRAME);
        assert!(pauses <= 55, "{pauses}");
        assert!(receiver.delay() < 30 * MS, "{}", receiver.delay());
    }

    proptest! {
        #[test]
        fn hostile_numbers_neither_panic_nor_pile_up(
            packets in vec((any::<u32>(), 0u32..200, any::<u32>(), any::<bool>()), 1..500),
        ) {
            let mut receiver = AudioReceiver::default();
            for (i, (far, near, capture_ms, jump)) in (0..).zip(packets) {
                let frame = if jump { far } else { near };
                let copies = if frame > 5 { vec![(5u8, &[0u8][..])] } else { vec![] };
                let audio = Audio { frame, capture_ms, data: &[1], copies };
                receiver.insert(i * 7 * MS, &audio);
                let _ = receiver.poll(i * 7 * MS);
                prop_assert!(receiver.buffer.len() <= 2 * MAX_AHEAD as usize + 2);
                prop_assert!(receiver.seen.len() <= 2 * MAX_AHEAD as usize);
                prop_assert!(receiver.delays.len() <= HISTORY);
            }
        }
    }
}
