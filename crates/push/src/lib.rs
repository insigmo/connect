//! Waking a phone through the push gateway of Connect.
//!
//! The system of a phone gives the app a push address. Whoever knows it and has
//! the credentials of the app can wake the phone. Contacts never get it. The
//! phone gives each contact a [`Permission`] instead: its address, sealed so that
//! only the gateway can read it. To wake the phone the contact sends the
//! permission to the gateway in a [`WakeRequest`].
//!
//! The phone makes permissions by itself and tells the gateway nothing, so the
//! gateway has no list of phones or contacts. To take a permission back, the
//! phone shows the gateway the [`RevocationKey`] it made for that contact.
//!
//! This crate does no networking. Callers supply the current time as whole
//! seconds since the Unix epoch.

mod permission;
mod request;

pub use permission::{
    Grant, InvalidKey, MAX_CLOCK_SKEW, Permission, PermissionError, PhoneAddress, PublicKey,
    RevocationId, RevocationKey, SecretKey, VALIDITY,
};
pub use request::{
    MAX_REQUEST_LEN, MalformedRequest, REVOKE_PATH, Reply, RevokeRequest, WAKE_PATH, WakeKind,
    WakeRequest,
};

/// The operating system could not supply secure random bytes.
#[derive(Debug, thiserror::Error)]
#[error("secure random source failed: {0}")]
pub struct RandomError(getrandom::Error);

fn random_bytes() -> Result<zeroize::Zeroizing<[u8; 32]>, RandomError> {
    let mut bytes = zeroize::Zeroizing::new([0; 32]);
    getrandom::fill(bytes.as_mut_slice()).map_err(RandomError)?;
    Ok(bytes)
}
