//! Who a person is and which device they are on.
//!
//! A [`ProfileKey`] identifies a person and moves with them to a new phone. A
//! [`NodeId`] identifies one device and never leaves it. A [`DeviceRecord`],
//! signed by the profile key, says which device the profile is on now.
//!
//! An [`InviteAddress`] is a second address, used only with strangers. An
//! [`InviteAddressProof`], also signed by the profile key, says whose it is. The
//! two addresses have different types, so that one is not given out in place of
//! the other.

use std::{cmp::Ordering, fmt};

use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::{
    DecodeError, RandomError,
    envelope::{Signed, SignedBody},
};

/// The bytes are not a usable Ed25519 public key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("not a valid Ed25519 public key")]
pub struct InvalidPublicKey;

macro_rules! public_key_type {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        #[serde(try_from = "[u8; 32]", into = "[u8; 32]")]
        pub struct $name([u8; 32]);

        impl $name {
            /// Accepts the 32 bytes of an Ed25519 public key.
            ///
            /// This shows that the key is usable, not that anyone holds its
            /// secret half.
            ///
            /// # Errors
            ///
            /// Returns [`InvalidPublicKey`] if the bytes are not a curve point
            /// or are one of the weak keys that match many signatures.
            pub fn from_bytes(bytes: [u8; 32]) -> Result<Self, InvalidPublicKey> {
                match VerifyingKey::from_bytes(&bytes) {
                    Ok(key) if !key.is_weak() => Ok(Self(bytes)),
                    _ => Err(InvalidPublicKey),
                }
            }

            /// The raw public key.
            #[must_use]
            pub fn as_bytes(&self) -> &[u8; 32] {
                &self.0
            }
        }

        impl TryFrom<[u8; 32]> for $name {
            type Error = InvalidPublicKey;

            fn try_from(bytes: [u8; 32]) -> Result<Self, Self::Error> {
                Self::from_bytes(bytes)
            }
        }

        impl From<$name> for [u8; 32] {
            fn from(key: $name) -> Self {
                key.0
            }
        }

        /// Lowercase hexadecimal.
        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                crate::write_hex(f, &self.0)
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, concat!(stringify!($name), "({})"), self)
            }
        }
    };
}

public_key_type! {
    /// Public half of a [`ProfileKey`]. This is what contacts remember.
    ProfileId
}

public_key_type! {
    /// Public key of one device, created at installation. The secret half is
    /// owned by the network layer and never passes through this crate.
    NodeId
}

public_key_type! {
    /// Public key at which a profile talks to strangers, before either side has
    /// approved the other. It has a key pair of its own and says nothing about
    /// the [`NodeId`] of the device behind it.
    InviteAddress
}

impl ProfileId {
    pub(crate) fn verify(&self, message: &[u8], signature: &[u8; 64]) -> bool {
        VerifyingKey::from_bytes(&self.0).is_ok_and(|key| {
            key.verify_strict(message, &Signature::from_bytes(signature))
                .is_ok()
        })
    }
}

/// The secret key that is a person's identity.
///
/// Anyone holding it can act as that person, and there is no way to revoke it.
/// It is wiped from memory when dropped and does not appear in `Debug` output.
/// It has no `Clone` or `Serialize`: use [`secret_bytes`](Self::secret_bytes)
/// for transfer and backup.
pub struct ProfileKey(SigningKey);

impl ProfileKey {
    /// Creates a new identity from the system's secure random source.
    ///
    /// # Errors
    ///
    /// Returns [`RandomError`] if the system cannot supply random bytes.
    pub fn generate() -> Result<Self, RandomError> {
        Ok(Self::from_secret_bytes(&*crate::random_bytes()?))
    }

    /// Restores an identity from [`secret_bytes`](Self::secret_bytes).
    ///
    /// Any 32 bytes are a valid key, so damaged bytes give a different
    /// identity, not an error. Compare [`public`](Self::public) with the
    /// expected profile after a transfer or restore.
    #[must_use]
    pub fn from_secret_bytes(bytes: &[u8; 32]) -> Self {
        Self(SigningKey::from_bytes(bytes))
    }

    /// The secret itself, for an encrypted transfer or backup. The returned
    /// buffer is wiped when dropped; copies made from it are not.
    #[must_use]
    pub fn secret_bytes(&self) -> Zeroizing<[u8; 32]> {
        Zeroizing::new(self.0.to_bytes())
    }

    /// The public half, safe to share.
    #[must_use]
    pub fn public(&self) -> ProfileId {
        ProfileId(self.0.verifying_key().to_bytes())
    }

    pub(crate) fn sign(&self, message: &[u8]) -> [u8; 64] {
        self.0.sign(message).to_bytes()
    }
}

impl fmt::Debug for ProfileKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProfileKey")
            .field("public", &self.public())
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct RecordBody {
    profile: ProfileId,
    node: NodeId,
    generation: u64,
    issued_at: u64,
}

impl SignedBody for RecordBody {
    const DOMAIN: &'static str = "connect/device-record";
    const VERSION: u8 = 1;
    const MAX_LEN: usize = 256;

    fn signer(&self) -> ProfileId {
        self.profile
    }
}

/// A profile's signed statement "I am on this device now".
///
/// A value of this type always carries a valid signature: it is made only by
/// signing or by [`decode`](Self::decode). It does not show that the named
/// device agreed, only that the profile key's holder named it.
#[derive(Clone, PartialEq, Eq)]
pub struct DeviceRecord(Signed<RecordBody>);

/// What to do with an incoming [`DeviceRecord`], given the one already known.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[must_use]
pub enum RecordDecision {
    /// Newer record of the same profile: store it instead of the known one.
    Replace,
    /// Same generation and same device: nothing to do.
    AlreadyKnown,
    /// Lower generation than the known one, for example a replay: ignore it.
    Outdated,
    /// Same generation but a different device. Two devices were given the
    /// profile independently, or the key was stolen. Keep the known record and
    /// tell the user: this crate cannot know which device is the right one.
    Conflict,
    /// The record belongs to another profile: ignore it.
    DifferentProfile,
}

/// Why the next record could not be issued.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SuccessorError {
    /// The key belongs to another profile than the record.
    #[error("the key does not belong to the profile of this record")]
    WrongKey,
    /// The generation is already the largest possible number.
    #[error("no generation numbers are left")]
    GenerationExhausted,
}

impl DeviceRecord {
    /// Signs a record. `issued_at` is informational and never decides which
    /// record wins; only `generation` does.
    #[must_use]
    pub fn issue(key: &ProfileKey, node: NodeId, generation: u64, issued_at: u64) -> Self {
        let body = RecordBody {
            profile: key.public(),
            node,
            generation,
            issued_at,
        };
        Self(Signed::sign(key, body))
    }

    /// Signs the record that follows this one, for a move to `node`.
    ///
    /// # Errors
    ///
    /// Returns [`SuccessorError`] if `key` is not this profile's key or the
    /// generation cannot grow any more.
    pub fn successor(
        &self,
        key: &ProfileKey,
        node: NodeId,
        issued_at: u64,
    ) -> Result<Self, SuccessorError> {
        if key.public() != self.profile() {
            return Err(SuccessorError::WrongKey);
        }
        let generation = self
            .generation()
            .checked_add(1)
            .ok_or(SuccessorError::GenerationExhausted)?;
        Ok(Self::issue(key, node, generation, issued_at))
    }

    /// Signs the record of a device on which the profile was restored from a backup.
    ///
    /// `generation` is the one that was current when the backup was made. The
    /// profile may have moved on since then without the backup knowing, so the next
    /// number could be taken already. The new generation is therefore at least the
    /// time in Unix seconds, which grows faster than anybody changes devices: the
    /// record is newer than those before the backup, after it, and of an earlier
    /// restoring. `backed_up_at` is the time of the backup and helps if this
    /// device's clock is behind it.
    ///
    /// If the clock is wrong by more than that, contacts may know a newer record.
    /// They say so, and the device locks.
    ///
    /// # Errors
    ///
    /// Returns [`SuccessorError::GenerationExhausted`] if the generation cannot
    /// grow any more.
    pub fn issue_after_restore(
        key: &ProfileKey,
        node: NodeId,
        generation: u64,
        backed_up_at: u64,
        now: u64,
    ) -> Result<Self, SuccessorError> {
        let next = generation
            .max(backed_up_at)
            .checked_add(1)
            .ok_or(SuccessorError::GenerationExhausted)?;
        Ok(Self::issue(key, node, next.max(now), now))
    }

    /// Bytes to send or store.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        self.0.encode()
    }

    /// Reads and verifies a record from untrusted bytes.
    ///
    /// Success means the named profile signed it at some time. It may be an old
    /// record: use [`evaluate`](Self::evaluate) before trusting it.
    ///
    /// # Errors
    ///
    /// Returns [`DecodeError`] for oversized, malformed or unsupported input
    /// and for a signature that does not match.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        Signed::decode(bytes).map(Self)
    }

    /// Decides whether `incoming` replaces `self`, the known record.
    ///
    /// Signatures need no check here because every `DeviceRecord` is verified.
    pub fn evaluate(&self, incoming: &Self) -> RecordDecision {
        if incoming.profile() != self.profile() {
            return RecordDecision::DifferentProfile;
        }
        match incoming.generation().cmp(&self.generation()) {
            Ordering::Greater => RecordDecision::Replace,
            Ordering::Less => RecordDecision::Outdated,
            Ordering::Equal if incoming.node() == self.node() => RecordDecision::AlreadyKnown,
            Ordering::Equal => RecordDecision::Conflict,
        }
    }

    /// The profile that signed the record.
    #[must_use]
    pub fn profile(&self) -> ProfileId {
        self.0.body().profile
    }

    /// The device the profile is on.
    #[must_use]
    pub fn node(&self) -> NodeId {
        self.0.body().node
    }

    /// The number that decides which record is newer.
    #[must_use]
    pub fn generation(&self) -> u64 {
        self.0.body().generation
    }

    /// When the signer claims to have issued the record, in Unix seconds.
    #[must_use]
    pub fn issued_at(&self) -> u64 {
        self.0.body().issued_at
    }
}

impl fmt::Debug for DeviceRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("DeviceRecord").field(self.0.body()).finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct InviteAddressBody {
    profile: ProfileId,
    address: InviteAddress,
}

impl SignedBody for InviteAddressBody {
    const DOMAIN: &'static str = "connect/invite-address";
    const VERSION: u8 = 1;
    const MAX_LEN: usize = 160;

    fn signer(&self) -> ProfileId {
        self.profile
    }
}

/// A profile's signed statement "this invite address is mine".
///
/// It is not a [`DeviceRecord`] and cannot be turned into one: it has no
/// generation, replaces nothing and does not name a device. A profile may sign
/// it for several addresses, and all of them stay valid.
///
/// A value of this type always carries a valid signature. Anyone who received
/// one can show it to others, so it proves something about a peer only if that
/// peer also proves to hold the key of [`address`](Self::address).
#[derive(Clone, PartialEq, Eq)]
pub struct InviteAddressProof(Signed<InviteAddressBody>);

impl InviteAddressProof {
    /// Signs the statement.
    #[must_use]
    pub fn issue(key: &ProfileKey, address: InviteAddress) -> Self {
        let body = InviteAddressBody {
            profile: key.public(),
            address,
        };
        Self(Signed::sign(key, body))
    }

    /// Bytes to send or store.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        self.0.encode()
    }

    /// Reads and verifies a statement from untrusted bytes.
    ///
    /// # Errors
    ///
    /// Returns [`DecodeError`] for oversized, malformed or unsupported input
    /// and for a signature that does not match.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        Signed::decode(bytes).map(Self)
    }

    /// The profile that signed the statement.
    #[must_use]
    pub fn profile(&self) -> ProfileId {
        self.0.body().profile
    }

    /// The address that belongs to the profile.
    #[must_use]
    pub fn address(&self) -> InviteAddress {
        self.0.body().address
    }
}

impl fmt::Debug for InviteAddressProof {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("InviteAddressProof")
            .field(self.0.body())
            .finish()
    }
}
