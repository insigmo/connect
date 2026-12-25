//! Messages reach the other side once and in order, whoever stops when.

use connect_store::{MessageStatus, Store, StoreError};
use tokio::time::timeout;

use super::{LIMIT, Phone, alice_and_bob, database_key, profile_key, relay, until};
use crate::{Draft, Error};

#[tokio::test(flavor = "multi_thread")]
async fn every_change_reaches_the_other_side() {
    let (relay, _server) = relay().await;
    let (alice, bob) = alice_and_bob(&relay).await;
    let first = alice.say(bob.id(), "first").await;
    let second = alice.say(bob.id(), "secnod").await;
    let edited = alice.messenger.edit(bob.id(), second, "second".into());
    edited.await.unwrap();
    until("the edited message", async || {
        bob.texts(alice.id()).await == ["first", "second"]
    })
    .await;

    let reaction = Some("👍".to_owned());
    let reacted = bob.messenger.react(alice.id(), second, reaction).await;
    reacted.unwrap();
    let last = bob.conversation(alice.id()).await[1].position;
    bob.messenger.mark_read(alice.id(), last).await.unwrap();
    until("the reaction and the read status", async || {
        let seen = alice.conversation(bob.id()).await;
        seen[1].reactions.len() == 1 && seen.iter().all(|m| m.status == MessageStatus::Read)
    })
    .await;

    alice.messenger.delete(bob.id(), first).await.unwrap();
    until("the deletion", async || {
        bob.conversation(alice.id()).await[0].deleted
    })
    .await;
    let foreign = bob.messenger.delete(alice.id(), second).await;
    assert!(matches!(foreign, Err(Error::Store(StoreError::NotAuthor))));
}

#[tokio::test(flavor = "multi_thread")]
async fn messages_wait_until_both_are_online() {
    let (relay, _server) = relay().await;
    let (mut alice, mut bob) = alice_and_bob(&relay).await;
    // Each writes while the other is away.
    bob.stop().await;
    alice.say(bob.id(), "from Alice").await;
    alice.stop().await;
    let stopped = alice.messenger.send(bob.id(), Draft::text("late")).await;
    assert!(matches!(stopped, Err(Error::Stopped)));

    bob.start().await;
    bob.say(alice.id(), "from Bob").await;
    alice.start().await;
    until("both messages on both sides", async || {
        let (mut at_alice, mut at_bob) = (alice.texts(bob.id()).await, bob.texts(alice.id()).await);
        at_alice.sort();
        at_bob.sort();
        at_alice == ["from Alice", "from Bob"] && at_bob == at_alice
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn restarts_in_the_middle_of_the_queue_lose_and_repeat_nothing() {
    const COUNT: usize = 300;
    let (relay, _server) = relay().await;
    let (mut alice, mut bob) = alice_and_bob(&relay).await;
    let (alice_id, bob_id) = (alice.id(), bob.id());
    let texts: Vec<String> = (0..COUNT).map(|number| number.to_string()).collect();
    // Queued while nobody listens, so that there is a middle.
    bob.stop().await;
    for text in &texts {
        alice.say(bob_id, text).await;
    }
    bob.start().await;

    for round in 1..=4 {
        let enough = round * COUNT / 8;
        until("part of the queue", async || {
            bob.texts(alice_id).await.len() >= enough
        })
        .await;
        match round {
            1 | 3 => bob.restart().await,
            2 => alice.restart().await,
            _ => {
                tokio::join!(alice.restart(), bob.restart());
            }
        }
    }
    until("the whole queue", async || {
        bob.texts(alice_id).await.len() >= COUNT
    })
    .await;
    assert_eq!(bob.texts(alice_id).await, texts);
    until("all confirmations", async || {
        let sent = alice.conversation(bob_id).await;
        sent.iter().all(|m| m.status == MessageStatus::Delivered)
    })
    .await;
    assert_eq!(bob.texts(alice_id).await, texts);
}

/// The interface may be gone without having said so.
#[tokio::test(flavor = "multi_thread")]
async fn a_dropped_messenger_stops_by_itself() {
    let (relay, _server) = relay().await;
    let Phone {
        messenger,
        mut events,
        dir,
        ..
    } = Phone::new(1, "Phone", &relay).await;
    let copy = messenger.clone();
    drop(messenger);
    assert!(copy.read(Store::contacts).await.is_ok());
    drop(copy);
    let end = async { while events.next().await.is_some() {} };
    timeout(LIMIT, end).await.unwrap();
    let owner = profile_key(1).public();
    Store::open(&dir.path().join("db"), &database_key(), owner).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_blocked_contact_gets_nothing_through() {
    let (relay, _server) = relay().await;
    let (alice, mut bob) = alice_and_bob(&relay).await;
    alice.say(bob.id(), "before").await;
    until("the first message", async || {
        bob.texts(alice.id()).await == ["before"]
    })
    .await;

    bob.messenger.block_contact(alice.id()).await.unwrap();
    until("the end of the connection", async || {
        !alice.messenger.is_online(&bob.id())
    })
    .await;
    alice.say(bob.id(), "blocked").await;
    let refused = bob.messenger.send(alice.id(), Draft::text("x")).await;
    let not_approved = Error::Store(StoreError::ContactNotApproved);
    assert_eq!(refused.unwrap_err().to_string(), not_approved.to_string());
    // A start is when Bob would connect to his contacts, and Alice keeps trying.
    bob.restart().await;
    for _ in 0..3 {
        alice.messenger.retry_now().await.unwrap();
        let attempts = async || {
            let peers = &alice.messenger.context.peers;
            // Free again once the attempt is over.
            peers.count(&bob.id()) == 0 && peers.begin_dial(bob.id()).is_some()
        };
        until("the end of an attempt", attempts).await;
    }
    assert!(!alice.messenger.is_online(&bob.id()));
    assert_eq!(bob.texts(alice.id()).await, ["before"]);

    bob.messenger.unblock_contact(alice.id()).await.unwrap();
    until("the message that waited", async || {
        bob.texts(alice.id()).await == ["before", "blocked"]
    })
    .await;
}
