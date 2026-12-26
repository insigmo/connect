//! Congestion control of a connection that carries a call.
//!
//! # The problem
//!
//! QUIC applies its congestion control to datagrams as well. The controller that
//! iroh uses by default, CUBIC, takes every loss for congestion. On a radio link
//! with 5% random loss its window shrinks to a few packets, and the datagrams
//! that do not fit wait in the queue or are dropped from it, although the link
//! has plenty of room. A call already has a rate control of its own that tells
//! the two kinds of loss apart, so two controllers would fight each other and
//! the one that understands less would win.
//!
//! # The solution
//!
//! Each connection has its own [`CallAware`] controller. Without a call it is
//! plain CUBIC. While a [`MediaControl`] exists and its rate is kept up to date,
//! the call decides instead:
//!
//! - **Pacing.** Everything on the connection together, media, messages and
//!   repeated data, leaves at no more than the granted rate, which is lower
//!   while messages are sent as well. QUIC puts waiting
//!   datagrams into a packet before stream data, so messages and files never
//!   push the media aside. As they share the bottleneck with it, the queue they
//!   cause is seen by the rate control of the call, which then lowers the grant
//!   for both.
//! - **Messages.** They have a budget of their own and are passed on in small
//!   pieces. A full packet takes 60 ms at 200 kbit/s, and the media behind it
//!   would wait for so long.
//! - **Files.** Their parts begin at a rate of their own, which can be far lower.
//!   A part that has begun moves at the rate of messages, because the messages
//!   after it wait for its end.
//! - **Leftovers.** What QUIC had accepted from messages before the call began
//!   cannot be held back, so it is sent first. See [`Leftovers`].
//! - **Window.** It is only a limit for the case that nothing is confirmed any
//!   more: what the granted rate sends in a round trip and [`UNCONFIRMED`].
//!   When the peer is silent, sending stops after that.
//! - **Expiry.** A grant ends after [`GRANT_LIFETIME`]. If the call hangs or
//!   forgets the connection, CUBIC takes over by itself.
//!
//! CUBIC follows the traffic during the call as well, so that it does not start
//! with a window from before.
//!
//! BBR, the other controller in the library, was not chosen: it also reduces the
//! rate at more than 2% loss and regularly fills and drains the queue to measure
//! the path, which a call hears as jitter.

use std::{
    any::Any,
    ops::RangeInclusive,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use iroh::endpoint::{
    Connection, Controller, ControllerFactory, ControllerMetrics, Path, RttEstimator,
};
use noq_proto::congestion::{Cubic, CubicConfig};

/// How long a granted rate is valid.
pub const GRANT_LIFETIME: Duration = Duration::from_secs(1);

/// Highest rate that can be granted, in bits per second.
pub const MAX_GRANT: u64 = 100_000_000;

/// Lowest rate, so that a connection is never stopped completely.
const MIN_GRANT: u64 = 64_000;

/// Lowest rate of messages: a photo may take long, but a text has to arrive.
const MIN_MESSAGES: u64 = 8_000;

/// Lowest rate of files. The peer gives up on one that does not move at all.
const MIN_FILES: u64 = 8_000;

/// How much may be sent without a confirmation, beyond a round trip.
const UNCONFIRMED: Duration = Duration::from_millis(500);

/// How long after the last piece of a message its transfer counts as going on.
const SHARING_ENDS: Duration = Duration::from_millis(500);

/// Messages are drained when none of them moved for this time.
const LEAST_QUIET: Duration = Duration::from_millis(40);
/// On a slow path the call does not wait longer for that.
const MAX_DRAIN: Duration = Duration::from_secs(3);

/// The window is never smaller. At the lowest bitrate of a call it lets several
/// seconds of speech through while nothing is confirmed. A full window opens again
/// only after a probe of QUIC, whose interval doubles every time.
const MIN_WINDOW: u64 = 48 * 1024;

/// Pieces of messages cover this time, so that a large one does not hold up the
/// media behind it.
const PIECE: Duration = Duration::from_millis(20);
const PIECE_LEN: RangeInclusive<u64> = 256..=16 * 1024;

/// The rates can change, so nobody waits longer than this before asking again.
const MAX_WAIT: Duration = Duration::from_millis(100);

/// Longest pause after a part of a file. The largest one that a peer may ask for
/// takes this long at the lowest rate.
const MAX_FILE_PAUSE: Duration = Duration::from_secs(66);

/// So much of a message leaves at once: a short text does not wait.
const MESSAGE_BURST: u64 = 2048;

/// Rates that a call grants its connection, in bits per second. Those of the
/// whole connection are limited to [`MAX_GRANT`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rates {
    /// For everything together while only datagrams are sent. Needs room for the
    /// peaks of the media.
    pub alone: u64,
    /// For everything together while messages are on their way as well.
    pub shared: u64,
    /// For messages.
    pub messages: u64,
    /// For the files among them, see
    /// [`Connection::file_turn`](crate::Connection::file_turn).
    pub files: u64,
}

#[derive(Debug, Clone, Copy)]
struct Grant {
    /// `None`: ordinary congestion control.
    bytes_per_second: Option<u64>,
    /// `None`: messages have to wait.
    messages_per_second: Option<u64>,
    files_per_second: u64,
    until: Instant,
}

impl Grant {
    fn new(bits_per_second: u64, rates: Rates, now: Instant) -> Self {
        Self {
            bytes_per_second: Some(bits_per_second.clamp(MIN_GRANT, MAX_GRANT) / 8),
            messages_per_second: Some(rates.messages.clamp(MIN_MESSAGES, MAX_GRANT) / 8),
            files_per_second: rates.files.clamp(MIN_FILES, MAX_GRANT) / 8,
            until: now + GRANT_LIFETIME,
        }
    }

    /// See [`Leftovers`].
    fn drain(now: Instant) -> Self {
        Self {
            bytes_per_second: None,
            messages_per_second: None,
            files_per_second: MIN_FILES / 8,
            until: now + GRANT_LIFETIME,
        }
    }
}

/// What a call and the controllers of all paths of its connection share.
#[derive(Debug, Default)]
pub(crate) struct Shared {
    taken: AtomicBool,
    grant: Mutex<Option<Grant>>,
    /// Bytes that messages may send now, and when that was calculated.
    budget: Mutex<Option<(u64, Instant)>>,
    /// When the next part of a file may begin.
    next_file: Mutex<Option<Instant>>,
    marks: AtomicU64,
}

impl Shared {
    fn grant(&self) -> MutexGuard<'_, Option<Grant>> {
        // The value is replaced as a whole and cannot be half written.
        self.grant.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn granted(&self, now: Instant) -> Option<u64> {
        self.grant()
            .filter(|grant| now < grant.until)
            .and_then(|grant| grant.bytes_per_second)
    }

    /// How many of the next `wanted` bytes of a message may be sent now, or how
    /// long to wait before asking again.
    pub fn admit(&self, wanted: usize, now: Instant) -> Result<usize, Duration> {
        let Some(grant) = self.grant().filter(|grant| now < grant.until) else {
            return Ok(wanted);
        };
        let Some(rate) = grant.messages_per_second else {
            return Err(LEAST_QUIET / 2);
        };
        let in_span = |span: Duration| {
            u64::try_from(u128::from(rate) * span.as_micros() / 1_000_000).unwrap_or(u64::MAX)
        };
        let piece = in_span(PIECE).clamp(*PIECE_LEN.start(), *PIECE_LEN.end());
        let piece = piece.min(wanted as u64);
        let most = MESSAGE_BURST.max(2 * piece);
        let mut budget = self.budget.lock().unwrap_or_else(PoisonError::into_inner);
        let (left, since) = budget.unwrap_or((most, now));
        let earned = in_span(now.saturating_duration_since(since));
        let left = left.saturating_add(earned).min(most);
        // Too short a time earns nothing and must not be forgotten.
        let since = if earned > 0 { now } else { since };
        if left >= piece {
            *budget = Some((left - piece, since));
            Ok(usize::try_from(piece).unwrap_or(wanted))
        } else {
            *budget = Some((left, since));
            let wait = Duration::from_micros((piece - left) * 1_000_000 / rate + 1);
            Err(wait.min(MAX_WAIT))
        }
    }

    /// Whether a part of a file of `len` bytes may begin now, or how long to wait
    /// before asking again.
    pub fn admit_file(&self, len: usize, now: Instant) -> Result<(), Duration> {
        let grant = self.grant().filter(|grant| now < grant.until);
        let mut next = self
            .next_file
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let Some(grant) = grant else {
            *next = None;
            return Ok(());
        };
        if grant.messages_per_second.is_none() {
            return Err(LEAST_QUIET / 2);
        }
        let len = u64::try_from(len).unwrap_or(u64::MAX);
        let cost = Duration::from_micros(len.saturating_mul(1_000_000) / grant.files_per_second)
            .min(MAX_FILE_PAUSE);
        // The pause follows the part, so nothing has to be saved up for a large
        // one. It becomes shorter when the rate rises.
        let begins = next.map_or(now, |at| at.min(now + cost));
        if begins > now {
            *next = Some(begins);
            return Err((begins - now).min(MAX_WAIT));
        }
        *next = Some(now + cost);
        Ok(())
    }
}

/// Parts of messages that the connection had accepted before the call began.
///
/// Their budget cannot be limited any more. At the low rate of a call that has
/// just begun they would fill its packets for many seconds, and the media would
/// wait behind them. So they leave first, as fast as ordinary congestion control
/// allows, while new parts wait. Media goes ahead of them even then.
#[derive(Debug)]
struct Leftovers {
    moved_at: Instant,
    deadline: Instant,
}

impl Leftovers {
    fn new(now: Instant) -> Self {
        Self {
            moved_at: now,
            deadline: now + MAX_DRAIN,
        }
    }

    /// Whether some are left, if messages have `moved` just now.
    fn remain(&mut self, moved: bool, rtt: Duration, now: Instant) -> bool {
        if moved {
            self.moved_at = now;
        }
        // With a small window they come in groups, one for each round trip.
        now < self.deadline && now < self.moved_at + LEAST_QUIET.max(rtt * 3 / 2)
    }
}

/// Lets a call decide how fast its connection sends. Obtained from
/// [`Connection::start_media`](crate::Connection::start_media).
///
/// Dropping it returns the connection to ordinary congestion control.
#[derive(Debug)]
pub struct MediaControl {
    shared: Arc<Shared>,
    conn: Connection,
    stream_frames: u64,
    sharing_until: Option<Instant>,
    leftovers: Option<Leftovers>,
}

impl MediaControl {
    /// `None` if the connection already has one.
    pub(crate) fn new(shared: &Arc<Shared>, conn: &Connection) -> Option<Self> {
        let taken = shared.taken.swap(true, Ordering::AcqRel);
        (!taken).then(|| Self {
            shared: shared.clone(),
            conn: conn.clone(),
            stream_frames: conn.stats().frame_tx.stream,
            sharing_until: None,
            leftovers: Some(Leftovers::new(Instant::now())),
        })
    }

    /// Grants rates to the connection.
    ///
    /// The caller takes over the duty of congestion control: it must lower the
    /// rates when the path is congested, whoever causes that, and repeat the
    /// call more often than once in [`GRANT_LIFETIME`].
    pub fn set_rates(&mut self, rates: Rates) {
        let now = Instant::now();
        // Counts all pieces of messages sent so far.
        let stream_frames = self.conn.stats().frame_tx.stream;
        let moved = stream_frames != self.stream_frames;
        if let Some(leftovers) = &mut self.leftovers {
            let paths = self.conn.paths();
            let rtt = paths.iter().find(Path::is_selected).map(|path| path.rtt());
            if leftovers.remain(moved, rtt.unwrap_or_default(), now) {
                self.stream_frames = stream_frames;
                *self.shared.grant() = Some(Grant::drain(now));
                return;
            }
            self.leftovers = None;
        }
        if moved {
            self.stream_frames = stream_frames;
            self.sharing_until = Some(now + SHARING_ENDS);
        }
        let sharing = self.sharing_until.is_some_and(|until| now < until);
        let everything = if sharing { rates.shared } else { rates.alone };
        *self.shared.grant() = Some(Grant::new(everything, rates, now));
    }

    /// How often routers on the way asked to slow down (ECN) while a rate was
    /// granted. The caller should react to an increase as to a loss caused by
    /// its rate.
    #[must_use]
    pub fn congestion_marks(&self) -> u64 {
        self.shared.marks.load(Ordering::Relaxed)
    }
}

impl Drop for MediaControl {
    fn drop(&mut self) {
        *self.shared.grant() = None;
        self.shared.taken.store(false, Ordering::Release);
    }
}

/// Makes the controllers of one connection, one for each path.
pub(crate) struct CallAwareFactory(pub Arc<Shared>);

impl ControllerFactory for CallAwareFactory {
    fn build(self: Arc<Self>, now: Instant, current_mtu: u16) -> Box<dyn Controller> {
        Box::new(CallAware {
            shared: self.0.clone(),
            usual: Cubic::new(Arc::new(CubicConfig::default()), now, current_mtu),
            rtt: Duration::ZERO,
        })
    }
}

/// CUBIC that steps aside during a call. See the module documentation.
#[derive(Debug, Clone)]
struct CallAware {
    shared: Arc<Shared>,
    usual: Cubic,
    rtt: Duration,
}

impl CallAware {
    fn granted_window(&self, bytes_per_second: u64) -> u64 {
        let span = u64::try_from((self.rtt + UNCONFIRMED).as_millis()).unwrap_or(u64::MAX);
        (bytes_per_second.saturating_mul(span) / 1000).max(MIN_WINDOW)
    }
}

impl Controller for CallAware {
    fn on_sent(&mut self, now: Instant, bytes: u64, largest_pn: u64) {
        self.usual.on_sent(now, bytes, largest_pn);
    }

    fn on_packet_sent(&mut self, now: Instant, bytes: u16, pn: u64) {
        self.usual.on_packet_sent(now, bytes, pn);
    }

    fn on_cwnd_limited(&mut self) {
        self.usual.on_cwnd_limited();
    }

    fn on_ack(
        &mut self,
        now: Instant,
        sent: Instant,
        bytes: u64,
        pn: u64,
        app_limited: bool,
        rtt: &RttEstimator,
    ) {
        self.rtt = rtt.get();
        self.usual.on_ack(now, sent, bytes, pn, app_limited, rtt);
    }

    fn on_end_acks(
        &mut self,
        now: Instant,
        in_flight: u64,
        app_limited: bool,
        largest_packet_num_acked: Option<u64>,
    ) {
        self.usual
            .on_end_acks(now, in_flight, app_limited, largest_packet_num_acked);
    }

    fn on_congestion_event(
        &mut self,
        now: Instant,
        sent: Instant,
        is_persistent_congestion: bool,
        is_ecn: bool,
        lost_bytes: u64,
        largest_lost_pn: u64,
    ) {
        if is_ecn && self.shared.granted(now).is_some() {
            self.shared.marks.fetch_add(1, Ordering::Relaxed);
        }
        self.usual.on_congestion_event(
            now,
            sent,
            is_persistent_congestion,
            is_ecn,
            lost_bytes,
            largest_lost_pn,
        );
    }

    fn on_packet_lost(&mut self, lost_bytes: u16, pn: u64, now: Instant) {
        self.usual.on_packet_lost(lost_bytes, pn, now);
    }

    fn on_spurious_congestion_event(&mut self) {
        self.usual.on_spurious_congestion_event();
    }

    fn on_mtu_update(&mut self, new_mtu: u16) {
        self.usual.on_mtu_update(new_mtu);
    }

    fn on_ack_frequency_update(&mut self, threshold: u64, requested_max_ack_delay: Duration) {
        self.usual
            .on_ack_frequency_update(threshold, requested_max_ack_delay);
    }

    fn window(&self) -> u64 {
        match self.shared.granted(Instant::now()) {
            Some(rate) => self.granted_window(rate),
            None => self.usual.window(),
        }
    }

    fn metrics(&self) -> ControllerMetrics {
        let mut metrics = self.usual.metrics();
        if let Some(rate) = self.shared.granted(Instant::now()) {
            metrics.congestion_window = self.granted_window(rate);
            metrics.pacing_rate = Some(rate);
        }
        metrics
    }

    fn clone_box(&self) -> Box<dyn Controller> {
        Box::new(self.clone())
    }

    fn initial_window(&self) -> u64 {
        self.usual.initial_window()
    }

    fn into_any(self: Box<Self>) -> Box<dyn Any> {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn controller() -> (Arc<Shared>, Box<dyn Controller>) {
        let shared = Arc::new(Shared::default());
        let factory = Arc::new(CallAwareFactory(shared.clone()));
        (shared, factory.build(Instant::now(), 1200))
    }

    fn rates(messages: u64, files: u64) -> Rates {
        Rates {
            alone: 0,
            shared: 0,
            messages,
            files,
        }
    }

    fn grant(shared: &Shared, bits_per_second: u64) {
        let rates = rates(80_000, 0);
        *shared.grant() = Some(Grant::new(bits_per_second, rates, Instant::now()));
    }

    /// Loses a packet in each of many round trips.
    fn lose(controller: &mut dyn Controller, ecn: bool) {
        let start = Instant::now();
        for step in 1..50 {
            let now = start + Duration::from_millis(step * 100);
            let sent = start + Duration::from_millis(step * 100 - 1);
            controller.on_congestion_event(now, sent, false, ecn, 1200, step);
        }
    }

    #[test]
    fn without_a_call_losses_shrink_the_window() {
        let (_, mut controller) = controller();
        let before = controller.window();
        lose(controller.as_mut(), false);
        assert!(controller.window() < before);
        assert!(controller.window() <= 2 * 1200);
        assert_eq!(controller.metrics().pacing_rate, None);
    }

    #[test]
    fn during_a_call_only_the_granted_rate_counts() {
        let (shared, mut controller) = controller();
        assert_eq!(controller.metrics().pacing_rate, None, "nothing granted");
        grant(&shared, 8_000_000);
        lose(controller.as_mut(), false);
        let metrics = controller.metrics();
        assert_eq!(metrics.pacing_rate, Some(1_000_000));
        // Half a second, as no round trip is known.
        assert_eq!(controller.window(), 500_000);
        assert_eq!(metrics.congestion_window, controller.window());

        grant(&shared, 0);
        assert_eq!(controller.metrics().pacing_rate, Some(MIN_GRANT / 8));
        assert_eq!(controller.window(), MIN_WINDOW);
        grant(&shared, u64::MAX);
        assert_eq!(controller.metrics().pacing_rate, Some(MAX_GRANT / 8));

        *shared.grant() = None;
        assert!(controller.window() <= 2 * 1200, "back to ordinary control");
        assert_eq!(controller.metrics().pacing_rate, None);
    }

    #[test]
    fn messages_keep_to_their_budget_in_small_pieces() {
        let shared = Shared::default();
        let start = Instant::now();
        assert_eq!(shared.admit(1_000_000, start), Ok(1_000_000), "no call");

        let mut sent = 0;
        let mut now = start;
        while now < start + Duration::from_secs(10) {
            // 80 kbit/s for messages.
            *shared.grant() = Some(Grant::new(1_000_000, rates(80_000, 0), now));
            match shared.admit(1_000_000, now) {
                Ok(piece) => {
                    assert!((1..=256).contains(&piece), "{piece}");
                    sent += piece;
                }
                Err(wait) => {
                    assert!(wait > Duration::ZERO);
                    now += wait;
                }
            }
        }
        assert!((100_000..104_000).contains(&sent), "{sent}");
        assert_eq!(
            shared.admit(1_000_000, now + GRANT_LIFETIME),
            Ok(1_000_000),
            "the call is gone"
        );
    }

    #[test]
    fn parts_of_files_begin_at_their_own_rate() {
        const PART: usize = 4096;
        let shared = Shared::default();
        let start = Instant::now();
        assert_eq!(shared.admit_file(PART, start), Ok(()), "no call");
        assert_eq!(shared.admit_file(PART, start), Ok(()));

        let begun_in = |files: u64, from: u64| {
            let from = start + Duration::from_secs(from);
            let (mut begun, mut now) = (0, from);
            while now < from + Duration::from_secs(10) {
                *shared.grant() = Some(Grant::new(1_000_000, rates(500_000, files), now));
                match shared.admit_file(PART, now) {
                    Ok(()) => begun += PART,
                    Err(wait) => now += wait,
                }
            }
            begun
        };
        // 80 kbit/s for 10 s.
        let slow = begun_in(80_000, 0);
        assert!((96_000..110_000).contains(&slow), "{slow}");
        // It is never zero, and a higher rate counts at once.
        let least = begun_in(0, 20);
        assert!((2 * PART..=4 * PART).contains(&least), "{least}");
        let fast = begun_in(800_000, 30);
        assert!(fast > 950_000, "{fast}");

        let later = start + Duration::from_mins(1);
        assert_eq!(shared.admit_file(PART, later), Ok(()), "the call is gone");
        *shared.grant() = Some(Grant::drain(later));
        assert!(shared.admit_file(PART, later).is_err(), "leftovers first");
    }

    #[test]
    fn leftovers_end_when_nothing_moves_or_after_a_limit() {
        let start = Instant::now();
        let after = |millis| start + Duration::from_millis(millis);
        let rtt = Duration::from_millis(100);
        let mut leftovers = Leftovers::new(start);
        assert!(leftovers.remain(false, rtt, after(100)));
        assert!(leftovers.remain(true, rtt, after(140)));
        assert!(leftovers.remain(false, rtt, after(280)));
        assert!(!leftovers.remain(false, rtt, after(300)));

        let mut endless = Leftovers::new(start);
        assert!((1..300).all(|step| endless.remain(true, rtt, after(step * 10))));
        assert!(!endless.remain(true, rtt, after(3000)));

        let shared = Shared::default();
        *shared.grant() = Some(Grant::drain(start));
        assert!(shared.admit(1, start).is_err(), "new parts wait");
        assert_eq!(shared.granted(start), None, "ordinary control");
    }

    #[test]
    fn a_forgotten_grant_expires() {
        let (shared, _) = controller();
        grant(&shared, 8_000_000);
        let now = Instant::now();
        assert!(shared.granted(now).is_some());
        assert!(shared.granted(now + GRANT_LIFETIME).is_none());
    }

    #[test]
    fn routers_that_ask_to_slow_down_are_counted() {
        let (shared, mut controller) = controller();
        lose(controller.as_mut(), true);
        let marks = || shared.marks.load(Ordering::Relaxed);
        assert_eq!(marks(), 0, "no rate was granted");
        grant(&shared, 1_000_000);
        let now = Instant::now();
        controller.on_congestion_event(now, now, false, true, 0, 1);
        assert_eq!(marks(), 1);
    }
}
