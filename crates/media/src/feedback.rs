//! Which datagrams arrived and when: recorded by the receiver, reported to the
//! sender and evaluated there.

use std::collections::{BTreeMap, VecDeque};

use crate::{
    loss::Losses,
    packet::{Feedback, MAX_REPORT},
    time::{MS, Micros},
};

/// How far behind the newest datagram an arrival is still accepted.
const WINDOW: u32 = 2048;
/// Datagrams whose fate is still open: two seconds at 20 Mbit/s.
const MAX_IN_FLIGHT: usize = 4096;
/// A datagram counts as lost once one sent this much later has arrived.
const REORDER: Micros = 50 * MS;

/// Reports that mention each arrival, so that a lost report does no harm.
const REPEATS: usize = 3;

/// Arrivals on the receiving side.
#[derive(Debug, Default)]
pub(crate) struct ReceiveLog {
    arrivals: BTreeMap<u32, Micros>,
    newest: Option<(u32, Micros)>,
    /// Newest datagram at each of the previous [`REPEATS`] reports.
    marks: VecDeque<u32>,
    received: u64,
    /// Datagrams that should have come by now, as far as known.
    expected: u64,
}

impl ReceiveLog {
    /// Notes an arrival. Returns `false` for a duplicate or something too old to
    /// tell.
    pub fn record(&mut self, transport: u32, now: Micros) -> bool {
        let newest = self.newest.map_or(transport, |(newest, _)| newest);
        if transport < newest.saturating_sub(WINDOW) || self.arrivals.contains_key(&transport) {
            return false;
        }
        if self.newest.is_none() || transport > newest {
            let step = if self.newest.is_none() {
                1
            } else {
                transport - newest
            };
            self.expected += u64::from(step);
            self.newest = Some((transport, now));
        }
        self.received += 1;
        self.arrivals.insert(transport, now);
        let oldest = transport.max(newest).saturating_sub(WINDOW);
        while (self.arrivals.first_key_value()).is_some_and(|(&number, _)| number < oldest) {
            self.arrivals.pop_first();
        }
        true
    }

    /// Received and expected datagrams since the start.
    pub fn counts(&self) -> (u64, u64) {
        (self.received, self.expected.max(self.received))
    }

    /// Fills in the arrival part of a report with at most `capacity` entries.
    pub fn report(&mut self, now: Micros, capacity: usize, report: &mut Feedback) {
        let capacity = u32::try_from(capacity.clamp(1, MAX_REPORT)).unwrap_or(1);
        let (Some((newest, at)), Some((&oldest, _))) =
            (self.newest, self.arrivals.first_key_value())
        else {
            return;
        };
        let wanted = match self.marks.front() {
            Some(mark) if self.marks.len() == REPEATS => mark.saturating_add(1),
            _ => oldest,
        };
        let first = wanted.max(oldest).max(newest.saturating_sub(capacity - 1));
        report.hold = now - at;
        report.first = first;
        report.arrivals = (first..=newest)
            .map(|number| self.arrivals.get(&number).copied())
            .collect();
        self.marks.push_back(newest);
        if self.marks.len() > REPEATS {
            self.marks.pop_front();
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Sent {
    at: Micros,
    size: u32,
    arrived: bool,
    /// A report covered it, so its absence there means something.
    reported: bool,
}

/// A datagram known to have arrived.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Arrival {
    /// On this device's clock.
    pub sent: Micros,
    /// On the peer's clock.
    pub arrived: Micros,
    pub size: u32,
}

/// What a report says about the datagrams sent.
#[derive(Debug, Default)]
pub(crate) struct Digest {
    /// Newly confirmed ones, in sending order.
    pub arrivals: Vec<Arrival>,
    pub losses: Losses,
    pub rtt: Option<Micros>,
}

/// Datagrams on their way.
#[derive(Debug, Default)]
pub(crate) struct SendLog {
    /// Transport number of the first entry in `sent`.
    first: u32,
    sent: VecDeque<Sent>,
    last_was_lost: bool,
}

impl SendLog {
    /// Registers a datagram and returns its transport number.
    pub fn send(&mut self, now: Micros, size: usize) -> u32 {
        if self.sent.len() >= MAX_IN_FLIGHT {
            self.sent.pop_front();
            self.first = self.first.saturating_add(1);
        }
        self.sent.push_back(Sent {
            at: now,
            size: u32::try_from(size).unwrap_or(u32::MAX),
            arrived: false,
            reported: false,
        });
        let index = u32::try_from(self.sent.len() - 1).unwrap_or(0);
        self.first.saturating_add(index)
    }

    /// Forgets everything sent so far, as it took another path. Later reports
    /// about it are ignored.
    pub fn forget(&mut self) {
        let count = u32::try_from(self.sent.len()).unwrap_or(u32::MAX);
        self.first = self.first.saturating_add(count);
        self.sent.clear();
        self.last_was_lost = false;
    }

    pub fn evaluate(&mut self, now: Micros, report: &Feedback) -> Digest {
        let mut digest = Digest::default();
        let mut newest_sent = None;
        // Position in `sent` of the first reported datagram, perhaps before it.
        let offset = i64::from(report.first) - i64::from(self.first);
        for (index, arrival) in (offset..).zip(&report.arrivals) {
            let Ok(index) = usize::try_from(index) else {
                continue;
            };
            let Some(sent) = self.sent.get_mut(index) else {
                break;
            };
            sent.reported = true;
            let Some(arrived) = *arrival else { continue };
            newest_sent = Some(sent.at);
            if !sent.arrived {
                sent.arrived = true;
                digest.arrivals.push(Arrival {
                    sent: sent.at,
                    arrived,
                    size: sent.size,
                });
            }
        }
        let Some(newest_sent) = newest_sent else {
            return digest;
        };
        digest.rtt = Some((now - newest_sent - report.hold).max(0));

        while let Some(sent) = self.sent.front() {
            let lost = sent.reported && !sent.arrived;
            if sent.arrived {
                digest.losses.total += 1;
                self.last_was_lost = false;
            } else if lost && sent.at < newest_sent - REORDER {
                digest.losses.total += 1;
                digest.losses.lost += 1;
                digest.losses.runs += u32::from(!self.last_was_lost);
                self.last_was_lost = true;
            } else if lost || self.first >= report.first {
                break;
            }
            // Otherwise all reports about it were lost: nothing is known.
            self.sent.pop_front();
            self.first = self.first.saturating_add(1);
        }
        digest
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report(log: &mut ReceiveLog, now: Micros) -> Feedback {
        let mut report = Feedback::default();
        log.report(now, MAX_REPORT, &mut report);
        report
    }

    #[test]
    fn losses_and_round_trip_are_found_even_if_reports_are_lost() {
        let mut sender = SendLog::default();
        let mut receiver = ReceiveLog::default();
        let mut losses = Losses::default();
        let mut arrivals = 0;
        for i in 0..200_i64 {
            let now = i * 10 * MS;
            let number = sender.send(now, 100);
            // Numbers 50, 51 and 120 are lost. The clocks differ by an hour.
            if ![50, 51, 120].contains(&number) {
                assert!(receiver.record(number, now + 3_600_000_000 + 40 * MS));
            }
            if i % 5 == 4 {
                let report = report(&mut receiver, now + 3_600_000_000 + 45 * MS);
                // Two of three reports are lost.
                if i % 15 == 14 {
                    let digest = sender.evaluate(now + 85 * MS, &report);
                    assert_eq!(digest.rtt, Some(80 * MS));
                    losses.add(digest.losses);
                    arrivals += digest.arrivals.len();
                }
            }
        }
        assert_eq!((losses.lost, losses.runs), (3, 2));
        assert!(arrivals >= 190, "{arrivals}");
        assert!(sender.sent.len() < 10);
    }

    #[test]
    fn an_outage_of_reports_is_not_counted_as_loss() {
        let mut sender = SendLog::default();
        let mut receiver = ReceiveLog::default();
        for i in 0..300 {
            let number = sender.send(i * 10 * MS, 100);
            receiver.record(number, i * 10 * MS);
            if i % 10 == 0 {
                let _ = report(&mut receiver, i * 10 * MS);
            }
        }
        let last = report(&mut receiver, 3000 * MS);
        let digest = sender.evaluate(3000 * MS, &last);
        assert_eq!(digest.losses.lost, 0);
        assert!(sender.sent.is_empty());
    }

    #[test]
    fn duplicates_and_jumps_keep_the_log_small() {
        let mut log = ReceiveLog::default();
        assert!(log.record(5, 0));
        assert!(!log.record(5, 1));
        assert!(log.record(u32::MAX, 2));
        assert!(!log.record(6, 3), "too old to know");
        assert_eq!(log.arrivals.len(), 1);
        let report = report(&mut log, 4);
        assert_eq!(report.arrivals.len(), 1);
    }
}
