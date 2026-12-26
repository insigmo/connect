//! One side of a call.

use std::{collections::VecDeque, time::Duration};

use crate::{
    audio_in::{AudioPlayout, AudioReceiver},
    encoder::{Allocator, EncoderTarget, PACKET_OVERHEAD, Protection, VideoStep},
    feedback::{ReceiveLog, SendLog},
    packet::{
        self, AUDIO_HEADER, Audio, Body, COPY_HEADER, Feedback, MAX_AUDIO_FRAME, MAX_COPY_OFFSET,
        MAX_DATAGRAM, MAX_VIDEO_FRAME, MIN_DATAGRAM, PacketError, VIDEO_HEADER, encode_audio,
        encode_feedback, encode_padding,
    },
    rate::RateControl,
    stats::{Meter, Stats},
    time::{AUDIO_FRAME, MS, Micros, SECOND, from_duration, seconds, to_duration, to_wire_ms},
    video_in::{REPAIR_RTT, VideoFrame, VideoReceiver},
    video_out::VideoSender,
};

/// Audio datagrams waiting to be sent. Older audio is worthless.
const MAX_AUDIO_QUEUE: usize = 10;
/// Video is sent this much faster than the target rate, so that a large frame
/// does not delay the following ones. Much faster would overflow short queues.
pub const PACE: f64 = 1.25;
/// Video waiting longer than that is outdated.
const MAX_BACKLOG: f64 = 1.2;
/// The encoder should skip a picture while more than this is waiting.
const READY_BACKLOG: f64 = 0.05;
const REPORT_INTERVAL: Micros = 50 * MS;
const URGENT_REPORT_INTERVAL: Micros = 10 * MS;
const QUIET_REPORT_INTERVAL: Micros = 100 * MS;
/// Shortest time between two requests to the video encoder for a keyframe.
const KEYFRAME_INTERVAL: Micros = 500 * MS;
const DECISION_INTERVAL: Micros = 100 * MS;
/// Assumed until the first report.
const START_RTT: Micros = 150 * MS;
/// Accepted probability of losing a video block when it can be repaired in
/// time, the same while hardly anything is lost, and when it cannot.
const RISK_WITH_REPAIR: f64 = 1e-3;
const RISK_WHEN_CLEAN: f64 = 1e-2;
const RISK_WITHOUT_REPAIR: f64 = 2e-6;
/// Video may lag behind audio by this much without being noticed. The limit of
/// perception in ITU-R BT.1359 is 125 ms, or 45 ms the other way round.
const LIP_SYNC: Micros = 60 * MS;
/// Audio waits for video at most this long.
const MAX_AUDIO_WAIT: Micros = 100 * MS;
const FIRST_PROBE: Micros = 2 * SECOND;
const LAST_PROBE: Micros = 8 * SECOND;

/// How datagrams travel now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PathKind {
    /// Straight to the peer.
    Direct,
    /// Through a relay server, whose traffic is limited by a lower ceiling.
    Relay,
}

/// Settings of a call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Config {
    /// Tells this call from an earlier one on the same connection. Both sides
    /// must use the same value.
    pub call: u16,
    /// Highest total rate on a direct path, in bits per second.
    pub direct_ceiling: u32,
    /// Highest total rate through a relay, in bits per second.
    pub relay_ceiling: u32,
    /// Best picture that camera, encoder and the peer's decoder can handle.
    pub best_video: VideoStep,
}

impl Config {
    /// Defaults: 12 Mbit/s directly, 2.5 Mbit/s through a relay, up to 1080p60.
    #[must_use]
    pub fn new(call: u16) -> Self {
        Self {
            call,
            direct_ceiling: 12_000_000,
            relay_ceiling: 2_500_000,
            best_video: VideoStep::P1080F60,
        }
    }
}

/// Something the caller has to act on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Event {
    /// Reconfigure the encoders.
    Encoder(EncoderTarget),
    /// Make the next video frame a keyframe.
    KeyframeNeeded,
    /// The peer began or stopped sending video. Nothing is shown while stopped.
    PeerVideo {
        /// It is sending.
        on: bool,
    },
}

/// Why a frame was not accepted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum PushError {
    /// It exceeds [`MAX_AUDIO_FRAME`](crate::MAX_AUDIO_FRAME) or
    /// [`MAX_VIDEO_FRAME`](crate::MAX_VIDEO_FRAME), or is an empty video frame.
    #[error("frame has an unsupported size")]
    Size,
    /// Video is off, by the caller's choice or because the link is too slow.
    #[error("video is off")]
    VideoOff,
    /// The peer could not decode this frame, as earlier ones were dropped.
    /// [`Event::KeyframeNeeded`] follows.
    #[error("a keyframe is needed first")]
    KeyframeNeeded,
}

/// Search for more bandwidth while video is off, as audio alone does not show
/// what the link can carry.
#[derive(Debug)]
struct Probe {
    next: Micros,
    interval: Micros,
    /// The one going on: its end and the target at its start.
    active: Option<(Micros, f64)>,
}

/// One side of a call: takes encoded frames and received datagrams, gives out
/// datagrams, frames to play and settings for the encoders.
///
/// It has no clock. Every call gets the time since any fixed moment on this
/// device; it must come from a monotonic clock. A time before the previous one
/// is treated as equal to it.
///
/// The caller's loop:
///
/// 1. Pass received datagrams to [`handle_datagram`](Self::handle_datagram).
/// 2. Send everything [`poll_datagram`](Self::poll_datagram) returns.
/// 3. Act on [`poll_event`](Self::poll_event).
/// 4. Show what [`poll_video`](Self::poll_video) returns.
/// 5. Repeat at [`next_wakeup`](Self::next_wakeup), on a new datagram and after
///    pushing a frame.
///
/// Independently, the sound card asks [`poll_audio`](Self::poll_audio) for a
/// frame whenever it runs out.
#[derive(Debug)]
pub struct Session {
    config: Config,
    now: Micros,
    path: PathKind,
    max_datagram: usize,

    send_log: SendLog,
    rate: RateControl,
    rtt: Option<Micros>,
    /// Last sign that the peer receives something.
    reported_at: Option<Micros>,
    /// Target before the peer went silent.
    silent: Option<f64>,

    allocator: Allocator,
    decided_at: Option<Micros>,
    target: Option<EncoderTarget>,
    announced: Option<EncoderTarget>,

    audio_frame: u32,
    audio_history: VecDeque<Vec<u8>>,
    audio_queue: VecDeque<Vec<u8>>,
    audio_rate: f64,
    audio_pushed_at: Option<Micros>,

    video: VideoSender,
    video_enabled: bool,
    keyframe_needed: bool,
    keyframe_asked_at: Option<Micros>,
    /// When the next paced datagram may leave.
    slot: Micros,
    probe: Probe,

    receive_log: ReceiveLog,
    /// Datagrams since the last report, not counting reports.
    unreported: u32,
    report_sent_at: Option<Micros>,
    audio_in: AudioReceiver,
    video_in: VideoReceiver,
    output_delay: Micros,
    peer_video: Option<bool>,
    announced_peer_video: Option<bool>,

    sent: Meter,
    received: Meter,
    stats: Stats,
}

impl Session {
    /// Starts a call. `max_datagram` is the largest datagram the path carries,
    /// see [`set_max_datagram`](Self::set_max_datagram).
    #[must_use]
    pub fn new(now: Duration, config: Config, path: PathKind, max_datagram: usize) -> Self {
        let now = from_duration(now);
        let mut session = Self {
            config,
            now,
            path,
            max_datagram: MIN_DATAGRAM,
            send_log: SendLog::default(),
            rate: RateControl::new(0.0),
            rtt: None,
            reported_at: None,
            silent: None,
            allocator: Allocator::new(config.best_video),
            decided_at: None,
            target: None,
            announced: None,
            audio_frame: 0,
            audio_history: VecDeque::new(),
            audio_queue: VecDeque::new(),
            audio_rate: 0.0,
            audio_pushed_at: None,
            video: VideoSender::new(),
            video_enabled: true,
            keyframe_needed: false,
            keyframe_asked_at: None,
            slot: now,
            probe: Probe {
                next: 0,
                interval: FIRST_PROBE,
                active: None,
            },
            receive_log: ReceiveLog::default(),
            unreported: 0,
            report_sent_at: None,
            audio_in: AudioReceiver::default(),
            video_in: VideoReceiver::default(),
            output_delay: 0,
            peer_video: None,
            announced_peer_video: None,
            sent: Meter::default(),
            received: Meter::default(),
            stats: Stats::default(),
        };
        session.rate = RateControl::new(session.ceiling());
        session.set_max_datagram(max_datagram);
        session
    }

    fn ceiling(&self) -> f64 {
        f64::from(match self.path {
            PathKind::Direct => self.config.direct_ceiling,
            PathKind::Relay => self.config.relay_ceiling,
        })
    }

    fn advance(&mut self, now: Duration) -> Micros {
        self.now = self.now.max(from_duration(now));
        self.now
    }

    fn rtt(&self) -> Micros {
        self.rtt.unwrap_or(START_RTT)
    }

    /// The connection moved to another path. Call it for every move, also from
    /// one direct path to another: bandwidth and delay are measured anew.
    pub fn set_path(&mut self, now: Duration, path: PathKind) {
        let now = self.advance(now);
        self.path = path;
        if self.is_stalled(now) {
            // The old path was already dead. What was sent there is lost, and
            // waiting for the peer to say so would take a round trip more.
            self.drop_video();
        }
        self.send_log.forget();
        self.rate.restart(now);
        self.rate.set_ceiling(self.ceiling());
        self.allocator.restart();
        self.rtt = None;
        self.silent = None;
        self.reported_at = Some(now);
        self.decided_at = None;
        self.probe.next = now;
        self.probe.interval = FIRST_PROBE;
        self.probe.active = None;
        self.stats.path_changes += 1;
    }

    /// Changes the ceilings, for example when the user saves mobile data.
    pub fn set_ceilings(&mut self, direct: u32, relay: u32) {
        self.config.direct_ceiling = direct;
        self.config.relay_ceiling = relay;
        self.rate.set_ceiling(self.ceiling());
    }

    /// Routers on the way asked this side to send less (ECN). Call it when the
    /// connection reports such marks; they are not visible in the datagrams.
    pub fn congestion_marked(&mut self, now: Duration) {
        let now = self.advance(now);
        self.rate.marked(now, self.rtt());
    }

    /// Rate the link is believed to carry, in bits per second. For moments the
    /// session sends up to [`PACE`] times as much.
    #[must_use]
    pub fn target_bitrate(&self) -> f64 {
        self.rate.target()
    }

    /// Part of the target rate that this side does not use and does not miss, in
    /// bits per second. Other data may have it. Zero while the user wants to
    /// send video but the rate is too low for it.
    #[must_use]
    pub fn spare_bitrate(&self) -> f64 {
        if self.video_enabled && !self.video_on() {
            0.0
        } else {
            (self.rate.target() - self.sent.rate(self.now)).max(0.0)
        }
    }

    /// Sets the largest datagram that fits, limited to [`MIN_DATAGRAM`] and
    /// [`MAX_DATAGRAM`]. Datagrams already queued with a larger size are dropped.
    pub fn set_max_datagram(&mut self, len: usize) {
        let len = len.clamp(MIN_DATAGRAM, MAX_DATAGRAM);
        if len < self.max_datagram {
            self.audio_queue.clear();
            if self.video.has_queued() {
                self.drop_video();
            }
        }
        self.max_datagram = len;
    }

    /// Turns the caller's own video on or off. It is on at the start.
    pub fn set_video_enabled(&mut self, now: Duration, enabled: bool) {
        self.advance(now);
        if self.video_enabled && !enabled {
            self.video.flush();
        }
        self.video_enabled = enabled;
        self.decided_at = None;
    }

    /// Tells how long the sound card takes until a frame is heard, for the
    /// synchronisation with video. Bluetooth can add 200 ms.
    pub fn set_audio_output_delay(&mut self, delay: Duration) {
        self.output_delay = from_duration(delay).min(SECOND);
    }

    // Sending

    /// Sends one encoded audio frame of 20 ms, captured at `captured`.
    ///
    /// Must be called for every 20 ms, with an empty frame for silence, because
    /// the peer derives the timing from the number of frames.
    ///
    /// # Errors
    ///
    /// [`PushError::Size`] if it exceeds [`MAX_AUDIO_FRAME`].
    pub fn push_audio(
        &mut self,
        now: Duration,
        captured: Duration,
        frame: &[u8],
    ) -> Result<(), PushError> {
        let now = self.advance(now);
        if frame.len() > MAX_AUDIO_FRAME {
            return Err(PushError::Size);
        }
        let number = self.audio_frame;
        self.audio_frame = self.audio_frame.saturating_add(1);

        let outlook = self.rate.losses.outlook(now);
        let mut room = self.max_datagram - AUDIO_HEADER - frame.len();
        let mut copies = Vec::new();
        for &back in outlook.audio_copies().iter().take(self.allocator.copies) {
            let Some(index) = self.audio_history.len().checked_sub(usize::from(back)) else {
                break;
            };
            let Some(copy) = self.audio_history.get(index) else {
                break;
            };
            let Some(left) = room.checked_sub(copy.len() + COPY_HEADER) else {
                break;
            };
            room = left;
            copies.push((back, copy.as_slice()));
        }
        let datagram = encode_audio(
            self.config.call,
            &Audio {
                frame: number,
                capture_ms: to_wire_ms(from_duration(captured)),
                data: frame,
                copies,
            },
        );
        #[expect(clippy::cast_precision_loss, reason = "a datagram is small")]
        let rate = (datagram.len() + PACKET_OVERHEAD) as f64 * 8.0 / seconds(AUDIO_FRAME);
        self.audio_rate = if self.audio_rate == 0.0 {
            rate
        } else {
            self.audio_rate + (rate - self.audio_rate) / 10.0
        };
        self.audio_pushed_at = Some(now);
        if self.audio_queue.len() >= MAX_AUDIO_QUEUE {
            self.audio_queue.pop_front();
        }
        self.audio_queue.push_back(datagram);
        if self.audio_history.len() >= usize::from(MAX_COPY_OFFSET) {
            self.audio_history.pop_front();
        }
        self.audio_history.push_back(frame.to_vec());
        Ok(())
    }

    /// Whether the next picture should be encoded at all. Skipping one before
    /// encoding costs a moment of smoothness, dropping it afterwards costs a
    /// keyframe.
    pub fn video_ready(&mut self, now: Duration) -> bool {
        self.advance(now);
        self.video_on() && !self.is_stalled(self.now) && self.backlog() < READY_BACKLOG
    }

    /// Sends one encoded video frame, captured at `captured`.
    ///
    /// # Errors
    ///
    /// Returns [`PushError`]. The frame is dropped then; the call goes on.
    pub fn push_video(
        &mut self,
        now: Duration,
        captured: Duration,
        keyframe: bool,
        frame: &[u8],
    ) -> Result<(), PushError> {
        let now = self.advance(now);
        if frame.is_empty() || frame.len() > MAX_VIDEO_FRAME {
            return Err(PushError::Size);
        }
        if !self.video_on() {
            return Err(PushError::VideoOff);
        }
        if self.backlog() > MAX_BACKLOG {
            self.drop_video();
        }
        if self.video.needs_keyframe() && !keyframe {
            self.keyframe_needed = true;
            return Err(PushError::KeyframeNeeded);
        }
        if keyframe {
            self.keyframe_needed = false;
        }
        let protection = self.protection(now);
        let capture_ms = to_wire_ms(from_duration(captured));
        self.video.push(
            now,
            self.config.call,
            capture_ms,
            keyframe,
            frame,
            &protection,
        );
        Ok(())
    }

    fn video_on(&self) -> bool {
        self.video_enabled && self.allocator.video_fits()
    }

    /// No report for so long that more video would only fill a queue.
    fn is_stalled(&self, now: Micros) -> bool {
        self.silent.is_some()
            || self
                .reported_at
                .is_some_and(|at| now - at > 250 * MS + self.rtt())
    }

    fn drop_video(&mut self) {
        self.video.flush();
        self.keyframe_needed = true;
        self.stats.video_flushes += 1;
    }

    /// Seconds until all queued video has left.
    fn backlog(&self) -> f64 {
        #[expect(clippy::cast_precision_loss, reason = "a few megabytes")]
        let bits = self.video.backlog() as f64 * 8.0;
        bits / self.pace()
    }

    fn pace(&self) -> f64 {
        // Padding must not exceed the rate it is meant to confirm.
        let factor = if self.video_on() { PACE } else { 0.95 };
        self.rate.target() * factor
    }

    fn protection(&self, now: Micros) -> Protection {
        let outlook = self.rate.losses.outlook(now);
        Protection {
            outlook,
            risk: match (self.rtt() <= REPAIR_RTT, outlook.is_clean()) {
                (true, true) => RISK_WHEN_CLEAN,
                (true, false) => RISK_WITH_REPAIR,
                (false, _) => RISK_WITHOUT_REPAIR,
            },
            shard: (self.max_datagram - VIDEO_HEADER) & !1,
        }
    }

    /// The next datagram to send now. Call until it returns `None`.
    pub fn poll_datagram(&mut self, now: Duration) -> Option<Vec<u8>> {
        let now = self.advance(now);
        self.tick(now);
        let datagram = if let Some(audio) = self.audio_queue.pop_front() {
            audio
        } else if let Some(report) = self.report(now) {
            report
        } else {
            self.paced(now)?
        };
        Some(self.dispatch(now, datagram))
    }

    fn paced(&mut self, now: Micros) -> Option<Vec<u8>> {
        if self.slot > now || self.is_stalled(now) {
            return None;
        }
        if let Some(video) = self.video.pop() {
            return Some(video);
        }
        self.probe.active?;
        self.stats.padding_sent += 1;
        Some(encode_padding(self.config.call, self.max_datagram))
    }

    fn dispatch(&mut self, now: Micros, mut datagram: Vec<u8>) -> Vec<u8> {
        let size = datagram.len() + PACKET_OVERHEAD;
        let transport = self.send_log.send(now, size);
        packet::set_transport(&mut datagram, transport);
        self.sent.add(now, size);
        self.stats.datagrams_sent += 1;
        #[expect(
            clippy::cast_precision_loss,
            clippy::cast_possible_truncation,
            reason = "well below a second"
        )]
        let duration = (size as f64 * 8.0 / self.pace() * 1e6) as Micros;
        // Timers are late by a few milliseconds; that may be caught up.
        self.slot = self.slot.max(now - 5 * MS) + duration;
        datagram
    }

    // Receiving

    /// Takes a datagram from the peer.
    ///
    /// # Errors
    ///
    /// Returns [`PacketError`] if it was ignored. The call goes on.
    pub fn handle_datagram(&mut self, now: Duration, datagram: &[u8]) -> Result<(), PacketError> {
        let now = self.advance(now);
        let packet = packet::decode(datagram).and_then(|packet| {
            if packet.call == self.config.call {
                Ok(packet)
            } else {
                Err(PacketError::OtherCall)
            }
        });
        let packet = packet.inspect_err(|_| self.stats.datagrams_refused += 1)?;
        if !self.receive_log.record(packet.transport, now) {
            // A duplicate, which is no error.
            return Ok(());
        }
        self.received.add(now, datagram.len() + PACKET_OVERHEAD);
        match packet.body {
            Body::Audio(audio) => {
                self.unreported += 1;
                self.audio_in.insert(now, &audio);
            }
            Body::Video(video) => {
                self.unreported += 1;
                self.video_in.insert(now, &video);
            }
            Body::Feedback(feedback) => self.handle_report(now, &feedback),
            Body::Padding => self.unreported += 1,
        }
        Ok(())
    }

    fn handle_report(&mut self, now: Micros, report: &Feedback) {
        let digest = self.send_log.evaluate(now, report);
        self.stats.datagrams_lost += u64::from(digest.losses.lost);
        if let Some(rtt) = digest.rtt {
            let smooth = self.rtt.map_or(rtt, |old| old + (rtt - old) / 8);
            self.rtt = Some(smooth);
        }
        if !digest.arrivals.is_empty() {
            self.reported_at = Some(now);
            if let Some(before) = self.silent.take() {
                // Perhaps another path, perhaps a queue that has drained.
                self.rate.resume(now, before);
                self.send_log.forget();
                self.decided_at = None;
            } else {
                self.rate.update(now, &digest, self.rtt());
            }
        }
        if self.rtt() <= REPAIR_RTT {
            let loss = self.rate.losses.outlook(now).loss;
            for &repair in &report.repairs {
                self.video.repair(self.config.call, repair, loss);
            }
        }
        if let Some(stuck) = report.keyframe_after {
            let helped = self.video.last_keyframe().is_some_and(|(frame, at)| {
                frame > stuck || now - at < self.rtt() + REPORT_INTERVAL
            });
            self.keyframe_needed |= !helped;
        }
        if self.peer_video != Some(report.video_on) {
            self.peer_video = Some(report.video_on);
            self.video_in.paused();
        }
    }

    fn report_due(&self, now: Micros) -> Micros {
        let Some(last) = self.report_sent_at else {
            return if self.unreported > 0 {
                now
            } else {
                Micros::MAX
            };
        };
        if self.unreported == 0 {
            return if self.video_in.keyframe_wanted().is_some() {
                last + QUIET_REPORT_INTERVAL
            } else {
                Micros::MAX
            };
        }
        last + if self.unreported >= 10 {
            REPORT_INTERVAL
        } else {
            QUIET_REPORT_INTERVAL
        }
    }

    fn report(&mut self, now: Micros) -> Option<Vec<u8>> {
        let rested = self
            .report_sent_at
            .is_none_or(|at| now - at >= URGENT_REPORT_INTERVAL);
        if !rested {
            return None;
        }
        // Repairs do not wait for the next regular report.
        let repairs = self.video_in.repairs(now, self.rtt());
        if repairs.is_empty() && self.report_due(now) > now {
            return None;
        }
        let capacity = packet::report_capacity(self.max_datagram, repairs.len());
        self.stats.repairs_requested += repairs.len() as u64;
        let mut report = Feedback {
            video_on: self.video_on(),
            keyframe_after: self.video_in.keyframe_wanted(),
            repairs,
            ..Feedback::default()
        };
        self.receive_log.report(now, capacity, &mut report);
        self.report_sent_at = Some(now);
        self.unreported = 0;
        Some(encode_feedback(self.config.call, &report))
    }

    /// The frame to play in the next 20 ms. Call it whenever the sound card
    /// needs more, by its own clock.
    pub fn poll_audio(&mut self, now: Duration) -> AudioPlayout {
        let now = self.advance(now);
        let playout = self.audio_in.poll(now);
        let heard = self
            .audio_in
            .offset()
            .map(|offset| offset + self.output_delay);
        self.video_in.set_audio_offset(heard);
        if let (Some(video), Some(audio)) = (self.video_in.needed_offset(), heard) {
            let base = audio - self.audio_in.extra();
            let extra = if self.peer_video == Some(true) {
                video - base - LIP_SYNC
            } else {
                0
            };
            self.audio_in.set_extra(extra.clamp(0, MAX_AUDIO_WAIT));
        }
        playout
    }

    /// The next video frame to decode and show at once, if one is due. Call
    /// until it returns `None`.
    pub fn poll_video(&mut self, now: Duration) -> Option<VideoFrame> {
        let now = self.advance(now);
        self.video_in.poll(now, self.rtt())
    }

    /// Asks the peer for a keyframe, because the decoder failed. Until it comes,
    /// [`poll_video`](Self::poll_video) returns nothing.
    pub fn request_keyframe(&mut self) {
        self.video_in.restart();
    }

    // Control

    /// The next thing to act on. Call until it returns `None`.
    pub fn poll_event(&mut self, now: Duration) -> Option<Event> {
        let now = self.advance(now);
        self.tick(now);
        if let Some(target) = self.target
            && self
                .announced
                .is_none_or(|announced| target.differs(&announced))
        {
            self.announced = Some(target);
            return Some(Event::Encoder(target));
        }
        if self.peer_video != self.announced_peer_video {
            self.announced_peer_video = self.peer_video;
            return self.peer_video.map(|on| Event::PeerVideo { on });
        }
        let rested = self
            .keyframe_asked_at
            .is_none_or(|at| now - at >= KEYFRAME_INTERVAL);
        if self.keyframe_needed && self.video_on() && !self.is_stalled(now) && rested {
            self.keyframe_needed = false;
            self.keyframe_asked_at = Some(now);
            self.stats.keyframes_requested += 1;
            return Some(Event::KeyframeNeeded);
        }
        None
    }

    /// When to call the poll functions again if nothing else happens.
    #[must_use]
    pub fn next_wakeup(&self) -> Duration {
        let now = self.now;
        if !self.audio_queue.is_empty() {
            return to_duration(now);
        }
        let mut next = self.decided_at.map_or(now, |at| at + DECISION_INTERVAL);
        next = next.min(self.report_due(now));
        if (self.video.has_queued() || self.probe.active.is_some()) && !self.is_stalled(now) {
            next = next.min(self.slot);
        }
        if let Some(at) = self.video_in.wake_at(now) {
            next = next.min(at);
        }
        to_duration(next.max(now))
    }

    fn tick(&mut self, now: Micros) {
        self.notice_silence(now);
        if self
            .decided_at
            .is_some_and(|at| now - at < DECISION_INTERVAL)
        {
            return;
        }
        self.decided_at = Some(now);
        if self.silent.is_some() {
            // The path is dead or hopelessly full: the least that may get through.
            let audio_bitrate = self.allocator.least_audio();
            if let Some(target) = &mut self.target {
                target.audio_bitrate = audio_bitrate;
            }
            return;
        }
        let audio_rate = match self.audio_pushed_at {
            Some(at) if now - at < SECOND => self.audio_rate,
            _ => 0.0,
        };
        let had_video = self.video_on();
        let protection = self.protection(now);
        self.target = Some(self.allocator.decide(
            now,
            self.rate.target(),
            audio_rate,
            self.video_enabled,
            &protection,
        ));
        match (had_video, self.video_on()) {
            (true, false) => {
                self.video.flush();
                self.stats.video_suspensions += u64::from(self.video_enabled);
                self.probe.next = now + self.probe.interval;
            }
            (false, true) => {
                self.keyframe_needed = true;
                self.probe.active = None;
                self.probe.interval = FIRST_PROBE;
            }
            (true, true) if self.backlog() > MAX_BACKLOG => self.drop_video(),
            _ => {}
        }
        self.search_bandwidth(now);
    }

    fn notice_silence(&mut self, now: Micros) {
        let Some(reported_at) = self.reported_at else {
            return;
        };
        if self.silent.is_none() && now - reported_at > 500 * MS + 2 * self.rtt() {
            self.silent = Some(self.rate.target());
            self.decided_at = None;
        }
    }

    fn search_bandwidth(&mut self, now: Micros) {
        if !self.video_enabled || self.video_on() || self.silent.is_some() {
            self.probe.active = None;
            return;
        }
        match self.probe.active {
            Some((ends, before)) => {
                let congested = self.rate.queue() > 30 * MS || self.rate.target() < before;
                if congested {
                    self.probe.active = None;
                    self.probe.next = now + self.probe.interval;
                    self.probe.interval = (self.probe.interval * 2).min(LAST_PROBE);
                } else if now >= ends {
                    // It works: go on until video fits.
                    self.probe.active = Some((now + 2 * SECOND, self.rate.target()));
                }
            }
            None if now >= self.probe.next => {
                self.probe.active = Some((now + 2 * SECOND, self.rate.target()));
            }
            None => {}
        }
    }

    /// Numbers for the call screen and for measurements.
    #[must_use]
    pub fn stats(&self, now: Duration) -> Stats {
        let now = self.now.max(from_duration(now));
        let audio = self.audio_in.counters;
        let video = self.video_in.counters;
        let (received, expected) = self.receive_log.counts();
        let outlook = self.rate.losses.outlook(now);
        let measured = self.rate.losses.since(now - 10 * SECOND);
        let frozen = video.frozen + self.video_in.freeze_now(now);
        Stats {
            path: Some(self.path),
            rtt: self.rtt.map(to_duration),
            queue_delay: to_duration(self.rate.queue()),
            target_bitrate: self.rate.target(),
            sent_bitrate: self.sent.rate(now),
            received_bitrate: self.received.rate(now),
            loss_sent: measured.share(),
            loss_burst: outlook.burst,
            datagrams_received: received,
            datagrams_missing: expected - received,
            encoder: self.target,
            audio_played: audio.played,
            audio_recovered: audio.recovered,
            audio_concealed: audio.concealed,
            audio_late: audio.late,
            audio_dropped: audio.dropped,
            audio_jitter: to_duration(self.audio_in.jitter()),
            audio_buffer: to_duration(self.audio_in.delay()),
            video_shown: video.shown,
            video_skipped: video.skipped,
            video_restored_blocks: video.restored,
            video_freezes: video.freezes + u64::from(self.video_in.freeze_now(now) > 0),
            video_frozen: to_duration(frozen),
            video_frame_rate: self.video_in.frame_rate(),
            video_behind_audio_ms: self.video_in.skew.map(|skew| skew / MS),
            ..self.stats
        }
    }
}

#[cfg(test)]
mod tests {
    use proptest::{collection::vec, prelude::*};

    use super::*;
    use crate::packet::{Repair, Video, encode_video, set_transport};

    const CALL: u16 = 3;

    fn ms(time: u64) -> Duration {
        Duration::from_millis(time)
    }

    fn session() -> Session {
        Session::new(ms(0), Config::new(CALL), PathKind::Direct, 1100)
    }

    fn drain(session: &mut Session, now: Duration) -> Vec<Vec<u8>> {
        std::iter::from_fn(|| session.poll_datagram(now)).collect()
    }

    fn events(session: &mut Session, now: Duration) -> Vec<Event> {
        std::iter::from_fn(|| session.poll_event(now)).collect()
    }

    #[test]
    fn frames_travel_from_one_session_to_the_other() {
        let (mut a, mut b) = (session(), session());
        a.push_audio(ms(0), ms(0), b"sound").expect("accepted");
        a.push_video(ms(0), ms(0), true, b"picture")
            .expect("accepted");
        for datagram in drain(&mut a, ms(5)) {
            b.handle_datagram(ms(5), &datagram).expect("valid");
        }
        let shown = b.poll_video(ms(30)).expect("due");
        assert_eq!(
            (shown.data.as_slice(), shown.keyframe),
            (&b"picture"[..], true)
        );
        let sound = (1..10).find_map(|step| match b.poll_audio(ms(step * 20)) {
            AudioPlayout::Frame { data, .. } => Some(data),
            _ => None,
        });
        assert_eq!(sound.as_deref(), Some(&b"sound"[..]));
    }

    #[test]
    fn unsuitable_frames_are_refused() {
        let mut session = session();
        let too_long = vec![0; MAX_VIDEO_FRAME + 1];
        let push = |session: &mut Session, keyframe, frame: &[u8]| {
            session.push_video(ms(0), ms(0), keyframe, frame)
        };
        assert_eq!(push(&mut session, true, &[]), Err(PushError::Size));
        assert_eq!(push(&mut session, true, &too_long), Err(PushError::Size));
        assert_eq!(
            session.push_audio(ms(0), ms(0), &[0; MAX_AUDIO_FRAME + 1]),
            Err(PushError::Size)
        );
        assert_eq!(
            push(&mut session, false, &[1]),
            Err(PushError::KeyframeNeeded)
        );
        assert!(events(&mut session, ms(0)).contains(&Event::KeyframeNeeded));
        session.set_video_enabled(ms(0), false);
        assert_eq!(push(&mut session, true, &[1]), Err(PushError::VideoOff));
    }

    #[test]
    fn datagrams_of_another_call_are_refused() {
        let mut other = Session::new(ms(0), Config::new(CALL + 1), PathKind::Direct, 1100);
        other.push_audio(ms(0), ms(0), &[1]).expect("accepted");
        let datagram = other.poll_datagram(ms(0)).expect("audio");
        let mut session = session();
        assert_eq!(
            session.handle_datagram(ms(0), &datagram),
            Err(PacketError::OtherCall)
        );
        assert_eq!(session.stats(ms(0)).datagrams_refused, 1);
    }

    #[test]
    fn keyframe_requests_are_limited() {
        let mut session = session();
        let mut asked = 0;
        for step in 0..200_u32 {
            let now = ms(u64::from(step) * 10);
            let mut report = encode_feedback(
                CALL,
                &Feedback {
                    keyframe_after: Some(u32::MAX),
                    ..Feedback::default()
                },
            );
            set_transport(&mut report, step);
            session.handle_datagram(now, &report).expect("valid");
            for event in events(&mut session, now) {
                asked += u32::from(event == Event::KeyframeNeeded);
            }
        }
        // Two seconds, at most one per half a second.
        assert!((3..=4).contains(&asked), "{asked}");
    }

    #[test]
    fn repair_requests_cannot_make_a_flood() {
        let mut session = session();
        let mut sent = 0;
        for step in 0..1000_u32 {
            let now = ms(u64::from(step));
            if step % 33 == 0 {
                let frame = vec![1; 2000];
                let _ = session.push_video(now, now, step == 0, &frame);
            }
            for turn in 0..3 {
                let mut report = encode_feedback(
                    CALL,
                    &Feedback {
                        repairs: vec![
                            Repair {
                                frame: step / 33,
                                block: 0,
                                missing: u8::MAX
                            };
                            packet::MAX_REPAIRS
                        ],
                        ..Feedback::default()
                    },
                );
                set_transport(&mut report, step * 3 + turn);
                session.rtt = Some(10 * MS);
                session.handle_datagram(now, &report).expect("valid");
            }
            sent += drain(&mut session, now).iter().map(Vec::len).sum::<usize>();
        }
        #[expect(clippy::cast_precision_loss, reason = "small")]
        let rate = sent as f64 * 8.0;
        assert!(rate < session.rate.target() * PACE * 1.2, "{rate}");
    }

    #[test]
    fn a_smaller_datagram_limit_applies_at_once() {
        let mut session = session();
        session
            .push_video(ms(0), ms(0), true, &vec![1; 20_000])
            .expect("accepted");
        session.set_max_datagram(700);
        let keyframe = events(&mut session, ms(0)).contains(&Event::KeyframeNeeded);
        assert!(keyframe, "the queued frame is gone");
        session
            .push_video(ms(1), ms(1), true, &vec![1; 20_000])
            .expect("accepted");
        let datagrams = drain(&mut session, ms(100));
        assert!(!datagrams.is_empty());
        assert!(datagrams.iter().all(|datagram| datagram.len() <= 700));
    }

    #[test]
    fn a_clock_that_jumps_back_is_tolerated() {
        let mut session = session();
        session
            .push_audio(ms(500), ms(500), &[1])
            .expect("accepted");
        assert_eq!(drain(&mut session, ms(100)).len(), 1);
        assert!(session.next_wakeup() >= ms(500));
        session
            .push_audio(Duration::MAX, Duration::MAX, &[1])
            .expect("accepted");
        let _ = drain(&mut session, Duration::MAX);
        let _ = session.stats(Duration::MAX);
    }

    /// What a hostile peer may do with one datagram.
    #[derive(Debug, Clone)]
    enum Attack {
        Bytes(Vec<u8>),
        /// A valid header with an arbitrary rest.
        Body(u8, u32, Vec<u8>),
        /// A datagram of a real session with changed bytes.
        Changed(prop::sample::Index, Vec<(prop::sample::Index, u8)>),
        Shard(u32, u32, bool, u16, u8, u8),
        Report(u32, i64, i64, Option<u32>, Vec<Option<i64>>),
    }

    fn attack() -> impl Strategy<Value = Attack> {
        let near_or_any = || prop_oneof![0u32..500, any::<u32>()];
        prop_oneof![
            vec(any::<u8>(), 0..200).prop_map(Attack::Bytes),
            (1u8..5, near_or_any(), vec(any::<u8>(), 0..200))
                .prop_map(|(kind, number, rest)| Attack::Body(kind, number, rest)),
            (
                any::<prop::sample::Index>(),
                vec(any::<(prop::sample::Index, u8)>(), 0..4)
            )
                .prop_map(|(which, changes)| Attack::Changed(which, changes)),
            (
                near_or_any(),
                any::<u32>(),
                any::<bool>(),
                1u16..1024,
                any::<u8>(),
                any::<u8>()
            )
                .prop_map(|(f, c, k, s, b, i)| Attack::Shard(f, c, k, s, b, i)),
            (
                near_or_any(),
                0..crate::time::LIMIT,
                0i64..1 << 32,
                any::<Option<u32>>(),
                vec(prop::option::of(0i64..2_000_000), 0..100),
            )
                .prop_map(|(f, base, hold, key, a)| Attack::Report(f, base, hold, key, a)),
        ]
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]

        /// Nothing a peer sends causes a panic, a flood or growing memory.
        #[test]
        fn a_hostile_peer_cannot_break_the_session(
            attacks in vec((attack(), 0u64..60), 1..200),
        ) {
            let (mut victim, mut honest) = (session(), session());
            let mut recorded = Vec::new();
            for step in 0..20_u64 {
                let _ = honest.push_audio(ms(step * 20), ms(step * 20), &[1; 80]);
                let _ = honest.push_video(ms(step * 20), ms(step * 20), step % 7 == 0, &[1; 3000]);
                recorded.extend(drain(&mut honest, ms(step * 20)));
            }
            let mut time = 0;
            let mut transport = 0;
            let mut sent = 0;
            for (attack, pause) in attacks {
                time += pause;
                transport += 1;
                let now = ms(time);
                let mut datagram = match attack {
                    Attack::Bytes(bytes) => bytes,
                    Attack::Body(kind, number, rest) => {
                        let mut out = vec![packet::VERSION << 4 | kind];
                        out.extend(CALL.to_be_bytes());
                        out.extend(number.to_be_bytes());
                        out.extend(rest);
                        out
                    }
                    Attack::Changed(which, changes) => {
                        let mut out = which.get(&recorded).clone();
                        for (place, value) in changes {
                            let place = place.index(out.len());
                            out[place] = value;
                        }
                        out
                    }
                    Attack::Shard(frame, capture_ms, keyframe, shards, block, index) => {
                        let len = u32::from(shards) * 400;
                        let info = packet::FrameInfo { frame, capture_ms, keyframe, len, shards };
                        let shard = &[9; 400];
                        let mut out = encode_video(CALL, &Video { info, block, index, shard });
                        set_transport(&mut out, transport);
                        out
                    }
                    Attack::Report(first, base, hold, keyframe_after, offsets) => {
                        let arrivals = offsets.iter().map(|o| o.map(|o| base + o)).collect();
                        let mut out = encode_feedback(CALL, &Feedback {
                            first, hold, keyframe_after, arrivals,
                            repairs: vec![Repair { frame: first, block: 0, missing: 0 }],
                            ..Feedback::default()
                        });
                        set_transport(&mut out, transport);
                        out
                    }
                };
                datagram.truncate(MAX_DATAGRAM);
                let _ = victim.handle_datagram(now, &datagram);
                let _ = victim.push_audio(now, now, &[1; 80]);
                let _ = victim.push_video(now, now, true, &[1; 3000]);
                sent += drain(&mut victim, now).len();
                let _ = events(&mut victim, now);
                let _ = victim.poll_audio(now);
                while victim.poll_video(now).is_some() {}
                prop_assert!(victim.next_wakeup() >= now);
                let stats = victim.stats(now);
                let ceiling = f64::from(Config::new(CALL).direct_ceiling);
                prop_assert!(stats.target_bitrate >= crate::rate::FLOOR);
                prop_assert!(stats.target_bitrate <= ceiling);
            }
            // The rate limit also holds for the datagrams caused by the attack.
            let most = 12e6 * PACE * seconds(from_duration(ms(time)) + 20 * MS) / 8.0 / 100.0;
            #[expect(clippy::cast_precision_loss, reason = "small")]
            let sent = sent as f64;
            prop_assert!(sent <= most + 600.0, "{sent} {most}");
        }
    }
}
