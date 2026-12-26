//! Drives a session over a connection.

use std::{
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

use connect_media::{
    AudioPlayout, Config, Event, MIN_DATAGRAM, PACE, PathKind, PushError, Session, Stats,
    VideoFrame,
};
use connect_net::{CloseReason, Connection, DatagramError, MediaControl, PathInfo, Rates};
use tokio::{
    sync::{Notify, watch},
    time::sleep_until,
};

/// Limit for the connection relative to the rate of the session. The part above
/// [`PACE`] keeps QUIC from delaying the media when a timer is late.
const ALONE: f64 = PACE * 1.2;
/// Share that messages and files get even if the call uses its full rate.
const MESSAGES: f64 = 0.12;
/// The same for files, which otherwise get only what the call leaves over.
const FILES: f64 = 0.02;
/// Datagrams given to QUIC in advance cover this time. Those that wait in the
/// session instead can still be reordered, replaced or dropped.
const QUEUE_TIME: f64 = 0.02;
const MIN_QUEUE: usize = 4 * 1200;
/// How soon to look again while QUIC holds datagrams back.
const RETRY: Duration = Duration::from_millis(2);
/// Shortest pause of the loop, in case nobody takes a frame that is due.
const LEAST_PAUSE: Duration = Duration::from_millis(1);

/// Why a call could not start.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum StartError {
    /// Another call uses the connection.
    #[error("the connection already carries a call")]
    Busy,
    /// The peer or the path does not carry datagrams of a useful size.
    #[error("the connection does not carry media datagrams")]
    NoDatagrams,
}

/// Why a call ended.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum EndReason {
    /// This side ended it. The connection remains.
    #[error("the call was ended here")]
    HungUp,
    /// The connection ended, and the call with it.
    #[error("connection ended: {0}")]
    ConnectionLost(CloseReason),
}

struct Shared {
    session: Mutex<Session>,
    epoch: Instant,
    /// There is something new to send.
    input: Notify,
    /// There may be something new to take.
    output: Notify,
    stop: Notify,
    ended: watch::Sender<Option<EndReason>>,
}

impl Shared {
    fn session(&self) -> MutexGuard<'_, Session> {
        // A panic inside the session leaves numbers behind, not broken memory.
        self.session.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn clock(&self, at: Instant) -> Duration {
        at.saturating_duration_since(self.epoch)
    }

    fn now(&self) -> Duration {
        self.epoch.elapsed()
    }

    /// Waits until `take` returns something or the call has ended.
    async fn next<T>(
        &self,
        mut take: impl FnMut(&mut Session, Duration) -> Option<T>,
    ) -> Option<T> {
        loop {
            let mut output = std::pin::pin!(self.output.notified());
            // From here on no notification is missed.
            output.as_mut().enable();
            let taken = take(&mut self.session(), self.now());
            if taken.is_some() || self.ended.borrow().is_some() {
                return taken;
            }
            output.await;
        }
    }
}

/// One side of a call in progress.
///
/// The methods may be called from any thread. None of them waits for the
/// network, except those marked `async`; the others hold a lock for the time of
/// a small computation. Dropping it ends the call like
/// [`hang_up`](Self::hang_up).
pub struct Call {
    shared: Arc<Shared>,
}

impl Call {
    /// Begins to exchange media. Both sides have to do this with the same
    /// [`Config::call`], which differs from that of earlier calls on this
    /// connection.
    ///
    /// Nobody else may receive datagrams from `conn` during the call.
    ///
    /// # Errors
    ///
    /// Returns [`StartError`] if the connection carries another call or cannot
    /// carry media.
    ///
    /// # Panics
    ///
    /// Panics outside of a Tokio runtime.
    pub fn start(conn: Connection, config: Config) -> Result<Self, StartError> {
        let max_datagram = conn
            .max_datagram_len()
            .filter(|max| *max >= MIN_DATAGRAM)
            .ok_or(StartError::NoDatagrams)?;
        let control = conn.start_media().ok_or(StartError::Busy)?;
        let path = conn.path();
        // Without a selected path assume the one with the lower limits.
        let kind = path
            .as_ref()
            .map_or(PathKind::Relay, |path| media_path(path.kind));
        let shared = Arc::new(Shared {
            session: Mutex::new(Session::new(Duration::ZERO, config, kind, max_datagram)),
            epoch: Instant::now(),
            input: Notify::new(),
            output: Notify::new(),
            stop: Notify::new(),
            ended: watch::Sender::new(None),
        });
        let mut driver = Driver {
            shared: shared.clone(),
            conn,
            control,
            marks: 0,
        };
        // Before anybody can queue a file at the rate of a connection without
        // a call.
        driver.step();
        tokio::spawn(driver.run(path));
        Ok(Self { shared })
    }

    /// Sends one encoded audio frame of 20 ms, captured at `captured`. Needed for
    /// every 20 ms, with an empty frame for silence.
    ///
    /// # Errors
    ///
    /// See [`Session::push_audio`].
    pub fn send_audio(&self, captured: Instant, frame: &[u8]) -> Result<(), PushError> {
        let captured = self.shared.clock(captured);
        let now = self.shared.now();
        self.shared.session().push_audio(now, captured, frame)?;
        self.shared.input.notify_one();
        Ok(())
    }

    /// Whether the next picture should be encoded at all, see
    /// [`Session::video_ready`].
    #[must_use]
    pub fn video_ready(&self) -> bool {
        self.shared.session().video_ready(self.shared.now())
    }

    /// Sends one encoded video frame, captured at `captured`.
    ///
    /// # Errors
    ///
    /// See [`Session::push_video`].
    pub fn send_video(
        &self,
        captured: Instant,
        keyframe: bool,
        frame: &[u8],
    ) -> Result<(), PushError> {
        let captured = self.shared.clock(captured);
        let now = self.shared.now();
        let result = self
            .shared
            .session()
            .push_video(now, captured, keyframe, frame);
        self.shared.input.notify_one();
        result
    }

    /// The frame to play in the next 20 ms. For the sound card, whenever it needs
    /// more.
    #[must_use]
    pub fn play_audio(&self) -> AudioPlayout {
        self.shared.session().poll_audio(self.shared.now())
    }

    /// The next video frame, if one is due now.
    #[must_use]
    pub fn try_video(&self) -> Option<VideoFrame> {
        self.shared.session().poll_video(self.shared.now())
    }

    /// Waits for the next video frame, to be decoded and shown at once. Returns
    /// `None` once the call has ended. Can be cancelled without loss.
    pub async fn next_video(&self) -> Option<VideoFrame> {
        self.shared.next(Session::poll_video).await
    }

    /// Asks the peer for a keyframe after the decoder failed, see
    /// [`Session::request_keyframe`].
    pub fn request_keyframe(&self) {
        self.shared.session().request_keyframe();
        self.shared.input.notify_one();
    }

    /// The next event, if there is one now.
    #[must_use]
    pub fn try_event(&self) -> Option<Event> {
        self.shared.session().poll_event(self.shared.now())
    }

    /// Waits for the next thing that encoders or the call screen have to act on.
    /// Returns `None` once the call has ended. Can be cancelled without loss.
    pub async fn next_event(&self) -> Option<Event> {
        self.shared.next(Session::poll_event).await
    }

    /// Turns this side's video on or off. It is on at the start.
    pub fn set_video_enabled(&self, enabled: bool) {
        let now = self.shared.now();
        self.shared.session().set_video_enabled(now, enabled);
        self.shared.input.notify_one();
    }

    /// See [`Session::set_audio_output_delay`].
    pub fn set_audio_output_delay(&self, delay: Duration) {
        self.shared.session().set_audio_output_delay(delay);
    }

    /// See [`Session::set_ceilings`].
    pub fn set_ceilings(&self, direct: u32, relay: u32) {
        self.shared.session().set_ceilings(direct, relay);
    }

    /// Numbers for the call screen and for measurements.
    #[must_use]
    pub fn stats(&self) -> Stats {
        self.shared.session().stats(self.shared.now())
    }

    /// Why the call ended, or `None` while it goes on.
    #[must_use]
    pub fn end_reason(&self) -> Option<EndReason> {
        self.shared.ended.borrow().clone()
    }

    /// Waits until the call has ended.
    pub async fn ended(&self) -> EndReason {
        let mut ended = self.shared.ended.subscribe();
        // The sender lives as long as `self`.
        let reason = ended.wait_for(Option::is_some).await;
        reason
            .ok()
            .and_then(|reason| reason.clone())
            .unwrap_or(EndReason::HungUp)
    }

    /// Ends the call. Afterwards the connection has its ordinary congestion
    /// control again and can carry another call. Media that has not left yet is
    /// discarded. The peer is not told: that is up to the signalling.
    pub async fn hang_up(&self) -> Stats {
        self.shared.stop.notify_one();
        self.ended().await;
        self.stats()
    }
}

impl Drop for Call {
    fn drop(&mut self) {
        self.shared.stop.notify_one();
    }
}

impl std::fmt::Debug for Call {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Call")
            .field("ended", &self.end_reason())
            .finish_non_exhaustive()
    }
}

fn media_path(kind: connect_net::PathKind) -> PathKind {
    match kind {
        connect_net::PathKind::Direct => PathKind::Direct,
        connect_net::PathKind::Relay => PathKind::Relay,
    }
}

/// Reports the end of the call even if the driver panics or its task is dropped
/// with the runtime, so that nobody waits forever.
struct Ending(Arc<Shared>, EndReason);

impl Drop for Ending {
    fn drop(&mut self) {
        self.0.ended.send_replace(Some(self.1.clone()));
        self.0.output.notify_waiters();
    }
}

struct Driver {
    shared: Arc<Shared>,
    conn: Connection,
    control: MediaControl,
    marks: u64,
}

impl Driver {
    async fn run(mut self, started_on: Option<PathInfo>) {
        // Declared first and dropped last, but the control must be free before
        // the end is announced.
        let mut ending = Ending(self.shared.clone(), EndReason::HungUp);
        ending.1 = self.work(started_on).await;
        drop(self);
        drop(ending);
    }

    async fn work(&mut self, started_on: Option<PathInfo>) -> EndReason {
        let shared = self.shared.clone();
        let conn = self.conn.clone();
        let mut changes = conn.path_changes();
        let mut current = started_on.map(|path| (path.kind, path.remote().to_owned()));
        loop {
            let wake = self.step();
            shared.output.notify_waiters();
            tokio::select! {
                biased;
                () = shared.stop.notified() => return EndReason::HungUp,
                Some(path) = changes.next() => {
                    let path = (path.kind, path.remote().to_owned());
                    // The first one is usually the path the call began on.
                    if current.as_ref() != Some(&path) {
                        let mut session = shared.session();
                        session.set_path(shared.now(), media_path(path.0));
                        current = Some(path);
                    }
                }
                datagram = conn.recv_datagram() => match datagram {
                    // A bad datagram is counted by the session and ignored.
                    Ok(datagram) => {
                        let _ = shared.session().handle_datagram(shared.now(), &datagram);
                    }
                    Err(reason) => return EndReason::ConnectionLost(reason),
                },
                () = shared.input.notified() => {}
                () = sleep_until(wake.into()) => {}
            }
        }
    }

    /// Sends what is due and returns when to look again.
    fn step(&mut self) -> Instant {
        let now = self.shared.now();
        let mut session = self.shared.session();
        let marks = self.control.congestion_marks();
        if marks != self.marks {
            self.marks = marks;
            session.congestion_marked(now);
        }
        if let Some(max) = self.conn.max_datagram_len() {
            session.set_max_datagram(max);
        }
        let target = session.target_bitrate();
        let spare = session.spare_bitrate();
        // They come on top in the limit of the connection. Within it, they would make
        // the media wait in front of the network. The session takes such a wait for a
        // queue on the way and lowers its rate, and with it their own share.
        let messages = spare.max(target * MESSAGES);
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "positive and far below 2^53"
        )]
        let (rates, queue) = (
            Rates {
                alone: (target * ALONE) as u64,
                shared: (target * ALONE + messages) as u64,
                messages: messages as u64,
                files: spare.max(target * FILES) as u64,
            },
            (target / 8.0 * QUEUE_TIME) as usize,
        );
        self.control.set_rates(rates);

        let mut held_back = false;
        loop {
            if self.conn.datagram_queue_len() >= queue.max(MIN_QUEUE) {
                held_back = true;
                break;
            }
            let Some(datagram) = session.poll_datagram(now) else {
                break;
            };
            match self.conn.send_datagram(datagram) {
                // Too large: the path became narrower just now. The datagram is
                // lost, and the next step uses the new size.
                Ok(()) | Err(DatagramError::TooLarge) => {}
                // The connection ended, which receiving reports.
                Err(_) => break,
            }
        }
        let pause = if held_back {
            RETRY
        } else {
            let wait = session.next_wakeup().saturating_sub(self.shared.now());
            wait.max(LEAST_PAUSE)
        };
        Instant::now() + pause
    }
}
