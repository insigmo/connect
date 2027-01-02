//! What was done to a group and by whom.

use connect_core::{
    group_log::GroupId,
    group_state::{GroupState, Operation},
    identity::ProfileId,
};
use rusqlite::{OptionalExtension, params};

use super::log::{chains, operations, profile_from_db};
use crate::{Store, StoreError, database::time_from_db};

/// One thing that was done.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Deed {
    /// The group was made.
    Created,
    /// It got this name.
    Renamed(String),
    /// Somebody was let in.
    Added(ProfileId),
    /// A membership was ended.
    Removed(ProfileId),
    /// Somebody became an administrator.
    Appointed(ProfileId),
    /// Somebody stopped being one.
    Dismissed(ProfileId),
    /// The author went.
    Left,
    /// The rules were changed. Only the last time of each administrator is known.
    Rules,
}

/// An entry of the log of a group.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupEvent {
    /// Who did it.
    pub author: ProfileId,
    /// When the entry came to this device. Who joins later gets all that was done
    /// before at that moment, so this is not when it was done.
    pub at: u64,
    /// What was done.
    pub deed: Deed,
}

impl Store {
    /// What was done to a group, newest first.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownGroup`] or a database error.
    pub fn group_history(&self, group: &GroupId) -> Result<Vec<GroupEvent>, StoreError> {
        let row = self.known_group(group)?;
        let operations = operations(&self.conn, row.number)?;
        let counting = GroupState::history(row.id, row.creator, &operations);
        let numbers: Vec<_> = chains(&self.conn, row.number)?
            .into_iter()
            .map(|chain| (chain.id, chain.number))
            .collect();
        let mut statement = self.conn.prepare_cached(
            "SELECT stored_at, payload FROM group_entries WHERE chain = ?1 AND sequence = ?2",
        )?;
        let mut events = Vec::new();
        for (chain, sequence) in counting {
            let Some(&(_, number)) = numbers.iter().find(|(id, _)| *id == chain) else {
                continue;
            };
            let found: Option<(i64, Vec<u8>)> = statement
                .query_row(params![number, i64::try_from(sequence).ok()], |row| {
                    Ok((row.get(0)?, row.get(1)?))
                })
                .optional()?;
            let Some((at, payload)) = found else {
                continue;
            };
            let deed = match Operation::decode(&payload) {
                Some(Operation::Create { .. }) => Deed::Created,
                Some(Operation::Rename { name, .. }) => Deed::Renamed(name),
                Some(Operation::Add { member, .. }) => Deed::Added(member),
                Some(Operation::Remove { member, .. }) => Deed::Removed(member),
                Some(Operation::Appoint { member, .. }) => Deed::Appointed(member),
                Some(Operation::Dismiss { member, .. }) => Deed::Dismissed(member),
                Some(Operation::Leave { .. }) => Deed::Left,
                Some(Operation::Card(_)) | None => continue,
            };
            let at = time_from_db(at)?;
            let event = GroupEvent {
                author: chain.author,
                at,
                deed,
            };
            events.push((at, sequence, event));
        }
        let mut rules = self
            .conn
            .prepare_cached("SELECT author, sent_at FROM group_rules WHERE group_number = ?1")?;
        let mut rows = rules.query([row.number])?;
        while let Some(found) = rows.next()? {
            let at = time_from_db(found.get(1)?)?;
            let event = GroupEvent {
                author: profile_from_db(found.get(0)?)?,
                at,
                deed: Deed::Rules,
            };
            events.push((at, u64::MAX, event));
        }
        events.sort_by_key(|(at, sequence, _)| std::cmp::Reverse((*at, *sequence)));
        Ok(events.into_iter().map(|(.., event)| event).collect())
    }
}
