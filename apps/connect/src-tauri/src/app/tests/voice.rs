//! Voice messages between two whole apps. The microphone is a made-up tone.

use std::fs;

use super::*;
use crate::{
    calls::ScreenDevices,
    voice::microphone::{self, Problem},
};

const NAME: &str = "voice-20261231-184507.ogg";

impl Computer {
    /// Waits for news about the recording that are like this.
    async fn until_recording(&mut self, wanted: impl Fn(&AppEvent) -> bool) {
        let search = async { while !wanted(&self.events.recv().await.expect("the app runs")) {} };
        timeout(LIMIT, search).await.expect("nothing was recorded");
    }

    fn outgoing(&self) -> PathBuf {
        self.dir.path().join("outgoing")
    }

    async fn record(&mut self, at_least: u64) -> PickedFile {
        self.app.start_recording().await.unwrap();
        self.until_recording(
            |event| matches!(event, AppEvent::Recording { millis, level } if *millis >= at_least && *level > 0),
        )
        .await;
        let folder = self.outgoing();
        self.app
            .finish_recording(folder, NAME.into())
            .await
            .unwrap()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_voice_message_is_recorded_sent_heard_and_passed_on() {
    let (relays, _server) = relay().await;
    let (mut host, guest) = tokio::join!(
        Computer::new("Ира", &relays),
        Computer::new("Олег", &relays)
    );
    let (host_id, guest_id) = introduce(&host, &guest).await;
    assert!(host.app.can_record());
    let recorded = host.record(600).await;
    assert_eq!(recorded.name, NAME);
    // It can be heard before it is sent.
    let own = host.app.voice(&recorded.token).await.unwrap();

    let mut message = draft("");
    message.files = vec![recorded.token.clone()];
    host.app.send(&guest_id, message).await.unwrap();
    assert_eq!(fs::read_dir(host.outgoing()).unwrap().count(), 0);
    assert!(host.app.voice(&recorded.token).await.is_none());

    let arrived = async || {
        let message = guest.conversation(&host_id).await.pop();
        message.filter(|message| message.files[0].state == FileStateDto::Present)
    };
    until("the voice message", async || arrived().await.is_some()).await;
    // For an app of an earlier version it is a file like any other.
    let message = arrived().await.unwrap();
    assert!(message.text.is_empty() && message.files.len() == 1);
    let file = &message.files[0];
    assert_eq!((file.name.as_str(), file.size), (NAME, recorded.size));
    let last = guest.app.overview().await.unwrap().people.remove(0).last;
    let last = serde_json::to_value(last).unwrap();
    assert_eq!(last["fileName"], NAME);

    assert_eq!(guest.app.voice(&file.hash).await, Some(own));
    let sound = guest.app.voice_sound(&file.hash, false).await.unwrap();
    assert!(sound.starts_with(b"OggS") && sound.len() as u64 == file.size);
    let plain = guest.app.voice_sound(&file.hash, true).await.unwrap();
    assert!(plain.starts_with(b"RIFF") && plain.len() > 24_000);
    let target = guest.dir.path().join(NAME);
    guest
        .app
        .save_file(&file.hash, target.clone())
        .await
        .unwrap();
    assert_eq!(fs::read(target).unwrap(), sound);

    let again = guest.app.pick_stored(&file.hash, &file.name).await.unwrap();
    assert_eq!(again.name, NAME);
    let mut message = draft("");
    message.files = vec![again.token];
    guest.app.send(&host_id, message).await.unwrap();
    until("the same voice message", async || {
        let last = host.conversation(&guest_id).await.pop().unwrap();
        !last.reference.mine && last.files[0].hash == file.hash
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_recording_makes_room_for_a_call_and_is_kept() {
    let (relays, _server) = relay().await;
    let (mut ira, mut oleg) = tokio::join!(
        Computer::new("Ира", &relays),
        Computer::new("Олег", &relays)
    );
    let (_, oleg_id) = introduce(&ira, &oleg).await;
    oleg.app.start_recording().await.unwrap();
    ira.app.start_call(&oleg_id, false).await.unwrap();
    let incoming = oleg
        .until_call(|call| call.phase == CallPhaseDto::Incoming)
        .await;
    // It only rings, so he can end his sentence.
    oleg.until_recording(|event| matches!(event, AppEvent::Recording { .. }))
        .await;
    oleg.app.accept_call(&incoming.id, false).unwrap();
    oleg.until_recording(|event| *event == AppEvent::RecordingEnded)
        .await;
    let folder = oleg.outgoing();
    let kept = oleg
        .app
        .finish_recording(folder, NAME.into())
        .await
        .unwrap();
    assert!(oleg.app.voice(&kept.token).await.is_some());

    // While they talk nothing can be recorded.
    ira.until_call(|call| call.phase == CallPhaseDto::Active)
        .await;
    for person in [&ira, &oleg] {
        assert_eq!(person.app.start_recording().await, Err(Code::InCall));
    }
    ira.app
        .end_call(&ira.app.call().unwrap().unwrap().id)
        .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_recording_that_nobody_wants_leaves_nothing() {
    let mut computer = Computer::new("Ира", &Relays::None).await;
    let folder = computer.outgoing();
    let finish = async |name: &str| {
        let folder = computer.outgoing();
        computer.app.finish_recording(folder, name.into()).await
    };
    assert_eq!(finish(NAME).await, Err(Code::FileUnavailable));
    computer.app.start_recording().await.unwrap();
    computer.app.cancel_recording();
    assert_eq!(finish(NAME).await, Err(Code::FileUnavailable));
    // Only a name that everybody knows for a voice message.
    computer.app.start_recording().await.unwrap();
    assert_eq!(finish("song.ogg").await, Err(Code::BadFileName));
    assert!(!folder.exists());

    // Whoever begins anew does not want the last one.
    computer.app.start_recording().await.unwrap();
    let recorded = computer.record(60).await;
    assert_eq!(fs::read_dir(&folder).unwrap().count(), 1);
    computer.app.forget_files(&[recorded.token]);
    assert_eq!(fs::read_dir(&folder).unwrap().count(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn without_a_microphone_the_app_says_why() {
    let silent = || Arc::new(ScreenDevices::new(CallSupport::default, |_, _| {}));
    let computer = Computer::with_devices(&Relays::None, silent()).await;
    computer.app.create_profile("Ира".into()).await.unwrap();
    assert!(!computer.app.can_record());
    let refused = computer.app.start_recording().await;
    assert_eq!(refused, Err(Code::NoMicrophone));

    for (problem, code) in [
        (Problem::Denied, Code::MicrophoneDenied),
        (Problem::Allowed, Code::MicrophoneAllowed),
        (Problem::Busy, Code::MicrophoneBusy),
    ] {
        let computer = Computer::with_devices(&Relays::None, silent()).await;
        computer.app.create_profile("Ира".into()).await.unwrap();
        let open: microphone::Open = Arc::new(move || Err(problem));
        computer.app.use_microphone(open);
        assert!(computer.app.can_record());
        assert_eq!(computer.app.start_recording().await, Err(code));
    }
}
