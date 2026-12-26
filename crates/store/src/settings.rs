//! Small values that the application keeps next to the conversations.

use crate::{
    Store, StoreError,
    database::{meta, set_meta},
};

/// Keeps the names apart from those that this crate uses itself.
pub(crate) const PREFIX: &str = "setting/";

impl Store {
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
