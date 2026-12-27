//! Bandwidth estimation and congestion control.
//!
//! Two signs of congestion are followed:
//!
//! - **Delay.** The lowest one-way delay of the last moments is compared with
//!   the lowest of the last fifteen seconds. The difference is a queue that does
//!   not drain. Using the lowest value ignores jitter, and using a difference
//!   ignores the unknown offset between the two clocks.
//! - **Loss.** Radio links lose datagrams at any rate, so loss alone proves
//!   nothing. When it rises, the rate is lowered once as a trial. If the loss
//!   follows, the rate was the cause. If not, it is a property of the path, and
//!   the old rate is restored.

#![expect(
    clippy::cast_precision_loss,
    reason = "byte counts and microseconds are far below 2^52"
)]

use std::collections::VecDeque;

use crate::{
    feedback::{Arrival, Digest},
    loss::{LossMeter, Losses},
    time::{MS, Micros, SECOND, seconds},
};

/// The rate never goes below this: audio with one copy.
pub(crate) const FLOOR: f64 = 80_000.0;
/// Rate at the start. Low enough not to flood a slow link before the first
/// reports are back.
const START: f64 = 600_000.0;
/// Highest rate to begin with on another path.
const RESTART: f64 = 1_200_000.0;

const BASE_BUCKET: Micros = SECOND;
const BASE_MEMORY: Micros = 15 * SECOND;
/// Arrivals that tell the standing queue.
const QUEUE_WINDOW: Micros = 100 * MS;
/// Arrivals that tell the delivery rate.
const RATE_WINDOW: Micros = 400 * MS;
/// More than arrive in that time at 50 Mbit/s.
const MAX_RECENT: usize = 2048;
const QUEUE_LIMIT: Micros = 30 * MS;
const MAX_QUEUE_LIMIT: Micros = 250 * MS;
/// How many times its usual swing the delay may rise before it counts as a queue.
const SWINGS: f64 = 2.0;
/// The swing is a mean over about this many seconds.
const SWING_MEMORY: f64 = 3.0;
/// How long the capacity found at a congestion is trusted.
const CAPACITY_MEMORY: Micros = 10 * SECOND;
/// Decreases after which the queue is somebody else's: it does not drain, or it
/// comes back although the rate is still lower than before.
const FUTILE: u32 = 5;
/// The largest loss that is accepted as a property of the path.
const MAX_INHERENT: f64 = 0.35;

#[derive(Debug)]
struct Trial {
    before: Losses,
    rate: f64,
    ends: Micros,
}

#[derive(Debug)]
pub(crate) struct RateControl {
    target: f64,
    ceiling: f64,
    /// Lowest delay in each of the last seconds, by arrival time.
    base: VecDeque<(Micros, Micros)>,
    recent: VecDeque<Arrival>,
    first_arrival: Option<Micros>,
    standing: Micros,
    /// Mean difference between the lowest delay of [`QUEUE_WINDOW`] and that of
    /// [`RATE_WINDOW`].
    swing: f64,
    queue_limit: Micros,
    /// No congestion was met on this path yet.
    startup: bool,
    /// Delivery rate at the last congestion.
    capacity: Option<f64>,
    decreased_at: Micros,
    queue_at_decrease: Micros,
    futile: u32,
    /// Delivery rate at the second of these decreases. The first is measured
    /// too high when the link has just become narrow.
    found: f64,
    calm_since: Micros,
    inherent: f64,
    trial: Option<Trial>,
    updated_at: Micros,
    pub losses: LossMeter,
}

impl RateControl {
    pub fn new(ceiling: f64) -> Self {
        Self {
            target: START.min(ceiling.max(FLOOR)),
            ceiling: ceiling.max(FLOOR),
            base: VecDeque::new(),
            recent: VecDeque::new(),
            first_arrival: None,
            standing: 0,
            swing: 0.0,
            queue_limit: QUEUE_LIMIT,
            startup: true,
            capacity: None,
            decreased_at: -SECOND,
            queue_at_decrease: 0,
            futile: 0,
            found: 0.0,
            calm_since: 0,
            inherent: 0.0,
            trial: None,
            updated_at: 0,
            losses: LossMeter::default(),
        }
    }

    /// Total rate to send at, in bits per second.
    pub fn target(&self) -> f64 {
        self.target
    }

    /// Queueing delay that this or another sender causes.
    pub fn queue(&self) -> Micros {
        self.standing
    }

    /// Whether that delay is more than what this path always has.
    pub fn has_queue(&self) -> bool {
        self.standing > self.queue_limit
    }

    pub fn set_ceiling(&mut self, ceiling: f64) {
        self.ceiling = ceiling.max(FLOOR);
        self.target = self.target.min(self.ceiling);
    }

    /// Forgets the old path. Its delay, loss and capacity say nothing about the
    /// new one.
    pub fn restart(&mut self, now: Micros) {
        let start = (self.target / 4.0).clamp(START, RESTART).min(self.ceiling);
        *self = Self {
            target: start,
            updated_at: now,
            ..Self::new(self.ceiling)
        };
    }

    /// The peer is heard again. `before` is the target before the silence.
    pub fn resume(&mut self, now: Micros, before: f64) {
        let start = (before / 2.0).clamp(FLOOR, START).min(self.ceiling);
        self.restart(now);
        self.target = start;
    }

    /// A router marked datagrams instead of dropping them: the rate is too high.
    pub fn marked(&mut self, now: Micros, rtt: Micros) {
        if now - self.decreased_at < rtt + 200 * MS {
            return;
        }
        self.decreased_at = now;
        self.queue_at_decrease = self.standing;
        self.startup = false;
        self.trial = None;
        self.capacity = Some(self.target);
        self.lower_to(self.target * 0.85);
    }

    pub fn update(&mut self, now: Micros, digest: &Digest, rtt: Micros) {
        self.losses.add(now, digest.losses);
        let elapsed = (now - self.updated_at).clamp(0, 200 * MS);
        self.updated_at = now;
        if digest.arrivals.is_empty() {
            return;
        }
        for arrival in &digest.arrivals {
            self.note(*arrival);
        }
        let delivered = self.measure(RATE_WINDOW);
        self.learn_swing(elapsed);

        if self.standing > self.queue_limit {
            self.calm_since = now;
            // The long window still contains the time before a sudden drop.
            let latest = self.measure(RATE_WINDOW * 3 / 8) * 1.1;
            self.relieve_queue(now, rtt, delivered.min(latest));
            return;
        }
        let is_old = now - self.decreased_at > CAPACITY_MEMORY;
        let is_calm = now - self.calm_since > SECOND;
        if is_old || is_calm && self.target > self.found * 0.95 {
            // It works for a while at the rate that was too high before, or nearly.
            // One moment proves nothing when the delay goes up and down by itself.
            self.futile = 0;
        }
        if self.standing > QUEUE_LIMIT {
            self.calm_since = now;
        } else if now - self.calm_since > 5 * SECOND {
            self.queue_limit = QUEUE_LIMIT;
        }
        if self.react_to_loss(now, rtt, delivered) || self.standing > self.queue_limit * 4 / 5 {
            return;
        }
        let confirmed = delivered / (1.0 - self.inherent) * 1.5 >= self.target;
        if confirmed {
            self.target *= self.growth(now, rtt).powf(seconds(elapsed));
        }
        self.target = self.target.min(self.ceiling);
    }

    fn note(&mut self, arrival: Arrival) {
        self.first_arrival.get_or_insert(arrival.arrived);
        let delay = arrival.arrived - arrival.sent;
        let bucket = arrival.arrived.div_euclid(BASE_BUCKET);
        match self.base.back_mut() {
            Some((second, lowest)) if *second >= bucket => *lowest = delay.min(*lowest),
            _ => self.base.push_back((bucket, delay)),
        }
        while (self.base.front()).is_some_and(|(old, _)| bucket - old > BASE_MEMORY / BASE_BUCKET) {
            self.base.pop_front();
        }
        // The arrival times come from the peer and may never advance.
        if self.recent.len() >= MAX_RECENT {
            self.recent.pop_front();
        }
        self.recent.push_back(arrival);
    }

    /// Updates the standing queue and returns the delivery rate in the last
    /// `window`.
    fn measure(&mut self, window: Micros) -> f64 {
        let Some(newest) = self.recent.iter().map(|a| a.arrived).max() else {
            return 0.0;
        };
        self.recent.retain(|a| newest - a.arrived <= RATE_WINDOW);
        let base = self.base.iter().map(|(_, least)| *least).min();
        if let (Some((short, long)), Some(base)) = (self.lowest(newest), base) {
            #[expect(clippy::cast_possible_truncation, reason = "far below 2^63")]
            let usual = (self.swing * SWINGS) as Micros;
            self.standing = ((short - usual).max(long) - base).max(0);
        }
        let known = newest - self.first_arrival.unwrap_or(newest);
        let span = known.clamp(100 * MS, window);
        let bytes: u64 = self
            .recent
            .iter()
            .filter(|a| newest - a.arrived <= window)
            .map(|a| u64::from(a.size))
            .sum();
        bytes as f64 * 8.0 / seconds(span)
    }

    /// The lowest delay of the last moments and that of a longer time.
    fn lowest(&self, newest: Micros) -> Option<(Micros, Micros)> {
        let within = |window| {
            let recent = self.recent.iter();
            let recent = recent.filter(move |a| newest - a.arrived <= window);
            recent.map(|a| a.arrived - a.sent).min()
        };
        Some((within(QUEUE_WINDOW)?, within(RATE_WINDOW)?))
    }

    /// A queue raises the short minimum above the long one only while it grows,
    /// which is seldom. Jitter does it all the time.
    fn learn_swing(&mut self, elapsed: Micros) {
        let newest = self.recent.iter().map(|a| a.arrived).max();
        if let Some((short, long)) = newest.and_then(|newest| self.lowest(newest)) {
            let weight = (seconds(elapsed) / SWING_MEMORY).min(1.0);
            self.swing += ((short - long) as f64 - self.swing) * weight;
        }
    }

    fn relieve_queue(&mut self, now: Micros, rtt: Micros, delivered: f64) {
        // The effect of the last step has to come back first.
        if now - self.decreased_at < rtt + 200 * MS {
            return;
        }
        let draining = self.futile > 0 && self.standing < self.queue_at_decrease * 4 / 5;
        self.queue_at_decrease = self.standing;
        self.decreased_at = now;
        if draining {
            return;
        }
        if self.futile <= 1 {
            self.found = delivered;
        }
        self.futile += 1;
        if self.futile > FUTILE {
            // Another sender keeps the queue full, and giving way only hands it
            // the rest of the link. Or it is no queue at all, but a link that
            // delays in this way. Live with that delay and follow the loss.
            self.queue_limit = (self.standing * 5 / 4 + 10 * MS).min(MAX_QUEUE_LIMIT);
            self.futile = 0;
            // What arrived in the meantime was not the most that the link carries.
            self.capacity = None;
            return;
        }
        let factor = if self.standing > 150 * MS { 0.7 } else { 0.85 };
        self.startup = false;
        self.trial = None;
        self.capacity = Some(delivered);
        self.lower_to(delivered * factor);
    }

    /// Returns whether loss forbids growth now.
    fn react_to_loss(&mut self, now: Micros, rtt: Micros, delivered: f64) -> bool {
        if let Some(trial) = &self.trial {
            if now < trial.ends {
                return true;
            }
            let after = self.losses.since(trial.ends - SECOND);
            let relief = trial.before.share() - after.share();
            // In doubt the rate is innocent: real congestion will show again.
            if relief < (trial.before.share() * 0.4).max(2.5 * trial.before.spread()) {
                let longer = self.losses.since(now - 3 * SECOND).share();
                self.inherent = after.share().max(longer).min(MAX_INHERENT);
                self.target = self.target.max(trial.rate).min(self.ceiling);
            } else {
                self.startup = false;
                self.capacity = Some(self.target / 0.9);
            }
            self.trial = None;
            return true;
        }
        let long = self.losses.since(now - 10 * SECOND);
        if long.share() < self.inherent {
            self.inherent = long.share();
        }
        let last = self.losses.since(now - SECOND);
        if last.total < 30 {
            return false;
        }
        if last.share() - self.inherent <= (3.0 * last.spread()).max(0.03) {
            return false;
        }
        self.trial = Some(Trial {
            before: last,
            rate: self.target,
            // One round trip until the change shows, a second to count.
            ends: now + rtt + 1100 * MS,
        });
        self.lower_to(delivered * 0.9);
        true
    }

    fn lower_to(&mut self, rate: f64) {
        self.target = rate.min(self.target).max(FLOOR);
    }

    /// Factor per second.
    fn growth(&self, now: Micros, rtt: Micros) -> f64 {
        if self.startup {
            // Reports lag by a round trip, and the excess of that time queues.
            return if rtt < 100 * MS { 4.0 } else { 2.5 };
        }
        let recent = now - self.decreased_at < CAPACITY_MEMORY;
        match self.capacity.map(|capacity| self.target / capacity) {
            Some(0.8..1.05) if recent => 1.08,
            Some(0.8..1.3) => 1.15,
            _ => 1.5,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Sends at the target through a link with the given capacity and loss.
    /// Returns the control and its lowest target in the last ten seconds.
    fn run(ceiling: f64, capacity: f64, loss: f64, secs: i64) -> (RateControl, f64) {
        let mut control = RateControl::new(ceiling);
        let mut queued = 0.0;
        let mut lowest = f64::MAX;
        for step in 0..secs * 20 {
            let now = step * 50 * MS;
            let rate = control.target();
            queued = (queued + (rate - capacity) * 0.05).max(0.0);
            #[expect(clippy::cast_possible_truncation, reason = "small")]
            let delay = 20 * MS + (queued / capacity * 1e6) as Micros;
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "small"
            )]
            let size = (rate.min(capacity) * (1.0 - loss) * 0.05 / 8.0 / 10.0) as u32;
            let arrivals = (0..10)
                .map(|i| Arrival {
                    sent: now + i * 5 * MS,
                    arrived: now + i * 5 * MS + delay,
                    size,
                })
                .collect();
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "small"
            )]
            let missing = (loss * 100.0) as u32;
            let digest = Digest {
                arrivals,
                losses: Losses {
                    total: 100,
                    lost: missing,
                    runs: missing,
                },
                rtt: None,
            };
            control.update(now, &digest, 40 * MS);
            if step > (secs - 10) * 20 {
                lowest = lowest.min(control.target());
            }
        }
        (control, lowest)
    }

    #[test]
    fn finds_the_capacity_and_stays_near_it() {
        let (control, least) = run(20e6, 4e6, 0.0, 40);
        assert!(least > 2.8e6, "{least}");
        assert!(control.target() < 4.6e6, "{}", control.target());
    }

    #[test]
    fn random_loss_does_not_hold_the_rate_down() {
        for loss in [0.05, 0.2] {
            let (control, _) = run(8e6, 20e6, loss, 30);
            assert!(control.target() > 7.9e6, "{loss}: {}", control.target());
        }
    }

    #[test]
    fn marks_lower_the_rate_once_per_round_trip() {
        let (mut control, _) = run(4e6, 20e6, 0.0, 20);
        let now = 20 * SECOND;
        for step in 0..10 {
            control.marked(now + step * 10 * MS, 40 * MS);
        }
        let target = control.target();
        assert!((target - 4e6 * 0.85).abs() < 1.0, "{target}");
        control.marked(now + 300 * MS, 40 * MS);
        assert!(control.target() < target);
    }

    #[test]
    fn a_peer_whose_clock_stands_still_does_not_fill_the_memory() {
        let mut control = RateControl::new(8e6);
        for step in 0..10_000 {
            let arrival = Arrival {
                sent: step * MS,
                arrived: 0,
                size: 1000,
            };
            let digest = Digest {
                arrivals: vec![arrival; 3],
                ..Digest::default()
            };
            control.update(step * MS, &digest, 0);
        }
        assert!(control.recent.len() <= MAX_RECENT && control.base.len() <= 2);
        assert!(control.target() <= 8e6);
    }

    #[test]
    fn respects_the_ceiling_and_the_floor() {
        let (control, _) = run(2.5e6, 20e6, 0.0, 20);
        assert!((control.target() - 2.5e6).abs() < 1.0);
        let (control, _) = run(8e6, 60e3, 0.0, 20);
        assert!(control.target() >= FLOOR);
    }
}
