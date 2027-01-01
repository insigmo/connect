//! Sealed permissions and the keys around them.
//!
//! A permission is one version byte, the 1120-byte encapsulated key and the
//! ciphertext of HPKE (RFC 9180) with X-Wing, HKDF-SHA256 and ChaCha20-Poly1305.
//! X-Wing is X25519 and ML-KEM-768 together, so a permission that was recorded
//! today stays closed to a quantum computer. The plaintext is padded, so the
//! length does not tell an iPhone from an Android phone.

use std::{fmt, str::FromStr};

use base64::{Engine, prelude::BASE64_URL_SAFE_NO_PAD};
use hpke::{
    Deserializable, Kem as _, OpModeR, OpModeS, Serializable, aead::ChaCha20Poly1305,
    kdf::HkdfSha256, kem::XWing,
};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::{RandomError, random_bytes};

type Kem = XWing;

/// How long a permission can be used after it was made, in seconds.
///
/// Long, because a contact who has not been met for months cannot be given a new
/// one. The gateway remembers a revocation for as long.
pub const VALIDITY: u64 = 365 * 24 * 60 * 60;

/// How far the clock of a phone may be ahead of the gateway, in seconds.
pub const MAX_CLOCK_SKEW: u64 = 24 * 60 * 60;

/// Version 1 was sealed with X25519 alone and was never in use.
const VERSION: u8 = 2;
/// Separates these ciphertexts from any other use of the same key.
const INFO: &[u8] = b"connect push permission 2";
const ENCAPPED_LEN: usize = 1120;
const PUBLIC_KEY_LEN: usize = 1216;
const TAG_LEN: usize = 16;
/// Real addresses take up to about 250 bytes. Neither Google nor Apple promises
/// a limit, so there is room for growth.
const PADDED_LEN: usize = 1024;

/// Where the system of a phone accepts pushes for the app.
#[derive(Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[non_exhaustive]
pub enum PhoneAddress {
    /// An Android phone.
    Android {
        /// What Firebase calls a registration token or an installation ID.
        token: String,
    },
    /// An iPhone. The two tokens come from different parts of the system.
    Apple {
        /// Device token from the registration for remote notifications.
        messages: Vec<u8>,
        /// Device token from `PushKit`.
        calls: Vec<u8>,
    },
}

/// Does not show the tokens.
impl fmt::Debug for PhoneAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Android { .. } => "PhoneAddress::Android(..)",
            Self::Apple { .. } => "PhoneAddress::Apple(..)",
        })
    }
}

/// What a permission says. Only the gateway and the phone that made it know.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Grant {
    /// The phone to wake.
    pub address: PhoneAddress,
    /// Whether it may be woken for calls too, or only for messages.
    pub calls: bool,
    /// Names the permission when it is revoked.
    pub revocation: RevocationId,
    /// The first second at which it can no longer be used.
    pub expires: u64,
}

/// Lets its holder wake one phone, without saying which.
///
/// Whoever holds the bytes can use them, so they are as secret as a message to
/// the contact, and `Debug` does not show them.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "Vec<u8>", into = "Vec<u8>")]
pub struct Permission(Vec<u8>);

/// Why a permission was not made or not accepted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum PermissionError {
    /// The push address is longer than a permission can hold.
    #[error("push address is too long")]
    AddressTooLong,
    /// The bytes of the gateway's public key are not a key.
    #[error("the key of the gateway cannot be used")]
    BadGatewayKey,
    /// The bytes do not have the form of a permission of a known version.
    #[error("not a permission")]
    Malformed,
}

impl Permission {
    /// The length of every permission of this version.
    pub const LEN: usize = 1 + ENCAPPED_LEN + PADDED_LEN + TAG_LEN;

    /// Makes a permission for one contact, usable for [`VALIDITY`] seconds from
    /// `now`.
    ///
    /// Use one `revocation` for every permission given to the same contact: it
    /// then takes all of them back at once. Never use it for two contacts.
    ///
    /// # Errors
    ///
    /// Returns [`PermissionError::AddressTooLong`] if the address does not fit,
    /// or [`PermissionError::BadGatewayKey`] if `gateway` is not a key.
    ///
    /// # Panics
    ///
    /// Panics if the operating system cannot supply secure random bytes.
    pub fn seal(
        gateway: &PublicKey,
        address: PhoneAddress,
        calls: bool,
        revocation: &RevocationKey,
        now: u64,
    ) -> Result<Self, PermissionError> {
        Self::seal_grant(
            gateway,
            &Grant {
                address,
                calls,
                revocation: revocation.id(),
                expires: now.saturating_add(VALIDITY),
            },
        )
    }

    fn seal_grant(gateway: &PublicKey, grant: &Grant) -> Result<Self, PermissionError> {
        let mut plain = Zeroizing::new(vec![0; PADDED_LEN]);
        postcard::to_slice(grant, &mut plain).map_err(|_| PermissionError::AddressTooLong)?;
        let key = <Kem as hpke::Kem>::PublicKey::from_bytes(&gateway.0)
            .map_err(|_| PermissionError::BadGatewayKey)?;
        let (encapped, ciphertext) = hpke::single_shot_seal::<ChaCha20Poly1305, HkdfSha256, Kem>(
            &OpModeS::Base,
            &key,
            INFO,
            &plain,
            &[VERSION],
        )
        .map_err(|_| PermissionError::BadGatewayKey)?;
        let mut bytes = Vec::with_capacity(Self::LEN);
        bytes.push(VERSION);
        bytes.extend_from_slice(&encapped.to_bytes());
        bytes.extend_from_slice(&ciphertext);
        Ok(Self(bytes))
    }

    /// The bytes to give to the contact.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

/// Checks only the form. Nobody but the gateway can tell whether the permission
/// is genuine.
impl TryFrom<Vec<u8>> for Permission {
    type Error = PermissionError;

    fn try_from(bytes: Vec<u8>) -> Result<Self, Self::Error> {
        if bytes.len() == Self::LEN && bytes[0] == VERSION {
            Ok(Self(bytes))
        } else {
            Err(PermissionError::Malformed)
        }
    }
}

impl From<Permission> for Vec<u8> {
    fn from(permission: Permission) -> Self {
        permission.0
    }
}

impl fmt::Debug for Permission {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Permission(..)")
    }
}

/// The text is not a key of the expected length in unpadded URL-safe Base64.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("not a key of the push gateway")]
pub struct InvalidKey;

fn key_from_text<const N: usize>(text: &str) -> Result<Zeroizing<[u8; N]>, InvalidKey> {
    let bytes = BASE64_URL_SAFE_NO_PAD
        .decode(text)
        .map(Zeroizing::new)
        .map_err(|_| InvalidKey)?;
    let key = bytes.as_slice().try_into().map_err(|_| InvalidKey)?;
    Ok(Zeroizing::new(key))
}

/// Public key of the gateway, for which permissions are sealed. Part of the app.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct PublicKey([u8; PUBLIC_KEY_LEN]);

impl fmt::Display for PublicKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&BASE64_URL_SAFE_NO_PAD.encode(self.0))
    }
}

impl fmt::Debug for PublicKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PublicKey({self})")
    }
}

impl FromStr for PublicKey {
    type Err = InvalidKey;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        key_from_text(text).map(|key| Self(*key))
    }
}

/// Secret key of the gateway. Whoever has it can read the push addresses in all
/// permissions made for it. It does not appear in `Debug` output.
pub struct SecretKey(<Kem as hpke::Kem>::PrivateKey);

impl SecretKey {
    /// Creates a key from the system's secure random source.
    ///
    /// # Errors
    ///
    /// Returns [`RandomError`] if the system cannot supply random bytes.
    ///
    /// # Panics
    ///
    /// Never: any 32 bytes are the seed of a key.
    pub fn generate() -> Result<Self, RandomError> {
        Ok(Self::from_bytes(&*random_bytes()?).expect("32 bytes are a seed"))
    }

    fn from_bytes(bytes: &[u8; 32]) -> Result<Self, InvalidKey> {
        Deserializable::from_bytes(bytes)
            .map(Self)
            .map_err(|_| InvalidKey)
    }

    /// The key as text, for the file it is kept in.
    #[must_use]
    pub fn to_secret_text(&self) -> Zeroizing<String> {
        let bytes = Zeroizing::new(<[u8; 32]>::from(self.0.to_bytes()));
        Zeroizing::new(BASE64_URL_SAFE_NO_PAD.encode(*bytes))
    }

    /// The half that phones need.
    #[must_use]
    pub fn public(&self) -> PublicKey {
        PublicKey(Kem::sk_to_pk(&self.0).to_bytes().into())
    }

    /// Reads a permission. Returns `None` if it was not made for this key or was
    /// changed.
    ///
    /// A result says nothing about who made the permission, and neither its time
    /// nor its revocation has been checked.
    #[must_use]
    pub fn open(&self, permission: &Permission) -> Option<Grant> {
        let (&version, rest) = permission.0.split_first()?;
        let (encapped, ciphertext) = rest.split_at_checked(ENCAPPED_LEN)?;
        let encapped = <Kem as hpke::Kem>::EncappedKey::from_bytes(encapped).ok()?;
        let plain = hpke::single_shot_open::<ChaCha20Poly1305, HkdfSha256, Kem>(
            &OpModeR::Base,
            &self.0,
            &encapped,
            INFO,
            ciphertext,
            &[version],
        )
        .map(Zeroizing::new)
        .ok()?;
        let (grant, padding) = postcard::take_from_bytes(&plain).ok()?;
        padding.iter().all(|&byte| byte == 0).then_some(grant)
    }
}

impl fmt::Debug for SecretKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SecretKey(..)")
    }
}

/// Reads [`SecretKey::to_secret_text`].
impl FromStr for SecretKey {
    type Err = InvalidKey;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Self::from_bytes(&*key_from_text(text)?)
    }
}

/// Takes back every permission that was made with it.
///
/// The phone keeps one per contact and shows it to nobody but the gateway, and
/// only to revoke. The contact cannot find it out from a permission.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevocationKey(Zeroizing<[u8; 32]>);

impl RevocationKey {
    /// Creates a key from the system's secure random source.
    ///
    /// # Errors
    ///
    /// Returns [`RandomError`] if the system cannot supply random bytes.
    pub fn generate() -> Result<Self, RandomError> {
        random_bytes().map(Self)
    }

    /// The name of the permissions this key takes back.
    #[must_use]
    pub fn id(&self) -> RevocationId {
        let hash = blake3::Hasher::new_derive_key("connect push 2026-12-26 revocation id")
            .update(self.0.as_slice())
            .finalize();
        let mut id = [0; 16];
        id.copy_from_slice(&hash.as_bytes()[..16]);
        RevocationId(id)
    }
}

impl fmt::Debug for RevocationKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("RevocationKey(..)")
    }
}

/// Names the permissions made with one [`RevocationKey`]. Reveals neither the
/// key nor the phone or the contact.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct RevocationId(pub [u8; 16]);

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_800_000_000;

    fn android() -> PhoneAddress {
        PhoneAddress::Android {
            token: "synthetic:token".repeat(10),
        }
    }

    fn sealed(gateway: &SecretKey, address: PhoneAddress) -> Permission {
        let revocation = RevocationKey::generate().unwrap();
        Permission::seal(&gateway.public(), address, true, &revocation, NOW).unwrap()
    }

    /// What a quantum computer would have to break twice.
    #[test]
    fn a_permission_is_sealed_with_the_hybrid() {
        let gateway = SecretKey::generate().unwrap();
        let permission = sealed(&gateway, android());
        assert_eq!(permission.as_bytes()[0], 2);
        assert_eq!(permission.as_bytes().len(), 1 + 1120 + 1024 + 16);
        assert_eq!(gateway.public().to_string().len(), 1622);
        assert_eq!(gateway.to_secret_text().len(), 43);
    }

    #[test]
    fn only_the_right_gateway_reads_a_permission() {
        let gateway = SecretKey::generate().unwrap();
        let revocation = RevocationKey::generate().unwrap();
        let permission =
            Permission::seal(&gateway.public(), android(), false, &revocation, NOW).unwrap();
        assert_eq!(
            gateway.open(&permission),
            Some(Grant {
                address: android(),
                calls: false,
                revocation: revocation.id(),
                expires: NOW + VALIDITY,
            })
        );
        assert_eq!(SecretKey::generate().unwrap().open(&permission), None);
    }

    #[test]
    fn any_changed_part_spoils_a_permission() {
        let gateway = SecretKey::generate().unwrap();
        let permission = sealed(&gateway, android());
        // The key, the ciphertext and the authentication tag.
        for position in [1, ENCAPPED_LEN + 1, Permission::LEN - 1] {
            let mut bytes = permission.as_bytes().to_vec();
            bytes[position] ^= 1;
            assert_eq!(gateway.open(&Permission(bytes)), None);
        }
    }

    #[test]
    fn a_permission_shows_neither_the_token_nor_the_system() {
        let gateway = SecretKey::generate().unwrap();
        let first = sealed(&gateway, android());
        let second = sealed(
            &gateway,
            PhoneAddress::Apple {
                messages: vec![1; 32],
                calls: vec![2; 32],
            },
        );
        assert_eq!(first.as_bytes().len(), Permission::LEN);
        assert_eq!(second.as_bytes().len(), Permission::LEN);
        assert!(!first.as_bytes().windows(9).any(|part| part == b"synthetic"));
        assert!(!format!("{first:?} {:?}", android()).contains("synthetic"));
        // Two permissions for one phone have nothing in common.
        let again = sealed(&gateway, android());
        assert_ne!(first.as_bytes()[1..33], again.as_bytes()[1..33]);
    }

    #[test]
    fn a_too_long_address_is_refused() {
        let gateway = SecretKey::generate().unwrap();
        let revocation = RevocationKey::generate().unwrap();
        let address = PhoneAddress::Android {
            token: "x".repeat(PADDED_LEN),
        };
        assert_eq!(
            Permission::seal(&gateway.public(), address, true, &revocation, NOW),
            Err(PermissionError::AddressTooLong)
        );
    }

    #[test]
    fn bytes_that_are_no_key_are_refused() {
        let revocation = RevocationKey::generate().unwrap();
        // No coefficient of ML-KEM is as large as this.
        let damaged = PublicKey([0xFF; PUBLIC_KEY_LEN]);
        assert_eq!(
            Permission::seal(&damaged, android(), true, &revocation, NOW),
            Err(PermissionError::BadGatewayKey)
        );
    }

    #[test]
    fn keys_survive_as_text() {
        let gateway = SecretKey::generate().unwrap();
        let restored: SecretKey = gateway.to_secret_text().parse().unwrap();
        assert_eq!(restored.public(), gateway.public());
        assert_eq!(
            gateway.public().to_string().parse(),
            Ok::<_, InvalidKey>(gateway.public())
        );
        assert_eq!("too short".parse::<PublicKey>(), Err(InvalidKey));
        // A key of the first version.
        let old = BASE64_URL_SAFE_NO_PAD.encode([1; 32]);
        assert_eq!(old.parse::<PublicKey>(), Err(InvalidKey));
        assert_eq!(format!("{gateway:?}"), "SecretKey(..)");
    }
}
