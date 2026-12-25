//! Results of a measurement as text and as JSON. IP addresses appear only when
//! asked for.

use std::{fmt, time::Duration};

use connect_net::PathKind;
use serde::Serialize;

use crate::measure::{Direction, Outcome, PathChange, Plan, RoundTrip};

/// Everything the dialer prints. The field names are the JSON format.
#[derive(Debug, Serialize)]
pub struct Summary {
    seconds: u32,
    target_kbit_s: u32,
    /// From the start of the attempt until both sides were authenticated.
    connected_after_ms: f64,
    /// From the start of the attempt until the first direct path was in use.
    direct_after_ms: Option<f64>,
    /// The path in use at the end.
    path: Option<&'static str>,
    listener_path: Option<&'static str>,
    path_history: Vec<PathEntry>,
    round_trip_ms: Option<RoundTrip>,
    to_listener: Direction,
    from_listener: Direction,
}

#[derive(Debug, Serialize)]
struct PathEntry {
    at_ms: f64,
    path: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    address: Option<String>,
}

impl Summary {
    pub fn new(
        plan: Plan,
        connected_after: Duration,
        outcome: Outcome,
        show_addresses: bool,
    ) -> Self {
        let first_direct = outcome
            .paths
            .iter()
            .find(|path| path.kind == PathKind::Direct);
        Self {
            seconds: plan.seconds,
            target_kbit_s: plan.bitrate,
            connected_after_ms: millis(connected_after),
            direct_after_ms: first_direct.map(|path| millis(path.at)),
            path: outcome.paths.last().map(|path| name(path.kind)),
            listener_path: outcome.listener_path.map(name),
            path_history: outcome
                .paths
                .iter()
                .map(|path| PathEntry {
                    at_ms: millis(path.at),
                    path: name(path.kind),
                    address: show_addresses.then(|| path.remote.clone()),
                })
                .collect(),
            round_trip_ms: outcome.round_trip,
            to_listener: outcome.to_listener,
            from_listener: outcome.from_listener,
        }
    }
}

impl fmt::Display for Summary {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "connected after:   {:.0} ms", self.connected_after_ms)?;
        match self.direct_after_ms {
            Some(after) => writeln!(f, "direct path after: {after:.0} ms")?,
            None => writeln!(f, "direct path after: never")?,
        }
        writeln!(
            f,
            "path at the end:   {} here, {} at the listener",
            self.path.unwrap_or("unknown"),
            self.listener_path.unwrap_or("unknown")
        )?;
        for entry in &self.path_history {
            write!(f, "  {:>8.0} ms  {}", entry.at_ms, entry.path)?;
            match &entry.address {
                Some(address) => writeln!(f, "  {address}")?,
                None => writeln!(f)?,
            }
        }
        match &self.round_trip_ms {
            Some(rtt) => writeln!(
                f,
                "round trip:        p50 {:.1}  p95 {:.1}  p99 {:.1}  max {:.1} ms ({} samples)",
                rtt.p50, rtt.p95, rtt.p99, rtt.max, rtt.samples
            )?,
            None => writeln!(f, "round trip:        no answers")?,
        }
        writeln!(
            f,
            "datagrams for {} s at {} kbit/s in each direction:",
            self.seconds, self.target_kbit_s
        )?;
        write_direction(f, "to listener:  ", &self.to_listener)?;
        write_direction(f, "from listener:", &self.from_listener)
    }
}

fn write_direction(f: &mut fmt::Formatter<'_>, label: &str, way: &Direction) -> fmt::Result {
    write!(
        f,
        "  {label} loss {:.2}% ({} of {} arrived), jitter {:.2} ms, {:.0} kbit/s",
        way.loss_percent, way.received, way.sent, way.jitter_ms, way.received_kbit_s
    )?;
    if way.not_sent > 0 {
        write!(f, ", {} not sent: connection too slow", way.not_sent)?;
    }
    writeln!(f)
}

/// One line for each path that was used.
pub fn path_lines(paths: &[PathChange], show_addresses: bool) -> impl Iterator<Item = String> {
    paths.iter().map(move |path| {
        let line = format!("{:.0} ms: {} path", millis(path.at), name(path.kind));
        if show_addresses {
            format!("{line}, {}", path.remote)
        } else {
            line
        }
    })
}

fn name(kind: PathKind) -> &'static str {
    match kind {
        PathKind::Direct => "direct",
        PathKind::Relay => "relay",
    }
}

fn millis(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1000.0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn summary(show_addresses: bool) -> Summary {
        let direction = Direction {
            sent: 100,
            not_sent: 0,
            received: 98,
            loss_percent: 2.0,
            jitter_ms: 0.5,
            received_kbit_s: 3920.0,
        };
        let path = |at, kind, remote: &str| PathChange {
            at: Duration::from_millis(at),
            kind,
            remote: remote.to_owned(),
        };
        let outcome = Outcome {
            to_listener: direction.clone(),
            from_listener: direction,
            round_trip: None,
            paths: vec![
                path(120, PathKind::Relay, "https://relay.example/"),
                path(450, PathKind::Direct, "192.0.2.7:4433"),
            ],
            listener_path: Some(PathKind::Direct),
        };
        let plan = Plan {
            seconds: 30,
            bitrate: 4000,
        };
        Summary::new(plan, Duration::from_millis(125), outcome, show_addresses)
    }

    #[test]
    fn addresses_are_printed_only_on_request() {
        for (show, expected) in [(false, false), (true, true)] {
            let summary = summary(show);
            let json = serde_json::to_string(&summary).unwrap();
            assert_eq!(json.contains("192.0.2.7"), expected);
            assert_eq!(summary.to_string().contains("192.0.2.7"), expected);
        }
    }

    #[test]
    fn the_move_to_a_direct_path_is_reported() {
        let json = serde_json::to_value(summary(false)).unwrap();
        assert_eq!(json["connected_after_ms"], 125.0);
        assert_eq!(json["direct_after_ms"], 450.0);
        assert_eq!(json["path"], "direct");
        assert_eq!(json["path_history"][0]["path"], "relay");
        assert_eq!(json["to_listener"]["loss_percent"], 2.0);
    }
}
