//! A second key of a profile, one that a quantum computer cannot break.
//!
//! A person is an Ed25519 key, and a large enough quantum computer could find
//! its secret half from the public one. So every profile also has an ML-DSA-65
//! key (FIPS 204). It does not replace the first one: whoever wants to pass for
//! a person has to break both.
//!
//! Its seed is a hash of the profile secret, so a backup and a move carry it
//! without storing anything more. A quantum computer does not get from the
//! Ed25519 public key to the secret: it finds the number that signs, which is
//! itself a hash of the secret, and no hash is run backwards that way.
//!
//! A contact remembers a [`QuantumId`], a hash of the public key. The key and
//! the signature travel in a [`QuantumProof`], which is made for one connection
//! and one end of it.

use std::fmt;

use ml_dsa::{
    EncodedSignature, EncodedVerifyingKey, Keypair, MlDsa65, Signature, Signer, SigningKey,
    Verifier, VerifyingKey,
};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::identity::{ProfileId, ProfileKey};

const SEED_CONTEXT: &str = "connect 2027-01-01 ml-dsa-65 profile key";
const PROOF_DOMAIN: &[u8] = b"connect/quantum-proof/1";
const NUMBER_CONTEXT: &str = "connect 2027-01-01 safety number";

/// Which end of a connection made a proof. It is part of what is signed, so
/// that nobody can be answered with their own proof.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    /// The side that dialled.
    Dialer,
    /// The side that was dialled.
    Listener,
}

impl End {
    /// The end on the other side of the same connection.
    #[must_use]
    pub fn other(self) -> Self {
        match self {
            Self::Dialer => Self::Listener,
            Self::Listener => Self::Dialer,
        }
    }

    fn byte(self) -> u8 {
        match self {
            Self::Dialer => 1,
            Self::Listener => 2,
        }
    }
}

/// A hash of a profile's ML-DSA public key: what a contact remembers.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct QuantumId([u8; 32]);

impl QuantumId {
    /// Restores an id from [`as_bytes`](Self::as_bytes).
    #[must_use]
    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    /// The hash itself.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    fn of(key: &[u8]) -> Self {
        Self(*blake3::hash(key).as_bytes())
    }
}

impl fmt::Debug for QuantumId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("QuantumId(")?;
        crate::write_hex(f, &self.0)?;
        f.write_str(")")
    }
}

/// A number that two people compare, aloud or by eye, to be sure that nobody
/// sits between them: twelve groups of five digits. Both see the same one. It is
/// made of both keys of both, so a quantum computer does not forge it either.
#[must_use]
pub fn safety_number(one: (ProfileId, QuantumId), other: (ProfileId, QuantumId)) -> String {
    let mut both = [one, other];
    both.sort_by_key(|&(profile, _)| profile);
    let mut hasher = blake3::Hasher::new_derive_key(NUMBER_CONTEXT);
    for (profile, quantum) in both {
        hasher.update(profile.as_bytes());
        hasher.update(quantum.as_bytes());
    }
    let mut bytes = [0; 60];
    hasher.finalize_xof().fill(&mut bytes);
    let group = |chunk: &[u8]| {
        let number = chunk
            .iter()
            .fold(0_u64, |number, &byte| number << 8 | u64::from(byte));
        format!("{:05}", number % 100_000)
    };
    bytes
        .chunks_exact(5)
        .map(group)
        .collect::<Vec<_>>()
        .join(" ")
}

/// The secret ML-DSA key of a profile. It is wiped from memory when dropped.
pub struct QuantumKey(Box<SigningKey<MlDsa65>>);

impl ProfileKey {
    /// The second key of this profile. Making it takes a moment, so a caller
    /// that proves itself often keeps it.
    #[must_use]
    pub fn quantum(&self) -> QuantumKey {
        let seed = Zeroizing::new(blake3::derive_key(SEED_CONTEXT, &*self.secret_bytes()));
        QuantumKey(Box::new(SigningKey::from_seed(&(*seed).into())))
    }
}

impl QuantumKey {
    /// What contacts remember of this key.
    #[must_use]
    pub fn id(&self) -> QuantumId {
        QuantumId::of(&self.0.verifying_key().encode())
    }

    /// Signs that `profile` holds this key, for one end of one connection.
    ///
    /// `binding` is a secret that only the two ends of the connection share, so
    /// that the proof is worth nothing anywhere else.
    #[must_use]
    pub fn prove(&self, profile: ProfileId, end: End, binding: &[u8; 32]) -> QuantumProof {
        let signature: Signature<MlDsa65> = self.0.sign(&message(profile, end, binding));
        QuantumProof {
            key: self.0.verifying_key().encode().to_vec(),
            signature: signature.encode().to_vec(),
        }
    }
}

impl fmt::Debug for QuantumKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("QuantumKey").finish_non_exhaustive()
    }
}

/// A public ML-DSA key and its signature for one end of one connection.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuantumProof {
    key: Vec<u8>,
    signature: Vec<u8>,
}

impl QuantumProof {
    /// Checks the proof against what the checker knows of the connection, and
    /// returns the id of the key that signed it.
    ///
    /// The id says which key it was, not whose: compare it with the one
    /// remembered for the profile.
    #[must_use]
    pub fn verify(&self, profile: ProfileId, end: End, binding: &[u8; 32]) -> Option<QuantumId> {
        let encoded = EncodedVerifyingKey::<MlDsa65>::try_from(self.key.as_slice()).ok()?;
        let signature = EncodedSignature::<MlDsa65>::try_from(self.signature.as_slice()).ok()?;
        let signature = Signature::<MlDsa65>::decode(&signature)?;
        VerifyingKey::<MlDsa65>::decode(&encoded)
            .verify(&message(profile, end, binding), &signature)
            .ok()?;
        Some(QuantumId::of(&self.key))
    }
}

impl fmt::Debug for QuantumProof {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("QuantumProof").finish_non_exhaustive()
    }
}

fn message(profile: ProfileId, end: End, binding: &[u8; 32]) -> Vec<u8> {
    [PROOF_DOMAIN, &[end.byte()], profile.as_bytes(), binding].concat()
}

#[cfg(test)]
mod tests {
    use super::*;

    const BINDING: [u8; 32] = [7; 32];

    fn key() -> ProfileKey {
        ProfileKey::from_secret_bytes(&[1; 32])
    }

    #[test]
    fn the_second_key_follows_from_the_profile_secret() {
        let restored = ProfileKey::from_secret_bytes(&key().secret_bytes());
        assert_eq!(restored.quantum().id(), key().quantum().id());
        assert_ne!(
            ProfileKey::from_secret_bytes(&[2; 32]).quantum().id(),
            key().quantum().id()
        );
    }

    /// Contacts remember the id, so the way it is derived must never change.
    #[test]
    fn the_id_of_a_profile_never_changes() {
        let id = key().quantum().id();
        let text = id.as_bytes().map(|byte| format!("{byte:02x}")).concat();
        assert_eq!(
            text,
            "af98bf17da253d0ea42268c6d3e86453054c530f8a74d0654dc7ea90951c85f7"
        );
    }

    #[test]
    fn a_proof_is_good_for_one_profile_end_and_connection() {
        let profile = key().public();
        let quantum = key().quantum();
        let proof = quantum.prove(profile, End::Dialer, &BINDING);

        assert_eq!(
            proof.verify(profile, End::Dialer, &BINDING),
            Some(quantum.id())
        );
        assert_eq!(proof.verify(profile, End::Listener, &BINDING), None);
        assert_eq!(proof.verify(profile, End::Dialer, &[8; 32]), None);
        let other = ProfileKey::from_secret_bytes(&[2; 32]).public();
        assert_eq!(proof.verify(other, End::Dialer, &BINDING), None);
    }

    /// People write it down and compare it later, so it must never change.
    #[test]
    fn two_people_see_one_safety_number() {
        let one = (key().public(), QuantumId::from_bytes([3; 32]));
        let other = ProfileKey::from_secret_bytes(&[2; 32]).public();
        let other = (other, QuantumId::from_bytes([4; 32]));
        let number = safety_number(one, other);

        assert_eq!(number, safety_number(other, one));
        assert_eq!(
            number,
            "16551 05562 60839 61230 61993 26130 68999 48868 00003 06379 72418 84082"
        );
        let another = (other.0, QuantumId::from_bytes([5; 32]));
        assert_ne!(number, safety_number(one, another));
    }

    #[test]
    fn a_damaged_proof_is_not_accepted() {
        let profile = key().public();
        let proof = key().quantum().prove(profile, End::Dialer, &BINDING);

        let mut signature = proof.clone();
        signature.signature[100] ^= 1;
        let mut public = proof.clone();
        public.key[100] ^= 1;
        let mut short = proof.clone();
        short.signature.pop();
        let empty = QuantumProof {
            key: Vec::new(),
            signature: Vec::new(),
        };

        for damaged in [signature, public, short, empty] {
            assert_eq!(damaged.verify(profile, End::Dialer, &BINDING), None);
        }
    }
}
