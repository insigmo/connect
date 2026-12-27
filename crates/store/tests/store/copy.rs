//! Copying a database into another one.

use std::path::Path;

use connect_core::{identity::ProfileId, invite::Invite};
use connect_store::{
    CallOutcome, CallRecord, ContactState, DatabaseKey, MessageContent, MessageId, OpenCall,
    SCHEMA_VERSION, Store, StoreError,
};

use crate::{
    NOW, Person, alice_and_bob, attachment, database_key, deliver, id, invite_address, key,
    profile, record,
};

fn export(store: &Store) -> Vec<Vec<u8>> {
    let mut pieces = Vec::new();
    store
        .export(&["device"], |piece| pieces.push(piece))
        .unwrap();
    pieces
}

fn import(path: &Path, owner: ProfileId, pieces: Vec<Vec<u8>>) -> Result<Store, StoreError> {
    let key = DatabaseKey::from_bytes(&[0x11; 32]);
    Store::import(
        path,
        &key,
        owner,
        pieces.into_iter().map(Ok::<_, StoreError>),
    )
}

/// Alice after a conversation with everything in it.
fn busy_alice() -> Person {
    let (mut alice, mut bob) = alice_and_bob();
    let first = alice.say(profile(2), 1, "Привет, Ёжик");
    let answer = MessageContent {
        text: "Смотри".into(),
        attachments: vec![attachment("Plan.pdf")],
        reply_to: Some(first),
    };
    let _ = deliver(&mut alice, &mut bob);
    let _ = deliver(&mut bob, &mut alice);
    bob.store
        .send_message(&profile(1), id(2), answer, NOW)
        .unwrap();
    bob.store
        .react(&profile(1), first, Some("👍".into()), NOW)
        .unwrap();
    let _ = deliver(&mut bob, &mut alice);
    let call = CallRecord {
        video: true,
        outcome: CallOutcome::Unanswered,
        duration: None,
    };
    alice
        .store
        .add_call(&profile(2), false, call, NOW, NOW)
        .unwrap();
    // Waits in the queue.
    alice.say(profile(2), 3, "Ещё в пути");
    let invite = Invite::one_time(&key(5), invite_address(6), None, NOW).unwrap();
    alice.store.follow_invite(&invite, "Eve", NOW).unwrap();
    let blocked = alice
        .store
        .add_contact(&record(9, 4), "Mallory", ContactState::Blocked, NOW);
    let _ = blocked.unwrap();
    alice.store.set_setting("name", b"Alice").unwrap();
    alice
}

#[test]
fn everything_comes_back_in_the_copy() {
    let mut alice = busy_alice();
    alice.store.set_setting("device", b"this one").unwrap();
    let open_call = OpenCall {
        contact: profile(2),
        outgoing: true,
        video: false,
        answered: true,
        started_at: NOW,
    };
    alice.store.save_open_call(&open_call).unwrap();
    alice.store.save_superseding_record(&record(1, 9)).unwrap();

    let pieces = export(&alice.store);
    let dir = tempfile::tempdir().unwrap();
    let mut copy = import(&dir.path().join("db"), profile(1), pieces.clone()).unwrap();
    copy.check_integrity().unwrap();

    let original = &alice.store;
    assert_eq!(copy.contacts().unwrap(), original.contacts().unwrap());
    let page = |store: &Store| {
        let start = connect_store::PageStart::Newest;
        store.messages(&profile(2), start, 200).unwrap()
    };
    assert_eq!(page(&copy).len(), 4);
    assert_eq!(page(&copy), page(original));
    let queue = |store: &Store| store.outgoing(&profile(2), 200).unwrap();
    assert!(!queue(&copy).is_empty());
    assert_eq!(queue(&copy), queue(original));
    assert_eq!(
        copy.followed_invites(NOW).unwrap(),
        original.followed_invites(NOW).unwrap()
    );
    assert_eq!(copy.file_uses().unwrap(), original.file_uses().unwrap());
    for query in ["ежик", "plan", "пути"] {
        let found = copy.search(query, None, None, 10).unwrap();
        assert_eq!(found.len(), 1, "{query}");
    }
    assert_eq!(copy.setting("name").unwrap().unwrap(), b"Alice");

    // What belongs to the old device stays there.
    assert_eq!(copy.setting("device").unwrap(), None);
    assert_eq!(copy.superseding_record().unwrap(), None);
    assert!(!copy.close_open_call(NOW).unwrap());
    // The copy can be copied again, and nothing has changed.
    assert_eq!(export(&copy), pieces);
}

#[test]
fn a_new_message_changes_only_the_last_pieces() {
    let (mut alice, _) = alice_and_bob();
    let say = |alice: &mut Person, number: u32| {
        let mut bytes = [0; 16];
        bytes[..4].copy_from_slice(&number.to_le_bytes());
        let content = MessageContent::text(format!("Message {number}"));
        alice
            .store
            .send_message(&profile(2), MessageId::from_bytes(bytes), content, NOW)
            .unwrap();
    };
    for number in 0..1100 {
        say(&mut alice, number);
    }
    let before = export(&alice.store);
    say(&mut alice, 1100);
    let after = export(&alice.store);
    // Three pieces of messages and three of the queue, and the small tables.
    assert_eq!((before.len(), after.len()), (8, 8));
    let is_new = |piece: &&Vec<u8>| !before.contains(piece);
    assert_eq!(after.iter().filter(is_new).count(), 2);
}

#[test]
fn an_unusable_piece_leaves_no_database() {
    let alice = busy_alice();
    let pieces = export(&alice.store);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db");
    let mut cut = pieces.clone();
    cut[1].pop();
    let mut longer = pieces.clone();
    longer[1].push(0);
    // Messages of contacts that are not there.
    let mut incomplete = pieces.clone();
    incomplete.remove(1);
    for bad in [Vec::new(), cut, longer, incomplete] {
        assert!(import(&path, profile(1), bad).is_err());
        assert!(!path.exists());
    }
    let mut interrupted = pieces.clone().into_iter().map(Ok).collect::<Vec<_>>();
    interrupted[3] = Err(StoreError::NotFound);
    let result = Store::import(&path, &database_key(), profile(1), interrupted);
    assert!(matches!(result, Err(StoreError::NotFound)));

    // The next attempt is not hindered, but an existing database is.
    drop(import(&path, profile(1), pieces.clone()).unwrap());
    let again = import(&path, profile(1), pieces);
    assert!(matches!(again, Err(StoreError::AlreadyExists)));
}

/// Backups last longer than versions of the app.
#[test]
fn a_piece_names_the_version_of_its_tables() {
    let alice = busy_alice();
    let mut pieces = export(&alice.store);
    // The number is the first field, twice as large and with the sign at the end.
    assert_eq!(u32::from(pieces[0][0]), 2 * SCHEMA_VERSION);
    for piece in &mut pieces {
        piece[0] = 120;
    }
    let dir = tempfile::tempdir().unwrap();
    let newer = import(&dir.path().join("db"), profile(1), pieces);
    assert!(matches!(
        newer,
        Err(StoreError::NewerVersion { found: 60, .. })
    ));
}
