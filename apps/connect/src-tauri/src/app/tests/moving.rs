//! A profile that moves from one computer to another, as the users go through it.

use connect_core::identity::ProfileKey;
use connect_store::DatabaseKey;

use super::*;
use crate::app::moving::{ArrivalPhaseDto, MovePhaseDto, MoveProblemDto};

fn profile_folder(computer: &Computer) -> PathBuf {
    computer.dir.path().join("profile")
}

/// Everything in the folder of the profile except for what belongs to the app.
fn contents(computer: &Computer) -> Vec<String> {
    let entries = fs::read_dir(profile_folder(computer)).unwrap();
    let names = entries.map(|entry| entry.unwrap().file_name().into_string().unwrap());
    let mut names: Vec<_> = names.filter(|name| name != "lock").collect();
    names.sort();
    names
}

fn entries(computer: &Computer) -> usize {
    computer.storage.entries.lock().unwrap().len()
}

/// The new computer waits, and the old one has read its code.
async fn begin(old: &Computer, new: &Computer) {
    new.app.prepare_arrival().await.unwrap();
    let code = new.app.move_code().await.unwrap();
    assert!(code.expires_at > now());
    App::check_move_code(&code.text).unwrap();
    old.app.start_move(&code.text).await.unwrap();
}

async fn until_ready(computer: &Computer) {
    until("the profile", async || {
        computer.app.status() == Status::Ready { locked: false }
    })
    .await;
}

async fn until_locked(computer: &Computer) {
    until("the old computer to lock", async || {
        computer.app.status() == Status::Ready { locked: true }
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_profile_moves_to_another_computer() {
    let (relays, _server) = relay().await;
    let (mut old, bob) = tokio::join!(Computer::new("Ира", &relays), Computer::new("Боб", &relays));
    let (id, bob_id) = introduce(&old, &bob).await;
    let source = old.dir.path().join("plan.txt");
    fs::write(&source, b"the plan".repeat(100_000)).unwrap();
    let mut message = draft("Привет");
    message.files = vec![old.app.pick(vec![source]).await.unwrap().remove(0).token];
    old.app.send(&bob_id, message).await.unwrap();
    until("the message", async || !bob.texts(&id).await.is_empty()).await;

    let mut new = Computer::empty(&relays).await;
    assert_eq!(
        (new.app.arrival(), old.app.outgoing_move()),
        (None, Ok(None))
    );
    let refused = old.app.start_move("connect://invite/x").await;
    assert_eq!(refused, Err(Code::BadMove));
    assert_eq!(old.app.erase().await, Err(Failure::Internal.into()));
    begin(&old, &new).await;
    until_ready(&new).await;
    until_locked(&old).await;

    assert_eq!(new.app.arrival(), None);
    let settings = new.app.settings().await.unwrap();
    assert_eq!((settings.id, settings.name), (id.clone(), "Ира".into()));
    let moved = new.conversation(&bob_id).await.remove(0);
    assert_eq!(moved.text, "Привет");
    assert_eq!(moved.files[0].state, FileStateDto::Present);
    // The backup of the old computer is not the one of the new.
    let backup = new.app.backup().await.unwrap();
    assert!(!backup.has_phrase && backup.folder.is_none());
    until("Bob to know", async || {
        new.app.overview().await.unwrap().people[0].online
    })
    .await;
    new.say(&bob_id, "Я на новом").await;
    until("the message from the new computer", async || {
        bob.texts(&id).await.last().unwrap() == "Я на новом"
    })
    .await;
    // The interface was told about both sides.
    let mut phases = Vec::new();
    while let Ok(event) = old.events.try_recv() {
        if let AppEvent::Move { state: Some(state) } = event {
            phases.push(state.phase);
        }
    }
    assert!(phases.contains(&MovePhaseDto::HandingOver), "{phases:?}");
    let mut names = Vec::new();
    while let Ok(event) = new.events.try_recv() {
        if let AppEvent::Arrival { state: Some(state) } = event {
            names.extend(state.from.map(|from| from.name));
        }
    }
    assert!(names.contains(&"Ира".to_owned()));

    // Nothing is left over, and the profile opens again.
    new.app.stop().await;
    let left = contents(&new);
    assert!(
        !left
            .iter()
            .any(|name| name == "arriving" || name == "restored")
    );
    assert_eq!(entries(&new), 1);
    new.start_again().await;
    assert_eq!(new.app.status(), Status::Ready { locked: false });

    // The old data stay until the user wants them to go.
    old.app.stop().await;
    old.start_again().await;
    assert_eq!(old.app.status(), Status::Ready { locked: true });
    assert_eq!(old.texts(&bob_id).await, ["Привет"]);
    old.app.erase().await.unwrap();
    assert_eq!(old.app.status(), Status::New);
    assert_eq!((contents(&old).len(), entries(&old)), (0, 0));
    // The computer is free for somebody else.
    old.app.create_profile("Олег".into()).await.unwrap();
    assert_ne!(old.id().await, id);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_move_goes_on_after_both_apps_were_closed() {
    let (relays, _server) = relay().await;
    let mut old = Computer::new("Ира", &relays).await;
    let id = old.id().await;
    let mut new = Computer::empty(&relays).await;
    // The key storage refuses at the moment when the profile is complete.
    new.app.prepare_arrival().await.unwrap();
    let code = new.app.move_code().await.unwrap();
    let id_of_keys = fs::read_to_string(profile_folder(&new).join("arriving").join("id"));
    let id_of_keys = id_of_keys.unwrap();
    new.storage.refuse(&id_of_keys);
    old.app.start_move(&code.text).await.unwrap();
    until("the problem", async || {
        let arrival = new.app.arrival().unwrap();
        arrival.problem == Some(MoveProblemDto::Storage)
    })
    .await;
    assert_eq!(new.app.status(), Status::New);
    let refused = old.app.set_name("Ирина".into()).await;
    assert_eq!(refused, Err(Code::Moving));
    assert_eq!(old.app.cancel_move().await, Err(Code::Moving));

    tokio::join!(old.app.stop(), new.app.stop());
    new.storage.refuse("");
    new.start_again().await;
    assert_eq!(new.app.status(), Status::New);
    let arrival = new.app.arrival().unwrap();
    assert_eq!(arrival.phase, ArrivalPhaseDto::Waiting);
    old.start_again().await;
    until_ready(&new).await;
    until_locked(&old).await;
    assert_eq!(new.id().await, id);
}

/// The app can be ended right after the profile has become the one of this computer.
#[tokio::test(flavor = "multi_thread")]
async fn a_kept_profile_is_moved_to_its_place_at_the_next_start() {
    let owner = Computer::new("Ира", &Relays::None).await;
    let id = owner.id().await;
    owner.app.stop().await;
    // Made from a finished profile: its files are in `arriving` again, and the keys
    // are in the storage.
    let folder = profile_folder(&owner);
    let arriving = folder.join("arriving");
    fs::create_dir_all(arriving.join("collected")).unwrap();
    for part in ["id", "files", "messages.db", "messages.db.key-check"] {
        fs::rename(folder.join(part), arriving.join(part)).unwrap();
    }
    let mut owner = owner;
    owner.start_again().await;
    assert_eq!(owner.app.status(), Status::Ready { locked: false });
    assert_eq!(owner.id().await, id);
    assert!(!arriving.exists() && !folder.join("restored").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cancelled_arrival_leaves_nothing() {
    let (relays, _server) = relay().await;
    let new = Computer::empty(&relays).await;
    new.app.prepare_arrival().await.unwrap();
    // Pressed twice.
    new.app.prepare_arrival().await.unwrap();
    assert_eq!(entries(&new), 1);
    assert!(new.app.create_profile("Ира".into()).await.is_err());
    new.app.cancel_arrival().await.unwrap();
    assert_eq!(new.app.arrival(), None);
    assert_eq!((contents(&new).len(), entries(&new)), (0, 0));
    assert!(new.app.move_code().await.is_err());
    new.app.create_profile("Ира".into()).await.unwrap();
    assert!(new.app.prepare_arrival().await.is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lost_computer_gives_the_profile_back() {
    let (relays, _server) = relay().await;
    let (old, bob) = tokio::join!(Computer::new("Ира", &relays), Computer::new("Боб", &relays));
    let (id, bob_id) = introduce(&old, &bob).await;
    assert_eq!(old.app.take_back().await, Err(Code::NoMove));
    let new = Computer::empty(&relays).await;
    new.app.prepare_arrival().await.unwrap();
    let code = new.app.move_code().await.unwrap();
    let keys = fs::read_to_string(profile_folder(&new).join("arriving").join("id")).unwrap();
    new.storage.refuse(&keys);
    old.app.start_move(&code.text).await.unwrap();
    until("the problem", async || {
        new.app.arrival().unwrap().problem == Some(MoveProblemDto::Storage)
    })
    .await;
    new.app.stop().await;

    old.app.take_back().await.unwrap();
    assert_eq!(old.app.status(), Status::Ready { locked: false });
    assert_eq!(old.app.outgoing_move(), Ok(None));
    old.say(&bob_id, "Я снова здесь").await;
    until("the message", async || {
        old.app.retry_now().await.unwrap();
        bob.texts(&id).await == ["Я снова здесь"]
    })
    .await;
}

/// The app can be ended while it deletes.
#[tokio::test(flavor = "multi_thread")]
async fn an_interrupted_erasure_is_finished_and_no_key_is_used_again() {
    let mut owner = Computer::new("Ира", &Relays::None).await;
    let id = owner.id().await;
    owner.app.stop().await;
    let folder = profile_folder(&owner);
    let keys = fs::read_to_string(folder.join("id")).unwrap();
    fs::write(folder.join("erasing"), keys).unwrap();
    fs::remove_file(folder.join("messages.db")).unwrap();
    owner.start_again().await;
    assert_eq!(owner.app.status(), Status::New);
    assert_eq!((contents(&owner).len(), entries(&owner)), (0, 0));
    owner.app.create_profile("Ира".into()).await.unwrap();
    assert_ne!(owner.id().await, id);
}

/// What has arrived so far is not readable for others on this computer, and the
/// profile key is not there.
#[tokio::test(flavor = "multi_thread")]
async fn an_unfinished_arrival_holds_no_profile_key() {
    let (relays, _server) = relay().await;
    let (old, bob) = tokio::join!(Computer::new("Ира", &relays), Computer::new("Боб", &relays));
    let (_, bob_id) = introduce(&old, &bob).await;
    old.say(&bob_id, "совершенно секретно").await;
    let new = Computer::empty(&relays).await;
    new.app.prepare_arrival().await.unwrap();
    let code = new.app.move_code().await.unwrap();
    let keys = fs::read_to_string(profile_folder(&new).join("arriving").join("id")).unwrap();
    new.storage.refuse(&keys);
    old.app.start_move(&code.text).await.unwrap();
    until("the problem", async || {
        new.app.arrival().unwrap().problem == Some(MoveProblemDto::Storage)
    })
    .await;
    new.app.stop().await;

    let stored = old.storage.entries.lock().unwrap().values().next().cloned();
    let secret: [u8; 32] = stored.unwrap()[1..33].try_into().unwrap();
    let owner = ProfileKey::from_secret_bytes(&secret).public();
    assert_eq!(owner.to_string(), old.id().await);
    let holds = |content: &[u8], part: &[u8]| content.windows(part.len()).any(|w| w == part);
    let entries = new.storage.entries.lock().unwrap().clone();
    assert!(entries.values().all(|entry| !holds(entry, &secret)));
    let arriving = profile_folder(&new).join("arriving");
    let mut folders = vec![arriving.clone()];
    let mut files = 0;
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
                continue;
            }
            let content = fs::read(&path).unwrap();
            files += 1;
            assert!(!holds(&content, &secret), "{}", path.display());
            assert!(!holds(&content, "совершенно".as_bytes()));
        }
    }
    assert!(files > 2);
    // Both databases need the key that only the key storage has.
    let wrong = DatabaseKey::from_bytes(&[0; 32]);
    let opened = Store::open(&arriving.join("messages.db"), &wrong, owner);
    assert!(opened.is_err());
}
