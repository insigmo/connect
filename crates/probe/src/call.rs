//! A call with imitated devices and codecs, with sound and video in both
//! directions, to see what a real call would be like on this connection.
//!
//! The dialer asks for it with [`Control::Call`]. Then the two compare their
//! clocks, because the delay from camera to screen needs a common time. After
//! [`Control::Begin`] both run their side, and the listener reports what it saw.

use std::{
    ops::ControlFlow,
    sync::Arc,
    time::{Duration, Instant},
};

use connect_call::{
    Call, EndReason, StartError,
    media::{self, Stats},
    synthetic::{self, Recording},
};
use connect_net::{Connection, PathKind};
use serde::{Deserialize, Serialize};

use crate::measure::{
    Control, MAX_SECONDS, MeasureError, PathChange, receive, send, with_path_log,
};

/// Shortest call that says anything.
pub const MIN_CALL_SECONDS: u32 = 5;
const CLOCK_SAMPLES: usize = 10;
/// The beginning and the end are left out: the first frames are still on their
/// way, and the last ones do not arrive before the end.
const MARGIN: i64 = 1_000_000;
/// One call for each connection, so any number will do.
const CALL_TAG: u16 = 1;

/// What one side heard and saw. Times are in milliseconds, and the delays still
/// contain the difference between the clocks.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Seen {
    /// When the devices started, in microseconds by the own clock.
    started: i64,
    audio_delivered: f64,
    audio_gap: f64,
    audio_delay: [f64; 2],
    first_sound: Option<f64>,
    first_picture: Option<f64>,
    frames: u32,
    freezes: u32,
    video_gap: f64,
    video_delay: [f64; 2],
    height: u32,
    video_mbit_s: f64,
    received_kbit_s: f64,
    datagrams_received: u64,
    datagrams_missing: u64,
    keyframes_sent: u64,
    video_suspensions: u64,
    damaged: u64,
}

impl Seen {
    fn new(
        recording: &Recording,
        stats: &Stats,
        rates: &[f64],
        started: i64,
        seconds: u32,
    ) -> Self {
        let (from, to) = (MARGIN, i64::from(seconds) * 1_000_000 - MARGIN);
        let audio = recording.audio(from, to, 0);
        let video = recording.video(from, to, 0);
        let (sound, picture) = recording.first();
        #[expect(clippy::cast_precision_loss, reason = "an hour of microseconds")]
        let millis = |at: i64| at as f64 / 1000.0;
        #[expect(clippy::cast_precision_loss, reason = "a few thousand samples")]
        let mean = rates.iter().sum::<f64>() / rates.len().max(1) as f64;
        Self {
            started,
            audio_delivered: audio.delivered,
            audio_gap: audio.longest_gap,
            audio_delay: [audio.delay_p50, audio.delay_p95],
            first_sound: sound.map(millis),
            first_picture: picture.map(millis),
            frames: u32::try_from(video.frames).unwrap_or(u32::MAX),
            freezes: u32::try_from(video.freezes).unwrap_or(u32::MAX),
            video_gap: video.longest_gap,
            video_delay: [video.delay_p50, video.delay_p95],
            height: video.height,
            video_mbit_s: video.mbits,
            received_kbit_s: mean / 1000.0,
            datagrams_received: stats.datagrams_received,
            datagrams_missing: stats.datagrams_missing,
            keyframes_sent: recording.keyframes_sent,
            video_suspensions: stats.video_suspensions,
            damaged: recording.damaged,
        }
    }
}

/// Sound and video in one direction. The field names are the JSON format.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Way {
    pub audio_delivered_percent: f64,
    /// `null` if no sound arrived at all.
    pub audio_longest_gap_ms: Option<f64>,
    /// Microphone to loudspeaker without devices and codecs: median and 95%.
    pub audio_delay_ms: Option<[f64; 2]>,
    pub first_sound_ms: Option<f64>,
    pub first_picture_ms: Option<f64>,
    pub video_frames: u32,
    pub video_freezes: u32,
    pub video_longest_gap_ms: f64,
    pub video_delay_ms: Option<[f64; 2]>,
    /// Lines of most pictures.
    pub video_height: u32,
    pub video_kbit_s: f64,
    /// Times the sender switched video off because the path was too slow.
    pub video_suspensions: u64,
    pub keyframes: u64,
    /// Everything that belongs to the call.
    pub received_kbit_s: f64,
    pub loss_percent: f64,
    /// Frames that arrived with wrong content. Must be zero.
    pub damaged_frames: u64,
}

impl Way {
    /// `seen` is the receiver's side. `clock` is the start of the sender minus
    /// the start of the receiver, in milliseconds.
    fn new(seen: &Seen, sender: &Seen, clock: f64) -> Self {
        let delay = |delay: [f64; 2]| {
            let delay = delay.map(|delay| delay - clock);
            delay.iter().all(|delay| delay.is_finite()).then_some(delay)
        };
        #[expect(clippy::cast_precision_loss, reason = "counts stay far below 2^52")]
        let loss = {
            let sent = seen
                .datagrams_received
                .saturating_add(seen.datagrams_missing);
            seen.datagrams_missing as f64 / sent.max(1) as f64
        };
        Self {
            audio_delivered_percent: 100.0 * seen.audio_delivered,
            audio_longest_gap_ms: Some(seen.audio_gap).filter(|gap| gap.is_finite()),
            audio_delay_ms: delay(seen.audio_delay),
            first_sound_ms: seen.first_sound,
            first_picture_ms: seen.first_picture,
            video_frames: seen.frames,
            video_freezes: seen.freezes,
            video_longest_gap_ms: seen.video_gap,
            video_delay_ms: delay(seen.video_delay),
            video_height: seen.height,
            video_kbit_s: 1000.0 * seen.video_mbit_s,
            video_suspensions: sender.video_suspensions,
            keyframes: sender.keyframes_sent,
            received_kbit_s: seen.received_kbit_s,
            loss_percent: 100.0 * loss,
            damaged_frames: seen.damaged,
        }
    }
}

/// What the dialer learned.
#[derive(Debug)]
pub struct Outcome {
    pub to_listener: Way,
    pub from_listener: Way,
    /// Median and highest round trip during the call, in milliseconds.
    pub round_trip: Option<[f64; 2]>,
    pub paths: Vec<PathChange>,
    pub listener_path: Option<PathKind>,
}

impl From<StartError> for MeasureError {
    fn from(error: StartError) -> Self {
        Self::Call(error.to_string())
    }
}

fn check(seconds: u32) -> Result<u32, MeasureError> {
    (MIN_CALL_SECONDS..=MAX_SECONDS)
        .contains(&seconds)
        .then_some(seconds)
        .ok_or(MeasureError::PlanRefused)
}

/// The clock of one side. Its zero has no meaning for the other side.
struct Clock(Instant);

impl Clock {
    fn micros(&self, at: Instant) -> i64 {
        let since = at.saturating_duration_since(self.0).as_micros();
        i64::try_from(since).unwrap_or(i64::MAX)
    }

    fn now(&self) -> i64 {
        self.micros(Instant::now())
    }
}

/// Runs a call as the side that connected. `since` is when it began to connect.
pub async fn dial(
    conn: &Connection,
    seconds: u32,
    since: tokio::time::Instant,
) -> Result<Outcome, MeasureError> {
    let seconds = check(seconds)?;
    let clock = Clock(Instant::now());
    send(conn, &Control::Call { seconds }).await?;
    // Our clock minus theirs, from the fastest answer.
    let mut best = (i64::MAX, 0);
    for _ in 0..CLOCK_SAMPLES {
        let asked = clock.now();
        send(conn, &Control::AskClock).await?;
        let Control::Clock(theirs) = receive(conn).await? else {
            return Err(MeasureError::Protocol);
        };
        let round_trip = clock.now() - asked;
        if round_trip < best.0 {
            let offset = (asked + round_trip / 2).saturating_sub(theirs);
            best = (round_trip, offset);
        }
    }
    send(conn, &Control::Begin).await?;
    let mut paths = Vec::new();
    let work = side(conn, &clock, seconds);
    let (here, round_trips) = with_path_log(conn, since, &mut paths, work).await?;
    let Control::Seen {
        seen: there,
        relayed,
    } = receive(conn).await?
    else {
        return Err(MeasureError::Protocol);
    };
    let started_there = there.started.saturating_add(best.1);
    #[expect(clippy::cast_precision_loss, reason = "an hour of microseconds")]
    let clock = here.started.saturating_sub(started_there) as f64 / 1000.0;
    Ok(Outcome {
        to_listener: Way::new(&there, &here, clock),
        from_listener: Way::new(&here, &there, -clock),
        round_trip: middle_and_highest(round_trips),
        paths,
        listener_path: relayed.map(|relayed| {
            if relayed {
                PathKind::Relay
            } else {
                PathKind::Direct
            }
        }),
    })
}

/// Runs a call as the side that was called. Returns what arrived and the paths
/// used.
pub async fn serve(
    conn: &Connection,
    seconds: u32,
) -> Result<(String, Vec<PathChange>), MeasureError> {
    let since = tokio::time::Instant::now();
    let seconds = check(seconds)?;
    let clock = Clock(Instant::now());
    // More questions than the dialer has are not answered.
    for _ in 0..=CLOCK_SAMPLES {
        let next = match receive(conn).await? {
            Control::AskClock => {
                send(conn, &Control::Clock(clock.now())).await?;
                ControlFlow::Continue(())
            }
            Control::Begin => ControlFlow::Break(()),
            _ => return Err(MeasureError::Protocol),
        };
        if next.is_break() {
            let mut paths = Vec::new();
            let work = side(conn, &clock, seconds);
            let (seen, _) = with_path_log(conn, since, &mut paths, work).await?;
            let relayed = conn.path().map(|path| path.kind == PathKind::Relay);
            send(conn, &Control::Seen { seen, relayed }).await?;
            let line = format!(
                "{:.1}% of the sound arrived here, {} freezes",
                100.0 * seen.audio_delivered,
                seen.freezes
            );
            return Ok((line, paths));
        }
    }
    Err(MeasureError::Protocol)
}

/// Runs the devices of this side. Returns what they recorded and the round trips
/// seen, in milliseconds.
async fn side(
    conn: &Connection,
    clock: &Clock,
    seconds: u32,
) -> Result<(Seen, Vec<f64>), MeasureError> {
    let call = Arc::new(Call::start(conn.clone(), media::Config::new(CALL_TAG))?);
    let start = Instant::now();
    let length = Duration::from_secs(seconds.into());
    let mut devices = tokio::task::spawn_blocking({
        let call = call.clone();
        move || synthetic::run(&call, start, length)
    });
    let (mut rates, mut round_trips) = (Vec::new(), Vec::new());
    let mut every_second = tokio::time::interval(Duration::from_secs(1));
    // The first tick comes at once, when nothing has arrived yet.
    every_second.tick().await;
    let recording = loop {
        tokio::select! {
            recording = &mut devices => break recording,
            _ = every_second.tick() => {
                let stats = call.stats();
                rates.push(stats.received_bitrate);
                round_trips.extend(stats.rtt.map(|rtt| rtt.as_secs_f64() * 1000.0));
            }
        }
    };
    let recording = recording.map_err(|error| MeasureError::Call(error.to_string()))?;
    if let Some(EndReason::ConnectionLost(reason)) = call.end_reason() {
        return Err(reason.into());
    }
    let stats = call.stats();
    let started = clock.micros(start);
    Ok((
        Seen::new(&recording, &stats, &rates, started, seconds),
        round_trips,
    ))
}

fn middle_and_highest(mut values: Vec<f64>) -> Option<[f64; 2]> {
    values.sort_unstable_by(f64::total_cmp);
    Some([*values.get(values.len() / 2)?, *values.last()?])
}
