//! Contacts and invites.

use connect_core::{
    contact_request::{Admission, ContactRequests, RequestState},
    identity::{DeviceRecord, RecordDecision},
    invite::{Invite, InviteBook, InviteRefusal},
};
use connect_store::{
    AddContactOutcome, Change, ContactState, Event, EventId, InvalidContent, MAX_CONTACT_NAME_LEN,
    MessageContent, ReceiveOutcome, Rejection, StoreError,
};

use crate::{NOW, Person, alice_and_bob, deliver, id, invite_address, key, node, profile, record};

#[test]
fn a_contact_is_stored_with_everything_known_about_them() {
    let mut alice = Person::new(1);
    let outcome = alice
        .store
        .add_contact(&record(2, 5), "Боб", ContactState::Request, NOW)
        .unwrap();
    assert_eq!(outcome, AddContactOutcome::Added);

    let mut alice = alice.reopen();
    let contact = alice.store.contact(&profile(2)).unwrap().unwrap();
    assert_eq!(contact.profile, profile(2));
    assert_eq!(contact.name, "Боб");
    assert_eq!(contact.state, ContactState::Request);
    assert_eq!(contact.device, record(2, 5));
    assert_eq!(contact.added_at, NOW);
    assert_eq!(alice.store.contact(&profile(3)).unwrap(), None);

    alice
        .store
        .set_contact_state(&profile(2), ContactState::Blocked)
        .unwrap();
    alice.store.rename_contact(&profile(2), "Bob").unwrap();
    let contacts = alice.store.contacts().unwrap();
    assert_eq!(contacts.len(), 1);
    assert_eq!(contacts[0].state, ContactState::Blocked);
    assert_eq!(contacts[0].name, "Bob");
}

#[test]
fn only_a_newer_device_record_replaces_the_known_one() {
    let mut alice = Person::new(1);
    let _ = alice
        .store
        .add_contact(&record(2, 5), "Bob", ContactState::Approved, NOW)
        .unwrap();
    let other_device = DeviceRecord::issue(&key(2), node(77), 5, NOW);
    let moved = DeviceRecord::issue(&key(2), node(77), 6, NOW);

    let mut update = |device: &DeviceRecord| {
        let decision = alice.store.update_device_record(device).unwrap();
        let known = alice.store.contact(&profile(2)).unwrap().unwrap().device;
        (decision, known)
    };
    let known = record(2, 5);
    assert_eq!(
        update(&known),
        (RecordDecision::AlreadyKnown, known.clone())
    );
    assert_eq!(
        update(&record(2, 4)),
        (RecordDecision::Outdated, known.clone())
    );
    assert_eq!(update(&other_device), (RecordDecision::Conflict, known));
    assert_eq!(update(&moved), (RecordDecision::Replace, moved.clone()));

    assert!(matches!(
        alice.store.update_device_record(&record(3, 1)),
        Err(StoreError::UnknownContact)
    ));
    let alice = alice.reopen();
    let known = alice.store.contact(&profile(2)).unwrap().unwrap().device;
    assert_eq!(known, moved);
}

#[test]
fn adding_a_known_contact_does_not_lift_a_block() {
    let mut alice = Person::new(1);
    let _ = alice
        .store
        .add_contact(&record(2, 1), "Bob", ContactState::Blocked, NOW)
        .unwrap();
    let outcome = alice
        .store
        .add_contact(&record(2, 2), "Bobby", ContactState::Approved, NOW)
        .unwrap();
    assert_eq!(
        outcome,
        AddContactOutcome::AlreadyKnown(RecordDecision::Replace)
    );
    let contact = alice.store.contact(&profile(2)).unwrap().unwrap();
    assert_eq!(contact.state, ContactState::Blocked);
    assert_eq!(contact.name, "Bob");
    assert_eq!(contact.device, record(2, 2));
}

#[test]
fn unusable_contacts_are_refused() {
    let mut alice = Person::new(1);
    let mut add = |seed: u8, name: &str| {
        alice
            .store
            .add_contact(&record(seed, 1), name, ContactState::Approved, NOW)
            .unwrap_err()
    };
    assert!(matches!(add(1, "Me"), StoreError::OwnProfile));
    for name in [String::new(), "x".repeat(MAX_CONTACT_NAME_LEN + 1)] {
        assert!(matches!(
            add(2, &name),
            StoreError::InvalidContent(InvalidContent::ContactName)
        ));
    }
    assert!(alice.store.contacts().unwrap().is_empty());
}

#[test]
fn nothing_is_exchanged_before_approval_or_after_blocking() {
    let (mut alice, mut bob) = alice_and_bob();
    for state in [ContactState::Request, ContactState::Blocked] {
        alice.say(profile(2), 1, "hello");
        bob.store.set_contact_state(&profile(1), state).unwrap();

        // Not confirmed, so Alice keeps the message.
        let rejected = ReceiveOutcome::Rejected(Rejection::NotApproved);
        assert_eq!(deliver(&mut alice, &mut bob), [rejected]);
        assert_eq!(alice.queue(profile(2)).len(), 1);
        assert!(bob.conversation(profile(1)).is_empty());
        assert!(matches!(
            bob.store
                .send_message(&profile(1), id(9), MessageContent::text("hi"), NOW),
            Err(StoreError::ContactNotApproved)
        ));

        // It arrives after approval.
        bob.store
            .set_contact_state(&profile(1), ContactState::Approved)
            .unwrap();
        assert_eq!(deliver(&mut alice, &mut bob), [ReceiveOutcome::Applied]);
        assert_eq!(bob.texts(profile(1)), ["hello"]);
        bob.store.remove_contact(&profile(1)).unwrap();
        bob.approve(1);
        alice.store.remove_contact(&profile(2)).unwrap();
        alice.approve(2);
    }
}

#[test]
fn a_strangers_event_is_not_stored_or_confirmed() {
    let mut alice = Person::new(1);
    let event = Event {
        id: EventId::generate().unwrap(),
        sent_at: NOW,
        change: Change::Message {
            id: id(1),
            content: MessageContent::text("buy now"),
        },
    };
    let outcome = alice.store.receive(&profile(5), &event, NOW).unwrap();
    assert_eq!(outcome, ReceiveOutcome::Rejected(Rejection::UnknownContact));
    assert!(!outcome.should_acknowledge());
}

#[test]
fn removing_a_contact_removes_the_conversation_and_queue() {
    let (mut alice, _) = alice_and_bob();
    alice.say(profile(2), 1, "remember this");
    alice.store.remove_contact(&profile(2)).unwrap();
    assert!(matches!(
        alice.store.outgoing(&profile(2), 10),
        Err(StoreError::UnknownContact)
    ));
    alice.approve(2);
    assert!(alice.conversation(profile(2)).is_empty());
    assert!(alice.queue(profile(2)).is_empty());
    let found = alice.store.search("remember", None, None, 10).unwrap();
    assert!(found.is_empty());
}

#[test]
fn a_used_invite_and_its_request_survive_reopening_together() {
    let mut alice = Person::new(1);
    let mut requests = alice.store.contact_requests().unwrap();
    assert_eq!(requests, ContactRequests::new(InviteBook::new(profile(1))));
    let invite = Invite::one_time(&key(1), invite_address(9), None, NOW).unwrap();
    requests.invites_mut().register(&invite).unwrap();
    alice.store.save_contact_requests(&requests).unwrap();

    let mut alice = alice.reopen();
    let mut requests = alice.store.contact_requests().unwrap();
    let mut ask = |seed| requests.receive(profile(seed), "Боб", invite.secret(), NOW);
    assert_eq!(ask(2), Ok(Admission::Waiting));
    alice.store.save_contact_requests(&requests).unwrap();

    let alice = alice.reopen();
    let mut requests = alice.store.contact_requests().unwrap();
    assert_eq!(requests.requests()[0].profile(), profile(2));
    assert_eq!(requests.requests()[0].state(), RequestState::Waiting);
    // The same person may ask again, another one may not use the invite.
    let mut ask = |seed| requests.receive(profile(seed), "Боб", invite.secret(), NOW);
    assert_eq!(ask(2), Ok(Admission::Waiting));
    assert_eq!(ask(3), Err(InviteRefusal::AlreadyUsed.into()));
}
