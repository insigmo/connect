//! Calls between two messengers, and with peers that do not follow the rules.

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use connect_call::{Call, synthetic};
use connect_net::{Connection, PathKind};
use connect_store::{
    CallOutcome::{self, Cancelled, Declined, Unanswered},
    CallRecord, OpenCall,
};
use tokio::time::{sleep, timeout};

use super::{
    LIMIT, Phone, Rogue, alice_and_bob, befriend, hear_acknowledgement, profile_key, relay, tell,
    tell_event, text_event, until, until_closed,
};
use crate::{
    CallEnd, CallId, CallPhase, CallState, CallSupport, Error, Event, VideoCodec,
    context::now,
    protocol::{Accept, End, Hello, Message, Offer, Signal, Sources, WireId, reason},
};

impl Phone {
    /// Waits for a state of the call.
    async fn until_call(&mut self, wanted: impl Fn(&CallState) -> bool) -> CallState {
        let event = self
            .until_event(|event| matches!(event, Event::Call(call) if wanted(call)))
            .await;
        let Event::Call(call) = event else {
            unreachable!("only calls are wanted");
        };
        call
    }

    async fn until_phase(&mut self, phase: CallPhase) -> CallState {
        self.until_call(|call| call.phase == phase).await
    }

    async fn until_ended(&mut self) -> CallEnd {
        let is_over = |call: &CallState| matches!(call.phase, CallPhase::Ended(_));
        match self.until_call(is_over).await.phase {
            CallPhase::Ended(end) => end,
            _ => unreachable!("it is over"),
        }
    }

    /// The calls with a contact: who called, and what is kept about them.
    async fn calls(&self, with: &Phone) -> Vec<(bool, CallRecord)> {
        self.calls_with(with.id()).await
    }

    async fn calls_with(&self, with: connect_core::identity::ProfileId) -> Vec<(bool, CallRecord)> {
        let own = self.id();
        let all = self.conversation(with).await.into_iter();
        all.filter_map(|m| m.call.map(|call| (m.reference.author == own, call)))
            .collect()
    }

    async fn outcomes(&self, with: &Phone) -> Vec<(bool, CallOutcome)> {
        let calls = self.calls(with).await.into_iter();
        calls.map(|(mine, call)| (mine, call.outcome)).collect()
    }

    /// History is written after the event.
    async fn until_outcomes(&self, with: &Phone, expected: &[(bool, CallOutcome)]) {
        until("the history", async || {
            self.outcomes(with).await == expected
        })
        .await;
    }

    fn media(&self, id: CallId) -> Arc<Call> {
        self.messenger.call_media(id).expect("the call is active")
    }
}

/// Alice and Bob with a connection between them.
async fn connected() -> (Phone, Phone, iroh_relay::server::Server) {
    let (relay, server) = relay().await;
    let (alice, bob) = alice_and_bob(&relay).await;
    alice.messenger.context.greet([bob.id()]);
    meet(&alice, &bob).await;
    (alice, bob, server)
}

/// Waits until both use the same connection.
async fn meet(one: &Phone, other: &Phone) {
    until("one connection", async || {
        one.messenger.is_online(&other.id())
            && other.messenger.is_online(&one.id())
            && one.messenger.context.peers.count(&other.id()) == 1
            && other.messenger.context.peers.count(&one.id()) == 1
    })
    .await;
}

/// `one` calls `other`, who answers. Returns the ids on both sides.
async fn talk(one: &mut Phone, other: &mut Phone, video: bool) -> (CallId, CallId) {
    let id = one.messenger.start_call(other.id(), video).await.unwrap();
    let incoming = other.until_phase(CallPhase::Incoming).await;
    other.messenger.accept_call(incoming.id, video).unwrap();
    one.until_phase(CallPhase::Active).await;
    other.until_phase(CallPhase::Active).await;
    (id, incoming.id)
}

/// Lets imitated devices serve both sides until the calls end.
fn serve(calls: [Arc<Call>; 2]) -> [tokio::task::JoinHandle<synthetic::Recording>; 2] {
    let start = Instant::now();
    calls.map(|call| tokio::task::spawn_blocking(move || synthetic::run(&call, start, LIMIT)))
}

const SHORT: Duration = Duration::from_millis(800);

fn ringing_for(ring_time: Duration) -> CallSupport {
    CallSupport {
        ring_time,
        ..CallSupport::default()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_video_call_from_ringing_to_the_history() {
    let (mut alice, mut bob, _server) = connected().await;
    let id = alice.messenger.start_call(bob.id(), true).await.unwrap();
    let ringing = alice.until_phase(CallPhase::Ringing).await;
    assert!(ringing.id == id && ringing.outgoing && ringing.video && ringing.own.camera);
    let incoming = bob.until_phase(CallPhase::Incoming).await;
    assert!(!incoming.outgoing && incoming.video && incoming.peer.camera);
    assert_eq!(incoming.contact, alice.id());
    assert!(bob.messenger.call_media(incoming.id).is_none(), "not yet");

    bob.messenger.accept_call(incoming.id, true).unwrap();
    // A second press does nothing.
    bob.messenger.accept_call(incoming.id, true).unwrap();
    for (phone, id) in [(&mut alice, id), (&mut bob, incoming.id)] {
        let active = phone.until_phase(CallPhase::Active).await;
        assert_eq!((active.id, active.codec), (id, Some(VideoCodec::H265)));
        assert!(active.own.camera && active.peer.camera && active.answered_at.is_some());
        let path = || phone.messenger.current_call().and_then(|call| call.path);
        until("a direct path", async || path() == Some(PathKind::Direct)).await;
    }

    let calls = [alice.media(id), bob.media(incoming.id)];
    let devices = serve(calls.clone());
    until("sound and pictures on both sides", async || {
        calls.iter().all(|call| {
            let stats = call.stats();
            stats.audio_played > 50 && stats.video_shown > 10
        })
    })
    .await;

    alice.messenger.set_call_muted(id, true).unwrap();
    bob.until_call(|call| call.peer.muted && call.peer.camera)
        .await;
    alice.messenger.set_call_camera(id, false).unwrap();
    bob.until_call(|call| call.peer.muted && !call.peer.camera)
        .await;
    bob.messenger.set_call_camera(incoming.id, false).unwrap();
    alice
        .until_call(|call| !call.peer.camera && !call.peer.muted)
        .await;

    // The other side learns of a recording, and of its end.
    alice.messenger.set_call_recording(id, true).unwrap();
    let own = alice.until_call(|call| call.recording.own).await;
    assert!(own.recording.possible && !own.recording.peer);
    let told = bob.until_call(|call| call.recording.peer).await;
    assert!(!told.recording.own);
    alice.messenger.set_call_recording(id, false).unwrap();
    bob.until_call(|call| !call.recording.peer).await;

    bob.messenger.end_call(incoming.id).unwrap();
    assert_eq!(bob.until_ended().await, CallEnd::HungUp);
    assert_eq!(alice.until_ended().await, CallEnd::HungUpByPeer);
    for device in devices {
        assert_eq!(device.await.unwrap().damaged, 0);
    }
    assert!(alice.messenger.current_call().is_none());
    assert!(alice.messenger.call_media(id).is_none());
    for refused in [
        alice.messenger.end_call(id),
        alice.messenger.accept_call(id, true),
        alice.messenger.set_call_muted(id, true),
    ] {
        assert!(matches!(refused, Err(Error::UnknownCall)));
    }

    alice
        .until_outcomes(&bob, &[(true, CallOutcome::Answered)])
        .await;
    bob.until_outcomes(&alice, &[(false, CallOutcome::Answered)])
        .await;
    let (_, record) = alice.calls(&bob).await[0];
    assert!(record.video && record.duration.is_some());

    // The connection and everything else goes on, and so does the next call.
    alice.say(bob.id(), "good to see you").await;
    until("the message", async || {
        bob.texts(alice.id())
            .await
            .contains(&"good to see you".into())
    })
    .await;
    let (_, id) = talk(&mut bob, &mut alice, false).await;
    let state = alice.messenger.current_call().unwrap();
    assert!(!state.video && !state.own.camera);
    alice.messenger.end_call(id).unwrap();
    assert_eq!(bob.until_ended().await, CallEnd::HungUpByPeer);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_without_an_answer_ends_in_every_way() {
    let (mut alice, mut bob, _server) = connected().await;

    // Declined.
    alice.messenger.start_call(bob.id(), false).await.unwrap();
    let incoming = bob.until_phase(CallPhase::Incoming).await;
    bob.messenger.end_call(incoming.id).unwrap();
    assert_eq!(alice.until_ended().await, CallEnd::DeclinedByPeer);
    assert_eq!(bob.until_ended().await, CallEnd::Declined);

    // Cancelled by the caller.
    let id = alice.messenger.start_call(bob.id(), false).await.unwrap();
    bob.until_phase(CallPhase::Incoming).await;
    alice.messenger.end_call(id).unwrap();
    assert_eq!(alice.until_ended().await, CallEnd::Cancelled);
    assert_eq!(bob.until_ended().await, CallEnd::Missed);

    // Cancelled before the other side could even notice.
    let id = alice.messenger.start_call(bob.id(), false).await.unwrap();
    alice.messenger.end_call(id).unwrap();
    assert_eq!(alice.until_ended().await, CallEnd::Cancelled);
    assert_eq!(bob.until_ended().await, CallEnd::Missed);

    // Nobody answers in time.
    alice.calls = Some(ringing_for(SHORT));
    alice.restart().await;
    meet(&alice, &bob).await;
    alice.messenger.start_call(bob.id(), true).await.unwrap();
    bob.until_phase(CallPhase::Incoming).await;
    assert_eq!(alice.until_ended().await, CallEnd::NoAnswer);
    assert_eq!(bob.until_ended().await, CallEnd::Missed);

    let outgoing = [Declined, Cancelled, Cancelled, Unanswered].map(|outcome| (true, outcome));
    alice.until_outcomes(&bob, &outgoing).await;
    let incoming = [Declined, Unanswered, Unanswered, Unanswered].map(|outcome| (false, outcome));
    bob.until_outcomes(&alice, &incoming).await;
    let from = alice.id();
    let unread = bob.messenger.read(move |store| store.unread_count(&from));
    assert_eq!(unread.await.unwrap(), 3, "the missed ones");
}

#[tokio::test(flavor = "multi_thread")]
async fn someone_in_a_call_is_busy() {
    let (mut alice, mut bob, _server) = connected().await;
    let mut carol = Phone::new(3, "Carol", &alice.relay).await;
    befriend(&carol, &bob).await;
    let (_, id) = talk(&mut alice, &mut bob, false).await;

    carol.messenger.start_call(bob.id(), true).await.unwrap();
    assert_eq!(carol.until_ended().await, CallEnd::Busy);
    carol
        .until_outcomes(&bob, &[(true, CallOutcome::Busy)])
        .await;
    bob.until_outcomes(&carol, &[(false, CallOutcome::Busy)])
        .await;
    // Bob's own call was not disturbed, and he cannot begin another one.
    assert_eq!(bob.messenger.current_call().unwrap().id, id);
    let second = bob.messenger.start_call(carol.id(), false).await;
    assert!(matches!(second, Err(Error::InCall)));
    // For the same person it is the same call.
    let same = bob.messenger.start_call(alice.id(), false).await.unwrap();
    assert_eq!(same, id);
}

#[tokio::test(flavor = "multi_thread")]
async fn both_calling_at_once_become_one_call() {
    let (mut alice, mut bob, _server) = connected().await;
    for round in 1..=5 {
        let (one, other) = tokio::join!(
            alice.messenger.start_call(bob.id(), true),
            bob.messenger.start_call(alice.id(), round % 2 == 0),
        );
        let (one, other) = (one.unwrap(), other.unwrap());
        alice.until_phase(CallPhase::Active).await;
        bob.until_phase(CallPhase::Active).await;
        // The interface keeps the id that it knows.
        assert_eq!(alice.messenger.current_call().unwrap().id, one);
        assert_eq!(bob.messenger.current_call().unwrap().id, other);
        // Both mean the same call: the media arrive.
        let calls = [alice.media(one), bob.media(other)];
        let devices = serve(calls.clone());
        until("sound on both sides", async || {
            calls.iter().all(|call| call.stats().audio_played > 20)
        })
        .await;

        alice.messenger.end_call(one).unwrap();
        assert_eq!(alice.until_ended().await, CallEnd::HungUp);
        assert_eq!(bob.until_ended().await, CallEnd::HungUpByPeer);
        for device in devices {
            device.await.unwrap();
        }
        until("one entry for each call", async || {
            alice.calls(&bob).await.len() == round && bob.calls(&alice).await.len() == round
        })
        .await;
    }
    let all = [alice.outcomes(&bob).await, bob.outcomes(&alice).await].concat();
    assert!(
        all.iter()
            .all(|(_, outcome)| *outcome == CallOutcome::Answered)
    );
}

/// The answer goes to a connection that ends at the same moment.
#[tokio::test(flavor = "multi_thread")]
async fn a_lost_answer_is_given_again() {
    let (relay, _server) = relay().await;
    let mut phone = Phone::new(1, "Phone", &relay).await;
    let rogue = Rogue::new(2, &relay).await;
    rogue.befriend(&phone).await;
    let accepted = async |conn: &Connection| {
        loop {
            if let Signal::Accept(accept) = hear_signal(conn).await {
                return accept.number;
            }
        }
    };
    // The offer is repeated before the old connection is gone, and after that.
    for (id, is_early) in [(1, true), (2, false)] {
        let first = rogue.join(&phone).await;
        signal(&first, &Signal::Offer(offer(id, 1))).await;
        let incoming = phone.until_phase(CallPhase::Incoming).await;
        phone.messenger.accept_call(incoming.id, false).unwrap();
        assert_eq!(accepted(&first).await, 1);
        if !is_early {
            first.close();
        }
        let second = rogue.join(&phone).await;
        signal(&second, &Signal::Offer(offer(id, 7))).await;
        if is_early {
            sleep(SHORT).await;
            first.close();
        }
        assert_eq!(accepted(&second).await, 7);
        let state = phone.messenger.current_call().unwrap();
        assert_eq!((state.id, state.phase), (incoming.id, CallPhase::Active));
        until("the new media", async || {
            phone.messenger.call_media(incoming.id).is_some()
        })
        .await;
        signal(&second, &end([id; 16], reason::HUNG_UP)).await;
        assert_eq!(phone.until_ended().await, CallEnd::HungUpByPeer);
        second.close();
        until("the end of the connections", async || {
            phone.messenger.context.peers.count(&rogue.id()) == 0
        })
        .await;
    }
}

/// Both connect when their apps start, and one of the two connections is closed. A
/// call that has begun on it must not end with it.
#[tokio::test(flavor = "multi_thread")]
async fn a_duplicate_connection_does_not_end_a_call() {
    let (relay, _server) = relay().await;
    let phone_id = profile_key(1).public();
    let is_smaller = |seed: &u8| profile_key(*seed).public() < phone_id;
    let smaller = (2..50).find(is_smaller).unwrap();
    let larger = (2..50).find(|seed| !is_smaller(seed)).unwrap();
    let mut phone = Phone::new(1, "Phone", &relay).await;
    for seed in [larger, smaller] {
        let rogue = Rogue::new(seed, &relay).await;
        rogue.befriend(&phone).await;
        let first = rogue.join(&phone).await;
        signal(&first, &Signal::Offer(offer(seed, 1))).await;
        let incoming = phone.until_phase(CallPhase::Incoming).await;
        phone.messenger.accept_call(incoming.id, false).unwrap();
        phone.until_phase(CallPhase::Active).await;

        let second = rogue.join(&phone).await;
        until("the second connection", async || {
            phone.messenger.context.peers.count(&rogue.id()) == 2
        })
        .await;
        sleep(SHORT).await;
        let state = phone.messenger.current_call().unwrap();
        assert_eq!((state.id, state.phase), (incoming.id, CallPhase::Active));
        let event = text_event("on the new one");
        tell_event(&second, &event).await;
        hear_acknowledgement(&second, &event).await;

        phone.messenger.end_call(incoming.id).unwrap();
        phone.until_ended().await;
        // The end is told before the connection goes.
        let is_end = |signal: &Signal| matches!(signal, Signal::End(_));
        while !is_end(&hear_signal(&first).await) {}
        if seed == larger {
            until_closed(&first).await;
        } else {
            first.close();
        }
        second.close();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn devices_agree_on_a_codec_or_do_without_video() {
    let (relay, _server) = relay().await;
    let (mut alice, mut bob) = alice_and_bob(&relay).await;
    let cases = [
        (
            vec![VideoCodec::H265, VideoCodec::H264],
            vec![VideoCodec::H264],
            Some(VideoCodec::H264),
        ),
        (vec![VideoCodec::H265], vec![VideoCodec::H264], None),
        (vec![VideoCodec::H265], vec![], None),
    ];
    for (ours, theirs, agreed) in cases {
        for (phone, codecs) in [(&mut alice, ours), (&mut bob, theirs)] {
            phone.calls = Some(CallSupport {
                codecs,
                ..CallSupport::default()
            });
            phone.restart().await;
        }
        meet(&alice, &bob).await;
        let (id, _) = talk(&mut alice, &mut bob, true).await;
        for phone in [&alice, &bob] {
            let state = phone.messenger.current_call().unwrap();
            assert_eq!(state.codec, agreed);
            assert_eq!(state.own.camera, agreed.is_some());
        }
        // Without a codec the camera cannot be turned on either.
        alice.messenger.set_call_camera(id, true).unwrap();
        let state = alice.messenger.current_call().unwrap();
        assert_eq!(state.own.camera, agreed.is_some());
        alice.messenger.end_call(id).unwrap();
        bob.until_ended().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_without_calls_says_so() {
    let (relay, _server) = relay().await;
    let (mut alice, mut bob) = alice_and_bob(&relay).await;
    bob.calls = None;
    bob.restart().await;
    meet(&alice, &bob).await;
    alice.messenger.start_call(bob.id(), true).await.unwrap();
    assert_eq!(alice.until_ended().await, CallEnd::Unsupported);
    alice
        .until_outcomes(&bob, &[(true, CallOutcome::Failed)])
        .await;
    // Bob learns that somebody tried.
    bob.until_outcomes(&alice, &[(false, CallOutcome::Failed)])
        .await;
    let refused = bob.messenger.start_call(alice.id(), false).await;
    assert!(matches!(refused, Err(Error::NoCalls)));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_older_app_is_not_called() {
    let (relay, _server) = relay().await;
    let mut phone = Phone::new(1, "Phone", &relay).await;
    let old = Rogue::new(2, &relay).await;
    old.befriend(&phone).await;
    let conn = old.connect(&phone).await;
    let hello = Message::Hello(Hello {
        version: 1,
        name: "Old".into(),
        address: old.endpoint.address().to_string(),
    });
    tell(&conn, &hello).await;
    until("the connection", async || {
        phone.messenger.is_online(&old.id())
    })
    .await;
    phone.messenger.start_call(old.id(), true).await.unwrap();
    assert_eq!(phone.until_ended().await, CallEnd::Unsupported);
    // Nothing was sent that it does not know.
    let signal = timeout(Duration::from_millis(300), conn.recv_signal());
    assert!(signal.await.is_err());
    let event = text_event("messages still work");
    tell_event(&conn, &event).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn only_approved_contacts_can_be_called_or_call() {
    let (mut alice, mut bob, _server) = connected().await;
    let stranger = profile_key(9).public();
    let refused = alice.messenger.start_call(stranger, false).await;
    assert!(matches!(refused, Err(Error::Store(_))));

    let (_, id) = talk(&mut alice, &mut bob, false).await;
    // Blocking the caller ends the call at once.
    bob.messenger.block_contact(alice.id()).await.unwrap();
    assert_eq!(bob.until_ended().await, CallEnd::HungUp);
    alice.until_ended().await;
    assert!(bob.messenger.call_media(id).is_none());
    let refused = bob.messenger.start_call(alice.id(), false).await;
    assert!(matches!(refused, Err(Error::Store(_))));

    let id = alice.messenger.start_call(bob.id(), false).await.unwrap();
    sleep(SHORT).await;
    let state = alice.messenger.current_call().unwrap();
    assert_eq!(state.phase, CallPhase::Calling, "it does not ring");
    assert!(bob.messenger.current_call().is_none());
    alice.messenger.end_call(id).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_waits_for_the_connection_or_gives_up() {
    let (relay, _server) = relay().await;
    let (mut alice, mut bob) = alice_and_bob(&relay).await;
    alice.calls = Some(ringing_for(SHORT));
    alice.restart().await;
    bob.stop().await;
    until("the end of the connection", async || {
        !alice.messenger.is_online(&bob.id())
    })
    .await;
    alice.messenger.start_call(bob.id(), false).await.unwrap();
    assert_eq!(alice.until_ended().await, CallEnd::Unreachable);
    alice
        .until_outcomes(&bob, &[(true, CallOutcome::Failed)])
        .await;

    // Bob's app starts while Alice is calling.
    alice.calls = Some(ringing_for(LIMIT));
    alice.restart().await;
    alice.messenger.start_call(bob.id(), false).await.unwrap();
    bob.start().await;
    let incoming = bob.until_phase(CallPhase::Incoming).await;
    bob.messenger.accept_call(incoming.id, false).unwrap();
    alice.until_phase(CallPhase::Active).await;
}

/// The app may be killed at any moment. The other side must neither ring nor talk
/// for ever, and the history has to tell what happened.
#[tokio::test(flavor = "multi_thread")]
async fn a_restart_in_the_middle_does_no_harm() {
    let (mut alice, mut bob, _server) = connected().await;

    // The called app starts again while it rings, and rings again.
    let id = alice.messenger.start_call(bob.id(), false).await.unwrap();
    bob.until_phase(CallPhase::Incoming).await;
    bob.restart().await;
    let incoming = bob.until_phase(CallPhase::Incoming).await;
    bob.messenger.accept_call(incoming.id, false).unwrap();
    let active = alice.until_phase(CallPhase::Active).await;
    assert_eq!(active.id, id);

    // An app is closed during the call.
    alice.stop().await;
    let end = bob.until_ended().await;
    assert!(matches!(
        end,
        CallEnd::HungUpByPeer | CallEnd::ConnectionLost
    ));
    alice.start().await;
    alice
        .until_outcomes(&bob, &[(true, CallOutcome::Answered)])
        .await;
    until("Bob's history", async || {
        bob.outcomes(&alice).await.last() == Some(&(false, CallOutcome::Answered))
    })
    .await;

    // Killed: what was written about the open call is all that is left.
    let contact = bob.id();
    let open = OpenCall {
        contact,
        outgoing: false,
        video: true,
        answered: false,
        started_at: now(),
    };
    alice.write(move |store| store.save_open_call(&open)).await;
    alice.stop().await;
    alice.start().await;
    let last = alice.calls(&bob).await.pop().unwrap();
    assert_eq!((last.0, last.1.outcome), (false, CallOutcome::Unanswered));

    // And both can call again.
    meet(&alice, &bob).await;
    talk(&mut bob, &mut alice, false).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_gives_way_to_a_call_and_still_arrives() {
    let (mut alice, mut bob, _server) = connected().await;
    let (id, theirs) = talk(&mut alice, &mut bob, true).await;
    let calls = [alice.media(id), bob.media(theirs)];
    let devices = serve(calls.clone());
    until("pictures", async || calls[1].stats().video_shown > 10).await;
    let content: Vec<u8> = (0..200_000_u32).map(|n| n.to_le_bytes()[0]).collect();
    alice.send_file(bob.id(), &content).await;
    alice.say(bob.id(), "a text behind the file").await;
    until("the text", async || {
        bob.texts(alice.id())
            .await
            .contains(&"a text behind the file".into())
    })
    .await;
    // Signals do not wait for the file either.
    alice.messenger.set_call_muted(id, true).unwrap();
    bob.until_call(|call| call.peer.muted).await;
    alice.messenger.end_call(id).unwrap();
    bob.until_ended().await;
    for device in devices {
        device.await.unwrap();
    }
    until("the file", async || {
        let all = bob.conversation(alice.id()).await;
        let mut states = all.iter().flat_map(|message| &message.file_states);
        states.any(|state| *state == connect_store::FileState::Available)
    })
    .await;
}

// Peers that speak the protocol by hand.

fn offer(id: u8, number: u16) -> Offer {
    Offer {
        id: [id; 16],
        number,
        video: true,
        codecs: vec![77, 2, 1],
        best_video: 200,
    }
}

async fn signal(conn: &Connection, signal: &Signal) {
    conn.send_signal(&signal.encode()).await.unwrap();
}

async fn hear_signal(conn: &Connection) -> Signal {
    let bytes = timeout(LIMIT, conn.recv_signal()).await.unwrap().unwrap();
    Signal::decode(&bytes).unwrap().expect("a known kind")
}

fn end(id: WireId, reason: u8) -> Signal {
    Signal::End(End { id, reason })
}

#[tokio::test(flavor = "multi_thread")]
async fn stale_and_foreign_signals_have_no_effect() {
    let (relay, _server) = relay().await;
    let mut phone = Phone::new(1, "Phone", &relay).await;
    let (rogue, other) = (Rogue::new(2, &relay).await, Rogue::new(3, &relay).await);
    rogue.befriend(&phone).await;
    other.befriend(&phone).await;
    let conn = rogue.join(&phone).await;
    let foreign = other.join(&phone).await;

    signal(&conn, &Signal::Offer(offer(1, 1))).await;
    assert_eq!(hear_signal(&conn).await, Signal::Ringing([1; 16]));
    let incoming = phone.until_phase(CallPhase::Incoming).await;
    assert!(incoming.video, "one codec is known");
    // The same offer again only rings on.
    signal(&conn, &Signal::Offer(offer(1, 1))).await;
    assert_eq!(hear_signal(&conn).await, Signal::Ringing([1; 16]));

    let accept = |id| {
        Signal::Accept(Accept {
            id,
            number: 1,
            video: true,
            codec: 1,
            best_video: 6,
        })
    };
    let (muted, camera) = (true, true);
    // Somebody else knows the id, and the caller names calls that do not exist or
    // accepts their own.
    for (conn, id) in [(&foreign, [1; 16]), (&conn, [8; 16])] {
        signal(conn, &end(id, reason::CANCELLED)).await;
        signal(conn, &Signal::Ringing(id)).await;
        signal(conn, &Signal::Sources(Sources { id, muted, camera })).await;
        signal(conn, &accept(id)).await;
        assert_eq!(hear_signal(conn).await, end(id, reason::HUNG_UP));
    }
    signal(&conn, &accept([1; 16])).await;
    signal(&conn, &Signal::Ringing([1; 16])).await;
    // An event proves that everything before it was handled: signals and messages
    // are read side by side, so it is a signal here.
    signal(&foreign, &accept([9; 16])).await;
    assert_eq!(hear_signal(&foreign).await, end([9; 16], reason::HUNG_UP));
    let state = phone.messenger.current_call().unwrap();
    assert_eq!((state.id, state.phase), (incoming.id, CallPhase::Incoming));
    assert!(!state.peer.muted);

    phone.messenger.accept_call(incoming.id, true).unwrap();
    let Signal::Accept(accepted) = hear_signal(&conn).await else {
        panic!("the call was accepted");
    };
    assert_eq!(
        (accepted.number, accepted.codec),
        (1, 2),
        "the caller prefers it"
    );
    // Another offer on the same connection does not disturb the call.
    signal(&conn, &Signal::Offer(offer(4, 2))).await;
    let answer = async {
        loop {
            match hear_signal(&conn).await {
                Signal::Sources(_) => {}
                answer => return answer,
            }
        }
    };
    assert_eq!(answer.await, end([4; 16], reason::BUSY));
    signal(&conn, &end([1; 16], 250)).await;
    assert_eq!(phone.until_ended().await, CallEnd::HungUpByPeer);

    // The call of the past does not ring again.
    signal(&conn, &Signal::Offer(offer(1, 3))).await;
    assert_eq!(hear_signal(&conn).await, end([1; 16], reason::HUNG_UP));
    assert!(phone.messenger.current_call().is_none());
    until("one entry", async || {
        phone.calls_with(rogue.id()).await.len() == 1
    })
    .await;
}

/// Whoever accepts something that was not offered gets no call.
#[tokio::test(flavor = "multi_thread")]
async fn a_false_acceptance_ends_the_call() {
    let (relay, _server) = relay().await;
    let mut phone = Phone::new(1, "Phone", &relay).await;
    let rogue = Rogue::new(2, &relay).await;
    rogue.befriend(&phone).await;
    let conn = rogue.join(&phone).await;
    phone.messenger.start_call(rogue.id(), true).await.unwrap();
    let Signal::Offer(offer) = hear_signal(&conn).await else {
        panic!("the phone calls");
    };
    assert_eq!((offer.video, offer.codecs.as_slice()), (true, &[1, 2][..]));
    let accept = Accept {
        id: offer.id,
        number: offer.number,
        video: true,
        codec: 99,
        best_video: 0,
    };
    signal(&conn, &Signal::Accept(accept)).await;
    assert_eq!(hear_signal(&conn).await, end(offer.id, reason::FAILED));
    assert_eq!(phone.until_ended().await, CallEnd::Failed);
}

/// The owner may call after the connection has come into use and before the calls
/// have heard of it. Both send the offer, but only one may do so.
#[tokio::test(flavor = "multi_thread")]
async fn a_connection_gets_the_offer_only_once() {
    let (relay, _server) = relay().await;
    let mut phone = Phone::new(1, "Phone", &relay).await;
    let rogue = Rogue::new(2, &relay).await;
    rogue.befriend(&phone).await;
    let conn = rogue.join(&phone).await;
    let context = phone.messenger.context.clone();
    until("the connection", async || {
        context.peers.current(&rogue.id()).is_some()
    })
    .await;
    let id = phone.messenger.start_call(rogue.id(), true).await.unwrap();
    let Signal::Offer(offer) = hear_signal(&conn).await else {
        panic!("the phone calls");
    };
    let session = context.peers.current(&rogue.id()).unwrap();
    context.call_connected(&session);
    phone.messenger.end_call(id).unwrap();
    assert_eq!(
        hear_signal(&conn).await,
        end(offer.id, reason::CANCELLED),
        "no second offer"
    );
    assert_eq!(phone.until_ended().await, CallEnd::Cancelled);
}

#[tokio::test(flavor = "multi_thread")]
async fn nobody_can_ring_without_end_or_fill_the_history() {
    let (relay, _server) = relay().await;
    let phone = Phone::new(1, "Phone", &relay).await;
    let rogue = Rogue::new(2, &relay).await;
    rogue.befriend(&phone).await;
    let conn = rogue.join(&phone).await;
    let mut refused = 0;
    for id in 1..=40 {
        signal(&conn, &Signal::Offer(offer(id, 1))).await;
        match hear_signal(&conn).await {
            Signal::Ringing(_) => signal(&conn, &end([id; 16], reason::CANCELLED)).await,
            answer => {
                assert_eq!(answer, end([id; 16], reason::BUSY));
                refused += 1;
            }
        }
    }
    assert_eq!(refused, 30);
    assert!(phone.messenger.current_call().is_none());
    until("the history", async || {
        phone.calls_with(rogue.id()).await.len() == 10
    })
    .await;

    // Text still arrives.
    let event = text_event("sorry");
    tell_event(&conn, &event).await;
    hear_acknowledgement(&conn, &event).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_broken_or_endless_stream_of_signals_ends_the_connection() {
    let (relay, _server) = relay().await;
    let phone = Phone::new(1, "Phone", &relay).await;
    let rogue = Rogue::new(2, &relay).await;
    rogue.befriend(&phone).await;
    // An unknown kind is no violation.
    let conn = rogue.join(&phone).await;
    conn.send_signal(&[0x03, 0xff, 1, 2]).await.unwrap();
    signal(&conn, &Signal::Offer(offer(1, 1))).await;
    assert_eq!(hear_signal(&conn).await, Signal::Ringing([1; 16]));
    conn.close();

    let broken: [&[u8]; 4] = [&[], &[3], &[0x03, 0x00, 1], &[0x03, 0x02, 1, 2, 3]];
    for bytes in broken {
        let conn = rogue.join(&phone).await;
        conn.send_signal(bytes).await.unwrap();
        until_closed(&conn).await;
    }

    // Every one of these wants an answer that is never read.
    let conn = rogue.join(&phone).await;
    let question = Signal::Accept(Accept {
        id: [5; 16],
        number: 1,
        video: false,
        codec: 0,
        best_video: 0,
    })
    .encode();
    let flood = async { while conn.send_signal(&question).await.is_ok() {} };
    timeout(LIMIT, flood)
        .await
        .expect("the connection is still open");
}

/// The caller vanishes without a word while the phone rings.
#[tokio::test(flavor = "multi_thread")]
async fn a_caller_that_vanishes_leaves_a_missed_call() {
    let (relay, _server) = relay().await;
    let mut phone = Phone::new(1, "Phone", &relay).await;
    let rogue = Rogue::new(2, &relay).await;
    rogue.befriend(&phone).await;
    let conn = rogue.join(&phone).await;
    signal(&conn, &Signal::Offer(offer(1, 1))).await;
    let incoming = phone.until_phase(CallPhase::Incoming).await;
    conn.close();
    until("the end of the connection", async || {
        !phone.messenger.is_online(&rogue.id())
    })
    .await;
    // The user may still press the button. It counts if the caller comes back.
    phone.messenger.accept_call(incoming.id, false).unwrap();
    let conn = rogue.join(&phone).await;
    signal(&conn, &Signal::Offer(offer(1, 1))).await;
    phone.until_phase(CallPhase::Active).await;
    conn.close();
    assert_eq!(phone.until_ended().await, CallEnd::ConnectionLost);

    let conn = rogue.join(&phone).await;
    signal(&conn, &Signal::Offer(offer(2, 1))).await;
    phone.until_phase(CallPhase::Incoming).await;
    conn.close();
    assert_eq!(phone.until_ended().await, CallEnd::Missed);
}
