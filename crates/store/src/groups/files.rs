//! Files that messages in groups name.
//!
//! Any member who has got a file in the group can pass it on. A device never says that it
//! has one from somewhere else: until it has fetched the file in this group, it does as if
//! it did not know it.

use std::collections::HashSet;

use connect_core::{
    content_store::ContentHash,
    group_log::{ChainId, ChainKind, EntryHash, GroupId},
    group_state::GroupState,
    group_state::Role,
    identity::ProfileId,
};
use rusqlite::{Connection, params};

use super::{
    log::{GroupRow, Stage, all_groups, find_group, profile_from_db},
    people::is_blocked,
    rules,
};
use crate::{
    Attachment, FileState, Store, StoreError,
    database::{time_from_db, time_to_db},
    files::{incoming_file_limit, size_from_db, size_to_db},
};

/// Files that are looked at when one is needed that a certain member could have.
const MAX_CANDIDATES: usize = 500;

/// A file to get from any member of a group.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WantedGroupFile {
    /// The group in which it was sent.
    pub group: GroupId,
    /// Hash of its content.
    pub hash: ContentHash,
    /// Its size as claimed by the author.
    pub size: u64,
    /// Whether it is here already from an earlier message in this group that everybody
    /// involved could see. Only then may the others notice that it is not fetched.
    pub is_shared: bool,
}

/// The use of a file by one message of a group.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct GroupFileUse {
    /// The group.
    pub group: GroupId,
    /// The message that names the file.
    pub message: EntryHash,
    /// Hash of the file's content.
    pub hash: ContentHash,
    /// Whether the file should be in the content store.
    pub state: FileState,
}

/// A message that names a file.
struct Naming {
    chain: ChainId,
    sequence: u64,
    state: FileState,
}

/// The messages of a group that name a file and count.
fn naming(conn: &Connection, group: i64, hash: &ContentHash) -> Result<Vec<Naming>, StoreError> {
    let mut statement = conn.prepare_cached(
        "SELECT author, period, generation, group_messages.sequence, group_attachments.state
         FROM group_attachments JOIN group_messages ON group_messages.id = message
                                JOIN group_chains ON group_chains.id = chain
         WHERE group_attachments.hash = ?2 AND group_messages.group_number = ?1 AND void = 0",
    )?;
    let mut rows = statement.query(params![group, hash.as_bytes()])?;
    let mut found = Vec::new();
    while let Some(row) = rows.next()? {
        found.push(Naming {
            chain: ChainId {
                author: profile_from_db(row.get(0)?)?,
                period: row.get(1)?,
                generation: time_from_db(row.get(2)?)?,
                kind: ChainKind::Messages,
            },
            sequence: time_from_db(row.get(3)?)?,
            state: FileState::from_db(row.get(4)?)?,
        });
    }
    Ok(found)
}

/// Whether a file is here from a message in this group that `reader` can see.
fn is_here_for(
    conn: &Connection,
    group: i64,
    state: &GroupState,
    reader: &ProfileId,
    hash: &ContentHash,
) -> Result<bool, StoreError> {
    let named = naming(conn, group, hash)?;
    Ok(named.iter().any(|named| {
        named.state == FileState::Available
            && state.is_present(reader)
            && state.start(reader, &named.chain) <= named.sequence
    }))
}

/// The state in which a file of a new message starts.
pub(crate) fn first_state(
    conn: &Connection,
    group: &GroupRow,
    state: &GroupState,
    author: &ProfileId,
    attachment: &Attachment,
    daily_limit: u64,
    now: u64,
) -> Result<FileState, StoreError> {
    if is_blocked(conn, author)? {
        return Ok(FileState::TooLarge);
    }
    if is_here_for(conn, group.number, state, author, &attachment.hash)? {
        return Ok(FileState::Waiting);
    }
    if attachment.size > incoming_file_limit(conn)? {
        return Ok(FileState::TooLarge);
    }
    // The limit for a single file does not stop somebody who sends a lot of them.
    let sizes = conn
        .prepare_cached(
            "SELECT size FROM group_attachments JOIN group_messages ON group_messages.id = message
                                                JOIN group_chains ON group_chains.id = chain
             WHERE group_messages.group_number = ?1 AND author = ?2 AND state <> 2
               AND group_messages.stored_at > ?3",
        )?
        .query_map(
            params![
                group.number,
                author.as_bytes(),
                time_to_db(now.saturating_sub(24 * 60 * 60))
            ],
            |row| row.get::<_, i64>(0),
        )?
        .collect::<Result<Vec<_>, _>>()?;
    let total = sizes.into_iter().fold(attachment.size, |total, size| {
        total.saturating_add(size.unsigned_abs())
    });
    Ok(if total <= daily_limit {
        FileState::Waiting
    } else {
        FileState::TooLarge
    })
}

impl Store {
    /// The oldest file that waits to be fetched and that `peer` could have. Files in
    /// `without` are left out.
    ///
    /// # Errors
    ///
    /// Returns an error if the database cannot be read.
    pub fn next_group_file(
        &self,
        peer: &ProfileId,
        without: &HashSet<(GroupId, ContentHash)>,
    ) -> Result<Option<WantedGroupFile>, StoreError> {
        for group in all_groups(&self.conn)? {
            if group.stage != Stage::Joined {
                continue;
            }
            let state = self.group_state(&group)?;
            if !state.is_present(&self.owner) || !state.is_present(peer) {
                continue;
            }
            let limit_of_rules = rules::effective(&self.conn, &group, &state)?.max_file_bytes;
            let mut statement = self.conn.prepare_cached(
                "SELECT group_attachments.hash, size FROM group_attachments
                     JOIN group_messages ON group_messages.id = message
                 WHERE state = 1 AND void = 0 AND group_number = ?1
                 ORDER BY position, number LIMIT ?2",
            )?;
            let limit = i64::try_from(MAX_CANDIDATES).unwrap_or(i64::MAX);
            let mut rows = statement.query([group.number, limit])?;
            while let Some(row) = rows.next()? {
                let hash = ContentHash::from_bytes(row.get(0)?);
                if without.contains(&(group.id, hash)) {
                    continue;
                }
                let named = naming(&self.conn, group.number, &hash)?;
                let waiting = named.iter().filter(|n| n.state == FileState::Waiting);
                let mut waiting =
                    waiting.filter(|named| state.start(peer, &named.chain) <= named.sequence);
                let Some(first) = waiting.next() else {
                    continue;
                };
                let author = first.chain.author;
                let size = size_from_db(row.get(1)?)?;
                // Too large by the rules: the message is not shown, so nothing of it
                // is fetched.
                let is_held_back = limit_of_rules > 0
                    && size > limit_of_rules
                    && state.role(&author).is_none_or(|role| role < Role::Admin);
                if is_held_back {
                    continue;
                }
                return Ok(Some(WantedGroupFile {
                    group: group.id,
                    hash,
                    size,
                    is_shared: is_here_for(&self.conn, group.number, &state, &author, &hash)?,
                }));
            }
        }
        Ok(None)
    }

    /// Whether `peer` may have this file, because it is here from a message in this group
    /// that they can see.
    ///
    /// # Errors
    ///
    /// Returns an error if the database cannot be read.
    pub fn is_group_file_offered(
        &self,
        peer: &ProfileId,
        group: &GroupId,
        hash: &ContentHash,
    ) -> Result<bool, StoreError> {
        let Some(group) = find_group(&self.conn, group)? else {
            return Ok(false);
        };
        let state = self.group_state(&group)?;
        is_here_for(&self.conn, group.number, &state, peer, hash)
    }

    /// The messages of a group that wait for this file.
    ///
    /// # Errors
    ///
    /// Returns a database error.
    pub fn group_messages_waiting_for(
        &self,
        group: &GroupId,
        hash: &ContentHash,
    ) -> Result<Vec<EntryHash>, StoreError> {
        let waiting = self
            .conn
            .prepare_cached(
                "SELECT DISTINCT group_messages.hash FROM group_attachments
                     JOIN group_messages ON group_messages.id = message
                     JOIN groups ON groups.id = group_number
                 WHERE group_id = ?1 AND group_attachments.hash = ?2
                   AND group_attachments.state = 1 AND void = 0",
            )?
            .query_map(params![group.as_bytes(), hash.as_bytes()], |row| {
                row.get(0).map(EntryHash::from_bytes)
            })?
            .collect::<Result<_, _>>()?;
        Ok(waiting)
    }

    fn change_group_file(
        &mut self,
        group: &GroupId,
        message: &EntryHash,
        hash: &ContentHash,
        condition: &str,
        state: FileState,
    ) -> Result<bool, StoreError> {
        let changed = self.conn.execute(
            &format!(
                "UPDATE group_attachments SET state = ?4 WHERE hash = ?3 AND {condition}
                   AND message = (SELECT group_messages.id FROM group_messages
                                      JOIN groups ON groups.id = group_number
                                  WHERE group_id = ?1 AND hash = ?2)"
            ),
            params![
                group.as_bytes(),
                message.as_bytes(),
                hash.as_bytes(),
                state.to_db()
            ],
        )?;
        Ok(changed > 0)
    }

    /// Records that a file for which `message` waited is in the content store. Returns
    /// `false` if the message does not wait for it any more.
    ///
    /// # Errors
    ///
    /// Returns a database error.
    pub fn group_file_arrived(
        &mut self,
        group: &GroupId,
        message: &EntryHash,
        hash: &ContentHash,
    ) -> Result<bool, StoreError> {
        self.change_group_file(group, message, hash, "state = 1", FileState::Available)
    }

    /// Fetches a file of `message` that was too large, whatever its size. Returns `false`
    /// if there is no such file.
    ///
    /// # Errors
    ///
    /// Returns a database error.
    pub fn request_group_file(
        &mut self,
        group: &GroupId,
        message: &EntryHash,
        hash: &ContentHash,
    ) -> Result<bool, StoreError> {
        self.change_group_file(group, message, hash, "state IN (2, 3)", FileState::Waiting)
    }

    /// Records that a file is gone from the content store. It is fetched again, also if
    /// the owner has sent it: the others have it.
    ///
    /// # Errors
    ///
    /// Returns a database error.
    pub fn group_file_lost(
        &mut self,
        group: &GroupId,
        message: &EntryHash,
        hash: &ContentHash,
    ) -> Result<bool, StoreError> {
        self.change_group_file(group, message, hash, "state = 0", FileState::Waiting)
    }

    /// Every file named by a message in a group, for comparing the content store with the
    /// messages.
    ///
    /// # Errors
    ///
    /// Returns an error if the database cannot be read.
    pub fn group_file_uses(&self) -> Result<Vec<GroupFileUse>, StoreError> {
        let mut statement = self.conn.prepare(
            "SELECT DISTINCT group_id, group_messages.hash, group_attachments.hash,
                             group_attachments.state
             FROM group_attachments JOIN group_messages ON group_messages.id = message
                                    JOIN groups ON groups.id = group_number",
        )?;
        let mut rows = statement.query([])?;
        let mut uses = Vec::new();
        while let Some(row) = rows.next()? {
            uses.push(GroupFileUse {
                group: GroupId::from_bytes(row.get(0)?),
                message: EntryHash::from_bytes(row.get(1)?),
                hash: ContentHash::from_bytes(row.get(2)?),
                state: FileState::from_db(row.get(3)?)?,
            });
        }
        Ok(uses)
    }
}

/// Fetches files that were too large before and no longer are.
pub(crate) fn raise_limit(conn: &Connection, limit: u64) -> Result<(), StoreError> {
    conn.execute(
        "UPDATE group_attachments SET state = 1 WHERE state = 2 AND size <= ?1
           AND message IN (SELECT group_messages.id FROM group_messages
                               JOIN group_chains ON group_chains.id = chain
                           WHERE author NOT IN (SELECT profile FROM group_people WHERE blocked = 1)
                             AND author NOT IN (SELECT profile FROM contacts WHERE state = 2))",
        [size_to_db(limit)],
    )?;
    Ok(())
}
