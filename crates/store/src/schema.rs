//! Tables and their versions.
//!
//! The version is `SQLite`'s `user_version`. A released step never changes: new
//! needs get a new step.

use rusqlite::{Connection, Transaction, TransactionBehavior};

use crate::{StoreError, search};

type Migration = fn(&Transaction<'_>) -> Result<(), StoreError>;

/// Step `n` takes a database from version `n` to `n + 1`.
const MIGRATIONS: &[Migration] = &[
    |tx| Ok(tx.execute_batch(VERSION_1)?),
    search::create_index,
    |tx| Ok(tx.execute_batch(VERSION_3)?),
    |tx| Ok(tx.execute_batch(VERSION_4)?),
    |tx| Ok(tx.execute_batch(VERSION_5)?),
    |tx| Ok(tx.execute_batch(VERSION_6)?),
    |tx| Ok(tx.execute_batch(VERSION_7)?),
    |tx| Ok(tx.execute_batch(VERSION_8)?),
    |tx| Ok(tx.execute_batch(VERSION_9)?),
    |tx| Ok(tx.execute_batch(VERSION_10)?),
    |tx| Ok(tx.execute_batch(VERSION_11)?),
    |tx| Ok(tx.execute_batch(VERSION_12)?),
    |tx| Ok(tx.execute_batch(VERSION_13)?),
];

/// Version of the tables that this crate makes. It reads the pieces of an
/// [`export`](crate::Store::export) up to this one.
pub const SCHEMA_VERSION: u32 = 13;

/// `outgoing` is 1 for what the owner wrote and 0 for what the contact wrote.
///
/// A message without a position has not arrived yet: an edit, deletion or
/// reaction overtook it.
const VERSION_1: &str = "
CREATE TABLE meta (
    name TEXT PRIMARY KEY,
    value BLOB NOT NULL
) STRICT, WITHOUT ROWID;

CREATE TABLE contacts (
    id INTEGER PRIMARY KEY,
    profile BLOB NOT NULL UNIQUE,
    name TEXT NOT NULL,
    state INTEGER NOT NULL,
    device_record BLOB NOT NULL,
    added_at INTEGER NOT NULL,
    failed_attempts INTEGER NOT NULL DEFAULT 0,
    next_attempt_at INTEGER NOT NULL DEFAULT 0
) STRICT;

CREATE TABLE messages (
    id INTEGER PRIMARY KEY,
    contact INTEGER NOT NULL REFERENCES contacts ON DELETE CASCADE,
    outgoing INTEGER NOT NULL,
    message_id BLOB NOT NULL,
    position INTEGER UNIQUE,
    text TEXT NOT NULL DEFAULT '',
    reply_outgoing INTEGER,
    reply_id BLOB,
    sent_at INTEGER NOT NULL DEFAULT 0,
    stored_at INTEGER NOT NULL DEFAULT 0,
    revision INTEGER NOT NULL DEFAULT 0,
    deleted INTEGER NOT NULL DEFAULT 0,
    status INTEGER NOT NULL DEFAULT 0,
    UNIQUE (contact, outgoing, message_id)
) STRICT;
CREATE INDEX messages_by_position ON messages (contact, position);
CREATE INDEX unread_messages ON messages (contact, position)
    WHERE outgoing = 0 AND status < 2;

CREATE TABLE attachments (
    message INTEGER NOT NULL REFERENCES messages ON DELETE CASCADE,
    number INTEGER NOT NULL,
    hash BLOB NOT NULL,
    file_name TEXT NOT NULL,
    PRIMARY KEY (message, number)
) STRICT, WITHOUT ROWID;

CREATE TABLE reactions (
    message INTEGER NOT NULL REFERENCES messages ON DELETE CASCADE,
    outgoing INTEGER NOT NULL,
    revision INTEGER NOT NULL,
    reaction TEXT,
    PRIMARY KEY (message, outgoing)
) STRICT, WITHOUT ROWID;

CREATE TABLE outbox (
    number INTEGER PRIMARY KEY AUTOINCREMENT,
    contact INTEGER NOT NULL REFERENCES contacts ON DELETE CASCADE,
    event_id BLOB NOT NULL,
    event BLOB NOT NULL,
    message INTEGER REFERENCES messages ON DELETE CASCADE,
    is_message INTEGER NOT NULL,
    UNIQUE (contact, event_id)
) STRICT;
CREATE INDEX outbox_by_contact ON outbox (contact, number);
CREATE INDEX outbox_by_message ON outbox (message);

CREATE TABLE group_entries (
    id INTEGER PRIMARY KEY,
    group_id BLOB NOT NULL,
    author BLOB NOT NULL,
    sequence INTEGER NOT NULL,
    hash BLOB NOT NULL,
    entry BLOB NOT NULL,
    UNIQUE (group_id, author, sequence, hash)
) STRICT;

CREATE TABLE group_starts (
    group_id BLOB NOT NULL,
    author BLOB NOT NULL,
    sequence INTEGER NOT NULL,
    PRIMARY KEY (group_id, author)
) STRICT, WITHOUT ROWID;
";

/// The states of files and invites are those of `FileState` and `FollowState`.
const VERSION_3: &str = "
ALTER TABLE contacts ADD COLUMN address TEXT;

ALTER TABLE attachments ADD COLUMN size INTEGER NOT NULL DEFAULT 0;
ALTER TABLE attachments ADD COLUMN state INTEGER NOT NULL DEFAULT 0;
CREATE INDEX attachments_by_hash ON attachments (hash);
CREATE INDEX waiting_files ON attachments (message) WHERE state = 1;

CREATE TABLE followed_invites (
    issuer BLOB PRIMARY KEY,
    invite TEXT NOT NULL,
    name TEXT NOT NULL,
    followed_at INTEGER NOT NULL,
    state INTEGER NOT NULL DEFAULT 0,
    failed_attempts INTEGER NOT NULL DEFAULT 0,
    next_attempt_at INTEGER NOT NULL DEFAULT 0
) STRICT, WITHOUT ROWID;
";

/// `messages.call` is a `CallOutcome` for a call and nothing for a message.
const VERSION_4: &str = "
ALTER TABLE messages ADD COLUMN call INTEGER;
ALTER TABLE messages ADD COLUMN call_video INTEGER NOT NULL DEFAULT 0;
ALTER TABLE messages ADD COLUMN call_duration INTEGER;
CREATE INDEX calls_by_position ON messages (position) WHERE call IS NOT NULL;

CREATE TABLE open_call (
    contact INTEGER NOT NULL REFERENCES contacts ON DELETE CASCADE,
    outgoing INTEGER NOT NULL,
    video INTEGER NOT NULL,
    answered INTEGER NOT NULL,
    started_at INTEGER NOT NULL
) STRICT;
";

/// `uninformed` is 1 while the contact may not know the owner's present device.
const VERSION_5: &str = "
ALTER TABLE contacts ADD COLUMN uninformed INTEGER NOT NULL DEFAULT 0;
";

/// The two tables of version 1 were never used.
///
/// `kind` is 0 for changes of a group and 1 for messages, `state` of a group that of
/// `Stage`. An entry without `payload` was deleted by its author with the entry
/// `erased_by`. A text that is missing in `group_edits` means that the message was deleted.
/// `void` is 1 for a message written after the author was removed.
const VERSION_6: &str = "
DROP TABLE group_entries;
DROP TABLE group_starts;

CREATE TABLE groups (
    id INTEGER PRIMARY KEY,
    group_id BLOB NOT NULL UNIQUE,
    creator BLOB NOT NULL,
    nonce BLOB NOT NULL,
    state INTEGER NOT NULL,
    added_at INTEGER NOT NULL,
    read_position INTEGER NOT NULL DEFAULT 0
) STRICT;

CREATE TABLE group_chains (
    id INTEGER PRIMARY KEY,
    group_number INTEGER NOT NULL REFERENCES groups ON DELETE CASCADE,
    author BLOB NOT NULL,
    period INTEGER NOT NULL,
    generation INTEGER NOT NULL,
    kind INTEGER NOT NULL,
    next INTEGER NOT NULL DEFAULT 0,
    last BLOB,
    split BLOB,
    UNIQUE (group_number, author, period, generation, kind)
) STRICT;

CREATE TABLE group_entries (
    id INTEGER PRIMARY KEY,
    chain INTEGER NOT NULL REFERENCES group_chains ON DELETE CASCADE,
    sequence INTEGER NOT NULL,
    hash BLOB NOT NULL,
    entry BLOB NOT NULL,
    payload BLOB,
    erased_by INTEGER,
    stored_at INTEGER NOT NULL,
    UNIQUE (chain, sequence)
) STRICT;
CREATE INDEX group_entries_by_time ON group_entries (chain, stored_at);
CREATE INDEX group_entries_by_hash ON group_entries (hash);

CREATE TABLE group_messages (
    id INTEGER PRIMARY KEY,
    group_number INTEGER NOT NULL REFERENCES groups ON DELETE CASCADE,
    chain INTEGER NOT NULL REFERENCES group_chains ON DELETE CASCADE,
    sequence INTEGER NOT NULL,
    hash BLOB NOT NULL,
    position INTEGER NOT NULL UNIQUE,
    text TEXT NOT NULL,
    reply_to BLOB,
    sent_at INTEGER NOT NULL,
    stored_at INTEGER NOT NULL,
    deleted INTEGER NOT NULL DEFAULT 0,
    void INTEGER NOT NULL DEFAULT 0,
    UNIQUE (group_number, hash)
) STRICT;
CREATE INDEX group_messages_by_position ON group_messages (group_number, position);
CREATE INDEX group_messages_by_chain ON group_messages (chain, sequence);

CREATE TABLE group_attachments (
    message INTEGER NOT NULL REFERENCES group_messages ON DELETE CASCADE,
    number INTEGER NOT NULL,
    hash BLOB NOT NULL,
    file_name TEXT NOT NULL,
    size INTEGER NOT NULL,
    state INTEGER NOT NULL,
    PRIMARY KEY (message, number)
) STRICT, WITHOUT ROWID;
CREATE INDEX group_attachments_by_hash ON group_attachments (hash);
CREATE INDEX waiting_group_files ON group_attachments (message) WHERE state = 1;

CREATE TABLE group_edits (
    group_number INTEGER NOT NULL REFERENCES groups ON DELETE CASCADE,
    target BLOB NOT NULL,
    author BLOB NOT NULL,
    period INTEGER NOT NULL,
    generation INTEGER NOT NULL,
    sequence INTEGER NOT NULL,
    text TEXT,
    entry INTEGER NOT NULL,
    PRIMARY KEY (group_number, target, author)
) STRICT, WITHOUT ROWID;

CREATE TABLE group_reactions (
    group_number INTEGER NOT NULL REFERENCES groups ON DELETE CASCADE,
    target BLOB NOT NULL,
    author BLOB NOT NULL,
    period INTEGER NOT NULL,
    generation INTEGER NOT NULL,
    sequence INTEGER NOT NULL,
    reaction TEXT,
    PRIMARY KEY (group_number, target, author)
) STRICT, WITHOUT ROWID;

CREATE TABLE group_receipts (
    chain INTEGER NOT NULL REFERENCES group_chains ON DELETE CASCADE,
    member BLOB NOT NULL,
    length INTEGER NOT NULL,
    PRIMARY KEY (chain, member)
) STRICT, WITHOUT ROWID;

CREATE TABLE group_people (
    profile BLOB PRIMARY KEY,
    blocked INTEGER NOT NULL DEFAULT 0,
    failed_attempts INTEGER NOT NULL DEFAULT 0,
    next_attempt_at INTEGER NOT NULL DEFAULT 0
) STRICT, WITHOUT ROWID;
";

/// `quantum` is the hash of the contact's ML-DSA key, once they have proven it.
const VERSION_7: &str = "
ALTER TABLE contacts ADD COLUMN quantum BLOB;
";

const VERSION_8: &str = "
ALTER TABLE contacts ADD COLUMN photo BLOB;
ALTER TABLE contacts ADD COLUMN photo_mark BLOB;
";

const VERSION_9: &str = "
ALTER TABLE contacts ADD COLUMN about TEXT NOT NULL DEFAULT '';
";

/// A message that arrives without a sound, and the pinned message of a conversation.
///
/// `pin` is the id of the pinned message of a contact, `pin_mine` whether the owner
/// wrote it and `pin_setter` whether the owner pinned it. In a group everyone keeps
/// their last change, and the one with the highest revision counts.
/// The channel a message of a group was written in.
const VERSION_13: &str = "
ALTER TABLE group_messages ADD COLUMN channel TEXT;
";

/// The rules of groups, one row for each administrator who has set some.
const VERSION_12: &str = "
CREATE TABLE group_rules (
    group_number INTEGER NOT NULL REFERENCES groups ON DELETE CASCADE,
    author BLOB NOT NULL,
    period INTEGER NOT NULL,
    generation INTEGER NOT NULL,
    sequence INTEGER NOT NULL,
    rules BLOB NOT NULL,
    revision INTEGER NOT NULL,
    sent_at INTEGER NOT NULL,
    PRIMARY KEY (group_number, author)
) STRICT;
";

/// What a contact gave the owner to find their notes in the public hash table.
const VERSION_11: &str = "
ALTER TABLE contacts ADD COLUMN beacon BLOB;
";

const VERSION_10: &str = "
ALTER TABLE messages ADD COLUMN quiet INTEGER NOT NULL DEFAULT 0;
ALTER TABLE group_messages ADD COLUMN quiet INTEGER NOT NULL DEFAULT 0;
ALTER TABLE contacts ADD COLUMN pin BLOB;
ALTER TABLE contacts ADD COLUMN pin_mine INTEGER NOT NULL DEFAULT 0;
ALTER TABLE contacts ADD COLUMN pin_revision INTEGER NOT NULL DEFAULT 0;
ALTER TABLE contacts ADD COLUMN pin_setter INTEGER NOT NULL DEFAULT 0;
CREATE TABLE group_pins (
    group_number INTEGER NOT NULL REFERENCES groups ON DELETE CASCADE,
    author BLOB NOT NULL,
    period INTEGER NOT NULL,
    generation INTEGER NOT NULL,
    sequence INTEGER NOT NULL,
    target BLOB,
    revision INTEGER NOT NULL,
    sent_at INTEGER NOT NULL,
    PRIMARY KEY (group_number, author)
) STRICT;
";

pub(crate) fn version(conn: &Connection) -> Result<i64, StoreError> {
    Ok(conn.query_row("PRAGMA user_version", [], |row| row.get(0))?)
}

/// Refuses a database that this version of the crate does not know. Writes
/// nothing.
pub(crate) fn check_version(conn: &Connection) -> Result<(), StoreError> {
    let supported = version_after(MIGRATIONS.len());
    match version(conn)? {
        // A database gets its final name only after its tables exist.
        ..=0 => Err(StoreError::Damaged),
        found if found > supported => Err(StoreError::NewerVersion { found, supported }),
        _ => Ok(()),
    }
}

/// Brings the database to the newest version.
pub(crate) fn migrate(conn: &mut Connection) -> Result<(), StoreError> {
    run(conn, MIGRATIONS)
}

/// Brings an empty database to an older version, whose rows are about to be added.
pub(crate) fn create_version(conn: &mut Connection, version: i64) -> Result<(), StoreError> {
    let supported = version_after(MIGRATIONS.len());
    if version > supported {
        return Err(StoreError::NewerVersion {
            found: version,
            supported,
        });
    }
    let steps = usize::try_from(version).map_err(|_| StoreError::Damaged)?;
    run(conn, &MIGRATIONS[..steps])
}

/// Runs the missing steps, each in its own transaction.
fn run(conn: &mut Connection, migrations: &[Migration]) -> Result<(), StoreError> {
    let current = version(conn)?;
    for (index, migration) in migrations.iter().enumerate() {
        let target = version_after(index + 1);
        if target <= current {
            continue;
        }
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        migration(&tx)?;
        tx.pragma_update(None, "user_version", target)?;
        tx.commit()?;
    }
    Ok(())
}

fn version_after(steps: usize) -> i64 {
    i64::try_from(steps).unwrap_or(i64::MAX)
}

#[cfg(test)]
mod tests;
