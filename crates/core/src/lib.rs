//! Core of the Connect messenger: identity, invites, contact requests, content
//! storage and group history.
//!
//! This crate does no networking, has no user interface and does not encrypt
//! anything it stores. Callers supply the current time as whole seconds since
//! the Unix epoch, so every time check is only as good as the device clock.

pub mod contact_request;
pub mod content_store;
pub mod file_lock;
pub mod group_log;
pub mod group_state;
pub mod identity;
pub mod invite;
pub mod move_secret;
pub mod quantum;

mod envelope;

pub use envelope::DecodeError;

use zeroize::Zeroizing;

/// The operating system could not supply secure random bytes.
#[derive(Debug, thiserror::Error)]
#[error("secure random source failed: {0}")]
pub struct RandomError(getrandom::Error);

pub(crate) fn random_bytes<const N: usize>() -> Result<Zeroizing<[u8; N]>, RandomError> {
    let mut bytes = Zeroizing::new([0; N]);
    getrandom::fill(bytes.as_mut_slice()).map_err(RandomError)?;
    Ok(bytes)
}

pub(crate) fn write_hex(f: &mut std::fmt::Formatter<'_>, bytes: &[u8]) -> std::fmt::Result {
    bytes.iter().try_for_each(|byte| write!(f, "{byte:02x}"))
}
