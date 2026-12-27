//! What two members have to tell each other so that both know everything.
//!
//! Each side says how long the chains are that it has. The other one asks for what it is
//! missing, and it does not matter who wrote it. Entries are taken only in their order.

use std::collections::BTreeMap;

use connect_core::{
    group_log::{ChainEnd, ChainId, ChainKind, EntryHash, Fit, GroupEntry, GroupId, GroupNonce},
    group_state::GroupState,
    identity::ProfileId,
};
use rusqlite::{Connection, OptionalExtension, params};

use super::{
    content::{GroupAction, GroupChange},
    log::{
        ChainRow, GroupRow, Stage, all_groups, chains, create_chain, evaluate, find_chain,
        find_group, hash_at, heads, insert_entry,
    },
    membership::settle,
    messages::{Own, Placed, UnusedGroupFiles, apply, apply_erased, hide_what_does_not_count},
};
use crate::{
    Store, StoreError,
    database::{time_from_db, time_to_db},
};

/// Chains of one person in one membership. Everybody has one more with each new device.
const MAX_GENERATIONS: usize = 32;

/// Protection against members who write without end. What exceeds it is not lost, only
/// fetched later.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GroupLimits {
    /// Entries that are taken from one author in a group within an hour.
    pub entries_per_hour: u64,
    /// Bytes that are taken from one author in a group within an hour.
    pub bytes_per_hour: u64,
    /// Bytes of files of one author in a group that are fetched within a day without
    /// asking the user.
    pub file_bytes_per_day: u64,
    /// Bytes that are ever taken for the changes of a group by one ordinary member. All
    /// of them are read to work out who belongs to the group. A name and an address take
    /// less than two kilobytes.
    pub member_control_bytes: u64,
    /// Bytes that are kept for a group to which the owner has not agreed to belong.
    pub bytes_before_joining: u64,
}

impl Default for GroupLimits {
    fn default() -> Self {
        Self {
            entries_per_hour: 2000,
            bytes_per_hour: 16 * 1024 * 1024,
            file_bytes_per_day: 1024 * 1024 * 1024,
            member_control_bytes: 1024 * 1024,
            bytes_before_joining: 4 * 1024 * 1024,
        }
    }
}

/// What this device tells a member about a group.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupNews {
    /// Who made it.
    pub creator: ProfileId,
    /// Shows that the creator made it, see [`GroupId::of`].
    pub nonce: GroupNonce,
    /// Whether the other one belongs to it.
    pub is_member: bool,
    /// The lengths of the chains that the other one may have.
    pub heads: Vec<(ChainId, u64)>,
}

/// Entries that are missing here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WantedEntries {
    /// Of which chain.
    pub chain: ChainId,
    /// The first one that is missing.
    pub from: u64,
}

/// What [`Store::wanted_group_entries`] has found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Wanted {
    /// What to ask for, the most important first.
    pub entries: Vec<WantedEntries>,
    /// Whether something else is missing whose author has written too much lately.
    pub is_paused: bool,
}

/// An entry on its way between two members.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupItem {
    /// The encoded [`GroupEntry`].
    pub entry: Vec<u8>,
    /// Its content, unless the author has deleted it.
    pub payload: Option<Vec<u8>>,
    /// The entry with which the author did that, and its content.
    pub deletion: Option<(Vec<u8>, Vec<u8>)>,
}

/// What [`Store::accept_group_entries`] did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[must_use]
pub struct Accepted {
    /// How many entries were new.
    pub stored: usize,
    /// Something was not signed by its author, or was not what was asked for. The one
    /// who sent it is not honest.
    pub is_forged: bool,
    /// The members, their roles or the name have changed.
    pub is_group_changed: bool,
    /// The owner was invited, or the invitation was taken back.
    pub is_standing_changed: bool,
    /// Files that messages no longer use.
    pub unused: UnusedGroupFiles,
}

impl Store {
    /// Changes the protection against flooding for this session.
    pub fn set_group_limits(&mut self, limits: GroupLimits) {
        self.group_limits = limits;
    }

    /// The groups about which this device has something to say.
    ///
    /// # Errors
    ///
    /// Returns an error if the database cannot be read.
    pub fn groups_to_sync(&self) -> Result<Vec<GroupId>, StoreError> {
        let groups = all_groups(&self.conn)?.into_iter();
        let groups = groups.filter(|group| group.stage != Stage::Offered);
        Ok(groups.map(|group| group.id).collect())
    }

    /// What `reader` may know about a group. Nothing if they never belonged to it or this
    /// device does not know it.
    ///
    /// # Errors
    ///
    /// Returns an error if the database cannot be read.
    pub fn group_news(
        &self,
        group: &GroupId,
        reader: &ProfileId,
    ) -> Result<Option<GroupNews>, StoreError> {
        let found = find_group(&self.conn, group)?;
        let Some(group) = found.filter(|found| found.stage != Stage::Offered) else {
            return Ok(None);
        };
        let state = self.group_state(&group)?;
        if state.member(reader).is_none() {
            return Ok(None);
        }
        let mut heads = Vec::new();
        for chain in chains(&self.conn, group.number)? {
            let length = chain.end.next.min(state.readable(reader, &chain.id));
            if length > state.start(reader, &chain.id) {
                heads.push((chain.id, length));
            }
        }
        Ok(Some(GroupNews {
            creator: group.creator,
            nonce: group.nonce,
            is_member: state.is_present(reader),
            heads,
        }))
    }

    /// What somebody has whose chains are as long as in `theirs`, and this device has not.
    /// `generation` is that of this device: nobody else writes its chains.
    ///
    /// Changes of the group come first and alone, because they decide about the rest.
    ///
    /// # Errors
    ///
    /// Returns an error if the database cannot be read.
    pub fn wanted_group_entries(
        &self,
        group: &GroupId,
        generation: u64,
        theirs: &BTreeMap<ChainId, u64>,
        now: u64,
    ) -> Result<Wanted, StoreError> {
        let mut wanted = Wanted::default();
        let Some(group) = find_group(&self.conn, group)? else {
            return Ok(wanted);
        };
        if matches!(group.stage, Stage::Left | Stage::Forgotten) {
            // A new invitation has to be noticed.
            if theirs.keys().all(|chain| chain.kind == ChainKind::Messages) {
                return Ok(wanted);
            }
        }
        let state = self.group_state(&group)?;
        let reads_messages = group.stage == Stage::Joined && state.is_present(&self.owner);
        let known = chains(&self.conn, group.number)?;
        let mut messages = Vec::new();
        for (chain, length) in theirs {
            let is_own = chain.author == self.owner && chain.generation == generation;
            let is_message = chain.kind == ChainKind::Messages;
            if is_own || !chain.is_valid() || (is_message && !reads_messages) {
                continue;
            }
            // Nobody has been let in with this number.
            let Some(end) = state.end(chain) else {
                continue;
            };
            let here = known.iter().find(|row| row.id == *chain);
            if here.is_some_and(|row| row.is_split) {
                continue;
            }
            let next = here.map_or(0, |row| row.end.next);
            let from = next.max(state.start(&self.owner, chain));
            if from >= (*length).min(end) {
                continue;
            }
            let siblings = known.iter().filter(|row| {
                let ChainId {
                    author,
                    period,
                    kind,
                    ..
                } = row.id;
                (author, period, kind) == (chain.author, chain.period, chain.kind)
            });
            if here.is_none() && siblings.count() >= MAX_GENERATIONS {
                continue;
            }
            if !is_message
                && !state.had_office(chain)
                && self.control_bytes(&group, Some(&chain.author))?
                    >= self.group_limits.member_control_bytes
            {
                continue;
            }
            if !self.has_room(&group, &chain.author, now)? {
                wanted.is_paused = true;
                continue;
            }
            let missing = WantedEntries {
                chain: *chain,
                from,
            };
            if is_message {
                messages.push(missing);
            } else {
                wanted.entries.push(missing);
            }
        }
        if wanted.entries.is_empty() {
            wanted.entries = messages;
        }
        Ok(wanted)
    }

    /// How many entries of whom are missing here if there are chains as long as in
    /// `theirs`. See [`wanted_group_entries`](Self::wanted_group_entries).
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownGroup`] or a database error.
    pub fn group_gaps(
        &self,
        group: &GroupId,
        generation: u64,
        theirs: &BTreeMap<ChainId, u64>,
    ) -> Result<Vec<(ProfileId, u64)>, StoreError> {
        let group = self.known_group(group)?;
        let state = self.group_state(&group)?;
        let here = heads(&self.conn, group.number)?;
        let mut gaps = BTreeMap::new();
        for (chain, length) in theirs {
            let is_own = chain.author == self.owner && chain.generation == generation;
            let Some(end) = state.end(chain).filter(|_| !is_own) else {
                continue;
            };
            let next = here.get(chain).copied().unwrap_or(0);
            let first = next.max(state.start(&self.owner, chain));
            let missing = (*length).min(end).saturating_sub(first);
            if missing > 0 {
                let count: &mut u64 = gaps.entry(chain.author).or_default();
                *count = count.saturating_add(missing);
            }
        }
        Ok(gaps.into_iter().collect())
    }

    /// What the changes of a group take, by one author or by all.
    fn control_bytes(
        &self,
        group: &GroupRow,
        author: Option<&ProfileId>,
    ) -> Result<u64, StoreError> {
        let bytes: i64 = self
            .conn
            .prepare_cached(
                "SELECT coalesce(sum(length(entry) + coalesce(length(payload), 0)), 0)
                 FROM group_entries JOIN group_chains ON group_chains.id = chain
                 WHERE group_number = ?1 AND kind = 0 AND (?2 IS NULL OR author = ?2)",
            )?
            .query_row(
                params![group.number, author.map(ProfileId::as_bytes)],
                |row| row.get(0),
            )?;
        time_from_db(bytes)
    }

    /// Whether more may be taken from this author now.
    fn has_room(&self, group: &GroupRow, author: &ProfileId, now: u64) -> Result<bool, StoreError> {
        let limits = self.group_limits;
        if !matches!(group.stage, Stage::Joined) {
            let kept = self.control_bytes(group, None)?;
            if kept >= limits.bytes_before_joining {
                return Ok(false);
            }
        }
        // What the owner wrote on another device is no flood.
        if *author == self.owner {
            return Ok(true);
        }
        let (count, bytes): (i64, i64) = self
            .conn
            .prepare_cached(
                "SELECT count(*), coalesce(sum(length(entry) + coalesce(length(payload), 0)), 0)
                 FROM group_chains JOIN group_entries ON group_chains.id = chain
                 WHERE group_number = ?1 AND author = ?2 AND stored_at > ?3 AND stored_at <= ?4",
            )?
            .query_row(
                params![
                    group.number,
                    author.as_bytes(),
                    time_to_db(now.saturating_sub(60 * 60)),
                    time_to_db(now)
                ],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
        Ok(time_from_db(count)? < limits.entries_per_hour
            && time_from_db(bytes)? < limits.bytes_per_hour)
    }

    /// Entries of a chain from number `from` on, for `reader`, up to about `max_bytes`.
    /// Returns none if they may not have them.
    ///
    /// # Errors
    ///
    /// Returns an error if the database cannot be read.
    pub fn group_entries_for(
        &self,
        reader: &ProfileId,
        group: &GroupId,
        chain: &ChainId,
        from: u64,
        max_bytes: usize,
    ) -> Result<Vec<GroupItem>, StoreError> {
        let found = find_group(&self.conn, group)?;
        let Some(group) = found.filter(|found| found.stage != Stage::Offered) else {
            return Ok(Vec::new());
        };
        let state = self.group_state(&group)?;
        let Some(row) = find_chain(&self.conn, group.number, chain)? else {
            return Ok(Vec::new());
        };
        let from = from.max(state.start(reader, chain));
        // What does not count does not have to be passed on either.
        let end = state
            .readable(reader, chain)
            .min(state.end(chain).unwrap_or(0));
        let mut statement = self.conn.prepare_cached(
            "SELECT entry, payload, erased_by FROM group_entries
             WHERE chain = ?1 AND sequence >= ?2 AND sequence < ?3 ORDER BY sequence",
        )?;
        let range = params![row.number, time_to_db(from), time_to_db(end)];
        let mut rows = statement.query(range)?;
        let (mut items, mut bytes) = (Vec::new(), 0);
        while let Some(row) = rows.next()? {
            let payload: Option<Vec<u8>> = row.get(1)?;
            let deletion = match (&payload, row.get(2)?) {
                (Some(_), _) => None,
                // Its deletion has not arrived here yet. Somebody else can pass it on.
                (None, None) => break,
                (None, Some(deletion)) => Some(self.entry_with_payload(deletion)?),
            };
            let item = GroupItem {
                entry: row.get(0)?,
                payload,
                deletion,
            };
            let size = |bytes: &Option<Vec<u8>>| bytes.as_ref().map_or(0, Vec::len);
            let proof = item.deletion.as_ref();
            bytes += item.entry.len()
                + size(&item.payload)
                + proof.map_or(0, |(entry, payload)| entry.len() + payload.len());
            if bytes > max_bytes && !items.is_empty() {
                break;
            }
            items.push(item);
        }
        Ok(items)
    }

    fn entry_with_payload(&self, number: i64) -> Result<(Vec<u8>, Vec<u8>), StoreError> {
        let found = self
            .conn
            .prepare_cached("SELECT entry, payload FROM group_entries WHERE id = ?1")?
            .query_row([number], |row| Ok((row.get(0)?, row.get(1)?)))
            .optional()?;
        found.ok_or(StoreError::Damaged)
    }

    /// Stores entries of `chain` that somebody has sent, whoever it was. They have to be in
    /// their order and to follow what is here. Those from the first unusable one on are
    /// dropped.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownGroup`] or a database error. Nothing is stored then.
    pub fn accept_group_entries(
        &mut self,
        group: &GroupId,
        chain: &ChainId,
        items: &[GroupItem],
        now: u64,
    ) -> Result<Accepted, StoreError> {
        let owner = self.owner;
        let group = find_group(&self.conn, group)?.ok_or(StoreError::UnknownGroup)?;
        let state = self.group_state(&group)?;
        let mut accepted = Accepted::default();
        let Some(limit) = state.end(chain) else {
            return Ok(accepted);
        };
        if chain.kind == ChainKind::Messages && !state.is_present(&owner) {
            return Ok(accepted);
        }
        let start = state.start(&owner, chain);
        let own = Own {
            profile: owner,
            generation: None,
            daily_files: self.group_limits.file_bytes_per_day,
        };
        let tx = self.transaction()?;
        for item in items {
            let taken = take(&tx, &group, &state, chain, item, start, limit, own, now)?;
            match taken {
                Taken::Stored(unused) => {
                    accepted.stored += 1;
                    accepted.unused.extend(unused);
                }
                Taken::Known => {}
                Taken::Useless => break,
                Taken::Forged => {
                    accepted.is_forged = true;
                    break;
                }
            }
        }
        if accepted.stored > 0 && chain.kind == ChainKind::Control {
            let after = evaluate(&tx, &group)?;
            accepted.is_group_changed = after != *state;
            if accepted.is_group_changed {
                hide_what_does_not_count(&tx, &owner, &group, &after)?;
            }
            accepted.is_standing_changed = settle(&tx, &owner, &group, &after)?;
        }
        tx.commit()?;
        if chain.kind == ChainKind::Control {
            self.forget_group_state(&group);
        }
        Ok(accepted)
    }
}

enum Taken {
    Stored(UnusedGroupFiles),
    /// It was here already.
    Known,
    /// It does not fit, for whatever reason.
    Useless,
    Forged,
}

#[allow(clippy::too_many_arguments)]
fn take(
    conn: &Connection,
    group: &GroupRow,
    state: &GroupState,
    chain: &ChainId,
    item: &GroupItem,
    start: u64,
    limit: u64,
    own: Own,
    now: u64,
) -> Result<Taken, StoreError> {
    let Ok(entry) = GroupEntry::decode(&item.entry) else {
        return Ok(Taken::Forged);
    };
    if entry.group() != group.id || entry.chain() != *chain {
        return Ok(Taken::Forged);
    }
    if entry.sequence() >= limit {
        return Ok(Taken::Useless);
    }
    let mut row = create_chain(conn, group.number, chain)?;
    if row.is_split {
        return Ok(Taken::Useless);
    }
    if start > row.end.next {
        // The history begins here for the owner.
        row.end = ChainEnd {
            next: start,
            last: None,
        };
    }
    match row.end.check(&entry) {
        Fit::Next => {}
        Fit::Gap => return Ok(Taken::Useless),
        Fit::Earlier => {
            let known = hash_at(conn, row.number, entry.sequence())?;
            if known.is_none_or(|known| known == entry.hash()) {
                return Ok(Taken::Known);
            }
            return split(conn, &row, &entry);
        }
        Fit::Split => return split(conn, &row, &entry),
    }
    if let Some(payload) = &item.payload {
        if !entry.matches(payload) {
            return Ok(Taken::Forged);
        }
        let number = insert_entry(conn, &row, &entry, Some(payload), now)?;
        let placed = placed(&row, &entry, number);
        let unused = match GroupChange::decode(payload) {
            Some(change) if chain.kind == ChainKind::Messages => {
                apply(conn, group, state, &placed, &change, own, now)?
            }
            _ => Vec::new(),
        };
        return Ok(Taken::Stored(unused));
    }
    // Only the author can say that the content is gone.
    let Some(deletion) = deletion_of(&entry, item) else {
        return Ok(Taken::Forged);
    };
    let number = insert_entry(conn, &row, &entry, None, now)?;
    let placed = placed(&row, &entry, number);
    apply_erased(conn, group, &placed, &deletion, now)?;
    Ok(Taken::Stored(Vec::new()))
}

fn placed(row: &ChainRow, entry: &GroupEntry, number: i64) -> Placed {
    Placed {
        entry: number,
        chain: row.id,
        chain_number: row.number,
        sequence: entry.sequence(),
        hash: entry.hash(),
    }
}

/// Keeps the proof that an author has signed two versions, and takes nothing more of the
/// chain: nobody could tell which of the two the rest belongs to.
fn split(conn: &Connection, row: &ChainRow, entry: &GroupEntry) -> Result<Taken, StoreError> {
    conn.execute(
        "UPDATE group_chains SET split = ?2 WHERE id = ?1",
        params![row.number, entry.encode()],
    )?;
    Ok(Taken::Useless)
}

/// The author's own word that the content of `entry` is deleted.
fn deletion_of(entry: &GroupEntry, item: &GroupItem) -> Option<GroupChange> {
    let (proof, payload) = item.deletion.as_ref()?;
    let proof = GroupEntry::decode(proof).ok()?;
    let is_by_author = proof.author() == entry.author()
        && proof.group() == entry.group()
        && [proof.chain().kind, entry.chain().kind] == [ChainKind::Messages; 2]
        && proof.matches(payload);
    let hash: EntryHash = entry.hash();
    let change = GroupChange::decode(payload)?;
    let erases = is_by_author && matches!(change.action, GroupAction::Delete { .. });
    (erases && change.action.erases(&hash)).then_some(change)
}
