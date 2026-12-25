//! The delivery queue.

use connect_store::{
    Change, ContactState, Event, EventId, FIRST_RETRY_DELAY_SECS, MAX_RETRY_DELAY_SECS,
    MessageStatus, StoreError,
};

use crate::{NOW, Person, alice_and_bob, profile, record};

fn queued_texts(events: &[Event]) -> Vec<&str> {
    let text = |event| match event {
        &Event {
            change: Change::Message { ref content, .. },
            ..
        } => content.text.as_str(),
        _ => "not a message",
    };
    events.iter().map(text).collect()
}

#[test]
fn events_wait_in_order_until_confirmed() {
    let (mut alice, _) = alice_and_bob();
    for (number, text) in [(3, "a"), (1, "b"), (2, "c")] {
        alice.say(profile(2), number, text);
    }
    let events = alice.queue(profile(2));
    assert_eq!(queued_texts(&events), ["a", "b", "c"]);
    // Asking is not sending: nothing changes.
    assert_eq!(alice.queue(profile(2)), events);
    assert_eq!(alice.store.outgoing(&profile(2), 2).unwrap(), events[..2]);

    // Confirmations may come in another order.
    assert!(alice.store.acknowledge(&profile(2), events[1].id).unwrap());
    let alice = alice.reopen();
    assert_eq!(queued_texts(&alice.queue(profile(2))), ["a", "c"]);
    let status: Vec<_> = alice
        .conversation(profile(2))
        .iter()
        .map(|m| m.status)
        .collect();
    assert_eq!(
        status,
        [
            MessageStatus::Waiting,
            MessageStatus::Delivered,
            MessageStatus::Waiting
        ]
    );
}

#[test]
fn only_the_recipient_can_confirm_and_only_once() {
    let (mut alice, _) = alice_and_bob();
    alice.approve(3);
    alice.say(profile(2), 1, "for Bob");
    let event = alice.queue(profile(2))[0].id;
    let mut confirm = |by: u8, event| alice.store.acknowledge(&profile(by), event);

    assert!(!confirm(3, event).unwrap());
    assert!(matches!(confirm(4, event), Err(StoreError::UnknownContact)));
    assert!(!confirm(2, EventId::generate().unwrap()).unwrap());
    assert!(confirm(2, event).unwrap());
    assert!(!confirm(2, event).unwrap());
    assert!(alice.queue(profile(2)).is_empty());
}

#[test]
fn contacts_have_separate_queues() {
    let (mut alice, _) = alice_and_bob();
    alice.approve(3);
    alice.approve(4);
    alice.say(profile(2), 1, "for Bob");
    alice.say(profile(3), 1, "for Carol");
    assert_eq!(queued_texts(&alice.queue(profile(2))), ["for Bob"]);
    assert_eq!(queued_texts(&alice.queue(profile(3))), ["for Carol"]);
    assert_eq!(
        alice.store.contacts_due(NOW).unwrap(),
        [profile(2), profile(3)]
    );

    alice.store.sending_failed(&profile(2), NOW).unwrap();
    assert_eq!(alice.store.contacts_due(NOW).unwrap(), [profile(3)]);
}

#[test]
fn waiting_times_double_up_to_a_limit() {
    let (mut alice, _) = alice_and_bob();
    alice.say(profile(2), 1, "hello");
    let mut now = NOW;
    let mut waits = Vec::new();
    for _ in 0..80 {
        let next = alice.store.sending_failed(&profile(2), now).unwrap();
        waits.push(next - now);
        now = next;
    }
    assert_eq!(waits[0], FIRST_RETRY_DELAY_SECS);
    assert_eq!(waits[1], 2 * FIRST_RETRY_DELAY_SECS);
    assert_eq!(waits[2], 4 * FIRST_RETRY_DELAY_SECS);
    assert!(waits.is_sorted());
    assert_eq!(waits[79], MAX_RETRY_DELAY_SECS);
}

#[test]
fn a_failed_contact_becomes_due_again_in_time() {
    let (mut alice, _) = alice_and_bob();
    alice.say(profile(2), 1, "hello");
    let next = alice.store.sending_failed(&profile(2), NOW).unwrap();
    let mut alice = alice.reopen();
    let due = |alice: &Person, now| !alice.store.contacts_due(now).unwrap().is_empty();
    assert!(!due(&alice, NOW));
    assert!(!due(&alice, next - 1));
    assert!(due(&alice, next));

    // The user's clock was wrong by years and is now right.
    assert!(due(&alice, NOW - 100_000_000));

    alice.store.retry_now(&profile(2)).unwrap();
    assert!(due(&alice, NOW));

    // A new device may be reachable where the old one was not.
    alice.store.sending_failed(&profile(2), NOW).unwrap();
    assert!(!due(&alice, NOW));
    let _ = alice.store.update_device_record(&record(2, 2)).unwrap();
    assert!(due(&alice, NOW));

    // So does any confirmation.
    alice.say(profile(2), 2, "still there?");
    alice.store.sending_failed(&profile(2), NOW).unwrap();
    let first = alice.queue(profile(2))[0].id;
    alice.store.acknowledge(&profile(2), first).unwrap();
    assert!(due(&alice, NOW));
}

#[test]
fn the_queue_of_a_blocked_contact_waits() {
    let (mut alice, _) = alice_and_bob();
    alice.say(profile(2), 1, "hello");
    let set_state = |alice: &mut Person, state| {
        alice.store.set_contact_state(&profile(2), state).unwrap();
    };
    set_state(&mut alice, ContactState::Blocked);
    assert!(alice.store.contacts_due(NOW).unwrap().is_empty());
    assert!(alice.queue(profile(2)).is_empty());
    set_state(&mut alice, ContactState::Approved);
    assert_eq!(alice.store.contacts_due(NOW).unwrap(), [profile(2)]);
    assert_eq!(queued_texts(&alice.queue(profile(2))), ["hello"]);
}
