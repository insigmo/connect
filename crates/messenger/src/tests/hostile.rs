//! Peers that do not follow the rules.

use connect_core::content_store::ContentHash;
use connect_store::{EventId, Store};

use super::{
    Phone, Rogue, hear, hear_acknowledgement, relay, tell, tell_event, text_event, until,
    until_closed,
};
use crate::{
    Event,
    protocol::{Acknowledgement, ConversationEvent, FileRequest, MAX_PART_LEN, Message},
};

#[tokio::test(flavor = "multi_thread")]
async fn a_stranger_learns_nothing_and_leaves_nothing() {
    let (relay, _server) = relay().await;
    let phone = Phone::new(1, "Phone", &relay).await;
    let stranger = Rogue::new(2, &relay).await;
    let conn = stranger.connect(&phone).await;
    let event = text_event("let me in");
    let message = Message::Event(ConversationEvent {
        id: event.id,
        event: event.encode(),
        quiet: false,
    });
    let _ = conn.send_message(&message.encode()).await;
    // Not even a hello comes before the end.
    assert!(conn.recv_message().await.is_err());
    until_closed(&conn).await;
    let contacts = phone.messenger.read(Store::contacts).await;
    assert!(contacts.unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn messages_of_a_newer_version_are_ignored() {
    let (relay, _server) = relay().await;
    let mut phone = Phone::new(1, "Phone", &relay).await;
    let rogue = Rogue::new(2, &relay).await;
    rogue.befriend(&phone).await;
    let conn = rogue.join(&phone).await;
    conn.send_message(&[0x03, 0x01, 1, 2, 3]).await.unwrap();
    conn.send_message(&[0x77, 0x77]).await.unwrap();

    // An event that cannot be read must not hold up the next one, and the user
    // has to know.
    let id = EventId::generate().unwrap();
    let event = vec![99, 1, 2, 3];
    let unreadable = ConversationEvent {
        id,
        event,
        quiet: false,
    };
    tell(&conn, &Message::Event(unreadable)).await;
    let expected = Message::Acknowledgement(Acknowledgement { event: id });
    assert_eq!(hear(&conn).await, expected);
    let contact = rogue.id();
    let unreadable = Event::UnreadableMessage { contact };
    phone.until_event(|event| *event == unreadable).await;

    let event = text_event("still connected");
    tell_event(&conn, &event).await;
    hear_acknowledgement(&conn, &event).await;
    assert_eq!(phone.texts(rogue.id()).await, ["still connected"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_broken_message_ends_the_connection() {
    let (relay, _server) = relay().await;
    let phone = Phone::new(1, "Phone", &relay).await;
    let rogue = Rogue::new(2, &relay).await;
    rogue.befriend(&phone).await;
    let broken: [&[u8]; 4] = [&[], &[1], &[0x01, 0x00, 1], &[0x02, 0x00, 1, 2, 3]];
    for bytes in broken {
        let conn = rogue.join(&phone).await;
        conn.send_message(bytes).await.unwrap();
        until_closed(&conn).await;
    }

    // Something else instead of a hello.
    let conn = rogue.connect(&phone).await;
    tell_event(&conn, &text_event("rude")).await;
    until_closed(&conn).await;
    assert!(phone.conversation(rogue.id()).await.is_empty());
    until("the end of all connections", async || {
        phone.messenger.context.peers.count(&rogue.id()) == 0
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_repeated_event_is_stored_once() {
    let (relay, _server) = relay().await;
    let phone = Phone::new(1, "Phone", &relay).await;
    let rogue = Rogue::new(2, &relay).await;
    rogue.befriend(&phone).await;
    let event = text_event("once");
    for _ in 0..2 {
        let conn = rogue.join(&phone).await;
        for _ in 0..3 {
            tell_event(&conn, &event).await;
            hear_acknowledgement(&conn, &event).await;
        }
    }
    assert_eq!(phone.texts(rogue.id()).await, ["once"]);
}

/// Requests are answered one by one. Someone who asks for much and reads nothing
/// must not fill the memory.
#[tokio::test(flavor = "multi_thread")]
async fn a_flood_of_requests_ends_the_connection() {
    let (relay, _server) = relay().await;
    let phone = Phone::new(1, "Phone", &relay).await;
    let rogue = Rogue::new(2, &relay).await;
    rogue.befriend(&phone).await;
    let conn = rogue.join(&phone).await;
    let request = Message::FileRequest(FileRequest {
        hash: ContentHash::from_bytes([1; 32]),
        offset: 0,
        len: MAX_PART_LEN,
    })
    .encode();
    let flood = async { while conn.send_message(&request).await.is_ok() {} };
    let limit = tokio::time::timeout(super::LIMIT, flood).await;
    limit.expect("the connection is still open");
}
