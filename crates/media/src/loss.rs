//! How many datagrams get lost, and how much protection that calls for.

#![expect(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "statistics over small counts; float to integer casts saturate"
)]

use std::collections::VecDeque;

use crate::{
    packet::BLOCK_PARITY,
    time::{MS, Micros, SECOND},
};

const BUCKET: Micros = 250 * MS;
const MEMORY: Micros = 10 * SECOND;
/// Assumed even when nothing was lost lately, so that the first loss does not
/// stop the picture.
const LEAST_LOSS: f64 = 0.003;
/// Beyond that no useful protection exists.
const MOST_LOSS: f64 = 0.5;

/// Outcome of sent datagrams.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct Losses {
    pub total: u32,
    pub lost: u32,
    /// Uninterrupted sequences of lost datagrams.
    pub runs: u32,
}

impl Losses {
    pub fn share(self) -> f64 {
        if self.total == 0 {
            0.0
        } else {
            f64::from(self.lost) / f64::from(self.total)
        }
    }

    /// Standard deviation of [`share`](Self::share) by chance alone.
    pub fn spread(self) -> f64 {
        let share = self.share();
        let burst = f64::from(self.lost) / f64::from(self.runs.max(1));
        (share * (1.0 - share) * burst.max(1.0) / f64::from(self.total.max(1))).sqrt()
    }

    pub fn add(&mut self, other: Self) {
        self.total = self.total.saturating_add(other.total);
        self.lost = self.lost.saturating_add(other.lost);
        self.runs = self.runs.saturating_add(other.runs);
    }
}

/// Losses of the last ten seconds.
#[derive(Debug, Default)]
pub(crate) struct LossMeter {
    buckets: VecDeque<(Micros, Losses)>,
}

impl LossMeter {
    pub fn add(&mut self, now: Micros, losses: Losses) {
        match self.buckets.back_mut() {
            Some((start, sum)) if now - *start < BUCKET => sum.add(losses),
            _ => self.buckets.push_back((now, losses)),
        }
        while (self.buckets.front()).is_some_and(|(start, _)| now - start > MEMORY) {
            self.buckets.pop_front();
        }
    }

    pub fn since(&self, start: Micros) -> Losses {
        let mut sum = Losses::default();
        for (_, losses) in self.buckets.iter().rev().take_while(|(at, _)| *at >= start) {
            sum.add(*losses);
        }
        sum
    }

    /// What to protect against: the worse of the last second and the last ten.
    pub fn outlook(&self, now: Micros) -> Outlook {
        let long = self.since(now - MEMORY);
        let short = self.since(now - SECOND);
        // A handful of datagrams says little about the rate.
        let short_share = if short.total >= 40 {
            short.share()
        } else {
            0.0
        };
        let burst = if long.lost >= 10 {
            f64::from(long.lost) / f64::from(long.runs.max(1))
        } else {
            1.0
        };
        Outlook {
            loss: long.share().max(short_share).clamp(LEAST_LOSS, MOST_LOSS),
            burst: burst.clamp(1.0, 8.0),
        }
    }
}

/// Expected losses.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Outlook {
    pub loss: f64,
    /// Average number of datagrams lost in a row.
    pub burst: f64,
}

impl Outlook {
    /// Hardly anything is lost.
    pub fn is_clean(self) -> bool {
        self.loss < 0.01
    }

    /// Whether losses come in groups rather than one by one. Independent losses
    /// at 20% already average 1.25 in a row.
    fn is_bursty(self) -> bool {
        self.burst > 1.3 / (1.0 - self.loss)
    }

    /// Which earlier audio frames to repeat, as distances. With `n` copies a
    /// frame is lost only if `n + 1` datagrams are.
    pub fn audio_copies(self) -> &'static [u8] {
        match (self.is_bursty(), self.loss) {
            (false, ..0.02) => &[1],
            (false, ..0.05) => &[1, 2],
            (false, _) => &[1, 2, 3],
            (true, ..0.02) => &[2],
            (true, ..0.05) => &[2, 4],
            (true, _) => &[2, 4, 7],
        }
    }

    /// Parity shards for a block of `data` shards, so that it is lost with a
    /// probability of at most `risk`.
    ///
    /// Losses in groups are treated as single losses of larger units.
    pub fn parity(self, data: usize, risk: f64) -> usize {
        let unit = if self.is_bursty() { self.burst } else { 1.0 };
        let units = (data as f64 / unit).ceil().max(1.0) as usize;
        let most = BLOCK_PARITY.min((data * 3 / 2).max(4));
        let parity = (0..=most)
            .find(|&parity| more_lost_than(parity, units + parity, self.loss) <= risk)
            .unwrap_or(most);
        ((parity as f64 * unit).ceil() as usize).min(most)
    }
}

/// Probability that more than `limit` of `count` are lost, independently with
/// probability `loss` each.
fn more_lost_than(limit: usize, count: usize, loss: f64) -> f64 {
    let odds = loss / (1.0 - loss);
    let mut term = (1.0 - loss).powf(count as f64);
    let mut sum = term;
    for lost in 1..=limit {
        term *= odds * (count + 1 - lost) as f64 / lost as f64;
        sum += term;
    }
    (1.0 - sum).max(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn outlook(loss: f64, burst: f64) -> Outlook {
        Outlook { loss, burst }
    }

    #[test]
    fn binomial_tail_matches_known_values() {
        assert!((more_lost_than(0, 1, 0.2) - 0.2).abs() < 1e-12);
        assert!((more_lost_than(1, 2, 0.5) - 0.25).abs() < 1e-12);
        // 1 - 0.9^10 - 10 * 0.1 * 0.9^9
        assert!((more_lost_than(1, 10, 0.1) - 0.263_901_070_9).abs() < 1e-9);
    }

    #[test]
    fn protection_grows_with_loss_and_bursts() {
        let light = outlook(0.005, 1.0).parity(31, 1e-4);
        let medium = outlook(0.05, 1.0).parity(31, 1e-4);
        let heavy = outlook(0.2, 1.25).parity(31, 1e-4);
        let bursts = outlook(0.05, 4.0).parity(31, 1e-4);
        assert!(light < medium && medium < heavy, "{light} {medium} {heavy}");
        assert!(bursts > medium, "{bursts} {medium}");
        assert!(outlook(0.5, 8.0).parity(64, 0.0) <= BLOCK_PARITY);
        assert_eq!(outlook(0.2, 1.25).audio_copies(), [1, 2, 3]);
        assert_eq!(outlook(0.2, 3.0).audio_copies(), [2, 4, 7]);
    }

    #[test]
    fn old_losses_are_forgotten() {
        let mut meter = LossMeter::default();
        let bad = Losses {
            total: 100,
            lost: 30,
            runs: 25,
        };
        meter.add(0, bad);
        assert!(meter.outlook(0).loss > 0.29);
        let good = Losses {
            total: 100,
            ..Losses::default()
        };
        for second in 1..=12 {
            meter.add(second * SECOND, good);
        }
        assert!((meter.outlook(12 * SECOND).loss - LEAST_LOSS).abs() < 1e-12);
    }
}
