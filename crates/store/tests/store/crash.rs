//! What is left after the process dies.

use std::{env, path::Path, process::Command};

use connect_store::{ContactState, MessageContent, MessageStatus, ReceiveOutcome, Store};

use crate::{NOW, Person, database_key, deliver, id, open, profile, record};

const CHILD_FOLDER: &str = "CONNECT_STORE_CRASH_TEST_FOLDER";

/// Runs the named test again in a process of its own, which is expected to
/// die, and gives it a folder.
fn crash_in(folder: &Path, test: &str) {
    let output = Command::new(env::current_exe().unwrap())
        .args(["--exact", test, "--nocapture"])
        .env(CHILD_FOLDER, folder)
        .output()
        .unwrap();
    assert!(!output.status.success());
    let printed = String::from_utf8_lossy(&output.stdout);
    assert!(printed.contains("about to crash"), "{printed}");
}

fn crash_now() -> ! {
    println!("about to crash");
    std::process::abort()
}

fn person(folder: tempfile::TempDir, seed: u8) -> Person {
    let store = open(&folder.path().join("db"), seed);
    Person {
        seed,
        dir: folder,
        store,
    }
}

#[test]
fn a_crash_between_storing_and_sending_loses_nothing() {
    if let Some(folder) = env::var_os(CHILD_FOLDER) {
        let path = Path::new(&folder).join("db");
        let mut store = Store::create(&path, &database_key(), profile(1)).unwrap();
        let _ = store
            .add_contact(&record(2, 1), "Bob", ContactState::Approved, NOW)
            .unwrap();
        let content = MessageContent::text("do not lose me");
        store
            .send_message(&profile(2), id(1), content, NOW)
            .unwrap();
        crash_now();
    }
    let folder = tempfile::tempdir().unwrap();
    crash_in(
        folder.path(),
        "crash::a_crash_between_storing_and_sending_loses_nothing",
    );
    // The change is only in the log: nothing has tidied up.
    assert!(folder.path().join("db-wal").exists());

    let mut alice = person(folder, 1);
    let mut bob = Person::new(2);
    bob.approve(1);
    assert_eq!(
        alice.conversation(profile(2))[0].status,
        MessageStatus::Waiting
    );
    assert_eq!(alice.store.contacts_due(NOW).unwrap(), [profile(2)]);
    assert_eq!(deliver(&mut alice, &mut bob), [ReceiveOutcome::Applied]);
    assert_eq!(bob.texts(profile(1)), ["do not lose me"]);
    assert!(alice.queue(profile(2)).is_empty());
}

#[test]
fn a_crash_before_the_confirmation_leads_to_one_message_not_two() {
    let mut bob = Person::new(2);
    bob.approve(1);
    let mut alice = Person::new(1);
    alice.approve(2);
    alice.say(profile(2), 1, "hello");

    // Bob stored the message, and Alice did not learn of it.
    let event = alice.queue(profile(2)).remove(0);
    let _ = bob.store.receive(&profile(1), &event, NOW).unwrap();
    let mut alice = alice.reopen();
    let mut bob = bob.reopen();

    assert_eq!(deliver(&mut alice, &mut bob), [ReceiveOutcome::NoChange]);
    assert_eq!(bob.texts(profile(1)), ["hello"]);
    assert!(alice.queue(profile(2)).is_empty());
}

#[test]
fn a_crash_inside_a_change_leaves_none_of_it() {
    if let Some(folder) = env::var_os(CHILD_FOLDER) {
        let path = Path::new(&folder).join("db");
        let conn = crate::raw_connection(&path);
        // The parts of sending a message, without the end of the transaction.
        // The small cache makes SQLite write them to the log early.
        conn.execute_batch(
            "PRAGMA cache_size = 1;
             BEGIN IMMEDIATE;
             WITH RECURSIVE numbers (n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM numbers WHERE n < 500)
             INSERT INTO messages (contact, outgoing, message_id, position, text)
                 SELECT 1, 1, randomblob(16), 100 + n, hex(randomblob(500)) FROM numbers;",
        )
        .unwrap();
        crash_now();
    }
    let mut alice = Person::new(1);
    alice.approve(2);
    alice.say(profile(2), 1, "hello");
    let Person { dir, store, .. } = alice;
    drop(store);
    crash_in(
        dir.path(),
        "crash::a_crash_inside_a_change_leaves_none_of_it",
    );
    let log = std::fs::metadata(dir.path().join("db-wal")).unwrap();
    assert!(log.len() > 100_000, "nothing was written before the crash");

    let alice = person(dir, 1);
    assert_eq!(alice.texts(profile(2)), ["hello"]);
    alice.store.check_integrity().unwrap();
}
