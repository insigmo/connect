//! What is heard in a call, kept while the owner records it: both sides in one voice
//! message.
//!
//! The devices of a call give it every 20 ms that they send and play. Nothing is kept
//! unless [`Tape::start`] was called, and that happens only after the messenger has told
//! the other side.

use std::{
    collections::VecDeque,
    mem,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{SystemTime, UNIX_EPOCH},
};

use crate::voice::{FRAME, Take};

/// A longer recording is cut into voice messages of this length, in milliseconds, so
/// that each of them can be played.
const PART: u64 = 30 * 60 * 1000;
/// One side may be so many frames behind before the other goes on without it: a device
/// that does not work must not hold up the recording.
const MOST_BEHIND: usize = 10;

type Frame = [i16; FRAME];

/// A finished voice message.
#[derive(Debug)]
pub(crate) struct Part {
    pub(crate) name: String,
    pub(crate) content: Vec<u8>,
}

/// Shared by the devices of a call and the app.
#[derive(Clone, Default)]
pub(crate) struct Tape(Arc<Mutex<Option<Reel>>>);

struct Reel {
    take: Take,
    began: SystemTime,
    /// What has no counterpart of the other side yet.
    own: VecDeque<Frame>,
    peer: VecDeque<Frame>,
    parts: Vec<Part>,
    part: u64,
}

impl Tape {
    fn reel(&self) -> MutexGuard<'_, Option<Reel>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Does nothing while it already runs.
    pub(crate) fn start(&self) {
        self.start_with(PART);
    }

    fn start_with(&self, part: u64) {
        let mut reel = self.reel();
        if reel.is_none() {
            // There is no take only if there is no memory for it.
            *reel = Take::new().map(|take| Reel {
                take,
                began: SystemTime::now(),
                own: VecDeque::new(),
                peer: VecDeque::new(),
                parts: Vec::new(),
                part,
            });
        }
    }

    /// What the owner sends: 20 ms, silence while the microphone is off.
    pub(crate) fn own(&self, samples: &[i16]) {
        self.add(samples, |reel| &mut reel.own);
    }

    /// What the owner hears: 20 ms.
    pub(crate) fn peer(&self, samples: &[i16]) {
        self.add(samples, |reel| &mut reel.peer);
    }

    fn add(&self, samples: &[i16], side: fn(&mut Reel) -> &mut VecDeque<Frame>) {
        if let Some(reel) = &mut *self.reel()
            && let Ok(frame) = Frame::try_from(samples)
        {
            side(reel).push_back(frame);
            reel.mix(MOST_BEHIND);
        }
    }

    /// Ends the recording. Empty if there was none, or nothing was heard.
    pub(crate) fn stop(&self) -> Vec<Part> {
        let Some(mut reel) = self.reel().take() else {
            return Vec::new();
        };
        reel.mix(0);
        if reel.take.millis() > 0 {
            reel.parts.push(Part {
                name: name(reel.began),
                content: reel.take.finish(),
            });
        }
        reel.parts
    }
}

impl Reel {
    /// Puts both sides together as far as both are there, and further if one of them
    /// is more than `most_behind` frames behind.
    fn mix(&mut self, most_behind: usize) {
        while (!self.own.is_empty() && !self.peer.is_empty())
            || self.own.len().max(self.peer.len()) > most_behind
        {
            let mut sound = self.own.pop_front().unwrap_or([0; FRAME]);
            let other = self.peer.pop_front().unwrap_or([0; FRAME]);
            for (sample, other) in sound.iter_mut().zip(other) {
                *sample = sample.saturating_add(other);
            }
            self.take.add(&sound);
            if self.take.millis() >= self.part {
                self.cut();
            }
        }
    }

    /// Finishes this voice message and begins the next one.
    fn cut(&mut self) {
        let Some(next) = Take::new() else {
            return;
        };
        let take = mem::replace(&mut self.take, next);
        let began = mem::replace(&mut self.began, SystemTime::now());
        self.parts.push(Part {
            name: name(began),
            content: take.finish(),
        });
    }
}

/// The name of a voice message that began at this time, which is written in UTC.
fn name(began: SystemTime) -> String {
    let seconds = began
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    let (days, rest) = (seconds / 86_400, seconds % 86_400);
    // The calendar by Howard Hinnant, "chrono-Compatible Low-Level Date Algorithms".
    // It counts from 1 March of the year 0, in eras of 400 years.
    let days = days + 719_468;
    let (era, day) = (days / 146_097, days % 146_097);
    let year = (day - day / 1_460 + day / 36_524 - day / 146_096) / 365;
    let day = day - (365 * year + year / 4 - year / 100);
    let from_march = (5 * day + 2) / 153;
    let day = day - (153 * from_march + 2) / 5 + 1;
    let month = if from_march < 10 {
        from_march + 3
    } else {
        from_march - 9
    };
    let year = year + era * 400 + u64::from(month <= 2);
    let (hour, minute, second) = (rest / 3_600, rest / 60 % 60, rest % 60);
    format!("voice-{year:04}{month:02}{day:02}-{hour:02}{minute:02}{second:02}.ogg")
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::voice;

    fn millis(part: &Part) -> u64 {
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(file.path(), &part.content).unwrap();
        let shown = serde_json::to_value(voice::look(file.path()).unwrap()).unwrap();
        shown["millis"].as_u64().unwrap()
    }

    #[test]
    fn keeps_nothing_until_it_is_started() {
        let tape = Tape::default();
        tape.own(&[1; FRAME]);
        assert!(tape.stop().is_empty());
        tape.start();
        assert!(tape.stop().is_empty(), "nothing was heard");
    }

    #[test]
    fn both_sides_make_one_voice_message() {
        let tape = Tape::default();
        tape.start();
        for _ in 0..50 {
            tape.own(&[1_000; FRAME]);
            tape.peer(&[-2_000; FRAME]);
        }
        // Not 20 ms of sound.
        tape.own(&[1; 7]);
        let parts = tape.stop();
        assert_eq!(parts.len(), 1);
        assert!(voice::is_voice_name(&parts[0].name), "{}", parts[0].name);
        assert_eq!(millis(&parts[0]), 1_000);
        assert!(tape.stop().is_empty());
    }

    #[test]
    fn one_side_alone_goes_on() {
        let tape = Tape::default();
        tape.start();
        for _ in 0..50 {
            tape.own(&[1_000; FRAME]);
        }
        assert_eq!(millis(&tape.stop()[0]), 1_000);
    }

    #[test]
    fn a_long_recording_is_cut_into_parts() {
        let tape = Tape::default();
        tape.start_with(1_000);
        for _ in 0..125 {
            tape.own(&[1_000; FRAME]);
            tape.peer(&[1_000; FRAME]);
        }
        let parts = tape.stop();
        let lengths: Vec<_> = parts.iter().map(millis).collect();
        assert_eq!(lengths, [1_000, 1_000, 500]);
    }

    #[test]
    fn names_say_when() {
        let at = |seconds| name(UNIX_EPOCH + Duration::from_secs(seconds));
        assert_eq!(at(0), "voice-19700101-000000.ogg");
        assert_eq!(at(951_782_400), "voice-20000229-000000.ogg");
        assert_eq!(at(1_700_000_000), "voice-20231114-221320.ogg");
    }
}
