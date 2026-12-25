//! A deterministic simulation of calls over bad networks.
//!
//! Time advances in steps of one millisecond. The same seed gives the same
//! result on every machine. Encoders are imitated: frames have realistic sizes
//! and contents that can be checked, but no sound or picture in them.

#![allow(
    dead_code,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    clippy::missing_panics_doc,
    clippy::must_use_candidate,
    reason = "test code; not every test uses everything"
)]

use std::{
    cmp::Reverse,
    collections::{BTreeSet, BinaryHeap, VecDeque},
    time::Duration,
};

use connect_media::{
    AudioPlayout, Config, EncoderTarget, Event, PathKind, PushError, Session, VideoStep,
};

/// Microseconds of simulated time.
pub type Time = i64;
pub const MS: Time = 1000;
pub const SECOND: Time = 1_000_000;

/// Added to every datagram by QUIC, UDP and IP.
const OVERHEAD: usize = 64;
pub const MAX_DATAGRAM: usize = 1100;

/// xorshift64*: small, and enough for a simulation.
#[derive(Debug, Clone)]
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1)
    }

    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    /// From 0 to 1.
    pub fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1_u64 << 53) as f64
    }

    pub fn chance(&mut self, probability: f64) -> bool {
        self.unit() < probability
    }
}

#[derive(Debug, Clone, Copy)]
pub enum Loss {
    None,
    /// Each datagram independently.
    Random(f64),
    /// The same share on average, but in groups of this mean length.
    Bursts(f64, f64),
}

/// One direction of a network path.
#[derive(Debug, Clone, Copy)]
pub struct Shape {
    /// Bits per second at the bottleneck.
    pub rate: f64,
    /// Longest queue at the bottleneck; beyond that datagrams are dropped.
    pub queue: Time,
    pub delay: Time,
    /// Additional delay varies between zero and this, changing every 10 ms.
    pub jitter: Time,
    pub loss: Loss,
    pub duplicates: f64,
    /// Share of datagrams delayed by 20 ms so that others overtake them.
    pub reordered: f64,
    pub down: bool,
}

impl Shape {
    pub fn new(mbits: f64, round_trip_ms: i64) -> Self {
        Self {
            rate: mbits * 1e6,
            queue: 200 * MS,
            delay: round_trip_ms * MS / 2,
            jitter: 4 * MS,
            loss: Loss::None,
            duplicates: 0.0,
            reordered: 0.0,
            down: false,
        }
    }

    pub fn loss(mut self, loss: Loss) -> Self {
        self.loss = loss;
        self
    }

    pub fn jitter(mut self, jitter: Time) -> Self {
        self.jitter = jitter;
        self
    }

    pub fn queue(mut self, queue: Time) -> Self {
        self.queue = queue;
        self
    }

    pub fn down(mut self) -> Self {
        self.down = true;
        self
    }
}

/// Stands for the download instead of a call.
const TCP_FLOW: usize = usize::MAX;

type Flight = Reverse<(Time, u64, usize, Vec<u8>)>;

pub struct Link {
    pub shape: Shape,
    rng: Rng,
    /// When the bottleneck has sent everything queued.
    busy_until: Time,
    latest: Time,
    jitter: (Time, Time, Time),
    in_burst: bool,
    flight: BinaryHeap<Flight>,
    count: u64,
    /// Delivered bytes by flow, for shares.
    pub delivered: Vec<(Time, usize, usize)>,
}

impl Link {
    fn new(shape: Shape, seed: u64) -> Self {
        Self {
            shape,
            rng: Rng::new(seed),
            busy_until: 0,
            latest: 0,
            jitter: (0, 0, 0),
            in_burst: false,
            flight: BinaryHeap::new(),
            count: 0,
            delivered: Vec::new(),
        }
    }

    /// Replaces the path. What is on its way still arrives.
    fn reshape(&mut self, now: Time, shape: Shape, same_path: bool) {
        let queued = (self.busy_until - now).max(0) as f64 * self.shape.rate;
        self.busy_until = if same_path {
            now + (queued / shape.rate) as Time
        } else {
            now
        };
        if !same_path {
            self.latest = now;
        }
        self.shape = shape;
    }

    fn lost(&mut self) -> bool {
        match self.shape.loss {
            Loss::None => false,
            Loss::Random(share) => self.rng.chance(share),
            Loss::Bursts(share, length) => {
                let change = if self.in_burst {
                    1.0 / length
                } else {
                    share / (1.0 - share) / length
                };
                self.in_burst ^= self.rng.chance(change);
                self.in_burst
            }
        }
    }

    /// Jitter moves in a line between random points 10 ms apart: a real queue
    /// does not jump between two datagrams.
    fn jitter(&mut self, now: Time) -> Time {
        let slot = now / (10 * MS);
        if slot != self.jitter.0 {
            let next = (self.rng.unit() * self.shape.jitter as f64) as Time;
            self.jitter = (slot, self.jitter.2, next);
        }
        let part = now % (10 * MS);
        self.jitter.1 + (self.jitter.2 - self.jitter.1) * part / (10 * MS)
    }

    fn send(&mut self, now: Time, flow: usize, datagram: Vec<u8>) {
        let start = self.busy_until.max(now);
        if self.shape.down || start - now > self.shape.queue {
            return;
        }
        let bits = (datagram.len() + OVERHEAD) as f64 * 8.0;
        self.busy_until = start + (bits / self.shape.rate * 1e6) as Time;
        if self.lost() {
            return;
        }
        let mut arrival = self.busy_until + self.shape.delay + self.jitter(now);
        if self.rng.chance(self.shape.reordered) {
            arrival += 20 * MS;
        } else {
            arrival = arrival.max(self.latest);
            self.latest = arrival;
        }
        if self.rng.chance(self.shape.duplicates) {
            self.push(arrival + 3 * MS, flow, datagram.clone());
        }
        self.push(arrival, flow, datagram);
    }

    fn push(&mut self, arrival: Time, flow: usize, datagram: Vec<u8>) {
        self.count += 1;
        self.flight
            .push(Reverse((arrival, self.count, flow, datagram)));
    }

    fn receive(&mut self, now: Time) -> Option<(usize, Vec<u8>)> {
        if self.flight.peek()?.0.0 > now {
            return None;
        }
        let Reverse((_, _, flow, datagram)) = self.flight.pop()?;
        let size = datagram.len() + OVERHEAD;
        self.delivered.push((now, flow, size));
        Some((flow, datagram))
    }

    /// Mean delivery rate of a flow in bits per second.
    pub fn throughput(&self, flow: usize, from: Time, to: Time) -> f64 {
        let bytes: usize = self
            .delivered
            .iter()
            .filter(|(at, f, _)| *f == flow && (from..to).contains(at))
            .map(|(_, _, size)| size)
            .sum();
        bytes as f64 * 8.0 / ((to - from) as f64 / 1e6)
    }

    pub fn tcp_throughput(&self, from: Time, to: Time) -> f64 {
        self.throughput(TCP_FLOW, from, to)
    }
}

/// A played audio frame.
#[derive(Debug, Clone, Copy)]
struct Heard {
    captured: Time,
    at: Time,
}

/// A shown video frame.
#[derive(Debug, Clone, Copy)]
struct Shown {
    captured: Time,
    at: Time,
    height: u32,
    bytes: usize,
    /// Delay of the sound playing at that moment.
    sound_delay: Option<Time>,
}

/// One side of a call with its imitated encoders and devices.
pub struct Device {
    pub session: Session,
    rng: Rng,
    clock_start: Time,
    /// Deviation of all its clocks, in parts per million.
    drift: f64,
    wakeup: Time,

    pub target: Option<EncoderTarget>,
    next_picture: Time,
    encoding: VecDeque<(Time, Time, bool, Vec<u8>)>,
    keyframe: bool,
    encoded_step: Option<VideoStep>,
    video_number: u32,
    /// Follow the speed suggested by the jitter buffer.
    pub stretches: bool,
    next_sound: Time,
    next_play: Time,

    audio_sent: Vec<Time>,
    heard: Vec<Heard>,
    shown: Vec<Shown>,
    last_shown: Option<u32>,
    pub peer_video: Option<bool>,
    /// Video being off, with the time of the change.
    pub video_switches: Vec<(Time, bool)>,
}

const VIDEO_META: usize = 17;

impl Device {
    fn new(seed: u64, config: Config, path: PathKind, clock_start: Time, drift: f64) -> Self {
        let mut device = Self {
            session: Session::new(Duration::ZERO, config, path, MAX_DATAGRAM),
            rng: Rng::new(seed),
            clock_start,
            drift,
            wakeup: 0,
            target: None,
            next_picture: 0,
            encoding: VecDeque::new(),
            keyframe: false,
            encoded_step: None,
            video_number: 0,
            stretches: true,
            next_sound: 0,
            next_play: 7 * MS,
            audio_sent: Vec::new(),
            heard: Vec::new(),
            shown: Vec::new(),
            last_shown: None,
            peer_video: None,
            video_switches: Vec::new(),
        };
        device.session = Session::new(device.clock(0), config, path, MAX_DATAGRAM);
        device
    }

    pub fn clock(&self, now: Time) -> Duration {
        let local = self.clock_start + now + (now as f64 * self.drift / 1e6) as Time;
        Duration::from_micros(local as u64)
    }

    /// A time span on this device's clock, in simulated time.
    fn span(&self, local: f64) -> Time {
        (local / (1.0 + self.drift / 1e6)).round() as Time
    }

    fn capture(&mut self, now: Time) {
        let clock = self.clock(now);
        if now >= self.next_sound {
            self.next_sound += self.span(20_000.0);
            let bitrate = self.target.map_or(24_000, |t| t.audio_bitrate) as usize;
            let mut frame = vec![0; bitrate / 400];
            frame[..8].copy_from_slice(&now.to_be_bytes());
            self.session
                .push_audio(clock, clock, &frame)
                .expect("audio is always accepted");
            self.audio_sent.push(now);
            self.wakeup = now;
        }
        if now >= self.next_picture {
            self.take_picture(now);
        }
        while (self.encoding.front()).is_some_and(|(ready, ..)| *ready <= now) {
            let (_, captured, keyframe, frame) = self.encoding.pop_front().expect("not empty");
            let captured = self.clock(captured);
            match self.session.push_video(clock, captured, keyframe, &frame) {
                Ok(()) | Err(PushError::VideoOff) => {}
                Err(PushError::KeyframeNeeded) => self.keyframe = true,
                Err(error) => panic!("video refused: {error}"),
            }
            self.wakeup = now;
        }
    }

    fn take_picture(&mut self, now: Time) {
        let video = self.target.and_then(|target| target.video);
        let rate = video.map_or(30, |video| video.step.frame_rate());
        self.next_picture = now.max(self.next_picture) + self.span(1e6 / f64::from(rate));
        let Some(video) = video else {
            self.encoded_step = None;
            return;
        };
        if !self.session.video_ready(self.clock(now)) {
            return;
        }
        let keyframe = self.keyframe || self.encoded_step != Some(video.step);
        self.keyframe = false;
        self.encoded_step = Some(video.step);
        let mean = f64::from(video.bitrate) / f64::from(rate) / 8.0;
        let size = if keyframe {
            (mean * 6.0).min(video.max_keyframe_len as f64)
        } else {
            mean * (0.7 + 0.6 * self.rng.unit())
        };
        let mut frame = vec![self.video_number as u8; (size as usize).max(VIDEO_META)];
        frame[..8].copy_from_slice(&now.to_be_bytes());
        frame[8..12].copy_from_slice(&self.video_number.to_be_bytes());
        frame[12..16].copy_from_slice(&video.step.height().to_be_bytes());
        self.video_number += 1;
        // Encoding takes 8 ms.
        self.encoding
            .push_back((now + 8 * MS, now, keyframe, frame));
    }

    fn play(&mut self, now: Time) {
        let clock = self.clock(now);
        if now >= self.next_play {
            let mut speed = 1.0;
            if let AudioPlayout::Frame { data, speed: s } = self.session.poll_audio(clock) {
                let captured = Time::from_be_bytes(data[..8].try_into().expect("8 bytes"));
                self.heard.push(Heard { captured, at: now });
                if self.stretches {
                    speed = f64::from(s);
                }
            }
            self.next_play += self.span(20_000.0 / speed);
        }
        while let Some(frame) = self.session.poll_video(clock) {
            let data = &frame.data;
            let captured = Time::from_be_bytes(data[..8].try_into().expect("8 bytes"));
            let number = u32::from_be_bytes(data[8..12].try_into().expect("4 bytes"));
            let height = u32::from_be_bytes(data[12..16].try_into().expect("4 bytes"));
            assert!(data[16..].iter().all(|b| *b == number as u8), "damaged");
            // A decoder needs every frame since the last keyframe.
            if !frame.keyframe {
                assert_eq!(self.last_shown, Some(number - 1), "missing reference");
            }
            self.last_shown = Some(number);
            self.shown.push(Shown {
                captured,
                at: now,
                height,
                bytes: data.len(),
                sound_delay: self.heard.last().map(|heard| heard.at - heard.captured),
            });
        }
    }

    fn events(&mut self, now: Time) {
        while let Some(event) = self.session.poll_event(self.clock(now)) {
            match event {
                Event::Encoder(target) => {
                    let had = self.target.is_none_or(|target| target.video.is_some());
                    if had != target.video.is_some() {
                        self.video_switches.push((now, target.video.is_some()));
                    }
                    self.target = Some(target);
                }
                Event::KeyframeNeeded => self.keyframe = true,
                Event::PeerVideo { on } => self.peer_video = Some(on),
                other => panic!("unknown event {other:?}"),
            }
        }
    }

    pub fn first_sound(&self) -> Option<Time> {
        self.heard.first().map(|heard| heard.at)
    }

    pub fn first_picture(&self) -> Option<Time> {
        self.shown.first().map(|shown| shown.at)
    }
}

/// A download over TCP (Reno) on the same link.
struct Tcp {
    window: f64,
    threshold: f64,
    in_flight: BTreeSet<u64>,
    next: u64,
    /// Confirmations on the way back.
    acks: VecDeque<(Time, u64)>,
    reduced_at: Time,
}

impl Tcp {
    fn step(&mut self, now: Time, link: &mut Link) {
        let round_trip = 2 * link.shape.delay + link.shape.queue;
        while let Some((_, number)) = self.acks.front().copied().filter(|(at, _)| *at <= now) {
            self.acks.pop_front();
            self.in_flight.remove(&number);
            self.window += if self.window < self.threshold {
                1.0
            } else {
                1.0 / self.window
            };
            // Three later confirmations prove a loss.
            while let Some(&oldest) = self.in_flight.first() {
                if oldest + 3 >= number {
                    break;
                }
                self.in_flight.remove(&oldest);
                if now - self.reduced_at > round_trip {
                    self.window = (self.window / 2.0).max(2.0);
                    self.threshold = self.window;
                    self.reduced_at = now;
                }
            }
        }
        while (self.in_flight.len() as f64) < self.window {
            let mut segment = vec![0; 1350];
            segment[..8].copy_from_slice(&self.next.to_be_bytes());
            link.send(now, TCP_FLOW, segment);
            self.in_flight.insert(self.next);
            self.next += 1;
        }
    }
}

/// Calls between one place `a` and another place `b`, sharing both directions.
pub struct World {
    pub now: Time,
    /// From `a` to `b`, and back.
    pub links: [Link; 2],
    pub calls: Vec<[Device; 2]>,
    tcp: Option<Tcp>,
}

impl World {
    pub fn new(seed: u64, there: Shape, back: Shape) -> Self {
        Self {
            now: 0,
            links: [Link::new(there, seed + 1), Link::new(back, seed + 2)],
            calls: Vec::new(),
            tcp: None,
        }
    }

    /// One call with video from `a` to `b` and audio both ways.
    pub fn call(seed: u64, shape: Shape, path: PathKind) -> Self {
        let mut world = Self::new(seed, shape, shape);
        world.add_call(seed, Config::new(1), path, [0.0, 0.0]);
        world.calls[0][1]
            .session
            .set_video_enabled(Duration::ZERO, false);
        world
    }

    pub fn add_call(&mut self, seed: u64, config: Config, path: PathKind, drift: [f64; 2]) {
        let seed = seed * 100 + self.calls.len() as u64 * 10;
        // The clocks of the two devices have nothing in common.
        self.calls.push([
            Device::new(seed + 3, config, path, 5 * SECOND, drift[0]),
            Device::new(seed + 4, config, path, 86_400 * SECOND, drift[1]),
        ]);
    }

    pub fn start_download(&mut self) {
        self.tcp = Some(Tcp {
            window: 10.0,
            threshold: f64::MAX,
            in_flight: BTreeSet::new(),
            next: 0,
            acks: VecDeque::new(),
            reduced_at: 0,
        });
    }

    /// Changes the network under the calls without telling them.
    pub fn reshape(&mut self, shape: Shape) {
        for link in &mut self.links {
            link.reshape(self.now, shape, true);
        }
    }

    /// Moves the calls to another path and tells them, as the network layer does.
    pub fn switch_path(&mut self, shape: Shape, kind: PathKind) {
        for link in &mut self.links {
            link.reshape(self.now, shape, false);
        }
        for device in self.calls.iter_mut().flatten() {
            device.session.set_path(device.clock(self.now), kind);
            device.wakeup = self.now;
        }
    }

    pub fn run(&mut self, duration: Time) {
        let end = self.now + duration;
        while self.now < end {
            self.step();
            self.now += MS;
        }
    }

    fn step(&mut self) {
        let now = self.now;
        for (direction, link) in self.links.iter_mut().enumerate() {
            while let Some((flow, datagram)) = link.receive(now) {
                if flow == TCP_FLOW {
                    if let Some(tcp) = &mut self.tcp {
                        let number = u64::from_be_bytes(datagram[..8].try_into().expect("8"));
                        tcp.acks.push_back((now + link.shape.delay, number));
                    }
                    continue;
                }
                let receiver = &mut self.calls[flow][1 - direction];
                let clock = receiver.clock(now);
                receiver
                    .session
                    .handle_datagram(clock, &datagram)
                    .expect("a valid datagram");
                receiver.wakeup = now;
            }
        }
        if let Some(tcp) = &mut self.tcp {
            tcp.step(now, &mut self.links[0]);
        }
        for (flow, call) in self.calls.iter_mut().enumerate() {
            for (side, device) in call.iter_mut().enumerate() {
                device.capture(now);
                // Between wakeups the session must have nothing to do.
                if now >= device.wakeup {
                    while let Some(datagram) = device.session.poll_datagram(device.clock(now)) {
                        assert!(datagram.len() <= MAX_DATAGRAM);
                        self.links[side].send(now, flow, datagram);
                    }
                    device.events(now);
                }
                device.play(now);
                let next = device.session.next_wakeup();
                let wait = next.saturating_sub(device.clock(now));
                device.wakeup = now + device.span(wait.as_micros() as f64).max(MS);
            }
        }
    }

    /// What `b` heard of the first call.
    pub fn audio(&self, from: Time, to: Time) -> AudioReport {
        let [a, b] = &self.calls[0];
        AudioReport::new(a, b, from, to)
    }

    /// What `b` saw of the first call.
    pub fn video(&self, from: Time, to: Time) -> VideoReport {
        VideoReport::new(&self.calls[0][1], from, to)
    }
}

fn percentile(values: &mut [Time], share: f64) -> f64 {
    values.sort_unstable();
    let index = (values.len().saturating_sub(1) as f64 * share) as usize;
    values
        .get(index)
        .map_or(f64::NAN, |value| *value as f64 / 1e3)
}

/// How well speech got through. Times in milliseconds.
#[derive(Debug, Clone, Copy)]
pub struct AudioReport {
    /// Share of the frames captured in the period that were played.
    pub delivered: f64,
    /// Longest time without new sound.
    pub longest_gap: f64,
    /// From microphone to loudspeaker, without devices and codec.
    pub delay_p50: f64,
    pub delay_p95: f64,
}

impl AudioReport {
    pub fn new(sender: &Device, receiver: &Device, from: Time, to: Time) -> Self {
        let sent = sender
            .audio_sent
            .iter()
            .filter(|at| (from..to).contains(at))
            .count();
        let heard: Vec<&Heard> = receiver
            .heard
            .iter()
            .filter(|heard| (from..to).contains(&heard.captured))
            .collect();
        let mut delays: Vec<Time> = heard
            .iter()
            .map(|heard| heard.at - heard.captured)
            .collect();
        let gap = heard
            .windows(2)
            .map(|pair| pair[1].at - pair[0].at - 20 * MS)
            .max();
        Self {
            delivered: heard.len() as f64 / sent.max(1) as f64,
            longest_gap: gap.map_or(f64::INFINITY, |gap| gap.max(0) as f64 / 1e3),
            delay_p50: percentile(&mut delays, 0.5),
            delay_p95: percentile(&mut delays, 0.95),
        }
    }
}

/// How smooth video was. Times in milliseconds.
#[derive(Debug, Clone, Copy)]
pub struct VideoReport {
    pub frames: usize,
    /// Computed here from the display times, independently of the session's own
    /// statistics, with the definition of `FREEZE_MARGIN`.
    pub freezes: usize,
    pub longest_gap: f64,
    pub delay_p50: f64,
    pub delay_p95: f64,
    /// Share of the frames with 1080 lines.
    pub full_hd: f64,
    /// Mean bitrate of the encoded frames, in Mbit/s.
    pub mbits: f64,
    /// How far the picture lags behind the sound: nearly the least and the most.
    pub behind_sound: (f64, f64),
}

impl VideoReport {
    pub fn new(receiver: &Device, from: Time, to: Time) -> Self {
        let shown: Vec<&Shown> = receiver
            .shown
            .iter()
            .filter(|shown| (from..to).contains(&shown.at))
            .collect();
        let mut times: Vec<Time> = vec![from];
        times.extend(shown.iter().map(|shown| shown.at));
        times.push(to);
        let gaps: Vec<Time> = times.windows(2).map(|pair| pair[1] - pair[0]).collect();
        let freezes = (0..gaps.len())
            .filter(|&i| {
                let before = &gaps[i.saturating_sub(30)..i];
                let count = Time::try_from(before.len().max(1)).expect("at most 30");
                let mean = before.iter().sum::<Time>() / count;
                gaps[i] > (3 * mean).max(mean + 150 * MS)
            })
            .count();
        let mut delays: Vec<Time> = shown
            .iter()
            .map(|shown| shown.at - shown.captured)
            .collect();
        let mut behind: Vec<Time> = shown
            .iter()
            .filter_map(|shown| Some(shown.at - shown.captured - shown.sound_delay?))
            .collect();
        let behind_sound = (percentile(&mut behind, 0.02), percentile(&mut behind, 0.98));
        let full_hd = shown.iter().filter(|shown| shown.height >= 1080).count();
        let bytes: usize = shown.iter().map(|shown| shown.bytes).sum();
        Self {
            frames: shown.len(),
            freezes,
            longest_gap: gaps.iter().max().map_or(0.0, |gap| *gap as f64 / 1e3),
            delay_p50: percentile(&mut delays, 0.5),
            delay_p95: percentile(&mut delays, 0.95),
            full_hd: full_hd as f64 / shown.len().max(1) as f64,
            mbits: bytes as f64 * 8.0 / (to - from) as f64,
            behind_sound,
        }
    }
}
