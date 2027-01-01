//! The measurement itself: both devices send a steady stream of datagrams for a
//! fixed time and count what arrives from the other side.
//!
//! The dialer sends [`Control::Start`]. For [`Control::Call`] see [`crate::call`]. Both sides then send datagrams, say
//! [`Control::Finished`] when done, and wait a moment for late packets. Last, the
//! listener returns its counts in [`Control::Report`].

use std::{convert::Infallible, pin::pin, time::Duration};

use connect_net::{CloseReason, Connection, DatagramError, MessageError, PathKind};
use serde::{Deserialize, Serialize};
use tokio::time::{Instant, MissedTickBehavior, interval, sleep_until, timeout};

use crate::call::Seen;

/// Longest measurement, in seconds. The listener enforces it as well.
pub const MAX_SECONDS: u32 = 3600;
/// Highest bitrate in each direction, in kbit/s. The listener enforces it too.
pub const MAX_BITRATE: u32 = 100_000;

/// Fits a QUIC packet of 1200 bytes, the size that every network must carry.
const PACKET_LEN: usize = 1100;
/// Room the network layer needs per queued datagram, generously.
const QUEUE_OVERHEAD: usize = 100;
const SEND_INTERVAL: Duration = Duration::from_millis(5);
const PING_INTERVAL: Duration = Duration::from_millis(50);
/// How long to wait for datagrams that are still on the way at the end.
const GRACE: Duration = Duration::from_secs(1);
/// How long the peer may take to answer a control message.
const PATIENCE: Duration = Duration::from_secs(15);
const MAX_PATH_HISTORY: usize = 1000;

const MEDIA: u8 = 0;
const PING: u8 = 1;
const PONG: u8 = 2;
const HEADER_LEN: usize = 9;

#[derive(Debug, thiserror::Error)]
pub enum MeasureError {
    #[error(transparent)]
    Message(#[from] MessageError),
    #[error(transparent)]
    Datagram(#[from] DatagramError),
    #[error("connection ended: {0}")]
    Closed(#[from] CloseReason),
    #[error("the other device stopped answering")]
    Timeout,
    #[error("the other device sent something unexpected")]
    Protocol,
    #[error("the requested duration or bitrate is outside the limits")]
    PlanRefused,
    #[error("the call failed: {0}")]
    Call(String),
}

/// What the dialer asks both sides to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plan {
    pub seconds: u32,
    /// In each direction, in kbit/s.
    pub bitrate: u32,
}

impl Plan {
    fn check(self) -> Result<Self, MeasureError> {
        let valid =
            (1..=MAX_SECONDS).contains(&self.seconds) && (1..=MAX_BITRATE).contains(&self.bitrate);
        valid.then_some(self).ok_or(MeasureError::PlanRefused)
    }

    fn duration(self) -> Duration {
        Duration::from_secs(self.seconds.into())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SendCounts {
    sent: u64,
    /// Not sent because the local queue was full: the connection was slower than
    /// the bitrate.
    not_sent: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ReceiveCounts {
    packets: u64,
    bytes: u64,
    jitter_us: f64,
}

/// Messages between the two devices. New ones go to the end, so that the others
/// keep their numbers.
#[derive(Debug, Serialize, Deserialize)]
pub enum Control {
    Start(Plan),
    Finished(SendCounts),
    Report {
        received: ReceiveCounts,
        relayed: Option<bool>,
    },
    /// Asks for a call instead of a stream.
    Call {
        seconds: u32,
    },
    AskClock,
    /// The listener's time in microseconds.
    Clock(i64),
    /// Both start their devices now.
    Begin,
    /// What the listener saw of the call.
    Seen {
        seen: Seen,
        relayed: Option<bool>,
    },
}

/// What the dialer wants.
pub enum Request {
    Stream(Plan),
    Call { seconds: u32 },
}

/// Waits for the wish of the dialer.
pub async fn request(conn: &Connection) -> Result<Request, MeasureError> {
    match receive(conn).await? {
        Control::Start(plan) => Ok(Request::Stream(plan)),
        Control::Call { seconds } => Ok(Request::Call { seconds }),
        _ => Err(MeasureError::Protocol),
    }
}

/// Waits until the dialer has the last message and closes. Closing here would
/// discard it.
pub async fn wait_for_close(conn: &Connection) {
    let _ = timeout(PATIENCE, conn.closed()).await;
}

/// Results of one direction.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Direction {
    pub sent: u64,
    /// Packets the sender held back because the connection was too slow.
    pub not_sent: u64,
    pub received: u64,
    /// Share of the sent packets that did not arrive.
    pub loss_percent: f64,
    /// Average difference between the spacing of consecutive packets at the
    /// receiver and at the sender, the quantity that RFC 3550 estimates.
    pub jitter_ms: f64,
    pub received_kbit_s: f64,
}

impl Direction {
    #[expect(clippy::cast_precision_loss, reason = "counts stay far below 2^52")]
    fn new(sent: SendCounts, received: ReceiveCounts, plan: Plan) -> Self {
        let lost = sent.sent.saturating_sub(received.packets);
        Self {
            sent: sent.sent,
            not_sent: sent.not_sent,
            received: received.packets,
            loss_percent: 100.0 * lost as f64 / sent.sent.max(1) as f64,
            jitter_ms: received.jitter_us / 1000.0,
            received_kbit_s: received.bytes as f64 * 8.0 / 1000.0 / f64::from(plan.seconds),
        }
    }
}

/// Round-trip times in milliseconds, measured with datagrams under load.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RoundTrip {
    pub samples: usize,
    pub p50: f64,
    pub p95: f64,
    pub p99: f64,
    pub max: f64,
}

impl RoundTrip {
    fn from_samples(mut samples: Vec<Duration>) -> Option<Self> {
        samples.sort_unstable();
        let max = samples.last()?.as_secs_f64() * 1000.0;
        // The smallest sample that at least `percent` of all samples reach.
        let percentile = |percent: usize| {
            let rank = (samples.len() * percent).div_ceil(100).max(1);
            samples[rank - 1].as_secs_f64() * 1000.0
        };
        Some(Self {
            samples: samples.len(),
            p50: percentile(50),
            p95: percentile(95),
            p99: percentile(99),
            max,
        })
    }
}

/// The connection moved to this path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathChange {
    /// Since the dialer began to connect or the listener accepted.
    pub at: Duration,
    pub kind: PathKind,
    pub remote: String,
}

/// What the dialer learned.
#[derive(Debug)]
pub struct Outcome {
    pub to_listener: Direction,
    pub from_listener: Direction,
    pub round_trip: Option<RoundTrip>,
    pub paths: Vec<PathChange>,
    /// The path that the listener used at the end. It can differ from ours.
    pub listener_path: Option<PathKind>,
}

/// Runs a measurement as the side that connected. `since` is when it began to
/// connect.
pub async fn dial(conn: &Connection, plan: Plan, since: Instant) -> Result<Outcome, MeasureError> {
    let plan = plan.check()?;
    send(conn, &Control::Start(plan)).await?;
    let mut paths = Vec::new();
    let traffic = with_path_log(conn, since, &mut paths, exchange(conn, plan, true)).await?;
    let Control::Report { received, relayed } = receive(conn).await? else {
        return Err(MeasureError::Protocol);
    };
    Ok(Outcome {
        to_listener: Direction::new(traffic.own, received, plan),
        from_listener: Direction::new(traffic.peer, traffic.received, plan),
        round_trip: RoundTrip::from_samples(traffic.round_trips),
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

/// Runs a measurement as the side that was called. Returns the traffic that
/// arrived and the paths used.
pub async fn serve(
    conn: &Connection,
    plan: Plan,
) -> Result<(Direction, Vec<PathChange>), MeasureError> {
    let since = Instant::now();
    let plan = plan.check()?;
    let mut paths = Vec::new();
    let traffic = with_path_log(conn, since, &mut paths, exchange(conn, plan, false)).await?;
    let report = Control::Report {
        received: traffic.received,
        relayed: conn.path().map(|path| path.kind == PathKind::Relay),
    };
    send(conn, &report).await?;
    Ok((Direction::new(traffic.peer, traffic.received, plan), paths))
}

/// Runs `work` and meanwhile records every path the connection uses.
pub async fn with_path_log<T>(
    conn: &Connection,
    since: Instant,
    log: &mut Vec<PathChange>,
    work: impl Future<Output = T>,
) -> T {
    let watch = async {
        let mut changes = conn.path_changes();
        while log.len() < MAX_PATH_HISTORY
            && let Some(path) = changes.next().await
        {
            log.push(PathChange {
                at: since.elapsed(),
                kind: path.kind,
                remote: path.remote().to_owned(),
            });
        }
        std::future::pending::<Infallible>().await
    };
    tokio::select! {
        biased;
        never = watch => match never {},
        result = work => result,
    }
}

struct Traffic {
    own: SendCounts,
    peer: SendCounts,
    received: ReceiveCounts,
    round_trips: Vec<Duration>,
}

async fn exchange(conn: &Connection, plan: Plan, ping: bool) -> Result<Traffic, MeasureError> {
    let start = Instant::now();
    let end = start + plan.duration();
    let mut sender = Sender::new(plan);
    let mut receiver = Receiver::default();
    let mut peer = None;
    let mut done = false;
    let mut deadline = end + PATIENCE;

    let mut send_tick = interval(SEND_INTERVAL);
    send_tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut ping_tick = interval(PING_INTERVAL);
    ping_tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut peer_finished = pin!(conn.recv_message());

    loop {
        tokio::select! {
            datagram = conn.recv_datagram() => {
                receiver.take(conn, &datagram?, micros(start.elapsed()))?;
            }
            now = send_tick.tick(), if !done => {
                sender.send_due(conn, start)?;
                if now >= end {
                    send(conn, &Control::Finished(sender.counts)).await?;
                    done = true;
                }
            }
            _ = ping_tick.tick(), if ping && !done => {
                queue(conn, PING, micros(start.elapsed()), HEADER_LEN)?;
            }
            message = &mut peer_finished, if peer.is_none() => {
                let Control::Finished(counts) = decode(&message?)? else {
                    return Err(MeasureError::Protocol);
                };
                peer = Some(counts);
                deadline = Instant::now().max(end) + GRACE;
            }
            () = sleep_until(deadline) => {
                let peer = peer.ok_or(MeasureError::Timeout)?;
                if !done {
                    send(conn, &Control::Finished(sender.counts)).await?;
                }
                return Ok(Traffic {
                    own: sender.counts,
                    peer,
                    received: receiver.counts(),
                    round_trips: receiver.round_trips,
                });
            }
        }
    }
}

struct Sender {
    plan: Plan,
    /// Packets whose turn has come, whether or not they could be sent.
    scheduled: u64,
    counts: SendCounts,
}

impl Sender {
    fn new(plan: Plan) -> Self {
        Self {
            plan,
            scheduled: 0,
            counts: SendCounts {
                sent: 0,
                not_sent: 0,
            },
        }
    }

    /// Packets that should have been sent by now to keep the bitrate, and never
    /// more than the plan has in total.
    fn due(&self, elapsed: Duration) -> u64 {
        let elapsed = micros(elapsed.min(self.plan.duration()));
        // kbit/s times microseconds is a thousandth of a bit.
        let bytes = u64::from(self.plan.bitrate) * elapsed / 8000;
        bytes / PACKET_LEN as u64
    }

    fn send_due(&mut self, conn: &Connection, start: Instant) -> Result<(), MeasureError> {
        let due = self.due(start.elapsed());
        while self.scheduled < due {
            if conn.datagram_queue_space() < PACKET_LEN + QUEUE_OVERHEAD {
                self.counts.not_sent += due - self.scheduled;
                self.scheduled = due;
                break;
            }
            self.scheduled += 1;
            if queue(conn, MEDIA, micros(start.elapsed()), PACKET_LEN)? {
                self.counts.sent += 1;
            } else {
                self.counts.not_sent += 1;
            }
        }
        Ok(())
    }
}

#[derive(Default)]
struct Receiver {
    packets: u64,
    bytes: u64,
    /// When the previous packet was sent and received, each by its own clock.
    previous: Option<(u64, u64)>,
    spacing_error_sum: f64,
    round_trips: Vec<Duration>,
}

impl Receiver {
    fn take(&mut self, conn: &Connection, data: &[u8], now: u64) -> Result<(), MeasureError> {
        let Some((&[kind, ref time @ ..], _)) = data.split_first_chunk::<HEADER_LEN>() else {
            return Ok(());
        };
        let time = u64::from_be_bytes(*time);
        match kind {
            MEDIA => self.count(time, now, data.len()),
            PING => {
                queue(conn, PONG, time, HEADER_LEN)?;
            }
            // Bounded, so that a peer cannot fill the memory with answers.
            PONG if self.round_trips.len() < MAX_SECONDS as usize * 20 => {
                if let Some(elapsed) = now.checked_sub(time) {
                    self.round_trips.push(Duration::from_micros(elapsed));
                }
            }
            _ => {}
        }
        Ok(())
    }

    #[expect(
        clippy::cast_precision_loss,
        reason = "microseconds of an hour are exact"
    )]
    fn count(&mut self, sent: u64, received: u64, len: usize) {
        self.packets += 1;
        self.bytes += len as u64;
        if let Some((previous_sent, previous_received)) = self.previous {
            let at_sender = sent as f64 - previous_sent as f64;
            let at_receiver = received as f64 - previous_received as f64;
            self.spacing_error_sum += (at_receiver - at_sender).abs();
        }
        self.previous = Some((sent, received));
    }

    #[expect(clippy::cast_precision_loss, reason = "counts stay far below 2^52")]
    fn counts(&self) -> ReceiveCounts {
        let gaps = self.packets.saturating_sub(1).max(1);
        ReceiveCounts {
            packets: self.packets,
            bytes: self.bytes,
            jitter_us: self.spacing_error_sum / gaps as f64,
        }
    }
}

/// Queues one datagram of up to `len` bytes, less if the path is narrower.
/// Returns `false` if the path cannot take it at the moment.
fn queue(conn: &Connection, kind: u8, time: u64, len: usize) -> Result<bool, MeasureError> {
    let len = len.min(conn.max_datagram_len().unwrap_or(0));
    if len < HEADER_LEN {
        return Ok(false);
    }
    let mut data = vec![0; len];
    data[0] = kind;
    data[1..HEADER_LEN].copy_from_slice(&time.to_be_bytes());
    match conn.send_datagram(data) {
        Ok(()) => Ok(true),
        // The path became narrower just now.
        Err(DatagramError::TooLarge) => Ok(false),
        Err(error) => Err(error.into()),
    }
}

pub async fn send(conn: &Connection, message: &Control) -> Result<(), MeasureError> {
    let bytes = postcard::to_stdvec(message).map_err(|_| MeasureError::Protocol)?;
    Ok(conn.send_message(&bytes).await?)
}

pub async fn receive(conn: &Connection) -> Result<Control, MeasureError> {
    let message = timeout(PATIENCE, conn.recv_message())
        .await
        .map_err(|_| MeasureError::Timeout)??;
    decode(&message)
}

fn decode(bytes: &[u8]) -> Result<Control, MeasureError> {
    postcard::from_bytes(bytes).map_err(|_| MeasureError::Protocol)
}

fn micros(duration: Duration) -> u64 {
    u64::try_from(duration.as_micros()).unwrap_or(u64::MAX)
}

#[cfg(test)]
pub mod tests {
    use std::net::Ipv4Addr;

    use connect_core::identity::{DeviceRecord, ProfileKey};
    use connect_net::{Config, DeviceKey, Endpoint, Relays};

    use super::*;

    const PLAN: Plan = Plan {
        seconds: 10,
        bitrate: 4000,
    };

    #[test]
    fn percentiles_use_the_nearest_rank() {
        let samples = (1..=200).rev().map(Duration::from_millis).collect();
        let result = RoundTrip::from_samples(samples).unwrap();
        assert_eq!(
            result,
            RoundTrip {
                samples: 200,
                p50: 100.0,
                p95: 190.0,
                p99: 198.0,
                max: 200.0
            }
        );
        assert_eq!(RoundTrip::from_samples(vec![]), None);
        let one = RoundTrip::from_samples(vec![Duration::from_millis(3)]).unwrap();
        assert_eq!((one.p50, one.p99), (3.0, 3.0));
    }

    #[test]
    fn jitter_ignores_the_clock_offset_and_the_delay() {
        let mut steady = Receiver::default();
        for n in 0..10 {
            steady.count(1_000_000 + n * 2000, 5 + n * 2000, 100);
        }
        assert_eq!(steady.counts().packets, 10);
        assert_eq!(steady.counts().bytes, 1000);
        assert!(steady.counts().jitter_us.abs() < 1e-6);

        // Every second packet is 500 microseconds late.
        let mut shaky = Receiver::default();
        for n in 0..10 {
            shaky.count(n * 2000, n * 2000 + (n % 2) * 500, 100);
        }
        assert!((shaky.counts().jitter_us - 500.0).abs() < 1e-6);
    }

    #[test]
    fn hostile_numbers_do_not_break_the_arithmetic() {
        let mut receiver = Receiver::default();
        for time in [u64::MAX, 0, u64::MAX] {
            receiver.count(time, 1, 100);
        }
        assert!(receiver.counts().jitter_us.is_finite());

        // More received than the peer says it sent, or nothing sent at all.
        for sent in [0, 1] {
            let sent = SendCounts { sent, not_sent: 0 };
            let direction = Direction::new(sent, receiver.counts(), PLAN);
            assert!(direction.loss_percent.abs() < 1e-9);
        }
    }

    #[test]
    fn loss_is_relative_to_what_was_sent() {
        let sent = SendCounts {
            sent: 200,
            not_sent: 50,
        };
        let received = ReceiveCounts {
            packets: 190,
            bytes: 190 * 1000,
            jitter_us: 1500.0,
        };
        let direction = Direction::new(sent, received, PLAN);
        assert!((direction.loss_percent - 5.0).abs() < 1e-9);
        assert!((direction.jitter_ms - 1.5).abs() < 1e-9);
        assert!((direction.received_kbit_s - 152.0).abs() < 1e-9);
    }

    #[test]
    fn sender_keeps_the_bitrate_at_the_limits() {
        let one_second = Sender::new(PLAN).due(Duration::from_secs(1));
        assert_eq!(one_second, 500_000 / PACKET_LEN as u64);
        let largest = Sender::new(Plan {
            seconds: MAX_SECONDS,
            bitrate: MAX_BITRATE,
        });
        assert_eq!(
            largest.due(Duration::MAX),
            45_000_000_000 / PACKET_LEN as u64
        );
    }

    #[test]
    fn excessive_plans_are_refused() {
        assert!(PLAN.check().is_ok());
        for (seconds, bitrate) in [
            (0, 1),
            (1, 0),
            (MAX_SECONDS + 1, 1),
            (1, MAX_BITRATE + 1),
            (u32::MAX, u32::MAX),
        ] {
            assert!(Plan { seconds, bitrate }.check().is_err());
        }
    }

    /// Serves the next connection as `connect-probe listen` does.
    async fn serve_stream(
        listener: &Endpoint,
    ) -> Result<(Direction, Vec<PathChange>), MeasureError> {
        let conn = listener.accept().await.unwrap().accept().await.unwrap();
        let Request::Stream(plan) = request(&conn).await? else {
            panic!("a stream was asked for");
        };
        let result = serve(&conn, plan).await?;
        wait_for_close(&conn).await;
        Ok(result)
    }

    pub async fn start() -> Endpoint {
        let key = DeviceKey::generate();
        let profile = ProfileKey::generate().unwrap();
        let record = DeviceRecord::issue(&profile, key.node_id(), 1, 0);
        let config = Config {
            bind: vec![(Ipv4Addr::LOCALHOST, 0).into()],
            ..Config::new(Relays::None)
        };
        Endpoint::bind(key, &profile, &record, config)
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn both_directions_are_measured_over_loopback() {
        let (dialer, listener) = (start().await, start().await);
        let plan = Plan {
            seconds: 1,
            bitrate: 1000,
        };
        let serving = async { serve_stream(&listener).await.unwrap() };
        let dialing = async {
            let since = Instant::now();
            let conn = dialer.connect(&listener.address()).await.unwrap();
            let outcome = dial(&conn, plan, since).await.unwrap();
            conn.close();
            outcome
        };
        let (outcome, (at_listener, _)) = tokio::join!(dialing, serving);

        assert_eq!(outcome.to_listener, at_listener);
        assert_eq!(outcome.paths.last().unwrap().kind, PathKind::Direct);
        assert_eq!(outcome.listener_path, Some(PathKind::Direct));
        assert!(outcome.round_trip.unwrap().samples > 0);
        for way in [&outcome.to_listener, &outcome.from_listener] {
            // 1000 kbit in packets of 1100 bytes.
            assert_eq!(way.sent + way.not_sent, 113);
            assert!(way.received > 0 && way.received <= way.sent, "{way:?}");
        }
        dialer.close().await;
        listener.close().await;
    }

    #[tokio::test]
    async fn listener_refuses_an_excessive_plan() {
        let (dialer, listener) = (start().await, start().await);
        let serving = serve_stream(&listener);
        let dialing = async {
            let conn = dialer.connect(&listener.address()).await.unwrap();
            let plan = Plan {
                seconds: u32::MAX,
                bitrate: 1,
            };
            send(&conn, &Control::Start(plan)).await.unwrap();
            conn
        };
        let (result, _conn) = tokio::join!(serving, dialing);
        assert!(matches!(result, Err(MeasureError::PlanRefused)));
        dialer.close().await;
        listener.close().await;
    }
}
