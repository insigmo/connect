//! Which connections are kept and which devices are believed.

use std::sync::Arc;

use connect_core::{identity::DeviceRecord, quantum::QuantumId};
use connect_net::Connection;

use super::{
    Phone, Rogue, alice_and_bob, befriend, hear, hear_acknowledgement, profile_key, relay, tell,
    tell_event, text_event, until, until_closed,
};
use crate::{
    Draft, Error, Event, events,
    peers::Peers,
    protocol::{MAX_UNACKNOWLEDGED, Message, Outdated},
};

#[tokio::test(flavor = "multi_thread")]
async fn one_of_two_simultaneous_connections_remains() {
    let (relay, _server) = relay().await;
    let (mut alice, mut bob) = alice_and_bob(&relay).await;
    let mut expected = 0;
    for _ in 0..5 {
        tokio::join!(alice.stop(), bob.stop());
        // Both connect at the start, because they are contacts.
        tokio::join!(alice.start(), bob.start());
        tokio::join!(alice.say(bob.id(), "a"), bob.say(alice.id(), "b"));
        expected += 2;
        until("all messages and one connection", async || {
            alice.messenger.is_online(&bob.id())
                && bob.messenger.is_online(&alice.id())
                && alice.messenger.context.peers.count(&bob.id()) == 1
                && bob.messenger.context.peers.count(&alice.id()) == 1
                && alice.texts(bob.id()).await.len() == expected
                && bob.texts(alice.id()).await.len() == expected
        })
        .await;
    }
}

/// A forged record is what a quantum computer could make of a contact's Ed25519
/// key. It does not bring the second key with it.
#[tokio::test(flavor = "multi_thread")]
async fn nobody_passes_for_a_contact_without_the_second_key() {
    let (relay, _server) = relay().await;
    let mut phone = Phone::new(1, "Phone", &relay).await;

    let friend = Rogue::new(2, &relay).await;
    friend.befriend(&phone).await;
    friend.join(&phone).await.close();
    let friend_id = friend.id();
    let stored = move |store: &mut connect_store::Store| store.contact(&friend_id);
    let known = phone.messenger.context.db.run(stored).await.unwrap();
    assert_eq!(
        known.unwrap().unwrap().quantum,
        Some(friend.profile.quantum().id())
    );

    // For the other contact a second key is remembered that no one here holds.
    let original = Rogue::new(3, &relay).await;
    original.befriend(&phone).await;
    let id = original.id();
    let remember = move |store: &mut connect_store::Store| {
        store.remember_quantum_id(&id, QuantumId::from_bytes([9; 32]))
    };
    phone
        .messenger
        .context
        .db
        .run(remember)
        .await
        .unwrap()
        .unwrap();

    let forger = Rogue::on_device(3, 60, 2, &relay).await;
    let conn = forger.connect(&phone).await;
    until_closed(&conn).await;
    phone
        .until_event(|event| *event == Event::Unproven { contact: id })
        .await;

    let stored = move |store: &mut connect_store::Store| store.contact(&id);
    let kept = phone.messenger.context.db.run(stored).await.unwrap();
    assert_eq!(kept.unwrap().unwrap().device, original.record);
}

/// The owner with the smaller id decides, so this covers both roles.
#[tokio::test(flavor = "multi_thread")]
async fn a_second_connection_of_a_contact_takes_over() {
    let (relay, _server) = relay().await;
    let phone = Phone::new(1, "Phone", &relay).await;
    let is_smaller = |seed: &u8| profile_key(*seed).public() < phone.id();
    let smaller = (2..50).find(is_smaller).unwrap();
    let larger = (2..50).find(|seed| !is_smaller(seed)).unwrap();
    for (seed, phone_decides) in [(larger, true), (smaller, false)] {
        let rogue = Rogue::new(seed, &relay).await;
        rogue.befriend(&phone).await;
        let first = rogue.join(&phone).await;
        let second = rogue.join(&phone).await;
        if phone_decides {
            until_closed(&first).await;
        } else {
            // Both work until the peer closes one.
            let event = text_event("on the old one");
            tell_event(&first, &event).await;
            hear_acknowledgement(&first, &event).await;
            first.close();
        }
        until("one connection", async || {
            phone.messenger.context.peers.count(&rogue.id()) == 1
        })
        .await;
        assert!(phone.messenger.is_online(&rogue.id()));
        let event = text_event("on the new one");
        tell_event(&second, &event).await;
        hear_acknowledgement(&second, &event).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_old_phone_locks_itself() {
    let (relay, _server) = relay().await;
    let (mut old, bob) = alice_and_bob(&relay).await;
    old.say(bob.id(), "from the old phone").await;
    until("the message", async || {
        !bob.texts(old.id()).await.is_empty()
    })
    .await;
    old.stop().await;

    let new = Phone::on_device(1, 50, 2, "Alice", &relay).await;
    new.add(bob.record(), "Bob", bob.address()).await;
    new.say(bob.id(), "from the new phone").await;
    until("the new phone", async || {
        bob.texts(new.id()).await.len() == 2
    })
    .await;

    old.start().await;
    old.until_event(|event| *event == Event::Locked).await;
    assert!(old.messenger.is_locked());
    let refused = old.messenger.send(bob.id(), Draft::text("x")).await;
    assert!(matches!(refused, Err(Error::Locked)));
    until("the end of its connections", async || {
        old.messenger.context.peers.count(&bob.id()) == 0
    })
    .await;

    // It stays locked without asking anyone, and can still be read.
    bob.stop().await;
    old.restart().await;
    assert!(old.messenger.is_locked());
    assert_eq!(old.texts(bob.id()).await, ["from the old phone"]);
}

/// Whichever side decides about duplicate connections.
#[tokio::test(flavor = "multi_thread")]
async fn an_old_phone_is_told_while_it_is_connected() {
    let (relay, _server) = relay().await;
    for (moving, staying) in [(1, 2), (2, 1)] {
        let (mut old, friend) = tokio::join!(
            Phone::new(moving, "Old", &relay),
            Phone::new(staying, "Friend", &relay)
        );
        befriend(&old, &friend).await;
        old.say(friend.id(), "hello").await;
        until("the connection", async || {
            friend.messenger.is_online(&old.id()) && old.messenger.is_online(&friend.id())
        })
        .await;

        let new = Phone::on_device(moving, 50, 2, "New", &relay).await;
        new.add(friend.record(), "Friend", friend.address()).await;
        new.say(friend.id(), "from the new phone").await;
        old.until_event(|event| *event == Event::Locked).await;
        until("only the new phone", async || {
            friend.texts(new.id()).await.len() == 2
                && friend.messenger.is_online(&new.id())
                && friend.messenger.context.peers.count(&new.id()) == 1
        })
        .await;
        let moved = new.id();
        let known = friend.messenger.read(move |store| store.contact(&moved));
        assert_eq!(known.await.unwrap().unwrap().device, new.record());
    }
}

/// The contact decides about duplicate connections here. The old phone takes the
/// news so slowly that the new phone is served before the news is on its way.
#[tokio::test(flavor = "multi_thread")]
async fn an_old_phone_that_reads_slowly_is_still_told() {
    let (relay, _server) = relay().await;
    let phone = Phone::new(1, "Phone", &relay).await;
    let is_larger = |seed: &u8| profile_key(*seed).public() > phone.id();
    let seed = (2..50).find(is_larger).unwrap();
    let old = Rogue::new(seed, &relay).await;
    old.befriend(&phone).await;
    // More messages than a peer takes in without reading them, so that the news
    // has to wait behind them.
    for _ in 0..MAX_UNACKNOWLEDGED {
        phone.say(old.id(), "unread").await;
    }
    let old_conn = old.join(&phone).await;
    // It has begun to send them.
    assert!(matches!(hear(&old_conn).await, Message::Event(_)));

    let new = Rogue::on_device(seed, 60, 2, &relay).await;
    let _new_conn = new.join(&phone).await;
    until("the new device in use", async || {
        let current = phone.messenger.context.peers.current(&new.id());
        current.is_some_and(|session| session.conn.node_id() == new.record.node())
    })
    .await;
    // First what was on its way already, then the news.
    loop {
        match hear(&old_conn).await {
            Message::Event(_) => {}
            Message::Outdated(news) => {
                assert_eq!(news.record, new.record.encode());
                break;
            }
            other => panic!("unexpected: {other:?}"),
        }
    }
}

/// A call can move away from the old device while that is still being told.
#[tokio::test(flavor = "multi_thread")]
async fn a_connection_to_an_old_device_is_no_duplicate() {
    let (relay, _server) = relay().await;
    let own = Rogue::new(1, &relay).await;
    let is_larger = |seed: &u8| profile_key(*seed).public() > own.id();
    let seed = (2..50).find(is_larger).unwrap();
    let old = Rogue::new(seed, &relay).await;
    let new = Rogue::on_device(seed, 60, 2, &relay).await;

    // The far ends have to be kept, or the connections close.
    let (_old_end, old_conn) = connection(&old, &own).await;
    let (_new_end, new_conn) = connection(&new, &own).await;
    let peers = Arc::new(Peers::new(own.id()));
    let reporter = Arc::new(events::channel().0);
    let old = peers.register(old_conn, reporter.clone());
    old.establish();
    old.session.set_in_call(true);
    let new = peers.register(new_conn, reporter);
    new.establish();
    old.session.set_in_call(false);
    peers.close_duplicate(&old.session);

    let news = old.session.conn.send_message(b"you are outdated").await;
    assert!(news.is_ok(), "closed before it was told: {news:?}");
}

/// Both were greeted at about the same moment. The one that was closed as a duplicate
/// must not then close the one that stayed, or nothing is left to carry anything.
#[tokio::test(flavor = "multi_thread")]
async fn a_closed_duplicate_cannot_take_over() {
    let (relay, _server) = relay().await;
    let own = Rogue::new(1, &relay).await;
    let is_larger = |seed: &u8| profile_key(*seed).public() > own.id();
    let seed = (2..50).find(is_larger).unwrap();
    let other = Rogue::new(seed, &relay).await;

    // The far ends have to be kept, or the connections close.
    let (_first_end, first_conn) = connection(&other, &own).await;
    let (_second_end, second_conn) = connection(&other, &own).await;
    let peers = Arc::new(Peers::new(own.id()));
    let reporter = Arc::new(events::channel().0);
    let first = peers.register(first_conn, reporter.clone());
    let second = peers.register(second_conn, reporter);
    second.establish();
    first.establish();

    let sent = second.session.conn.send_message(b"still here").await;
    assert!(
        sent.is_ok(),
        "the connection that stayed was closed: {sent:?}"
    );
    let used = peers.current(&other.id()).unwrap();
    assert!(Arc::ptr_eq(&used, &second.session));
}

/// Both ends of a new connection from `client` to `server`.
async fn connection(client: &Rogue, server: &Rogue) -> (Connection, Connection) {
    let address = server.endpoint.address();
    let accept = async {
        let incoming = server.endpoint.accept().await.unwrap();
        incoming.accept().await.unwrap()
    };
    let (far, near) = tokio::join!(client.endpoint.connect(&address), accept);
    (far.unwrap(), near)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_contact_cannot_lock_a_device_without_proof() {
    let (relay, _server) = relay().await;
    let phone = Phone::new(1, "Phone", &relay).await;
    let rogue = Rogue::new(2, &relay).await;
    rogue.befriend(&phone).await;
    let newer_of_rogue = DeviceRecord::issue(&rogue.profile, rogue.record.node(), 9, 0);
    let claims = [
        b"nonsense".to_vec(),
        newer_of_rogue.encode(),
        phone.record().encode(),
    ];
    for record in claims {
        let conn = rogue.connect(&phone).await;
        tell(&conn, &Message::Outdated(Outdated { record })).await;
        until_closed(&conn).await;
        assert!(!phone.messenger.is_locked());
    }
    // It works as before.
    let conn = rogue.join(&phone).await;
    let event = text_event("hello");
    tell_event(&conn, &event).await;
    hear_acknowledgement(&conn, &event).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn two_devices_with_equal_right_are_reported() {
    let (relay, _server) = relay().await;
    let mut phone = Phone::new(1, "Phone", &relay).await;
    let known = Rogue::new(2, &relay).await;
    known.befriend(&phone).await;
    let other = Rogue::on_device(2, 60, 1, &relay).await;
    let conn = other.connect(&phone).await;
    let contact = known.id();
    let conflict = Event::DeviceConflict { contact };
    phone.until_event(|event| *event == conflict).await;
    until_closed(&conn).await;
    // The known device is still welcome.
    known.join(&phone).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_device_replaces_the_known_one() {
    let (relay, _server) = relay().await;
    let (phone, bob) = tokio::join!(Phone::new(1, "Phone", &relay), Phone::new(2, "Bob", &relay));
    befriend(&phone, &bob).await;
    bob.stop().await;
    phone.say(bob.id(), "for the new device").await;

    let moved = Phone::on_device(2, 70, 2, "Bob", &relay).await;
    moved.add(phone.record(), "Phone", phone.address()).await;
    moved.messenger.retry_now().await.unwrap();
    until("the message on the new device", async || {
        moved.texts(phone.id()).await == ["for the new device"]
    })
    .await;
    let bob_id = bob.id();
    let known = phone.messenger.read(move |store| store.contact(&bob_id));
    assert_eq!(known.await.unwrap().unwrap().device, moved.record());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_contact_learns_that_somebody_is_writing() {
    let (relay, _server) = relay().await;
    let (alice, mut bob) = alice_and_bob(&relay).await;
    let contact = alice.id();
    // Without a connection nobody hears it, which is no failure.
    alice.messenger.tell_typing(&bob.id());
    alice.messenger.retry_now().await.unwrap();
    until("the connection", async || {
        alice.messenger.is_online(&bob.id()) && bob.messenger.is_online(&contact)
    })
    .await;
    alice.messenger.tell_typing(&bob.id());
    bob.until_event(|event| *event == Event::Typing { contact })
        .await;
    // It is not part of the conversation.
    assert!(bob.texts(contact).await.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reported_change_of_the_network_does_no_harm() {
    let (relay, _server) = relay().await;
    let (alice, bob) = alice_and_bob(&relay).await;
    assert!(alice.messenger.path(&alice.id()).is_none());
    for round in 1..=3 {
        alice.messenger.retry_now().await.unwrap();
        bob.messenger.retry_now().await.unwrap();
        alice.say(bob.id(), "still here").await;
        until("the message and a path", async || {
            bob.texts(alice.id()).await.len() == round && alice.messenger.path(&bob.id()).is_some()
        })
        .await;
    }
}
