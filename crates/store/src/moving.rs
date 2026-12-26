//! What a move of the profile to another device leaves in databases: a note on the
//! old device, a list of contacts to tell on the new one, and the place where the
//! new one collects what arrives.

use std::{fmt, path::Path};

use connect_core::{content_store::ContentHash, identity::ProfileId};
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use zeroize::Zeroizing;

use crate::{
    DatabaseKey, Store, StoreError,
    database::{configure, connect, meta, set_meta},
};

pub(crate) const OUTGOING_MOVE: &str = "outgoing_move";

impl Store {
    /// Remembers a move of the profile to another device. The bytes are not
    /// interpreted here, and they stay on this device: an
    /// [`export`](Self::export) leaves them out.
    ///
    /// # Errors
    ///
    /// Returns a database error.
    pub fn save_outgoing_move(&mut self, state: &[u8]) -> Result<(), StoreError> {
        set_meta(&self.conn, OUTGOING_MOVE, state)
    }

    /// What [`save_outgoing_move`](Self::save_outgoing_move) stored last, if
    /// anything.
    ///
    /// # Errors
    ///
    /// Returns an error if the database cannot be read.
    pub fn outgoing_move(&self) -> Result<Option<Zeroizing<Vec<u8>>>, StoreError> {
        Ok(meta(&self.conn, OUTGOING_MOVE)?.map(Zeroizing::new))
    }

    /// Forgets the move.
    ///
    /// # Errors
    ///
    /// Returns a database error.
    pub fn forget_outgoing_move(&mut self) -> Result<(), StoreError> {
        self.conn
            .execute("DELETE FROM meta WHERE name = ?1", [OUTGOING_MOVE])?;
        Ok(())
    }

    /// Marks all contacts as not knowing the owner's present device. From now on
    /// [`next_attempts`](Self::next_attempts) names each of them until
    /// [`contact_informed`](Self::contact_informed), even if nothing waits for
    /// them.
    ///
    /// # Errors
    ///
    /// Returns a database error.
    pub fn announce_device(&mut self) -> Result<(), StoreError> {
        self.conn.execute(
            "UPDATE contacts SET uninformed = 1, failed_attempts = 0, next_attempt_at = 0",
            [],
        )?;
        self.retry_all_now()
    }

    /// Records that a contact has accepted the record of the owner's present
    /// device.
    ///
    /// # Errors
    ///
    /// Returns a database error.
    pub fn contact_informed(&mut self, profile: &ProfileId) -> Result<(), StoreError> {
        self.conn
            .prepare_cached(
                "UPDATE contacts SET uninformed = 0 WHERE profile = ?1 AND uninformed = 1",
            )?
            .execute([profile.as_bytes()])?;
        Ok(())
    }
}

/// Where a new device collects the pieces of an [`export`](Store::export) until all
/// of them are there. It is encrypted like a [`Store`], because the pieces are the
/// conversations.
pub struct Staging {
    conn: Connection,
}

impl Staging {
    /// Opens the database at `path` or makes a new one.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::Damaged`] if there is something else or the key is
    /// another one, and other errors if the file cannot be accessed.
    pub fn open(path: &Path, key: &DatabaseKey) -> Result<Self, StoreError> {
        let conn = connect(path, key, OpenFlags::SQLITE_OPEN_CREATE)?;
        configure(&conn)?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS pieces (
                 hash BLOB PRIMARY KEY,
                 content BLOB NOT NULL
             ) STRICT;
             CREATE TABLE IF NOT EXISTS meta (
                 name TEXT PRIMARY KEY,
                 value BLOB NOT NULL
             ) STRICT, WITHOUT ROWID;",
        )?;
        Ok(Self { conn })
    }

    /// Whether the piece is there.
    ///
    /// # Errors
    ///
    /// Returns an error if the database cannot be read.
    pub fn has_piece(&self, hash: &ContentHash) -> Result<bool, StoreError> {
        let mut statement = self
            .conn
            .prepare_cached("SELECT 1 FROM pieces WHERE hash = ?1")?;
        Ok(statement.exists([hash.as_bytes()])?)
    }

    /// The content of a piece, if it is there.
    ///
    /// # Errors
    ///
    /// Returns an error if the database cannot be read.
    pub fn piece(&self, hash: &ContentHash) -> Result<Option<Vec<u8>>, StoreError> {
        let mut statement = self
            .conn
            .prepare_cached("SELECT content FROM pieces WHERE hash = ?1")?;
        let found = statement.query_row([hash.as_bytes()], |row| row.get(0));
        Ok(found.optional()?)
    }

    /// Stores a piece. That `hash` is the hash of `content` is the caller's claim.
    ///
    /// # Errors
    ///
    /// Returns a database error.
    pub fn add_piece(&mut self, hash: &ContentHash, content: &[u8]) -> Result<(), StoreError> {
        self.conn
            .prepare_cached("INSERT OR REPLACE INTO pieces (hash, content) VALUES (?1, ?2)")?
            .execute((hash.as_bytes(), content))?;
        Ok(())
    }

    /// A value stored by [`set_value`](Self::set_value), or nothing.
    ///
    /// # Errors
    ///
    /// Returns an error if the database cannot be read.
    pub fn value(&self, name: &str) -> Result<Option<Vec<u8>>, StoreError> {
        meta(&self.conn, name)
    }

    /// Stores a value of the caller under `name`, in place of an earlier one.
    ///
    /// # Errors
    ///
    /// Returns a database error.
    pub fn set_value(&mut self, name: &str, value: &[u8]) -> Result<(), StoreError> {
        set_meta(&self.conn, name, value)
    }
}

impl fmt::Debug for Staging {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Staging").finish_non_exhaustive()
    }
}
