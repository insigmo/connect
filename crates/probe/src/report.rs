//! Results of a measurement as text and as JSON. IP addresses appear only when
//! asked for.

use std::{fmt, time::Duration};

use connect_net::PathKind;
use serde::Serialize;

use crate::{
    call::{self, Way},
    measure::{Direction, Outcome, PathChange, Plan, RoundTrip},
};

/// The text to print, ending with a new line.
pub fn render<T: Serialize + fmt::Display>(
    summary: &T,
    json: bool,
) -> Result<String, serde_json::Error> {
    if json {
        serde_json::to_string_pretty(summary).map(|text| text + "\n")
    } else {
        Ok(summary.to_string())
    }
}

/// The part that every kind of measurement reports.
#[derive(Debug, Serialize)]
struct Route {
    /// From the start of the attempt until both sides were authenticated.
    connected_after_ms: f64,
    /// From the start of the attempt until the first direct path was in use.
    direct_after_ms: Option<f64>,
    /// The path in use at the end.
    path: Option<&'static str>,
    listener_path: Option<&'static str>,
    path_history: Vec<PathEntry>,
}

impl Route {
    fn new(
        connected_after: Duration,
        paths: &[PathChange],
        listener_path: Option<PathKind>,
        show_addresses: bool,
    ) -> Self {
        let first_direct = paths.iter().find(|path| path.kind == PathKind::Direct);
        Self {
            connected_after_ms: millis(connected_after),
            direct_after_ms: first_direct.map(|path| millis(path.at)),
            path: paths.last().map(|path| name(path.kind)),
            listener_path: listener_path.map(name),
            path_history: paths
                .iter()
                .map(|path| PathEntry {
                    at_ms: millis(path.at),
                    path: name(path.kind),
                    address: show_addresses.then(|| path.remote.clone()),
                })
                .collect(),
        }
    }
}

impl fmt::Display for Route {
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
        Ok(())
    }
}

/// Everything the dialer prints after a call. The field names are the JSON
/// format.
#[derive(Debug, Serialize)]
pub struct CallSummary {
    mode: &'static str,
    seconds: u32,
    #[serde(flatten)]
    route: Route,
    /// Median and highest.
    round_trip_ms: Option<[f64; 2]>,
    to_listener: Way,
    from_listener: Way,
}

impl CallSummary {
    pub fn new(
        seconds: u32,
        connected_after: Duration,
        outcome: call::Outcome,
        show_addresses: bool,
    ) -> Self {
        Self {
            mode: "call",
            seconds,
            route: Route::new(
                connected_after,
                &outcome.paths,
                outcome.listener_path,
                show_addresses,
            ),
            round_trip_ms: outcome.round_trip,
            to_listener: outcome.to_listener,
            from_listener: outcome.from_listener,
        }
    }
}

impl fmt::Display for CallSummary {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.route)?;
        if let Some([middle, highest]) = self.round_trip_ms {
            writeln!(f, "round trip:        p50 {middle:.0}  max {highest:.0} ms")?;
        }
        writeln!(
            f,
            "call of {} s with imitated sound and video:",
            self.seconds
        )?;
        write_way(f, "to listener", &self.to_listener)?;
        write_way(f, "from listener", &self.from_listener)
    }
}

fn write_way(f: &mut fmt::Formatter<'_>, label: &str, way: &Way) -> fmt::Result {
    let delay = |delay: Option<[f64; 2]>| {
        delay.map_or("unknown".to_owned(), |[p50, p95]| {
            format!("p50 {p50:.0}  p95 {p95:.0} ms")
        })
    };
    writeln!(f, "  {label}:")?;
    writeln!(
        f,
        "    sound:    {:.2}% arrived, longest gap {}, delay {}",
        way.audio_delivered_percent,
        way.audio_longest_gap_ms
            .map_or("unknown".to_owned(), |gap| format!("{gap:.0} ms")),
        delay(way.audio_delay_ms)
    )?;
    writeln!(
        f,
        "    video:    {} freezes, longest gap {:.0} ms, {} lines, {:.0} kbit/s, delay {}",
        way.video_freezes,
        way.video_longest_gap_ms,
        way.video_height,
        way.video_kbit_s,
        delay(way.video_delay_ms)
    )?;
    writeln!(
        f,
        "    network:  loss {:.2}%, {:.0} kbit/s in total",
        way.loss_percent, way.received_kbit_s
    )?;
    if way.video_suspensions > 0 {
        writeln!(
            f,
            "    video was switched off {} times: path too slow",
            way.video_suspensions
        )?;
    }
    if way.damaged_frames > 0 {
        writeln!(
            f,
            "    {} frames were damaged: a defect",
            way.damaged_frames
        )?;
    }
    Ok(())
}

/// Everything the dialer prints. The field names are the JSON format.
#[derive(Debug, Serialize)]
pub struct Summary {
    seconds: u32,
    target_kbit_s: u32,
    #[serde(flatten)]
    route: Route,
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
        Self {
            seconds: plan.seconds,
            target_kbit_s: plan.bitrate,
            route: Route::new(
                connected_after,
                &outcome.paths,
                outcome.listener_path,
                show_addresses,
            ),
            round_trip_ms: outcome.round_trip,
            to_listener: outcome.to_listener,
            from_listener: outcome.from_listener,
        }
    }
}

impl fmt::Display for Summary {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.route)?;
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
