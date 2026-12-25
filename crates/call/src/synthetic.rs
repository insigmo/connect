//! Imitated camera, microphone, codecs, loudspeaker and screen.
//!
//! The frames have the sizes and the timing that real encoders would produce for
//! the bitrate the call asks for, including keyframes, but contain no sound or
//! picture. Each one carries its number and the time of its capture, so that the
//! other side can tell what arrived, when, and whether it is undamaged. The
//! definitions are those of the simulation in `connect-media`, which makes the
//! results comparable.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    reason = "sizes, and microseconds of a measurement, are far below 2^52"
)]

use std::{
    collections::VecDeque,
    thread,
    time::{Duration, Instant},
};

use connect_media::{AudioPlayout, EncoderTarget, Event, PushError, VideoStep};

use crate::Call;

/// Microseconds since the start of a device.
pub type Micros = i64;

const MS: Micros = 1000;
const AUDIO_FRAME: Micros = 20 * MS;
const ENCODING: Micros = 8 * MS;
/// Keyframes are larger than the average frame by this factor.
const KEYFRAME_FACTOR: f64 = 6.0;
const FRAME_META: usize = 16;
/// Frames remembered for the report: more than an hour of a call.
const MAX_RECORDS: usize = 400_000;

/// A played audio frame.
#[derive(Debug, Clone, Copy)]
struct Heard {
    /// By the clock of the sender.
    captured: Micros,
    at: Micros,
}

/// A shown video frame.
#[derive(Debug, Clone, Copy)]
struct Shown {
    captured: Micros,
    at: Micros,
    height: u32,
    bytes: usize,
}

/// What one device played and showed. Made by [`run`].
#[derive(Debug, Default)]
pub struct Recording {
    heard: Vec<Heard>,
    shown: Vec<Shown>,
    /// Frames whose content was wrong, or that depend on one never handed out.
    pub damaged: u64,
    /// Frames sent, by kind.
    pub audio_sent: u64,
    /// Video frames sent, keyframes included.
    pub video_sent: u64,
    /// Keyframes sent.
    pub keyframes_sent: u64,
}

/// How well sound got through. Times in milliseconds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AudioReport {
    /// Share of the frames captured in the period that were played.
    pub delivered: f64,
    /// Longest time without new sound.
    pub longest_gap: f64,
    /// From microphone to loudspeaker, without devices and codec. Half of the
    /// frames had less.
    pub delay_p50: f64,
    /// 95% of the frames had less.
    pub delay_p95: f64,
}

/// How smooth video was. Times in milliseconds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VideoReport {
    /// Frames shown.
    pub frames: usize,
    /// Gaps longer than three average intervals and than the average plus
    /// 150 ms. Video that the call switched off counts as well.
    pub freezes: usize,
    /// Longest time without a new picture.
    pub longest_gap: f64,
    /// From camera to screen, without devices and codec.
    pub delay_p50: f64,
    /// 95% of the frames had less.
    pub delay_p95: f64,
    /// Share of the frames with 1080 lines.
    pub full_hd: f64,
    /// Most common number of lines.
    pub height: u32,
    /// Mean bitrate of the encoded frames, in Mbit/s.
    pub mbits: f64,
}

fn percentile(values: &mut [Micros], share: f64) -> f64 {
    values.sort_unstable();
    let index = (values.len().saturating_sub(1) as f64 * share) as usize;
    values
        .get(index)
        .map_or(f64::NAN, |value| *value as f64 / 1e3)
}

impl Recording {
    /// Sound captured in a period, given in the sender's time since its start.
    /// `offset` is the start of the sender minus the start of this device.
    #[must_use]
    pub fn audio(&self, from: Micros, to: Micros, offset: Micros) -> AudioReport {
        let heard: Vec<&Heard> = self
            .heard
            .iter()
            .filter(|heard| (from..to).contains(&heard.captured))
            .collect();
        let mut delays: Vec<Micros> = heard
            .iter()
            .map(|heard| heard.at - heard.captured - offset)
            .collect();
        let gap = heard
            .windows(2)
            .map(|pair| pair[1].at - pair[0].at - AUDIO_FRAME)
            .max();
        let expected = ((to - from) / AUDIO_FRAME).max(1);
        AudioReport {
            delivered: heard.len() as f64 / expected as f64,
            longest_gap: gap.map_or(f64::INFINITY, |gap| gap.max(0) as f64 / 1e3),
            delay_p50: percentile(&mut delays, 0.5),
            delay_p95: percentile(&mut delays, 0.95),
        }
    }

    /// Pictures shown in a period of this device's time. For `offset` see
    /// [`audio`](Self::audio).
    #[must_use]
    pub fn video(&self, from: Micros, to: Micros, offset: Micros) -> VideoReport {
        let shown: Vec<&Shown> = self
            .shown
            .iter()
            .filter(|shown| (from..to).contains(&shown.at))
            .collect();
        let mut times: Vec<Micros> = vec![from];
        times.extend(shown.iter().map(|shown| shown.at));
        times.push(to);
        let gaps: Vec<Micros> = times.windows(2).map(|pair| pair[1] - pair[0]).collect();
        let freezes = (0..gaps.len())
            .filter(|&i| {
                let before = &gaps[i.saturating_sub(30)..i];
                let mean = before.iter().sum::<Micros>() / before.len().max(1) as Micros;
                gaps[i] > (3 * mean).max(mean + 150 * MS)
            })
            .count();
        let mut delays: Vec<Micros> = shown
            .iter()
            .map(|shown| shown.at - shown.captured - offset)
            .collect();
        let mut heights: Vec<u32> = shown.iter().map(|shown| shown.height).collect();
        heights.sort_unstable();
        let height = heights
            .chunk_by(|a, b| a == b)
            .max_by_key(|same| same.len())
            .map_or(0, |same| same[0]);
        let full_hd = shown.iter().filter(|shown| shown.height >= 1080).count();
        let bytes: usize = shown.iter().map(|shown| shown.bytes).sum();
        VideoReport {
            frames: shown.len(),
            freezes,
            longest_gap: gaps.iter().max().map_or(0.0, |gap| *gap as f64 / 1e3),
            delay_p50: percentile(&mut delays, 0.5),
            delay_p95: percentile(&mut delays, 0.95),
            full_hd: full_hd as f64 / shown.len().max(1) as f64,
            height,
            mbits: bytes as f64 * 8.0 / (to - from).max(1) as f64,
        }
    }

    /// Time of the first sound and the first picture since the start.
    #[must_use]
    pub fn first(&self) -> (Option<Micros>, Option<Micros>) {
        (
            self.heard.first().map(|heard| heard.at),
            self.shown.first().map(|shown| shown.at),
        )
    }
}

struct Device<'a> {
    call: &'a Call,
    start: Instant,
    /// State of a small random number generator for frame sizes.
    random: u64,
    target: Option<EncoderTarget>,
    next_sound: Micros,
    next_play: Micros,
    next_picture: Micros,
    /// Ready at, captured at, keyframe, frame.
    encoding: VecDeque<(Micros, Micros, bool, Vec<u8>)>,
    keyframe: bool,
    encoded_step: Option<VideoStep>,
    video_number: u32,
    last_shown: Option<u32>,
    recording: Recording,
}

/// Imitates the devices of one side from `start` on, for `duration` or until the
/// call ends. Blocks the thread, which should do nothing else.
#[must_use]
pub fn run(call: &Call, start: Instant, duration: Duration) -> Recording {
    let mut device = Device {
        call,
        start,
        random: 0x9e37_79b9_7f4a_7c15,
        target: None,
        next_sound: 0,
        next_play: 7 * MS,
        next_picture: 0,
        encoding: VecDeque::new(),
        keyframe: false,
        encoded_step: None,
        video_number: 0,
        last_shown: None,
        recording: Recording::default(),
    };
    thread::sleep(start.saturating_duration_since(Instant::now()));
    while start.elapsed() < duration && call.end_reason().is_none() {
        device.events();
        device.capture();
        device.play();
        // The timer of the standard library is precise on every system.
        thread::sleep(Duration::from_millis(1));
    }
    device.recording
}

impl Device<'_> {
    fn now(&self) -> Micros {
        Micros::try_from(self.start.elapsed().as_micros()).unwrap_or(Micros::MAX)
    }

    fn instant(&self, at: Micros) -> Instant {
        self.start + Duration::from_micros(at.unsigned_abs())
    }

    /// From 0 to 1.
    fn random(&mut self) -> f64 {
        self.random ^= self.random << 13;
        self.random ^= self.random >> 7;
        self.random ^= self.random << 17;
        (self.random >> 11) as f64 / (1_u64 << 53) as f64
    }

    fn events(&mut self) {
        while let Some(event) = self.call.try_event() {
            match event {
                Event::Encoder(target) => self.target = Some(target),
                Event::KeyframeNeeded => self.keyframe = true,
                _ => {}
            }
        }
    }

    fn capture(&mut self) {
        // Late frames are made up for: a real microphone loses none.
        while self.now() >= self.next_sound {
            let captured = self.next_sound;
            self.next_sound += AUDIO_FRAME;
            let bitrate = self.target.map_or(24_000, |target| target.audio_bitrate);
            let mut frame = vec![0; (bitrate as usize / 400).max(8)];
            frame[..8].copy_from_slice(&captured.to_be_bytes());
            let sent = self.call.send_audio(self.instant(captured), &frame);
            self.recording.audio_sent += u64::from(sent.is_ok());
        }
        if self.now() >= self.next_picture {
            self.take_picture();
        }
        while (self.encoding.front()).is_some_and(|(ready, ..)| *ready <= self.now()) {
            let Some((_, captured, keyframe, frame)) = self.encoding.pop_front() else {
                break;
            };
            match (self.call).send_video(self.instant(captured), keyframe, &frame) {
                Ok(()) => {
                    self.recording.video_sent += 1;
                    self.recording.keyframes_sent += u64::from(keyframe);
                }
                Err(PushError::KeyframeNeeded) => self.keyframe = true,
                Err(_) => {}
            }
        }
    }

    fn take_picture(&mut self) {
        let video = self.target.and_then(|target| target.video);
        let rate = video.map_or(30, |video| video.step.frame_rate());
        let interval = (1e6 / f64::from(rate)).round() as Micros;
        let now = self.now();
        // A camera that was held up skips pictures instead of catching up.
        self.next_picture = if now - self.next_picture > interval {
            now
        } else {
            self.next_picture
        } + interval;
        let Some(video) = video else {
            self.encoded_step = None;
            return;
        };
        if !self.call.video_ready() {
            return;
        }
        let keyframe = self.keyframe || self.encoded_step != Some(video.step);
        self.keyframe = false;
        self.encoded_step = Some(video.step);
        let mean = f64::from(video.bitrate) / f64::from(rate) / 8.0;
        let size = if keyframe {
            (mean * KEYFRAME_FACTOR).min(video.max_keyframe_len as f64)
        } else {
            mean * (0.7 + 0.6 * self.random())
        };
        let mut frame = vec![self.video_number as u8; (size as usize).max(FRAME_META + 1)];
        frame[..8].copy_from_slice(&now.to_be_bytes());
        frame[8..12].copy_from_slice(&self.video_number.to_be_bytes());
        frame[12..16].copy_from_slice(&video.step.height().to_be_bytes());
        self.video_number = self.video_number.wrapping_add(1);
        self.encoding
            .push_back((now + ENCODING, now, keyframe, frame));
    }

    fn play(&mut self) {
        let now = self.now();
        if now >= self.next_play {
            let mut speed = 1.0;
            if let AudioPlayout::Frame { data, speed: s } = self.call.play_audio() {
                speed = f64::from(s).clamp(0.5, 2.0);
                match data.first_chunk::<8>() {
                    Some(captured) if self.recording.heard.len() < MAX_RECORDS => {
                        self.recording.heard.push(Heard {
                            captured: Micros::from_be_bytes(*captured),
                            at: now,
                        });
                    }
                    Some(_) => {}
                    None => self.recording.damaged += 1,
                }
            }
            self.next_play += (AUDIO_FRAME as f64 / speed) as Micros;
        }
        while let Some(frame) = self.call.try_video() {
            let at = self.now();
            self.show(at, &frame.data, frame.keyframe);
        }
    }

    fn show(&mut self, at: Micros, data: &[u8], keyframe: bool) {
        let Some((meta, rest)) = data.split_first_chunk::<FRAME_META>() else {
            self.recording.damaged += 1;
            return;
        };
        let captured = u64::from_be_bytes(std::array::from_fn(|i| meta[i])).cast_signed();
        let number = u32::from_be_bytes(std::array::from_fn(|i| meta[8 + i]));
        let height = u32::from_be_bytes(std::array::from_fn(|i| meta[12 + i]));
        // A decoder needs every frame since the last keyframe.
        let follows = keyframe
            || self
                .last_shown
                .is_some_and(|last| last.wrapping_add(1) == number);
        if !follows || rest.iter().any(|byte| *byte != number as u8) {
            self.recording.damaged += 1;
        }
        self.last_shown = Some(number);
        if self.recording.shown.len() < MAX_RECORDS {
            self.recording.shown.push(Shown {
                captured,
                at,
                height,
                bytes: data.len(),
            });
        }
    }
}
