//! Chains and entries in the database.

use std::{collections::BTreeMap, sync::Arc};

use connect_core::{
    group_log::{ChainEnd, ChainId, ChainKind, EntryHash, GroupEntry, GroupId},
    group_state::{GroupState, Operation, Operations},
    identity::{ProfileId, ProfileKey},
};
use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::{
    Store, StoreError,
    database::{time_from_db, time_to_db},
};

/// Whoever writes into groups on this device.
#[derive(Debug, Clone, Copy)]
pub struct GroupSigner<'a> {
    /// The key of the owner.
    pub key: &'a ProfileKey,
    /// The generation of the record of this device.
    pub generation: u64,
}

/// How this device stands to a group, apart from what the others say.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stage {
    /// A contact has mentioned it. Nothing shows yet that the owner belongs to it.
    Offered,
    /// The owner was added and has not agreed.
    Invited,
    Joined,
    /// The owner has left or was removed before agreeing.
    Left,
    /// As before, and the owner does not want to see it any more. It stays until
    /// somebody knows that the owner has left.
    Forgotten,
}

impl Stage {
    pub(crate) fn to_db(self) -> i64 {
        match self {
            Self::Offered => 0,
            Self::Invited => 1,
            Self::Joined => 2,
            Self::Left => 3,
            Self::Forgotten => 4,
        }
    }

    fn from_db(value: i64) -> Result<Self, StoreError> {
        Ok(match value {
            0 => Self::Offered,
            1 => Self::Invited,
            2 => Self::Joined,
            3 => Self::Left,
            4 => Self::Forgotten,
            _ => return Err(StoreError::Damaged),
        })
    }
}

/// A row of `groups`.
#[derive(Debug, Clone, Copy)]
pub(crate) struct GroupRow {
    pub(crate) number: i64,
    pub(crate) id: GroupId,
    pub(crate) creator: ProfileId,
    pub(crate) nonce: [u8; 16],
    pub(crate) stage: Stage,
    pub(crate) added_at: u64,
    pub(crate) read_position: i64,
}

const GROUP_COLUMNS: &str = "id, group_id, creator, nonce, state, added_at, read_position";

fn read_group(row: &Row<'_>) -> Result<GroupRow, StoreError> {
    Ok(GroupRow {
        number: row.get(0)?,
        id: GroupId::from_bytes(row.get(1)?),
        creator: profile_from_db(row.get(2)?)?,
        nonce: row.get(3)?,
        stage: Stage::from_db(row.get(4)?)?,
        added_at: time_from_db(row.get(5)?)?,
        read_position: row.get(6)?,
    })
}

pub(crate) fn profile_from_db(bytes: [u8; 32]) -> Result<ProfileId, StoreError> {
    ProfileId::from_bytes(bytes).map_err(|_| StoreError::Damaged)
}

/// A row of `group_chains`.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ChainRow {
    pub(crate) number: i64,
    pub(crate) id: ChainId,
    pub(crate) end: ChainEnd,
    /// The author has signed contradicting entries, so nothing more is taken.
    pub(crate) is_split: bool,
}

const CHAIN_COLUMNS: &str =
    "id, author, period, generation, kind, next, last, split IS NOT NULL AS is_split";

pub(crate) fn kind_to_db(kind: ChainKind) -> i64 {
    match kind {
        ChainKind::Control => 0,
        ChainKind::Messages => 1,
    }
}

fn read_chain(row: &Row<'_>) -> Result<ChainRow, StoreError> {
    let last: Option<[u8; 32]> = row.get(6)?;
    Ok(ChainRow {
        number: row.get(0)?,
        id: ChainId {
            author: profile_from_db(row.get(1)?)?,
            period: row.get(2)?,
            generation: time_from_db(row.get(3)?)?,
            kind: match row.get(4)? {
                0 => ChainKind::Control,
                1 => ChainKind::Messages,
                _ => return Err(StoreError::Damaged),
            },
        },
        end: ChainEnd {
            next: time_from_db(row.get(5)?)?,
            last: last.map(EntryHash::from_bytes),
        },
        is_split: row.get(7)?,
    })
}

pub(crate) fn find_group(
    conn: &Connection,
    group: &GroupId,
) -> Result<Option<GroupRow>, StoreError> {
    let mut statement = conn.prepare_cached(&format!(
        "SELECT {GROUP_COLUMNS} FROM groups WHERE group_id = ?1"
    ))?;
    let mut rows = statement.query([group.as_bytes()])?;
    rows.next()?.map(read_group).transpose()
}

pub(crate) fn all_groups(conn: &Connection) -> Result<Vec<GroupRow>, StoreError> {
    let mut statement =
        conn.prepare_cached(&format!("SELECT {GROUP_COLUMNS} FROM groups ORDER BY id"))?;
    let mut rows = statement.query([])?;
    let mut groups = Vec::new();
    while let Some(row) = rows.next()? {
        groups.push(read_group(row)?);
    }
    Ok(groups)
}

pub(crate) fn chains(conn: &Connection, group: i64) -> Result<Vec<ChainRow>, StoreError> {
    let mut statement = conn.prepare_cached(&format!(
        "SELECT {CHAIN_COLUMNS} FROM group_chains WHERE group_number = ?1
         ORDER BY author, period, generation, kind"
    ))?;
    let mut rows = statement.query([group])?;
    let mut chains = Vec::new();
    while let Some(row) = rows.next()? {
        chains.push(read_chain(row)?);
    }
    Ok(chains)
}

pub(crate) fn find_chain(
    conn: &Connection,
    group: i64,
    chain: &ChainId,
) -> Result<Option<ChainRow>, StoreError> {
    let mut statement = conn.prepare_cached(&format!(
        "SELECT {CHAIN_COLUMNS} FROM group_chains
         WHERE group_number = ?1 AND author = ?2 AND period = ?3 AND generation = ?4 AND kind = ?5"
    ))?;
    let mut rows = statement.query(params![
        group,
        chain.author.as_bytes(),
        chain.period,
        time_to_db(chain.generation),
        kind_to_db(chain.kind)
    ])?;
    rows.next()?.map(read_chain).transpose()
}

pub(crate) fn create_chain(
    conn: &Connection,
    group: i64,
    chain: &ChainId,
) -> Result<ChainRow, StoreError> {
    conn.prepare_cached(
        "INSERT INTO group_chains (group_number, author, period, generation, kind)
         VALUES (?1, ?2, ?3, ?4, ?5) ON CONFLICT DO NOTHING",
    )?
    .execute(params![
        group,
        chain.author.as_bytes(),
        chain.period,
        time_to_db(chain.generation),
        kind_to_db(chain.kind)
    ])?;
    find_chain(conn, group, chain)?.ok_or(StoreError::Damaged)
}

/// The lengths of all chains.
pub(crate) fn heads(conn: &Connection, group: i64) -> Result<BTreeMap<ChainId, u64>, StoreError> {
    let chains = chains(conn, group)?.into_iter();
    Ok(chains.map(|chain| (chain.id, chain.end.next)).collect())
}

pub(crate) fn operations(conn: &Connection, group: i64) -> Result<Operations, StoreError> {
    let mut all = Operations::new();
    let mut statement = conn.prepare_cached(
        "SELECT sequence, payload FROM group_entries WHERE chain = ?1 ORDER BY sequence",
    )?;
    for chain in chains(conn, group)? {
        if chain.id.kind != ChainKind::Control {
            continue;
        }
        let mut own = Vec::new();
        let mut rows = statement.query([chain.number])?;
        while let Some(row) = rows.next()? {
            let payload: Vec<u8> = row.get(1)?;
            if let Some(operation) = Operation::decode(&payload) {
                own.push((time_from_db(row.get(0)?)?, operation));
            }
        }
        all.insert(chain.id, own);
    }
    Ok(all)
}

pub(crate) fn evaluate(conn: &Connection, group: &GroupRow) -> Result<GroupState, StoreError> {
    let operations = operations(conn, group.number)?;
    Ok(GroupState::evaluate(group.id, group.creator, &operations))
}

/// Stores an entry that [fits](connect_core::group_log::Fit::Next) and returns its row.
pub(crate) fn insert_entry(
    conn: &Connection,
    chain: &ChainRow,
    entry: &GroupEntry,
    payload: Option<&[u8]>,
    now: u64,
) -> Result<i64, StoreError> {
    let end = ChainEnd::after(entry);
    conn.prepare_cached(
        "INSERT INTO group_entries (chain, sequence, hash, entry, payload, stored_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
    )?
    .execute(params![
        chain.number,
        time_to_db(entry.sequence()),
        entry.hash().as_bytes(),
        entry.encode(),
        payload,
        time_to_db(now)
    ])?;
    let number = conn.last_insert_rowid();
    conn.prepare_cached("UPDATE group_chains SET next = ?2, last = ?3 WHERE id = ?1")?
        .execute(params![
            chain.number,
            time_to_db(end.next),
            entry.hash().as_bytes()
        ])?;
    Ok(number)
}

/// The hash of the entry with this number, if it is here.
pub(crate) fn hash_at(
    conn: &Connection,
    chain: i64,
    sequence: u64,
) -> Result<Option<EntryHash>, StoreError> {
    let hash: Option<[u8; 32]> = conn
        .prepare_cached("SELECT hash FROM group_entries WHERE chain = ?1 AND sequence = ?2")?
        .query_row(params![chain, time_to_db(sequence)], |row| row.get(0))
        .optional()?;
    Ok(hash.map(EntryHash::from_bytes))
}

impl Store {
    /// The group, unless it is unknown or only mentioned by somebody.
    pub(crate) fn known_group(&self, group: &GroupId) -> Result<GroupRow, StoreError> {
        let found = find_group(&self.conn, group)?;
        found
            .filter(|found| found.stage != Stage::Offered)
            .ok_or(StoreError::UnknownGroup)
    }

    /// The state of a group, worked out only once after each change.
    pub(crate) fn group_state(&self, group: &GroupRow) -> Result<Arc<GroupState>, StoreError> {
        if let Some(known) = self.group_states.borrow().get(&group.number) {
            return Ok(known.clone());
        }
        let state = Arc::new(evaluate(&self.conn, group)?);
        let mut known = self.group_states.borrow_mut();
        known.insert(group.number, state.clone());
        Ok(state)
    }

    pub(crate) fn forget_group_state(&self, group: &GroupRow) {
        self.group_states.borrow_mut().remove(&group.number);
    }
}
