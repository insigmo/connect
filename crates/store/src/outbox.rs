//! The queue of events that contacts have not confirmed yet.

use connect_core::identity::ProfileId;
use rusqlite::{Connection, OptionalExtension, params};

use crate::{
    Change, Event, EventId, MessageStatus, Store, StoreError,
    contacts::{ContactState, find_contact},
    database::{time_from_db, time_to_db},
    messages::page_len,
};

/// Wait after the first failed attempt. It doubles with each further one.
pub const FIRST_RETRY_DELAY_SECS: u64 = 5;

/// Longest wait between two attempts.
pub const MAX_RETRY_DELAY_SECS: u64 = 60 * 60;

impl Store {
    /// Approved contacts for whom something waits, also in a group, from whom a file is
    /// wanted, or who do not know the owner's [device](Self::announce_device) yet, and whose
    /// next attempt is due.
    ///
    /// A wait longer than [`MAX_RETRY_DELAY_SECS`] can only come from a clock
    /// that was set back, so it does not count.
    ///
    /// # Errors
    ///
    /// Returns an error if the database cannot be read.
    pub fn contacts_due(&self, now: u64) -> Result<Vec<ProfileId>, StoreError> {
        let mut due = self.next_attempts(now)?;
        due.retain(|(_, at)| *at <= now);
        Ok(due.into_iter().map(|(contact, _)| contact).collect())
    }

    /// Everyone whom [`contacts_due`](Self::contacts_due) will name sooner or
    /// later, with the time in Unix seconds from which it does.
    ///
    /// # Errors
    ///
    /// Returns an error if the database cannot be read.
    pub fn next_attempts(&self, now: u64) -> Result<Vec<(ProfileId, u64)>, StoreError> {
        let in_groups = self.group_waiting()?;
        let mut statement = self.conn.prepare_cached(
            "SELECT profile, next_attempt_at,
                    (uninformed = 1
                    OR EXISTS (SELECT 1 FROM outbox WHERE outbox.contact = contacts.id)
                    OR EXISTS (SELECT 1 FROM attachments JOIN messages ON messages.id = message
                               WHERE messages.contact = contacts.id AND attachments.state = 1))
             FROM contacts WHERE state = 1 ORDER BY id",
        )?;
        let mut rows = statement.query([])?;
        let mut attempts = Vec::new();
        while let Some(row) = rows.next()? {
            let contact = ProfileId::from_bytes(row.get(0)?).map_err(|_| StoreError::Damaged)?;
            if row.get(2)? || in_groups.contains(&contact) {
                attempts.push((contact, wait_until(time_from_db(row.get(1)?)?, now)));
            }
        }
        Ok(attempts)
    }

    /// The oldest events that wait for `contact`, in the order in which to
    /// send them. Returns at most `limit` events, and never more than
    /// [`MAX_PAGE_LEN`](crate::MAX_PAGE_LEN). Returns none while the contact
    /// is not approved.
    ///
    /// Reading them changes nothing: they stay until
    /// [`acknowledge`](Self::acknowledge).
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownContact`] or a database error.
    pub fn outgoing(&self, contact: &ProfileId, limit: usize) -> Result<Vec<Event>, StoreError> {
        let (contact_id, state) =
            find_contact(&self.conn, contact)?.ok_or(StoreError::UnknownContact)?;
        if state != ContactState::Approved {
            return Ok(Vec::new());
        }
        let mut statement = self.conn.prepare_cached(
            "SELECT event FROM outbox WHERE contact = ?1 ORDER BY number LIMIT ?2",
        )?;
        let mut rows = statement.query([contact_id, page_len(limit)])?;
        let mut events = Vec::new();
        while let Some(row) = rows.next()? {
            let bytes: Vec<u8> = row.get(0)?;
            events.push(Event::decode(&bytes).map_err(|_| StoreError::Damaged)?);
        }
        Ok(events)
    }

    /// Whether the message that a waiting event carries is to make no sound.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownContact`] or a database error.
    pub fn is_quiet(&self, contact: &ProfileId, event: EventId) -> Result<bool, StoreError> {
        let (contact_id, _) =
            find_contact(&self.conn, contact)?.ok_or(StoreError::UnknownContact)?;
        let quiet = self
            .conn
            .prepare_cached(
                "SELECT messages.quiet FROM outbox JOIN messages ON messages.id = outbox.message
                 WHERE outbox.contact = ?1 AND event_id = ?2 AND is_message = 1",
            )?
            .query_row(params![contact_id, event.as_bytes()], |row| row.get(0))
            .optional()?;
        Ok(quiet.unwrap_or(false))
    }

    /// Records that `contact` confirmed an event, which removes it from the
    /// queue, and ends any waiting for a retry. Returns `false` if the event
    /// was not in this contact's queue, for example after a second
    /// confirmation.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownContact`] or a database error.
    pub fn acknowledge(&mut self, contact: &ProfileId, event: EventId) -> Result<bool, StoreError> {
        let tx = self.transaction()?;
        let (contact_id, _) = find_contact(&tx, contact)?.ok_or(StoreError::UnknownContact)?;
        let removed: Option<(Option<i64>, bool)> = tx
            .query_row(
                "DELETE FROM outbox WHERE contact = ?1 AND event_id = ?2
                 RETURNING message, is_message",
                params![contact_id, event.as_bytes()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let Some((message, is_message)) = removed else {
            return Ok(false);
        };
        if is_message {
            tx.execute(
                "UPDATE messages SET status = max(status, ?2) WHERE id = ?1",
                params![message, MessageStatus::Delivered.to_db()],
            )?;
        }
        reset_retry(&tx, contact_id)?;
        tx.commit()?;
        Ok(true)
    }

    /// Records that `contact` could not be reached and returns when to try
    /// again, in Unix seconds.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownContact`] or a database error.
    pub fn sending_failed(&mut self, contact: &ProfileId, now: u64) -> Result<u64, StoreError> {
        let tx = self.transaction()?;
        let (contact_id, _) = find_contact(&tx, contact)?.ok_or(StoreError::UnknownContact)?;
        let attempts = time_from_db(tx.query_row(
            "SELECT failed_attempts FROM contacts WHERE id = ?1",
            [contact_id],
            |row| row.get(0),
        )?)?;
        let next = now.saturating_add(retry_delay(attempts));
        tx.execute(
            "UPDATE contacts SET failed_attempts = ?2, next_attempt_at = ?3 WHERE id = ?1",
            params![
                contact_id,
                time_to_db(attempts.saturating_add(1)),
                time_to_db(next)
            ],
        )?;
        tx.commit()?;
        Ok(next)
    }

    /// Makes `contact` due at once, for example because they came online.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownContact`] or a database error.
    pub fn retry_now(&mut self, contact: &ProfileId) -> Result<(), StoreError> {
        let (contact_id, _) =
            find_contact(&self.conn, contact)?.ok_or(StoreError::UnknownContact)?;
        reset_retry(&self.conn, contact_id)
    }

    /// Ends every wait for contacts and for the issuers of followed invites,
    /// for example because the network is back.
    ///
    /// # Errors
    ///
    /// Returns a database error.
    pub fn retry_all_now(&mut self) -> Result<(), StoreError> {
        let tx = self.transaction()?;
        for table in ["contacts", "followed_invites", "group_people"] {
            tx.execute(
                &format!("UPDATE {table} SET failed_attempts = 0, next_attempt_at = 0"),
                [],
            )?;
        }
        tx.commit()?;
        Ok(())
    }
}

/// A stored time of the next attempt, unless it is too far away to be true.
pub(crate) fn wait_until(next_attempt_at: u64, now: u64) -> u64 {
    if next_attempt_at > now.saturating_add(MAX_RETRY_DELAY_SECS) {
        now
    } else {
        next_attempt_at
    }
}

fn reset_retry(conn: &Connection, contact_id: i64) -> Result<(), StoreError> {
    conn.execute(
        "UPDATE contacts SET failed_attempts = 0, next_attempt_at = 0 WHERE id = ?1",
        [contact_id],
    )?;
    Ok(())
}

pub(crate) fn retry_delay(failed_attempts: u64) -> u64 {
    u32::try_from(failed_attempts)
        .ok()
        .and_then(|attempts| 2_u64.checked_pow(attempts))
        .and_then(|factor| factor.checked_mul(FIRST_RETRY_DELAY_SECS))
        .map_or(MAX_RETRY_DELAY_SECS, |delay| {
            delay.min(MAX_RETRY_DELAY_SECS)
        })
}

/// Adds a change to the end of a contact's queue. `message` is the row of the
/// message that it is about.
pub(crate) fn enqueue(
    conn: &Connection,
    contact_id: i64,
    change: Change,
    message: Option<i64>,
    now: u64,
) -> Result<(), StoreError> {
    let is_message = matches!(change, Change::Message { .. });
    let event = Event {
        id: EventId::generate()?,
        sent_at: now,
        change,
    };
    conn.prepare_cached(
        "INSERT INTO outbox (contact, event_id, event, message, is_message)
         VALUES (?1, ?2, ?3, ?4, ?5)",
    )?
    .execute(params![
        contact_id,
        event.id.as_bytes(),
        event.encode(),
        message,
        is_message
    ])?;
    Ok(())
}

/// Drops everything queued about a message.
pub(crate) fn forget_message(conn: &Connection, message: i64) -> Result<(), StoreError> {
    conn.execute("DELETE FROM outbox WHERE message = ?1", [message])?;
    Ok(())
}
