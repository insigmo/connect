//! Keys, damage, versions and what the files on disk reveal.

use std::{collections::BTreeMap, fs, path::Path};

use connect_core::invite::Invite;
use connect_store::{DatabaseKey, MessageContent, SCHEMA_VERSION, Store, StoreError};

use crate::{
    NOW, Person, alice_and_bob, attachment, database_key, id, invite_address, key, open, profile,
    raw_connection,
};

fn folder_content(folder: &Path) -> BTreeMap<String, Vec<u8>> {
    let read = |entry: Result<fs::DirEntry, _>| {
        let entry = entry.unwrap();
        let name = entry.file_name().into_string().unwrap();
        (name, fs::read(entry.path()).unwrap())
    };
    fs::read_dir(folder).unwrap().map(read).collect()
}

fn open_error(path: &Path) -> StoreError {
    Store::open(path, &database_key(), profile(1)).unwrap_err()
}

/// A closed database with enough messages to fill many pages.
fn filled_database() -> Person {
    let (mut alice, _) = alice_and_bob();
    for number in 0..40 {
        alice.say(profile(2), number, &"long text ".repeat(300));
    }
    alice.reopen()
}

#[test]
fn encryption_uses_the_intended_cipher_library() {
    let alice = Person::new(1);
    let path = alice.path();
    drop(alice.store);
    let conn = raw_connection(&path);
    let ask = |what: &str| -> String {
        conn.query_row(&format!("PRAGMA {what}"), [], |row| row.get(0))
            .unwrap()
    };
    assert_eq!(ask("cipher_version"), "4.21.0 community");
    assert_eq!(ask("cipher_provider"), "aws-lc");
    assert_eq!(ask("cipher_hmac_algorithm"), "HMAC_SHA512");
}

/// The file was written by the unmodified `SQLCipher` 4.6.1 of Debian 13, which
/// uses OpenSSL: `sqlcipher_export` into a new database with the raw key.
#[test]
fn a_file_from_standard_sqlcipher_can_be_read() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db");
    fs::write(&path, include_bytes!("standard-sqlcipher.db")).unwrap();
    let wrong = DatabaseKey::from_bytes(&[1; 32]);
    let error = Store::open(&path, &wrong, profile(1)).unwrap_err();
    assert!(matches!(error, StoreError::WrongKeyOrDamaged), "{error:?}");

    let store = open(&path, 1);
    store.check_integrity().unwrap();
    let found = store.search("ПРОЧИТАНО", None, None, 10).unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(
        found[0].content.text,
        "Written by standard SQLCipher, прочитано здесь"
    );
}

#[test]
fn stored_data_survives_reopening() {
    let (mut alice, _) = alice_and_bob();
    alice.say(profile(2), 1, "hello");
    let alice = alice.reopen();
    assert_eq!(alice.texts(profile(2)), ["hello"]);
    assert_eq!(alice.store.owner(), profile(1));
    alice.store.check_integrity().unwrap();
}

#[test]
fn a_missing_database_is_not_created_by_opening() {
    let dir = tempfile::tempdir().unwrap();
    assert!(matches!(
        open_error(&dir.path().join("db")),
        StoreError::NotFound
    ));
    assert!(folder_content(dir.path()).is_empty());
}

#[test]
fn creating_never_replaces_existing_files() {
    let alice = filled_database();
    let path = alice.path();
    drop(alice.store);
    let create = || Store::create(&path, &database_key(), profile(1)).unwrap_err();

    let before = folder_content(alice.dir.path());
    assert!(matches!(create(), StoreError::AlreadyExists));
    assert_eq!(folder_content(alice.dir.path()), before);

    // SQLite would delete a log whose database is gone.
    fs::remove_file(&path).unwrap();
    fs::write(alice.dir.path().join("db-wal"), "changes").unwrap();
    assert!(matches!(create(), StoreError::AlreadyExists));
    assert_eq!(folder_content(alice.dir.path())["db-wal"], b"changes");
}

#[test]
fn an_interrupted_creation_can_be_repeated() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("db.new"), "half a database").unwrap();
    fs::write(dir.path().join("db.new-journal"), "half a journal").unwrap();
    Store::create(&dir.path().join("db"), &database_key(), profile(1)).unwrap();
    assert!(!dir.path().join("db.new").exists());
}

#[test]
fn a_wrong_key_is_reported_and_changes_nothing() {
    let alice = filled_database();
    let path = alice.path();
    drop(alice.store);
    let before = folder_content(alice.dir.path());

    let wrong = DatabaseKey::from_bytes(&[1; 32]);
    let error = Store::open(&path, &wrong, profile(1)).unwrap_err();
    assert!(matches!(error, StoreError::WrongKey), "{error:?}");
    assert_eq!(folder_content(alice.dir.path()), before);
    assert_eq!(open(&path, 1).contacts().unwrap().len(), 1);
}

#[test]
fn without_the_key_check_both_reasons_are_named() {
    let alice = filled_database();
    let path = alice.path();
    drop(alice.store);
    let key_check = alice.dir.path().join("db.key-check");
    fs::remove_file(&key_check).unwrap();

    let wrong = DatabaseKey::from_bytes(&[1; 32]);
    let error = Store::open(&path, &wrong, profile(1)).unwrap_err();
    assert!(matches!(error, StoreError::WrongKeyOrDamaged), "{error:?}");
    assert!(!key_check.exists());

    // The right key works and restores the file.
    drop(open(&path, 1));
    let error = Store::open(&path, &wrong, profile(1)).unwrap_err();
    assert!(matches!(error, StoreError::WrongKey), "{error:?}");
}

#[test]
fn a_damaged_key_check_does_not_lock_the_owner_out() {
    let alice = Person::new(1);
    let path = alice.path();
    drop(alice.store);
    fs::write(alice.dir.path().join("db.key-check"), [0; 32]).unwrap();
    drop(open(&path, 1));
}

#[test]
fn a_truncated_database_is_reported_and_kept() {
    let alice = filled_database();
    let path = alice.path();
    drop(alice.store);
    let full = fs::read(&path).unwrap();
    assert!(full.len() > 20 * 4096);

    for len in [0, 1, 100, 4095, 4096, full.len() / 2, full.len() - 4096] {
        fs::write(&path, &full[..len]).unwrap();
        let error = open_error(&path);
        assert!(matches!(error, StoreError::Damaged), "{len}: {error:?}");
        assert!(fs::read(&path).unwrap() == full[..len], "{len}");
    }

    // A partly missing last page only shows when it is read.
    fs::write(&path, &full[..full.len() - 1]).unwrap();
    let result =
        Store::open(&path, &database_key(), profile(1)).and_then(|store| store.check_integrity());
    assert!(matches!(result, Err(StoreError::Damaged)), "{result:?}");

    fs::write(&path, &full).unwrap();
    open(&path, 1).check_integrity().unwrap();
}

#[test]
fn a_changed_byte_is_noticed() {
    let alice = filled_database();
    let path = alice.path();
    drop(alice.store);
    let full = fs::read(&path).unwrap();

    let mut changed = full.clone();
    changed[1000] ^= 1;
    fs::write(&path, &changed).unwrap();
    assert!(matches!(open_error(&path), StoreError::Damaged));

    // Deeper damage may only show when that part is read.
    for offset in (4096 + 1000..full.len()).step_by(4096) {
        let mut changed = full.clone();
        changed[offset] ^= 1;
        fs::write(&path, &changed).unwrap();
        let result = Store::open(&path, &database_key(), profile(1))
            .and_then(|store| store.check_integrity());
        assert!(matches!(result, Err(StoreError::Damaged)), "{offset}");
    }
}

#[test]
fn a_newer_database_is_refused_without_changes() {
    let alice = Person::new(1);
    let path = alice.path();
    drop(alice.store);
    let conn = raw_connection(&path);
    conn.pragma_update(None, "user_version", 99).unwrap();
    conn.close().unwrap();

    let before = folder_content(alice.dir.path());
    let error = open_error(&path);
    assert!(
        matches!(
            error,
            StoreError::NewerVersion {
                found: 99,
                supported
            } if supported == i64::from(SCHEMA_VERSION)
        ),
        "{error:?}"
    );
    assert_eq!(folder_content(alice.dir.path()), before);
}

#[test]
fn a_newer_database_with_a_pending_log_is_refused_without_changes() {
    let alice = Person::new(1);
    let path = alice.path();
    drop(alice.store);
    let conn = raw_connection(&path);
    conn.pragma_update(None, "user_version", 99).unwrap();
    // As after a crash: the change is only in the log.
    let copy = tempfile::tempdir().unwrap();
    for name in ["db", "db-wal", "db.key-check"] {
        fs::copy(alice.dir.path().join(name), copy.path().join(name)).unwrap();
    }
    conn.close().unwrap();

    let before = folder_content(copy.path());
    let error = open_error(&copy.path().join("db"));
    assert!(
        matches!(error, StoreError::NewerVersion { .. }),
        "{error:?}"
    );
    let after = folder_content(copy.path());
    assert!(before["db"] == after["db"] && before["db-wal"] == after["db-wal"]);
}

#[test]
fn another_profiles_database_is_refused() {
    let alice = Person::new(1);
    let path = alice.path();
    drop(alice.store);
    let error = Store::open(&path, &database_key(), profile(2)).unwrap_err();
    assert!(matches!(error, StoreError::WrongOwner));
}

#[test]
fn a_database_can_be_open_only_once() {
    let alice = Person::new(1);
    assert!(matches!(open_error(&alice.path()), StoreError::InUse));
    alice.reopen();
}

#[test]
fn known_plaintext_is_absent_from_all_files() {
    let (mut alice, _) = alice_and_bob();
    let invite = Invite::one_time(&key(1), invite_address(9), None, NOW).unwrap();
    let mut requests = alice.store.contact_requests().unwrap();
    requests.invites_mut().register(&invite).unwrap();
    alice.store.save_contact_requests(&requests).unwrap();
    alice
        .store
        .rename_contact(&profile(2), "Борис Тайный")
        .unwrap();
    let content = MessageContent {
        text: "secret meeting, тайная встреча".into(),
        attachments: vec![attachment("hidden-plan.pdf")],
        reply_to: None,
    };
    alice
        .store
        .send_message(&profile(2), id(1), content, NOW)
        .unwrap();

    let hash = attachment("hidden-plan.pdf").hash;
    let bob = profile(2);
    let needles: [&[u8]; 9] = [
        b"SQLite format 3",
        b"CREATE TABLE",
        b"secret meeting",
        "тайная встреча".as_bytes(),
        "Борис Тайный".as_bytes(),
        b"hidden-plan",
        hash.as_bytes(),
        bob.as_bytes(),
        invite.secret().as_bytes(),
    ];
    let contains =
        |bytes: &[u8], needle: &[u8]| bytes.windows(needle.len()).any(|window| window == needle);
    let check = |when: &str| {
        for (name, bytes) in folder_content(alice.dir.path()) {
            for needle in needles {
                let text = String::from_utf8_lossy(needle);
                assert!(!contains(&bytes, needle), "{text} in {name} {when}");
            }
            // The key itself, raw and as text.
            assert!(!contains(&bytes, &[0xA7; 32]), "key in {name} {when}");
            assert!(!contains(&bytes, "a7".repeat(32).as_bytes()));
        }
    };

    // The changes are still in the log, so this covers it.
    let log = fs::metadata(alice.dir.path().join("db-wal")).unwrap();
    assert!(log.len() > 4096);
    check("while open");
    let path = alice.path();
    drop(alice.store);
    check("after closing");

    // The search itself works: it finds everything in an unencrypted copy.
    let copies = tempfile::tempdir().unwrap();
    let plain = copies.path().join("plain");
    raw_connection(&path)
        .execute_batch(&format!(
            "ATTACH DATABASE '{}' AS plain KEY '';
             SELECT sqlcipher_export('plain');
             DETACH DATABASE plain;",
            plain.display()
        ))
        .unwrap();
    let bytes = fs::read(plain).unwrap();
    for needle in needles {
        assert!(contains(&bytes, needle));
    }
}

#[test]
fn debug_output_shows_no_secrets_and_no_content() {
    let (mut alice, _) = alice_and_bob();
    let content = MessageContent {
        text: "private words".into(),
        attachments: vec![attachment("private.txt")],
        reply_to: None,
    };
    alice
        .store
        .send_message(&profile(2), id(1), content, NOW)
        .unwrap();
    let target = alice.reference(1);
    alice
        .store
        .edit_message(&profile(2), target, "private edit".into(), NOW)
        .unwrap();
    alice
        .store
        .react(&profile(2), target, Some("private".into()), NOW)
        .unwrap();
    alice
        .store
        .rename_contact(&profile(2), "private name")
        .unwrap();

    let output = format!(
        "{:?} {:?} {:?} {:?} {:?}",
        database_key(),
        alice.store,
        alice.conversation(profile(2)),
        alice.queue(profile(2)),
        alice.store.contacts().unwrap()
    );
    assert!(!output.contains("private"), "{output}");
    assert!(output.starts_with("DatabaseKey(..) Store {"));
}
