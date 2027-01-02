//! Calls: who calls whom, what both devices agree on, and how it ends.
//!
//! There is at most one call at a time. Its state is behind one lock, and nothing
//! waits while holding it: signals and changes of the history are only queued.
//!
//! # Which connection
//!
//! A call begins on the connection on which it was accepted, so both sides mean
//! the same one. Until then the connection may be replaced: the caller repeats
//! the offer on the new one, and the other side recognises it by its id. The
//! media follow a change of the path by themselves, but end with the connection.
//!
//! The answer may be lost together with the connection. Then the caller goes on
//! calling, and the called side answers the repeated offer by itself.
//!
//! # Both at once
//!
//! If two people call each other at the same time, the offer of the one with the
//! smaller profile id counts. The other one drops its own and accepts at once,
//! because its owner wants to talk anyway.
//!
//! # Trust
//!
//! Only approved contacts have a connection. A signal has an effect only if it
//! names the call that is going on with this very contact. Offers are counted, so
//! that nobody can fill the history or let the phone ring without end.

use std::{
    collections::{HashMap, VecDeque},
    fmt,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use connect_call::{
    Call,
    media::{self, VideoStep},
};
use connect_core::identity::ProfileId;
use connect_net::PathKind;
use connect_store::{CallOutcome, CallRecord, MessageId, OpenCall, Store, StoreError};
use tokio::{
    select,
    sync::Notify,
    time::{Instant, sleep, sleep_until},
};

use crate::{
    Error, Event,
    context::{Context, now},
    peers::Session,
    protocol::{
        Accept, End, FIRST_WITH_CALLS, FIRST_WITH_RECORDING, Offer, Recording, Signal, Sources,
        WireId, reason,
    },
};

/// How long the called side rings on after the caller should have given up.
const CALLER_IS_LATE: Duration = Duration::from_secs(15);
/// How long an incoming call waits for the caller's next connection.
const RECONNECTING: Duration = Duration::from_secs(10);
/// Pause between attempts to connect to the called person.
const DIAL_PAUSE: Duration = Duration::from_secs(5);
/// How often a running call is looked at.
const LOOK: Duration = Duration::from_secs(1);
/// Without media for this time the connection counts as interrupted.
const SILENCE: Duration = Duration::from_secs(3);
/// Calls of the past that are still recognised.
const MAX_FINISHED: usize = 64;
/// Offers of one contact that are noticed within [`OFFER_PERIOD`].
const MAX_OFFERS: usize = 10;
const OFFER_PERIOD: Duration = Duration::from_mins(1);

/// Names a call on this device.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct CallId([u8; 16]);

impl CallId {
    /// Wraps an existing id.
    #[must_use]
    pub fn from_bytes(bytes: [u8; 16]) -> Self {
        Self(bytes)
    }

    /// The raw id.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8; 16] {
        &self.0
    }
}

impl fmt::Debug for CallId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "CallId({:032x})", u128::from_be_bytes(self.0))
    }
}

/// How pictures are encoded. Sound is always Opus.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VideoCodec {
    /// HEVC.
    H265,
    /// AVC.
    H264,
}

impl VideoCodec {
    fn to_wire(self) -> u8 {
        match self {
            Self::H265 => 1,
            Self::H264 => 2,
        }
    }

    fn from_wire(code: u8) -> Option<Self> {
        match code {
            1 => Some(Self::H265),
            2 => Some(Self::H264),
            _ => None,
        }
    }
}

const STEPS: [VideoStep; 7] = [
    VideoStep::P180F15,
    VideoStep::P360F15,
    VideoStep::P360F30,
    VideoStep::P540F30,
    VideoStep::P720F30,
    VideoStep::P1080F30,
    VideoStep::P1080F60,
];

fn step_to_wire(step: VideoStep) -> u8 {
    let smaller = STEPS.iter().filter(|other| **other < step).count();
    u8::try_from(smaller).unwrap_or(u8::MAX)
}

/// A step of a newer version is better than all that are known here.
fn step_from_wire(code: u8) -> VideoStep {
    let known = STEPS.get(usize::from(code));
    known.copied().unwrap_or(VideoStep::P1080F60)
}

/// What this device can do in a call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallSupport {
    /// Video codecs that the device can both encode and decode, the best first.
    /// Without any there are only audio calls.
    pub codecs: Vec<VideoCodec>,
    /// Best picture that camera, encoder and decoder can handle.
    pub best_video: VideoStep,
    /// How long to let a contact ring.
    pub ring_time: Duration,
}

impl Default for CallSupport {
    fn default() -> Self {
        Self {
            codecs: vec![VideoCodec::H265, VideoCodec::H264],
            best_video: VideoStep::P1080F60,
            ring_time: Duration::from_mins(1),
        }
    }
}

/// Where a call is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallPhase {
    /// The owner calls. The contact's device has not answered yet, perhaps because
    /// it is not connected.
    Calling,
    /// The owner calls, and the contact's device rings.
    Ringing,
    /// The contact calls and waits for the owner.
    Incoming,
    /// Both talk. [`Messenger::call_media`](crate::Messenger::call_media) has the
    /// media.
    Active,
    /// It is over. Nothing about this call follows.
    Ended(CallEnd),
}

/// Why a call is over.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CallEnd {
    /// The owner hung up.
    HungUp,
    /// The contact hung up.
    HungUpByPeer,
    /// The owner declined.
    Declined,
    /// The contact declined.
    DeclinedByPeer,
    /// The contact is in another call.
    Busy,
    /// The owner gave up before there was an answer.
    Cancelled,
    /// The contact gave up before there was an answer.
    Missed,
    /// The contact did not answer in time.
    NoAnswer,
    /// There was no connection to the contact.
    Unreachable,
    /// The contact's app or device cannot make calls.
    Unsupported,
    /// The connection broke during the call.
    ConnectionLost,
    /// The media could not be started.
    Failed,
}

/// Which sources of one side are on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CallSources {
    /// The microphone is off.
    pub muted: bool,
    /// The camera is on.
    pub camera: bool,
}

/// Who records a call.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CallRecording {
    /// The owner keeps what is heard. Never without the contact being told.
    pub own: bool,
    /// The contact says that they do.
    pub peer: bool,
    /// The contact's app can show that the owner records. Known once the call is
    /// active.
    pub possible: bool,
}

/// Everything that an interface shows about a call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CallState {
    /// The same from the beginning to the end.
    pub id: CallId,
    /// The other person.
    pub contact: ProfileId,
    /// Whether the owner called.
    pub outgoing: bool,
    /// Whether it began as a video call.
    pub video: bool,
    /// Where it is.
    pub phase: CallPhase,
    /// What the owner's device sends.
    pub own: CallSources,
    /// What the contact's device sends.
    pub peer: CallSources,
    /// Who keeps what is heard.
    pub recording: CallRecording,
    /// The agreed codec, once the call is active. Nothing if the devices have none
    /// in common: then there is only sound.
    pub codec: Option<VideoCodec>,
    /// The best picture that both devices can handle, once the call is active.
    pub best_video: VideoStep,
    /// How the media travel now.
    pub path: Option<PathKind>,
    /// Nothing has arrived for some seconds. The call goes on if the network comes
    /// back.
    pub interrupted: bool,
    /// When it was answered, in Unix seconds.
    pub answered_at: Option<u64>,
}

struct Current {
    state: CallState,
    /// The id that both devices use. It differs from the one of `state` only if
    /// both people called at once.
    wire: WireId,
    /// The connection for signals and, once active, for the media.
    session: Option<Arc<Session>>,
    /// Of an incoming call.
    offer: Option<Offer>,
    /// Accept as soon as there is a connection again.
    accepted: bool,
    /// Where the caller has repeated the offer although it was accepted here.
    repeated_on: Option<Arc<Session>>,
    /// When to give up.
    deadline: Option<Instant>,
    dial_at: Option<Instant>,
    media: Option<Arc<Call>>,
    started_at: u64,
    answered: Option<Instant>,
    /// Datagrams received so far, and when their number last changed.
    heard: (u64, Instant),
}

impl Current {
    /// Whether anything of the contact's media has arrived.
    fn has_heard(&self) -> bool {
        let media = self.media.as_ref();
        media.is_some_and(|media| media.stats().datagrams_received > 0)
    }
}

#[derive(Default)]
struct State {
    current: Option<Current>,
    finished: VecDeque<WireId>,
    offers: HashMap<ProfileId, VecDeque<Instant>>,
}

pub(crate) struct Calls {
    /// Nothing if this device cannot make calls.
    support: Option<CallSupport>,
    state: Mutex<State>,
    /// The next moment to look at the call has changed.
    changed: Notify,
}

fn end_signal(id: WireId, reason: u8) -> Signal {
    Signal::End(End { id, reason })
}

/// How long a connection stays after a call has left it, for the last signals.
const LEAVING: Duration = Duration::from_millis(500);

impl Calls {
    pub(crate) fn new(support: Option<CallSupport>) -> Self {
        Self {
            support,
            state: Mutex::default(),
            changed: Notify::new(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn current(&self) -> Option<CallState> {
        self.lock().current.as_ref().map(|call| call.state)
    }

    pub(crate) fn media(&self, id: CallId) -> Option<Arc<Call>> {
        let state = self.lock();
        let current = state.current.as_ref()?;
        (current.state.id == id)
            .then(|| current.media.clone())
            .flatten()
    }
}

/// What the owner and the peers can do. All of it is on [`Context`], because a call
/// needs the connections, the history and the events.
impl Context {
    /// Calls an approved contact.
    pub(crate) fn start_call(
        self: &Arc<Self>,
        contact: ProfileId,
        video: bool,
    ) -> Result<CallId, Error> {
        let support = self.calls.support.as_ref().ok_or(Error::NoCalls)?;
        let mut state = self.calls.lock();
        if let Some(current) = &state.current {
            let (known, id) = (current.state.contact, current.state.id);
            if known != contact {
                return Err(Error::InCall);
            }
            // The contact was faster.
            if current.state.phase == CallPhase::Incoming {
                self.accept(&mut state, video);
            }
            return Ok(id);
        }
        let wire = *MessageId::generate()?.as_bytes();
        let has_video = video && !support.codecs.is_empty();
        let own = CallSources {
            muted: false,
            camera: has_video,
        };
        state.current = Some(Current {
            state: CallState {
                id: CallId(wire),
                contact,
                outgoing: true,
                video: has_video,
                phase: CallPhase::Calling,
                own,
                peer: CallSources {
                    muted: false,
                    camera: false,
                },
                recording: CallRecording::default(),
                codec: None,
                best_video: support.best_video,
                path: None,
                interrupted: false,
                answered_at: None,
            },
            wire,
            session: None,
            offer: None,
            accepted: false,
            repeated_on: None,
            deadline: Some(Instant::now() + support.ring_time),
            dial_at: Some(Instant::now()),
            media: None,
            started_at: now(),
            answered: None,
            heard: (0, Instant::now()),
        });
        self.remember(&state);
        self.report_call(&state);
        if let Some(session) = self.peers.current(&contact) {
            self.offer(&mut state, session);
        }
        drop(state);
        self.calls.changed.notify_one();
        Ok(CallId(wire))
    }

    /// Answers the incoming call.
    pub(crate) fn accept_call(self: &Arc<Self>, id: CallId, video: bool) -> Result<(), Error> {
        let mut state = self.calls.lock();
        let current = named(&mut state, id)?;
        match current.state.phase {
            CallPhase::Incoming => self.accept(&mut state, video),
            // A second press.
            CallPhase::Active => {}
            _ => return Err(Error::UnknownCall),
        }
        Ok(())
    }

    /// Ends the call in the way that fits its phase.
    pub(crate) fn end_call(self: &Arc<Self>, id: CallId) -> Result<(), Error> {
        let mut state = self.calls.lock();
        named(&mut state, id)?;
        self.end_by_owner(&mut state);
        Ok(())
    }

    fn end_by_owner(self: &Arc<Self>, state: &mut State) {
        let Some(current) = &state.current else {
            return;
        };
        let (reason, end) = match current.state.phase {
            CallPhase::Incoming => (reason::DECLINED, CallEnd::Declined),
            CallPhase::Active => (reason::HUNG_UP, CallEnd::HungUp),
            _ => (reason::CANCELLED, CallEnd::Cancelled),
        };
        self.finish(state, Some(reason), end);
    }

    pub(crate) fn set_call_sources(
        self: &Arc<Self>,
        id: CallId,
        change: impl FnOnce(&mut CallSources),
    ) -> Result<(), Error> {
        let mut state = self.calls.lock();
        let current = named(&mut state, id)?;
        let mut own = current.state.own;
        change(&mut own);
        let is_active = current.state.phase == CallPhase::Active;
        own.camera &= !is_active || current.state.codec.is_some();
        if own == current.state.own {
            return Ok(());
        }
        current.state.own = own;
        if let Some(media) = &current.media {
            media.set_video_enabled(own.camera);
            Self::tell_sources(current);
        }
        self.report_call(&state);
        Ok(())
    }

    /// Starts or ends a recording by the owner and tells the contact. It does not start
    /// while the contact cannot be told.
    pub(crate) fn set_call_recording(self: &Arc<Self>, id: CallId, on: bool) -> Result<(), Error> {
        let mut state = self.calls.lock();
        let current = named(&mut state, id)?;
        let may = current.state.recording.possible
            && current.state.phase == CallPhase::Active
            && !current.state.interrupted
            && current.session.is_some();
        let on = on && may;
        if on == current.state.recording.own {
            return Ok(());
        }
        current.state.recording.own = on;
        Self::tell_recording(current);
        self.report_call(&state);
        Ok(())
    }

    /// The owner has blocked or removed the contact.
    pub(crate) fn leave_call_with(self: &Arc<Self>, contact: &ProfileId) {
        let mut state = self.calls.lock();
        let is_theirs = |current: &Current| current.state.contact == *contact;
        if state.current.as_ref().is_some_and(is_theirs) {
            self.end_by_owner(&mut state);
        }
    }

    /// The messenger stops. Returns whether there was a call.
    pub(crate) fn leave_call(self: &Arc<Self>) -> bool {
        let mut state = self.calls.lock();
        let Some(current) = &state.current else {
            return false;
        };
        if current.state.phase == CallPhase::Incoming {
            // The owner has not declined it. If the app starts again soon, it rings
            // again.
            self.finish(&mut state, None, CallEnd::Missed);
        } else {
            self.end_by_owner(&mut state);
        }
        true
    }

    /// Both sides have said hello on this connection, and it is the one in use now.
    pub(crate) fn call_connected(self: &Arc<Self>, session: &Arc<Session>) {
        let mut state = self.calls.lock();
        let Some(current) = &state.current else {
            return;
        };
        // A call that the owner has begun a moment ago may have found it already.
        let has_offer = current
            .session
            .as_ref()
            .is_some_and(|used| Arc::ptr_eq(used, session));
        let is_wanted = current.state.contact == session.contact
            && matches!(current.state.phase, CallPhase::Calling | CallPhase::Ringing);
        if is_wanted && !has_offer {
            self.offer(&mut state, session.clone());
        }
    }

    /// A connection has ended.
    pub(crate) fn call_disconnected(self: &Arc<Self>, session: &Arc<Session>) {
        let mut state = self.calls.lock();
        let Some(current) = &mut state.current else {
            return;
        };
        let is_used = |used: &Arc<Session>| Arc::ptr_eq(used, session);
        if !current.session.as_ref().is_some_and(is_used) {
            return;
        }
        self.use_session(current, None);
        match current.state.phase {
            CallPhase::Active if current.accepted && !current.has_heard() => {
                // The answer may never have arrived.
                if let Some(media) = current.media.take() {
                    tokio::spawn(async move { media.hang_up().await });
                }
                current.answered = None;
                current.deadline = Some(Instant::now() + RECONNECTING);
                if let Some(other) = current.repeated_on.take() {
                    self.use_session(current, Some(other));
                    self.begin_as_called(&mut state);
                }
            }
            CallPhase::Active => return self.finish(&mut state, None, CallEnd::ConnectionLost),
            CallPhase::Incoming => {
                // The caller repeats the offer when it is back.
                let limit = Instant::now() + RECONNECTING;
                current.deadline = current.deadline.map(|deadline| deadline.min(limit));
            }
            _ => {
                current.state.phase = CallPhase::Calling;
                current.dial_at = Some(Instant::now());
                let contact = current.state.contact;
                self.report_call(&state);
                if let Some(other) = self.peers.current(&contact) {
                    self.offer(&mut state, other);
                }
            }
        }
        drop(state);
        self.calls.changed.notify_one();
    }

    pub(crate) fn receive_signal(self: &Arc<Self>, session: &Arc<Session>, signal: Signal) {
        let mut state = self.calls.lock();
        match signal {
            Signal::Typing => {
                let contact = session.contact;
                self.reporter.report(Event::Typing { contact });
            }
            Signal::Offer(offer) => self.offered(&mut state, session, offer),
            Signal::Accept(accept) => self.accepted(&mut state, session, &accept),
            Signal::Ringing(id) => {
                if let Some(current) = with(&mut state, session, id)
                    && current.state.phase == CallPhase::Calling
                {
                    current.state.phase = CallPhase::Ringing;
                    self.report_call(&state);
                }
            }
            Signal::Sources(Sources { id, muted, camera }) => {
                if let Some(current) = with(&mut state, session, id) {
                    let sources = CallSources { muted, camera };
                    if std::mem::replace(&mut current.state.peer, sources) != sources {
                        self.report_call(&state);
                    }
                }
            }
            Signal::Recording(Recording { id, on }) => {
                if let Some(current) = with(&mut state, session, id)
                    && std::mem::replace(&mut current.state.recording.peer, on) != on
                {
                    self.report_call(&state);
                }
            }
            Signal::End(End { id, reason }) => {
                let Some(current) = with(&mut state, session, id) else {
                    return;
                };
                let end = match (current.state.phase, reason) {
                    (CallPhase::Active, reason::FAILED) => CallEnd::Failed,
                    (CallPhase::Active, _) => CallEnd::HungUpByPeer,
                    (CallPhase::Incoming, _) => CallEnd::Missed,
                    (_, reason::BUSY) => CallEnd::Busy,
                    (_, reason::TIMEOUT) => CallEnd::NoAnswer,
                    (_, reason::UNSUPPORTED) => CallEnd::Unsupported,
                    (_, reason::FAILED) => CallEnd::Failed,
                    _ => CallEnd::DeclinedByPeer,
                };
                self.finish(&mut state, None, end);
            }
        }
    }

    /// Sends the owner's offer on a connection.
    fn offer(self: &Arc<Self>, state: &mut State, session: Arc<Session>) {
        let (Some(current), Some(support)) = (&mut state.current, &self.calls.support) else {
            return;
        };
        if session.version() < FIRST_WITH_CALLS {
            return self.finish(state, None, CallEnd::Unsupported);
        }
        let offer = Offer {
            id: current.wire,
            number: session.next_call(),
            video: current.state.video,
            codecs: support.codecs.iter().map(|codec| codec.to_wire()).collect(),
            best_video: step_to_wire(support.best_video),
        };
        session.signal(&Signal::Offer(offer.clone()));
        current.offer = Some(offer);
        self.use_session(current, Some(session));
        current.dial_at = None;
    }

    /// The contact calls.
    fn offered(self: &Arc<Self>, state: &mut State, session: &Arc<Session>, offer: Offer) {
        let contact = session.contact;
        session.saw_call(offer.number);
        let refuse = |reason| session.signal(&end_signal(offer.id, reason));
        if state.finished.contains(&offer.id) {
            return refuse(reason::HUNG_UP);
        }
        if let Some(current) = &mut state.current
            && current.state.contact == contact
            && current.wire == offer.id
        {
            // Repeated on a new connection.
            if current.media.is_some() {
                current.offer = Some(offer);
                current.repeated_on = Some(session.clone());
            } else if current.accepted || current.state.phase == CallPhase::Incoming {
                self.use_session(current, Some(session.clone()));
                current.offer = Some(offer);
                if let Some(support) = &self.calls.support {
                    let limit = support.ring_time + CALLER_IS_LATE;
                    current.deadline = Some(Instant::now() + limit);
                }
                session.signal(&Signal::Ringing(current.wire));
                if current.accepted {
                    self.begin_as_called(state);
                }
            }
            return;
        }
        if !is_moderate(state, contact) {
            return refuse(reason::BUSY);
        }
        let Some(support) = &self.calls.support else {
            refuse(reason::UNSUPPORTED);
            return self.note_call(state, contact, &offer, CallOutcome::Failed);
        };

        let known = state.current.as_ref();
        let known = known.map(|call| (call.state.contact, call.state.phase));
        match known {
            None => {}
            Some((other, _)) if other != contact => {
                refuse(reason::BUSY);
                return self.note_call(state, contact, &offer, CallOutcome::Busy);
            }
            Some((_, CallPhase::Calling | CallPhase::Ringing)) => {
                return self.both_called(state, session, offer);
            }
            Some((_, CallPhase::Active)) => {
                let is_same = |used: &Arc<Session>| Arc::ptr_eq(used, session);
                let used = state
                    .current
                    .as_ref()
                    .and_then(|call| call.session.as_ref());
                if used.is_some_and(is_same) {
                    return refuse(reason::BUSY);
                }
                // The contact's app has started again and knows nothing of the old
                // call any more.
                self.finish(state, None, CallEnd::ConnectionLost);
            }
            // The contact has given up and called again.
            Some(_) => self.finish(state, None, CallEnd::Missed),
        }

        let has_video = offer.video && common_codec(support, &offer.codecs).is_some();
        let wire = offer.id;
        session.set_in_call(true);
        state.current = Some(Current {
            state: CallState {
                id: CallId(wire),
                contact,
                outgoing: false,
                video: has_video,
                phase: CallPhase::Incoming,
                own: CallSources {
                    muted: false,
                    camera: false,
                },
                peer: CallSources {
                    muted: false,
                    camera: has_video,
                },
                recording: CallRecording::default(),
                codec: None,
                best_video: support.best_video,
                path: None,
                interrupted: false,
                answered_at: None,
            },
            wire,
            session: Some(session.clone()),
            offer: Some(offer),
            accepted: false,
            repeated_on: None,
            deadline: Some(Instant::now() + support.ring_time + CALLER_IS_LATE),
            dial_at: None,
            media: None,
            started_at: now(),
            answered: None,
            heard: (0, Instant::now()),
        });
        session.signal(&Signal::Ringing(wire));
        self.remember(state);
        self.report_call(state);
        self.calls.changed.notify_one();
    }

    /// The contact calls while the owner calls them.
    fn both_called(self: &Arc<Self>, state: &mut State, session: &Arc<Session>, offer: Offer) {
        if self.record.profile() < session.contact {
            // The contact will accept the owner's offer, which is on its way.
            return forget(state, offer.id);
        }
        let Some(current) = &mut state.current else {
            return;
        };
        let own = std::mem::replace(&mut current.wire, offer.id);
        session.signal(&end_signal(own, reason::REPLACED));
        self.use_session(current, Some(session.clone()));
        current.accepted = true;
        current.state.peer.camera = offer.video;
        current.offer = Some(offer);
        forget(state, own);
        self.begin_as_called(state);
    }

    /// The owner accepts.
    fn accept(self: &Arc<Self>, state: &mut State, video: bool) {
        if let Some(current) = &mut state.current {
            current.state.own.camera = video;
            current.accepted = true;
            if current.session.is_some() {
                self.begin_as_called(state);
            }
        }
    }

    /// Agrees to the offer of the contact and starts the media.
    fn begin_as_called(self: &Arc<Self>, state: &mut State) {
        let (Some(current), Some(support)) = (&mut state.current, &self.calls.support) else {
            return;
        };
        let (Some(offer), Some(session)) = (&current.offer, current.session.clone()) else {
            return;
        };
        let codec = common_codec(support, &offer.codecs);
        let best = support.best_video.min(step_from_wire(offer.best_video));
        current.state.own.camera &= codec.is_some();
        let accept = Accept {
            id: offer.id,
            number: offer.number,
            video: current.state.own.camera,
            codec: codec.map_or(0, VideoCodec::to_wire),
            best_video: step_to_wire(support.best_video),
        };
        let number = offer.number;
        if self.begin(state, &session, number, codec, best) {
            session.signal(&Signal::Accept(accept));
            self.begun(state);
        }
    }

    /// The contact accepts the owner's offer.
    fn accepted(self: &Arc<Self>, state: &mut State, session: &Arc<Session>, accept: &Accept) {
        let Some(support) = &self.calls.support else {
            return;
        };
        let Some(current) = with(state, session, accept.id) else {
            // Nobody waits for it any more.
            return session.signal(&end_signal(accept.id, reason::HUNG_UP));
        };
        if !matches!(current.state.phase, CallPhase::Calling | CallPhase::Ringing) {
            return;
        }
        let codec = VideoCodec::from_wire(accept.codec);
        let is_offered = codec.is_none_or(|codec| support.codecs.contains(&codec));
        if !is_offered || (accept.codec != 0 && codec.is_none()) {
            return self.finish(state, Some(reason::FAILED), CallEnd::Failed);
        }
        current.state.own.camera &= codec.is_some();
        current.state.peer = CallSources {
            muted: false,
            camera: accept.video && codec.is_some(),
        };
        let best = support.best_video.min(step_from_wire(accept.best_video));
        if self.begin(state, session, accept.number, codec, best) {
            self.begun(state);
        }
    }

    /// Starts the media. If that is impossible, the call is over.
    fn begin(
        self: &Arc<Self>,
        state: &mut State,
        session: &Arc<Session>,
        number: u16,
        codec: Option<VideoCodec>,
        best_video: VideoStep,
    ) -> bool {
        let Some(current) = &mut state.current else {
            return false;
        };
        self.use_session(current, Some(session.clone()));
        let config = media::Config {
            best_video,
            ..media::Config::new(number)
        };
        let Ok(media) = Call::start(session.conn.clone(), config) else {
            self.finish(state, Some(reason::FAILED), CallEnd::Failed);
            return false;
        };
        media.set_video_enabled(current.state.own.camera);
        current.media = Some(Arc::new(media));
        current.state.codec = codec;
        current.state.best_video = best_video;
        current.state.phase = CallPhase::Active;
        current.state.recording.possible = session.version() >= FIRST_WITH_RECORDING;
        current.state.answered_at = Some(now());
        current.state.path = session.conn.path().map(|path| path.kind);
        current.answered = Some(Instant::now());
        current.heard = (0, Instant::now());
        current.deadline = None;
        current.dial_at = None;
        true
    }

    /// Moves a call to another connection, or away from all of them.
    fn use_session(self: &Arc<Self>, current: &mut Current, next: Option<Arc<Session>>) {
        if let Some(session) = &next {
            session.set_in_call(true);
        }
        let before = std::mem::replace(&mut current.session, next);
        let is_kept = |old: &Arc<Session>| {
            let now = current.session.as_ref();
            now.is_some_and(|now| Arc::ptr_eq(now, old))
        };
        if let Some(old) = before.filter(|old| !is_kept(old)) {
            old.set_in_call(false);
            let context = self.clone();
            tokio::spawn(async move {
                sleep(LEAVING).await;
                context.peers.close_duplicate(&old);
            });
        }
    }

    /// Tells everyone that the call has begun.
    fn begun(self: &Arc<Self>, state: &State) {
        let Some(current) = &state.current else {
            return;
        };
        Self::tell_sources(current);
        if let Some(session) = current.session.clone() {
            tokio::spawn(follow_path(self.clone(), session, current.state.id));
        }
        self.remember(state);
        self.report_call(state);
        self.calls.changed.notify_one();
    }

    fn tell_sources(current: &Current) {
        if let Some(session) = &current.session {
            let CallSources { muted, camera } = current.state.own;
            let id = current.wire;
            session.signal(&Signal::Sources(Sources { id, muted, camera }));
        }
        // Again after a new connection: the other side may have missed it.
        if current.state.recording.own {
            Self::tell_recording(current);
        }
    }

    fn tell_recording(current: &Current) {
        if let Some(session) = &current.session {
            let (id, on) = (current.wire, current.state.recording.own);
            session.signal(&Signal::Recording(Recording { id, on }));
        }
    }

    /// Ends the call here, and there if `tell` has a reason for the contact.
    fn finish(self: &Arc<Self>, state: &mut State, tell: Option<u8>, end: CallEnd) {
        let Some(mut current) = state.current.take() else {
            return;
        };
        forget(state, current.wire);
        if let (Some(session), Some(reason)) = (&current.session, tell) {
            session.signal(&end_signal(current.wire, reason));
        }
        self.use_session(&mut current, None);
        if let Some(media) = current.media.take() {
            tokio::spawn(async move { media.hang_up().await });
        }
        current.state.phase = CallPhase::Ended(end);
        self.reporter.report(Event::Call(current.state));

        let CallState {
            contact,
            outgoing,
            video,
            ..
        } = current.state;
        let duration = current.answered.map(|since| since.elapsed().as_secs());
        let outcome = match end {
            _ if current.answered.is_some() => CallOutcome::Answered,
            CallEnd::Declined | CallEnd::DeclinedByPeer => CallOutcome::Declined,
            CallEnd::Busy => CallOutcome::Busy,
            CallEnd::Cancelled => CallOutcome::Cancelled,
            CallEnd::NoAnswer => CallOutcome::Unanswered,
            // Whatever the technical reason: the owner was called and did not talk.
            _ if !outgoing => CallOutcome::Unanswered,
            _ => CallOutcome::Failed,
        };
        let record = CallRecord {
            video,
            outcome,
            duration,
        };
        self.store_call(contact, outgoing, record, current.started_at);
        self.calls.changed.notify_one();
    }

    /// Puts a call into the history that was refused without asking the owner.
    fn note_call(
        self: &Arc<Self>,
        state: &mut State,
        contact: ProfileId,
        offer: &Offer,
        outcome: CallOutcome,
    ) {
        forget(state, offer.id);
        let record = CallRecord {
            video: offer.video,
            outcome,
            duration: None,
        };
        let context = self.clone();
        self.db.post(move |store| {
            // The open call of the owner goes on.
            let added = store.add_refused_call(&contact, record, now());
            context.call_stored(contact, added);
        });
    }

    fn store_call(
        self: &Arc<Self>,
        contact: ProfileId,
        outgoing: bool,
        record: CallRecord,
        started_at: u64,
    ) {
        let context = self.clone();
        self.db.post(move |store| {
            let added = store.add_call(&contact, outgoing, record, started_at, now());
            context.call_stored(contact, added);
        });
    }

    fn call_stored(&self, contact: ProfileId, result: Result<(), StoreError>) {
        match result {
            Ok(()) => self.report_conversation(contact),
            // The contact was removed in the meantime.
            Err(StoreError::UnknownContact) => {}
            Err(error) => self.report_failure(&error.into()),
        }
    }

    /// Keeps the call for the case that the app is ended during it.
    fn remember(self: &Arc<Self>, state: &State) {
        let Some(current) = &state.current else {
            return;
        };
        let open = OpenCall {
            contact: current.state.contact,
            outgoing: current.state.outgoing,
            video: current.state.video,
            answered: current.answered.is_some(),
            started_at: current.started_at,
        };
        let context = self.clone();
        self.db.post(move |store: &mut Store| {
            if let Err(error) = store.save_open_call(&open)
                && !matches!(error, StoreError::UnknownContact)
            {
                context.report_failure(&error.into());
            }
        });
    }

    fn report_call(&self, state: &State) {
        if let Some(current) = &state.current {
            self.reporter.report(Event::Call(current.state));
        }
    }

    /// Does what is due and returns when to look again.
    fn look_at_call(self: &Arc<Self>) -> Option<Instant> {
        let mut state = self.calls.lock();
        let current = state.current.as_mut()?;
        let now = Instant::now();
        if current.deadline.is_some_and(|deadline| now >= deadline) {
            let (reason, end) = match current.state.phase {
                CallPhase::Incoming => (reason::TIMEOUT, CallEnd::Missed),
                CallPhase::Ringing => (reason::TIMEOUT, CallEnd::NoAnswer),
                CallPhase::Active => (reason::HUNG_UP, CallEnd::ConnectionLost),
                _ => (reason::TIMEOUT, CallEnd::Unreachable),
            };
            self.finish(&mut state, Some(reason), end);
            return None;
        }
        if current.dial_at.is_some_and(|at| now >= at) {
            current.dial_at = Some(now + DIAL_PAUSE);
            self.greet([current.state.contact]);
        }
        let mut next = [current.deadline, current.dial_at]
            .into_iter()
            .flatten()
            .min();
        if let Some(media) = &current.media {
            let received = media.stats().datagrams_received;
            if received != current.heard.0 {
                current.heard = (received, now);
            }
            // A device that never sent anything may have no microphone.
            let interrupted = received > 0 && now - current.heard.1 >= SILENCE;
            next = Some(now + LOOK);
            if std::mem::replace(&mut current.state.interrupted, interrupted) != interrupted {
                self.report_call(&state);
            }
        }
        next
    }
}

fn named(state: &mut State, id: CallId) -> Result<&mut Current, Error> {
    let current = state.current.as_mut();
    current
        .filter(|current| current.state.id == id)
        .ok_or(Error::UnknownCall)
}

/// The call that a signal of a contact names, if it is the one going on with them.
fn with<'a>(state: &'a mut State, session: &Session, id: WireId) -> Option<&'a mut Current> {
    let current = state.current.as_mut()?;
    (current.state.contact == session.contact && current.wire == id).then_some(current)
}

/// Signals about this call have no effect any more.
fn forget(state: &mut State, id: WireId) {
    if state.finished.len() >= MAX_FINISHED {
        state.finished.pop_front();
    }
    state.finished.push_back(id);
}

/// Counts an offer. Returns `false` if the contact makes too many.
fn is_moderate(state: &mut State, contact: ProfileId) -> bool {
    let now = Instant::now();
    state.offers.retain(|_, times| {
        times.retain(|at| now - *at < OFFER_PERIOD);
        !times.is_empty()
    });
    let times = state.offers.entry(contact).or_default();
    if times.len() >= MAX_OFFERS {
        return false;
    }
    times.push_back(now);
    true
}

/// The first codec of the caller that this device has as well.
fn common_codec(support: &CallSupport, offered: &[u8]) -> Option<VideoCodec> {
    let mut known = offered
        .iter()
        .filter_map(|code| VideoCodec::from_wire(*code));
    known.find(|codec| support.codecs.contains(codec))
}

/// Keeps the path of the call up to date until its connection ends.
async fn follow_path(context: Arc<Context>, session: Arc<Session>, id: CallId) {
    let mut changes = session.conn.path_changes();
    while let Some(path) = changes.next().await {
        let mut state = context.calls.lock();
        let Ok(current) = named(&mut state, id) else {
            return;
        };
        if current.state.path.replace(path.kind) != Some(path.kind) {
            context.report_call(&state);
        }
    }
}

/// Runs the clocks of the calls.
pub(crate) async fn watch(context: Arc<Context>) {
    loop {
        let next = context.look_at_call();
        let wait = async {
            match next {
                Some(at) => sleep_until(at).await,
                None => std::future::pending().await,
            }
        };
        select! {
            () = context.calls.changed.notified() => {}
            () = wait => {}
        }
    }
}
