//! Divides the available rate between audio and video and picks the picture
//! size.

#![expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss,
    reason = "bitrates; float to integer casts saturate"
)]

use crate::{
    loss::Outlook,
    packet::{AUDIO_HEADER, COPY_HEADER, MAX_VIDEO_FRAME, VIDEO_HEADER},
    time::{MS, Micros, SECOND},
};

/// Bytes that QUIC, UDP and IP add to a datagram, roughly. They use up the link
/// as well, so every rate in this crate except encoder bitrates includes them.
pub(crate) const PACKET_OVERHEAD: usize = 64;

/// Kept free for reports and other small things.
const RESERVE: f64 = 30_000.0;
const FIRST_PATIENCE: Micros = 1500 * MS;
const MAX_PATIENCE: Micros = 24 * SECOND;
/// How long the measured audio rate lags behind a change.
const AUDIO_SETTLES: Micros = 600 * MS;
const AUDIO_PER_SECOND: f64 = 50.0;
const AUDIO_STEPS: [u32; 6] = [24_000, 32_000, 48_000, 64_000, 96_000, 128_000];
/// Video gets nothing until audio has this.
const AUDIO_BEFORE_VIDEO: usize = 1;

/// Picture size and frame rate suggested to the video encoder.
///
/// The height is that of a landscape picture: a portrait one has it as width.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum VideoStep {
    /// 180 lines, 15 frames per second.
    P180F15,
    /// 360 lines, 15 frames per second.
    P360F15,
    /// 360 lines, 30 frames per second.
    P360F30,
    /// 540 lines, 30 frames per second.
    P540F30,
    /// 720 lines, 30 frames per second.
    P720F30,
    /// 1080 lines, 30 frames per second.
    P1080F30,
    /// 1080 lines, 60 frames per second.
    P1080F60,
}

impl VideoStep {
    const ALL: [Self; 7] = [
        Self::P180F15,
        Self::P360F15,
        Self::P360F30,
        Self::P540F30,
        Self::P720F30,
        Self::P1080F30,
        Self::P1080F60,
    ];

    /// Lines of a landscape picture.
    #[must_use]
    pub fn height(self) -> u32 {
        match self {
            Self::P180F15 => 180,
            Self::P360F15 | Self::P360F30 => 360,
            Self::P540F30 => 540,
            Self::P720F30 => 720,
            Self::P1080F30 | Self::P1080F60 => 1080,
        }
    }

    /// Frames per second.
    #[must_use]
    pub fn frame_rate(self) -> u32 {
        match self {
            Self::P180F15 | Self::P360F15 => 15,
            Self::P360F30 | Self::P540F30 | Self::P720F30 | Self::P1080F30 => 30,
            Self::P1080F60 => 60,
        }
    }

    /// Bitrate from which the step is worth using, in bits per second.
    ///
    /// Typical values for H.265 in hardware, not measured yet.
    fn least_bitrate(self) -> f64 {
        match self {
            Self::P180F15 => 80e3,
            Self::P360F15 => 200e3,
            Self::P360F30 => 350e3,
            Self::P540F30 => 700e3,
            Self::P720F30 => 1.3e6,
            Self::P1080F30 => 2.4e6,
            Self::P1080F60 => 5e6,
        }
    }

    /// The best step that `budget` pays for with a `margin`, or `None` if it
    /// carries no video at all.
    fn for_budget(budget: f64, most: Self, protection: &Protection, margin: f64) -> Option<Self> {
        Self::ALL.into_iter().rev().find(|step| {
            *step <= most
                && protection.video_payload(budget, step.frame_rate())
                    >= step.least_bitrate() * margin
        })
    }
}

/// Settings for the video encoder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VideoTarget {
    /// Bits per second.
    pub bitrate: u32,
    /// Picture size and frame rate. A change needs a keyframe in most encoders.
    pub step: VideoStep,
    /// A larger keyframe takes too long to transfer and delays the picture.
    pub max_keyframe_len: usize,
}

/// Settings for both encoders.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EncoderTarget {
    /// Bits per second for the audio encoder.
    pub audio_bitrate: u32,
    /// `None`: stop sending video, the link cannot carry it.
    pub video: Option<VideoTarget>,
}

impl EncoderTarget {
    /// Whether the difference is worth reconfiguring an encoder.
    pub(crate) fn differs(&self, other: &Self) -> bool {
        self.audio_bitrate != other.audio_bitrate
            || match (self.video, other.video) {
                (None, None) => false,
                (Some(a), Some(b)) => {
                    a.step != b.step || a.bitrate.abs_diff(b.bitrate) > b.bitrate / 20
                }
                _ => true,
            }
    }
}

/// How the losses are countered now.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Protection {
    pub outlook: Outlook,
    /// Accepted probability of losing a video block before any repair.
    pub risk: f64,
    /// Bytes of video in one datagram.
    pub shard: usize,
}

impl Protection {
    /// Bitrate left for the encoder out of `budget`.
    fn video_payload(&self, budget: f64, frame_rate: u32) -> f64 {
        let mut payload = budget;
        // The overhead depends on the frame size, which depends on the overhead.
        for _ in 0..4 {
            let frame = (payload / 8.0 / f64::from(frame_rate)).max(1.0);
            let shards = (frame / self.shard as f64).ceil();
            let parity = self.outlook.parity((shards as usize).min(64), self.risk) as f64;
            let parity = parity * (shards / 64.0).max(1.0);
            let header = (VIDEO_HEADER + PACKET_OVERHEAD) as f64;
            let sent = (shards + parity) * (frame / shards + header);
            payload = budget * frame / sent;
        }
        payload
    }
}

/// Chooses encoder settings and keeps them from flapping.
#[derive(Debug)]
pub(crate) struct Allocator {
    most: VideoStep,
    step: Option<VideoStep>,
    /// Since when a higher or a lower step fits.
    better_since: Option<Micros>,
    worse_since: Option<Micros>,
    /// When video came back after being switched off, and how long the rate must
    /// suffice before it does so again.
    resumed_at: Option<Micros>,
    resume_patience: Micros,
    audio_step: usize,
    /// When audio was told to use less.
    audio_lowered_at: Option<Micros>,
    pub copies: usize,
}

impl Allocator {
    pub fn new(most: VideoStep) -> Self {
        Self {
            most,
            step: Some(VideoStep::P360F30.min(most)),
            better_since: None,
            worse_since: None,
            resumed_at: None,
            resume_patience: FIRST_PATIENCE,
            audio_step: 0,
            audio_lowered_at: None,
            copies: 1,
        }
    }

    /// Begins again on another path, where the old picture may be too large.
    pub fn restart(&mut self) {
        *self = Self::new(self.most);
    }

    /// Audio bitrate while nothing is heard from the peer.
    pub fn least_audio(&mut self) -> u32 {
        self.copies = 1;
        self.audio_step = 0;
        AUDIO_STEPS[0]
    }

    /// Video is allowed now.
    pub fn video_fits(&self) -> bool {
        self.step.is_some()
    }

    /// Rate that audio takes on the link.
    fn audio_wire(step: usize, copies: usize) -> f64 {
        let frame = f64::from(AUDIO_STEPS[step]) / AUDIO_PER_SECOND / 8.0;
        let bytes = (frame + COPY_HEADER as f64) * (copies + 1) as f64
            + (AUDIO_HEADER + PACKET_OVERHEAD) as f64;
        bytes * 8.0 * AUDIO_PER_SECOND
    }

    /// Audio bitrate and copies for a budget. Copies matter more than bitrate:
    /// speech survives 24 kbit/s but not gaps.
    fn audio(budget: f64, copies: usize) -> (usize, usize) {
        for copies in (0..=copies).rev() {
            let step = (0..AUDIO_STEPS.len())
                .rev()
                .find(|&step| Self::audio_wire(step, copies) <= budget);
            if let Some(step) = step {
                return (step, copies);
            }
        }
        (0, 0)
    }

    /// `video` tells whether the caller wants to send video at all. `spent` is
    /// what audio really takes now, in bits per second.
    pub fn decide(
        &mut self,
        now: Micros,
        total: f64,
        spent: f64,
        video: bool,
        protection: &Protection,
    ) -> EncoderTarget {
        let copies = protection.outlook.audio_copies().len();
        let share = if video && self.step.is_some() {
            0.15
        } else {
            0.8
        };
        let (mut audio, mut kept) = Self::audio(total * share, copies);
        if audio < AUDIO_BEFORE_VIDEO || kept < copies {
            (audio, kept) = Self::audio(total * 0.8, copies);
            audio = audio.min(AUDIO_BEFORE_VIDEO);
        }
        self.copies = kept;
        let audio_bitrate = AUDIO_STEPS[audio];
        if audio < self.audio_step {
            self.audio_lowered_at = Some(now);
        }
        self.audio_step = audio;
        let spent = if self.step.is_none() {
            // While video is off, audio uses most of the rate. It gives way when
            // video comes back.
            spent.min(Self::audio_wire(AUDIO_BEFORE_VIDEO, copies))
        } else if self
            .audio_lowered_at
            .is_some_and(|at| now - at < AUDIO_SETTLES)
        {
            // The measured value has not followed yet.
            spent.min(Self::audio_wire(audio, kept))
        } else {
            spent
        };
        let video = video
            .then(|| self.video(now, total - RESERVE - spent, protection))
            .flatten();
        EncoderTarget {
            audio_bitrate,
            video,
        }
    }

    fn video(&mut self, now: Micros, budget: f64, protection: &Protection) -> Option<VideoTarget> {
        let budget = budget.max(0.0);
        // Going up needs a margin, going down does not. Switching video on and
        // off is worse than leaving it off.
        let margin = if self.step.is_none() { 1.4 } else { 1.15 };
        let up = VideoStep::for_budget(budget, self.most, protection, margin);
        let down = VideoStep::for_budget(budget, self.most, protection, 1.0);
        let rises = up > self.step;
        let falls = down < self.step;
        let better = Self::hold(&mut self.better_since, now, rises);
        let worse = Self::hold(&mut self.worse_since, now, falls);
        let patience = if self.step.is_none() {
            self.resume_patience
        } else {
            SECOND
        };
        if better.is_some_and(|time| time >= patience) {
            if self.step.is_none() {
                self.resumed_at = Some(now);
            }
            self.step = up;
            self.better_since = None;
        } else if worse.is_some_and(|time| time >= 500 * MS) {
            if down.is_none() {
                // Resuming in vain again and again is worse than waiting.
                let in_vain = self.resumed_at.is_some_and(|at| now - at < 20 * SECOND);
                self.resume_patience = if in_vain {
                    (self.resume_patience * 2).min(MAX_PATIENCE)
                } else {
                    FIRST_PATIENCE
                };
            }
            self.step = down;
            self.worse_since = None;
        }
        let step = self.step?;
        let bitrate = protection.video_payload(budget, step.frame_rate());
        Some(VideoTarget {
            bitrate: bitrate.max(VideoStep::P180F15.least_bitrate() / 2.0) as u32,
            step,
            // Together with the parity about 0.3 s at the full rate.
            max_keyframe_len: ((bitrate / 8.0 * 0.3) as usize).clamp(4000, MAX_VIDEO_FRAME),
        })
    }

    /// How long a condition has held.
    fn hold(since: &mut Option<Micros>, now: Micros, holds: bool) -> Option<Micros> {
        if !holds {
            *since = None;
            return None;
        }
        Some(now - *since.get_or_insert(now))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLEAN: Protection = Protection {
        outlook: Outlook {
            loss: 0.005,
            burst: 1.0,
        },
        risk: 0.005,
        shard: 1000,
    };

    fn settle(allocator: &mut Allocator, start: Micros, total: f64) -> EncoderTarget {
        let mut target = None;
        for i in 0..100 {
            let now = start + i * 100 * MS;
            target = Some(allocator.decide(now, total, 60e3, true, &CLEAN));
        }
        target.expect("decided")
    }

    #[test]
    fn steps_follow_the_rate_and_audio_goes_first() {
        let mut allocator = Allocator::new(VideoStep::P1080F60);
        let mut now = 0;
        let mut step_at = |total: f64| {
            now += 60 * SECOND;
            let target = settle(&mut allocator, now, total);
            (target.video.map(|video| video.step), target.audio_bitrate)
        };
        assert_eq!(step_at(10e6), (Some(VideoStep::P1080F60), 128_000));
        assert_eq!(step_at(2.5e6).0, Some(VideoStep::P720F30));
        assert_eq!(step_at(500e3).0, Some(VideoStep::P360F15));
        let (video, audio) = step_at(100e3);
        assert_eq!(video, None);
        assert!(audio >= 24_000);
        assert!(step_at(1e6).0.is_some());
    }

    #[test]
    fn protection_is_paid_from_the_video_rate() {
        let lossy = Protection {
            outlook: Outlook {
                loss: 0.2,
                burst: 1.25,
            },
            ..CLEAN
        };
        let clean = CLEAN.video_payload(4e6, 30);
        let paid = lossy.video_payload(4e6, 30);
        assert!(clean > 3e6 && clean < 3.8e6, "{clean}");
        assert!(paid < 0.8 * clean, "{paid}");
    }

    #[test]
    fn copies_are_kept_before_bitrate() {
        assert_eq!(Allocator::audio(1e6, 3), (5, 3));
        let (step, copies) = Allocator::audio(100e3, 3);
        assert_eq!((step, copies), (1, 1));
    }
}
