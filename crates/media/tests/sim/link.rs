//! One direction of a bad network: bottleneck, queue, delay, jitter and loss.
//!
//! It has no clock and carries any bytes, so it serves the simulation as well as
//! the measurements of real connections in `connect-call`.

#![allow(
    dead_code,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    clippy::missing_panics_doc,
    clippy::must_use_candidate,
    reason = "test code; not every test uses everything"
)]

use std::{cmp::Reverse, collections::BinaryHeap};

/// Microseconds of simulated time.
pub type Time = i64;
pub const MS: Time = 1000;
pub const SECOND: Time = 1_000_000;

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
    /// How fast that delay changes.
    pub jitter_slot: Time,
    /// Mean time between two pauses of a radio, shortest and longest pause.
    /// Nothing arrives in a pause, and everything at once after it.
    pub pause: (Time, Time, Time),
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
            jitter_slot: 10 * MS,
            pause: (0, 0, 0),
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

    pub fn pause(mut self, every: Time, shortest: Time, longest: Time) -> Self {
        self.pause = (every, shortest, longest);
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

type Flight = Reverse<(Time, u64, usize, Vec<u8>)>;

pub struct Link {
    pub shape: Shape,
    /// Bytes that lower layers add to each datagram.
    overhead: usize,
    rng: Rng,
    /// When the bottleneck has sent everything queued.
    busy_until: Time,
    latest: Time,
    jitter: (Time, Time, Time),
    /// Start and end of the latest pause.
    paused: (Time, Time),
    in_burst: bool,
    flight: BinaryHeap<Flight>,
    count: u64,
    /// Delivered bytes by flow, for shares.
    pub delivered: Vec<(Time, usize, usize)>,
}

impl Link {
    pub fn new(shape: Shape, seed: u64, overhead: usize) -> Self {
        Self {
            shape,
            overhead,
            rng: Rng::new(seed),
            busy_until: 0,
            latest: 0,
            jitter: (0, 0, 0),
            paused: (0, 0),
            in_burst: false,
            flight: BinaryHeap::new(),
            count: 0,
            delivered: Vec::new(),
        }
    }

    /// Replaces the path. What is on its way still arrives.
    pub fn reshape(&mut self, now: Time, shape: Shape, same_path: bool) {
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
        let length = self.shape.jitter_slot;
        let slot = now / length;
        if slot != self.jitter.0 {
            let next = (self.rng.unit() * self.shape.jitter as f64) as Time;
            self.jitter = (slot, self.jitter.2, next);
        }
        let part = now % length;
        self.jitter.1 + (self.jitter.2 - self.jitter.1) * part / length
    }

    /// When a datagram gets through that would arrive at the given time.
    fn after_pause(&mut self, arrival: Time) -> Time {
        let (every, shortest, longest) = self.shape.pause;
        if every == 0 {
            return arrival;
        }
        while arrival >= self.paused.1 {
            let start = self.paused.1 + ((0.5 + self.rng.unit()) * every as f64) as Time;
            let length = shortest + (self.rng.unit() * (longest - shortest) as f64) as Time;
            self.paused = (start, start + length);
            if arrival < start {
                break;
            }
        }
        if arrival >= self.paused.0 {
            self.paused.1
        } else {
            arrival
        }
    }

    pub fn send(&mut self, now: Time, flow: usize, datagram: Vec<u8>) {
        let start = self.busy_until.max(now);
        if self.shape.down || start - now > self.shape.queue {
            return;
        }
        let bits = (datagram.len() + self.overhead) as f64 * 8.0;
        self.busy_until = start + (bits / self.shape.rate * 1e6) as Time;
        if self.lost() {
            return;
        }
        let arrival = self.busy_until + self.shape.delay + self.jitter(now);
        let mut arrival = self.after_pause(arrival);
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

    pub fn receive(&mut self, now: Time) -> Option<(usize, Vec<u8>)> {
        if self.flight.peek()?.0.0 > now {
            return None;
        }
        let Reverse((_, _, flow, datagram)) = self.flight.pop()?;
        let size = datagram.len() + self.overhead;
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
}
