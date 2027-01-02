//! Two apps without windows in one process, connected over loopback and a relay
//! on this computer. The key storage is one in memory.

mod backup;
mod groups;
mod handover;
mod moving;
mod password;
mod shelf;
mod voice;

use std::{fs, net::Ipv4Addr, path::Path};

use connect_messenger::{CallEnd, CallPhase, CallSupport};
use iroh_relay::server::{RelayConfig, Server, ServerConfig};
use tempfile::TempDir;
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

use super::scheduled::Repeat;
use super::*;
use crate::{
    calls::{Action, ScreenDevices, imitated::Imitated, look, press},
    dto::{CallEndDto, CallOutcomeDto, CallPhaseDto, DeliveryDto, FileStateDto, FollowStateDto},
    secrets::tests::Memory,
};

const LIMIT: Duration = Duration::from_mins(1);
const TICK: Duration = Duration::from_millis(20);

struct Computer {
    app: Arc<App>,
    dir: TempDir,
    storage: Arc<Memory>,
    relays: Relays,
    events: UnboundedReceiver<AppEvent>,
}

/// A relay on this computer, which needs no certificate.
async fn relay() -> (Relays, Server) {
    let mut config = ServerConfig::default();
    config.relay = Some(RelayConfig::new((Ipv4Addr::LOCALHOST, 0)));
    let server = Server::spawn(config).await.unwrap();
    let url = format!("http://{}", server.http_addr().unwrap());
    (Relays::Urls(vec![url.parse().unwrap()]), server)
}

fn launch(
    dir: &Path,
    storage: &Arc<Memory>,
    relays: &Relays,
) -> (Arc<App>, UnboundedReceiver<AppEvent>) {
    launch_with(dir, storage, relays, Arc::new(Imitated))
}

fn launch_with(
    dir: &Path,
    storage: &Arc<Memory>,
    relays: &Relays,
    devices: Arc<dyn Devices>,
) -> (Arc<App>, UnboundedReceiver<AppEvent>) {
    let (sender, events) = unbounded_channel();
    let options = Options {
        profile: None,
        relays: relays.clone(),
        fixed_relays: false,
        loopback: true,
        invite: None,
    };
    let folder = dir.join("profile");
    let devices = Some(devices);
    let app = App::new(options, folder, storage.clone(), devices, move |event| {
        // Nobody listens any more at the end of a test.
        let _ = sender.send(event);
    });
    (app, events)
}

impl Computer {
    async fn empty(relays: &Relays) -> Self {
        Self::with_devices(relays, Arc::new(Imitated)).await
    }

    async fn with_devices(relays: &Relays, devices: Arc<dyn Devices>) -> Self {
        let (dir, storage) = (tempfile::tempdir().unwrap(), Arc::<Memory>::default());
        let (app, events) = launch_with(dir.path(), &storage, relays, devices);
        app.start().await;
        Self {
            app,
            dir,
            storage,
            relays: relays.clone(),
            events,
        }
    }

    async fn new(name: &str, relays: &Relays) -> Self {
        let computer = Self::empty(relays).await;
        assert_eq!(computer.app.status(), Status::New);
        computer.app.create_profile(name.into()).await.unwrap();
        computer
    }

    async fn start_again(&mut self) {
        (self.app, self.events) = launch(self.dir.path(), &self.storage, &self.relays);
        self.app.start().await;
    }

    async fn id(&self) -> String {
        self.app.settings().await.unwrap().id
    }

    async fn conversation(&self, with: &str) -> Vec<MessageDto> {
        self.app
            .messages(with, PageStartDto::Newest, 200)
            .await
            .unwrap()
    }

    async fn texts(&self, with: &str) -> Vec<String> {
        let messages = self.conversation(with).await.into_iter();
        messages.map(|message| message.text).collect()
    }

    async fn say(&self, to: &str, text: &str) {
        self.app.send(to, draft(text)).await.unwrap();
    }

    /// Waits for a state of the call.
    async fn until_call(&mut self, wanted: impl Fn(&CallDto) -> bool) -> CallDto {
        let search = async {
            loop {
                let event = self.events.recv().await.expect("the app runs");
                if let AppEvent::Call { call } = event
                    && wanted(&call)
                {
                    return call;
                }
            }
        };
        timeout(LIMIT, search).await.expect("the call never came")
    }

    async fn is_contact(&self, id: &str) -> bool {
        let people = self.app.overview().await.unwrap().people;
        people.iter().any(|person| person.id == id)
    }
}

fn draft(text: &str) -> DraftDto {
    DraftDto {
        channel: None,
        quiet: false,
        text: text.into(),
        files: Vec::new(),
        reply_to: None,
    }
}

async fn until(what: &str, mut condition: impl AsyncFnMut() -> bool) {
    let wait = async {
        while !condition().await {
            sleep(TICK).await;
        }
    };
    assert!(
        timeout(LIMIT, wait).await.is_ok(),
        "waited too long for {what}"
    );
}

/// Makes contacts of two computers in the way that users do.
async fn introduce(host: &Computer, guest: &Computer) -> (String, String) {
    let (host_id, guest_id) = (host.id().await, guest.id().await);
    let invite = host
        .app
        .create_invite(InviteKindDto::OneTime)
        .await
        .unwrap();
    let read = guest.app.read_invite(&invite.link).await.unwrap();
    assert_eq!(
        (&read.issuer, read.expired, read.known_as),
        (&host_id, false, None)
    );
    guest.app.follow_invite(&invite.link, None).await.unwrap();
    until("the request", async || {
        guest.app.retry_now().await.unwrap();
        let requests = host.app.overview().await.unwrap().requests;
        requests.iter().any(|r| r.id == guest_id && !r.approved)
    })
    .await;
    host.app.approve_request(&guest_id).await.unwrap();
    until("the contact on both sides", async || {
        guest.app.retry_now().await.unwrap();
        host.is_contact(&guest_id).await && guest.is_contact(&host_id).await
    })
    .await;
    (host_id, guest_id)
}

#[tokio::test(flavor = "multi_thread")]
async fn two_people_call_each_other() {
    let (relays, _server) = relay().await;
    let (mut ira, mut oleg) = tokio::join!(
        Computer::new("Ира", &relays),
        Computer::new("Олег", &relays)
    );
    let (ira_id, oleg_id) = introduce(&ira, &oleg).await;
    assert_eq!(ira.app.calls(), CallsDto::Imitated);
    assert_eq!(ira.app.call(), Ok(None));
    ira.app.start_call(&oleg_id, true).await.unwrap();
    let incoming = oleg
        .until_call(|call| call.phase == CallPhaseDto::Incoming)
        .await;
    assert!(incoming.video && incoming.contact == ira_id);
    oleg.app.accept_call(&incoming.id, true).unwrap();
    let is_active = |call: &CallDto| call.phase == CallPhaseDto::Active;
    let call = ira.until_call(is_active).await;
    assert_eq!(ira.app.call().unwrap().unwrap().id, call.id);
    // The devices were started by themselves.
    until("pictures", async || {
        let quality = ira.app.call_quality(&call.id).unwrap();
        let quality = serde_json::to_value(quality).unwrap();
        quality["height"].is_number() && quality["delay"].is_number()
    })
    .await;
    ira.app.set_call_muted(&call.id, true).unwrap();
    oleg.until_call(|call| call.peer.muted).await;
    oleg.app.set_call_camera(&incoming.id, false).unwrap();
    ira.until_call(|call| !call.peer.camera).await;

    oleg.app.end_call(&incoming.id).unwrap();
    let ended = ira.until_call(|call| call.end.is_some()).await;
    assert_eq!(ended.end, Some(CallEndDto::HungUpByPeer));
    assert_eq!(ira.app.end_call(&call.id), Err(Code::UnknownCall));
    assert_eq!(ira.app.end_call("nonsense"), Err(Code::UnknownCall));
    until("the history", async || {
        let calls = ira.app.call_history(None).await.unwrap();
        let record = calls.first().and_then(|found| found.message.call);
        record.is_some_and(|record| record.outcome == CallOutcomeDto::Answered)
    })
    .await;
    let entry = ira.conversation(&oleg_id).await.pop().unwrap();
    assert!(entry.reference.mine && entry.call.is_some_and(|call| call.video));
}

/// Ира has a phone, whose call screen is not part of the interface.
#[tokio::test(flavor = "multi_thread")]
async fn the_call_screen_of_a_phone_and_the_messenger_agree() {
    let (relays, _server) = relay().await;
    let (opened, mut screens) = unbounded_channel();
    let show = move |id, party| opened.send((id, party)).unwrap();
    let phone = Arc::new(ScreenDevices::new(CallSupport::default, show));
    let mut ira = Computer::with_devices(&relays, phone).await;
    ira.app.create_profile("Ира".into()).await.unwrap();
    let mut oleg = Computer::new("Олег", &relays).await;
    let (ira_id, oleg_id) = introduce(&ira, &oleg).await;
    assert_eq!(ira.app.calls(), CallsDto::Native);

    // She is called and answers without a picture.
    oleg.app.start_call(&ira_id, true).await.unwrap();
    let (id, party) = timeout(LIMIT, screens.recv()).await.unwrap().unwrap();
    assert_eq!((party.name.as_str(), party.video), ("Олег", true));
    assert_eq!(look(id), (CallPhase::Incoming, false, false));
    press(id, Action::Answer { video: false });
    let call = oleg
        .until_call(|call| call.phase == CallPhaseDto::Active)
        .await;
    until("the media on the screen", async || {
        look(id) == (CallPhase::Active, false, true)
    })
    .await;
    // The interface can bring the screen back.
    ira.app.show_call();
    assert_eq!(screens.recv().await.unwrap(), (id, party));

    press(id, Action::Mute(true));
    press(id, Action::Camera(true));
    oleg.until_call(|call| call.peer.muted && call.peer.camera)
        .await;
    oleg.app.set_call_muted(&call.id, true).unwrap();
    until("the muted peer", async || look(id).1).await;
    // A recording that the phone starts is told to the other side, and its end.
    press(id, Action::Record(true));
    oleg.until_call(|call| call.peer_recording).await;
    press(id, Action::Record(false));
    oleg.until_call(|call| !call.peer_recording).await;
    oleg.app.end_call(&call.id).unwrap();
    let over = CallPhase::Ended(CallEnd::HungUpByPeer);
    until("the end", async || look(id) == (over, true, false)).await;
    ira.until_call(|call| call.end.is_some()).await;

    // She calls and gives up.
    ira.app.start_call(&oleg_id, false).await.unwrap();
    let (next, party) = timeout(LIMIT, screens.recv()).await.unwrap().unwrap();
    assert!(next != id && !party.video);
    oleg.until_call(|call| call.phase == CallPhaseDto::Incoming)
        .await;
    press(next, Action::HangUp);
    let missed = oleg.until_call(|call| call.end.is_some()).await;
    assert_eq!(missed.end, Some(CallEndDto::Missed));
    until("no call", async || ira.app.call() == Ok(None)).await;
}

/// Ira has a computer and records a call. The recording stays with her.
#[cfg(target_os = "windows")]
#[tokio::test(flavor = "multi_thread")]
async fn a_recorded_call_ends_up_in_the_saved_messages() {
    let (relays, _server) = relay().await;
    let (devices, _) = crate::calls::ComputerDevices::made_up();
    let mut ira = Computer::with_devices(&relays, Arc::new(devices)).await;
    ira.app.create_profile("Ира".into()).await.unwrap();
    let mut oleg = Computer::new("Олег", &relays).await;
    let (_, oleg_id) = introduce(&ira, &oleg).await;
    ira.app.start_call(&oleg_id, false).await.unwrap();
    let incoming = oleg
        .until_call(|call| call.phase == CallPhaseDto::Incoming)
        .await;
    oleg.app.accept_call(&incoming.id, false).unwrap();
    let call = ira
        .until_call(|call| call.phase == CallPhaseDto::Active)
        .await;
    assert!(call.can_record && !call.recording);
    ira.app.set_call_recording(&call.id, true).unwrap();
    oleg.until_call(|call| call.peer_recording).await;
    // Long enough for the devices to have given some sound.
    tokio::time::sleep(Duration::from_millis(600)).await;
    ira.app.end_call(&call.id).unwrap();
    oleg.until_call(|call| call.end.is_some()).await;
    let saved = ira.app.saved_messages().await.unwrap();
    until("the recording", async || {
        let messages = ira
            .app
            .group_messages(&saved, None, PageStartDto::Newest, 10)
            .await
            .unwrap();
        let messages = serde_json::to_value(messages).unwrap();
        let name = messages[0]["files"][0]["name"].as_str();
        name.is_some_and(crate::voice::is_voice_name)
    })
    .await;
}

/// Ira has a computer, whose camera stops working.
#[cfg(target_os = "windows")]
#[tokio::test(flavor = "multi_thread")]
async fn a_broken_camera_is_off_for_both() {
    use crate::dto::DeviceProblemDto;

    let (relays, _server) = relay().await;
    let (devices, break_camera) = crate::calls::ComputerDevices::made_up();
    let mut ira = Computer::with_devices(&relays, Arc::new(devices)).await;
    ira.app.create_profile("Ира".into()).await.unwrap();
    let mut oleg = Computer::new("Олег", &relays).await;
    let (_, oleg_id) = introduce(&ira, &oleg).await;
    assert_eq!(ira.app.calls(), CallsDto::Available);
    ira.app.start_call(&oleg_id, true).await.unwrap();
    let incoming = oleg
        .until_call(|call| call.phase == CallPhaseDto::Incoming)
        .await;
    oleg.app.accept_call(&incoming.id, true).unwrap();
    let call = ira
        .until_call(|call| call.phase == CallPhaseDto::Active)
        .await;
    let devices = ira.app.call_devices().await.unwrap();
    assert_eq!(devices.camera.problem, None);
    if call.can_video {
        break_camera();
        ira.until_call(|call| !call.own.camera).await;
        oleg.until_call(|call| !call.peer.camera).await;
        let devices = ira.app.call_devices().await.unwrap();
        assert_eq!(devices.camera.problem, Some(DeviceProblemDto::Denied));
    } else {
        println!("SKIPPED: this computer has no codec for video");
    }
    ira.app.end_call(&call.id).unwrap();
    oleg.until_call(|call| call.end.is_some()).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn two_people_meet_and_talk() {
    let (relays, _server) = relay().await;
    let (host, guest) = tokio::join!(
        Computer::new("Ира", &relays),
        Computer::new("Олег", &relays)
    );
    let (host_id, guest_id) = introduce(&host, &guest).await;

    // The invite was for one time and is no longer offered.
    assert!(host.app.invites().await.unwrap().is_empty());
    let overview = host.app.overview().await.unwrap();
    assert!(overview.requests.is_empty() && overview.people[0].name == "Олег");
    assert!(guest.app.overview().await.unwrap().followed.is_empty());

    host.say(&guest_id, "привет").await;
    until("the message", async || {
        guest.texts(&host_id).await == ["привет"]
    })
    .await;
    assert_eq!(guest.app.overview().await.unwrap().people[0].unread, 1);
    let received = guest.conversation(&host_id).await.remove(0);
    assert!(!received.reference.mine);

    let mut answer = draft("и тебе");
    answer.reply_to = Some(received.reference.clone());
    guest.app.send(&host_id, answer).await.unwrap();
    guest
        .app
        .mark_read(&host_id, received.position)
        .await
        .unwrap();
    until("the answer", async || {
        host.conversation(&guest_id).await.len() == 2
    })
    .await;
    until("the news that it was read", async || {
        host.conversation(&guest_id).await[0].delivery == DeliveryDto::Read
    })
    .await;
    let answer = host.conversation(&guest_id).await.remove(1);
    let quote = serde_json::to_value(answer.reply_to).unwrap();
    assert!(quote["mine"] == true && quote["text"] == "привет" && quote["state"] == "known");

    let own = host.conversation(&guest_id).await.remove(0).reference;
    host.app
        .edit(&guest_id, &own.id, "привет!".into())
        .await
        .unwrap();
    guest
        .app
        .react(&host_id, &received.reference, Some("👍".into()))
        .await
        .unwrap();
    until("the change", async || {
        guest.texts(&host_id).await[0] == "привет!"
    })
    .await;
    until("the reaction", async || {
        host.conversation(&guest_id).await[0].reactions.len() == 1
    })
    .await;
    let found = guest
        .app
        .search("ПРИВ".into(), None, None, connect_store::Period::default())
        .await
        .unwrap();
    assert!(found.len() == 1 && found[0].contact == host_id);

    host.app.remove(&guest_id, &own.id).await.unwrap();
    until("the removal", async || {
        guest.conversation(&host_id).await[0].deleted
    })
    .await;
    // Nobody can remove what the other one wrote.
    let foreign = guest.app.remove(&host_id, &own.id).await;
    assert_eq!(foreign, Err(Code::UnknownMessage));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_message_waits_for_someone_who_is_away() {
    let (relays, _server) = relay().await;
    let (host, mut guest) = tokio::join!(
        Computer::new("Ира", &relays),
        Computer::new("Олег", &relays)
    );
    let (host_id, guest_id) = introduce(&host, &guest).await;
    guest.app.stop().await;
    assert_eq!(guest.app.overview().await, Err(Code::Stopped));
    until("the absence", async || {
        !host.app.overview().await.unwrap().people[0].online
    })
    .await;

    host.say(&guest_id, "жду").await;
    let message = host.conversation(&guest_id).await.remove(0);
    assert_eq!(message.delivery, DeliveryDto::Waiting);

    guest.start_again().await;
    assert_eq!(guest.app.status(), Status::Ready { locked: false });
    until("the message", async || {
        host.app.retry_now().await.unwrap();
        guest.texts(&host_id).await == ["жду"]
    })
    .await;
    assert_eq!(guest.app.settings().await.unwrap().name, "Олег");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_arrives_once_and_can_be_saved() {
    let (relays, _server) = relay().await;
    let (host, mut guest) = tokio::join!(
        Computer::new("Ира", &relays),
        Computer::new("Олег", &relays)
    );
    let (host_id, guest_id) = introduce(&host, &guest).await;
    let content = b"\x89PNG\r\n\x1a\n and more".repeat(20_000);
    let source = host.dir.path().join("рисунок.png");
    fs::write(&source, &content).unwrap();

    let send = async || {
        let picked = host.app.pick(vec![source.clone()]).await.unwrap().remove(0);
        assert_eq!(
            (picked.name.as_str(), picked.size),
            ("рисунок.png", content.len() as u64)
        );
        let mut message = draft("");
        message.files = vec![picked.token.clone()];
        host.app.send(&guest_id, message.clone()).await.unwrap();
        // The token was used up.
        let again = host.app.send(&guest_id, message).await;
        assert_eq!(again, Err(Code::FileUnavailable));
    };
    let has_files = async |count| {
        let messages = guest.conversation(&host_id).await;
        let is_present = |message: &MessageDto| message.files[0].state == FileStateDto::Present;
        messages.len() == count && messages.iter().all(is_present)
    };
    send().await;
    until("the file", async || has_files(1).await).await;
    send().await;
    until("the same file again", async || has_files(2).await).await;

    let messages = guest.conversation(&host_id).await;
    let file = &messages[0].files[0];
    assert_eq!(messages[1].files[0].hash, file.hash);
    let stored = guest
        .dir
        .path()
        .join("profile")
        .join("files")
        .join("objects");
    assert_eq!(fs::read_dir(stored).unwrap().count(), 1);

    let target = guest.dir.path().join("copy.png");
    let token = guest
        .app
        .save_file(&file.hash, target.clone())
        .await
        .unwrap();
    assert_eq!(fs::read(&target).unwrap(), content);
    assert_eq!(guest.app.saved_path(&token), Ok(target));
    let shown = guest.app.picture(&file.hash, None).await.unwrap();
    let (kind, shown) = (shown.kind, shown.content);
    assert!(kind == "image/png" && shown == content);
    assert!(guest.app.picture(&"0".repeat(64), None).await.is_none());

    // Presence and progress come as events, not only by reading again.
    let mut seen = Vec::new();
    while let Ok(event) = guest.events.try_recv() {
        seen.push(event);
    }
    let contact = host_id.clone();
    assert!(
        seen.contains(&AppEvent::Presence {
            contact,
            online: true
        }),
        "{seen:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_profile_picture_is_seen_by_contacts() {
    let (relays, _server) = relay().await;
    let (host, guest) = tokio::join!(
        Computer::new("Ира", &relays),
        Computer::new("Олег", &relays)
    );
    let (host_id, _) = introduce(&host, &guest).await;
    let refused = host.app.set_photo(b"not a picture".to_vec()).await;
    assert_eq!(refused, Err(Code::InvalidPhoto));
    let photo = vec![0xFF, 0xD8, 0xFF, 0xE0, 1, 2, 3];
    host.app.set_photo(photo.clone()).await.unwrap();

    let own = host.app.settings().await.unwrap().photo.unwrap();
    assert_eq!(host.app.picture(&own, None).await.unwrap().content, photo);
    let seen = async || {
        let overview = guest.app.overview().await.unwrap();
        let host = overview.people.into_iter().find(|one| one.id == host_id);
        host.and_then(|host| host.photo)
    };
    until("the picture", async || seen().await.is_some()).await;
    let theirs = seen().await.unwrap();
    let shown = guest.app.picture(&theirs, None).await.unwrap();
    assert_eq!((shown.kind, shown.content), ("image/jpeg", photo));
}

#[tokio::test(flavor = "multi_thread")]
async fn own_relays_are_used_from_the_next_start_on() {
    let (relays, _server) = relay().await;
    let (mut host, guest) = tokio::join!(
        Computer::new("Ира", &relays),
        Computer::new("Олег", &relays)
    );
    introduce(&host, &guest).await;
    until("the path", async || {
        host.app.network_report().await.unwrap().links.len() == 1
    })
    .await;

    let refused = host.app.set_relays("http://relay.example").await;
    assert_eq!(refused, Err(Code::InvalidRelay));
    host.app
        .set_relays(" https://relay.example ")
        .await
        .unwrap();
    let before = host.app.network_report().await.unwrap();
    assert_eq!(before.own, "https://relay.example");
    assert_ne!(before.relays, ["https://relay.example/"]);

    assert!(!before.local);
    host.app.set_local_discovery(true).await.unwrap();
    // Switched off again before the restart, which would enter the public table.
    assert!(!before.moved);
    host.app.set_find_moved(true).await.unwrap();
    assert!(host.app.network_report().await.unwrap().moved);
    host.app.set_find_moved(false).await.unwrap();

    host.app.stop().await;
    host.start_again().await;
    let after = host.app.network_report().await.unwrap();
    assert_eq!(after.relays, ["https://relay.example/"]);
    assert!(!after.public && !after.fixed && after.local);
}

#[tokio::test(flavor = "multi_thread")]
async fn words_about_oneself_are_seen_by_contacts() {
    let (relays, _server) = relay().await;
    let (host, guest) = tokio::join!(
        Computer::new("Ира", &relays),
        Computer::new("Олег", &relays)
    );
    let (host_id, _) = introduce(&host, &guest).await;
    let refused = host.app.set_about(&"я".repeat(201)).await;
    assert_eq!(refused, Err(Code::InvalidAbout));
    host.app.set_about("  Играю в го  ").await.unwrap();
    assert_eq!(host.app.settings().await.unwrap().about, "Играю в го");

    let said = async || {
        let overview = guest.app.overview().await.unwrap();
        let host = overview.people.into_iter().find(|one| one.id == host_id);
        host.map(|host| host.about).unwrap_or_default()
    };
    until("the words", async || said().await == "Играю в го").await;
    host.app.set_about("").await.unwrap();
    until("nothing again", async || said().await.is_empty()).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn two_people_see_the_same_safety_number() {
    let (relays, _server) = relay().await;
    let (host, guest) = tokio::join!(
        Computer::new("Ира", &relays),
        Computer::new("Олег", &relays)
    );
    let (host_id, guest_id) = introduce(&host, &guest).await;
    // Both have it once they have connected with each other.
    until("the second keys", async || {
        host.app.safety_number(&guest_id).await.unwrap().is_some()
            && guest.app.safety_number(&host_id).await.unwrap().is_some()
    })
    .await;

    let number = host.app.safety_number(&guest_id).await.unwrap();
    assert_eq!(number, guest.app.safety_number(&host_id).await.unwrap());
    assert_eq!(number.unwrap().split(' ').count(), 12);
}

#[tokio::test(flavor = "multi_thread")]
async fn what_contacts_are_told_is_kept_with_the_profile() {
    let (relays, _server) = relay().await;
    let phone = Computer::new("Ира", &relays).await;
    let told = async || phone.app.settings().await.unwrap().privacy;
    let everything = PrivacyDto {
        read_receipts: true,
        typing: true,
    };
    assert_eq!(told().await, everything);

    let nothing = PrivacyDto {
        read_receipts: false,
        typing: false,
    };
    phone.app.set_privacy(nothing).await.unwrap();
    assert_eq!(told().await, nothing);
    phone.app.stop().await;
    phone.app.start().await;
    assert_eq!(told().await, nothing);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_large_file_waits_for_the_user() {
    let (relays, _server) = relay().await;
    let (host, guest) = tokio::join!(
        Computer::new("Ира", &relays),
        Computer::new("Олег", &relays)
    );
    let (host_id, guest_id) = introduce(&host, &guest).await;
    guest.app.set_download_limit(10).await.unwrap();
    assert_eq!(guest.app.settings().await.unwrap().download_limit, 10);
    let source = host.dir.path().join("large.bin");
    fs::write(&source, [1; 5000]).unwrap();
    let mut message = draft("");
    message.files = vec![host.app.pick(vec![source]).await.unwrap().remove(0).token];
    host.app.send(&guest_id, message).await.unwrap();

    let state = async || {
        let messages = guest.conversation(&host_id).await;
        messages.first().map(|message| message.files[0].state)
    };
    until("the offer", async || {
        state().await == Some(FileStateDto::TooLarge)
    })
    .await;
    let message = guest.conversation(&host_id).await.remove(0);
    let (id, hash) = (&message.reference.id, &message.files[0].hash);
    guest.app.request_file(&host_id, id, hash).await.unwrap();
    until("the file", async || {
        state().await == Some(FileStateDto::Present)
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_blocked_person_cannot_reach_the_owner() {
    let (relays, _server) = relay().await;
    let (host, guest) = tokio::join!(
        Computer::new("Ира", &relays),
        Computer::new("Олег", &relays)
    );
    let (host_id, guest_id) = introduce(&host, &guest).await;
    host.app.block_contact(&guest_id).await.unwrap();
    assert!(host.app.overview().await.unwrap().people[0].blocked);
    let refused = host.app.send(&guest_id, draft("нет")).await;
    assert_eq!(refused, Err(Code::NotApproved));
    guest.say(&host_id, "ау").await;

    host.app.unblock_contact(&guest_id).await.unwrap();
    until("the message", async || {
        guest.app.retry_now().await.unwrap();
        host.texts(&guest_id).await == ["ау"]
    })
    .await;
    host.app.remove_contact(&guest_id).await.unwrap();
    assert!(host.app.overview().await.unwrap().people.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn invites_are_shown_again_and_revoked() {
    let (relays, _server) = relay().await;
    let host = Computer::new("Ира", &relays).await;
    let permanent = host
        .app
        .create_invite(InviteKindDto::Permanent)
        .await
        .unwrap();
    let once = host
        .app
        .create_invite(InviteKindDto::OneTime)
        .await
        .unwrap();
    assert!(permanent.expires_at.is_none() && once.expires_at.is_some());
    let invites = host.app.invites().await.unwrap();
    assert_eq!(invites, [once.clone(), permanent.clone()]);

    assert_eq!(host.app.read_invite(&once.link).await, Err(Code::OwnInvite));
    assert_eq!(
        host.app.read_invite("connect://invite/x").await,
        Err(Code::BadInvite)
    );
    host.app.revoke_invite(&permanent.link).await.unwrap();
    assert_eq!(host.app.invites().await.unwrap(), [once]);

    let guest = Computer::new("Олег", &relays).await;
    guest
        .app
        .follow_invite(&permanent.link, None)
        .await
        .unwrap();
    until("the refusal", async || {
        guest.app.retry_now().await.unwrap();
        let followed = guest.app.overview().await.unwrap().followed;
        followed[0].state == FollowStateDto::Refused && followed[0].name.is_none()
    })
    .await;
    guest.app.forget_followed(&host.id().await).await.unwrap();
    assert!(guest.app.overview().await.unwrap().followed.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn without_relays_the_app_runs_but_has_no_invites() {
    let mut computer = Computer::new("Ира", &Relays::None).await;
    until("the state", async || {
        computer.app.network() == NetworkState::None
    })
    .await;
    let refused = computer.app.create_invite(InviteKindDto::OneTime).await;
    assert_eq!(refused, Err(Code::NoRelay));

    computer.app.set_name("Ирина".into()).await.unwrap();
    assert_eq!(
        computer.app.set_name("\n".into()).await,
        Err(Code::InvalidName)
    );
    computer.app.stop().await;
    computer.start_again().await;
    assert_eq!(computer.app.settings().await.unwrap().name, "Ирина");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_locked_key_storage_stops_the_app() {
    let mut computer = Computer::new("Ира", &Relays::None).await;
    computer.app.stop().await;
    let entries = std::mem::take(&mut *computer.storage.entries.lock().unwrap());
    computer.storage = Arc::new(Memory {
        entries: Mutex::new(entries),
        is_locked: true,
        ..Memory::default()
    });
    computer.start_again().await;
    let code = Failure::KeyStorageUnavailable;
    assert_eq!(computer.app.status(), Status::Failed { code });
    // It does not offer to start over either.
    assert!(computer.app.create_profile("Ира".into()).await.is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn one_profile_is_open_only_once() {
    let computer = Computer::new("Ира", &Relays::None).await;
    let (second, _events) = launch(computer.dir.path(), &computer.storage, &Relays::None);
    second.start().await;
    let code = Failure::ProfileInUse;
    assert_eq!(second.status(), Status::Failed { code });

    computer.app.stop().await;
    second.start().await;
    assert_eq!(second.status(), Status::Ready { locked: false });
}

#[tokio::test(flavor = "multi_thread")]
async fn an_opened_invite_is_given_out_once() {
    let mut computer = Computer::empty(&Relays::None).await;
    computer.app.open_invite("connect://invite/x".into());
    let told = async { while computer.events.recv().await != Some(AppEvent::InviteOpened) {} };
    timeout(LIMIT, told).await.unwrap();
    let taken = computer.app.take_opened_invite();
    assert_eq!(taken.as_deref(), Some("connect://invite/x"));
    assert_eq!(computer.app.take_opened_invite(), None);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_saved_conversation_opens_with_its_password_only() {
    let (relays, _server) = relay().await;
    let (host, guest) = tokio::join!(
        Computer::new("Ира", &relays),
        Computer::new("Олег", &relays)
    );
    let (host_id, _) = introduce(&host, &guest).await;
    guest.say(&host_id, "секрет").await;
    // Until the name has come, the export carries a short one made of the profile.
    until("the name of the contact", async || {
        let overview = serde_json::to_value(guest.app.overview().await.unwrap()).unwrap();
        overview["people"][0]["name"] == "Ира"
    })
    .await;

    let plain = guest.app.export_chat(&host_id, None).await.unwrap();
    let plain: serde_json::Value = serde_json::from_slice(&plain).unwrap();
    assert_eq!(plain["messages"][0]["text"], "секрет");
    assert_eq!(plain["messages"][0]["mine"], true);

    let short = Some(zeroize::Zeroizing::new("12345".into()));
    let refused = guest.app.export_chat(&host_id, short).await;
    assert_eq!(refused, Err(Code::WeakPassword));

    let chosen = Some(zeroize::Zeroizing::new("correct horse".into()));
    let sealed = guest.app.export_chat(&host_id, chosen).await.unwrap();
    assert!(!String::from_utf8_lossy(&sealed).contains("секрет"));
    let wrong = export::open_export(&sealed, "correct hors");
    assert_eq!(wrong.map(|_| ()), Err(Code::WrongPassword));
    let opened = export::open_export(&sealed, "correct horse").unwrap();
    let opened: serde_json::Value = serde_json::from_slice(&opened).unwrap();
    assert_eq!(opened, plain);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_message_leaves_when_its_time_has_come() {
    let (relays, _server) = relay().await;
    let (host, guest) = tokio::join!(
        Computer::new("Ира", &relays),
        Computer::new("Олег", &relays)
    );
    let (host_id, guest_id) = introduce(&host, &guest).await;
    let far = crate::dto::now() + 3600;
    guest
        .app
        .schedule(&host_id, "потом".into(), far, Repeat::Never)
        .await
        .unwrap();
    guest
        .app
        .schedule(&host_id, " сейчас ".into(), 1, Repeat::Never)
        .await
        .unwrap();

    until("the due one", async || {
        host.texts(&guest_id).await == ["сейчас"]
    })
    .await;
    let waiting = guest.app.scheduled().await.unwrap();
    assert!(waiting.len() == 1 && waiting[0].text == "потом");
    guest.app.unschedule(&waiting[0].id).await.unwrap();
    assert!(guest.app.scheduled().await.unwrap().is_empty());

    guest
        .app
        .schedule(&host_id, "никогда".into(), far, Repeat::Never)
        .await
        .unwrap();
    guest.app.clear_chat(&host_id).await.unwrap();
    assert!(guest.app.scheduled().await.unwrap().is_empty());
}
