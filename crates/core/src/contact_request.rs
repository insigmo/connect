//! Strangers who want to become contacts.
//!
//! Someone who holds an invite presents its secret together with their profile.
//! [`ContactRequests`] checks the secret and keeps the request until the user
//! decides, however long that takes. The peer repeats the same request later to
//! learn the outcome; repeating it does not use up the invite again.

use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::{
    DecodeError, envelope,
    identity::ProfileId,
    invite::{InviteBook, InviteRefusal, InviteSecret},
};

/// Longest name in a request, in bytes.
pub const MAX_NAME_LEN: usize = 128;

/// Requests that may wait for a decision at the same time.
pub const MAX_WAITING: usize = 128;

/// Waiting requests that may come from one invite, so that a permanent invite
/// that became public does not lock out the holders of other invites.
pub const MAX_WAITING_PER_INVITE: usize = 32;

/// Declined requests that are remembered. The oldest are dropped first.
pub const MAX_DECLINED: usize = 256;

/// Whether a name may be used in a request: 1 to [`MAX_NAME_LEN`] bytes, not
/// only spaces, no control characters.
#[must_use]
pub fn is_valid_name(name: &str) -> bool {
    name.len() <= MAX_NAME_LEN && !name.trim().is_empty() && !name.chars().any(char::is_control)
}

/// Where a request stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RequestState {
    /// The user has not decided yet.
    Waiting,
    /// The user accepted this person as a contact.
    Approved,
    /// The user turned this person away.
    Declined,
}

/// What to tell a peer whose request was not refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[must_use]
pub enum Admission {
    /// The user has not decided yet. The peer may ask again later.
    Waiting,
    /// The user approved the peer, who may now learn the device of this profile.
    Approved,
}

/// Why a request was refused.
///
/// Meant for this device's own interface and logs. The peer must learn only that
/// it was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum RequestRefusal {
    /// The invite is not good for a new request.
    #[error(transparent)]
    Invite(#[from] InviteRefusal),
    /// The user has already turned this request away.
    #[error("the user declined this request")]
    Declined,
    /// Too many requests are waiting for a decision. The invite was not used up.
    #[error("too many requests are waiting")]
    TooMany,
    /// The name is empty, too long or contains control characters.
    #[error("the name in the request is not acceptable")]
    InvalidName,
    /// The request came from the profile that issued the invite.
    #[error("the request came from this very profile")]
    OwnProfile,
}

/// One person's request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContactRequest {
    profile: ProfileId,
    name: String,
    secret: InviteSecret,
    received_at: u64,
    state: RequestState,
}

impl ContactRequest {
    /// Who is asking.
    #[must_use]
    pub fn profile(&self) -> ProfileId {
        self.profile
    }

    /// What the person calls themselves. Nothing confirms it: a stranger can use
    /// the name of someone the user knows.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The secret of the invite that was used, to show the user which one it was.
    #[must_use]
    pub fn secret(&self) -> &InviteSecret {
        &self.secret
    }

    /// When the request first arrived, in Unix seconds.
    #[must_use]
    pub fn received_at(&self) -> u64 {
        self.received_at
    }

    /// Where the request stands.
    #[must_use]
    pub fn state(&self) -> RequestState {
        self.state
    }
}

/// The issuer's invites and the requests that came in through them.
///
/// Both live in one object because they have to be stored together: a crash
/// between using up an invite and keeping its request would lock the person out.
///
/// Store [`to_bytes`](Self::to_bytes) durably after each change and before
/// answering the peer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContactRequests {
    invites: InviteBook,
    /// At most one per profile, oldest first.
    requests: Vec<ContactRequest>,
}

const REQUESTS_VERSION: u8 = 1;

impl ContactRequests {
    /// Starts with the invites in `invites` and no requests.
    #[must_use]
    pub fn new(invites: InviteBook) -> Self {
        Self {
            invites,
            requests: Vec::new(),
        }
    }

    /// The issuer's invites.
    #[must_use]
    pub fn invites(&self) -> &InviteBook {
        &self.invites
    }

    /// The issuer's invites, to register and revoke them.
    ///
    /// Revoking an invite stops new requests. Those already waiting stay until
    /// the user decides; see [`decline_all_from`](Self::decline_all_from).
    pub fn invites_mut(&mut self) -> &mut InviteBook {
        &mut self.invites
    }

    /// All remembered requests, oldest first.
    #[must_use]
    pub fn requests(&self) -> &[ContactRequest] {
        &self.requests
    }

    /// Handles a request by `profile`, which the caller has authenticated.
    ///
    /// The first request with a good secret starts waiting. The same person may
    /// repeat it with the same secret at any time and gets the current state,
    /// even after the invite was used up, expired or was revoked. The name and
    /// time of the first request are kept, so that the user approves what they
    /// saw.
    ///
    /// Another secret has to be good in its own right. It lets a declined person
    /// ask once more, which is what the user wants after giving them a new
    /// invite.
    ///
    /// # Errors
    ///
    /// Returns the reason as a [`RequestRefusal`].
    pub fn receive(
        &mut self,
        profile: ProfileId,
        name: &str,
        secret: &InviteSecret,
        now: u64,
    ) -> Result<Admission, RequestRefusal> {
        if profile == self.invites.issuer() {
            return Err(RequestRefusal::OwnProfile);
        }
        if !is_valid_name(name) {
            return Err(RequestRefusal::InvalidName);
        }
        let known = self.position(profile);
        if let Some(index) = known {
            let request = &mut self.requests[index];
            let is_repeated = request.secret == *secret;
            let admission = match request.state {
                RequestState::Declined if is_repeated => return Err(RequestRefusal::Declined),
                RequestState::Declined => None,
                RequestState::Waiting => Some(Admission::Waiting),
                RequestState::Approved => Some(Admission::Approved),
            };
            if let Some(admission) = admission {
                if !is_repeated {
                    self.invites.accept(secret, now)?;
                    request.secret = secret.clone();
                }
                return Ok(admission);
            }
        }

        // Checked first, so that a refusal does not use up the invite.
        if self.waiting().count() >= MAX_WAITING
            || self.waiting().filter(|r| r.secret == *secret).count() >= MAX_WAITING_PER_INVITE
        {
            return Err(RequestRefusal::TooMany);
        }
        self.invites.accept(secret, now)?;
        if let Some(index) = known {
            self.requests.remove(index);
        }
        self.requests.push(ContactRequest {
            profile,
            name: name.to_owned(),
            secret: secret.clone(),
            received_at: now,
            state: RequestState::Waiting,
        });
        Ok(Admission::Waiting)
    }

    /// Accepts a person as a contact. They learn it when they next ask. Returns
    /// `false` if there is no request by `profile`.
    pub fn approve(&mut self, profile: ProfileId) -> bool {
        self.decide(profile, RequestState::Approved)
    }

    /// Turns a person away. Returns `false` if there is no request by `profile`.
    ///
    /// Declining after an approval helps only as long as the person has not
    /// asked again: what they were told cannot be taken back.
    pub fn decline(&mut self, profile: ProfileId) -> bool {
        self.decide(profile, RequestState::Declined)
    }

    /// Declines every waiting request that used this invite and returns their
    /// number. For an invite that fell into the wrong hands; revoke it as well.
    pub fn decline_all_from(&mut self, secret: &InviteSecret) -> usize {
        let mut declined = 0;
        for request in &mut self.requests {
            if request.state == RequestState::Waiting && request.secret == *secret {
                request.state = RequestState::Declined;
                declined += 1;
            }
        }
        self.drop_old_declined();
        declined
    }

    /// Drops the request by `profile`, for example when the contact is deleted.
    /// With an invite that is still good they can ask again.
    pub fn forget(&mut self, profile: ProfileId) {
        self.requests.retain(|request| request.profile != profile);
    }

    /// Drops requests in any state that first arrived before `time`. A person
    /// whose request is dropped has to be invited again, unless their invite is
    /// still good.
    pub fn forget_before(&mut self, time: u64) {
        self.requests.retain(|request| request.received_at >= time);
    }

    /// Everything as bytes for storage. They contain live secrets and are not
    /// encrypted or authenticated.
    #[must_use]
    pub fn to_bytes(&self) -> Zeroizing<Vec<u8>> {
        let invites = self.invites.to_bytes();
        Zeroizing::new(envelope::to_bytes(&(
            REQUESTS_VERSION,
            invites.as_slice(),
            &self.requests,
        )))
    }

    /// Reads what [`to_bytes`](Self::to_bytes) wrote. There is no signature, so
    /// never use it on bytes from a peer.
    ///
    /// # Errors
    ///
    /// Returns [`DecodeError`] if the bytes are malformed or of an unsupported
    /// version.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, DecodeError> {
        let (&version, body) = bytes.split_first().ok_or(DecodeError::Malformed)?;
        if version != REQUESTS_VERSION {
            return Err(DecodeError::UnsupportedVersion(version));
        }
        let ((invites, requests), rest): ((&[u8], _), _) =
            postcard::take_from_bytes(body).map_err(|_| DecodeError::Malformed)?;
        if !rest.is_empty() {
            return Err(DecodeError::Malformed);
        }
        Ok(Self {
            invites: InviteBook::from_bytes(invites)?,
            requests,
        })
    }

    fn decide(&mut self, profile: ProfileId, state: RequestState) -> bool {
        let Some(index) = self.position(profile) else {
            return false;
        };
        self.requests[index].state = state;
        self.drop_old_declined();
        true
    }

    fn drop_old_declined(&mut self) {
        let is_declined = |request: &ContactRequest| request.state == RequestState::Declined;
        let declined = self.requests.iter().filter(|r| is_declined(r)).count();
        let mut excess = declined.saturating_sub(MAX_DECLINED);
        self.requests.retain(|request| {
            let drop = excess > 0 && is_declined(request);
            excess -= usize::from(drop);
            !drop
        });
    }

    fn position(&self, profile: ProfileId) -> Option<usize> {
        self.requests.iter().position(|r| r.profile == profile)
    }

    fn waiting(&self) -> impl Iterator<Item = &ContactRequest> {
        self.requests
            .iter()
            .filter(|request| request.state == RequestState::Waiting)
    }
}
