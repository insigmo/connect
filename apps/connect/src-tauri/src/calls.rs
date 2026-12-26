//! A call on the screen of a phone: the place where the signalling, the media of
//! [`connect_call`] and the native call screen meet.
//!
//! # For the signalling
//!
//! `Phone::open_call` opens the screen and returns a [`CallScreen`]. The
//! signalling tells it the [`Stage`] of the call, gives it the running [`Call`]
//! with [`CallScreen::connect`], and hears from [`CallScreen::next_action`] what
//! the user pressed. It never touches a camera, a codec or a view.
//!
//! # For the screen
//!
//! The Kotlin side in `gen/android` has its own threads and only calls into this
//! module, through `bridge`. Nothing calls back. Sound is coded here, because
//! Android has no encoder for Opus before version 10 and no way to conceal a
//! lost frame. Pictures are coded by the chips of the phone and pass through as
//! bytes, never through the webview and never as text.

#![allow(
    dead_code,
    reason = "until the signalling exists, only tests use all of it"
)]

mod picture;
mod sound;

#[cfg(target_os = "android")]
mod bridge;
#[cfg(any(test, debug_assertions))]
mod probe;
#[cfg(all(target_os = "android", debug_assertions))]
pub(crate) mod trial;

use std::{
    future::pending,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicI64, Ordering},
    },
    time::{Duration, Instant},
};

use connect_call::{
    Call,
    media::{AudioPlayout, Event, Stats, VideoFrame, VideoTarget},
};
use tokio::{
    runtime::Handle,
    sync::{Notify, mpsc, watch},
    time::{sleep, timeout},
};

pub(crate) use picture::VideoCodec;
use sound::{SoundDecoder, SoundEncoder};

/// The threads of the screen look at least this often whether they should end.
const PATIENCE: Duration = Duration::from_millis(300);

/// Who the call is with and how it began.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Party {
    /// As the user calls them.
    pub(crate) name: String,
    /// The camera is on from the start.
    pub(crate) video: bool,
}

/// What the screen shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stage {
    /// Looking for the device of the other person.
    Calling,
    /// It rings there.
    Ringing,
    /// The other person calls. The user can answer or decline.
    Incoming,
    /// Both have agreed; there may be no sound yet.
    Active,
    /// Final. The screen says why and closes.
    Ended(Ending),
}

/// Why a call is over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Ending {
    /// One of the two has hung up, or nobody needs the call any more.
    HungUp,
    /// The other person does not want to talk now.
    Declined,
    /// The other person talks to somebody else.
    Busy,
    /// It rang for too long.
    NoAnswer,
    /// The device of the other person was not found.
    Unreachable,
    /// The connection broke during the call.
    Lost,
}

/// What the user wants.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Action {
    /// Answers an incoming call.
    Answer,
    /// Declines, gives up or hangs up. The screen is closing already.
    HangUp,
}

/// There is a call on the screen already.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Busy;

/// Something for the threads of the screen to act on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScreenEvent {
    /// Nothing has happened for a while.
    Nothing,
    Stage(Stage),
    /// Media flows from now on. This side sends its pictures in this format.
    Connected(VideoCodec),
    /// Settings for the video encoder; without any it stops.
    Encoder(Option<VideoTarget>),
    Keyframe,
    PeerVideo(bool),
}

/// The next picture, before it is taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct NextPicture {
    len: usize,
    keyframe: bool,
    /// Known for keyframes only.
    codec: Option<VideoCodec>,
    /// Time since this phone itself captured the picture, if the other side sent
    /// it back. For measurements.
    age: Option<Duration>,
}

#[derive(Clone)]
struct Media {
    call: Arc<Call>,
    codec: VideoCodec,
}

/// What the threads of the screen have seen so far.
struct Seen {
    stage: watch::Receiver<Stage>,
    media: watch::Receiver<Option<Media>>,
}

/// One call, as the screen sees it.
struct Slot {
    runtime: Handle,
    stage: watch::Sender<Stage>,
    media: watch::Sender<Option<Media>>,
    seen: tokio::sync::Mutex<Seen>,
    actions: mpsc::UnboundedSender<Action>,
    keyframe: Notify,
    waiting: Mutex<Option<VideoFrame>>,
    encoder: Mutex<Option<SoundEncoder>>,
    decoder: Mutex<Option<SoundDecoder>>,
    #[cfg(any(test, debug_assertions))]
    probe: Mutex<probe::Probe>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The call on the screen. There is never a second one.
static CURRENT: Mutex<Option<(i64, Arc<Slot>)>> = Mutex::new(None);
static NEXT_ID: AtomicI64 = AtomicI64::new(1);

/// The call with this number, unless it was replaced.
fn find(id: i64) -> Option<Arc<Slot>> {
    let current = lock(&CURRENT);
    let (known, slot) = current.as_ref()?;
    (*known == id).then(|| slot.clone())
}

/// When something was captured that is `age` old now.
fn captured(age: Duration) -> Instant {
    let now = Instant::now();
    now.checked_sub(age).unwrap_or(now)
}

impl Slot {
    fn new(runtime: Handle, stage: Stage) -> (Arc<Self>, mpsc::UnboundedReceiver<Action>) {
        let (actions, receiver) = mpsc::unbounded_channel();
        let stage = watch::Sender::new(stage);
        let media = watch::Sender::new(None);
        let mut seen = Seen {
            stage: stage.subscribe(),
            media: media.subscribe(),
        };
        // The first stage is news for the screen.
        seen.stage.mark_changed();
        let slot = Self {
            runtime,
            stage,
            media,
            seen: tokio::sync::Mutex::new(seen),
            actions,
            keyframe: Notify::new(),
            waiting: Mutex::new(None),
            encoder: Mutex::new(SoundEncoder::new()),
            decoder: Mutex::new(SoundDecoder::new()),
            #[cfg(any(test, debug_assertions))]
            probe: Mutex::default(),
        };
        (Arc::new(slot), receiver)
    }

    fn call(&self) -> Option<Arc<Call>> {
        self.media.borrow().as_ref().map(|media| media.call.clone())
    }

    fn is_over(&self) -> bool {
        matches!(*self.stage.borrow(), Stage::Ended(_))
    }

    /// After the end nothing changes the stage any more.
    fn set_stage(&self, stage: Stage) {
        self.stage.send_if_modified(|now| {
            let is_news = !matches!(now, Stage::Ended(_)) && *now != stage;
            if is_news {
                *now = stage;
            }
            is_news
        });
        if matches!(stage, Stage::Ended(_))
            && let Some(media) = self.media.send_replace(None)
        {
            self.end(media.call);
        }
    }

    fn end(&self, call: Arc<Call>) {
        self.runtime.spawn(async move { call.hang_up().await });
    }

    /// The user pressed something.
    fn act(&self, action: Action) {
        // The signalling may be gone; the end of the call is not up to it.
        let _ = self.actions.send(action);
        if action == Action::HangUp {
            self.set_stage(Stage::Ended(Ending::HungUp));
        }
    }

    /// Waits for the next event, for one thread of the screen.
    async fn next_event(&self) -> ScreenEvent {
        let mut seen = self.seen.lock().await;
        let Seen { stage, media } = &mut *seen;
        let call = self.call();
        let from_call = async {
            if let Some(call) = call
                && let Some(event) = call.next_event().await
            {
                return event;
            }
            // Nothing more comes from a call that has ended. Another one or the
            // end of everything is announced differently.
            pending().await
        };
        tokio::select! {
            biased;
            Ok(()) = stage.changed() => ScreenEvent::Stage(*stage.borrow_and_update()),
            Ok(()) = media.changed() => match &*media.borrow_and_update() {
                Some(media) => ScreenEvent::Connected(media.codec),
                None => ScreenEvent::Nothing,
            },
            () = self.keyframe.notified() => ScreenEvent::Keyframe,
            event = from_call => match event {
                Event::Encoder(target) => {
                    if let Some(encoder) = &mut *lock(&self.encoder) {
                        encoder.set_bitrate(target.audio_bitrate);
                    }
                    ScreenEvent::Encoder(target.video)
                }
                Event::KeyframeNeeded => ScreenEvent::Keyframe,
                Event::PeerVideo { on } => ScreenEvent::PeerVideo(on),
                // A kind that this version does not know.
                _ => ScreenEvent::Nothing,
            },
            () = sleep(PATIENCE) => ScreenEvent::Nothing,
        }
    }

    /// Sends 20 ms of sound, or silence, that was recorded `age` ago.
    fn send_sound(&self, samples: Option<&mut [i16]>, age: Duration) {
        let Some(call) = self.call() else {
            return;
        };
        let captured = captured(age);
        let frame = samples.and_then(|samples| {
            #[cfg(any(test, debug_assertions))]
            lock(&self.probe).recorded(samples, captured, age);
            lock(&self.encoder).as_mut()?.encode(samples)
        });
        // The encoder never makes a frame that is too large.
        let _ = call.send_audio(captured, frame.as_deref().unwrap_or_default());
    }

    /// Fills `samples` with the next 20 ms to play.
    fn play_sound(&self, samples: &mut [i16]) {
        let playout = self
            .call()
            .map_or(AudioPlayout::Idle, |call| call.play_audio());
        if let Some(decoder) = &mut *lock(&self.decoder) {
            decoder.play(&playout, samples);
        } else {
            samples.fill(0);
        }
        #[cfg(any(test, debug_assertions))]
        lock(&self.probe).played(samples, Instant::now());
    }

    fn send_picture(&self, age: Duration, keyframe: bool, frame: &[u8]) {
        if let Some(call) = self.call() {
            let captured = captured(age);
            #[cfg(any(test, debug_assertions))]
            lock(&self.probe).picture_sent(frame, captured);
            // The call asks for a keyframe itself when it needs one.
            let _ = call.send_video(captured, keyframe, frame);
        }
    }

    /// Waits a moment for the next picture. It stays here until
    /// [`take_picture`](Self::take_picture).
    async fn next_picture(&self) -> Option<NextPicture> {
        let is_waiting = lock(&self.waiting).is_some();
        if !is_waiting {
            let next = async {
                if let Some(call) = self.call()
                    && let Some(frame) = call.next_video().await
                {
                    return frame;
                }
                pending().await
            };
            let frame = timeout(PATIENCE, next).await.ok()?;
            *lock(&self.waiting) = Some(frame);
        }
        let waiting = lock(&self.waiting);
        let frame = waiting.as_ref()?;
        #[cfg(any(test, debug_assertions))]
        let age = lock(&self.probe).picture_came_back(&frame.data);
        #[cfg(not(any(test, debug_assertions)))]
        let age = None;
        let codec = VideoCodec::of_keyframe(&frame.data).filter(|_| frame.keyframe);
        Some(NextPicture {
            len: frame.data.len(),
            keyframe: frame.keyframe,
            codec,
            age,
        })
    }

    /// Copies the waiting picture into the buffer of a decoder. Returns its
    /// length, or `None` if it does not fit; then it is dropped.
    fn take_picture(&self, into: &mut [u8]) -> Option<usize> {
        let frame = lock(&self.waiting).take()?;
        into.get_mut(..frame.data.len())?
            .copy_from_slice(&frame.data);
        Some(frame.data.len())
    }

    fn stats(&self) -> Stats {
        self.call().map_or_else(Stats::default, |call| call.stats())
    }
}

/// The signalling's side of a call on the screen. Dropping it ends the call.
pub(crate) struct CallScreen {
    id: i64,
    slot: Arc<Slot>,
    actions: mpsc::UnboundedReceiver<Action>,
}

impl CallScreen {
    /// Reserves the screen. The caller has to show it.
    fn reserve(runtime: Handle, stage: Stage) -> Result<Self, Busy> {
        let mut current = lock(&CURRENT);
        if current.as_ref().is_some_and(|(_, slot)| !slot.is_over()) {
            return Err(Busy);
        }
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let (slot, actions) = Slot::new(runtime, stage);
        *current = Some((id, slot.clone()));
        Ok(Self { id, slot, actions })
    }

    /// Tells the user how far the call is. [`Stage::Ended`] is final.
    pub(crate) fn set_stage(&self, stage: Stage) {
        self.slot.set_stage(stage);
    }

    /// Lets the media flow, after both sides have agreed. `codec` is what this
    /// phone sends; it has to be among those that the other device decodes. What
    /// arrives is recognised by itself.
    ///
    /// After a broken connection the same screen can be given another call.
    pub(crate) fn connect(&self, call: Arc<Call>, codec: VideoCodec) {
        if self.slot.is_over() {
            return self.slot.end(call);
        }
        self.slot.media.send_replace(Some(Media { call, codec }));
        self.slot.set_stage(Stage::Active);
    }

    /// Waits until the user presses something. Can be cancelled without loss.
    pub(crate) async fn next_action(&mut self) -> Action {
        self.actions.recv().await.unwrap_or(Action::HangUp)
    }
}

impl Drop for CallScreen {
    fn drop(&mut self) {
        self.slot.set_stage(Stage::Ended(Ending::HungUp));
    }
}

#[cfg(target_os = "android")]
impl crate::phone::Phone {
    /// Opens the call screen above everything else. `stage` is the first thing
    /// it shows: [`Stage::Calling`] or [`Stage::Incoming`].
    ///
    /// Works while the app is in front. For a call that comes in at another time
    /// Android demands a notification, which does not exist yet.
    pub(crate) async fn open_call(
        &self,
        party: &Party,
        stage: Stage,
    ) -> Result<CallScreen, crate::error::Code> {
        let screen = CallScreen::reserve(Handle::current(), stage)
            .map_err(|Busy| crate::error::Failure::Internal)?;
        self.show_call(screen.id, party).await?;
        Ok(screen)
    }
}

#[cfg(test)]
mod tests;
