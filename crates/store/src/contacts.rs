//! People the owner knows, and those who ask to be let in.

use std::fmt;

use connect_core::{
    contact_request::ContactRequests,
    content_store::ContentHash,
    identity::{DeviceRecord, ProfileId, RecordDecision},
    invite::InviteBook,
    quantum::QuantumId,
};
use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::{
    InvalidContent, Store, StoreError,
    database::{array_from_db, meta, set_meta, time_from_db, time_to_db},
    event::Redacted,
};

/// Longest name of a contact, in bytes.
pub const MAX_CONTACT_NAME_LEN: usize = 256;

const CONTACT_REQUESTS: &str = "contact_requests";
pub(crate) const SUPERSEDING_RECORD: &str = "superseding_record";

/// What a contact may do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ContactState {
    /// Asked to be let in. Nothing is sent to them or accepted from them.
    Request,
    /// Messages go both ways.
    Approved,
    /// As with a request, and the owner has said no.
    Blocked,
}

impl ContactState {
    fn to_db(self) -> i64 {
        match self {
            Self::Request => 0,
            Self::Approved => 1,
            Self::Blocked => 2,
        }
    }

    fn from_db(value: i64) -> Result<Self, StoreError> {
        match value {
            0 => Ok(Self::Request),
            1 => Ok(Self::Approved),
            2 => Ok(Self::Blocked),
            _ => Err(StoreError::Damaged),
        }
    }
}

/// A person the owner knows.
#[derive(Clone, PartialEq, Eq)]
pub struct Contact {
    /// Who they are.
    pub profile: ProfileId,
    /// Name to show.
    pub name: String,
    /// What they may do.
    pub state: ContactState,
    /// Their newest known device.
    pub device: DeviceRecord,
    /// When they were added, in Unix seconds.
    pub added_at: u64,
    /// Their key that a quantum computer cannot forge, once they have proven to
    /// hold it. From then on nobody passes for them without it.
    pub quantum: Option<QuantumId>,
    /// Tells the picture that they show of themselves from any other, if they
    /// show one. See [`Store::contact_photo`].
    pub photo: Option<[u8; 8]>,
    /// A few words that they show about themselves, often none.
    pub about: String,
}

/// The first bytes of the hash of a picture, which name it. Nothing for no picture.
#[must_use]
pub fn photo_mark(photo: &[u8]) -> Option<[u8; 8]> {
    if photo.is_empty() {
        return None;
    }
    let hash = ContentHash::of_reader(photo).ok()?;
    hash.as_bytes().first_chunk().copied()
}

impl fmt::Debug for Contact {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Contact")
            .field("profile", &self.profile)
            .field("name", &Redacted(&self.name))
            .field("state", &self.state)
            .field("device", &self.device)
            .field("added_at", &self.added_at)
            .field("quantum", &self.quantum)
            .field("photo", &self.photo.is_some())
            .field("about", &self.about.len())
            .finish()
    }
}

/// What [`Store::add_contact`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[must_use]
pub enum AddContactOutcome {
    /// The contact is new.
    Added,
    /// The contact was there. Name and state stay as they were, and the device
    /// record was treated as by [`Store::update_device_record`].
    AlreadyKnown(RecordDecision),
}

impl Store {
    /// Adds the profile that signed `device`.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::OwnProfile`] for the owner,
    /// [`StoreError::InvalidContent`] for an unusable name, or a database
    /// error.
    pub fn add_contact(
        &mut self,
        device: &DeviceRecord,
        name: &str,
        state: ContactState,
        now: u64,
    ) -> Result<AddContactOutcome, StoreError> {
        let profile = device.profile();
        if profile == self.owner {
            return Err(StoreError::OwnProfile);
        }
        check_name(name)?;
        let tx = self.transaction()?;
        let outcome = add_contact(&tx, device, name, state, now)?;
        tx.commit()?;
        Ok(outcome)
    }

    /// Stores a contact's device record if it is newer than the known one.
    ///
    /// Tell the user about a [`RecordDecision::Conflict`]: the known record
    /// was kept, and the contact's key may have been stolen.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownContact`] if a stranger signed the record,
    /// or a database error.
    pub fn update_device_record(
        &mut self,
        device: &DeviceRecord,
    ) -> Result<RecordDecision, StoreError> {
        let tx = self.transaction()?;
        let decision = update_record(&tx, device)?.ok_or(StoreError::UnknownContact)?;
        tx.commit()?;
        Ok(decision)
    }

    /// Remembers the second key that a contact has proven to hold. The first one
    /// remembered stays: a later call with another key changes nothing.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownContact`] or a database error.
    pub fn remember_quantum_id(
        &mut self,
        profile: &ProfileId,
        id: QuantumId,
    ) -> Result<(), StoreError> {
        let changed = self.conn.execute(
            "UPDATE contacts SET quantum = COALESCE(quantum, ?2) WHERE profile = ?1",
            params![profile.as_bytes(), id.as_bytes()],
        )?;
        require_contact(changed)
    }

    /// One contact, or nothing if the profile is unknown.
    ///
    /// # Errors
    ///
    /// Returns an error if the database cannot be read.
    pub fn contact(&self, profile: &ProfileId) -> Result<Option<Contact>, StoreError> {
        let mut statement = self.conn.prepare_cached(&select("WHERE profile = ?1"))?;
        let mut rows = statement.query([profile.as_bytes()])?;
        rows.next()?.map(read_contact).transpose()
    }

    /// All contacts in the order they were added.
    ///
    /// # Errors
    ///
    /// Returns an error if the database cannot be read.
    pub fn contacts(&self) -> Result<Vec<Contact>, StoreError> {
        let mut statement = self.conn.prepare_cached(&select("ORDER BY id"))?;
        let mut rows = statement.query([])?;
        let mut contacts = Vec::new();
        while let Some(row) = rows.next()? {
            contacts.push(read_contact(row)?);
        }
        Ok(contacts)
    }

    /// Approves, blocks or unblocks a contact. The conversation and the queue
    /// are kept; the queue waits while the contact is not approved.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownContact`] or a database error.
    pub fn set_contact_state(
        &mut self,
        profile: &ProfileId,
        state: ContactState,
    ) -> Result<(), StoreError> {
        let changed = self.conn.execute(
            "UPDATE contacts SET state = ?2 WHERE profile = ?1",
            params![profile.as_bytes(), state.to_db()],
        )?;
        require_contact(changed)
    }

    /// Changes the name shown for a contact.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownContact`], [`StoreError::InvalidContent`]
    /// for an unusable name, or a database error.
    pub fn rename_contact(&mut self, profile: &ProfileId, name: &str) -> Result<(), StoreError> {
        check_name(name)?;
        let changed = self.conn.execute(
            "UPDATE contacts SET name = ?2 WHERE profile = ?1",
            params![profile.as_bytes(), name],
        )?;
        require_contact(changed)
    }

    /// Keeps the picture that a contact shows of themselves, or forgets it if
    /// `photo` is empty. Returns whether that changed anything.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError`] if it cannot be stored.
    pub fn set_contact_photo(
        &mut self,
        profile: &ProfileId,
        photo: &[u8],
    ) -> Result<bool, StoreError> {
        let mark = photo_mark(photo);
        let photo = mark.is_some().then_some(photo);
        let changed = self.conn.execute(
            "UPDATE contacts SET photo = ?2, photo_mark = ?3
             WHERE profile = ?1 AND photo_mark IS NOT ?3",
            params![profile.as_bytes(), photo, mark],
        )?;
        Ok(changed > 0)
    }

    /// Keeps the words that a contact shows about themselves. Returns whether that
    /// changed anything.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError`] if they cannot be stored.
    pub fn set_contact_about(
        &mut self,
        profile: &ProfileId,
        about: &str,
    ) -> Result<bool, StoreError> {
        let changed = self.conn.execute(
            "UPDATE contacts SET about = ?2 WHERE profile = ?1 AND about IS NOT ?2",
            params![profile.as_bytes(), about],
        )?;
        Ok(changed > 0)
    }

    /// The picture that a contact shows of themselves.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError`] if the database cannot be read.
    pub fn contact_photo(&self, profile: &ProfileId) -> Result<Option<Vec<u8>>, StoreError> {
        let photo = self
            .conn
            .query_row(
                "SELECT photo FROM contacts WHERE profile = ?1",
                [profile.as_bytes()],
                |row| row.get(0),
            )
            .optional()?;
        Ok(photo.flatten())
    }

    /// Removes a contact with the whole conversation and everything still
    /// waiting to be sent. Their contact request is forgotten too, so that an
    /// old approval does not bring them back.
    ///
    /// The files of the conversation are not touched: release them in the
    /// content store.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownContact`] or a database error.
    pub fn remove_contact(&mut self, profile: &ProfileId) -> Result<(), StoreError> {
        let mut requests = self.contact_requests()?;
        requests.forget(*profile);
        let tx = self.transaction()?;
        let changed = tx.execute(
            "DELETE FROM contacts WHERE profile = ?1",
            [profile.as_bytes()],
        )?;
        require_contact(changed)?;
        set_meta(&tx, CONTACT_REQUESTS, &requests.to_bytes())?;
        tx.commit()?;
        Ok(())
    }

    /// Remembers where a contact's device can be reached. The text is not
    /// interpreted here. It is dropped when the contact moves to another
    /// device.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownContact`] or a database error.
    pub fn set_contact_address(
        &mut self,
        profile: &ProfileId,
        address: &str,
    ) -> Result<(), StoreError> {
        let changed = self.conn.execute(
            "UPDATE contacts SET address = ?2 WHERE profile = ?1",
            params![profile.as_bytes(), address],
        )?;
        require_contact(changed)
    }

    /// Where the contact's device was last known to be reachable.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownContact`] or a database error.
    pub fn contact_address(&self, profile: &ProfileId) -> Result<Option<String>, StoreError> {
        self.conn
            .query_row(
                "SELECT address FROM contacts WHERE profile = ?1",
                [profile.as_bytes()],
                |row| row.get(0),
            )
            .optional()?
            .ok_or(StoreError::UnknownContact)
    }

    /// Keeps what the contact gave to find their notes in the public hash table.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownContact`] or a database error.
    pub fn set_contact_beacon(
        &mut self,
        profile: &ProfileId,
        pointer: &[u8; 64],
    ) -> Result<(), StoreError> {
        let changed = self.conn.execute(
            "UPDATE contacts SET beacon = ?2 WHERE profile = ?1",
            params![profile.as_bytes(), pointer.as_slice()],
        )?;
        require_contact(changed)
    }

    /// What [`set_contact_beacon`](Self::set_contact_beacon) kept, if anything.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownContact`] or a database error.
    pub fn contact_beacon(&self, profile: &ProfileId) -> Result<Option<[u8; 64]>, StoreError> {
        let stored: Option<Vec<u8>> = self
            .conn
            .query_row(
                "SELECT beacon FROM contacts WHERE profile = ?1",
                [profile.as_bytes()],
                |row| row.get(0),
            )
            .optional()?
            .ok_or(StoreError::UnknownContact)?;
        Ok(stored.and_then(|bytes| bytes.try_into().ok()))
    }

    /// Remembers that the owner's profile has moved on to the device in
    /// `record`, so that this one must not act for the profile any more.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::WrongOwner`] if another profile signed the record,
    /// or a database error.
    pub fn save_superseding_record(&mut self, record: &DeviceRecord) -> Result<(), StoreError> {
        if record.profile() != self.owner {
            return Err(StoreError::WrongOwner);
        }
        set_meta(&self.conn, SUPERSEDING_RECORD, &record.encode())
    }

    /// The record stored by
    /// [`save_superseding_record`](Self::save_superseding_record), if any. It
    /// matters only if it is newer than this device's own record.
    ///
    /// # Errors
    ///
    /// Returns an error if the database cannot be read.
    pub fn superseding_record(&self) -> Result<Option<DeviceRecord>, StoreError> {
        meta(&self.conn, SUPERSEDING_RECORD)?
            .map(|bytes| DeviceRecord::decode(&bytes).map_err(|_| StoreError::Damaged))
            .transpose()
    }

    /// Stores the owner's invites together with the requests that came in
    /// through them, so that a crash cannot use up an invite and lose its
    /// request. Do this after every change and before answering the peer.
    ///
    /// # Errors
    ///
    /// Returns a database error.
    pub fn save_contact_requests(&mut self, requests: &ContactRequests) -> Result<(), StoreError> {
        set_meta(&self.conn, CONTACT_REQUESTS, &requests.to_bytes())
    }

    /// The owner's invites and requests as last stored, or none.
    ///
    /// # Errors
    ///
    /// Returns an error if the database cannot be read.
    pub fn contact_requests(&self) -> Result<ContactRequests, StoreError> {
        match meta(&self.conn, CONTACT_REQUESTS)?.map(zeroize::Zeroizing::new) {
            Some(bytes) => ContactRequests::from_bytes(&bytes).map_err(|_| StoreError::Damaged),
            None => Ok(ContactRequests::new(InviteBook::new(self.owner))),
        }
    }
}

/// The database's own number for a contact, and their state.
pub(crate) fn find_contact(
    conn: &Connection,
    profile: &ProfileId,
) -> Result<Option<(i64, ContactState)>, StoreError> {
    conn.prepare_cached("SELECT id, state FROM contacts WHERE profile = ?1")?
        .query_row([profile.as_bytes()], |row| Ok((row.get(0)?, row.get(1)?)))
        .optional()?
        .map(|(id, state)| Ok((id, ContactState::from_db(state)?)))
        .transpose()
}

/// Like [`find_contact`], for actions that only make sense with an approved
/// contact.
pub(crate) fn approved_contact(conn: &Connection, profile: &ProfileId) -> Result<i64, StoreError> {
    match find_contact(conn, profile)? {
        Some((id, ContactState::Approved)) => Ok(id),
        Some(_) => Err(StoreError::ContactNotApproved),
        None => Err(StoreError::UnknownContact),
    }
}

/// Adds a contact other than the owner with a valid name, or updates the device
/// record of a known one.
pub(crate) fn add_contact(
    conn: &Connection,
    device: &DeviceRecord,
    name: &str,
    state: ContactState,
    now: u64,
) -> Result<AddContactOutcome, StoreError> {
    if let Some(decision) = update_record(conn, device)? {
        return Ok(AddContactOutcome::AlreadyKnown(decision));
    }
    conn.execute(
        "INSERT INTO contacts (profile, name, state, device_record, added_at)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            device.profile().as_bytes(),
            name,
            state.to_db(),
            device.encode(),
            time_to_db(now)
        ],
    )?;
    Ok(AddContactOutcome::Added)
}

/// Returns nothing if the profile is not a contact.
fn update_record(
    conn: &Connection,
    incoming: &DeviceRecord,
) -> Result<Option<RecordDecision>, StoreError> {
    let profile = incoming.profile();
    let stored: Option<Vec<u8>> = conn
        .query_row(
            "SELECT device_record FROM contacts WHERE profile = ?1",
            [profile.as_bytes()],
            |row| row.get(0),
        )
        .optional()?;
    let Some(stored) = stored else {
        return Ok(None);
    };
    let known = DeviceRecord::decode(&stored).map_err(|_| StoreError::Damaged)?;
    let decision = known.evaluate(incoming);
    if decision == RecordDecision::Replace {
        // The contact may be reachable on the new device, so try at once.
        conn.execute(
            "UPDATE contacts
             SET device_record = ?2, address = NULL, failed_attempts = 0, next_attempt_at = 0
             WHERE profile = ?1",
            params![profile.as_bytes(), incoming.encode()],
        )?;
    }
    Ok(Some(decision))
}

fn select(rest: &str) -> String {
    format!(
        "SELECT profile, name, state, device_record, added_at, quantum, photo_mark, about FROM contacts {rest}"
    )
}

fn read_contact(row: &Row<'_>) -> Result<Contact, StoreError> {
    let profile = array_from_db(row.get_ref(0)?.as_blob().map_err(rusqlite::Error::from)?)?;
    let device = row.get_ref(3)?.as_blob().map_err(rusqlite::Error::from)?;
    let quantum = row
        .get_ref(5)?
        .as_blob_or_null()
        .map_err(rusqlite::Error::from)?
        .map(array_from_db)
        .transpose()?;
    let photo = row
        .get_ref(6)?
        .as_blob_or_null()
        .map_err(rusqlite::Error::from)?
        .map(array_from_db)
        .transpose()?;
    Ok(Contact {
        profile: ProfileId::from_bytes(profile).map_err(|_| StoreError::Damaged)?,
        name: row.get(1)?,
        state: ContactState::from_db(row.get(2)?)?,
        device: DeviceRecord::decode(device).map_err(|_| StoreError::Damaged)?,
        added_at: time_from_db(row.get(4)?)?,
        quantum: quantum.map(QuantumId::from_bytes),
        photo,
        about: row.get(7)?,
    })
}

pub(crate) fn check_name(name: &str) -> Result<(), InvalidContent> {
    if name.is_empty() || name.len() > MAX_CONTACT_NAME_LEN {
        return Err(InvalidContent::ContactName);
    }
    Ok(())
}

fn require_contact(changed: usize) -> Result<(), StoreError> {
    if changed == 0 {
        return Err(StoreError::UnknownContact);
    }
    Ok(())
}
