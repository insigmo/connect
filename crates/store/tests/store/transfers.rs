//! States of attached files, followed invites and addresses.

use connect_core::{contact_request::RequestState, identity::RecordDecision, invite::Invite};
use connect_store::{
    AddContactOutcome, Attachment, ContactState, FollowState, MAX_RETRY_DELAY_SECS, MessageContent,
    MessageRef, StoreError,
};
use connect_store::{DEFAULT_INCOMING_FILE_LIMIT, FileState};

use crate::{
    NOW, Person, alice_and_bob, attachment, deliver, id, invite_address, key, profile, record,
};

fn send_file(from: &mut Person, to: u8, number: u8, file: Attachment) -> MessageRef {
    let content = MessageContent {
        attachments: vec![file],
        ..MessageContent::default()
    };
    from.store
        .send_message(&profile(to), id(number), content, NOW)
        .unwrap();
    from.reference(number)
}

fn states(person: &Person, with: u8) -> Vec<FileState> {
    let messages = person.conversation(profile(with)).into_iter();
    messages.flat_map(|message| message.file_states).collect()
}

#[test]
fn a_received_file_is_wanted_until_it_arrives() {
    let (mut alice, mut bob) = alice_and_bob();
    let file = attachment("plan.pdf");
    let message = send_file(&mut alice, 2, 1, file.clone());
    assert_eq!(states(&alice, 2), [FileState::Available]);
    assert!(
        alice
            .store
            .is_file_offered(&profile(2), &file.hash)
            .unwrap()
    );
    let _ = deliver(&mut alice, &mut bob);

    let mut bob = bob.reopen();
    let wanted = bob.store.next_wanted_file(&profile(1)).unwrap().unwrap();
    assert_eq!((wanted.hash, wanted.size), (file.hash, file.size));
    assert!(!wanted.is_shared);
    // Someone has to connect even though Bob's own queue is empty.
    assert!(bob.queue(profile(1)).is_empty());
    assert_eq!(bob.store.contacts_due(NOW).unwrap(), [profile(1)]);
    assert_eq!(
        bob.store
            .messages_waiting_for(&profile(1), &file.hash)
            .unwrap(),
        [message]
    );
    // Bob does not offer what Alice sent.
    assert!(!bob.store.is_file_offered(&profile(1), &file.hash).unwrap());

    let arrived = |bob: &mut Person| bob.store.file_arrived(&profile(1), message, &file.hash);
    assert!(arrived(&mut bob).unwrap());
    assert!(!arrived(&mut bob).unwrap());
    assert_eq!(states(&bob, 1), [FileState::Available]);
    assert_eq!(bob.store.next_wanted_file(&profile(1)).unwrap(), None);
    assert!(bob.store.contacts_due(NOW).unwrap().is_empty());

    // Lost files are fetched again if someone else has them.
    assert!(
        bob.store
            .file_lost(&profile(1), message, &file.hash)
            .unwrap()
    );
    assert_eq!(states(&bob, 1), [FileState::Waiting]);
    assert!(
        alice
            .store
            .file_lost(&profile(2), message, &file.hash)
            .unwrap()
    );
    assert_eq!(states(&alice, 2), [FileState::Failed]);
    assert!(
        !alice
            .store
            .is_file_offered(&profile(2), &file.hash)
            .unwrap()
    );
}

#[test]
fn a_file_is_shared_only_within_one_conversation() {
    let (mut alice, mut bob) = alice_and_bob();
    let mut carol = Person::new(3);
    carol.approve(2);
    bob.approve(3);
    let file = attachment("plan.pdf");
    let first = send_file(&mut alice, 2, 1, file.clone());
    let _ = deliver(&mut alice, &mut bob);
    bob.store
        .file_arrived(&profile(1), first, &file.hash)
        .unwrap();

    let is_shared = |bob: &Person, with: u8| {
        let wanted = bob.store.next_wanted_file(&profile(with)).unwrap();
        wanted.unwrap().is_shared
    };
    send_file(&mut alice, 2, 2, file.clone());
    let _ = deliver(&mut alice, &mut bob);
    assert!(is_shared(&bob, 1));
    send_file(&mut carol, 2, 1, file.clone());
    let _ = deliver(&mut carol, &mut bob);
    assert!(!is_shared(&bob, 3));

    // What Bob has sent counts once Carol knows about it.
    send_file(&mut bob, 3, 9, file.clone());
    assert!(!is_shared(&bob, 3));
    let _ = deliver(&mut bob, &mut carol);
    assert!(is_shared(&bob, 3));

    // After a deletion the file may be there only because of another message.
    bob.store
        .delete_message(&profile(3), bob.reference(9), NOW)
        .unwrap();
    assert!(!is_shared(&bob, 3));
}

#[test]
fn files_above_the_limit_wait_for_the_user() {
    let (mut alice, mut bob) = alice_and_bob();
    let file_of = |name: &str, size| Attachment {
        size,
        ..attachment(name)
    };
    assert_eq!(
        bob.store.incoming_file_limit().unwrap(),
        DEFAULT_INCOMING_FILE_LIMIT
    );
    bob.store.set_incoming_file_limit(10).unwrap();
    let mut bob = bob.reopen();
    let sizes = [10, 11, 12, u64::MAX];
    for (number, size) in (1..).zip(sizes) {
        send_file(&mut alice, 2, number, file_of(&format!("{size}"), size));
    }
    let _ = deliver(&mut alice, &mut bob);
    let (waiting, large) = (FileState::Waiting, FileState::TooLarge);
    assert_eq!(states(&bob, 1), [waiting, large, large, large]);

    bob.store.set_incoming_file_limit(11).unwrap();
    assert_eq!(states(&bob, 1), [waiting, waiting, large, large]);
    let (message, hash) = (alice.reference(3), attachment("12").hash);
    assert!(bob.store.request_file(&profile(1), message, &hash).unwrap());
    assert_eq!(states(&bob, 1), [waiting, waiting, waiting, large]);
    bob.store.file_failed(&profile(1), &hash).unwrap();
    assert_eq!(states(&bob, 1)[2], FileState::Failed);
    assert!(bob.store.request_file(&profile(1), message, &hash).unwrap());
    assert!(!bob.store.request_file(&profile(1), message, &hash).unwrap());
}

#[test]
fn a_followed_invite_is_asked_about_until_the_answer() {
    let mut alice = Person::new(1);
    let invite = Invite::one_time(&key(2), invite_address(9), None, NOW).unwrap();
    let own = Invite::one_time(&key(1), invite_address(9), None, NOW).unwrap();
    let refused = alice.store.follow_invite(&own, "Me", NOW);
    assert!(matches!(refused, Err(StoreError::OwnProfile)));
    alice.store.follow_invite(&invite, "Bob", NOW).unwrap();

    let mut alice = alice.reopen();
    let entry = |alice: &Person, now| alice.store.followed_invites(now).unwrap().remove(0);
    assert_eq!(entry(&alice, NOW).invite, invite);
    assert_eq!(entry(&alice, NOW).next_attempt_at, 0);
    let mut last = NOW;
    for _ in 0..20 {
        let next = alice.store.invite_unanswered(&profile(2), NOW).unwrap();
        assert!(next > last || next == NOW + MAX_RETRY_DELAY_SECS);
        assert_eq!(entry(&alice, NOW).next_attempt_at, next);
        last = next;
    }
    // The clock was set back.
    assert_eq!(entry(&alice, 5).next_attempt_at, 5);
    alice.store.retry_all_now().unwrap();
    assert_eq!(entry(&alice, NOW).next_attempt_at, 0);

    // An answer to an earlier invite does not end the later one.
    let newer = Invite::one_time(&key(2), invite_address(9), None, NOW).unwrap();
    alice.store.follow_invite(&newer, "Bob", NOW).unwrap();
    alice
        .store
        .stop_asking(&invite, FollowState::Refused)
        .unwrap();
    assert_eq!(entry(&alice, NOW).state, FollowState::Asking);
    alice
        .store
        .stop_asking(&newer, FollowState::Refused)
        .unwrap();
    assert_eq!(entry(&alice, NOW).state, FollowState::Refused);
    assert!(alice.store.forget_followed_invite(&profile(2)).unwrap());
    assert!(!alice.store.forget_followed_invite(&profile(2)).unwrap());
}

#[test]
fn an_introduction_makes_an_approved_contact_with_an_address() {
    let mut alice = Person::new(1);
    let invite = Invite::one_time(&key(2), invite_address(9), None, NOW).unwrap();
    alice.store.follow_invite(&invite, "Bob", NOW).unwrap();
    let introduce = |alice: &mut Person, generation, address| {
        let device = record(2, generation);
        let store = &mut alice.store;
        store
            .complete_introduction(&device, "Bob", address, NOW)
            .unwrap()
    };
    let address = |alice: &Person| alice.store.contact_address(&profile(2)).unwrap();
    let outcome = introduce(&mut alice, 2, Some("here"));
    assert_eq!(outcome, AddContactOutcome::Added);
    assert!(alice.store.followed_invites(NOW).unwrap().is_empty());
    assert_eq!(address(&alice).as_deref(), Some("here"));

    alice
        .store
        .set_contact_state(&profile(2), ContactState::Blocked)
        .unwrap();
    let outcome = introduce(&mut alice, 1, Some("the old place"));
    assert_eq!(
        outcome,
        AddContactOutcome::AlreadyKnown(RecordDecision::Outdated)
    );
    let contact = alice.store.contact(&profile(2)).unwrap().unwrap();
    assert_eq!(contact.state, ContactState::Approved);
    assert_eq!(address(&alice).as_deref(), Some("here"));

    // The address belongs to the device.
    let _ = alice.store.update_device_record(&record(2, 3)).unwrap();
    assert_eq!(address(&alice), None);
    alice
        .store
        .set_contact_address(&profile(2), "there")
        .unwrap();
    assert_eq!(address(&alice.reopen()).as_deref(), Some("there"));
}

#[test]
fn removing_a_contact_forgets_their_approval() {
    let (mut alice, _) = alice_and_bob();
    let invite = Invite::permanent(&key(1), invite_address(9), None, None).unwrap();
    let mut requests = alice.store.contact_requests().unwrap();
    requests.invites_mut().register(&invite).unwrap();
    for seed in [2, 3] {
        let _ = requests
            .receive(profile(seed), "Guest", invite.secret(), NOW)
            .unwrap();
        assert!(requests.approve(profile(seed)));
    }
    alice.store.save_contact_requests(&requests).unwrap();
    alice.store.remove_contact(&profile(2)).unwrap();
    let requests = alice.store.contact_requests().unwrap();
    assert_eq!(requests.requests().len(), 1);
    assert_eq!(requests.requests()[0].profile(), profile(3));
    assert_eq!(requests.requests()[0].state(), RequestState::Approved);
}

#[test]
fn the_superseding_record_is_the_owners_own() {
    let mut alice = Person::new(1);
    assert_eq!(alice.store.superseding_record().unwrap(), None);
    let foreign = alice.store.save_superseding_record(&record(2, 5));
    assert!(matches!(foreign, Err(StoreError::WrongOwner)));
    alice.store.save_superseding_record(&record(1, 5)).unwrap();
    let stored = alice.reopen().store.superseding_record().unwrap();
    assert_eq!(stored, Some(record(1, 5)));
}
