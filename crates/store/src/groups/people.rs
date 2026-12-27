//! People who are known only from groups.

use std::{collections::BTreeSet, sync::Arc};

use connect_core::{
    group_log::{ChainId, ChainKind, GroupId},
    group_state::{Card, GroupState, Operation},
    identity::ProfileId,
};
use rusqlite::{Connection, OptionalExtension, params};

use super::log::{GroupRow, Stage, all_groups, chains, find_chain, profile_from_db};
use crate::{
    ContactState, Store, StoreError,
    contacts::find_contact,
    database::{time_from_db, time_to_db},
    outbox::{retry_delay, wait_until},
};

/// The owner's card in a group, as the owner has signed it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedCard {
    /// The group.
    pub group: GroupId,
    /// The encoded entry.
    pub entry: Vec<u8>,
    /// Its content.
    pub payload: Vec<u8>,
}

/// Whether the owner has blocked somebody, as a contact or as a member of a group.
pub(crate) fn is_blocked(conn: &Connection, profile: &ProfileId) -> Result<bool, StoreError> {
    if matches!(
        find_contact(conn, profile)?,
        Some((_, ContactState::Blocked))
    ) {
        return Ok(true);
    }
    Ok(conn
        .prepare_cached("SELECT 1 FROM group_people WHERE profile = ?1 AND blocked = 1")?
        .exists([profile.as_bytes()])?)
}

impl Store {
    /// Blocks or unblocks somebody who is known only from groups. There is no connection
    /// with a blocked person, and nothing of theirs is shown. What they write still
    /// reaches this device through others and is kept for the group.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::OwnProfile`] or a database error.
    pub fn set_person_blocked(
        &mut self,
        profile: &ProfileId,
        blocked: bool,
    ) -> Result<(), StoreError> {
        if *profile == self.owner {
            return Err(StoreError::OwnProfile);
        }
        self.conn.execute(
            "INSERT INTO group_people (profile, blocked) VALUES (?1, ?2)
             ON CONFLICT DO UPDATE SET blocked = excluded.blocked",
            params![profile.as_bytes(), blocked],
        )?;
        Ok(())
    }

    /// Whether the owner has blocked somebody, as a contact or as a member of a group.
    ///
    /// # Errors
    ///
    /// Returns an error if the database cannot be read.
    pub fn is_person_blocked(&self, profile: &ProfileId) -> Result<bool, StoreError> {
        is_blocked(&self.conn, profile)
    }

    /// Everybody who should be told something of the owner's in a group.
    pub(crate) fn group_waiting(&self) -> Result<BTreeSet<ProfileId>, StoreError> {
        let mut waiting = BTreeSet::new();
        for group in all_groups(&self.conn)? {
            if matches!(group.stage, Stage::Offered | Stage::Invited) {
                continue;
            }
            let state = self.group_state(&group)?;
            let is_present = state.is_present(&self.owner);
            if !is_present && self.is_leaving_known(&group, &state)? {
                continue;
            }
            let own = chains(&self.conn, group.number)?.into_iter();
            let own: Vec<_> = own.filter(|c| c.id.author == self.owner).collect();
            for (profile, member) in state.members() {
                if *profile == self.owner || !member.is_present() || waiting.contains(profile) {
                    continue;
                }
                for chain in &own {
                    let is_for_them = member.has_joined() || chain.id.kind == ChainKind::Control;
                    if is_for_them
                        && state.start(profile, &chain.id) < chain.end.next
                        && self.receipt(chain.number, profile)? < chain.end.next
                    {
                        waiting.insert(*profile);
                        break;
                    }
                }
            }
        }
        Ok(waiting)
    }

    pub(crate) fn receipt(&self, chain: i64, member: &ProfileId) -> Result<u64, StoreError> {
        let length: Option<i64> = self
            .conn
            .prepare_cached("SELECT length FROM group_receipts WHERE chain = ?1 AND member = ?2")?
            .query_row(params![chain, member.as_bytes()], |row| row.get(0))
            .optional()?;
        length.map_or(Ok(0), time_from_db)
    }

    /// Records how much of the owner's chains a member says to have. Returns whether that
    /// is news.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownGroup`] or a database error.
    pub fn group_received(
        &mut self,
        group: &GroupId,
        member: &ProfileId,
        heads: &[(ChainId, u64)],
    ) -> Result<bool, StoreError> {
        let owner = self.owner;
        let group = self.known_group(group)?;
        let tx = self.transaction()?;
        let mut changed = 0;
        for (chain, length) in heads.iter().filter(|(chain, _)| chain.author == owner) {
            let Some(own) = find_chain(&tx, group.number, chain)? else {
                continue;
            };
            changed += tx
                .prepare_cached(
                    "INSERT INTO group_receipts (chain, member, length) VALUES (?1, ?2, ?3)
                     ON CONFLICT DO UPDATE SET length = excluded.length
                     WHERE excluded.length > length",
                )?
                .execute(params![
                    own.number,
                    member.as_bytes(),
                    // Nobody can have more than there is.
                    time_to_db((*length).min(own.end.next))
                ])?;
        }
        tx.commit()?;
        if changed > 0 && group.stage == Stage::Forgotten {
            let state = self.group_state(&group)?;
            if self.is_leaving_known(&group, &state)? {
                self.conn
                    .execute("DELETE FROM groups WHERE id = ?1", [group.number])?;
                self.forget_group_state(&group);
            }
        }
        Ok(changed > 0)
    }

    /// Members of groups who are no contacts, for whom something of the owner's waits, and
    /// when to try to reach them, in Unix seconds.
    ///
    /// # Errors
    ///
    /// Returns an error if the database cannot be read.
    pub fn next_member_attempts(&self, now: u64) -> Result<Vec<(ProfileId, u64)>, StoreError> {
        let mut attempts = Vec::new();
        for profile in self.group_waiting()? {
            if self.is_only_member(&profile)? {
                attempts.push((profile, wait_until(self.next_attempt(&profile)?, now)));
            }
        }
        Ok(attempts)
    }

    /// Neither an approved contact, who has a better way to this device, nor blocked.
    fn is_only_member(&self, profile: &ProfileId) -> Result<bool, StoreError> {
        let contact = find_contact(&self.conn, profile)?;
        let is_approved = matches!(contact, Some((_, ContactState::Approved)));
        Ok(!is_approved && !is_blocked(&self.conn, profile)?)
    }

    fn next_attempt(&self, profile: &ProfileId) -> Result<u64, StoreError> {
        let at: Option<i64> = self
            .conn
            .prepare_cached("SELECT next_attempt_at FROM group_people WHERE profile = ?1")?
            .query_row([profile.as_bytes()], |row| row.get(0))
            .optional()?;
        at.map_or(Ok(0), time_from_db)
    }

    /// Everybody who belongs to a group of the owner, is no contact and is not blocked.
    ///
    /// # Errors
    ///
    /// Returns an error if the database cannot be read.
    pub fn group_acquaintances(&self) -> Result<Vec<ProfileId>, StoreError> {
        let mut people = BTreeSet::new();
        for group in all_groups(&self.conn)? {
            if group.stage != Stage::Joined {
                continue;
            }
            let state = self.group_state(&group)?;
            if state.is_present(&self.owner) {
                let present = state
                    .members()
                    .filter(|(_, m)| m.is_present() && m.has_joined());
                people.extend(present.map(|(profile, _)| *profile));
            }
        }
        people.remove(&self.owner);
        let mut acquaintances = Vec::new();
        for profile in people {
            if self.is_only_member(&profile)? {
                acquaintances.push(profile);
            }
        }
        Ok(acquaintances)
    }

    /// Records that a member could not be reached.
    ///
    /// # Errors
    ///
    /// Returns a database error.
    pub fn reaching_member_failed(
        &mut self,
        profile: &ProfileId,
        now: u64,
    ) -> Result<(), StoreError> {
        let attempts: Option<i64> = self
            .conn
            .prepare_cached("SELECT failed_attempts FROM group_people WHERE profile = ?1")?
            .query_row([profile.as_bytes()], |row| row.get(0))
            .optional()?;
        let attempts = attempts.map_or(Ok(0), time_from_db)?;
        self.conn.execute(
            "INSERT INTO group_people (profile, failed_attempts, next_attempt_at)
             VALUES (?1, ?2, ?3)
             ON CONFLICT DO UPDATE SET failed_attempts = excluded.failed_attempts,
                                       next_attempt_at = excluded.next_attempt_at",
            params![
                profile.as_bytes(),
                time_to_db(attempts.saturating_add(1)),
                time_to_db(now.saturating_add(retry_delay(attempts)))
            ],
        )?;
        Ok(())
    }

    /// Ends the wait before the next attempt to reach a member.
    ///
    /// # Errors
    ///
    /// Returns a database error.
    pub fn retry_member_now(&mut self, profile: &ProfileId) -> Result<(), StoreError> {
        self.conn.execute(
            "UPDATE group_people SET failed_attempts = 0, next_attempt_at = 0 WHERE profile = ?1",
            [profile.as_bytes()],
        )?;
        Ok(())
    }

    /// Ends the waits before the next attempts to reach the members of a group, contacts
    /// or not.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownGroup`] or a database error.
    pub fn retry_group_now(&mut self, group: &GroupId) -> Result<(), StoreError> {
        let group = self.known_group(group)?;
        let state = self.group_state(&group)?;
        let tx = self.transaction()?;
        for (profile, _) in state.members().filter(|(_, member)| member.is_present()) {
            for table in ["contacts", "group_people"] {
                tx.prepare_cached(&format!(
                    "UPDATE {table} SET failed_attempts = 0, next_attempt_at = 0
                     WHERE profile = ?1 AND next_attempt_at > 0"
                ))?
                .execute([profile.as_bytes()])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// The groups in which the owner takes part or has to say goodbye, with their states.
    fn active_groups(&self) -> Result<Vec<(GroupRow, Arc<GroupState>)>, StoreError> {
        let mut active = Vec::new();
        for group in all_groups(&self.conn)? {
            if !matches!(group.stage, Stage::Offered | Stage::Invited) {
                let state = self.group_state(&group)?;
                active.push((group, state));
            }
        }
        Ok(active)
    }

    /// The newest card of a member, over all groups, and the generation of its device.
    ///
    /// # Errors
    ///
    /// Returns an error if the database cannot be read.
    pub fn newest_card(&self, profile: &ProfileId) -> Result<Option<(u64, Card)>, StoreError> {
        let mut newest: Option<(u64, Card)> = None;
        for (_, state) in self.active_groups()? {
            let member = state.member(profile);
            let Some((generation, card)) =
                member.and_then(|member| Some((member.card_generation()?, member.card()?)))
            else {
                continue;
            };
            if newest.as_ref().is_none_or(|(known, _)| generation > *known) {
                newest = Some((generation, card.clone()));
            }
        }
        Ok(newest)
    }

    /// The owner's own card with its entry, to show it to `member`, in a group in which
    /// both are.
    ///
    /// # Errors
    ///
    /// Returns an error if the database cannot be read.
    pub fn proof_for_member(
        &self,
        member: &ProfileId,
        generation: u64,
    ) -> Result<Option<SignedCard>, StoreError> {
        for (group, state) in self.active_groups()? {
            if !state.is_present(member) {
                continue;
            }
            for chain in chains(&self.conn, group.number)? {
                let is_own = chain.id.author == self.owner
                    && chain.id.generation == generation
                    && chain.id.kind == ChainKind::Control;
                if !is_own {
                    continue;
                }
                let mut statement = self.conn.prepare_cached(
                    "SELECT entry, payload FROM group_entries WHERE chain = ?1
                     ORDER BY sequence DESC",
                )?;
                let mut rows = statement.query([chain.number])?;
                while let Some(row) = rows.next()? {
                    let payload: Vec<u8> = row.get(1)?;
                    let operation = Operation::decode(&payload);
                    if let Some(Operation::Card(_)) = operation {
                        return Ok(Some(SignedCard {
                            group: group.id,
                            entry: row.get(0)?,
                            payload,
                        }));
                    }
                }
            }
        }
        Ok(None)
    }

    /// Whether `profile` belongs or has belonged to this group, which the owner knows.
    ///
    /// # Errors
    ///
    /// Returns an error if the database cannot be read.
    pub fn has_been_member(
        &self,
        group: &GroupId,
        profile: &ProfileId,
    ) -> Result<bool, StoreError> {
        let groups = self.active_groups()?;
        let mut groups = groups.iter().filter(|(row, _)| row.id == *group);
        Ok(groups.any(|(_, state)| state.member(profile).is_some()))
    }

    /// The people whom the owner has blocked and who are no contacts.
    ///
    /// # Errors
    ///
    /// Returns an error if the database cannot be read.
    pub fn blocked_people(&self) -> Result<Vec<ProfileId>, StoreError> {
        let mut statement = self.conn.prepare_cached(
            "SELECT profile FROM group_people
             WHERE blocked = 1 AND profile NOT IN (SELECT profile FROM contacts)
             ORDER BY profile",
        )?;
        let mut rows = statement.query([])?;
        let mut blocked = Vec::new();
        while let Some(row) = rows.next()? {
            blocked.push(profile_from_db(row.get(0)?)?);
        }
        Ok(blocked)
    }
}
