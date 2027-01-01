//! Small values that the application keeps next to the conversations.

use rusqlite::Connection;

use crate::{
    Store, StoreError,
    database::{meta, set_meta},
};

/// Keeps the names apart from those that this crate uses itself.
pub(crate) const PREFIX: &str = "setting/";

/// Present and 1 while contacts are not told what the owner has read.
const HIDE_READ: &str = "hide-read-receipts";

impl Store {
    /// Whether contacts are told which of their messages were read. Yes, until
    /// the owner says otherwise.
    ///
    /// # Errors
    ///
    /// Returns an error if the database cannot be read.
    pub fn read_receipts(&self) -> Result<bool, StoreError> {
        read_receipts(&self.conn)
    }

    /// Changes [`read_receipts`](Self::read_receipts). What is read while they
    /// are off is never told.
    ///
    /// # Errors
    ///
    /// Returns a database error.
    pub fn set_read_receipts(&mut self, send: bool) -> Result<(), StoreError> {
        set_meta(&self.conn, HIDE_READ, &[u8::from(!send)])
    }

    /// A value stored by [`set_setting`](Self::set_setting), or nothing.
    ///
    /// # Errors
    ///
    /// Returns an error if the database cannot be read.
    pub fn setting(&self, name: &str) -> Result<Option<Vec<u8>>, StoreError> {
        meta(&self.conn, &format!("{PREFIX}{name}"))
    }

    /// Stores a value of the application under `name`, in place of an earlier
    /// one. This crate does not interpret it.
    ///
    /// # Errors
    ///
    /// Returns a database error.
    pub fn set_setting(&mut self, name: &str, value: &[u8]) -> Result<(), StoreError> {
        set_meta(&self.conn, &format!("{PREFIX}{name}"), value)
    }
}

pub(crate) fn read_receipts(conn: &Connection) -> Result<bool, StoreError> {
    Ok(meta(conn, HIDE_READ)?.is_none_or(|hidden| hidden != [1]))
}
