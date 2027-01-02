//! Making groups, joining and leaving them, and changing who belongs to them.

use std::collections::BTreeMap;

use connect_core::{
    contact_request::is_valid_name,
    group_log::{ChainId, ChainKind, GroupId},
    group_state::{Card, GroupDenied, GroupState, Member, Operation, Role},
    identity::ProfileId,
};
use rusqlite::{Connection, params};

use super::{
    files::GroupFileUse,
    log::{
        GroupRow, GroupSigner, Stage, all_groups, chains, create_chain, evaluate, find_group,
        heads, insert_entry, operations,
    },
    messages::{UnusedGroupFiles, hide_what_does_not_count},
    people::is_blocked,
};
use crate::{
    GroupMessage, PageStart, Store, StoreError,
    contacts::{ContactState, find_contact},
    database::time_to_db,
};

/// Groups that contacts have mentioned and that are looked into at the same time.
const MAX_OFFERED: usize = 16;

/// How the owner stands to a group.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroupStanding {
    /// Somebody has added the owner, who has not agreed yet. The members see nothing of
    /// the owner but the profile.
    Invited,
    /// The owner belongs to it.
    Joined,
    /// The owner has left or was removed. What was there can still be read.
    Gone,
}

/// Somebody who belongs to a group, or has belonged to it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent facts about a person"
)]
pub struct GroupMember {
    /// Who it is.
    pub profile: ProfileId,
    /// What they call themselves in the group. Nothing if they have never joined.
    pub name: Option<String>,
    /// What they may do. Nothing for somebody who does not belong to it now.
    pub role: Option<Role>,
    /// Whether they have accepted the invitation.
    pub has_joined: bool,
    /// Whether they were added when there was no room.
    pub is_waiting: bool,
    /// Whether the owner has blocked them.
    pub is_blocked: bool,
    /// Whether they have signed two versions of one entry. What they write after that
    /// is not taken any more; a new membership helps.
    pub is_split: bool,
}

/// A group of the owner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    /// Which group it is.
    pub id: GroupId,
    /// Its name. Nothing if the creator's first entry has not arrived.
    pub name: Option<String>,
    /// How the owner stands to it.
    pub standing: GroupStanding,
    /// What the owner may do.
    pub role: Option<Role>,
    /// The contacts who have added the owner, for an invitation.
    pub invited_by: Vec<ProfileId>,
    /// Everybody who belongs or has belonged to it, the owner included.
    pub members: Vec<GroupMember>,
    /// Messages that the owner has not read.
    pub unread: u64,
    /// The newest message.
    pub last: Option<GroupMessage>,
    /// When this device learned about it, in Unix seconds.
    pub added_at: u64,
}

/// What [`Store::offer_group`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[must_use]
pub enum OfferOutcome {
    /// It is new. Its control chains show whether the owner belongs to it.
    Offered,
    /// It was known.
    Known,
    /// Too many others are being looked into, or the creator did not make such a group.
    Refused,
}

/// Signs an operation of the owner and stores it. The state has to be worked out again.
fn write_operation(
    conn: &Connection,
    signer: &GroupSigner<'_>,
    group: &GroupRow,
    period: u32,
    operation: &Operation,
    now: u64,
) -> Result<(), StoreError> {
    let id = ChainId {
        author: signer.key.public(),
        period,
        generation: signer.generation,
        kind: ChainKind::Control,
    };
    let chain = create_chain(conn, group.number, &id)?;
    let payload = operation.encode();
    let entry = chain.end.append(signer.key, group.id, id, &payload);
    let entry = entry.map_err(|_| StoreError::RevisionsExhausted)?;
    insert_entry(conn, &chain, &entry, Some(&payload), now)?;
    Ok(())
}

fn set_stage(conn: &Connection, group: &GroupRow, stage: Stage) -> Result<(), StoreError> {
    conn.execute(
        "UPDATE groups SET state = ?2 WHERE id = ?1",
        params![group.number, stage.to_db()],
    )?;
    Ok(())
}

/// Finds out how the owner stands to a group after it has changed. Returns whether that
/// is something new.
pub(crate) fn settle(
    conn: &Connection,
    owner: &ProfileId,
    group: &GroupRow,
    state: &GroupState,
) -> Result<bool, StoreError> {
    let member = state.member(owner);
    let is_present = member.is_some_and(Member::is_present);
    let has_joined = member.is_some_and(Member::has_joined);
    if is_present && !has_joined {
        if group.stage == Stage::Invited {
            return Ok(false);
        }
        // Only a contact can invite, whoever has passed it on.
        if !inviters(conn, owner, group, state)?.is_empty() {
            set_stage(conn, group, Stage::Invited)?;
            return Ok(true);
        }
    } else if !is_present && group.stage == Stage::Invited {
        // The invitation was taken back.
        let next = if member.is_some_and(|member| member.period() > 1) {
            Stage::Left
        } else {
            Stage::Offered
        };
        set_stage(conn, group, next)?;
        return Ok(true);
    }
    Ok(false)
}

fn inviters(
    conn: &Connection,
    owner: &ProfileId,
    group: &GroupRow,
    state: &GroupState,
) -> Result<Vec<ProfileId>, StoreError> {
    let mut inviters = Vec::new();
    for author in state.added_by(owner, &operations(conn, group.number)?) {
        if matches!(
            find_contact(conn, &author)?,
            Some((_, ContactState::Approved))
        ) {
            inviters.push(author);
        }
    }
    Ok(inviters)
}

impl Store {
    /// Makes a group of which the owner is the creator and so far the only member.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::GroupDenied`] for a bad name, or a database error.
    pub fn create_group(
        &mut self,
        signer: &GroupSigner<'_>,
        name: String,
        card: Card,
        now: u64,
    ) -> Result<GroupId, StoreError> {
        if !is_valid_name(&name) {
            return Err(GroupDenied::InvalidName.into());
        }
        let nonce = GroupId::new_nonce().map_err(|_| StoreError::NoRandomBytes)?;
        let creator = self.owner;
        let id = GroupId::of(&creator, &nonce);
        let tx = self.transaction()?;
        tx.execute(
            "INSERT INTO groups (group_id, creator, nonce, state, added_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                id.as_bytes(),
                creator.as_bytes(),
                nonce,
                Stage::Joined.to_db(),
                time_to_db(now)
            ],
        )?;
        let group = find_group(&tx, &id)?.ok_or(StoreError::Damaged)?;
        for operation in [Operation::Create { nonce, name }, Operation::Card(card)] {
            write_operation(&tx, signer, &group, 1, &operation, now)?;
        }
        tx.commit()?;
        Ok(id)
    }

    /// Changes a group with the operation that `decide` makes, and tells whether the
    /// membership of the owner is another one now.
    fn change_group(
        &mut self,
        signer: &GroupSigner<'_>,
        group: &GroupId,
        now: u64,
        decide: impl FnOnce(
            &GroupState,
            &ProfileId,
            &BTreeMap<ChainId, u64>,
        ) -> Result<Operation, GroupDenied>,
        next_stage: impl FnOnce(&GroupRow) -> Result<Option<Stage>, StoreError>,
    ) -> Result<(), StoreError> {
        let owner = self.owner;
        let group = self.known_group(group)?;
        let next = next_stage(&group)?;
        let state = self.group_state(&group)?;
        let tx = self.transaction()?;
        let operation = decide(&state, &owner, &heads(&tx, group.number)?)?;
        let period = state.member(&owner).map_or(1, Member::period);
        write_operation(&tx, signer, &group, period, &operation, now)?;
        let state = evaluate(&tx, &group)?;
        hide_what_does_not_count(&tx, &owner, &group, &state)?;
        if let Some(next) = next {
            set_stage(&tx, &group, next)?;
        }
        tx.commit()?;
        self.forget_group_state(&group);
        Ok(())
    }

    /// Adds a contact to a group. They have to agree before they take part, but the
    /// place is theirs already.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownGroup`], [`StoreError::NotInGroup`],
    /// [`StoreError::UnknownContact`], [`StoreError::ContactNotApproved`],
    /// [`StoreError::GroupDenied`] or a database error.
    pub fn add_group_member(
        &mut self,
        signer: &GroupSigner<'_>,
        group: &GroupId,
        contact: ProfileId,
        now: u64,
    ) -> Result<(), StoreError> {
        crate::contacts::approved_contact(&self.conn, &contact)?;
        if self.group_rules(group)?.banned.contains(&contact) {
            return Err(StoreError::Banned);
        }
        let add = |state: &GroupState, own: &ProfileId, heads: &_| state.add(own, contact, heads);
        self.change_group(signer, group, now, add, only_joined)
    }

    /// Removes somebody from a group. They get nothing new and keep what they have.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownGroup`], [`StoreError::NotInGroup`],
    /// [`StoreError::GroupDenied`] or a database error.
    pub fn remove_group_member(
        &mut self,
        signer: &GroupSigner<'_>,
        group: &GroupId,
        member: ProfileId,
        now: u64,
    ) -> Result<(), StoreError> {
        let remove =
            |state: &GroupState, own: &ProfileId, heads: &_| state.remove(own, member, heads);
        self.change_group(signer, group, now, remove, only_joined)
    }

    /// Makes a member an administrator, or takes that back.
    ///
    /// # Errors
    ///
    /// As for [`remove_group_member`](Self::remove_group_member).
    pub fn set_group_admin(
        &mut self,
        signer: &GroupSigner<'_>,
        group: &GroupId,
        member: ProfileId,
        is_admin: bool,
        now: u64,
    ) -> Result<(), StoreError> {
        let set = |state: &GroupState, own: &ProfileId, heads: &_| {
            state.set_admin(own, member, is_admin, heads)
        };
        self.change_group(signer, group, now, set, only_joined)
    }

    /// Gives a group another name.
    ///
    /// # Errors
    ///
    /// As for [`remove_group_member`](Self::remove_group_member).
    pub fn rename_group(
        &mut self,
        signer: &GroupSigner<'_>,
        group: &GroupId,
        name: String,
        now: u64,
    ) -> Result<(), StoreError> {
        let rename = |state: &GroupState, own: &ProfileId, _: &_| state.rename(own, name);
        self.change_group(signer, group, now, rename, only_joined)
    }

    /// Agrees to an invitation. The members see `card` from now on.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownGroup`], [`StoreError::NotInvited`] or a database
    /// error.
    pub fn join_group(
        &mut self,
        signer: &GroupSigner<'_>,
        group: &GroupId,
        card: Card,
        now: u64,
    ) -> Result<(), StoreError> {
        let join = |_: &GroupState, _: &ProfileId, _: &_| Ok(Operation::Card(card));
        self.change_group(signer, group, now, join, |group| match group.stage {
            Stage::Invited => Ok(Some(Stage::Joined)),
            _ => Err(StoreError::NotInvited),
        })
    }

    /// Leaves a group or declines an invitation. What was there can still be read, until
    /// it is [deleted](Self::delete_group).
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownGroup`], [`StoreError::GroupDenied`] if the owner does
    /// not belong to it, or a database error.
    pub fn leave_group(
        &mut self,
        signer: &GroupSigner<'_>,
        group: &GroupId,
        now: u64,
    ) -> Result<(), StoreError> {
        self.change_group(signer, group, now, GroupState::leave, |group| {
            Ok(Some(match group.stage {
                Stage::Invited => Stage::Forgotten,
                _ => Stage::Left,
            }))
        })
    }

    /// Deletes a group from this device, with its messages. The owner must not belong to
    /// it any more. Returns the files to release in the content store.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownGroup`], [`StoreError::StillInGroup`] or a database
    /// error.
    pub fn delete_group(&mut self, group: &GroupId) -> Result<UnusedGroupFiles, StoreError> {
        let group = self.known_group(group)?;
        let state = self.group_state(&group)?;
        if state.is_present(&self.owner) {
            return Err(StoreError::StillInGroup);
        }
        let uses = self.group_file_uses()?.into_iter();
        let uses = uses.filter(|used| used.group == group.id);
        let uses = uses.map(|GroupFileUse { message, hash, .. }| (message, hash));
        let uses = uses.collect();
        let is_known = self.is_leaving_known(&group, &state)?;
        let tx = self.transaction()?;
        if is_known {
            tx.execute("DELETE FROM groups WHERE id = ?1", [group.number])?;
        } else {
            tx.execute(
                "DELETE FROM group_chains WHERE group_number = ?1 AND kind = 1",
                [group.number],
            )?;
            for table in ["group_edits", "group_reactions"] {
                let delete = format!("DELETE FROM {table} WHERE group_number = ?1");
                tx.execute(&delete, [group.number])?;
            }
            set_stage(&tx, &group, Stage::Forgotten)?;
        }
        tx.commit()?;
        self.forget_group_state(&group);
        Ok(uses)
    }

    /// Whether somebody who stays knows that the owner has left. Otherwise nobody would
    /// ever tell the others.
    pub(crate) fn is_leaving_known(
        &self,
        group: &GroupRow,
        state: &GroupState,
    ) -> Result<bool, StoreError> {
        if group.stage == Stage::Joined || state.members().all(|(_, m)| !m.is_present()) {
            return Ok(true);
        }
        // Of every control chain of the owner that has a length.
        let mut missing = self.conn.prepare_cached(
            "SELECT 1 FROM group_chains
             WHERE group_number = ?1 AND author = ?2 AND kind = 0 AND next > 0
               AND NOT EXISTS (SELECT 1 FROM group_receipts WHERE chain = id AND length >= next)",
        )?;
        Ok(!missing.exists(params![group.number, self.owner.as_bytes()])?)
    }

    /// Remembers a group that a contact has mentioned, to find out whether the owner
    /// belongs to it.
    ///
    /// # Errors
    ///
    /// Returns a database error.
    pub fn offer_group(
        &mut self,
        group: &GroupId,
        creator: ProfileId,
        nonce: [u8; 16],
        now: u64,
    ) -> Result<OfferOutcome, StoreError> {
        if find_group(&self.conn, group)?.is_some() {
            return Ok(OfferOutcome::Known);
        }
        let offered = all_groups(&self.conn)?;
        let offered = offered.iter().filter(|g| g.stage == Stage::Offered);
        if GroupId::of(&creator, &nonce) != *group || offered.count() >= MAX_OFFERED {
            return Ok(OfferOutcome::Refused);
        }
        self.conn.execute(
            "INSERT INTO groups (group_id, creator, nonce, state, added_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                group.as_bytes(),
                creator.as_bytes(),
                nonce,
                Stage::Offered.to_db(),
                time_to_db(now)
            ],
        )?;
        Ok(OfferOutcome::Offered)
    }

    /// Drops the groups that were mentioned but to which the owner does not belong. Without
    /// `group` that is all of them.
    ///
    /// # Errors
    ///
    /// Returns a database error.
    pub fn forget_offered_groups(&mut self, group: Option<&GroupId>) -> Result<(), StoreError> {
        for row in all_groups(&self.conn)? {
            if row.stage == Stage::Offered && group.is_none_or(|group| row.id == *group) {
                self.conn
                    .execute("DELETE FROM groups WHERE id = ?1", [row.number])?;
                self.forget_group_state(&row);
            }
        }
        Ok(())
    }

    /// Introduces this device to all groups of the owner that do not know `card` yet, for
    /// example after a move to it. Returns whether there was one.
    ///
    /// # Errors
    ///
    /// Returns a database error.
    pub fn introduce_to_groups(
        &mut self,
        signer: &GroupSigner<'_>,
        card: &Card,
        now: u64,
    ) -> Result<bool, StoreError> {
        let mut is_news = false;
        for group in all_groups(&self.conn)? {
            let state = self.group_state(&group)?;
            let own = state.member(&self.owner).filter(|own| own.is_present());
            let Some(own) = own.filter(|_| group.stage == Stage::Joined) else {
                continue;
            };
            if own.card() == Some(card) && own.card_generation() == Some(signer.generation) {
                continue;
            }
            let period = own.period();
            let tx = self.transaction()?;
            let operation = Operation::Card(card.clone());
            write_operation(&tx, signer, &group, period, &operation, now)?;
            tx.commit()?;
            self.forget_group_state(&group);
            is_news = true;
        }
        Ok(is_news)
    }

    /// All groups, in the order in which they became known.
    ///
    /// # Errors
    ///
    /// Returns an error if the database cannot be read.
    pub fn groups(&self) -> Result<Vec<Group>, StoreError> {
        let mut groups = Vec::new();
        for group in all_groups(&self.conn)? {
            if !matches!(group.stage, Stage::Offered | Stage::Forgotten) {
                groups.push(self.read_group(&group)?);
            }
        }
        Ok(groups)
    }

    /// One group, or nothing if it is not known.
    ///
    /// # Errors
    ///
    /// Returns an error if the database cannot be read.
    pub fn group(&self, id: &GroupId) -> Result<Option<Group>, StoreError> {
        let found = find_group(&self.conn, id)?;
        let found = found.filter(|g| !matches!(g.stage, Stage::Offered | Stage::Forgotten));
        found.map(|group| self.read_group(&group)).transpose()
    }

    fn read_group(&self, group: &GroupRow) -> Result<Group, StoreError> {
        let state = self.group_state(group)?;
        let chains = chains(&self.conn, group.number)?;
        let mut members = Vec::new();
        for (profile, member) in state.members() {
            let is_split = chains.iter().any(|chain| {
                chain.is_split && chain.id.author == *profile && chain.id.period == member.period()
            });
            members.push(GroupMember {
                profile: *profile,
                name: member.card().map(|card| card.name.clone()),
                role: state.role(profile),
                has_joined: member.has_joined(),
                is_waiting: member.is_waiting(),
                is_blocked: is_blocked(&self.conn, profile)?,
                is_split,
            });
        }
        let standing = match group.stage {
            Stage::Invited => GroupStanding::Invited,
            Stage::Joined if state.is_present(&self.owner) => GroupStanding::Joined,
            _ => GroupStanding::Gone,
        };
        Ok(Group {
            id: group.id,
            name: state.group_name().map(str::to_owned),
            standing,
            role: state.role(&self.owner),
            invited_by: if standing == GroupStanding::Invited {
                inviters(&self.conn, &self.owner, group, &state)?
            } else {
                Vec::new()
            },
            members,
            unread: self.unread_in_group(group)?,
            last: self.group_messages(&group.id, PageStart::Newest, 1)?.pop(),
            added_at: group.added_at,
        })
    }
}

fn only_joined(group: &GroupRow) -> Result<Option<Stage>, StoreError> {
    match group.stage {
        Stage::Joined => Ok(None),
        _ => Err(StoreError::NotInGroup),
    }
}
