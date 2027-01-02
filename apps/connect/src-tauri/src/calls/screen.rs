//! A call as the native call screen of a phone sees it.
//!
//! The Kotlin side in `gen/android` has its own threads and only calls into this
//! module, through `bridge`. Nothing calls back. Sound is coded here, because
//! Android has no encoder for Opus before version 10 and no way to conceal a
//! lost frame. Pictures are coded by the chips of the phone and pass through as
//! bytes, never through the webview and never as text.
//!
//! The other side is [`CallScreen`]: it tells the [`View`] of the call, gives the
//! media with [`CallScreen::connect`], and hears what the user pressed from
//! [`Actions`].

#[cfg(target_os = "android")]
mod bridge;
#[cfg(any(test, debug_assertions))]
mod probe;
#[cfg(all(target_os = "android", debug_assertions))]
pub(super) mod trial;

use crate::{calls::Tape, voice::FRAME};
use std::{
    collections::VecDeque,
    future::pending,
    sync::OnceLock,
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
use connect_messenger::{CallEnd, CallPhase, CallRecording, CallSources, VideoCodec};
use tokio::{
    runtime::Handle,
    sync::{Notify, mpsc, watch},
    time::{sleep, timeout},
};

#[cfg(target_os = "android")]
pub(crate) use bridge::samples as samples_of;

use super::{
    picture,
    sound::{SoundDecoder, SoundEncoder},
};

/// The threads of the screen look at least this often whether they should end.
const PATIENCE: Duration = Duration::from_millis(300);

/// Who the call is with and how it began.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Party {
    /// As the user calls them.
    pub(crate) name: String,
    /// A video call.
    pub(crate) video: bool,
}

/// What the screen shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct View {
    /// The end is final. The screen says why and closes.
    pub(super) phase: CallPhase,
    /// What the other person has turned on. Pictures may still be missing, if the link is
    /// too slow for them.
    pub(super) peer: CallSources,
    /// Who keeps what is heard.
    pub(super) recording: CallRecording,
    /// Nothing arrives at the moment.
    pub(super) interrupted: bool,
    /// Both devices can show each other pictures. Known once the call is active.
    pub(super) can_video: bool,
}

impl View {
    fn is_over(self) -> bool {
        matches!(self.phase, CallPhase::Ended(_))
    }
}

/// What the user wants.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Action {
    /// Answers an incoming call.
    Answer {
        video: bool,
    },
    /// Declines, gives up or hangs up. The screen is closing already.
    HangUp,
    Mute(bool),
    /// The camera also rests while the user does not see the screen.
    Camera(bool),
    /// Keeps what is heard, or stops keeping it.
    Record(bool),
}

/// Something for the threads of the screen to act on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScreenEvent {
    /// Nothing has happened for a while.
    Nothing,
    View(View),
    /// Media flows from now on. This side sends its pictures in this format, or
    /// none at all.
    Connected(Option<VideoCodec>),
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
    codec: Option<VideoCodec>,
}

/// What the threads of the screen have seen so far.
struct Seen {
    view: watch::Receiver<View>,
    media: watch::Receiver<Option<Media>>,
}

/// One call, as the screen sees it.
struct Slot {
    runtime: Handle,
    view: watch::Sender<View>,
    media: watch::Sender<Option<Media>>,
    seen: tokio::sync::Mutex<Seen>,
    actions: mpsc::UnboundedSender<Action>,
    keyframe: Notify,
    waiting: Mutex<Option<VideoFrame>>,
    encoder: Mutex<Option<SoundEncoder>>,
    decoder: Mutex<Option<SoundDecoder>>,
    /// Where recorded calls go.
    tape: OnceLock<Tape>,
    #[cfg(any(test, debug_assertions))]
    probe: Mutex<probe::Probe>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The latest calls and their numbers. The Kotlin side asks for one by its number,
/// also a moment after its end.
static CALLS: Mutex<VecDeque<(i64, Arc<Slot>)>> = Mutex::new(VecDeque::new());
const KEPT: usize = 4;
static NEXT_ID: AtomicI64 = AtomicI64::new(1);

/// The call with this number, unless it was long ago.
fn find(id: i64) -> Option<Arc<Slot>> {
    let calls = lock(&CALLS);
    let mut slots = calls.iter();
    slots.find_map(|(known, slot)| (*known == id).then(|| slot.clone()))
}

/// When something was captured that is `age` old now.
fn captured(age: Duration) -> Instant {
    let now = Instant::now();
    now.checked_sub(age).unwrap_or(now)
}

impl Slot {
    fn new(runtime: Handle, view: View) -> (Arc<Self>, mpsc::UnboundedReceiver<Action>) {
        let (actions, receiver) = mpsc::unbounded_channel();
        let view = watch::Sender::new(view);
        let media = watch::Sender::new(None);
        let mut seen = Seen {
            view: view.subscribe(),
            media: media.subscribe(),
        };
        // The first view is news for the screen.
        seen.view.mark_changed();
        let slot = Self {
            runtime,
            view,
            media,
            seen: tokio::sync::Mutex::new(seen),
            actions,
            keyframe: Notify::new(),
            waiting: Mutex::new(None),
            encoder: Mutex::new(SoundEncoder::new()),
            decoder: Mutex::new(SoundDecoder::new()),
            tape: OnceLock::new(),
            #[cfg(any(test, debug_assertions))]
            probe: Mutex::default(),
        };
        (Arc::new(slot), receiver)
    }

    fn call(&self) -> Option<Arc<Call>> {
        self.media.borrow().as_ref().map(|media| media.call.clone())
    }

    fn is_over(&self) -> bool {
        self.view.borrow().is_over()
    }

    /// After the end nothing changes the view any more.
    fn set_view(&self, view: View) {
        self.view.send_if_modified(|now| {
            let is_news = !now.is_over() && *now != view;
            if is_news {
                *now = view;
            }
            is_news
        });
        if view.is_over()
            && let Some(media) = self.media.send_replace(None)
        {
            self.end(media.call);
        }
    }

    fn set_end(&self, end: CallEnd) {
        let view = *self.view.borrow();
        self.set_view(View {
            phase: CallPhase::Ended(end),
            ..view
        });
    }

    fn end(&self, call: Arc<Call>) {
        self.runtime.spawn(async move { call.hang_up().await });
    }

    /// The user pressed something.
    fn act(&self, action: Action) {
        // The signalling may be gone; the end of the call is not up to it.
        let _ = self.actions.send(action);
        if action == Action::HangUp {
            self.set_end(CallEnd::HungUp);
        }
    }

    /// Waits for the next event, for one thread of the screen.
    async fn next_event(&self) -> ScreenEvent {
        let mut seen = self.seen.lock().await;
        let Seen { view, media } = &mut *seen;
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
            Ok(()) = view.changed() => ScreenEvent::View(*view.borrow_and_update()),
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
        if let Some(tape) = self.tape.get() {
            tape.own(samples.as_deref().unwrap_or(&[0; FRAME]));
        }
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
        if let Some(tape) = self.tape.get() {
            tape.peer(samples);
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
        let codec = picture::codec_of_keyframe(&frame.data).filter(|_| frame.keyframe);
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

/// The side of a call that knows the signalling. Dropping it ends the call.
pub(super) struct CallScreen {
    /// By which the Kotlin side asks for the call.
    pub(super) id: i64,
    slot: Arc<Slot>,
}

impl CallScreen {
    /// Where the sound of the call goes while it is recorded.
    pub(super) fn record_into(&self, tape: Tape) {
        // It is set once, before any sound.
        let _ = self.slot.tape.set(tape);
    }

    /// Prepares a call. The caller has to open the screen for its number.
    pub(super) fn new(runtime: Handle, view: View) -> (Self, Actions) {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let (slot, received) = Slot::new(runtime, view);
        let mut calls = lock(&CALLS);
        if calls.len() >= KEPT {
            calls.pop_front();
        }
        calls.push_back((id, slot.clone()));
        let over = slot.view.subscribe();
        (Self { id, slot }, Actions { received, over })
    }

    /// Tells the user what has changed.
    pub(super) fn set_view(&self, view: View) {
        self.slot.set_view(view);
    }

    /// Lets the media flow. `codec` is what both devices know; without any there is
    /// only sound. Later media take the place of earlier ones.
    pub(super) fn connect(&self, call: Arc<Call>, codec: Option<VideoCodec>) {
        if self.slot.is_over() {
            self.slot.end(call);
        } else {
            self.slot.media.send_replace(Some(Media { call, codec }));
        }
    }
}

impl Drop for CallScreen {
    fn drop(&mut self) {
        self.slot.set_end(CallEnd::HungUp);
    }
}

/// What the user presses during one call.
pub(super) struct Actions {
    received: mpsc::UnboundedReceiver<Action>,
    over: watch::Receiver<View>,
}

impl Actions {
    /// Waits for the next one. Returns `None` when the call is over. Can be
    /// cancelled without loss.
    pub(super) async fn next(&mut self) -> Option<Action> {
        tokio::select! {
            biased;
            action = self.received.recv() => action,
            _ = self.over.wait_for(|view| view.is_over()) => None,
        }
    }
}

/// Does what the Kotlin side does when the user presses something. The number is the
/// one for which the screen was opened.
#[cfg(test)]
pub(crate) fn press(id: i64, action: Action) {
    find(id).expect("a call").act(action);
}

/// The view of the call with this number, and whether it has media.
#[cfg(test)]
pub(crate) fn look(id: i64) -> (CallPhase, bool, bool) {
    let slot = find(id).expect("a call");
    let view = *slot.view.borrow();
    (view.phase, view.peer.muted, slot.call().is_some())
}

#[cfg(test)]
mod tests;
