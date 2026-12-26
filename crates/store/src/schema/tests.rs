use connect_core::identity::{DeviceRecord, NodeId, ProfileKey};
use rusqlite::{OpenFlags, params};
use tempfile::TempDir;

use super::*;
use crate::{DatabaseKey, PageStart, Store, database};

fn key() -> DatabaseKey {
    DatabaseKey::from_bytes(&[5; 32])
}

fn connect(dir: &TempDir) -> Connection {
    let path = dir.path().join("db");
    let conn = database::connect(&path, &key(), OpenFlags::SQLITE_OPEN_CREATE).unwrap();
    database::configure(&conn).unwrap();
    conn
}

/// Writes rows with SQL, because no code for version 1 is left.
fn version_1_database(owner: &ProfileKey, contact: &ProfileKey) -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    let mut conn = connect(&dir);
    run(&mut conn, &MIGRATIONS[..1]).unwrap();
    database::set_meta(&conn, "owner", owner.public().as_bytes()).unwrap();
    let node = NodeId::from_bytes(*contact.public().as_bytes()).unwrap();
    conn.execute(
        "INSERT INTO contacts (id, profile, name, state, device_record, added_at)
         VALUES (1, ?1, 'Bob', 1, ?2, 7)",
        params![
            contact.public().as_bytes(),
            DeviceRecord::issue(contact, node, 1, 7).encode()
        ],
    )
    .unwrap();
    conn.execute_batch(
        "INSERT INTO messages (id, contact, outgoing, message_id, position, text, deleted)
         VALUES (1, 1, 0, x'01010101010101010101010101010101', 1, 'Старое Сообщение', 0),
                (2, 1, 1, x'02020202020202020202020202020202', 2, '', 1),
                (3, 1, 1, x'03030303030303030303030303030303', 3, 'Photo', 0);
         INSERT INTO attachments VALUES (3, 0, zeroblob(32), 'Holiday.JPG');",
    )
    .unwrap();
    assert_eq!(version(&conn).unwrap(), 1);
    dir
}

#[test]
fn version_1_is_upgraded_with_its_data() {
    let owner = ProfileKey::from_secret_bytes(&[1; 32]);
    let contact = ProfileKey::from_secret_bytes(&[2; 32]);
    let dir = version_1_database(&owner, &contact);
    for _ in 0..2 {
        let store = Store::open(&dir.path().join("db"), &key(), owner.public()).unwrap();
        assert_eq!(version(&store.conn).unwrap(), i64::from(SCHEMA_VERSION));
        let uses = store.file_uses().unwrap();
        assert_eq!(uses.len(), 1);
        assert_eq!(uses[0].state, crate::FileState::Available);
        let all = store
            .messages(&contact.public(), PageStart::Newest, 10)
            .unwrap();
        assert_eq!(all.len(), 3);
        assert_eq!(all[0].content.text, "Старое Сообщение");
        assert!(all.iter().all(|message| message.call.is_none()));
        assert!(store.calls(None, 10).unwrap().is_empty());
        // The index that version 2 adds covers the old messages.
        for query in ["старое", "holiday"] {
            let found = store.search(query, None, None, 10).unwrap();
            assert_eq!(found.len(), 1, "{query}");
        }
        store.check_integrity().unwrap();
    }
}

#[test]
fn a_failed_step_leaves_the_version_before_it() {
    let dir = tempfile::tempdir().unwrap();
    let mut conn = connect(&dir);
    let failing: Migration = |tx| {
        tx.execute_batch("CREATE TABLE half_done (id INTEGER); DROP TABLE group_starts;")?;
        Err(StoreError::Damaged)
    };
    assert!(run(&mut conn, &[MIGRATIONS[0], failing]).is_err());
    assert_eq!(version(&conn).unwrap(), 1);
    assert!(!conn.table_exists(None, "half_done").unwrap());
    assert!(conn.table_exists(None, "group_starts").unwrap());

    // The next start continues from there.
    run(&mut conn, MIGRATIONS).unwrap();
    assert_eq!(version(&conn).unwrap(), i64::from(SCHEMA_VERSION));
}
