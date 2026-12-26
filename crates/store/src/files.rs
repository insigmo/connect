//! Which files the messages name and which of them are on this device.

use connect_core::{content_store::ContentHash, identity::ProfileId};
use rusqlite::{Connection, OptionalExtension, params};

use crate::{
    MessageId, MessageRef, Store, StoreError,
    contacts::find_contact,
    database::{array_from_db, meta, set_meta},
    groups,
};

/// Largest file that is fetched without asking the user, unless they chose
/// another limit: 100 MiB.
pub const DEFAULT_INCOMING_FILE_LIMIT: u64 = 100 * 1024 * 1024;

const INCOMING_FILE_LIMIT: &str = "incoming_file_limit";

/// Whether an attached file is on this device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FileState {
    /// The file is in the content store.
    Available,
    /// It still has to be fetched from the contact.
    Waiting,
    /// It is larger than the limit and waits for
    /// [`Store::request_file`].
    TooLarge,
    /// The contact could not supply it, or it is gone from this device.
    /// [`Store::request_file`] tries again.
    Failed,
}

impl FileState {
    pub(crate) fn to_db(self) -> i64 {
        match self {
            Self::Available => 0,
            Self::Waiting => 1,
            Self::TooLarge => 2,
            Self::Failed => 3,
        }
    }

    pub(crate) fn from_db(value: i64) -> Result<Self, StoreError> {
        match value {
            0 => Ok(Self::Available),
            1 => Ok(Self::Waiting),
            2 => Ok(Self::TooLarge),
            3 => Ok(Self::Failed),
            _ => Err(StoreError::Damaged),
        }
    }
}

/// A file to get from a contact.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WantedFile {
    /// Hash of its content.
    pub hash: ContentHash,
    /// Its size as claimed by the contact.
    pub size: u64,
    /// Whether this contact and the owner already exchanged this very file in
    /// this conversation. Only then may the contact learn that the owner has
    /// it: otherwise not asking for the file would reveal what other
    /// conversations contain.
    pub is_shared: bool,
}

/// One message's use of a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FileUse {
    /// The other person in the conversation.
    pub contact: ProfileId,
    /// The message that names the file.
    pub message: MessageRef,
    /// Hash of the file's content.
    pub hash: ContentHash,
    /// Whether the file should be in the content store.
    pub state: FileState,
}

impl Store {
    /// The oldest file that waits to be fetched from `contact`.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownContact`] or a database error.
    pub fn next_wanted_file(&self, contact: &ProfileId) -> Result<Option<WantedFile>, StoreError> {
        let contact_id = self.contact_id(contact)?;
        let found: Option<(Vec<u8>, i64)> = self
            .conn
            .prepare_cached(
                "SELECT hash, size FROM attachments JOIN messages ON messages.id = message
                 WHERE contact = ?1 AND state = 1 ORDER BY position, number LIMIT 1",
            )?
            .query_row([contact_id], |row| Ok((row.get(0)?, row.get(1)?)))
            .optional()?;
        let Some((hash, size)) = found else {
            return Ok(None);
        };
        let hash = ContentHash::from_bytes(array_from_db(&hash)?);
        Ok(Some(WantedFile {
            hash,
            size: size_from_db(size)?,
            is_shared: is_shared(&self.conn, contact_id, &hash)?,
        }))
    }

    /// The messages of `contact` that wait for this file.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownContact`] or a database error.
    pub fn messages_waiting_for(
        &self,
        contact: &ProfileId,
        hash: &ContentHash,
    ) -> Result<Vec<MessageRef>, StoreError> {
        let contact_id = self.contact_id(contact)?;
        let waiting = self
            .conn
            .prepare_cached(
                "SELECT DISTINCT outgoing, message_id
                 FROM attachments JOIN messages ON messages.id = message
                 WHERE contact = ?1 AND hash = ?2 AND state = 1",
            )?
            .query_map(params![contact_id, hash.as_bytes()], |row| {
                Ok(MessageRef {
                    author: if row.get(0)? { self.owner } else { *contact },
                    id: MessageId::from_bytes(row.get(1)?),
                })
            })?
            .collect::<Result<_, _>>()?;
        Ok(waiting)
    }

    /// Records that a file for which `message` waited is in the content store.
    /// Returns `false` if the message does not wait for it, for example
    /// because it was deleted in the meantime.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownContact`] or a database error.
    pub fn file_arrived(
        &mut self,
        contact: &ProfileId,
        message: MessageRef,
        hash: &ContentHash,
    ) -> Result<bool, StoreError> {
        self.change_file(contact, message, hash, "state = 1", FileState::Available)
    }

    /// Fetches a file of `message` that was too large or could not be had
    /// before, whatever its size. Returns `false` if there is no such file.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownContact`] or a database error.
    pub fn request_file(
        &mut self,
        contact: &ProfileId,
        message: MessageRef,
        hash: &ContentHash,
    ) -> Result<bool, StoreError> {
        if message.author != *contact {
            return Ok(false);
        }
        self.change_file(
            contact,
            message,
            hash,
            "state IN (2, 3)",
            FileState::Waiting,
        )
    }

    /// Records that a file is gone from the content store. A file of the
    /// contact is fetched again.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownContact`] or a database error.
    pub fn file_lost(
        &mut self,
        contact: &ProfileId,
        message: MessageRef,
        hash: &ContentHash,
    ) -> Result<bool, StoreError> {
        let state = if message.author == *contact {
            FileState::Waiting
        } else {
            FileState::Failed
        };
        self.change_file(contact, message, hash, "state = 0", state)
    }

    /// Stops fetching a file that `contact` cannot supply.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownContact`] or a database error.
    pub fn file_failed(
        &mut self,
        contact: &ProfileId,
        hash: &ContentHash,
    ) -> Result<(), StoreError> {
        let contact_id = self.contact_id(contact)?;
        self.conn.execute(
            "UPDATE attachments SET state = 3 WHERE hash = ?2 AND state = 1
               AND message IN (SELECT id FROM messages WHERE contact = ?1)",
            params![contact_id, hash.as_bytes()],
        )?;
        Ok(())
    }

    /// Whether the owner sent this file to `contact` in a message that still
    /// exists, so that the contact may fetch it.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownContact`] or a database error.
    pub fn is_file_offered(
        &self,
        contact: &ProfileId,
        hash: &ContentHash,
    ) -> Result<bool, StoreError> {
        let contact_id = self.contact_id(contact)?;
        Ok(self
            .conn
            .prepare_cached(
                "SELECT 1 FROM attachments JOIN messages ON messages.id = message
                 WHERE hash = ?2 AND contact = ?1 AND outgoing = 1 AND state = 0",
            )?
            .exists(params![contact_id, hash.as_bytes()])?)
    }

    /// Every file named by a message, for comparing the content store with the
    /// messages.
    ///
    /// # Errors
    ///
    /// Returns an error if the database cannot be read.
    pub fn file_uses(&self) -> Result<Vec<FileUse>, StoreError> {
        let mut statement = self.conn.prepare(
            "SELECT DISTINCT profile, outgoing, message_id, hash, attachments.state
             FROM attachments JOIN messages ON messages.id = message
                              JOIN contacts ON contacts.id = contact",
        )?;
        let mut rows = statement.query([])?;
        let mut uses = Vec::new();
        while let Some(row) = rows.next()? {
            let contact = ProfileId::from_bytes(row.get(0)?).map_err(|_| StoreError::Damaged)?;
            uses.push(FileUse {
                contact,
                message: MessageRef {
                    author: if row.get(1)? { self.owner } else { contact },
                    id: MessageId::from_bytes(row.get(2)?),
                },
                hash: ContentHash::from_bytes(row.get(3)?),
                state: FileState::from_db(row.get(4)?)?,
            });
        }
        Ok(uses)
    }

    /// Largest file in bytes that is fetched without asking the user.
    ///
    /// # Errors
    ///
    /// Returns an error if the database cannot be read.
    pub fn incoming_file_limit(&self) -> Result<u64, StoreError> {
        incoming_file_limit(&self.conn)
    }

    /// Changes the limit for files that arrive from now on. Files that were
    /// too large before and no longer are will be fetched.
    ///
    /// # Errors
    ///
    /// Returns a database error.
    pub fn set_incoming_file_limit(&mut self, limit: u64) -> Result<(), StoreError> {
        let tx = self.transaction()?;
        set_meta(&tx, INCOMING_FILE_LIMIT, &limit.to_be_bytes())?;
        tx.execute(
            "UPDATE attachments SET state = 1 WHERE state = 2 AND size <= ?1",
            [size_to_db(limit)],
        )?;
        groups::raise_file_limit(&tx, limit)?;
        tx.commit()?;
        Ok(())
    }

    fn change_file(
        &mut self,
        contact: &ProfileId,
        message: MessageRef,
        hash: &ContentHash,
        condition: &str,
        state: FileState,
    ) -> Result<bool, StoreError> {
        let contact_id = self.contact_id(contact)?;
        let changed = self.conn.execute(
            &format!(
                "UPDATE attachments SET state = ?5 WHERE hash = ?4 AND {condition}
                   AND message = (SELECT id FROM messages
                                  WHERE contact = ?1 AND outgoing = ?2 AND message_id = ?3)"
            ),
            params![
                contact_id,
                message.author == self.owner,
                message.id.as_bytes(),
                hash.as_bytes(),
                state.to_db()
            ],
        )?;
        Ok(changed > 0)
    }

    fn contact_id(&self, contact: &ProfileId) -> Result<i64, StoreError> {
        let found = find_contact(&self.conn, contact)?;
        Ok(found.ok_or(StoreError::UnknownContact)?.0)
    }
}

/// The state in which a file named by the contact starts.
pub(crate) fn initial_state(
    conn: &Connection,
    contact_id: i64,
    hash: &ContentHash,
    size: u64,
) -> Result<FileState, StoreError> {
    if size <= incoming_file_limit(conn)? || is_shared(conn, contact_id, hash)? {
        Ok(FileState::Waiting)
    } else {
        Ok(FileState::TooLarge)
    }
}

/// See [`WantedFile::is_shared`]. A file of the owner counts once the contact
/// has confirmed the message, because only then do they know about it.
fn is_shared(conn: &Connection, contact_id: i64, hash: &ContentHash) -> Result<bool, StoreError> {
    Ok(conn
        .prepare_cached(
            "SELECT 1 FROM attachments JOIN messages ON messages.id = message
             WHERE hash = ?2 AND contact = ?1 AND state = 0 AND (outgoing = 0 OR status > 0)",
        )?
        .exists(params![contact_id, hash.as_bytes()])?)
}

pub(crate) fn incoming_file_limit(conn: &Connection) -> Result<u64, StoreError> {
    match meta(conn, INCOMING_FILE_LIMIT)? {
        Some(bytes) => Ok(u64::from_be_bytes(array_from_db(&bytes)?)),
        None => Ok(DEFAULT_INCOMING_FILE_LIMIT),
    }
}

/// Sizes beyond what the database can hold, 8 exbibytes, are cut.
pub(crate) fn size_to_db(size: u64) -> i64 {
    i64::try_from(size).unwrap_or(i64::MAX)
}

pub(crate) fn size_from_db(size: i64) -> Result<u64, StoreError> {
    u64::try_from(size).map_err(|_| StoreError::Damaged)
}
