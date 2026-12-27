//! Notes about a move of the profile, and the collected pieces of one.

use connect_core::content_store::ContentHash;
use connect_store::{DatabaseKey, Staging, Store, StoreError};

use crate::{NOW, Person, alice_and_bob, database_key, profile};

fn due(person: &Person) -> Vec<connect_core::identity::ProfileId> {
    person.store.contacts_due(NOW).unwrap()
}

#[test]
fn contacts_are_due_until_they_know_the_new_device() {
    let (mut alice, _) = alice_and_bob();
    alice.approve(3);
    assert!(due(&alice).is_empty());
    alice.store.announce_device().unwrap();
    assert_eq!(due(&alice), [profile(2), profile(3)]);

    // An attempt that failed only waits, also after a restart.
    alice.store.sending_failed(&profile(3), NOW).unwrap();
    let mut alice = alice.reopen();
    assert_eq!(due(&alice), [profile(2)]);
    alice.store.contact_informed(&profile(2)).unwrap();
    assert!(due(&alice).is_empty());
    let later = alice.store.contacts_due(NOW + 3600).unwrap();
    assert_eq!(later, [profile(3)]);

    // Nobody is told who may not know it.
    let blocked = connect_store::ContactState::Blocked;
    alice.store.set_contact_state(&profile(3), blocked).unwrap();
    assert!(alice.store.contacts_due(NOW + 3600).unwrap().is_empty());
}

#[test]
fn a_move_is_remembered_and_stays_on_the_device() {
    let mut alice = Person::new(1);
    assert!(alice.store.outgoing_move().unwrap().is_none());
    alice.store.save_outgoing_move(b"to the new phone").unwrap();
    let mut alice = alice.reopen();
    let stored = alice.store.outgoing_move().unwrap().unwrap();
    assert_eq!(stored.as_slice(), b"to the new phone");

    let mut pieces = Vec::new();
    let export = |piece| pieces.push(Ok::<_, StoreError>(piece));
    alice.store.export(&[], export).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let copy = Store::import(&dir.path().join("db"), &database_key(), profile(1), pieces);
    assert!(copy.unwrap().outgoing_move().unwrap().is_none());

    alice.store.forget_outgoing_move().unwrap();
    assert!(alice.store.outgoing_move().unwrap().is_none());
}

#[test]
fn collected_pieces_survive_and_are_encrypted() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("staging.db");
    let content = b"a piece of a conversation".repeat(100);
    let hash = ContentHash::of_reader(content.as_slice()).unwrap();
    let mut staging = Staging::open(&path, &database_key()).unwrap();
    assert!(!staging.has_piece(&hash).unwrap());
    assert_eq!(staging.piece(&hash).unwrap(), None);
    for _ in 0..2 {
        staging.add_piece(&hash, &content).unwrap();
    }
    staging.set_value("from", b"the old phone").unwrap();
    drop(staging);

    let staging = Staging::open(&path, &database_key()).unwrap();
    assert!(staging.has_piece(&hash).unwrap());
    assert_eq!(staging.piece(&hash).unwrap(), Some(content));
    let from = staging.value("from").unwrap();
    assert_eq!(from.as_deref(), Some(b"the old phone".as_slice()));
    drop(staging);

    let bytes = std::fs::read(&path).unwrap();
    let holds = |text: &[u8]| bytes.windows(text.len()).any(|part| part == text);
    assert!(!holds(b"a piece of a") && !holds(b"the old phone"));
    let wrong = DatabaseKey::from_bytes(&[1; 32]);
    assert!(matches!(
        Staging::open(&path, &wrong),
        Err(StoreError::Damaged)
    ));
}
