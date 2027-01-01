//! A password over the keys of a profile.
//!
//! The keys stay in the key storage of the system, encrypted with a key that
//! comes from the password. Without it the profile cannot be opened at all, not
//! only not be seen.
//!
//! A second password can be set, the panic password. Whoever enters it wipes the
//! profile. What is stored does not show whether there is one.
//!
//! The format is `2 | salt (16) | panic (32) | nonce (24) | ciphertext | tag (16)`
//! with Argon2id and XChaCha20-Poly1305. Everything before the nonce is
//! authenticated with the ciphertext. Another price of a guess needs another
//! first byte.

use argon2::{Algorithm, Argon2, Params, Version};
use chacha20poly1305::{
    Key, Tag, XChaCha20Poly1305, XNonce,
    aead::{AeadInOut, KeyInit},
};
use zeroize::Zeroizing;

use crate::error::Failure;

/// The first byte of sealed keys.
pub(crate) const SEALED: u8 = 2;
/// A shorter one is guessed too quickly, whatever a guess costs.
pub(crate) const MIN_LENGTH: usize = 6;

/// What a guess costs: 64 MiB and three passes over them.
const MEMORY_KIB: u32 = 64 * 1024;
const PASSES: u32 = 3;

const SALT_LEN: usize = 16;
const PANIC_LEN: usize = 32;
const HEADER_LEN: usize = 1 + SALT_LEN + PANIC_LEN;
const NONCE_LEN: usize = 24;
const TAG_LEN: usize = 16;

const PANIC_CONTEXT: &str = "connect 2027-01-01 panic password";
const SEAL_CONTEXT: &str = "connect 2027-01-01 password over the keys";

/// What an entered password turns out to be.
pub(crate) enum Opened {
    /// The right one, with what was sealed.
    Keys(Zeroizing<Vec<u8>>),
    /// The panic password.
    Panic,
    Wrong,
}

/// What stays the same when the password changes. The panic password depends on
/// the salt, and is not known when only the password is changed.
pub(crate) struct Lock {
    salt: [u8; SALT_LEN],
    panic: [u8; PANIC_LEN],
}

impl Lock {
    /// Without a panic password.
    pub(crate) fn new() -> Result<Self, Failure> {
        Ok(Self {
            salt: random()?,
            // No password leads to it, and it looks like one that does.
            panic: random()?,
        })
    }

    /// That of sealed keys.
    pub(crate) fn of(sealed: &[u8]) -> Result<Self, Failure> {
        let [SEALED, rest @ ..] = sealed else {
            return Err(Failure::KeysDamaged);
        };
        let (salt, rest) = rest.split_first_chunk().ok_or(Failure::KeysDamaged)?;
        let (panic, _) = rest.split_first_chunk().ok_or(Failure::KeysDamaged)?;
        Ok(Self {
            salt: *salt,
            panic: *panic,
        })
    }

    pub(crate) fn set_panic(&mut self, panic: Option<&str>) -> Result<(), Failure> {
        self.panic = match panic {
            Some(panic) => blake3::derive_key(PANIC_CONTEXT, &*self.stretch(panic)?),
            None => random()?,
        };
        Ok(())
    }

    pub(crate) fn is_panic(&self, password: &str) -> Result<bool, Failure> {
        Ok(self.matches_panic(&*self.stretch(password)?))
    }

    pub(crate) fn seal(&self, keys: &[u8], password: &str) -> Result<Vec<u8>, Failure> {
        let header = [&[SEALED][..], &self.salt, &self.panic].concat();
        let nonce: [u8; NONCE_LEN] = random()?;
        let mut body = Zeroizing::new(keys.to_vec());
        let tag = cipher(&*self.stretch(password)?)
            .encrypt_inout_detached(&XNonce::from(nonce), &header, body.as_mut_slice().into())
            .map_err(|_| Failure::Internal)?;
        Ok([header.as_slice(), &nonce, &body, &tag].concat())
    }

    fn stretch(&self, password: &str) -> Result<Zeroizing<[u8; 32]>, Failure> {
        let params = Params::new(MEMORY_KIB, PASSES, 1, Some(32)).map_err(|_| Failure::Internal)?;
        let mut stretched = Zeroizing::new([0; 32]);
        Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
            .hash_password_into(password.as_bytes(), &self.salt, stretched.as_mut_slice())
            .map_err(|_| Failure::Internal)?;
        Ok(stretched)
    }

    fn matches_panic(&self, stretched: &[u8; 32]) -> bool {
        // `Hash` compares in constant time.
        let entered = blake3::Hash::from(blake3::derive_key(PANIC_CONTEXT, stretched));
        entered == blake3::Hash::from(self.panic)
    }
}

/// Tries a password on sealed keys.
pub(crate) fn open(sealed: &[u8], password: &str) -> Result<Opened, Failure> {
    let lock = Lock::of(sealed)?;
    let (header, rest) = sealed
        .split_at_checked(HEADER_LEN)
        .ok_or(Failure::KeysDamaged)?;
    let (nonce, rest) = rest
        .split_first_chunk::<NONCE_LEN>()
        .ok_or(Failure::KeysDamaged)?;
    let (body, tag) = rest
        .split_last_chunk::<TAG_LEN>()
        .ok_or(Failure::KeysDamaged)?;

    let stretched = lock.stretch(password)?;
    if lock.matches_panic(&stretched) {
        return Ok(Opened::Panic);
    }
    let mut keys = Zeroizing::new(body.to_vec());
    let opened = cipher(&stretched).decrypt_inout_detached(
        &XNonce::from(*nonce),
        header,
        keys.as_mut_slice().into(),
        &Tag::from(*tag),
    );
    Ok(match opened {
        Ok(()) => Opened::Keys(keys),
        Err(_) => Opened::Wrong,
    })
}

fn cipher(stretched: &[u8; 32]) -> XChaCha20Poly1305 {
    let key = Zeroizing::new(blake3::derive_key(SEAL_CONTEXT, stretched));
    XChaCha20Poly1305::new(&Key::from(*key))
}

fn random<const N: usize>() -> Result<[u8; N], Failure> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).map_err(|_| Failure::Internal)?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEYS: &[u8] = b"the keys of a profile, which are secret";

    fn keys(sealed: &[u8], password: &str) -> Option<Vec<u8>> {
        match open(sealed, password).unwrap() {
            Opened::Keys(keys) => Some(keys.to_vec()),
            _ => None,
        }
    }

    #[test]
    fn the_keys_come_back_with_the_password_only() {
        let sealed = Lock::new().unwrap().seal(KEYS, "correct horse").unwrap();

        assert_eq!(keys(&sealed, "correct horse").as_deref(), Some(KEYS));
        assert!(matches!(open(&sealed, "correct hors"), Ok(Opened::Wrong)));
        assert!(!sealed.windows(8).any(|part| KEYS.starts_with(part)));
    }

    #[test]
    fn the_panic_password_is_told_apart_and_survives_a_new_password() {
        let mut lock = Lock::new().unwrap();
        lock.set_panic(Some("burn it all")).unwrap();
        let sealed = lock.seal(KEYS, "first password").unwrap();
        assert!(matches!(open(&sealed, "burn it all"), Ok(Opened::Panic)));

        let again = Lock::of(&sealed).unwrap();
        let sealed = again.seal(KEYS, "second password").unwrap();
        assert!(matches!(open(&sealed, "burn it all"), Ok(Opened::Panic)));
        assert_eq!(keys(&sealed, "second password").as_deref(), Some(KEYS));
    }

    #[test]
    fn changed_bytes_are_noticed() {
        let sealed = Lock::new().unwrap().seal(KEYS, "correct horse").unwrap();
        // The salt, the panic password, the nonce, the keys and the tag.
        for at in [
            1,
            1 + SALT_LEN,
            HEADER_LEN,
            HEADER_LEN + NONCE_LEN,
            sealed.len() - 1,
        ] {
            let mut changed = sealed.clone();
            changed[at] ^= 1;
            assert!(
                matches!(open(&changed, "correct horse"), Ok(Opened::Wrong)),
                "byte {at}"
            );
        }
        let short = &sealed[..HEADER_LEN + NONCE_LEN];
        assert_eq!(
            open(short, "correct horse").err(),
            Some(Failure::KeysDamaged)
        );
    }
}
