//! Entries of group histories.

use connect_core::{
    group_log::{GroupEntry, GroupId, GroupLog},
    identity::ProfileId,
};
use rusqlite::params;

use crate::{Store, StoreError, database::array_from_db};

impl Store {
    /// Stores an entry. Returns `false` if there was nothing to store.
    ///
    /// Of two entries that one author signed with the same number both are
    /// kept, as a proof; any further ones are dropped. Membership is not
    /// checked here.
    ///
    /// Store the owner's own entries before sending them.
    ///
    /// # Errors
    ///
    /// Returns a database error.
    pub fn add_group_entry(&mut self, entry: &GroupEntry) -> Result<bool, StoreError> {
        let added = self.conn.execute(
            "INSERT INTO group_entries (group_id, author, sequence, hash, entry)
             SELECT ?1, ?2, ?3, ?4, ?5
             WHERE (SELECT count(*) FROM group_entries
                    WHERE group_id = ?1 AND author = ?2 AND sequence = ?3) < 2
             ON CONFLICT DO NOTHING",
            params![
                entry.group().as_bytes(),
                entry.author().as_bytes(),
                // All 64 bits are kept; the order of the numbers is not used.
                entry.sequence().cast_signed(),
                entry.hash().as_bytes(),
                entry.encode()
            ],
        )?;
        Ok(added > 0)
    }

    /// Stores the first entry of `author` that the owner may see, for
    /// [`GroupLog::set_start`]. Returns `false` and changes nothing if entries
    /// of this author are already stored.
    ///
    /// # Errors
    ///
    /// Returns a database error.
    pub fn set_group_start(
        &mut self,
        group: GroupId,
        author: ProfileId,
        sequence: u64,
    ) -> Result<bool, StoreError> {
        let changed = self.conn.execute(
            "INSERT INTO group_starts (group_id, author, sequence)
             SELECT ?1, ?2, ?3
             WHERE NOT EXISTS (SELECT 1 FROM group_entries WHERE group_id = ?1 AND author = ?2)
             ON CONFLICT DO UPDATE SET sequence = excluded.sequence",
            params![group.as_bytes(), author.as_bytes(), sequence.cast_signed()],
        )?;
        Ok(changed > 0)
    }

    /// Rebuilds a group's history from everything stored for it. The history
    /// of an unknown group is empty.
    ///
    /// # Errors
    ///
    /// Returns an error if the database cannot be read.
    pub fn group_log(&self, group: GroupId) -> Result<GroupLog, StoreError> {
        let mut log = GroupLog::new(group);

        let mut statement = self
            .conn
            .prepare_cached("SELECT author, sequence FROM group_starts WHERE group_id = ?1")?;
        let mut rows = statement.query([group.as_bytes()])?;
        while let Some(row) = rows.next()? {
            let author = ProfileId::from_bytes(row.get(0)?).map_err(|_| StoreError::Damaged)?;
            log.set_start(author, row.get::<_, i64>(1)?.cast_unsigned())
                .map_err(|_| StoreError::Damaged)?;
        }

        // In the order of arrival, because the first of two contradicting
        // entries counts.
        let mut statement = self
            .conn
            .prepare_cached("SELECT entry FROM group_entries WHERE group_id = ?1 ORDER BY id")?;
        let mut rows = statement.query([group.as_bytes()])?;
        while let Some(row) = rows.next()? {
            let bytes: Vec<u8> = row.get(0)?;
            let entry = GroupEntry::decode(&bytes).map_err(|_| StoreError::Damaged)?;
            // Entries before the visible history are refused again, as they
            // were when they arrived.
            let _ = log.insert(entry);
        }
        Ok(log)
    }

    /// All groups for which something is stored.
    ///
    /// # Errors
    ///
    /// Returns an error if the database cannot be read.
    pub fn groups(&self) -> Result<Vec<GroupId>, StoreError> {
        let mut statement = self.conn.prepare_cached(
            "SELECT group_id FROM group_entries UNION SELECT group_id FROM group_starts",
        )?;
        let mut rows = statement.query([])?;
        let mut groups = Vec::new();
        while let Some(row) = rows.next()? {
            let id: Vec<u8> = row.get(0)?;
            groups.push(GroupId::from_bytes(array_from_db(&id)?));
        }
        Ok(groups)
    }

    /// Removes everything stored for a group.
    ///
    /// # Errors
    ///
    /// Returns a database error.
    pub fn remove_group(&mut self, group: GroupId) -> Result<(), StoreError> {
        let tx = self.transaction()?;
        for table in ["group_entries", "group_starts"] {
            tx.execute(
                &format!("DELETE FROM {table} WHERE group_id = ?1"),
                [group.as_bytes()],
            )?;
        }
        tx.commit()?;
        Ok(())
    }
}
