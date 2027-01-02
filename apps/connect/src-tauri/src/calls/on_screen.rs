//! Devices with a call screen of their own: joins it to the messenger.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use connect_messenger::{CallId, CallPhase, CallState, CallSupport, Messenger, call::Call};
use tokio::runtime::Handle;

use super::{
    Devices, Tape, best_step,
    screen::{Action, Actions, CallScreen, Party, View},
};

use crate::voice::microphone::Open;

type Support = Box<dyn Fn() -> CallSupport + Send + Sync>;
type Show = Arc<dyn Fn(i64, Party) + Send + Sync>;

struct Shown {
    id: CallId,
    screen: CallScreen,
    party: Party,
}

/// The devices of a phone. Its call screen gets every change of a call, and the
/// messenger gets everything that the user presses there.
pub(crate) struct ScreenDevices {
    support: Support,
    /// Opens the screen, or brings it back.
    show: Show,
    messenger: Mutex<Option<Messenger>>,
    shown: Arc<Mutex<Option<Shown>>>,
    microphone: Option<Open>,
    tape: Tape,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn view(state: &CallState) -> View {
    View {
        phase: state.phase,
        peer: state.peer,
        recording: state.recording,
        interrupted: state.interrupted,
        can_video: state.codec.is_some(),
    }
}

impl ScreenDevices {
    /// `show` opens the screen for a number and returns at once.
    pub(crate) fn new(
        support: impl Fn() -> CallSupport + Send + Sync + 'static,
        show: impl Fn(i64, Party) + Send + Sync + 'static,
    ) -> Self {
        Self {
            support: Box::new(support),
            show: Arc::new(show),
            messenger: Mutex::default(),
            shown: Arc::default(),
            microphone: None,
            tape: Tape::default(),
        }
    }

    #[cfg(target_os = "android")]
    pub(crate) fn of_phone(phone: crate::phone::Phone) -> Self {
        let microphone = Some(crate::voice::phone::open(phone.clone()));
        let support = move || {
            // If the phone does not answer, it still has a microphone.
            let abilities = phone.video_abilities().unwrap_or_default();
            support_of(&abilities.codecs, abilities.lines, abilities.per_second)
        };
        let show = move |id, party| {
            let Party { name, video } = party;
            crate::errands::ask(crate::errands::Errand::Call { id, name, video });
        };
        Self {
            microphone,
            ..Self::new(support, show)
        }
    }

    /// Does something with the screen of this call, and opens one for a new call.
    fn with_screen(&self, state: &CallState, work: impl FnOnce(&CallScreen)) {
        let mut shown = lock(&self.shown);
        if let Some(shown) = shown.as_ref().filter(|shown| shown.id == state.id) {
            return work(&shown.screen);
        }
        if matches!(state.phase, CallPhase::Ended(_)) {
            return;
        }
        let Some(messenger) = lock(&self.messenger).clone() else {
            return;
        };
        let (screen, actions) = CallScreen::new(Handle::current(), view(state));
        screen.record_into(self.tape.clone());
        work(&screen);
        let number = screen.id;
        // An earlier call that is still there ends with this.
        *shown = Some(Shown {
            id: state.id,
            screen,
            party: Party {
                name: String::new(),
                video: state.video,
            },
        });
        let opening = open(
            messenger.clone(),
            *state,
            number,
            self.shown.clone(),
            self.show.clone(),
        );
        tokio::spawn(opening);
        tokio::spawn(follow(messenger, state.id, actions));
    }
}

/// What a phone with these abilities offers to others.
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
fn support_of(codecs: &[String], lines: u32, per_second: u32) -> CallSupport {
    use connect_messenger::VideoCodec;

    let codec = |name: &String| match name.as_str() {
        "h265" => Some(VideoCodec::H265),
        "h264" => Some(VideoCodec::H264),
        _ => None,
    };
    CallSupport {
        codecs: codecs.iter().filter_map(codec).collect(),
        best_video: best_step(lines, per_second),
        ..CallSupport::default()
    }
}

/// Opens the screen of a call as soon as the name of the contact is known.
async fn open(
    messenger: Messenger,
    state: CallState,
    number: i64,
    shown: Arc<Mutex<Option<Shown>>>,
    show: Show,
) {
    let found = messenger.read(move |store| store.contact(&state.contact));
    let name = match found.await {
        Ok(Some(contact)) => contact.name,
        // Without a name the call is still a call.
        _ => String::new(),
    };
    let party = {
        let mut shown = lock(&shown);
        let Some(shown) = shown.as_mut().filter(|shown| shown.id == state.id) else {
            // It is over already.
            return;
        };
        shown.party.name = name;
        shown.party.clone()
    };
    show(number, party);
}

/// Passes on what the user presses, until the call is over.
async fn follow(messenger: Messenger, id: CallId, mut actions: Actions) {
    while let Some(action) = actions.next().await {
        let done = match action {
            Action::Answer { video } => messenger.accept_call(id, video),
            Action::HangUp => messenger.end_call(id),
            Action::Mute(muted) => messenger.set_call_muted(id, muted),
            Action::Camera(on) => messenger.set_call_camera(id, on),
            Action::Record(on) => messenger.set_call_recording(id, on),
        };
        // The other person may have hung up a moment before.
        if done.is_err() {
            break;
        }
    }
}

impl Devices for ScreenDevices {
    fn support(&self) -> CallSupport {
        (self.support)()
    }

    fn have_screen(&self) -> bool {
        true
    }

    fn tape(&self) -> Option<Tape> {
        Some(self.tape.clone())
    }

    fn microphone(&self) -> Option<Open> {
        self.microphone.clone()
    }

    fn attach(&self, messenger: &Messenger) {
        *lock(&self.messenger) = Some(messenger.clone());
    }

    fn show(&self) {
        let shown = lock(&self.shown);
        if let Some(Shown { screen, party, .. }) = &*shown {
            (self.show)(screen.id, party.clone());
        }
    }

    fn serve(&self, call: Arc<Call>, state: &CallState) {
        self.with_screen(state, |screen| screen.connect(call, state.codec));
    }

    fn changed(&self, state: &CallState) {
        self.with_screen(state, |screen| screen.set_view(view(state)));
        if matches!(state.phase, CallPhase::Ended(_)) {
            let mut shown = lock(&self.shown);
            if shown.as_ref().is_some_and(|shown| shown.id == state.id) {
                *shown = None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use connect_messenger::{VideoCodec, call::media::VideoStep};

    use super::*;

    #[test]
    fn a_phone_offers_what_it_can_do() {
        let names = ["h265", "vp9", "h264"].map(String::from);
        let support = support_of(&names, 1080, 60);
        assert_eq!(support.codecs, [VideoCodec::H265, VideoCodec::H264]);
        assert_eq!(support.best_video, VideoStep::P1080F60);
        assert_eq!(support_of(&names, 1080, 30).best_video, VideoStep::P1080F30);
        assert_eq!(support_of(&names, 800, 60).best_video, VideoStep::P720F30);
        assert_eq!(support_of(&[], 0, 0).best_video, VideoStep::P180F15);
        assert!(support_of(&[], 0, 0).codecs.is_empty());
    }
}
