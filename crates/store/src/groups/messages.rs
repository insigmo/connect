//! Messages of groups: writing them, and putting them together from the chains.
//!
//! Edits, deletions and reactions are kept apart from the messages, because they can
//! arrive first: another member may have them already.

use std::sync::Arc;

use connect_core::{
    content_store::ContentHash,
    group_log::{ChainId, ChainKind, EntryHash, GroupId},
    group_state::GroupState,
    identity::ProfileId,
};
use rusqlite::{Connection, OptionalExtension, Row, params};

use super::{
    content::{GroupAction, GroupChange, GroupContent, MAX_GROUP_VERSIONS},
    files::first_state,
    log::{
        ChainRow, GroupRow, GroupSigner, Stage, chains, create_chain, insert_entry, profile_from_db,
    },
    people::is_blocked,
    rules::{self, Withheld, Written, put_rules},
};
use crate::{
    Attachment, FileState, PageStart, Position, Reaction, Store, StoreError,
    database::{array_from_db, time_from_db, time_to_db},
    files::{size_from_db, size_to_db},
    messages::page_len,
};

/// Files that messages no longer use, by message.
pub type UnusedGroupFiles = Vec<(EntryHash, ContentHash)>;

/// A stored message of a group.
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent facts about a message"
)]
pub struct GroupMessage {
    /// Names it on all devices.
    pub id: EntryHash,
    /// Who wrote it.
    pub author: ProfileId,
    /// Place in the conversation, in the order of arrival on this device.
    pub position: Position,
    /// The current content. Empty if the message was deleted.
    pub content: GroupContent,
    /// When the author claims to have written it, in Unix seconds.
    pub sent_at: u64,
    /// When this device stored it, in Unix seconds.
    pub stored_at: u64,
    /// Whether the author changed the text.
    pub edited: bool,
    /// Whether the author deleted the message.
    pub deleted: bool,
    /// Whether the owner has blocked the author. Do not show the content unasked.
    pub is_blocked: bool,
    /// Why the rules of the group hold it back, if they do.
    pub withheld: Option<Withheld>,
    /// Everybody's reactions, without those of blocked people.
    pub reactions: Vec<Reaction>,
    /// Whether each file in `content.attachments` is on this device, in the same order.
    pub file_states: Vec<FileState>,
    /// For a message of the owner: the others who should have it and the ones among them
    /// who do. Both are 0 for messages of others.
    pub recipients: usize,
    /// See [`recipients`](Self::recipients).
    pub received: usize,
    /// Its author asked that it makes no sound.
    pub quiet: bool,
}

/// Where an entry stands and who wrote it.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Placed {
    /// Its row.
    pub(crate) entry: i64,
    pub(crate) chain: ChainId,
    /// The row of the chain.
    pub(crate) chain_number: i64,
    pub(crate) sequence: u64,
    pub(crate) hash: EntryHash,
}

/// The content of a deleted entry is gone. Who passes the entry on has to show why.
fn erase(
    conn: &Connection,
    group: i64,
    author: &ProfileId,
    hash: &EntryHash,
    deletion: i64,
) -> Result<(), StoreError> {
    conn.prepare_cached(
        "UPDATE group_entries SET payload = NULL, erased_by = ?4
         WHERE hash = ?3 AND chain IN (SELECT id FROM group_chains
             WHERE group_number = ?1 AND author = ?2 AND kind = 1)",
    )?
    .execute(params![group, author.as_bytes(), hash.as_bytes(), deletion])?;
    Ok(())
}

/// The entry with which `author` has deleted this message.
fn deletion_of(
    conn: &Connection,
    group: i64,
    author: &ProfileId,
    target: &EntryHash,
) -> Result<Option<i64>, StoreError> {
    Ok(conn
        .prepare_cached(
            "SELECT entry FROM group_edits
             WHERE group_number = ?1 AND target = ?2 AND author = ?3 AND text IS NULL",
        )?
        .query_row(
            params![group, target.as_bytes(), author.as_bytes()],
            |row| row.get(0),
        )
        .optional()?)
}

/// Removes what is left of a deleted message. Returns the files that it used.
fn strip(
    conn: &Connection,
    group: i64,
    author: &ProfileId,
    target: &EntryHash,
) -> Result<UnusedGroupFiles, StoreError> {
    let message: Option<i64> = conn
        .prepare_cached(
            "SELECT group_messages.id FROM group_messages
             JOIN group_chains ON group_chains.id = chain
             WHERE group_messages.group_number = ?1 AND hash = ?2 AND author = ?3",
        )?
        .query_row(
            params![group, target.as_bytes(), author.as_bytes()],
            |row| row.get(0),
        )
        .optional()?;
    let Some(message) = message else {
        return Ok(Vec::new());
    };
    let unused = files_of(conn, message, *target)?;
    conn.execute(
        "DELETE FROM group_attachments WHERE message = ?1",
        [message],
    )?;
    conn.execute(
        "UPDATE group_messages SET text = '', reply_to = NULL, deleted = 1 WHERE id = ?1",
        [message],
    )?;
    Ok(unused)
}

fn files_of(
    conn: &Connection,
    message: i64,
    id: EntryHash,
) -> Result<UnusedGroupFiles, StoreError> {
    let files = conn
        .prepare_cached("SELECT hash FROM group_attachments WHERE message = ?1")?
        .query_map([message], |row| {
            row.get(0).map(|hash| (id, ContentHash::from_bytes(hash)))
        })?
        .collect::<Result<_, _>>()?;
    Ok(files)
}

/// Puts a row for a message at the end of the conversation.
fn add_message(
    conn: &Connection,
    group: i64,
    placed: &Placed,
    content: Option<&GroupContent>,
    sent_at: u64,
    now: u64,
) -> Result<i64, StoreError> {
    conn.prepare_cached(
        "INSERT INTO group_messages
             (group_number, chain, sequence, hash, position, text, reply_to, sent_at, stored_at,
              deleted)
         VALUES (?1, ?2, ?3, ?4, (SELECT coalesce(max(position), 0) + 1 FROM group_messages),
                 ?5, ?6, ?7, ?8, ?9)",
    )?
    .execute(params![
        group,
        placed.chain_number,
        time_to_db(placed.sequence),
        placed.hash.as_bytes(),
        content.map_or("", |content| content.text.as_str()),
        content
            .and_then(|content| content.reply_to.as_ref())
            .map(EntryHash::as_bytes),
        time_to_db(sent_at),
        time_to_db(now),
        content.is_none()
    ])?;
    Ok(conn.last_insert_rowid())
}

/// The owner and their present device.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Own {
    pub(crate) profile: ProfileId,
    /// Nothing while entries of others are taken: they cannot come from this device.
    pub(crate) generation: Option<u64>,
    /// Bytes of files that are fetched from one author within a day.
    pub(crate) daily_files: u64,
}

/// Gives a stored entry of a message chain its effect. Returns the files that are not
/// used any more.
pub(crate) fn apply(
    conn: &Connection,
    group: &GroupRow,
    state: &GroupState,
    placed: &Placed,
    change: &GroupChange,
    own: Own,
    now: u64,
) -> Result<UnusedGroupFiles, StoreError> {
    let author = placed.chain.author;
    match &change.action {
        GroupAction::Message(content) => {
            if let Some(deletion) = deletion_of(conn, group.number, &author, &placed.hash)? {
                add_message(conn, group.number, placed, None, change.sent_at, now)?;
                erase(conn, group.number, &author, &placed.hash, deletion)?;
                return Ok(Vec::new());
            }
            let sent_at = change.sent_at;
            let message = add_message(conn, group.number, placed, Some(content), sent_at, now)?;
            if let GroupAction::Message(GroupContent {
                channel: Some(channel),
                ..
            }) = &change.action
            {
                conn.execute(
                    "UPDATE group_messages SET channel = ?2 WHERE id = ?1",
                    params![message, channel],
                )?;
            }
            if change.quiet {
                conn.execute(
                    "UPDATE group_messages SET quiet = 1 WHERE id = ?1",
                    [message],
                )?;
            }
            let is_from_here =
                author == own.profile && own.generation == Some(placed.chain.generation);
            for (number, attachment) in (0_i64..).zip(&content.attachments) {
                let first = if is_from_here {
                    FileState::Available
                } else {
                    first_state(
                        conn,
                        group,
                        state,
                        &author,
                        attachment,
                        own.daily_files,
                        now,
                    )?
                };
                conn.prepare_cached(
                    "INSERT INTO group_attachments (message, number, hash, file_name, size, state)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                )?
                .execute(params![
                    message,
                    number,
                    attachment.hash.as_bytes(),
                    attachment.file_name,
                    size_to_db(attachment.size),
                    first.to_db()
                ])?;
            }
        }
        GroupAction::Delete { target, edits } => {
            put_edit(conn, group.number, placed, target, None)?;
            for erased in std::iter::once(target).chain(edits) {
                erase(conn, group.number, &author, erased, placed.entry)?;
            }
            return strip(conn, group.number, &author, target);
        }
        GroupAction::Edit { target, text } => {
            if let Some(deletion) = deletion_of(conn, group.number, &author, target)? {
                erase(conn, group.number, &author, &placed.hash, deletion)?;
            } else {
                put_edit(conn, group.number, placed, target, Some(text))?;
            }
        }
        GroupAction::Reaction { target, reaction } => {
            put_reaction(conn, group.number, placed, target, reaction.as_deref())?;
        }
        GroupAction::Pin { target, revision } => {
            let at = change.sent_at;
            put_pin(conn, group.number, placed, *target, *revision, at)?;
        }
        GroupAction::Rules { rules, revision } => {
            let at = change.sent_at;
            put_rules(conn, group.number, placed, rules, *revision, at)?;
        }
        // The board is put together when it is looked at.
        GroupAction::Draw(_) | GroupAction::Erase { .. } => {}
    }
    Ok(Vec::new())
}

/// Records the newest text of a message, or its end if there is no text.
fn put_edit(
    conn: &Connection,
    group: i64,
    placed: &Placed,
    target: &EntryHash,
    text: Option<&str>,
) -> Result<(), StoreError> {
    conn.prepare_cached(
        "INSERT INTO group_edits
             (group_number, target, author, period, generation, sequence, text, entry)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
         ON CONFLICT DO UPDATE SET
             period = excluded.period, generation = excluded.generation,
             sequence = excluded.sequence, text = excluded.text, entry = excluded.entry
         WHERE text IS NOT NULL
           AND (excluded.text IS NULL
                OR (excluded.period, excluded.generation, excluded.sequence)
                    > (period, generation, sequence))",
    )?
    .execute(params![
        group,
        target.as_bytes(),
        placed.chain.author.as_bytes(),
        placed.chain.period,
        time_to_db(placed.chain.generation),
        time_to_db(placed.sequence),
        text,
        placed.entry
    ])?;
    Ok(())
}

fn put_reaction(
    conn: &Connection,
    group: i64,
    placed: &Placed,
    target: &EntryHash,
    reaction: Option<&str>,
) -> Result<(), StoreError> {
    conn.prepare_cached(
        "INSERT INTO group_reactions
             (group_number, target, author, period, generation, sequence, reaction)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
         ON CONFLICT DO UPDATE SET
             period = excluded.period, generation = excluded.generation,
             sequence = excluded.sequence, reaction = excluded.reaction
         WHERE (excluded.period, excluded.generation, excluded.sequence)
             > (period, generation, sequence)",
    )?
    .execute(params![
        group,
        target.as_bytes(),
        placed.chain.author.as_bytes(),
        placed.chain.period,
        time_to_db(placed.chain.generation),
        time_to_db(placed.sequence),
        reaction
    ])?;
    Ok(())
}

fn put_pin(
    conn: &Connection,
    group: i64,
    placed: &Placed,
    target: Option<EntryHash>,
    revision: u32,
    sent_at: u64,
) -> Result<(), StoreError> {
    conn.prepare_cached(
        "INSERT INTO group_pins
             (group_number, author, period, generation, sequence, target, revision, sent_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
         ON CONFLICT DO UPDATE SET
             period = excluded.period, generation = excluded.generation,
             sequence = excluded.sequence, target = excluded.target,
             revision = excluded.revision, sent_at = excluded.sent_at
         WHERE (excluded.period, excluded.generation, excluded.sequence)
             > (period, generation, sequence)",
    )?
    .execute(params![
        group,
        placed.chain.author.as_bytes(),
        placed.chain.period,
        time_to_db(placed.chain.generation),
        time_to_db(placed.sequence),
        target.as_ref().map(EntryHash::as_bytes),
        revision,
        time_to_db(sent_at)
    ])?;
    Ok(())
}

/// Takes an entry whose author has deleted its content. `deletion` is how they said so.
pub(crate) fn apply_erased(
    conn: &Connection,
    group: &GroupRow,
    placed: &Placed,
    deletion: &GroupChange,
    now: u64,
) -> Result<(), StoreError> {
    // Whether it was the message or one of its edits.
    if matches!(&deletion.action, GroupAction::Delete { target, .. } if *target == placed.hash) {
        add_message(conn, group.number, placed, None, deletion.sent_at, now)?;
    }
    Ok(())
}

/// Hides what was written after the end of somebody's membership, and shows what was
/// hidden without reason. Call it after every change of the group.
///
/// The owner keeps what they wrote themselves, even if nobody else will ever see it.
pub(crate) fn hide_what_does_not_count(
    conn: &Connection,
    owner: &ProfileId,
    group: &GroupRow,
    state: &GroupState,
) -> Result<(), StoreError> {
    let all = chains(conn, group.number)?;
    let all = all.iter().filter(|c| c.id.kind == ChainKind::Messages);
    let mut affected = Vec::new();
    let end_of = |chain: &ChainRow| match state.end(&chain.id) {
        _ if chain.id.author == *owner => u64::MAX,
        end => end.unwrap_or(0),
    };
    for chain in all.clone() {
        let end = end_of(chain);
        let changed = conn
            .prepare_cached(
                "UPDATE group_messages SET void = (sequence >= ?2)
                 WHERE chain = ?1 AND void <> (sequence >= ?2)",
            )?
            .execute(params![chain.number, time_to_db(end)])?;
        if (changed > 0 || chain.end.next > end) && !affected.contains(&chain.id.author) {
            affected.push(chain.id.author);
        }
    }
    // Only the newest edit and reaction are kept, so an earlier one has to be found again.
    for author in affected {
        for table in ["group_edits", "group_reactions", "group_pins"] {
            conn.execute(
                &format!("DELETE FROM {table} WHERE group_number = ?1 AND author = ?2"),
                params![group.number, author.as_bytes()],
            )?;
        }
        for chain in all.clone().filter(|chain| chain.id.author == author) {
            replay(conn, group, chain, end_of(chain))?;
        }
    }
    Ok(())
}

fn replay(
    conn: &Connection,
    group: &GroupRow,
    chain: &ChainRow,
    end: u64,
) -> Result<(), StoreError> {
    let mut statement = conn.prepare_cached(
        "SELECT id, sequence, hash, payload FROM group_entries
         WHERE chain = ?1 AND sequence < ?2 AND payload IS NOT NULL ORDER BY sequence",
    )?;
    let mut rows = statement.query(params![chain.number, time_to_db(end)])?;
    while let Some(row) = rows.next()? {
        let placed = Placed {
            entry: row.get(0)?,
            chain: chain.id,
            chain_number: chain.number,
            sequence: time_from_db(row.get(1)?)?,
            hash: EntryHash::from_bytes(row.get(2)?),
        };
        let payload: Vec<u8> = row.get(3)?;
        let change = GroupChange::decode(&payload);
        let sent_at = change.as_ref().map_or(0, |change| change.sent_at);
        match change.map(|change| change.action) {
            Some(GroupAction::Edit { target, text }) => {
                put_edit(conn, group.number, &placed, &target, Some(&text))?;
            }
            Some(GroupAction::Delete { target, .. }) => {
                put_edit(conn, group.number, &placed, &target, None)?;
            }
            Some(GroupAction::Reaction { target, reaction }) => {
                put_reaction(conn, group.number, &placed, &target, reaction.as_deref())?;
            }
            Some(GroupAction::Pin { target, revision }) => {
                put_pin(conn, group.number, &placed, target, revision, sent_at)?;
            }
            Some(GroupAction::Rules { rules, revision }) => {
                put_rules(conn, group.number, &placed, &rules, revision, sent_at)?;
            }
            Some(GroupAction::Message(_) | GroupAction::Draw(_) | GroupAction::Erase { .. })
            | None => {}
        }
    }
    Ok(())
}

/// A message as far as it matters for changing it.
struct Target {
    author: ProfileId,
    is_deleted: bool,
}

fn find_target(conn: &Connection, group: i64, id: &EntryHash) -> Result<Target, StoreError> {
    let found: Option<([u8; 32], bool)> = conn
        .prepare_cached(
            "SELECT author, deleted FROM group_messages
             JOIN group_chains ON group_chains.id = chain
             WHERE group_messages.group_number = ?1 AND hash = ?2 AND void = 0",
        )?
        .query_row(params![group, id.as_bytes()], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .optional()?;
    let (author, is_deleted) = found.ok_or(StoreError::UnknownMessage)?;
    Ok(Target {
        author: profile_from_db(author)?,
        is_deleted,
    })
}

/// The edits of a message whose content is still there.
fn edits_of(
    conn: &Connection,
    group: i64,
    author: &ProfileId,
    target: &EntryHash,
) -> Result<Vec<EntryHash>, StoreError> {
    let mut statement = conn.prepare_cached(
        "SELECT hash, payload FROM group_entries JOIN group_chains ON group_chains.id = chain
         WHERE group_number = ?1 AND author = ?2 AND kind = 1 AND payload IS NOT NULL",
    )?;
    let mut rows = statement.query(params![group, author.as_bytes()])?;
    let mut edits = Vec::new();
    while let Some(row) = rows.next()? {
        let payload: Vec<u8> = row.get(1)?;
        if let Some(change) = GroupChange::decode(&payload)
            && matches!(&change.action, GroupAction::Edit { target: other, .. } if other == target)
        {
            edits.push(EntryHash::from_bytes(row.get(0)?));
        }
    }
    Ok(edits)
}

impl Store {
    /// Writes a message to a group. Its files must already be in the content store.
    ///
    /// `then` runs before the message is stored for good, with its name, and can still
    /// prevent it.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownGroup`], [`StoreError::NotInGroup`],
    /// [`StoreError::InvalidContent`], the error of `then` or a database error.
    pub fn send_group_message<E: From<StoreError>>(
        &mut self,
        signer: &GroupSigner<'_>,
        group: &GroupId,
        content: GroupContent,
        now: u64,
        then: impl FnOnce(EntryHash) -> Result<(), E>,
    ) -> Result<EntryHash, E> {
        let action = GroupAction::Message(content);
        let (id, _) = self.write_to_group(signer, group, now, false, |_, _| Ok(action), then)?;
        Ok(id)
    }

    /// As [`send_group_message`](Self::send_group_message), but it makes no sound.
    ///
    /// # Errors
    ///
    /// As there.
    pub fn send_quiet_group_message<E: From<StoreError>>(
        &mut self,
        signer: &GroupSigner<'_>,
        group: &GroupId,
        content: GroupContent,
        now: u64,
        then: impl FnOnce(EntryHash) -> Result<(), E>,
    ) -> Result<EntryHash, E> {
        let action = GroupAction::Message(content);
        let (id, _) = self.write_to_group(signer, group, now, true, |_, _| Ok(action), then)?;
        Ok(id)
    }

    /// Pins a message for the whole group, or takes the pin away.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownMessage`], [`StoreError::MessageDeleted`] or the
    /// errors of [`send_group_message`](Self::send_group_message).
    pub fn pin_in_group(
        &mut self,
        signer: &GroupSigner<'_>,
        group: &GroupId,
        target: Option<EntryHash>,
        now: u64,
    ) -> Result<(), StoreError> {
        let pin = |conn: &Connection, group: i64| {
            if let Some(target) = target
                && find_target(conn, group, &target)?.is_deleted
            {
                return Err(StoreError::MessageDeleted);
            }
            let last: u32 = conn.query_row(
                "SELECT coalesce(max(revision), 0) FROM group_pins WHERE group_number = ?1",
                [group],
                |row| row.get(0),
            )?;
            Ok(GroupAction::Pin {
                target,
                revision: last.saturating_add(1),
            })
        };
        self.write_to_group(signer, group, now, false, pin, |_| Ok::<_, StoreError>(()))?;
        Ok(())
    }

    /// The message that is pinned in the group, if one is. What blocked people pinned
    /// does not count.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownGroup`] or a database error.
    pub fn group_pinned(&self, group: &GroupId) -> Result<Option<EntryHash>, StoreError> {
        let group = self.known_group(group)?;
        let mut statement = self.conn.prepare_cached(
            "SELECT author, target FROM group_pins WHERE group_number = ?1
             ORDER BY revision DESC, sent_at DESC, author DESC",
        )?;
        let mut rows = statement.query([group.number])?;
        while let Some(row) = rows.next()? {
            if !is_blocked(&self.conn, &profile_from_db(row.get(0)?)?)? {
                let target: Option<[u8; 32]> = row.get(1)?;
                return Ok(target.map(EntryHash::from_bytes));
            }
        }
        Ok(None)
    }

    /// Changes the text of one of the owner's messages.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::NotAuthor`], [`StoreError::UnknownMessage`],
    /// [`StoreError::MessageDeleted`], [`StoreError::RevisionsExhausted`] or the errors of
    /// [`send_group_message`](Self::send_group_message).
    pub fn edit_group_message(
        &mut self,
        signer: &GroupSigner<'_>,
        group: &GroupId,
        target: EntryHash,
        text: String,
        now: u64,
    ) -> Result<(), StoreError> {
        let owner = self.owner;
        let edit = |conn: &Connection, group: i64| {
            own_target(conn, group, &owner, &target)?;
            let is_only_text = files_of(conn, message_row(conn, group, &target)?, target)?;
            if text.is_empty() && is_only_text.is_empty() {
                return Err(crate::InvalidContent::Empty.into());
            }
            if edits_of(conn, group, &owner, &target)?.len() + 2 > MAX_GROUP_VERSIONS {
                return Err(StoreError::RevisionsExhausted);
            }
            Ok(GroupAction::Edit { target, text })
        };
        self.write_to_group(signer, group, now, false, edit, |_| Ok::<_, StoreError>(()))?;
        Ok(())
    }

    /// Deletes one of the owner's messages on all devices. Returns the files to release
    /// in the content store.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::NotAuthor`], [`StoreError::UnknownMessage`],
    /// [`StoreError::MessageDeleted`] or the errors of
    /// [`send_group_message`](Self::send_group_message).
    pub fn delete_group_message(
        &mut self,
        signer: &GroupSigner<'_>,
        group: &GroupId,
        target: EntryHash,
        now: u64,
    ) -> Result<UnusedGroupFiles, StoreError> {
        let owner = self.owner;
        let delete = |conn: &Connection, group: i64| {
            own_target(conn, group, &owner, &target)?;
            let edits = edits_of(conn, group, &owner, &target)?;
            Ok(GroupAction::Delete { target, edits })
        };
        let done = self.write_to_group(signer, group, now, false, delete, |_| {
            Ok::<_, StoreError>(())
        });
        done.map(|(_, unused)| unused)
    }

    /// Sets the owner's reaction to any message, or takes it back.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownMessage`], [`StoreError::MessageDeleted`] or the
    /// errors of [`send_group_message`](Self::send_group_message).
    pub fn react_in_group(
        &mut self,
        signer: &GroupSigner<'_>,
        group: &GroupId,
        target: EntryHash,
        reaction: Option<String>,
        now: u64,
    ) -> Result<(), StoreError> {
        let react = |conn: &Connection, group: i64| {
            if find_target(conn, group, &target)?.is_deleted {
                return Err(StoreError::MessageDeleted);
            }
            Ok(GroupAction::Reaction { target, reaction })
        };
        self.write_to_group(
            signer,
            group,
            now,
            false,
            react,
            |_| Ok::<_, StoreError>(()),
        )?;
        Ok(())
    }

    /// Signs the next entry of the owner's message chain and gives it its effect.
    pub(super) fn write_to_group<E: From<StoreError>>(
        &mut self,
        signer: &GroupSigner<'_>,
        group: &GroupId,
        now: u64,
        quiet: bool,
        action: impl FnOnce(&Connection, i64) -> Result<GroupAction, StoreError>,
        then: impl FnOnce(EntryHash) -> Result<(), E>,
    ) -> Result<(EntryHash, UnusedGroupFiles), E> {
        let owner = self.owner;
        let daily_files = self.group_limits.file_bytes_per_day;
        let group = self.known_group(group)?;
        let state = self.group_state(&group)?;
        let member = state.member(&owner).filter(|member| member.is_present());
        let period = match member {
            Some(member) if group.stage == Stage::Joined => member.period(),
            _ => return Err(StoreError::NotInGroup.into()),
        };
        let rules = rules::effective(&self.conn, &group, &state)?;
        let tx = self.transaction()?;
        let action = action(&tx, group.number)?;
        action.validate().map_err(StoreError::from)?;
        if let GroupAction::Message(content) = &action
            && let Some(reason) = rules.withholds(
                &tx,
                group.number,
                &state,
                &Written {
                    author: &owner,
                    content,
                    sent_at: now,
                    row: i64::MAX,
                },
            )?
        {
            return Err(StoreError::AgainstRules(reason).into());
        }
        let mut change = GroupChange::new(action, now)?;
        change.quiet = quiet;
        let payload = change.encode();
        let id = ChainId {
            author: owner,
            period,
            generation: signer.generation,
            kind: ChainKind::Messages,
        };
        let chain = create_chain(&tx, group.number, &id)?;
        let entry = chain.end.append(signer.key, group.id, id, &payload);
        let entry = entry.map_err(|_| StoreError::RevisionsExhausted)?;
        let placed = Placed {
            entry: insert_entry(&tx, &chain, &entry, Some(&payload), now)?,
            chain: id,
            chain_number: chain.number,
            sequence: entry.sequence(),
            hash: entry.hash(),
        };
        let own = Own {
            profile: owner,
            generation: Some(signer.generation),
            daily_files,
        };
        let unused = apply(&tx, &group, &state, &placed, &change, own, now)?;
        then(entry.hash())?;
        tx.commit().map_err(StoreError::from)?;
        Ok((entry.hash(), unused))
    }

    /// Part of the conversation of a group, oldest message first. Returns at most `limit`
    /// messages, and never more than [`MAX_PAGE_LEN`](crate::MAX_PAGE_LEN).
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownGroup`] or a database error.
    pub fn group_messages(
        &self,
        group: &GroupId,
        start: PageStart,
        limit: usize,
    ) -> Result<Vec<GroupMessage>, StoreError> {
        self.group_channel_messages(group, None, start, limit)
    }

    /// As [`group_messages`](Self::group_messages), but only those of a channel if
    /// one is named.
    ///
    /// # Errors
    ///
    /// As there.
    pub fn group_channel_messages(
        &self,
        group: &GroupId,
        channel: Option<&str>,
        start: PageStart,
        limit: usize,
    ) -> Result<Vec<GroupMessage>, StoreError> {
        let group = self.known_group(group)?;
        let (condition, order, position) = match start {
            PageStart::Newest => ("<=", "DESC", i64::MAX),
            PageStart::Before(position) => ("<", "DESC", position.0),
            PageStart::After(position) => (">", "ASC", position.0),
        };
        let mut messages = self.load_group_messages(
            &group,
            &format!(
                "AND position {condition} ?2 AND (?4 IS NULL OR group_messages.channel = ?4)
                 ORDER BY position {order} LIMIT ?3"
            ),
            params![group.number, position, page_len(limit), channel],
        )?;
        if order == "DESC" {
            messages.reverse();
        }
        Ok(messages)
    }

    /// One message of a group, or nothing if it is not known.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownGroup`] or a database error.
    pub fn group_message(
        &self,
        group: &GroupId,
        id: &EntryHash,
    ) -> Result<Option<GroupMessage>, StoreError> {
        let group = self.known_group(group)?;
        let params = params![group.number, id.as_bytes()];
        let found = self.load_group_messages(&group, "AND hash = ?2", params)?;
        Ok(found.into_iter().next())
    }

    fn load_group_messages(
        &self,
        group: &GroupRow,
        rest: &str,
        params: impl rusqlite::Params,
    ) -> Result<Vec<GroupMessage>, StoreError> {
        let state = self.group_state(group)?;
        let rules = rules::effective(&self.conn, group, &state)?;
        let mut statement = self.conn.prepare_cached(&format!(
            "SELECT group_messages.id, hash, group_chains.author, position, group_messages.text, reply_to,
                    sent_at, stored_at, deleted, edit.text, group_messages.chain,
                    group_messages.sequence, group_chains.period, group_chains.generation
             FROM group_messages JOIN group_chains ON group_chains.id = group_messages.chain
             LEFT JOIN group_edits AS edit
                 ON edit.group_number = group_messages.group_number AND edit.target = hash
                AND edit.author = group_chains.author
             WHERE group_messages.group_number = ?1 AND void = 0 {rest}"
        ))?;
        let mut rows = statement.query(params)?;
        let mut messages = Vec::new();
        while let Some(row) = rows.next()? {
            let mut message = self.read_group_message(group, &state, row)?;
            if !message.deleted {
                let written = Written {
                    author: &message.author,
                    content: &message.content,
                    sent_at: message.sent_at,
                    row: row.get(0)?,
                };
                message.withheld = rules.withholds(&self.conn, group.number, &state, &written)?;
            }
            messages.push(message);
        }
        Ok(messages)
    }

    fn read_group_message(
        &self,
        group: &GroupRow,
        state: &Arc<GroupState>,
        row: &Row<'_>,
    ) -> Result<GroupMessage, StoreError> {
        let id = EntryHash::from_bytes(row.get(1)?);
        let author = profile_from_db(row.get(2)?)?;
        let deleted: bool = row.get(8)?;
        let (attachments, file_states) = load_files(&self.conn, row.get(0)?)?;
        let original: String = row.get(4)?;
        let newer: Option<String> = row.get(9)?;
        // An edit that would leave the message empty does not count.
        let newer = newer.filter(|text| !deleted && (!text.is_empty() || !attachments.is_empty()));
        let reply_to: Option<[u8; 32]> = row.get(5)?;
        let mut message = GroupMessage {
            id,
            author,
            position: Position(row.get(3)?),
            edited: newer.is_some(),
            content: GroupContent {
                text: newer.unwrap_or(original),
                attachments,
                reply_to: reply_to.map(EntryHash::from_bytes),
                channel: self.conn.query_row(
                    "SELECT channel FROM group_messages WHERE id = ?1",
                    [row.get::<_, i64>(0)?],
                    |row| row.get(0),
                )?,
            },
            sent_at: time_from_db(row.get(6)?)?,
            stored_at: time_from_db(row.get(7)?)?,
            deleted,
            is_blocked: is_blocked(&self.conn, &author)?,
            withheld: None,
            reactions: Vec::new(),
            file_states,
            recipients: 0,
            received: 0,
            quiet: self.conn.query_row(
                "SELECT quiet FROM group_messages WHERE id = ?1",
                [row.get::<_, i64>(0)?],
                |row| row.get(0),
            )?,
        };
        if !deleted {
            message.reactions = self.reactions_to(group.number, &id)?;
        }
        if author == self.owner {
            let chain = ChainId {
                author,
                period: row.get(12)?,
                generation: time_from_db(row.get(13)?)?,
                kind: ChainKind::Messages,
            };
            let sequence = time_from_db(row.get(11)?)?;
            let recipients = self.recipients(state, &chain, row.get(10)?, sequence)?;
            message.recipients = recipients.len();
            message.received = recipients.iter().filter(|(_, has_it)| *has_it).count();
        }
        Ok(message)
    }

    fn reactions_to(&self, group: i64, target: &EntryHash) -> Result<Vec<Reaction>, StoreError> {
        let mut statement = self.conn.prepare_cached(
            "SELECT author, reaction FROM group_reactions
             WHERE group_number = ?1 AND target = ?2 AND reaction IS NOT NULL ORDER BY author",
        )?;
        let mut rows = statement.query(params![group, target.as_bytes()])?;
        let mut reactions = Vec::new();
        while let Some(row) = rows.next()? {
            let author = profile_from_db(row.get(0)?)?;
            if !is_blocked(&self.conn, &author)? {
                reactions.push(Reaction {
                    author,
                    reaction: row.get(1)?,
                });
            }
        }
        Ok(reactions)
    }

    /// The members who should have an entry of the owner, and whether they have it.
    fn recipients(
        &self,
        state: &GroupState,
        chain: &ChainId,
        chain_number: i64,
        sequence: u64,
    ) -> Result<Vec<(ProfileId, bool)>, StoreError> {
        let mut recipients = Vec::new();
        let does_count = state.end(chain).is_some_and(|end| sequence < end);
        for (profile, member) in state.members() {
            if *profile == self.owner
                || !member.is_present()
                || state.start(profile, chain) > sequence
            {
                continue;
            }
            let length: Option<i64> = self
                .conn
                .prepare_cached(
                    "SELECT length FROM group_receipts WHERE chain = ?1 AND member = ?2",
                )?
                .query_row(params![chain_number, profile.as_bytes()], |row| row.get(0))
                .optional()?;
            let has_it = does_count && length > Some(time_to_db(sequence));
            recipients.push((*profile, has_it));
        }
        Ok(recipients)
    }

    /// The members who should get a message of the owner, and whether each of them has
    /// told this device that they have it. Somebody may have got it from another member
    /// and not told yet.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownGroup`], [`StoreError::UnknownMessage`],
    /// [`StoreError::NotAuthor`] or a database error.
    pub fn group_recipients(
        &self,
        group: &GroupId,
        id: &EntryHash,
    ) -> Result<Vec<(ProfileId, bool)>, StoreError> {
        let group = self.known_group(group)?;
        if find_target(&self.conn, group.number, id)?.author != self.owner {
            return Err(StoreError::NotAuthor);
        }
        let (chain, sequence): (i64, i64) = self
            .conn
            .prepare_cached(
                "SELECT chain, sequence FROM group_messages WHERE group_number = ?1 AND hash = ?2",
            )?
            .query_row(params![group.number, id.as_bytes()], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })?;
        let all = chains(&self.conn, group.number)?;
        let found = all.iter().find(|row| row.number == chain);
        let id = found.ok_or(StoreError::Damaged)?.id;
        let state = self.group_state(&group)?;
        self.recipients(&state, &id, chain, time_from_db(sequence)?)
    }

    /// Marks everything up to and including `through` as read. The others are not told.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownGroup`] or a database error.
    pub fn mark_group_read(
        &mut self,
        group: &GroupId,
        through: Position,
    ) -> Result<bool, StoreError> {
        let group = self.known_group(group)?;
        // A position beyond the end would hide messages that come later.
        let changed = self.conn.execute(
            "UPDATE groups SET read_position = min(?2,
                 (SELECT coalesce(max(position), 0) FROM group_messages WHERE group_number = ?1))
             WHERE id = ?1 AND read_position < ?2",
            params![group.number, through.0],
        )?;
        Ok(changed > 0)
    }

    pub(crate) fn unread_in_group(&self, group: &GroupRow) -> Result<u64, StoreError> {
        let count: i64 = self
            .conn
            .prepare_cached(
                "SELECT count(*) FROM group_messages
                 JOIN group_chains ON group_chains.id = chain
                 WHERE group_messages.group_number = ?1 AND position > ?2 AND void = 0
                   AND deleted = 0 AND author <> ?3
                   AND author NOT IN (SELECT profile FROM group_people WHERE blocked = 1)
                   AND author NOT IN (SELECT profile FROM contacts WHERE state = 2)",
            )?
            .query_row(
                params![group.number, group.read_position, self.owner.as_bytes()],
                |row| row.get(0),
            )?;
        u64::try_from(count).map_err(|_| StoreError::Damaged)
    }
}

fn message_row(conn: &Connection, group: i64, id: &EntryHash) -> Result<i64, StoreError> {
    let found = conn
        .prepare_cached("SELECT id FROM group_messages WHERE group_number = ?1 AND hash = ?2")?
        .query_row(params![group, id.as_bytes()], |row| row.get(0))
        .optional()?;
    found.ok_or(StoreError::UnknownMessage)
}

fn own_target(
    conn: &Connection,
    group: i64,
    owner: &ProfileId,
    target: &EntryHash,
) -> Result<(), StoreError> {
    let found = find_target(conn, group, target)?;
    if found.author != *owner {
        return Err(StoreError::NotAuthor);
    }
    if found.is_deleted {
        return Err(StoreError::MessageDeleted);
    }
    Ok(())
}

fn load_files(
    conn: &Connection,
    message: i64,
) -> Result<(Vec<Attachment>, Vec<FileState>), StoreError> {
    let mut statement = conn.prepare_cached(
        "SELECT hash, file_name, size, state FROM group_attachments
         WHERE message = ?1 ORDER BY number",
    )?;
    let mut rows = statement.query([message])?;
    let (mut attachments, mut states) = (Vec::new(), Vec::new());
    while let Some(row) = rows.next()? {
        let hash: Vec<u8> = row.get(0)?;
        attachments.push(Attachment {
            hash: ContentHash::from_bytes(array_from_db(&hash)?),
            file_name: row.get(1)?,
            size: size_from_db(row.get(2)?)?,
        });
        states.push(FileState::from_db(row.get(3)?)?);
    }
    Ok((attachments, states))
}
