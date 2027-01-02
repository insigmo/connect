//! Messages, edits, deletions, reactions and read state.

use connect_store::{
    Attachment, Change, Event, EventDecodeError, EventId, InvalidContent, MAX_ATTACHMENTS,
    MAX_EVENT_LEN, MAX_FILE_NAME_LEN, MAX_REACTION_LEN, MAX_READ_MESSAGES, MAX_TEXT_LEN, Message,
    MessageContent, MessageRef, MessageStatus, PageStart, ReceiveOutcome, Rejection, StoreError,
};
use proptest::prelude::*;

use crate::{NOW, Person, alice_and_bob, attachment, deliver, id, profile};

const APPLIED: ReceiveOutcome = ReceiveOutcome::Applied;
const NO_CHANGE: ReceiveOutcome = ReceiveOutcome::NoChange;

fn event(change: Change) -> Event {
    Event {
        id: EventId::generate().unwrap(),
        sent_at: NOW,
        change,
    }
}

fn message(number: u8, content: MessageContent) -> Event {
    event(Change::Message {
        id: id(number),
        content,
    })
}

fn by(author: u8, number: u8) -> MessageRef {
    MessageRef {
        author: profile(author),
        id: id(number),
    }
}

/// What both people should agree on.
fn shared_view(messages: Vec<Message>) -> Vec<(MessageRef, MessageContent, bool, bool)> {
    let view = |m: Message| (m.reference, m.content, m.edited, m.deleted);
    messages.into_iter().map(view).collect()
}

#[test]
fn a_message_arrives_with_all_its_parts() {
    let (mut alice, mut bob) = alice_and_bob();
    alice.say(profile(2), 1, "first");
    let content = MessageContent {
        text: "Привет 👋\0\n'; DROP TABLE messages".into(),
        attachments: vec![
            attachment("б.jpg"),
            attachment("a.jpg"),
            attachment("a.jpg"),
        ],
        reply_to: Some(by(1, 1)),
    };
    alice
        .store
        .send_message(&profile(2), id(2), content.clone(), NOW)
        .unwrap();
    assert_eq!(deliver(&mut alice, &mut bob), [APPLIED, APPLIED]);

    let bob = bob.reopen();
    let received = bob.store.message(&profile(1), by(1, 2)).unwrap().unwrap();
    assert_eq!(received.contact, profile(1));
    assert_eq!(received.reference, by(1, 2));
    assert_eq!(received.content, content);
    assert_eq!((received.sent_at, received.stored_at), (NOW, NOW + 1));
    assert!(!received.edited && !received.deleted);
    assert_eq!(
        shared_view(bob.conversation(profile(1))),
        shared_view(alice.conversation(profile(2)))
    );
}

#[test]
fn both_people_may_choose_the_same_message_id() {
    let (mut alice, mut bob) = alice_and_bob();
    alice.say(profile(2), 1, "from Alice");
    bob.say(profile(1), 1, "from Bob");
    assert_eq!(deliver(&mut alice, &mut bob), [APPLIED]);
    assert_eq!(bob.texts(profile(1)), ["from Bob", "from Alice"]);
}

#[test]
fn an_own_message_id_is_used_once() {
    let (mut alice, _) = alice_and_bob();
    alice.say(profile(2), 1, "hello");
    let again = alice
        .store
        .send_message(&profile(2), id(1), MessageContent::text("other"), NOW);
    assert!(matches!(again, Err(StoreError::MessageIdInUse)));
    assert_eq!(alice.texts(profile(2)), ["hello"]);
    assert_eq!(alice.queue(profile(2)).len(), 1);
}

#[test]
fn receiving_anything_twice_changes_nothing() {
    let (mut alice, mut bob) = alice_and_bob();
    let target = alice.say(profile(2), 1, "hello");
    alice.say(profile(2), 2, "to be deleted");
    alice
        .store
        .edit_message(&profile(2), target, "hello!".into(), NOW)
        .unwrap();
    alice
        .store
        .react(&profile(2), target, Some("👍".into()), NOW)
        .unwrap();
    let mut events = alice.queue(profile(2));
    events.push(event(Change::Delete { target: by(1, 2) }));

    for event in &events {
        assert_eq!(bob.store.receive(&profile(1), event, NOW).unwrap(), APPLIED);
    }
    let once = bob.conversation(profile(1));
    for event in &events {
        assert_eq!(
            bob.store.receive(&profile(1), event, NOW + 99).unwrap(),
            NO_CHANGE
        );
    }
    assert_eq!(bob.conversation(profile(1)), once);

    // The first version of a message stays, whatever comes under its id.
    let forged = message(1, MessageContent::text("something else"));
    assert_eq!(
        bob.store.receive(&profile(1), &forged, NOW).unwrap(),
        NO_CHANGE
    );
    assert_eq!(bob.conversation(profile(1)), once);
}

#[test]
fn edits_and_deletions_reach_the_contact() {
    let (mut alice, mut bob) = alice_and_bob();
    let (edited, deleted) = (
        alice.say(profile(2), 1, "helo"),
        alice.say(profile(2), 2, "oops"),
    );
    deliver(&mut alice, &mut bob);
    for text in ["hell", "hello"] {
        alice
            .store
            .edit_message(&profile(2), edited, text.into(), NOW)
            .unwrap();
    }
    alice
        .store
        .delete_message(&profile(2), deleted, NOW)
        .unwrap();
    alice
        .store
        .delete_message(&profile(2), deleted, NOW)
        .unwrap();
    assert_eq!(deliver(&mut alice, &mut bob), [APPLIED; 3]);

    for messages in [alice.conversation(profile(2)), bob.conversation(profile(1))] {
        assert_eq!(messages[0].content.text, "hello");
        assert!(messages[0].edited);
        assert!(messages[1].deleted);
        assert_eq!(messages[1].content, MessageContent::default());
    }
    let edit = alice
        .store
        .edit_message(&profile(2), deleted, "back".into(), NOW);
    assert!(matches!(edit, Err(StoreError::MessageDeleted)));
}

#[test]
fn only_the_author_can_edit_or_delete() {
    let (mut alice, mut bob) = alice_and_bob();
    let target = alice.say(profile(2), 1, "mine");
    deliver(&mut alice, &mut bob);

    // Bob's own store refuses.
    let edit = bob
        .store
        .edit_message(&profile(1), target, "changed".into(), NOW);
    assert!(matches!(edit, Err(StoreError::NotAuthor)));
    let delete = bob.store.delete_message(&profile(1), target, NOW);
    assert!(matches!(delete, Err(StoreError::NotAuthor)));

    // A modified program sends the events anyway.
    for change in [
        Change::Edit {
            target,
            revision: 1,
            text: "changed".into(),
        },
        Change::Delete { target },
    ] {
        let outcome = alice
            .store
            .receive(&profile(2), &event(change), NOW)
            .unwrap();
        assert_eq!(outcome, ReceiveOutcome::Rejected(Rejection::NotAuthor));
        assert!(outcome.should_acknowledge());
    }
    assert_eq!(alice.texts(profile(2)), ["mine"]);
    assert_eq!(bob.texts(profile(1)), ["mine"]);
}

#[test]
fn a_deleted_message_does_not_come_back() {
    let (mut alice, mut bob) = alice_and_bob();
    let target = alice.say(profile(2), 1, "oops");
    let original = alice.queue(profile(2)).remove(0);
    alice
        .store
        .edit_message(&profile(2), target, "oops!".into(), NOW)
        .unwrap();
    let edit = alice.queue(profile(2)).remove(1);
    alice
        .store
        .delete_message(&profile(2), target, NOW)
        .unwrap();

    // The text never leaves the device if it had not been sent.
    let queue = alice.queue(profile(2));
    assert_eq!(queue.len(), 1);
    assert_eq!(queue[0].change, Change::Delete { target });
    assert_eq!(deliver(&mut alice, &mut bob), [APPLIED]);

    // It was on its way after all.
    for event in [original, edit] {
        assert_eq!(
            bob.store.receive(&profile(1), &event, NOW).unwrap(),
            NO_CHANGE
        );
    }
    assert!(bob.conversation(profile(1)).is_empty());
    assert_eq!(bob.store.unread_count(&profile(1)).unwrap(), 0);
}

#[test]
fn everyone_has_one_reaction_that_can_be_taken_back() {
    let (mut alice, mut bob) = alice_and_bob();
    let target = alice.say(profile(2), 1, "party?");
    deliver(&mut alice, &mut bob);
    let reactions = |person: &Person, with: u8| -> Vec<(u8, String)> {
        let messages = person.conversation(profile(with));
        let mut found: Vec<_> = messages[0]
            .reactions
            .iter()
            .map(|r| (u8::from(r.author == profile(2)) + 1, r.reaction.clone()))
            .collect();
        found.sort();
        found
    };

    for reaction in ["👍", "🎉"] {
        bob.store
            .react(&profile(1), target, Some(reaction.into()), NOW)
            .unwrap();
    }
    alice
        .store
        .react(&profile(2), target, Some("❤".into()), NOW)
        .unwrap();
    deliver(&mut bob, &mut alice);
    deliver(&mut alice, &mut bob);
    let expected = [(1, "❤".to_owned()), (2, "🎉".to_owned())];
    assert_eq!(reactions(&alice, 2), expected);
    assert_eq!(reactions(&bob, 1), expected);

    bob.store.react(&profile(1), target, None, NOW).unwrap();
    deliver(&mut bob, &mut alice);
    assert_eq!(reactions(&alice, 2), expected[..1]);

    let unknown = event(Change::Reaction {
        target: by(1, 99),
        revision: 1,
        reaction: Some("👍".into()),
    });
    assert_eq!(
        alice.store.receive(&profile(2), &unknown, NOW).unwrap(),
        ReceiveOutcome::Rejected(Rejection::UnknownMessage)
    );
}

#[test]
fn status_goes_from_waiting_to_delivered_to_read() {
    let (mut alice, mut bob) = alice_and_bob();
    let target = alice.say(profile(2), 1, "hello");
    alice.say(profile(2), 2, "are you there?");
    let status = |alice: &Person| {
        let message = alice.store.message(&profile(2), target).unwrap();
        message.unwrap().status
    };
    assert_eq!(status(&alice), MessageStatus::Waiting);
    deliver(&mut alice, &mut bob);
    assert_eq!(status(&alice), MessageStatus::Delivered);

    assert_eq!(bob.store.unread_count(&profile(1)).unwrap(), 2);
    let first = bob.conversation(profile(1))[0].position;
    assert_eq!(bob.store.mark_read(&profile(1), first, NOW).unwrap(), 1);
    assert_eq!(bob.store.mark_read(&profile(1), first, NOW).unwrap(), 0);
    assert_eq!(bob.store.unread_count(&profile(1)).unwrap(), 1);
    assert_eq!(deliver(&mut bob, &mut alice), [APPLIED]);

    let alice = alice.reopen();
    assert_eq!(status(&alice), MessageStatus::Read);
    assert_eq!(
        alice.conversation(profile(2))[1].status,
        MessageStatus::Delivered
    );
}

#[test]
fn what_is_read_is_not_told_if_the_owner_does_not_want_it() {
    let (mut alice, mut bob) = alice_and_bob();
    let target = alice.say(profile(2), 1, "hello");
    deliver(&mut alice, &mut bob);
    assert!(bob.store.read_receipts().unwrap());
    bob.store.set_read_receipts(false).unwrap();

    let position = bob.conversation(profile(1))[0].position;
    assert_eq!(bob.store.mark_read(&profile(1), position, NOW).unwrap(), 1);

    // Read here, and nothing is said about it.
    assert_eq!(bob.store.unread_count(&profile(1)).unwrap(), 0);
    assert!(bob.queue(profile(1)).is_empty());
    let message = alice.store.message(&profile(2), target).unwrap().unwrap();
    assert_eq!(message.status, MessageStatus::Delivered);
    assert!(!bob.reopen().store.read_receipts().unwrap());
}

#[test]
fn a_lost_confirmation_does_not_undo_the_read_state() {
    let (mut alice, mut bob) = alice_and_bob();
    alice.say(profile(2), 1, "hello");
    let sent = alice.queue(profile(2)).remove(0);
    let _ = bob.store.receive(&profile(1), &sent, NOW).unwrap();
    let position = bob.conversation(profile(1))[0].position;
    bob.store.mark_read(&profile(1), position, NOW).unwrap();
    deliver(&mut bob, &mut alice);
    assert_eq!(alice.queue(profile(2)).len(), 1);
    alice.store.acknowledge(&profile(2), sent.id).unwrap();
    assert_eq!(
        alice.conversation(profile(2))[0].status,
        MessageStatus::Read
    );
}

#[test]
fn many_messages_are_marked_as_read_in_parts() {
    let (mut alice, mut bob) = alice_and_bob();
    let count = MAX_READ_MESSAGES + 1;
    for number in 0..count {
        let id =
            connect_store::MessageId::from_bytes(u128::try_from(number).unwrap().to_be_bytes());
        let event = event(Change::Message {
            id,
            content: MessageContent::text("hello"),
        });
        let _ = bob.store.receive(&profile(1), &event, NOW).unwrap();
        alice
            .store
            .send_message(&profile(2), id, MessageContent::text("hello"), NOW)
            .unwrap();
    }
    let last = bob.conversation(profile(1)).last().unwrap().position;
    assert_eq!(bob.store.mark_read(&profile(1), last, NOW).unwrap(), count);
    assert_eq!(deliver(&mut bob, &mut alice), [APPLIED, APPLIED]);
    let mut messages = alice.conversation(profile(2));
    messages.extend(
        alice
            .store
            .messages(&profile(2), PageStart::Before(messages[0].position), 200)
            .unwrap(),
    );
    assert_eq!(messages.len(), count);
    assert!(messages.iter().all(|m| m.status == MessageStatus::Read));
}

#[test]
fn a_conversation_is_read_in_pages() {
    let (mut alice, _) = alice_and_bob();
    alice.approve(3);
    for number in 0..7 {
        alice.say(profile(2), number, &number.to_string());
        alice.say(profile(3), number, "other conversation");
    }
    let page = |start, limit| alice.store.messages(&profile(2), start, limit).unwrap();
    let texts =
        |page: &[Message]| -> String { page.iter().map(|m| m.content.text.as_str()).collect() };

    let newest = page(PageStart::Newest, 3);
    assert_eq!(texts(&newest), "456");
    let older = page(PageStart::Before(newest[0].position), 3);
    assert_eq!(texts(&older), "123");
    let oldest = page(PageStart::Before(older[0].position), 3);
    assert_eq!(texts(&oldest), "0");
    assert!(page(PageStart::Before(oldest[0].position), 3).is_empty());
    assert_eq!(texts(&page(PageStart::After(oldest[0].position), 2)), "12");
    assert!(page(PageStart::After(newest[2].position), 3).is_empty());
    assert!(page(PageStart::Newest, 0).is_empty());
    assert_eq!(page(PageStart::Newest, usize::MAX).len(), 7);
}

#[test]
fn invalid_content_is_refused_from_both_sides() {
    let named = |name: &str| MessageContent {
        attachments: vec![Attachment {
            file_name: name.into(),
            ..attachment("x")
        }],
        ..MessageContent::default()
    };
    let cases = [
        (MessageContent::default(), InvalidContent::Empty),
        (
            MessageContent::text("x".repeat(MAX_TEXT_LEN + 1)),
            InvalidContent::TextTooLong,
        ),
        (
            MessageContent {
                attachments: vec![attachment("x"); MAX_ATTACHMENTS + 1],
                ..MessageContent::default()
            },
            InvalidContent::TooManyAttachments,
        ),
        (named(""), InvalidContent::FileName),
        (named(".."), InvalidContent::FileName),
        (named("../escape"), InvalidContent::FileName),
        (named("C:\\escape"), InvalidContent::FileName),
        (named("line\nbreak"), InvalidContent::FileName),
        (
            named(&"x".repeat(MAX_FILE_NAME_LEN + 1)),
            InvalidContent::FileName,
        ),
        (
            MessageContent {
                reply_to: Some(by(7, 1)),
                ..MessageContent::text("x")
            },
            InvalidContent::ForeignAuthor,
        ),
    ];
    let (mut alice, _) = alice_and_bob();
    for (content, expected) in cases {
        let sent = alice
            .store
            .send_message(&profile(2), id(1), content.clone(), NOW);
        assert!(matches!(sent, Err(StoreError::InvalidContent(e)) if e == expected));
        let received = alice
            .store
            .receive(&profile(2), &message(1, content), NOW)
            .unwrap();
        assert_eq!(
            received,
            ReceiveOutcome::Rejected(Rejection::Invalid(expected))
        );
    }

    let target = alice.say(profile(2), 1, "text");
    let emptied = alice
        .store
        .edit_message(&profile(2), target, String::new(), NOW);
    assert!(matches!(
        emptied,
        Err(StoreError::InvalidContent(InvalidContent::Empty))
    ));
    for reaction in [String::new(), "x".repeat(MAX_REACTION_LEN + 1)] {
        let result = alice.store.react(&profile(2), target, Some(reaction), NOW);
        assert!(matches!(
            result,
            Err(StoreError::InvalidContent(InvalidContent::Reaction))
        ));
    }
    assert_eq!(alice.texts(profile(2)), ["text"]);
    assert_eq!(alice.queue(profile(2)).len(), 1);
}

#[test]
fn the_largest_message_can_be_sent() {
    let (mut alice, mut bob) = alice_and_bob();
    let content = MessageContent {
        text: "x".repeat(MAX_TEXT_LEN),
        attachments: vec![attachment(&"n".repeat(MAX_FILE_NAME_LEN)); MAX_ATTACHMENTS],
        reply_to: Some(by(2, 5)),
    };
    alice
        .store
        .send_message(&profile(2), id(1), content.clone(), NOW)
        .unwrap();
    assert_eq!(deliver(&mut alice, &mut bob), [APPLIED]);
    assert_eq!(bob.conversation(profile(1))[0].content, content);
}

#[test]
fn extreme_numbers_from_a_peer_are_harmless() {
    let (mut alice, _) = alice_and_bob();
    let mut first = message(1, MessageContent::text("hello"));
    first.sent_at = u64::MAX;
    assert_eq!(
        alice.store.receive(&profile(2), &first, NOW).unwrap(),
        APPLIED
    );
    let target = by(2, 1);
    let last_edit = event(Change::Edit {
        target,
        revision: u32::MAX,
        text: "final".into(),
    });
    assert_eq!(
        alice.store.receive(&profile(2), &last_edit, NOW).unwrap(),
        APPLIED
    );
    assert_eq!(alice.texts(profile(2)), ["final"]);
}

#[test]
fn unreadable_events_are_told_apart() {
    let bytes = message(1, MessageContent::text("hello")).encode();
    assert_eq!(Event::decode(&[]), Err(EventDecodeError::Malformed));
    assert_eq!(
        Event::decode(&bytes[..bytes.len() - 1]),
        Err(EventDecodeError::Malformed)
    );
    assert_eq!(
        Event::decode(&[&bytes[..], &[0]].concat()),
        Err(EventDecodeError::Malformed)
    );
    assert_eq!(
        Event::decode(&vec![1; MAX_EVENT_LEN + 1]),
        Err(EventDecodeError::TooLarge)
    );
    let mut newer = bytes;
    newer[0] = 3;
    assert_eq!(
        Event::decode(&newer),
        Err(EventDecodeError::UnsupportedVersion(3))
    );
}

/// A history of Alice's messages that uses every kind of change.
fn eventful_history() -> (Person, Vec<Event>) {
    let (mut alice, _) = alice_and_bob();
    let with_file = MessageContent {
        text: "caption".into(),
        attachments: vec![attachment("photo.jpg")],
        reply_to: Some(by(1, 1)),
    };
    let first = alice.say(profile(2), 1, "one");
    alice
        .store
        .send_message(&profile(2), id(2), with_file, NOW)
        .unwrap();
    let third = alice.say(profile(2), 3, "three");
    let second = by(1, 2);
    for text in ["one, edited", "one, edited again"] {
        alice
            .store
            .edit_message(&profile(2), first, text.into(), NOW)
            .unwrap();
    }
    alice
        .store
        .edit_message(&profile(2), second, String::new(), NOW)
        .unwrap();
    for reaction in [Some("👍"), None, Some("🎉")] {
        alice
            .store
            .react(&profile(2), first, reaction.map(Into::into), NOW)
            .unwrap();
    }
    let mut events = alice.queue(profile(2));
    alice.store.delete_message(&profile(2), third, NOW).unwrap();
    events.extend(alice.queue(profile(2)).pop());
    assert_eq!(events.len(), 10);
    (alice, events)
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 24,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn any_order_of_arrival_gives_the_same_messages(
        order in Just((0..10).chain(0..10).collect::<Vec<usize>>()).prop_shuffle(),
    ) {
        // Sharing the expensive setup would need a global; this is short enough.
        let (alice, events) = eventful_history();
        let mut bob = Person::new(2);
        bob.approve(1);
        for index in order {
            let outcome = bob.store.receive(&profile(1), &events[index], NOW).unwrap();
            prop_assert!(outcome.should_acknowledge());
        }
        let expected = alice.conversation(profile(2));
        let mut received = bob.conversation(profile(1));
        // Bob never sees a message whose deletion came first.
        for message in expected {
            let found = received.iter().position(|m| m.reference == message.reference);
            match found {
                Some(index) => {
                    let found = received.remove(index);
                    prop_assert_eq!(&found.reactions, &message.reactions);
                    prop_assert_eq!(shared_view(vec![found]), shared_view(vec![message]));
                }
                None => prop_assert!(message.deleted),
            }
        }
        prop_assert!(received.is_empty());
    }
}

#[test]
fn damaged_events_never_cause_a_panic_or_an_error() {
    let (_, events) = eventful_history();
    let (_, mut bob) = alice_and_bob();
    let mut runner = proptest::test_runner::TestRunner::new(ProptestConfig {
        cases: 300,
        failure_persistence: None,
        ..ProptestConfig::default()
    });
    let decoded = std::cell::Cell::new(0);
    let strategy = (
        0..events.len(),
        prop::collection::vec((any::<prop::sample::Index>(), any::<u8>()), 1..4),
    );
    let store = std::cell::RefCell::new(&mut bob.store);
    runner
        .run(&strategy, |(index, changes)| {
            let mut bytes = events[index].encode();
            for (position, value) in changes {
                let position = position.index(bytes.len() - 1) + 1;
                bytes[position] = value;
            }
            if let Ok(event) = Event::decode(&bytes) {
                decoded.set(decoded.get() + 1);
                let mut store = store.borrow_mut();
                let _ = store.receive(&profile(1), &event, NOW).unwrap();
            }
            Ok(())
        })
        .unwrap();
    assert!(decoded.get() > 50, "only {} were readable", decoded.get());
}

#[test]
fn what_has_not_arrived_is_listed_newest_first() {
    let (mut alice, mut bob) = alice_and_bob();
    alice.say(profile(2), 1, "arrives");
    deliver(&mut alice, &mut bob);
    alice.say(profile(2), 2, "waits");
    let taken_back = alice.say(profile(2), 3, "taken back");
    alice.say(profile(2), 4, "waits too");
    alice
        .store
        .delete_message(&profile(2), taken_back, NOW)
        .unwrap();

    let waiting = alice.store.waiting_messages(10).unwrap();

    let texts = waiting.into_iter().map(|message| message.content.text);
    assert_eq!(texts.collect::<Vec<_>>(), ["waits too", "waits"]);
    assert!(bob.store.waiting_messages(10).unwrap().is_empty());
}

#[test]
fn a_cleared_conversation_stays_empty_on_this_device_only() {
    let (mut alice, mut bob) = alice_and_bob();
    let first = alice.say(profile(2), 1, "first");
    let original = alice.queue(profile(2)).remove(0);
    assert_eq!(deliver(&mut alice, &mut bob), [APPLIED]);
    // A deletion that has not left yet, and a message that has not.
    alice.store.delete_message(&profile(2), first, NOW).unwrap();
    alice.say(profile(2), 2, "not sent yet");

    alice.store.clear_conversation(&profile(2)).unwrap();

    assert!(alice.conversation(profile(2)).is_empty());
    let found = alice.store.search("sent", None, None, 10).unwrap();
    assert!(found.is_empty());
    // The deletion still goes, the unsent message never does.
    let queue = alice.queue(profile(2));
    assert_eq!(queue.len(), 1);
    assert_eq!(queue[0].change, Change::Delete { target: first });
    assert_eq!(bob.texts(profile(1)), ["first"]);

    // What arrives again brings nothing back, on either side.
    bob.store.clear_conversation(&profile(1)).unwrap();
    assert_eq!(
        bob.store.receive(&profile(1), &original, NOW).unwrap(),
        NO_CHANGE
    );
    assert!(bob.conversation(profile(1)).is_empty());
    assert_eq!(bob.store.unread_count(&profile(1)).unwrap(), 0);

    // The conversation goes on.
    alice.say(profile(2), 3, "after");
    deliver(&mut alice, &mut bob);
    assert_eq!(bob.texts(profile(1)), ["after"]);
    assert_eq!(alice.reopen().texts(profile(2)), ["after"]);
}

#[test]
fn both_sides_see_the_same_pin_and_the_newer_one_wins() {
    let (mut alice, mut bob) = alice_and_bob();
    let first = alice.say(profile(2), 1, "first");
    let second = alice.say(profile(2), 2, "second");
    deliver(&mut alice, &mut bob);
    let pin = |person: &mut Person, with: u8, target| {
        person
            .store
            .pin_message(&profile(with), target, NOW)
            .unwrap();
    };
    let pinned = |person: &Person, with: u8| person.store.pinned(&profile(with)).unwrap();

    pin(&mut alice, 2, Some(first));
    assert_eq!(deliver(&mut alice, &mut bob), [APPLIED]);
    assert_eq!(pinned(&bob, 1), Some(first));

    // Both at once: the two devices agree on one of them.
    pin(&mut alice, 2, Some(second));
    pin(&mut bob, 1, None);
    deliver(&mut alice, &mut bob);
    deliver(&mut bob, &mut alice);
    assert_eq!(pinned(&alice, 2), pinned(&bob, 1));

    pin(&mut bob, 1, Some(second));
    deliver(&mut bob, &mut alice);
    assert_eq!(pinned(&alice.reopen(), 2), Some(second));

    let unknown = bob.store.pin_message(&profile(1), Some(by(1, 9)), NOW);
    assert!(matches!(unknown, Err(StoreError::UnknownMessage)));
    let foreign = event(Change::Pin {
        target: Some(by(3, 1)),
        revision: 99,
    });
    let outcome = bob.store.receive(&profile(1), &foreign, NOW).unwrap();
    assert!(matches!(outcome, ReceiveOutcome::Rejected(_)));
}

#[test]
fn a_message_can_ask_to_make_no_sound() {
    let (mut alice, mut bob) = alice_and_bob();
    let loud = alice.say(profile(2), 1, "loud");
    let quiet = alice.say(profile(2), 2, "quiet");
    alice.store.set_quiet(&profile(2), quiet).unwrap();
    let waiting = alice.queue(profile(2));
    let flags: Vec<_> = waiting
        .iter()
        .map(|event| alice.store.is_quiet(&profile(2), event.id).unwrap())
        .collect();
    assert_eq!(flags, [false, true]);

    deliver(&mut alice, &mut bob);
    // What arrives is marked by whoever hands it over.
    bob.store.set_quiet(&profile(1), quiet).unwrap();
    let seen: Vec<_> = bob
        .conversation(profile(1))
        .iter()
        .map(|message| (message.reference, message.quiet))
        .collect();
    assert_eq!(seen, [(loud, false), (quiet, true)]);
}
