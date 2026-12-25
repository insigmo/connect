//! Files between contacts.

use std::fs;

use connect_core::content_store::ContentHash;
use connect_net::Connection;
use connect_store::{
    Attachment, Change, Event as ConversationChange, EventId, FileState, MessageContent, MessageId,
    MessageRef,
};

use super::{
    Phone, Rogue, alice_and_bob, hear, hear_acknowledgement, relay, tell, tell_event, text_event,
    until,
};
use crate::{
    Event,
    protocol::{FilePart, FileRequest, FileUnavailable, Message},
};

/// Without printing both when they differ.
fn assert_same(found: &[u8], expected: &[u8]) {
    let is_same = found == expected;
    assert!(is_same, "the content differs");
}

/// Bytes that differ everywhere, so that a part in the wrong place shows.
fn content(len: usize) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(len + 4);
    let mut number = 0_u32;
    while bytes.len() < len {
        bytes.extend(number.to_le_bytes());
        number += 1;
    }
    bytes.truncate(len);
    bytes
}

fn hash_of(content: &[u8]) -> ContentHash {
    ContentHash::of_reader(content).unwrap()
}

/// A message with one file whose size may be a lie.
fn file_event(content: &[u8], size: usize) -> ConversationChange {
    let attachment = Attachment {
        hash: hash_of(content),
        file_name: "file.bin".into(),
        size: size as u64,
    };
    ConversationChange {
        id: EventId::generate().unwrap(),
        sent_at: 1,
        change: Change::Message {
            id: MessageId::generate().unwrap(),
            content: MessageContent {
                attachments: vec![attachment],
                ..MessageContent::default()
            },
        },
    }
}

async fn hear_request(conn: &Connection) -> FileRequest {
    match hear(conn).await {
        Message::FileRequest(request) => request,
        other => panic!("expected a file request, got {other:?}"),
    }
}

fn part_of(content: &[u8], request: FileRequest) -> Message {
    let start = usize::try_from(request.offset).unwrap();
    Message::FilePart(FilePart {
        hash: request.hash,
        offset: request.offset,
        data: content[start..][..request.len as usize].to_vec(),
    })
}

/// Answers requests until everything after `received` was delivered.
async fn supply(conn: &Connection, content: &[u8], mut received: usize) {
    while received < content.len() {
        let request = hear_request(conn).await;
        tell(conn, &part_of(content, request)).await;
        received += request.len as usize;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_arrives_and_goes_with_its_message() {
    let (relay, _server) = relay().await;
    let (alice, bob) = alice_and_bob(&relay).await;
    for len in [0, 1, 3_000_000] {
        let content = content(len);
        let hash = hash_of(&content);
        let message = alice.send_file(bob.id(), &content).await;
        bob.until_file(alice.id(), FileState::Available).await;
        let received = bob.conversation(alice.id()).await.pop().unwrap();
        let attachment = &received.content.attachments[0];
        assert_eq!(attachment.file_name, "photo.jpg");
        assert_eq!(attachment.size, len as u64);
        let path = bob.messenger.file_path(hash).await.unwrap();
        assert_same(&fs::read(path).unwrap(), &content);

        alice.messenger.delete(bob.id(), message).await.unwrap();
        until("the file to go", async || {
            !alice.object(&hash).exists() && !bob.object(&hash).exists()
        })
        .await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_transfer_goes_on_after_restarts() {
    let (relay, _server) = relay().await;
    let (mut alice, mut bob) = alice_and_bob(&relay).await;
    let content = content(12_000_000);
    alice.send_file(bob.id(), &content).await;
    for restart_alice in [false, true] {
        let is_progress = |event: &Event| matches!(event, Event::FileProgress { .. });
        bob.until_event(is_progress).await;
        if restart_alice {
            alice.restart().await;
        } else {
            bob.restart().await;
        }
    }
    bob.until_file(alice.id(), FileState::Available).await;
    let path = bob.messenger.file_path(hash_of(&content)).await.unwrap();
    assert_same(&fs::read(path).unwrap(), &content);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_transfer_continues_where_it_stopped() {
    let (relay, _server) = relay().await;
    let mut phone = Phone::new(1, "Phone", &relay).await;
    let rogue = Rogue::new(2, &relay).await;
    rogue.befriend(&phone).await;
    let content = content(500_000);

    let conn = rogue.join(&phone).await;
    tell_event(&conn, &file_event(&content, content.len())).await;
    assert!(matches!(hear(&conn).await, Message::Acknowledgement(_)));
    let request = hear_request(&conn).await;
    assert_eq!(request.offset, 0);
    tell(&conn, &part_of(&content, request)).await;
    let progress = phone.until_event(|event| matches!(event, Event::FileProgress { .. }));
    let Event::FileProgress { received, size, .. } = progress.await else {
        unreachable!();
    };
    assert_eq!((received, size), (u64::from(request.len), 500_000));
    conn.close();
    phone.restart().await;

    let conn = rogue.join(&phone).await;
    let request = hear_request(&conn).await;
    assert_eq!(request.offset, received);
    tell(&conn, &part_of(&content, request)).await;
    let received = usize::try_from(received).unwrap() + request.len as usize;
    supply(&conn, &content, received).await;
    phone.until_file(rogue.id(), FileState::Available).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_text_does_not_wait_for_a_file() {
    let (relay, _server) = relay().await;
    let phone = Phone::new(1, "Phone", &relay).await;
    let rogue = Rogue::new(2, &relay).await;
    rogue.befriend(&phone).await;
    let content = content(5_000_000);
    let conn = rogue.join(&phone).await;
    tell_event(&conn, &file_event(&content, content.len())).await;
    assert!(matches!(hear(&conn).await, Message::Acknowledgement(_)));
    // The first request is not answered: the file cannot be finished.
    hear_request(&conn).await;

    let event = text_event("meanwhile");
    tell_event(&conn, &event).await;
    phone.say(rogue.id(), "an answer").await;
    let (mut is_confirmed, mut is_answered) = (false, false);
    while !(is_confirmed && is_answered) {
        match hear(&conn).await {
            Message::FileRequest(_) => {}
            Message::Acknowledgement(ack) => is_confirmed = ack.event == event.id,
            Message::Event(_) => is_answered = true,
            other => panic!("unexpected {other:?}"),
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn only_a_file_from_this_conversation_is_not_transferred_again() {
    let (relay, _server) = relay().await;
    let phone = Phone::new(1, "Phone", &relay).await;
    let (first, second) = (Rogue::new(2, &relay).await, Rogue::new(3, &relay).await);
    first.befriend(&phone).await;
    second.befriend(&phone).await;
    let content = content(100_000);
    let size = content.len();

    let conn = first.join(&phone).await;
    tell_event(&conn, &file_event(&content, size)).await;
    assert!(matches!(hear(&conn).await, Message::Acknowledgement(_)));
    supply(&conn, &content, 0).await;
    phone.until_file(first.id(), FileState::Available).await;

    // The same person sends it again: the next thing they hear after the
    // acknowledgement is that of the next message, and no request.
    let again = file_event(&content, size);
    tell_event(&conn, &again).await;
    hear_acknowledgement(&conn, &again).await;
    until("the repeated file", async || {
        let messages = phone.conversation(first.id()).await;
        messages.len() == 2 && messages[1].file_states == [FileState::Available]
    })
    .await;
    let after = text_event("no request before this");
    tell_event(&conn, &after).await;
    hear_acknowledgement(&conn, &after).await;

    // Someone else must not find out that the phone has the file.
    let conn = second.join(&phone).await;
    tell_event(&conn, &file_event(&content, size)).await;
    assert!(matches!(hear(&conn).await, Message::Acknowledgement(_)));
    supply(&conn, &content, 0).await;
    phone.until_file(second.id(), FileState::Available).await;
    let objects = phone.dir.path().join("files").join("objects");
    assert_eq!(fs::read_dir(objects).unwrap().count(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_large_file_waits_for_the_user() {
    let (relay, _server) = relay().await;
    let (alice, bob) = alice_and_bob(&relay).await;
    bob.messenger.set_incoming_file_limit(1000).await.unwrap();
    let small = content(1000);
    alice.send_file(bob.id(), &small).await;
    bob.until_file(alice.id(), FileState::Available).await;

    let large = content(1001);
    let message = alice.send_file(bob.id(), &large).await;
    bob.until_file(alice.id(), FileState::TooLarge).await;
    let wrong = bob
        .messenger
        .request_file(alice.id(), message, hash_of(&small));
    assert!(wrong.await.is_err());
    let request = bob
        .messenger
        .request_file(alice.id(), message, hash_of(&large));
    request.await.unwrap();
    bob.until_file(alice.id(), FileState::Available).await;

    // A higher limit applies to what is waiting too.
    alice.send_file(bob.id(), &content(5000)).await;
    bob.until_file(alice.id(), FileState::TooLarge).await;
    bob.messenger.set_incoming_file_limit(5000).await.unwrap();
    bob.until_file(alice.id(), FileState::Available).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn wrong_content_is_not_kept() {
    let (relay, _server) = relay().await;
    let phone = Phone::new(1, "Phone", &relay).await;
    let rogue = Rogue::new(2, &relay).await;
    rogue.befriend(&phone).await;
    let conn = rogue.join(&phone).await;
    let promised = content(50_000);

    // Other bytes than promised.
    tell_event(&conn, &file_event(&promised, promised.len())).await;
    assert!(matches!(hear(&conn).await, Message::Acknowledgement(_)));
    supply(&conn, &vec![0; promised.len()], 0).await;
    phone.until_file(rogue.id(), FileState::Failed).await;

    // Shorter than claimed.
    tell_event(&conn, &file_event(&promised, promised.len() + 1)).await;
    let mut hash = None;
    while hash.is_none() {
        match hear(&conn).await {
            Message::FileRequest(request) => {
                let start = usize::try_from(request.offset).unwrap();
                let end = (start + request.len as usize).min(promised.len());
                if end - start < request.len as usize {
                    hash = Some(request.hash);
                }
                let answer = Message::FilePart(FilePart {
                    hash: request.hash,
                    offset: request.offset,
                    data: promised[start..end].to_vec(),
                });
                tell(&conn, &answer).await;
            }
            Message::Acknowledgement(_) => {}
            other => panic!("unexpected {other:?}"),
        }
    }
    phone.until_file(rogue.id(), FileState::Failed).await;

    // Not there after all.
    let gone = file_event(b"gone", 4);
    tell_event(&conn, &gone).await;
    hear_acknowledgement(&conn, &gone).await;
    let hash = hear_request(&conn).await.hash;
    tell(&conn, &Message::FileUnavailable(FileUnavailable { hash })).await;
    phone.until_file(rogue.id(), FileState::Failed).await;

    let folder = phone.dir.path();
    let count = |folder| fs::read_dir(folder).unwrap().count();
    assert_eq!(count(folder.join("files").join("objects")), 0);
    until("the unfinished files to go", async || {
        count(folder.join("downloads")) == 0
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn files_of_other_conversations_cannot_be_fetched() {
    let (relay, _server) = relay().await;
    let phone = Phone::new(1, "Phone", &relay).await;
    let (friend, rogue) = (Rogue::new(2, &relay).await, Rogue::new(3, &relay).await);
    friend.befriend(&phone).await;
    rogue.befriend(&phone).await;
    let content = content(1000);
    phone.send_file(friend.id(), &content).await;
    let request = Message::FileRequest(FileRequest {
        hash: hash_of(&content),
        offset: 0,
        len: 1000,
    });
    let unavailable = Message::FileUnavailable(FileUnavailable {
        hash: hash_of(&content),
    });

    let conn = rogue.join(&phone).await;
    tell(&conn, &request).await;
    assert_eq!(hear(&conn).await, unavailable);

    // The person it was sent to gets it.
    let conn = friend.join(&phone).await;
    assert!(matches!(hear(&conn).await, Message::Event(_)));
    tell(&conn, &request).await;
    let Message::FilePart(part) = hear(&conn).await else {
        panic!("expected the file");
    };
    assert_same(&part.data, &content);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_crash_between_the_two_stores_is_repaired() {
    let (relay, _server) = relay().await;
    let (alice, mut bob) = alice_and_bob(&relay).await;
    let content = content(1000);
    let hash = hash_of(&content);
    alice.send_file(bob.id(), &content).await;
    bob.until_file(alice.id(), FileState::Available).await;
    bob.stop().await;

    // As if the crash had come after the file and before the message, and as if
    // a stored file had been lost.
    {
        let files = connect_core::content_store::ContentStore::open(bob.dir.path().join("files"));
        let mut files = files.unwrap();
        let message = MessageRef {
            author: bob.id(),
            id: MessageId::generate().unwrap(),
        };
        let owner = crate::files::owner_id(&alice.id(), message);
        files.import(&b"never sent"[..], &owner).unwrap();
        let sticker = connect_core::content_store::OwnerId::new("sticker").unwrap();
        files.import(&b"sticker"[..], &sticker).unwrap();
    }
    fs::remove_file(bob.object(&hash)).unwrap();
    fs::write(bob.dir.path().join("downloads").join("old.part"), "x").unwrap();

    bob.start().await;
    assert!(!bob.object(&hash_of(b"never sent")).exists());
    assert!(bob.object(&hash_of(b"sticker")).exists());
    assert!(!bob.dir.path().join("downloads").join("old.part").exists());
    bob.until_file(alice.id(), FileState::Available).await;
    assert_same(&fs::read(bob.object(&hash)).unwrap(), &content);
}
