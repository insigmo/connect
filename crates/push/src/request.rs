//! What a device sends to the gateway over HTTPS and how it reads the reply.

use std::time::Duration;

use serde::{Deserialize, Serialize, de::DeserializeOwned};

use crate::{Permission, RevocationKey};

/// Path of the gateway for a [`WakeRequest`], sent with `POST`.
pub const WAKE_PATH: &str = "/v1/wake";

/// Path of the gateway for a [`RevokeRequest`], sent with `POST`.
pub const REVOKE_PATH: &str = "/v1/revoke";

/// The longest body the gateway reads, in bytes.
pub const MAX_REQUEST_LEN: usize = Permission::LEN + 16;

/// What the phone is woken for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum WakeKind {
    /// Something waits at the sender. The phone should fetch it.
    Message,
    /// Someone is calling now.
    Call,
}

/// Asks to wake a phone. Says nothing about who asks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WakeRequest {
    /// What for.
    pub kind: WakeKind,
    /// The permission that the phone gave to the sender.
    pub permission: Permission,
}

/// Takes back every permission made with a key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevokeRequest {
    /// The key that only the owner of the phone has.
    pub key: RevocationKey,
}

/// The body is not a request of this version of the protocol.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("malformed request")]
pub struct MalformedRequest;

fn encode<T: Serialize>(request: &T) -> Vec<u8> {
    // Writing to a Vec cannot fail and the requests use nothing that postcard
    // lacks.
    postcard::to_stdvec(request).expect("requests always serialise")
}

fn decode<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, MalformedRequest> {
    match postcard::take_from_bytes(bytes) {
        Ok((request, [])) => Ok(request),
        _ => Err(MalformedRequest),
    }
}

impl WakeRequest {
    /// The body to send.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        encode(self)
    }

    /// Reads a body.
    ///
    /// # Errors
    ///
    /// Returns [`MalformedRequest`] if the bytes are anything else.
    pub fn decode(bytes: &[u8]) -> Result<Self, MalformedRequest> {
        decode(bytes)
    }
}

impl RevokeRequest {
    /// The body to send.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        encode(self)
    }

    /// Reads a body.
    ///
    /// # Errors
    ///
    /// Returns [`MalformedRequest`] if the bytes are anything else.
    pub fn decode(bytes: &[u8]) -> Result<Self, MalformedRequest> {
        decode(bytes)
    }
}

/// How the gateway answers a well-formed request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reply {
    /// Google or Apple took the push, or the revocation is stored. A push that
    /// was taken may still not arrive.
    Done,
    /// This permission does not work and never will. The reason is not told: a
    /// contact need not know whether the owner took it back, the time ran out or
    /// the app is gone. Only the owner can give a new one.
    Refused,
    /// Too many requests, or a service is not available.
    TryLater {
        /// The least time to wait.
        after: Duration,
    },
}

impl Reply {
    /// Reads the status of a response and its `Retry-After` header.
    ///
    /// Returns `None` for anything that the gateway does not say about a
    /// well-formed request, for example the answer of a filter in between.
    #[must_use]
    pub fn from_http(status: u16, retry_after: Option<&str>) -> Option<Self> {
        match status {
            204 => Some(Self::Done),
            403 => Some(Self::Refused),
            429 | 503 => Some(Self::TryLater {
                after: Duration::from_secs(retry_after?.parse().ok()?),
            }),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{PhoneAddress, SecretKey};

    #[test]
    fn requests_survive_the_way_and_fit() {
        let key = RevocationKey::generate().unwrap();
        let address = PhoneAddress::Android {
            token: "token".into(),
        };
        let gateway = SecretKey::generate().unwrap();
        let permission = Permission::seal(&gateway.public(), address, true, &key, 0).unwrap();
        let wake = WakeRequest {
            kind: WakeKind::Call,
            permission,
        };
        let mut bytes = wake.encode();
        assert!(bytes.len() <= MAX_REQUEST_LEN);
        assert_eq!(WakeRequest::decode(&bytes), Ok(wake));
        bytes.push(0);
        assert_eq!(WakeRequest::decode(&bytes), Err(MalformedRequest));

        let revoke = RevokeRequest { key };
        assert_eq!(RevokeRequest::decode(&revoke.encode()), Ok(revoke));
    }

    #[test]
    fn a_permission_of_the_wrong_form_is_malformed() {
        for permission in [vec![], vec![1; 10], vec![2; Permission::LEN]] {
            let bytes = postcard::to_stdvec(&(WakeKind::Call, permission)).unwrap();
            assert_eq!(WakeRequest::decode(&bytes), Err(MalformedRequest));
        }
    }

    #[test]
    fn answers_of_others_are_not_taken_for_a_reply() {
        assert_eq!(Reply::from_http(204, None), Some(Reply::Done));
        assert_eq!(Reply::from_http(403, None), Some(Reply::Refused));
        let after = Duration::from_secs(7);
        assert_eq!(
            Reply::from_http(429, Some("7")),
            Some(Reply::TryLater { after })
        );
        assert_eq!(Reply::from_http(200, None), None);
        assert_eq!(Reply::from_http(503, None), None);
    }
}
