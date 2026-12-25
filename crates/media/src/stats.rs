use std::{collections::VecDeque, time::Duration};

use crate::{
    encoder::EncoderTarget,
    session::PathKind,
    time::{MS, Micros, SECOND, seconds},
};

/// Share of the audio frames that must be played for speech to count as
/// transmitted.
///
/// Opus conceals single missing frames well up to about 2% of them. This is a
/// criterion for the transport only: whether speech is intelligible can be judged
/// only by listening to real recordings.
pub const SPEECH_DELIVERED: f64 = 0.98;

/// Numbers of one call as seen from this side. Counters run from the start.
///
/// "Sent" is this device's own media, "received" the peer's. Rates and sizes
/// include an estimate of what QUIC, UDP and IP add.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
#[non_exhaustive]
pub struct Stats {
    /// Path in use.
    pub path: Option<PathKind>,
    /// Smoothed round-trip time, once known.
    pub rtt: Option<Duration>,
    /// Queue in front of the bottleneck in the sending direction.
    pub queue_delay: Duration,
    /// Rate the link is believed to carry, in bits per second.
    pub target_bitrate: f64,
    /// Rate sent in the last second, in bits per second.
    pub sent_bitrate: f64,
    /// Rate received in the last second, in bits per second.
    pub received_bitrate: f64,
    /// Share of the datagrams sent in the last ten seconds that got lost.
    pub loss_sent: f64,
    /// Average number of datagrams lost in a row.
    pub loss_burst: f64,
    /// Datagrams sent.
    pub datagrams_sent: u64,
    /// Sent datagrams known to be lost.
    pub datagrams_lost: u64,
    /// Different datagrams received.
    pub datagrams_received: u64,
    /// Datagrams of the peer that never arrived.
    pub datagrams_missing: u64,
    /// Received datagrams that were malformed or not meant for this call.
    pub datagrams_refused: u64,
    /// Datagrams sent only to look for more bandwidth.
    pub padding_sent: u64,
    /// Moves to another path.
    pub path_changes: u64,

    /// Current settings for the encoders.
    pub encoder: Option<EncoderTarget>,
    /// Times this side stopped its video because the link was too slow.
    pub video_suspensions: u64,
    /// Times queued video was thrown away because it was outdated.
    pub video_flushes: u64,
    /// Keyframes requested from this side's encoder.
    pub keyframes_requested: u64,

    /// Audio frames played.
    pub audio_played: u64,
    /// Played frames that arrived only as a repeated copy.
    pub audio_recovered: u64,
    /// Pauses of 20 ms that had to be concealed.
    pub audio_concealed: u64,
    /// Frames that arrived after their time.
    pub audio_late: u64,
    /// Frames left out to shorten the delay.
    pub audio_dropped: u64,
    /// Difference between the fastest and nearly the slowest arrival.
    pub audio_jitter: Duration,
    /// Delay that the jitter buffer adds to the fastest arrival.
    pub audio_buffer: Duration,

    /// Video frames handed out.
    pub video_shown: u64,
    /// Video frames given up, or skipped because they depended on one.
    pub video_skipped: u64,
    /// Blocks completed by error correction.
    pub video_restored_blocks: u64,
    /// Repairs requested from the peer.
    pub repairs_requested: u64,
    /// Freezes, see [`FREEZE_MARGIN`](crate::FREEZE_MARGIN).
    pub video_freezes: u64,
    /// Total length of the freezes.
    pub video_frozen: Duration,
    /// Frames shown per second.
    pub video_frame_rate: f64,
    /// How far the picture lags behind the sound; negative if it is ahead.
    pub video_behind_audio_ms: Option<i64>,
}

/// Rate over the last second.
#[derive(Debug, Default)]
pub(crate) struct Meter {
    /// Start and bytes of slots of 100 ms.
    slots: VecDeque<(Micros, u64)>,
    started: Option<Micros>,
}

impl Meter {
    pub fn add(&mut self, now: Micros, bytes: usize) {
        self.started.get_or_insert(now);
        let bytes = bytes as u64;
        match self.slots.back_mut() {
            Some((start, sum)) if now - *start < 100 * MS => *sum += bytes,
            _ => self.slots.push_back((now, bytes)),
        }
        while (self.slots.front()).is_some_and(|(start, _)| now - start > SECOND) {
            self.slots.pop_front();
        }
    }

    pub fn rate(&self, now: Micros) -> f64 {
        let Some(started) = self.started else {
            return 0.0;
        };
        let bytes: u64 = self
            .slots
            .iter()
            .filter(|(start, _)| now - start <= SECOND)
            .map(|(_, bytes)| bytes)
            .sum();
        #[expect(clippy::cast_precision_loss, reason = "far below 2^52")]
        let bits = bytes as f64 * 8.0;
        bits / seconds((now - started).clamp(100 * MS, SECOND))
    }
}
