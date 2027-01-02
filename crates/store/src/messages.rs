//! 1:1 conversations.

use std::fmt;

use connect_core::{content_store::ContentHash, identity::ProfileId};
use rusqlite::{Connection, Row, params};

use crate::{
    Attachment, CallRecord, Change, Event, FileState, InvalidContent, MAX_READ_MESSAGES,
    MessageContent, MessageId, MessageRef, Store, StoreError,
    contacts::{ContactState, approved_contact, find_contact},
    database::{array_from_db, time_from_db, time_to_db},
    event::{Redacted, validate},
    files::{initial_state, size_from_db, size_to_db},
    outbox::{self, enqueue},
    search,
    settings::read_receipts,
};

/// Most messages returned at once.
pub const MAX_PAGE_LEN: usize = 200;

/// Place of a message among all messages on this device.
///
/// Messages are ordered by when this device stored them, not by the sender's
/// clock, so a late message appears at the end and not unnoticed further up.
/// The two people can therefore see a different order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Position(pub(crate) i64);

impl Position {
    /// The position as a number, for an interface that can keep only plain
    /// values. A later message has a larger one.
    #[must_use]
    pub fn number(self) -> i64 {
        self.0
    }

    /// The reverse of [`number`](Self::number). A number that names no message
    /// is allowed: `Before` and `After` then mean the messages next to it.
    #[must_use]
    pub fn from_number(number: i64) -> Self {
        Self(number)
    }
}

/// How far a message has got.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum MessageStatus {
    /// Still in the queue. Only the owner's messages can be in this state.
    Waiting,
    /// Stored on the recipient's device.
    Delivered,
    /// Seen by the recipient.
    Read,
}

impl MessageStatus {
    pub(crate) fn to_db(self) -> i64 {
        match self {
            Self::Waiting => 0,
            Self::Delivered => 1,
            Self::Read => 2,
        }
    }

    fn from_db(value: i64) -> Result<Self, StoreError> {
        match value {
            0 => Ok(Self::Waiting),
            1 => Ok(Self::Delivered),
            2 => Ok(Self::Read),
            _ => Err(StoreError::Damaged),
        }
    }
}

/// One person's reaction to a message.
#[derive(Clone, PartialEq, Eq)]
pub struct Reaction {
    /// Who reacted.
    pub author: ProfileId,
    /// Usually an emoji. Untrusted text of the author's choice.
    pub reaction: String,
}

impl fmt::Debug for Reaction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Reaction")
            .field("author", &self.author)
            .field("reaction", &Redacted(&self.reaction))
            .finish()
    }
}

/// A stored message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    /// The other person in the conversation.
    pub contact: ProfileId,
    /// Who wrote it, and under which id.
    pub reference: MessageRef,
    /// Place in the conversation.
    pub position: Position,
    /// The current content. Empty if the message was deleted. The answered
    /// message may be deleted or unknown.
    pub content: MessageContent,
    /// When the author claims to have written it, in Unix seconds.
    pub sent_at: u64,
    /// When this device stored it, in Unix seconds.
    pub stored_at: u64,
    /// Whether the author changed the text.
    pub edited: bool,
    /// Whether the author deleted the message.
    pub deleted: bool,
    /// How far it has got.
    pub status: MessageStatus,
    /// The owner's and the contact's reactions.
    pub reactions: Vec<Reaction>,
    /// Whether each file in `content.attachments` is on this device, in the
    /// same order.
    pub file_states: Vec<FileState>,
    /// Set if this is a call and not a message. The author is who called, and the
    /// content is empty. A call can only be read: nobody can answer, change or
    /// delete it.
    pub call: Option<CallRecord>,
    /// Its author asked that it makes no sound.
    pub quiet: bool,
}

/// Which part of a conversation to read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageStart {
    /// The newest messages.
    Newest,
    /// The messages just before this one.
    Before(Position),
    /// The messages just after this one.
    After(Position),
}

/// What [`Store::receive`] did with an event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[must_use]
pub enum ReceiveOutcome {
    /// Stored.
    Applied,
    /// Already known, or overtaken by a newer change.
    NoChange,
    /// Not stored.
    Rejected(Rejection),
}

impl ReceiveOutcome {
    /// Whether to confirm the event to its sender, who then stops sending it.
    ///
    /// Events that will never be acceptable are confirmed too. Otherwise they
    /// would hold up everything behind them.
    #[must_use]
    pub fn should_acknowledge(self) -> bool {
        !matches!(
            self,
            Self::Rejected(Rejection::UnknownContact | Rejection::NotApproved)
        )
    }
}

/// Why an event was not stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Rejection {
    /// The sender is not a contact.
    #[error("the sender is not a contact")]
    UnknownContact,
    /// The sender is waiting for approval or blocked.
    #[error("the sender is not approved")]
    NotApproved,
    /// The sender tried to edit or delete someone else's message.
    #[error("only the author may change a message")]
    NotAuthor,
    /// The event refers to a message that the owner never wrote.
    #[error("no such message")]
    UnknownMessage,
    /// The content breaks a limit or rule.
    #[error(transparent)]
    Invalid(#[from] InvalidContent),
}

/// A message's row, which exists before the message if an edit, a deletion or
/// a reaction arrived first.
struct Slot {
    id: i64,
    is_call: bool,
    arrived: bool,
    deleted: bool,
    revision: u32,
}

impl Store {
    /// Stores the owner's new message and queues it for sending. Its files must
    /// already be in the content store.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::MessageIdInUse`] if the owner already sent a
    /// message with this id to this contact, which happens when a call is
    /// repeated; [`StoreError::UnknownContact`],
    /// [`StoreError::ContactNotApproved`], [`StoreError::InvalidContent`] or a
    /// database error.
    pub fn send_message(
        &mut self,
        contact: &ProfileId,
        id: MessageId,
        content: MessageContent,
        now: u64,
    ) -> Result<(), StoreError> {
        let owner = self.owner;
        let change = Change::Message { id, content };
        validate(&change, &owner, contact)?;
        let tx = self.transaction()?;
        let contact_id = approved_contact(&tx, contact)?;
        if find_slot(&tx, contact_id, true, id)?.is_some() {
            return Err(StoreError::MessageIdInUse);
        }
        let slot = create_slot(&tx, contact_id, true, id)?;
        if let Change::Message { content, .. } = &change {
            fill_slot(&tx, contact_id, &slot, true, &owner, content, now, now)?;
        }
        enqueue(&tx, contact_id, change, Some(slot.id), now)?;
        tx.commit()?;
        Ok(())
    }

    /// Marks a message as one that is to make no sound: when it is sent, or on arrival.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownContact`] or a database error.
    pub fn set_quiet(
        &mut self,
        contact: &ProfileId,
        message: MessageRef,
    ) -> Result<(), StoreError> {
        let (contact_id, _) =
            find_contact(&self.conn, contact)?.ok_or(StoreError::UnknownContact)?;
        self.conn.execute(
            "UPDATE messages SET quiet = 1
             WHERE contact = ?1 AND outgoing = ?2 AND message_id = ?3",
            params![
                contact_id,
                message.author == self.owner,
                message.id.as_bytes()
            ],
        )?;
        Ok(())
    }

    /// The message that is pinned in the conversation, if one is.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownContact`] or a database error.
    pub fn pinned(&self, contact: &ProfileId) -> Result<Option<MessageRef>, StoreError> {
        let (contact_id, _) =
            find_contact(&self.conn, contact)?.ok_or(StoreError::UnknownContact)?;
        let (id, is_mine): (Option<[u8; 16]>, bool) = self.conn.query_row(
            "SELECT pin, pin_mine FROM contacts WHERE id = ?1",
            [contact_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        Ok(id.map(|id| MessageRef {
            author: if is_mine { self.owner } else { *contact },
            id: MessageId::from_bytes(id),
        }))
    }

    /// Pins a message for both sides of a conversation, or takes the pin away.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownMessage`], the errors of
    /// [`send_message`](Self::send_message) about the contact, or a database error.
    pub fn pin_message(
        &mut self,
        contact: &ProfileId,
        target: Option<MessageRef>,
        now: u64,
    ) -> Result<(), StoreError> {
        let owner = self.owner;
        let tx = self.transaction()?;
        let contact_id = approved_contact(&tx, contact)?;
        if let Some(target) = target {
            let takes_part = target.author == owner || target.author == *contact;
            let found = find_slot(&tx, contact_id, target.author == owner, target.id)?;
            if !takes_part || found.is_none_or(|slot| slot.deleted || slot.is_call) {
                return Err(StoreError::UnknownMessage);
            }
        }
        let last: u32 = tx.query_row(
            "SELECT pin_revision FROM contacts WHERE id = ?1",
            [contact_id],
            |row| row.get(0),
        )?;
        let revision = last.saturating_add(1);
        put_pin(&tx, contact_id, &owner, target, revision, true)?;
        enqueue(&tx, contact_id, Change::Pin { target, revision }, None, now)?;
        tx.commit()?;
        Ok(())
    }

    /// Changes the text of the owner's message.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::NotAuthor`] for a message of the contact,
    /// [`StoreError::UnknownMessage`], [`StoreError::MessageDeleted`],
    /// [`StoreError::RevisionsExhausted`], the errors of
    /// [`send_message`](Self::send_message) about contact and content, or a
    /// database error.
    pub fn edit_message(
        &mut self,
        contact: &ProfileId,
        target: MessageRef,
        text: String,
        now: u64,
    ) -> Result<(), StoreError> {
        let owner = self.owner;
        let tx = self.transaction()?;
        let contact_id = approved_contact(&tx, contact)?;
        let slot = own_message(&tx, contact_id, &owner, contact, target)?;
        if slot.deleted {
            return Err(StoreError::MessageDeleted);
        }
        let revision = next_revision(slot.revision)?;
        let change = Change::Edit {
            target,
            revision,
            text,
        };
        validate(&change, &owner, contact)?;
        if let Change::Edit { text, .. } = &change {
            apply_edit(&tx, &slot, revision, text)?.map_err(StoreError::InvalidContent)?;
        }
        enqueue(&tx, contact_id, change, Some(slot.id), now)?;
        tx.commit()?;
        Ok(())
    }

    /// Deletes the owner's message on both devices. What of it still waits in
    /// the queue is not sent any more. Deleting it again changes nothing.
    ///
    /// The files it named are not touched: release them in the content store.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::NotAuthor`] for a message of the contact,
    /// [`StoreError::UnknownMessage`], [`StoreError::UnknownContact`],
    /// [`StoreError::ContactNotApproved`] or a database error.
    pub fn delete_message(
        &mut self,
        contact: &ProfileId,
        target: MessageRef,
        now: u64,
    ) -> Result<(), StoreError> {
        let owner = self.owner;
        let tx = self.transaction()?;
        let contact_id = approved_contact(&tx, contact)?;
        let slot = own_message(&tx, contact_id, &owner, contact, target)?;
        if apply_delete(&tx, &slot)? {
            let change = Change::Delete { target };
            enqueue(&tx, contact_id, change, Some(slot.id), now)?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Own messages that have not reached their contact yet, the newest first.
    /// Returns at most `limit`, and never more than [`MAX_PAGE_LEN`].
    ///
    /// # Errors
    ///
    /// Returns a database error.
    pub fn waiting_messages(&self, limit: usize) -> Result<Vec<Message>, StoreError> {
        self.load_messages(
            "WHERE messages.outgoing = 1 AND messages.status = 0 AND messages.deleted = 0
               AND messages.position IS NOT NULL AND messages.call IS NULL
             ORDER BY messages.position DESC LIMIT ?1",
            params![page_len(limit)],
        )
    }

    /// Empties the conversation on this device only: the contact keeps theirs and
    /// is not told. What has not left yet is not sent. The rows stay, empty, so
    /// that nothing which arrives again brings a message back.
    ///
    /// Release the files of the conversation in the content store.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownContact`] or a database error.
    pub fn clear_conversation(&mut self, contact: &ProfileId) -> Result<(), StoreError> {
        let tx = self.transaction()?;
        let (contact_id, _) = find_contact(&tx, contact)?.ok_or(StoreError::UnknownContact)?;
        // Changes of messages that have left, above all taking one back, still go.
        tx.execute(
            "DELETE FROM outbox WHERE contact = ?1 AND message IN
                 (SELECT message FROM outbox WHERE contact = ?1 AND is_message)",
            [contact_id],
        )?;
        let shown = "SELECT id FROM messages WHERE contact = ?1 AND position IS NOT NULL";
        for table in ["attachments", "reactions"] {
            let delete = format!("DELETE FROM {table} WHERE message IN ({shown})");
            tx.execute(&delete, [contact_id])?;
        }
        let unindex = format!("DELETE FROM message_search WHERE rowid IN ({shown})");
        tx.execute(&unindex, [contact_id])?;
        tx.execute(
            "UPDATE messages
             SET position = NULL, deleted = 1, text = '', reply_outgoing = NULL,
                 reply_id = NULL, sent_at = 0, stored_at = 0, status = 2,
                 call = NULL, call_video = 0, call_duration = NULL
             WHERE contact = ?1 AND position IS NOT NULL",
            [contact_id],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Sets the owner's reaction to any message, or takes it back.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownMessage`], [`StoreError::MessageDeleted`],
    /// [`StoreError::RevisionsExhausted`], the errors of
    /// [`send_message`](Self::send_message) about contact and content, or a
    /// database error.
    pub fn react(
        &mut self,
        contact: &ProfileId,
        target: MessageRef,
        reaction: Option<String>,
        now: u64,
    ) -> Result<(), StoreError> {
        let owner = self.owner;
        let tx = self.transaction()?;
        let contact_id = approved_contact(&tx, contact)?;
        let slot = visible_message(&tx, contact_id, &owner, contact, target)?;
        if slot.deleted {
            return Err(StoreError::MessageDeleted);
        }
        let last: u32 = tx.query_row(
            "SELECT coalesce(max(revision), 0) FROM reactions
             WHERE message = ?1 AND outgoing = 1",
            [slot.id],
            |row| row.get(0),
        )?;
        let revision = next_revision(last)?;
        let change = Change::Reaction {
            target,
            revision,
            reaction,
        };
        validate(&change, &owner, contact)?;
        if let Change::Reaction { reaction, .. } = &change {
            apply_reaction(&tx, &slot, true, revision, reaction.as_deref())?;
        }
        enqueue(&tx, contact_id, change, Some(slot.id), now)?;
        tx.commit()?;
        Ok(())
    }

    /// Marks the contact's messages up to and including `through` as read and
    /// queues the news for the contact. While the contact is not approved,
    /// they are not told, then or later. Returns how many messages changed.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownContact`] or a database error.
    pub fn mark_read(
        &mut self,
        contact: &ProfileId,
        through: Position,
        now: u64,
    ) -> Result<usize, StoreError> {
        let tx = self.transaction()?;
        let (contact_id, state) = find_contact(&tx, contact)?.ok_or(StoreError::UnknownContact)?;
        // The contact knows no ids of calls, and that a call was seen is nobody
        // else's business.
        let unread: Vec<MessageId> = tx
            .prepare_cached(
                "SELECT message_id FROM messages
                 WHERE contact = ?1 AND outgoing = 0 AND status < 2 AND position <= ?2
                   AND call IS NULL
                 ORDER BY position",
            )?
            .query_map(params![contact_id, through.0], |row| {
                row.get(0).map(MessageId::from_bytes)
            })?
            .collect::<Result<_, _>>()?;
        let changed = tx.execute(
            "UPDATE messages SET status = 2
             WHERE contact = ?1 AND outgoing = 0 AND status < 2 AND position <= ?2",
            params![contact_id, through.0],
        )?;
        if state == ContactState::Approved && read_receipts(&tx)? {
            for part in unread.chunks(MAX_READ_MESSAGES) {
                let change = Change::Read {
                    messages: part.to_vec(),
                };
                enqueue(&tx, contact_id, change, None, now)?;
            }
        }
        tx.commit()?;
        Ok(changed)
    }

    /// Stores an event that `from` sent. The caller must know from the
    /// authenticated connection that it was really them.
    ///
    /// Receiving an event again changes nothing, and events may arrive in any
    /// order. When this returns an error, do not confirm the event, so that it
    /// is sent again.
    ///
    /// After an applied [`Change::Delete`], release the message's files in the
    /// content store.
    ///
    /// # Errors
    ///
    /// Returns a database error. Problems with the event itself are a
    /// [`ReceiveOutcome::Rejected`].
    pub fn receive(
        &mut self,
        from: &ProfileId,
        event: &Event,
        now: u64,
    ) -> Result<ReceiveOutcome, StoreError> {
        let owner = self.owner;
        let tx = self.transaction()?;
        let contact_id = match find_contact(&tx, from)? {
            Some((id, ContactState::Approved)) => id,
            Some(_) => return Ok(ReceiveOutcome::Rejected(Rejection::NotApproved)),
            None => return Ok(ReceiveOutcome::Rejected(Rejection::UnknownContact)),
        };
        if let Err(error) = validate(&event.change, &owner, from) {
            return Ok(ReceiveOutcome::Rejected(error.into()));
        }
        let applied = match apply(&tx, contact_id, &owner, from, event, now)? {
            Ok(applied) => applied,
            Err(rejection) => return Ok(ReceiveOutcome::Rejected(rejection)),
        };
        tx.commit()?;
        Ok(if applied {
            ReceiveOutcome::Applied
        } else {
            ReceiveOutcome::NoChange
        })
    }

    /// Part of a conversation, oldest message first. Returns at most `limit`
    /// messages, and never more than [`MAX_PAGE_LEN`].
    ///
    /// Deleted messages are included, without their content.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownContact`] or a database error.
    pub fn messages(
        &self,
        contact: &ProfileId,
        start: PageStart,
        limit: usize,
    ) -> Result<Vec<Message>, StoreError> {
        let (contact_id, _) =
            find_contact(&self.conn, contact)?.ok_or(StoreError::UnknownContact)?;
        let (condition, order, position) = match start {
            PageStart::Newest => ("<=", "DESC", i64::MAX),
            PageStart::Before(position) => ("<", "DESC", position.0),
            PageStart::After(position) => (">", "ASC", position.0),
        };
        let mut messages = self.load_messages(
            &format!(
                "WHERE messages.contact = ?1 AND messages.position {condition} ?2
                 ORDER BY messages.position {order} LIMIT ?3"
            ),
            params![contact_id, position, page_len(limit)],
        )?;
        if order == "DESC" {
            messages.reverse();
        }
        Ok(messages)
    }

    /// One message, or nothing if it is not known.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownContact`] or a database error.
    pub fn message(
        &self,
        contact: &ProfileId,
        reference: MessageRef,
    ) -> Result<Option<Message>, StoreError> {
        let (contact_id, _) =
            find_contact(&self.conn, contact)?.ok_or(StoreError::UnknownContact)?;
        if reference.author != self.owner && reference.author != *contact {
            return Ok(None);
        }
        let outgoing = reference.author == self.owner;
        let found = self.load_messages(
            "WHERE messages.contact = ?1 AND messages.outgoing = ?2
               AND messages.message_id = ?3 AND messages.position IS NOT NULL",
            params![contact_id, outgoing, reference.id.as_bytes()],
        )?;
        Ok(found.into_iter().next())
    }

    /// How many of the contact's messages the owner has not read.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownContact`] or a database error.
    pub fn unread_count(&self, contact: &ProfileId) -> Result<u64, StoreError> {
        let (contact_id, _) =
            find_contact(&self.conn, contact)?.ok_or(StoreError::UnknownContact)?;
        let count: i64 = self.conn.query_row(
            "SELECT count(*) FROM messages
             WHERE contact = ?1 AND outgoing = 0 AND status < 2 AND position IS NOT NULL",
            [contact_id],
            |row| row.get(0),
        )?;
        u64::try_from(count).map_err(|_| StoreError::Damaged)
    }

    /// Reads the messages that `rest`, the end of a query, selects.
    pub(crate) fn load_messages(
        &self,
        rest: &str,
        params: impl rusqlite::Params,
    ) -> Result<Vec<Message>, StoreError> {
        let mut statement = self.conn.prepare_cached(&format!(
            "SELECT messages.id, contacts.profile, messages.outgoing, messages.message_id,
                    messages.position, messages.text, messages.reply_outgoing, messages.reply_id,
                    messages.sent_at, messages.stored_at, messages.revision, messages.deleted,
                    messages.status, messages.call, messages.call_video, messages.call_duration,
                    messages.quiet
             FROM messages JOIN contacts ON contacts.id = messages.contact {rest}"
        ))?;
        let mut rows = statement.query(params)?;
        let mut messages = Vec::new();
        while let Some(row) = rows.next()? {
            messages.push(self.read_message(row)?);
        }
        Ok(messages)
    }

    fn read_message(&self, row: &Row<'_>) -> Result<Message, StoreError> {
        let id: i64 = row.get(0)?;
        let contact = ProfileId::from_bytes(row.get(1)?).map_err(|_| StoreError::Damaged)?;
        let author = |outgoing: bool| if outgoing { self.owner } else { contact };
        let reply_to = match (row.get(6)?, row.get(7)?) {
            (Some(outgoing), Some(id)) => Some(MessageRef {
                author: author(outgoing),
                id: MessageId::from_bytes(id),
            }),
            _ => None,
        };
        let reactions = self
            .conn
            .prepare_cached(
                "SELECT outgoing, reaction FROM reactions
                 WHERE message = ?1 AND reaction IS NOT NULL ORDER BY outgoing",
            )?
            .query_map([id], |row| {
                Ok(Reaction {
                    author: author(row.get(0)?),
                    reaction: row.get(1)?,
                })
            })?
            .collect::<Result<_, _>>()?;
        let (attachments, file_states) = load_files(&self.conn, id)?;
        Ok(Message {
            contact,
            reference: MessageRef {
                author: author(row.get(2)?),
                id: MessageId::from_bytes(row.get(3)?),
            },
            position: Position(row.get(4)?),
            content: MessageContent {
                text: row.get(5)?,
                attachments,
                reply_to,
            },
            sent_at: time_from_db(row.get(8)?)?,
            stored_at: time_from_db(row.get(9)?)?,
            edited: row.get::<_, i64>(10)? > 0,
            deleted: row.get(11)?,
            status: MessageStatus::from_db(row.get(12)?)?,
            reactions,
            file_states,
            call: CallRecord::from_db(row.get(13)?, row.get(14)?, row.get(15)?)?,
            quiet: row.get(16)?,
        })
    }
}

/// Never more than [`MAX_PAGE_LEN`].
pub(crate) fn page_len(limit: usize) -> i64 {
    i64::try_from(limit.min(MAX_PAGE_LEN)).unwrap_or(0)
}

fn put_pin(
    conn: &Connection,
    contact_id: i64,
    owner: &ProfileId,
    target: Option<MessageRef>,
    revision: u32,
    by_owner: bool,
) -> Result<(), StoreError> {
    conn.prepare_cached(
        "UPDATE contacts SET pin = ?2, pin_mine = ?3, pin_revision = ?4, pin_setter = ?5
         WHERE id = ?1",
    )?
    .execute(params![
        contact_id,
        target.as_ref().map(|target| target.id.as_bytes()),
        target.is_some_and(|target| target.author == *owner),
        revision,
        by_owner
    ])?;
    Ok(())
}

/// Stores a valid event of an approved contact. Returns whether it changed
/// anything.
fn apply(
    conn: &Connection,
    contact_id: i64,
    owner: &ProfileId,
    from: &ProfileId,
    event: &Event,
    now: u64,
) -> Result<Result<bool, Rejection>, StoreError> {
    // Changes of the sender's own messages may overtake the message.
    let sender_slot = |target: &MessageRef| -> Result<Result<Slot, Rejection>, StoreError> {
        if target.author != *from {
            return Ok(Err(Rejection::NotAuthor));
        }
        let slot = create_slot(conn, contact_id, false, target.id)?;
        Ok(if slot.is_call {
            Err(Rejection::UnknownMessage)
        } else {
            Ok(slot)
        })
    };
    let applied = match &event.change {
        Change::Message { id, content } => {
            let slot = create_slot(conn, contact_id, false, *id)?;
            !slot.arrived
                && !slot.deleted
                && fill_slot(
                    conn,
                    contact_id,
                    &slot,
                    false,
                    owner,
                    content,
                    event.sent_at,
                    now,
                )?
        }
        Change::Edit {
            target,
            revision,
            text,
        } => {
            let slot = match sender_slot(target)? {
                Ok(slot) => slot,
                Err(rejection) => return Ok(Err(rejection)),
            };
            match apply_edit(conn, &slot, *revision, text)? {
                Ok(applied) => applied,
                Err(error) => return Ok(Err(error.into())),
            }
        }
        Change::Delete { target } => match sender_slot(target)? {
            Ok(slot) => apply_delete(conn, &slot)?,
            Err(rejection) => return Ok(Err(rejection)),
        },
        Change::Reaction {
            target,
            revision,
            reaction,
        } => {
            let slot = if target.author == *owner {
                find_slot(conn, contact_id, true, target.id)?
            } else {
                Some(create_slot(conn, contact_id, false, target.id)?)
            };
            let Some(slot) = slot.filter(|slot| !slot.is_call) else {
                return Ok(Err(Rejection::UnknownMessage));
            };
            apply_reaction(conn, &slot, false, *revision, reaction.as_deref())?
        }
        Change::Pin { target, revision } => {
            let (last, by_owner): (u32, bool) = conn.query_row(
                "SELECT pin_revision, pin_setter FROM contacts WHERE id = ?1",
                [contact_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
            // Of two made at the same time, both sides take that of the greater profile.
            let last_by = if by_owner { owner } else { from };
            let is_newer = (*revision, from.as_bytes()) > (last, last_by.as_bytes());
            if is_newer {
                put_pin(conn, contact_id, owner, *target, *revision, false)?;
            }
            is_newer
        }
        Change::Read { messages } => {
            let mut statement = conn.prepare_cached(
                "UPDATE messages SET status = 2
                 WHERE contact = ?1 AND outgoing = 1 AND message_id = ?2 AND status < 2",
            )?;
            let mut changed = 0;
            for id in messages {
                changed += statement.execute(params![contact_id, id.as_bytes()])?;
            }
            changed > 0
        }
    };
    Ok(Ok(applied))
}

fn find_slot(
    conn: &Connection,
    contact_id: i64,
    outgoing: bool,
    id: MessageId,
) -> Result<Option<Slot>, StoreError> {
    let mut statement = conn.prepare_cached(
        "SELECT id, position IS NOT NULL, deleted, revision, call IS NOT NULL FROM messages
         WHERE contact = ?1 AND outgoing = ?2 AND message_id = ?3",
    )?;
    let mut rows = statement.query(params![contact_id, outgoing, id.as_bytes()])?;
    rows.next()?
        .map(|row| {
            Ok(Slot {
                id: row.get(0)?,
                arrived: row.get(1)?,
                deleted: row.get(2)?,
                revision: row.get(3)?,
                is_call: row.get(4)?,
            })
        })
        .transpose()
}

/// Finds the message's row or makes one that waits for the message.
fn create_slot(
    conn: &Connection,
    contact_id: i64,
    outgoing: bool,
    id: MessageId,
) -> Result<Slot, StoreError> {
    conn.prepare_cached(
        "INSERT INTO messages (contact, outgoing, message_id) VALUES (?1, ?2, ?3)
         ON CONFLICT DO NOTHING",
    )?
    .execute(params![contact_id, outgoing, id.as_bytes()])?;
    find_slot(conn, contact_id, outgoing, id)?.ok_or(StoreError::Damaged)
}

/// A message that the user can see.
fn visible_message(
    conn: &Connection,
    contact_id: i64,
    owner: &ProfileId,
    contact: &ProfileId,
    target: MessageRef,
) -> Result<Slot, StoreError> {
    if target.author != *owner && target.author != *contact {
        return Err(StoreError::UnknownMessage);
    }
    find_slot(conn, contact_id, target.author == *owner, target.id)?
        .filter(|slot| slot.arrived && !slot.is_call)
        .ok_or(StoreError::UnknownMessage)
}

fn own_message(
    conn: &Connection,
    contact_id: i64,
    owner: &ProfileId,
    contact: &ProfileId,
    target: MessageRef,
) -> Result<Slot, StoreError> {
    let slot = visible_message(conn, contact_id, owner, contact, target)?;
    if target.author != *owner {
        return Err(StoreError::NotAuthor);
    }
    Ok(slot)
}

fn next_revision(last: u32) -> Result<u32, StoreError> {
    last.checked_add(1).ok_or(StoreError::RevisionsExhausted)
}

/// Puts the content into a row that has none yet. Always returns `true`.
#[allow(clippy::too_many_arguments)]
fn fill_slot(
    conn: &Connection,
    contact_id: i64,
    slot: &Slot,
    outgoing: bool,
    owner: &ProfileId,
    content: &MessageContent,
    sent_at: u64,
    now: u64,
) -> Result<bool, StoreError> {
    let status = if outgoing {
        MessageStatus::Waiting
    } else {
        MessageStatus::Delivered
    };
    // An edit that came first has the newer text. It could not be checked
    // then: a text that would leave the message empty does not count.
    conn.prepare_cached(
        "UPDATE messages
         SET position = (SELECT coalesce(max(position), 0) + 1 FROM messages),
             text = CASE WHEN revision > 0 AND (text <> '' OR ?8) THEN text ELSE ?2 END,
             reply_outgoing = ?3, reply_id = ?4, sent_at = ?5, stored_at = ?6, status = ?7
         WHERE id = ?1",
    )?
    .execute(params![
        slot.id,
        content.text,
        content.reply_to.map(|reply| reply.author == *owner),
        content.reply_to.as_ref().map(|reply| reply.id.as_bytes()),
        time_to_db(sent_at),
        time_to_db(now),
        status.to_db(),
        !content.attachments.is_empty(),
    ])?;
    let mut statement = conn.prepare_cached(
        "INSERT INTO attachments (message, number, hash, file_name, size, state)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
    )?;
    for (number, attachment) in (0_i64..).zip(&content.attachments) {
        let state = if outgoing {
            FileState::Available
        } else {
            initial_state(conn, contact_id, &attachment.hash, attachment.size)?
        };
        statement.execute(params![
            slot.id,
            number,
            attachment.hash.as_bytes(),
            attachment.file_name,
            size_to_db(attachment.size),
            state.to_db()
        ])?;
    }
    search::index_message(conn, slot.id)?;
    Ok(true)
}

/// Returns whether the text changed.
fn apply_edit(
    conn: &Connection,
    slot: &Slot,
    revision: u32,
    text: &str,
) -> Result<Result<bool, InvalidContent>, StoreError> {
    if slot.deleted || revision <= slot.revision {
        return Ok(Ok(false));
    }
    if text.is_empty() && slot.arrived && load_files(conn, slot.id)?.0.is_empty() {
        return Ok(Err(InvalidContent::Empty));
    }
    conn.prepare_cached("UPDATE messages SET text = ?2, revision = ?3 WHERE id = ?1")?
        .execute(params![slot.id, text, revision])?;
    if slot.arrived {
        search::index_message(conn, slot.id)?;
    }
    Ok(Ok(true))
}

/// Removes the content and leaves the row, so that the message cannot come
/// back. Returns whether there was something to delete.
fn apply_delete(conn: &Connection, slot: &Slot) -> Result<bool, StoreError> {
    if slot.deleted {
        return Ok(false);
    }
    // A deleted message of the contact must not count as unread.
    conn.execute(
        "UPDATE messages
         SET deleted = 1, text = '', reply_outgoing = NULL, reply_id = NULL,
             status = CASE outgoing WHEN 1 THEN status ELSE 2 END
         WHERE id = ?1",
        [slot.id],
    )?;
    conn.execute("DELETE FROM attachments WHERE message = ?1", [slot.id])?;
    conn.execute("DELETE FROM reactions WHERE message = ?1", [slot.id])?;
    outbox::forget_message(conn, slot.id)?;
    search::remove_message(conn, slot.id)?;
    Ok(true)
}

/// Returns whether the reaction changed.
fn apply_reaction(
    conn: &Connection,
    slot: &Slot,
    outgoing: bool,
    revision: u32,
    reaction: Option<&str>,
) -> Result<bool, StoreError> {
    if slot.deleted {
        return Ok(false);
    }
    let changed = conn
        .prepare_cached(
            "INSERT INTO reactions (message, outgoing, revision, reaction)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT DO UPDATE SET revision = excluded.revision, reaction = excluded.reaction
             WHERE excluded.revision > revision",
        )?
        .execute(params![slot.id, outgoing, revision, reaction])?;
    Ok(changed > 0)
}

fn load_files(
    conn: &Connection,
    message: i64,
) -> Result<(Vec<Attachment>, Vec<FileState>), StoreError> {
    let mut statement = conn.prepare_cached(
        "SELECT hash, file_name, size, state FROM attachments WHERE message = ?1 ORDER BY number",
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
