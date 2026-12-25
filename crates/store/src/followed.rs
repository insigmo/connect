//! Invites of other people that the owner follows and waits on.

use connect_core::{
    identity::{DeviceRecord, ProfileId},
    invite::Invite,
};
use rusqlite::{Row, params};

use crate::{
    AddContactOutcome, ContactState, Store, StoreError,
    contacts::{add_contact, check_name},
    database::{time_from_db, time_to_db},
    outbox::{retry_delay, wait_until},
};

/// Whether the issuer of a followed invite is still being asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FollowState {
    /// The issuer has not decided or could not be reached. Ask again.
    Asking,
    /// The issuer refused.
    Refused,
    /// The invite names a relay that this device does not use.
    UnknownRelay,
}

impl FollowState {
    fn to_db(self) -> i64 {
        match self {
            Self::Asking => 0,
            Self::Refused => 1,
            Self::UnknownRelay => 2,
        }
    }

    fn from_db(value: i64) -> Result<Self, StoreError> {
        match value {
            0 => Ok(Self::Asking),
            1 => Ok(Self::Refused),
            2 => Ok(Self::UnknownRelay),
            _ => Err(StoreError::Damaged),
        }
    }
}

/// An invite of another person that the owner follows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FollowedInvite {
    /// The invite, which contains its secret.
    pub invite: Invite,
    /// The name that the owner chose for the new contact.
    pub name: String,
    /// Whether to ask again.
    pub state: FollowState,
    /// When the owner began to follow it, in Unix seconds.
    pub followed_at: u64,
    /// When to ask next, in Unix seconds.
    pub next_attempt_at: u64,
}

impl Store {
    /// Remembers to ask the issuer of `invite`. An earlier invite of the same
    /// person is replaced.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::OwnProfile`] for an invite of the owner,
    /// [`StoreError::InvalidContent`] for an unusable name, or a database
    /// error.
    pub fn follow_invite(
        &mut self,
        invite: &Invite,
        name: &str,
        now: u64,
    ) -> Result<(), StoreError> {
        if invite.issuer() == self.owner {
            return Err(StoreError::OwnProfile);
        }
        check_name(name)?;
        self.conn.execute(
            "INSERT OR REPLACE INTO followed_invites (issuer, invite, name, followed_at)
             VALUES (?1, ?2, ?3, ?4)",
            params![
                invite.issuer().as_bytes(),
                invite.to_text(),
                name,
                time_to_db(now)
            ],
        )?;
        Ok(())
    }

    /// All followed invites that did not lead to a contact yet, oldest first.
    ///
    /// As in [`contacts_due`](Self::contacts_due), a wait that is too long to be
    /// true does not count.
    ///
    /// # Errors
    ///
    /// Returns an error if the database cannot be read.
    pub fn followed_invites(&self, now: u64) -> Result<Vec<FollowedInvite>, StoreError> {
        let mut statement = self.conn.prepare_cached(
            "SELECT invite, name, state, followed_at, next_attempt_at
             FROM followed_invites ORDER BY followed_at, issuer",
        )?;
        let mut rows = statement.query([])?;
        let mut invites = Vec::new();
        while let Some(row) = rows.next()? {
            invites.push(read_followed(row, now)?);
        }
        Ok(invites)
    }

    /// Records that the issuer could not be reached or has not decided, and
    /// returns when to ask again, in Unix seconds. The waits grow like those of
    /// the delivery queue. Nothing happens if the invite is no longer followed.
    ///
    /// # Errors
    ///
    /// Returns a database error.
    pub fn invite_unanswered(&mut self, issuer: &ProfileId, now: u64) -> Result<u64, StoreError> {
        let tx = self.transaction()?;
        let attempts: i64 = tx.query_row(
            "SELECT coalesce(max(failed_attempts), 0) FROM followed_invites WHERE issuer = ?1",
            [issuer.as_bytes()],
            |row| row.get(0),
        )?;
        let next = now.saturating_add(retry_delay(time_from_db(attempts)?));
        tx.execute(
            "UPDATE followed_invites
             SET failed_attempts = failed_attempts + 1, next_attempt_at = ?2 WHERE issuer = ?1",
            params![issuer.as_bytes(), time_to_db(next)],
        )?;
        tx.commit()?;
        Ok(next)
    }

    /// Records why `issuer` is not asked any more. `invite` guards against
    /// stopping a newer one.
    ///
    /// # Errors
    ///
    /// Returns a database error.
    pub fn stop_asking(&mut self, invite: &Invite, state: FollowState) -> Result<(), StoreError> {
        self.conn.execute(
            "UPDATE followed_invites SET state = ?3 WHERE issuer = ?1 AND invite = ?2",
            params![invite.issuer().as_bytes(), invite.to_text(), state.to_db()],
        )?;
        Ok(())
    }

    /// Forgets a followed invite. Returns `false` if there was none.
    ///
    /// # Errors
    ///
    /// Returns a database error.
    pub fn forget_followed_invite(&mut self, issuer: &ProfileId) -> Result<bool, StoreError> {
        let changed = self.conn.execute(
            "DELETE FROM followed_invites WHERE issuer = ?1",
            [issuer.as_bytes()],
        )?;
        Ok(changed > 0)
    }

    /// Stores that both people agreed to be contacts, whoever issued the
    /// invite. The contact becomes approved in any case, and an invite of
    /// theirs is no longer followed. `address` says where their device can be
    /// reached; see [`set_contact_address`](Self::set_contact_address).
    ///
    /// # Errors
    ///
    /// As for [`add_contact`](Self::add_contact).
    pub fn complete_introduction(
        &mut self,
        device: &DeviceRecord,
        name: &str,
        address: Option<&str>,
        now: u64,
    ) -> Result<AddContactOutcome, StoreError> {
        let profile = device.profile();
        if profile == self.owner {
            return Err(StoreError::OwnProfile);
        }
        check_name(name)?;
        let tx = self.transaction()?;
        let outcome = add_contact(&tx, device, name, ContactState::Approved, now)?;
        tx.execute(
            "UPDATE contacts SET state = 1, failed_attempts = 0, next_attempt_at = 0
             WHERE profile = ?1",
            [profile.as_bytes()],
        )?;
        // An address belongs to one device, so it must fit the stored record.
        tx.execute(
            "UPDATE contacts SET address = coalesce(?3, address)
             WHERE profile = ?1 AND device_record = ?2",
            params![profile.as_bytes(), device.encode(), address],
        )?;
        tx.execute(
            "DELETE FROM followed_invites WHERE issuer = ?1",
            [profile.as_bytes()],
        )?;
        tx.commit()?;
        Ok(outcome)
    }
}

fn read_followed(row: &Row<'_>, now: u64) -> Result<FollowedInvite, StoreError> {
    let text: String = row.get(0)?;
    Ok(FollowedInvite {
        invite: Invite::parse(&text).map_err(|_| StoreError::Damaged)?,
        name: row.get(1)?,
        state: FollowState::from_db(row.get(2)?)?,
        followed_at: time_from_db(row.get(3)?)?,
        next_attempt_at: wait_until(time_from_db(row.get(4)?)?, now),
    })
}
