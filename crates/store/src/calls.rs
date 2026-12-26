//! Calls in the history of a conversation.
//!
//! A finished call is a row among the messages, so it has a position between them
//! and a missed one counts as unread. Each device writes its own history: nothing
//! about it is sent, and the contact cannot name such a row, because its id is
//! chosen here and told to nobody.
//!
//! The call that is going on is remembered apart from that, so that it does not
//! vanish from the history if the app is ended during it.

use connect_core::identity::ProfileId;
use rusqlite::{Connection, params};

use crate::{
    Message, MessageId, MessageStatus, Position, Store, StoreError,
    contacts::find_contact,
    database::{time_from_db, time_to_db},
    messages::page_len,
};

/// How a call ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CallOutcome {
    /// The two people were connected.
    Answered,
    /// Nobody answered. For the called person this is a missed call, also when
    /// the caller gave up.
    Unanswered,
    /// The called person declined.
    Declined,
    /// The called person was in another call.
    Busy,
    /// The caller gave up.
    Cancelled,
    /// The contact could not be reached, or one of the two devices cannot make
    /// calls.
    Failed,
}

impl CallOutcome {
    fn to_db(self) -> i64 {
        match self {
            Self::Answered => 0,
            Self::Unanswered => 1,
            Self::Declined => 2,
            Self::Busy => 3,
            Self::Cancelled => 4,
            Self::Failed => 5,
        }
    }

    fn from_db(value: i64) -> Result<Self, StoreError> {
        Ok(match value {
            0 => Self::Answered,
            1 => Self::Unanswered,
            2 => Self::Declined,
            3 => Self::Busy,
            4 => Self::Cancelled,
            5 => Self::Failed,
            _ => return Err(StoreError::Damaged),
        })
    }
}

/// What the history tells about a call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CallRecord {
    /// Whether it began as a video call.
    pub video: bool,
    /// How it ended.
    pub outcome: CallOutcome,
    /// Seconds from the answer to the end. Nothing if nobody answered or if the
    /// app was ended during the call.
    pub duration: Option<u64>,
}

impl CallRecord {
    /// Reads three columns of `messages`.
    pub(crate) fn from_db(
        outcome: Option<i64>,
        video: bool,
        duration: Option<i64>,
    ) -> Result<Option<Self>, StoreError> {
        let Some(outcome) = outcome else {
            return Ok(None);
        };
        Ok(Some(Self {
            video,
            outcome: CallOutcome::from_db(outcome)?,
            duration: duration.map(time_from_db).transpose()?,
        }))
    }
}

/// A call that is going on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OpenCall {
    /// The other person.
    pub contact: ProfileId,
    /// Whether the owner called.
    pub outgoing: bool,
    /// Whether it began as a video call.
    pub video: bool,
    /// Whether it was answered.
    pub answered: bool,
    /// When it began, in Unix seconds.
    pub started_at: u64,
}

impl Store {
    /// Remembers the call that is going on, in place of the last one.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownContact`] or a database error.
    pub fn save_open_call(&mut self, call: &OpenCall) -> Result<(), StoreError> {
        let tx = self.transaction()?;
        let (contact_id, _) =
            find_contact(&tx, &call.contact)?.ok_or(StoreError::UnknownContact)?;
        tx.execute("DELETE FROM open_call", [])?;
        tx.execute(
            "INSERT INTO open_call (contact, outgoing, video, answered, started_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                contact_id,
                call.outgoing,
                call.video,
                call.answered,
                time_to_db(call.started_at)
            ],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Adds a finished call to the conversation and forgets the open one. A call of
    /// the contact that nobody answered counts as unread until
    /// [`mark_read`](Self::mark_read).
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownContact`] or a database error.
    pub fn add_call(
        &mut self,
        contact: &ProfileId,
        outgoing: bool,
        record: CallRecord,
        started_at: u64,
        now: u64,
    ) -> Result<(), StoreError> {
        let id = MessageId::generate()?;
        let tx = self.transaction()?;
        let (contact_id, _) = find_contact(&tx, contact)?.ok_or(StoreError::UnknownContact)?;
        tx.execute("DELETE FROM open_call", [])?;
        insert(&tx, contact_id, outgoing, id, record, started_at, now)?;
        tx.commit()?;
        Ok(())
    }

    /// Adds a call of the contact that was turned away at once, for example during
    /// another call. The open call stays.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownContact`] or a database error.
    pub fn add_refused_call(
        &mut self,
        contact: &ProfileId,
        record: CallRecord,
        now: u64,
    ) -> Result<(), StoreError> {
        let id = MessageId::generate()?;
        let tx = self.transaction()?;
        let (contact_id, _) = find_contact(&tx, contact)?.ok_or(StoreError::UnknownContact)?;
        insert(&tx, contact_id, false, id, record, now, now)?;
        tx.commit()?;
        Ok(())
    }

    /// Moves a call into the history during which the app was ended. Call it at the
    /// start. Returns whether there was one.
    ///
    /// # Errors
    ///
    /// Returns a database error.
    pub fn close_open_call(&mut self, now: u64) -> Result<bool, StoreError> {
        let id = MessageId::generate()?;
        let tx = self.transaction()?;
        let open = {
            let mut statement = tx.prepare(
                "SELECT contact, outgoing, video, answered, started_at FROM open_call LIMIT 1",
            )?;
            let mut rows = statement.query([])?;
            match rows.next()? {
                Some(row) => {
                    let (contact, outgoing, video): (i64, bool, bool) =
                        (row.get(0)?, row.get(1)?, row.get(2)?);
                    let answered: bool = row.get(3)?;
                    let started_at = time_from_db(row.get(4)?)?;
                    Some((contact, outgoing, video, answered, started_at))
                }
                None => None,
            }
        };
        let Some((contact, outgoing, video, answered, started_at)) = open else {
            return Ok(false);
        };
        let record = CallRecord {
            video,
            outcome: match (answered, outgoing) {
                (true, _) => CallOutcome::Answered,
                (false, true) => CallOutcome::Cancelled,
                (false, false) => CallOutcome::Unanswered,
            },
            duration: None,
        };
        tx.execute("DELETE FROM open_call", [])?;
        insert(&tx, contact, outgoing, id, record, started_at, now)?;
        tx.commit()?;
        Ok(true)
    }

    /// Calls with everyone, newest first. Returns at most `limit`, and never more
    /// than [`MAX_PAGE_LEN`](crate::MAX_PAGE_LEN).
    ///
    /// # Errors
    ///
    /// Returns a database error.
    pub fn calls(
        &self,
        before: Option<Position>,
        limit: usize,
    ) -> Result<Vec<Message>, StoreError> {
        self.load_messages(
            "WHERE messages.call IS NOT NULL AND messages.position < ?1
             ORDER BY messages.position DESC LIMIT ?2",
            params![before.map_or(i64::MAX, |before| before.0), page_len(limit)],
        )
    }
}

fn insert(
    conn: &Connection,
    contact_id: i64,
    outgoing: bool,
    id: MessageId,
    record: CallRecord,
    started_at: u64,
    now: u64,
) -> Result<(), StoreError> {
    let is_missed = !outgoing && record.outcome != CallOutcome::Answered
        // The owner has just declined it and knows.
        && record.outcome != CallOutcome::Declined;
    let status = if is_missed {
        MessageStatus::Delivered
    } else {
        MessageStatus::Read
    };
    conn.execute(
        "INSERT INTO messages (contact, outgoing, message_id, position, sent_at, stored_at,
                               status, call, call_video, call_duration)
         VALUES (?1, ?2, ?3, (SELECT coalesce(max(position), 0) + 1 FROM messages), ?4, ?5,
                 ?6, ?7, ?8, ?9)",
        params![
            contact_id,
            outgoing,
            id.as_bytes(),
            time_to_db(started_at),
            time_to_db(now),
            status.to_db(),
            record.outcome.to_db(),
            record.video,
            record.duration.map(time_to_db)
        ],
    )?;
    Ok(())
}
