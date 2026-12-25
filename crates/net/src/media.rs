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
//!   repeated data, leaves at no more than the granted rate. QUIC puts waiting
//!   datagrams into a packet before stream data, so messages and files get what
//!   the call leaves over and never push it aside. As they share the bottleneck
//!   with the media, the queue they cause is seen by the rate control of the
//!   call, which then lowers the grant for both.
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
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use iroh::endpoint::{Controller, ControllerFactory, ControllerMetrics, RttEstimator};
use noq_proto::congestion::{Cubic, CubicConfig};

/// How long a granted rate is valid.
pub const GRANT_LIFETIME: Duration = Duration::from_secs(1);

/// Highest rate that can be granted, in bits per second.
pub const MAX_GRANT: u64 = 100_000_000;

/// Lowest rate, so that a connection is never stopped completely.
const MIN_GRANT: u64 = 64_000;

/// How much may be sent without a confirmation, beyond a round trip.
const UNCONFIRMED: Duration = Duration::from_millis(500);

/// The window is never smaller. At the lowest bitrate of a call it lets several
/// seconds of speech through while nothing is confirmed. A full window opens again
/// only after a probe of QUIC, whose interval doubles every time.
const MIN_WINDOW: u64 = 48 * 1024;

#[derive(Debug, Clone, Copy)]
struct Grant {
    bytes_per_second: u64,
    until: Instant,
}

/// What a call and the controllers of all paths of its connection share.
#[derive(Debug, Default)]
pub(crate) struct Shared {
    taken: AtomicBool,
    grant: Mutex<Option<Grant>>,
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
            .map(|grant| grant.bytes_per_second)
    }
}

/// Lets a call decide how fast its connection sends. Obtained from
/// [`Connection::start_media`](crate::Connection::start_media).
///
/// Dropping it returns the connection to ordinary congestion control.
#[derive(Debug)]
pub struct MediaControl {
    shared: Arc<Shared>,
}

impl MediaControl {
    /// `None` if the connection already has one.
    pub(crate) fn new(shared: &Arc<Shared>) -> Option<Self> {
        let taken = shared.taken.swap(true, Ordering::AcqRel);
        (!taken).then(|| Self {
            shared: shared.clone(),
        })
    }

    /// Grants a rate in bits per second for everything on the connection
    /// together, limited to [`MAX_GRANT`].
    ///
    /// The caller takes over the duty of congestion control: it must lower the
    /// rate when the path is congested, whoever causes that, and repeat the call
    /// more often than once in [`GRANT_LIFETIME`].
    pub fn set_rate(&self, bits_per_second: u64) {
        *self.shared.grant() = Some(Grant {
            bytes_per_second: bits_per_second.clamp(MIN_GRANT, MAX_GRANT) / 8,
            until: Instant::now() + GRANT_LIFETIME,
        });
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

    /// Loses a packet in each of many round trips.
    fn lose(controller: &mut dyn Controller, ecn: bool) {
        let start = Instant::now();
        for step in 1..50 {
            let now = start + Duration::from_millis(step * 100);
            let sent = now - Duration::from_millis(1);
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
        let call = MediaControl::new(&shared).unwrap();
        assert_eq!(controller.metrics().pacing_rate, None, "nothing granted");
        call.set_rate(8_000_000);
        lose(controller.as_mut(), false);
        let metrics = controller.metrics();
        assert_eq!(metrics.pacing_rate, Some(1_000_000));
        // Half a second, as no round trip is known.
        assert_eq!(controller.window(), 500_000);
        assert_eq!(metrics.congestion_window, controller.window());

        call.set_rate(0);
        assert_eq!(controller.metrics().pacing_rate, Some(MIN_GRANT / 8));
        assert_eq!(controller.window(), MIN_WINDOW);
        call.set_rate(u64::MAX);
        assert_eq!(controller.metrics().pacing_rate, Some(MAX_GRANT / 8));

        drop(call);
        assert!(controller.window() <= 2 * 1200, "back to ordinary control");
        assert_eq!(controller.metrics().pacing_rate, None);
    }

    #[test]
    fn a_forgotten_grant_expires() {
        let (shared, _) = controller();
        let call = MediaControl::new(&shared).unwrap();
        call.set_rate(8_000_000);
        let now = Instant::now();
        assert!(shared.granted(now).is_some());
        assert!(shared.granted(now + GRANT_LIFETIME).is_none());
    }

    #[test]
    fn a_connection_has_one_call_at_a_time() {
        let shared = Arc::new(Shared::default());
        let first = MediaControl::new(&shared).unwrap();
        assert!(MediaControl::new(&shared).is_none());
        drop(first);
        assert!(MediaControl::new(&shared).is_some());
    }

    #[test]
    fn routers_that_ask_to_slow_down_are_counted() {
        let (shared, mut controller) = controller();
        lose(controller.as_mut(), true);
        let call = MediaControl::new(&shared).unwrap();
        assert_eq!(call.congestion_marks(), 0, "no rate was granted");
        call.set_rate(1_000_000);
        let now = Instant::now();
        controller.on_congestion_event(now, now, false, true, 0, 1);
        assert_eq!(call.congestion_marks(), 1);
    }
}
