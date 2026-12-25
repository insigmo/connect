//! Shared wire format of everything signed by a profile key.
//!
//! Layout: one version byte, the postcard body, a 64-byte Ed25519 signature.
//! The signature covers the domain, a zero byte, the version byte and the body,
//! so a signature made for one kind of object never verifies for another.

use serde::{Serialize, de::DeserializeOwned};

use crate::identity::{ProfileId, ProfileKey};

const SIGNATURE_LEN: usize = 64;

/// Why bytes received from outside were not accepted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum DecodeError {
    /// The input is longer than this kind of object may be.
    #[error("input is larger than the allowed {max} bytes")]
    TooLarge {
        /// The limit that was exceeded.
        max: usize,
    },
    /// The input was made by an unknown, probably newer, format version.
    #[error("unsupported format version {0}")]
    UnsupportedVersion(u8),
    /// The input is truncated, has trailing bytes, is not in its one canonical
    /// form, or breaks a rule of its format.
    #[error("malformed input")]
    Malformed,
    /// The contents were not signed by the profile they name.
    #[error("signature does not match")]
    BadSignature,
}

/// A body that is signed by a profile named inside it.
pub(crate) trait SignedBody: Serialize + DeserializeOwned {
    /// Unique per kind of object. Must not contain a zero byte.
    const DOMAIN: &'static str;
    const VERSION: u8;
    /// Limit on the whole encoded object, in bytes.
    const MAX_LEN: usize;

    fn signer(&self) -> ProfileId;

    /// Checks rules that the field types do not express.
    fn is_well_formed(&self) -> bool {
        true
    }
}

/// A body whose signature is known to be valid. Made only by signing or by
/// successful decoding.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Signed<T> {
    body: T,
    signature: [u8; SIGNATURE_LEN],
}

impl<T: SignedBody> Signed<T> {
    /// Signs `body`. The caller guarantees that `key` belongs to its signer.
    pub(crate) fn sign(key: &ProfileKey, body: T) -> Self {
        debug_assert!(key.public() == body.signer() && body.is_well_formed());
        let signature = key.sign(&signed_message::<T>(&to_bytes(&body)));
        Self { body, signature }
    }

    pub(crate) fn body(&self) -> &T {
        &self.body
    }

    pub(crate) fn encode(&self) -> Vec<u8> {
        let mut bytes = vec![T::VERSION];
        bytes.extend(to_bytes(&self.body));
        bytes.extend(self.signature);
        bytes
    }

    pub(crate) fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        if bytes.len() > T::MAX_LEN {
            return Err(DecodeError::TooLarge { max: T::MAX_LEN });
        }
        let (&version, rest) = bytes.split_first().ok_or(DecodeError::Malformed)?;
        if version != T::VERSION {
            return Err(DecodeError::UnsupportedVersion(version));
        }
        let (body_bytes, &signature) = rest
            .split_last_chunk::<SIGNATURE_LEN>()
            .ok_or(DecodeError::Malformed)?;
        let body: T = postcard::from_bytes(body_bytes).map_err(|_| DecodeError::Malformed)?;
        // postcard ignores trailing bytes and tolerates padded integers.
        // Comparing with our own encoding rejects both.
        if to_bytes(&body) != body_bytes || !body.is_well_formed() {
            return Err(DecodeError::Malformed);
        }
        if !body
            .signer()
            .verify(&signed_message::<T>(body_bytes), &signature)
        {
            return Err(DecodeError::BadSignature);
        }
        Ok(Self { body, signature })
    }
}

fn signed_message<T: SignedBody>(body: &[u8]) -> Vec<u8> {
    [T::DOMAIN.as_bytes(), &[0, T::VERSION], body].concat()
}

/// Serialises one of this crate's own types.
pub(crate) fn to_bytes<T: Serialize>(value: &T) -> Vec<u8> {
    // Writing to a Vec cannot fail and none of our types use a serde feature
    // that postcard lacks, so no input can reach this panic.
    postcard::to_stdvec(value).expect("in-memory types always serialise")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;

    macro_rules! body_type {
        ($name:ident, $domain:literal) => {
            #[derive(Serialize, Deserialize)]
            struct $name(ProfileId);

            impl SignedBody for $name {
                const DOMAIN: &'static str = $domain;
                const VERSION: u8 = 1;
                const MAX_LEN: usize = 200;

                fn signer(&self) -> ProfileId {
                    self.0
                }
            }
        };
    }
    body_type!(First, "first");
    body_type!(Second, "second");

    #[test]
    fn signature_for_one_kind_of_object_is_useless_for_another() {
        let key = ProfileKey::from_secret_bytes(&[1; 32]);
        let bytes = Signed::sign(&key, First(key.public())).encode();
        assert!(Signed::<First>::decode(&bytes).is_ok());
        assert_eq!(
            Signed::<Second>::decode(&bytes).err(),
            Some(DecodeError::BadSignature)
        );
    }
}
