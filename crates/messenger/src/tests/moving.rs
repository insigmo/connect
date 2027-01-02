//! A profile on its way to a new phone, with every accident that can happen.

use std::{fs, sync::Arc, time::Duration};

use connect_core::content_store::ContentHash;
use connect_net::RelayUrl;
use connect_store::{FileState, Store};
use tempfile::TempDir;
use tokio::{task::JoinHandle, time::timeout};

use super::{
    LIMIT, Phone, alice_and_bob, befriend, database_key, device_key, launch, network, relay, until,
};
use crate::{
    Arrival, ArrivalConfig, ArrivalPhase, Arrived, CallSupport, Destination, Draft, Error, Event,
    MoveCode, MovePhase, MoveProblem, moving::Step,
};

const LIFETIME: Duration = Duration::from_mins(10);
/// The number of the new phone.
const NEW: u8 = 30;

/// A phone without a profile.
pub(super) struct Empty {
    device: u8,
    relay: RelayUrl,
    dir: TempDir,
    arrival: Arc<Arrival>,
    receiving: JoinHandle<Result<Arrived, Error>>,
}

async fn open(device: u8, relay: &RelayUrl, dir: &TempDir) -> Arc<Arrival> {
    let config = ArrivalConfig {
        device_key: device_key(device, relay),
        network: network(relay),
        collected: dir.path().join("collected"),
        destination: Destination {
            database: dir.path().join("db"),
            database_key: database_key(),
            files: dir.path().join("files"),
        },
    };
    let arrival = Arc::new(Arrival::open(config).await.unwrap());
    assert!(arrival.wait_for_relay(LIMIT).await);
    arrival
}

fn receive(arrival: &Arc<Arrival>) -> JoinHandle<Result<Arrived, Error>> {
    let arrival = arrival.clone();
    tokio::spawn(async move { arrival.receive().await })
}

impl Empty {
    pub(super) async fn new(device: u8, relay: &RelayUrl) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let arrival = open(device, relay, &dir).await;
        let receiving = receive(&arrival);
        Self {
            device,
            relay: relay.clone(),
            dir,
            arrival,
            receiving,
        }
    }

    pub(super) fn code(&self) -> MoveCode {
        self.arrival.new_code(LIFETIME).unwrap()
    }

    /// Ends the app without a warning.
    async fn crash(&mut self) {
        // It may have ended already, by itself or by an earlier crash.
        if !self.receiving.is_finished() {
            self.receiving.abort();
            let _ = (&mut self.receiving).await;
        }
        self.arrival.close().await;
    }

    async fn restart(&mut self) {
        self.crash().await;
        self.arrival = open(self.device, &self.relay, &self.dir).await;
        self.receiving = receive(&self.arrival);
    }

    pub(super) async fn arrived(&mut self) -> Arrived {
        let arrived = timeout(LIMIT, &mut self.receiving).await;
        arrived.expect("the profile never came").unwrap().unwrap()
    }

    fn phase(&self) -> ArrivalPhase {
        self.arrival.state().borrow().phase
    }

    /// Opens the profile after the old phone has let go of it.
    pub(super) async fn take_over(self, arrived: Arrived, confirm: bool) -> Phone {
        let Arrived {
            profile,
            record,
            store,
            conn,
            ..
        } = arrived;
        let (seed, name) = (1, "Alice");
        assert_eq!(profile.public(), super::profile_key(seed).public());
        assert_eq!(
            record.node(),
            device_key(self.device, &self.relay).node_id()
        );
        drop(store);
        if confirm {
            timeout(LIMIT, conn.confirm(&record)).await.unwrap();
        } else {
            drop(conn);
        }
        self.arrival.close().await;
        let (device, generation) = (self.device, record.generation());
        let calls = Some(CallSupport::default());
        let parts = (seed, device, generation, name);
        let (messenger, events) = launch(parts, calls.clone(), None, &self.relay, &self.dir).await;
        Phone {
            seed,
            device,
            generation,
            name,
            calls,
            beacon: None,
            relay: self.relay,
            dir: self.dir,
            messenger,
            events,
        }
    }
}

fn phase(phone: &Phone) -> Option<MovePhase> {
    phone.messenger.outgoing_move().map(|state| state.phase)
}

fn problem(phone: &Phone) -> Option<MoveProblem> {
    phone.messenger.outgoing_move()?.problem
}

fn stop_at(phone: &Phone, step: Step) {
    phone.messenger.context.moves.checkpoint.stop_at(step);
}

async fn until_reached(phone: &Phone, step: Step) {
    let reached = phone.messenger.context.moves.checkpoint.reached(step);
    let reached = timeout(LIMIT, reached).await;
    assert!(
        reached.is_ok(),
        "{step:?} on the old phone was never reached"
    );
}

async fn until_locked(phone: &Phone) {
    until("the old phone to lock", async || {
        phone.messenger.is_locked()
    })
    .await;
}

/// A picture that needs several frames.
fn photo() -> Vec<u8> {
    let numbers = 0..1_500_000_u32;
    numbers
        .map(|n| n.wrapping_mul(97).to_le_bytes()[1])
        .collect()
}

async fn stored(phone: &Phone, hash: ContentHash) -> Vec<u8> {
    fs::read(phone.messenger.file_path(hash).await.unwrap()).unwrap()
}

/// Alice, who has sent Bob a photo and a text, and Bob, who is away by now. One more
/// message waits for him.
async fn busy_alice(relay: &RelayUrl) -> (Phone, Phone) {
    let (alice, bob) = alice_and_bob(relay).await;
    alice.send_file(bob.id(), &photo()).await;
    bob.until_file(alice.id(), FileState::Available).await;
    bob.say(alice.id(), "What a photo").await;
    until("the answer", async || {
        alice.texts(bob.id()).await.len() == 2
    })
    .await;
    bob.stop().await;
    alice.say(bob.id(), "Still on its way").await;
    (alice, bob)
}

/// Checks that nothing of [`busy_alice`] is missing on the new phone.
async fn assert_complete(new: &Phone, bob: &Phone) {
    let conversation = new.conversation(bob.id()).await;
    let texts: Vec<_> = conversation.iter().map(|m| &m.content.text).collect();
    assert_eq!(texts, ["", "What a photo", "Still on its way"]);
    let hash = conversation[0].content.attachments[0].hash;
    let is_same = stored(new, hash).await == photo();
    assert!(is_same);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_profile_moves_and_everyone_learns_about_it() {
    let (relay, _server) = relay().await;
    let (mut alice, mut bob) = busy_alice(&relay).await;
    let carol = Phone::new(3, "Carol", &relay).await;
    befriend(&alice, &carol).await;
    alice.say(carol.id(), "Hello").await;
    until("the message", async || {
        carol.texts(alice.id()).await.len() == 1
    })
    .await;

    let mut empty = Empty::new(NEW, &relay).await;
    let from = empty.arrival.state().borrow().from.clone();
    assert_eq!((from, empty.phase()), (None, ArrivalPhase::Waiting));
    assert_eq!(phase(&alice), None);
    alice.messenger.start_move(&empty.code()).await.unwrap();
    let arrived = empty.arrived().await;
    let from = empty.arrival.state().borrow().from.clone();
    assert_eq!(from, Some((alice.id(), "Alice".into())));
    assert_eq!(arrived.lost_files, 0);
    // The number of the design: one more, not a time as after a backup.
    assert_eq!(arrived.record.generation(), alice.generation + 1);

    let new = empty.take_over(arrived, true).await;
    alice.until_event(|event| *event == Event::Locked).await;
    assert!(alice.messenger.is_locked() && !new.messenger.is_locked());
    assert_complete(&new, &bob).await;
    // The old phone can still be read, also after a restart, and nothing else.
    alice.restart().await;
    assert!(alice.messenger.is_locked());
    assert_eq!(alice.texts(bob.id()).await.len(), 3);
    let refused = alice.messenger.send(bob.id(), Draft::text("x")).await;
    assert!(matches!(refused, Err(Error::Locked)));

    // Carol is there and learns it although nothing waits for her.
    let moved = alice.id();
    let knows = async |phone: &Phone| {
        let known = phone.messenger.read(move |store| store.contact(&moved));
        known.await.unwrap().unwrap().device.node() == new.record().node()
    };
    until("Carol to know", async || knows(&carol).await).await;
    carol.say(new.id(), "Nice phone").await;
    until("the message on the new phone", async || {
        new.texts(carol.id()).await == ["Hello", "Nice phone"]
    })
    .await;

    // Bob was away. What waited for him was on the old phone.
    assert!(!new.messenger.is_online(&bob.id()));
    bob.start().await;
    until("Bob to know", async || {
        new.messenger.retry_now().await.unwrap();
        knows(&bob).await && bob.texts(new.id()).await.len() == 3
    })
    .await;
}

/// Contacts who only listen have nothing in any queue.
#[tokio::test(flavor = "multi_thread")]
async fn a_contact_who_was_away_is_told_without_a_message() {
    let (relay, _server) = relay().await;
    let (alice, mut bob) = alice_and_bob(&relay).await;
    bob.stop().await;
    let mut empty = Empty::new(NEW, &relay).await;
    alice.messenger.start_move(&empty.code()).await.unwrap();
    let arrived = empty.arrived().await;
    let mut new = empty.take_over(arrived, true).await;
    let bob_id = bob.id();
    let is_due = async |phone: &Phone| {
        let due = |store: &Store| store.next_attempts(0);
        let due = phone.messenger.read(due).await.unwrap();
        due.iter().any(|(contact, _)| *contact == bob_id)
    };
    assert!(is_due(&new).await);
    // It is not forgotten when the app starts again.
    new.restart().await;
    assert!(is_due(&new).await);

    bob.start().await;
    until("Bob to know the new phone", async || {
        new.messenger.retry_now().await.unwrap();
        let moved = new.id();
        let known = bob.messenger.read(move |store| store.contact(&moved));
        known.await.unwrap().unwrap().device.node() == new.record().node()
    })
    .await;
    until("the end of the attempts", async || !is_due(&new).await).await;
    bob.say(new.id(), "Hello").await;
    until("the message", async || new.texts(bob_id).await == ["Hello"]).await;
}

/// The old phone fails at each of its steps.
#[tokio::test(flavor = "multi_thread")]
async fn a_move_survives_a_crash_of_the_old_phone() {
    let steps = [
        (Step::Welcomed, false),
        (Step::PartSent, false),
        (Step::Paused, false),
        (Step::Finished, false),
        (Step::Released, true),
        (Step::KeySent, true),
    ];
    for (step, is_released) in steps {
        let (relay, _server) = relay().await;
        let (mut alice, bob) = busy_alice(&relay).await;
        let mut empty = Empty::new(NEW, &relay).await;
        stop_at(&alice, step);
        alice.messenger.start_move(&empty.code()).await.unwrap();
        until_reached(&alice, step).await;
        alice.restart().await;

        let wrote = alice.messenger.send(bob.id(), Draft::text("x")).await;
        if is_released {
            // The new phone may act already, so this one must not.
            assert!(matches!(wrote, Err(Error::Moving)), "{step:?}: {wrote:?}");
            let cancelled = alice.messenger.cancel_move().await;
            assert!(matches!(cancelled, Err(Error::Moving | Error::Locked)));
        }
        // It goes on by itself, whether or not the new phone has the key already.
        let arrived = empty.arrived().await;
        assert_eq!(arrived.lost_files, 0, "{step:?}");
        let new = empty.take_over(arrived, true).await;
        until_locked(&alice).await;
        let texts = new.texts(bob.id()).await;
        // Whatever was accepted on the old phone is on the new one.
        assert_eq!(texts.len(), if wrote.is_ok() { 4 } else { 3 }, "{step:?}");
        assert_eq!(texts, alice.texts(bob.id()).await, "{step:?}");
    }
}

/// The new phone fails at each of its steps.
#[tokio::test(flavor = "multi_thread")]
async fn a_move_survives_a_crash_of_the_new_phone() {
    for step in [
        Step::Welcomed,
        Step::PartStored,
        Step::Collected,
        Step::Assembled,
        Step::KeyReceived,
    ] {
        let (relay, _server) = relay().await;
        let (alice, bob) = busy_alice(&relay).await;
        let mut empty = Empty::new(NEW, &relay).await;
        empty.arrival.checkpoint.stop_at(step);
        alice.messenger.start_move(&empty.code()).await.unwrap();
        let reached = timeout(LIMIT, empty.arrival.checkpoint.reached(step)).await;
        assert!(reached.is_ok(), "{step:?} was never reached");
        empty.crash().await;

        // The owner always has one phone that works, or one that finishes the move.
        if step == Step::KeyReceived {
            assert_eq!(phase(&alice), Some(MovePhase::HandingOver));
            let refused = alice.messenger.send(bob.id(), Draft::text("x")).await;
            assert!(matches!(refused, Err(Error::Moving)));
        } else {
            until("the old phone to work", async || {
                let mark = alice.messenger.save_setting("mark", vec![1]).await;
                mark.is_ok()
            })
            .await;
        }

        empty.restart().await;
        // It remembers from whom the profile comes.
        let from = empty.arrival.state().borrow().from.clone();
        assert_eq!(from.unwrap().0, alice.id(), "{step:?}");
        let arrived = empty.arrived().await;
        let new = empty.take_over(arrived, true).await;
        until_locked(&alice).await;
        assert_complete(&new, &bob).await;
    }
}

/// The new phone got everything, but crashed before it could store the key.
#[tokio::test(flavor = "multi_thread")]
async fn a_key_that_was_not_stored_is_sent_again() {
    let (relay, _server) = relay().await;
    let (mut alice, bob) = busy_alice(&relay).await;
    let mut empty = Empty::new(NEW, &relay).await;
    alice.messenger.start_move(&empty.code()).await.unwrap();
    drop(empty.arrived().await);
    empty.restart().await;
    // Both have crashed.
    alice.restart().await;
    let arrived = empty.arrived().await;
    let new = empty.take_over(arrived, true).await;
    until_locked(&alice).await;
    assert_complete(&new, &bob).await;
}

/// The new phone has taken over, but the old one never heard it.
#[tokio::test(flavor = "multi_thread")]
async fn a_lost_confirmation_is_made_up_for() {
    let (relay, _server) = relay().await;
    let (mut alice, bob) = busy_alice(&relay).await;
    let mut empty = Empty::new(NEW, &relay).await;
    alice.messenger.start_move(&empty.code()).await.unwrap();
    let arrived = empty.arrived().await;
    alice.stop().await;
    let new = empty.take_over(arrived, false).await;
    assert!(!new.messenger.is_locked());

    // It does not act before it has asked.
    alice.start().await;
    let refused = alice.messenger.send(bob.id(), Draft::text("x")).await;
    assert!(matches!(refused, Err(Error::Moving | Error::Locked)));
    until_locked(&alice).await;
    assert!(!new.messenger.is_locked());
    assert_complete(&new, &bob).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn messages_during_the_last_steps_are_not_lost() {
    let (relay, _server) = relay().await;
    let (alice, bob) = alice_and_bob(&relay).await;
    alice.say(bob.id(), "Before").await;
    until("the message", async || {
        bob.texts(alice.id()).await.len() == 1
    })
    .await;
    let mut empty = Empty::new(NEW, &relay).await;
    stop_at(&alice, Step::Paused);
    alice.messenger.start_move(&empty.code()).await.unwrap();
    until_reached(&alice, Step::Paused).await;

    // The old phone has left everyone and takes nothing any more.
    until("the end of the connection", async || {
        !bob.messenger.is_online(&alice.id())
    })
    .await;
    let refused = alice.messenger.send(bob.id(), Draft::text("x")).await;
    assert!(matches!(refused, Err(Error::Moving)));
    bob.say(alice.id(), "During").await;
    alice.messenger.context.moves.checkpoint.go_on();

    let arrived = empty.arrived().await;
    let new = empty.take_over(arrived, true).await;
    until("the message on the new phone", async || {
        new.texts(bob.id()).await == ["Before", "During"]
    })
    .await;
    assert_eq!(alice.texts(bob.id()).await, ["Before"]);
}

/// While the large part is copied, the old phone is a phone like any other.
#[tokio::test(flavor = "multi_thread")]
async fn the_old_phone_works_while_it_copies() {
    let (relay, _server) = relay().await;
    let (alice, mut bob) = busy_alice(&relay).await;
    bob.start().await;
    let mut empty = Empty::new(NEW, &relay).await;
    stop_at(&alice, Step::PartSent);
    alice.messenger.start_move(&empty.code()).await.unwrap();
    until_reached(&alice, Step::PartSent).await;
    assert_eq!(phase(&alice), Some(MovePhase::Copying));

    alice.say(bob.id(), "Moving house").await;
    bob.say(alice.id(), "Good luck").await;
    until("both messages", async || {
        bob.texts(alice.id()).await.len() == 5 && alice.texts(bob.id()).await.len() == 5
    })
    .await;
    alice.messenger.context.moves.checkpoint.go_on();
    let arrived = empty.arrived().await;
    let new = empty.take_over(arrived, true).await;
    assert_eq!(new.texts(bob.id()).await, alice.texts(bob.id()).await);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_goes_on_where_it_stopped() {
    let (relay, _server) = relay().await;
    let (alice, bob) = busy_alice(&relay).await;
    let mut empty = Empty::new(NEW, &relay).await;
    empty.arrival.checkpoint.stop_at(Step::PartStored);
    alice.messenger.start_move(&empty.code()).await.unwrap();
    let reached = empty.arrival.checkpoint.reached(Step::PartStored);
    timeout(LIMIT, reached).await.unwrap();
    empty.crash().await;
    let incoming = empty.dir.path().join("collected").join("incoming");
    let part = fs::read_dir(&incoming).unwrap().next().unwrap().unwrap();
    let len = part.metadata().unwrap().len();
    assert!(len > 0 && len < photo().len() as u64);

    // Its beginning is not asked for again. It is damaged here, which shows that it
    // was used, and at the end the whole file is right all the same.
    let mut content = fs::read(part.path()).unwrap();
    content[0] ^= 1;
    fs::write(part.path(), content).unwrap();
    empty.arrival = open(NEW, &relay, &empty.dir).await;
    let mut state = empty.arrival.state();
    empty.receiving = receive(&empty.arrival);
    let first = state.wait_for(|state| state.progress.total > 0).await;
    let first = first.unwrap().progress;
    assert!(first.done >= len, "{first:?}");
    let arrived = empty.arrived().await;
    assert_eq!(arrived.lost_files, 0);
    let new = empty.take_over(arrived, true).await;
    assert_complete(&new, &bob).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_that_the_old_phone_cannot_read_does_not_stop_the_move() {
    let (relay, _server) = relay().await;
    let (alice, bob) = busy_alice(&relay).await;
    let hash = alice.conversation(bob.id()).await[0].content.attachments[0].hash;
    let mut content = photo();
    content[1000] ^= 1;
    fs::write(alice.object(&hash), content).unwrap();
    let mut empty = Empty::new(NEW, &relay).await;
    alice.messenger.start_move(&empty.code()).await.unwrap();
    let arrived = empty.arrived().await;
    assert_eq!(arrived.lost_files, 1);
    let new = empty.take_over(arrived, true).await;
    let messages = new.conversation(bob.id()).await;
    assert_eq!(messages.len(), 3);
    assert_eq!(messages[0].file_states, [FileState::Failed]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wrong_or_old_code_moves_nothing() {
    let (relay, _server) = relay().await;
    let (alice, bob) = alice_and_bob(&relay).await;
    let mut empty = Empty::new(NEW, &relay).await;
    let expired = empty.arrival.new_code(Duration::ZERO).unwrap();
    let replaced = empty.code();
    let valid = empty.code();
    for bad in [expired, replaced] {
        alice.messenger.start_move(&bad).await.unwrap();
        until("the refusal", async || {
            phase(&alice) == Some(MovePhase::Failed)
        })
        .await;
        assert_eq!(problem(&alice), Some(MoveProblem::CodeRefused));
        alice.say(bob.id(), "Still here").await;
        let from = empty.arrival.state().borrow().from.clone();
        assert_eq!(from, None);
    }

    // A code of an earlier start is not valid either.
    empty.restart().await;
    alice.messenger.start_move(&valid).await.unwrap();
    until("the refusal", async || {
        problem(&alice) == Some(MoveProblem::CodeRefused)
    })
    .await;
    alice.messenger.start_move(&empty.code()).await.unwrap();
    let arrived = empty.arrived().await;
    drop(empty.take_over(arrived, true).await);
    until_locked(&alice).await;
}

/// The refusal of the first code must not end the move that the second one begins.
#[tokio::test(flavor = "multi_thread")]
async fn a_new_code_counts_although_the_old_one_is_just_refused() {
    let (relay, _server) = relay().await;
    let (alice, _bob) = alice_and_bob(&relay).await;
    let mut empty = Empty::new(NEW, &relay).await;
    let expired = empty.arrival.new_code(Duration::ZERO).unwrap();
    stop_at(&alice, Step::Stopped);
    alice.messenger.start_move(&expired).await.unwrap();
    until_reached(&alice, Step::Stopped).await;
    alice.messenger.start_move(&empty.code()).await.unwrap();
    alice.messenger.context.moves.checkpoint.go_on();
    let arrived = empty.arrived().await;
    drop(empty.take_over(arrived, true).await);
    until_locked(&alice).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_first_device_can_use_a_code() {
    let (relay, _server) = relay().await;
    let (alice, bob) = alice_and_bob(&relay).await;
    let mut empty = Empty::new(NEW, &relay).await;
    let code = empty.code();
    stop_at(&alice, Step::Welcomed);
    alice.messenger.start_move(&code).await.unwrap();
    until_reached(&alice, Step::Welcomed).await;

    // Somebody has photographed the code and wants to pass on another profile.
    bob.messenger.start_move(&code).await.unwrap();
    until("the refusal", async || {
        phase(&bob) == Some(MovePhase::Failed)
    })
    .await;
    assert_eq!(problem(&bob), Some(MoveProblem::CodeRefused));
    // A new code of a device that expects somebody else does not help either.
    bob.messenger.start_move(&empty.code()).await.unwrap();
    until("the second refusal", async || {
        phase(&bob) == Some(MovePhase::Failed)
    })
    .await;
    assert!(!bob.messenger.is_locked());

    alice.messenger.context.moves.checkpoint.go_on();
    let arrived = empty.arrived().await;
    let new = empty.take_over(arrived, true).await;
    assert_eq!(new.id(), alice.id());
    until_locked(&alice).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cancelled_move_changes_nothing() {
    let (relay, _server) = relay().await;
    let (mut alice, bob) = alice_and_bob(&relay).await;
    for step in [Step::Welcomed, Step::Paused, Step::Finished] {
        let empty = Empty::new(NEW, &relay).await;
        stop_at(&alice, step);
        alice.messenger.start_move(&empty.code()).await.unwrap();
        until_reached(&alice, step).await;
        alice.messenger.cancel_move().await.unwrap();
        assert_eq!(phase(&alice), None);
        let text = format!("{step:?}");
        until("the phone to work again", async || {
            let sent = alice.messenger.send(bob.id(), Draft::text(&text)).await;
            sent.is_ok()
        })
        .await;
        until("the message", async || {
            bob.texts(alice.id()).await.last() == Some(&text)
        })
        .await;
        assert!(!empty.receiving.is_finished());
        alice.restart().await;
        assert_eq!(phase(&alice), None);
        assert!(alice.messenger.take_back("record").await.is_err());
    }
}

/// The new phone falls into the water at the worst moment.
#[tokio::test(flavor = "multi_thread")]
async fn the_owner_can_take_the_profile_back() {
    const RECORD: &str = "record";
    let (relay, _server) = relay().await;
    let (mut alice, mut bob) = busy_alice(&relay).await;
    let mut empty = Empty::new(NEW, &relay).await;
    alice.messenger.start_move(&empty.code()).await.unwrap();
    let arrived = empty.arrived().await;
    let given = arrived.record.clone();
    drop(arrived);
    empty.crash().await;
    alice.restart().await;
    until("the problem", async || problem(&alice).is_some()).await;
    assert_eq!(phase(&alice), Some(MovePhase::HandingOver));

    // Another phone cannot get it as long as this one may have it.
    let other = Empty::new(NEW + 1, &relay).await;
    let refused = alice.messenger.start_move(&other.code()).await;
    assert!(matches!(refused, Err(Error::Moving)));

    let record = alice.messenger.take_back(RECORD).await.unwrap();
    assert_eq!(record.node(), alice.record().node());
    // Newer than what the lost phone may have signed.
    assert!(record.generation() > given.generation());
    let read = |store: &Store| store.setting(RECORD);
    let saved = alice.messenger.read(read).await.unwrap();
    assert_eq!(saved, Some(record.encode()));
    // Until the messenger starts with the new record, it does nothing.
    let refused = alice.messenger.send(bob.id(), Draft::text("x")).await;
    assert!(matches!(refused, Err(Error::Moving)));

    alice.stop().await;
    alice.generation = record.generation();
    alice.start().await;
    assert_eq!(phase(&alice), None);
    alice.say(bob.id(), "Back again").await;
    bob.start().await;
    until("the messages", async || {
        alice.messenger.retry_now().await.unwrap();
        bob.texts(alice.id()).await.len() == 4
    })
    .await;
    // The next move works as the first one did.
    let mut other = other;
    alice.messenger.start_move(&other.code()).await.unwrap();
    let arrived = other.arrived().await;
    assert_eq!(arrived.record.generation(), record.generation() + 1);
}
