//! Contact invites carried by QR code, link or NFC.
//!
//! An [`Invite`] is a bearer token: whoever reads the link can present its
//! secret. The signature shows who issued it, not who may use it. The issuer
//! keeps an [`InviteBook`] and decides there whether a secret is still good.
//!
//! An invite may be read by anyone, so it names the issuer's [`InviteAddress`]
//! and never a device or an IP address.

use std::fmt;

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use subtle::ConstantTimeEq;
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

use crate::{
    DecodeError, RandomError, envelope,
    envelope::{Signed, SignedBody},
    identity::{InviteAddress, ProfileId, ProfileKey},
};

/// How long a one-time invite lives: 24 hours, in seconds.
pub const ONE_TIME_LIFETIME_SECS: u64 = 24 * 60 * 60;

/// Longest relay hint, in bytes.
pub const MAX_RELAY_HINT_LEN: usize = 255;

/// Longest invite text or link that [`Invite::parse`] looks at, in bytes.
pub const MAX_INVITE_TEXT_LEN: usize = 640;

const LINK_PREFIX: &str = "connect://invite/";

/// The random 128-bit secret of an invite.
///
/// `==` takes the same time wherever the values differ, and `Debug` does not
/// show the value. It is wiped from memory when dropped.
#[derive(Clone, Zeroize, ZeroizeOnDrop, Serialize, Deserialize)]
pub struct InviteSecret([u8; 16]);

impl InviteSecret {
    /// Wraps a secret received from a peer.
    #[must_use]
    pub fn from_bytes(bytes: [u8; 16]) -> Self {
        Self(bytes)
    }

    /// The raw secret, for presenting it to the issuer over an encrypted
    /// connection.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8; 16] {
        &self.0
    }
}

impl PartialEq for InviteSecret {
    fn eq(&self, other: &Self) -> bool {
        self.0.ct_eq(&other.0).into()
    }
}

impl Eq for InviteSecret {}

impl fmt::Debug for InviteSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("InviteSecret(..)")
    }
}

/// How often an invite can be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum InviteKind {
    /// Accepted once, within 24 hours of being issued.
    OneTime,
    /// Accepted any number of times until revoked or expired.
    Permanent,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct InviteBody {
    issuer: ProfileId,
    address: InviteAddress,
    relay_hint: Option<String>,
    secret: InviteSecret,
    kind: InviteKind,
    expires_at: Option<u64>,
}

impl SignedBody for InviteBody {
    const DOMAIN: &'static str = "connect/invite";
    // Version 1 named the device instead of the invite address.
    const VERSION: u8 = 2;
    const MAX_LEN: usize = 465;

    fn signer(&self) -> ProfileId {
        self.issuer
    }

    fn is_well_formed(&self) -> bool {
        self.relay_hint.as_deref().is_none_or(hint_is_valid)
            && (self.kind == InviteKind::Permanent || self.expires_at.is_some())
    }
}

fn hint_is_valid(hint: &str) -> bool {
    !hint.is_empty() && hint.len() <= MAX_RELAY_HINT_LEN && !hint.chars().any(char::is_control)
}

/// Why an invite could not be created.
#[derive(Debug, thiserror::Error)]
pub enum CreateInviteError {
    /// The hint is empty, too long or contains control characters.
    #[error("relay hint must be 1 to {MAX_RELAY_HINT_LEN} bytes without control characters")]
    InvalidRelayHint,
    /// No secure random bytes were available.
    #[error(transparent)]
    Random(#[from] RandomError),
}

/// Everything a new contact needs to reach the issuer and be let in.
///
/// The signature of a value of this type is always valid, so the issuer did name
/// this address. The address and hint are what the issuer used at the time and
/// may be out of date.
#[derive(Clone, PartialEq, Eq)]
pub struct Invite(Signed<InviteBody>);

impl Invite {
    /// Creates an invite for a single use, valid for
    /// [`ONE_TIME_LIFETIME_SECS`] from `now`. It is refused unless registered
    /// in the issuer's [`InviteBook`].
    ///
    /// # Errors
    ///
    /// Returns [`CreateInviteError`] for an unusable hint or a failed random
    /// source.
    pub fn one_time(
        key: &ProfileKey,
        address: InviteAddress,
        relay_hint: Option<String>,
        now: u64,
    ) -> Result<Self, CreateInviteError> {
        let expires_at = Some(now.saturating_add(ONE_TIME_LIFETIME_SECS));
        Self::create(key, address, relay_hint, InviteKind::OneTime, expires_at)
    }

    /// Creates an invite for repeated use, valid until revoked and, if
    /// `expires_at` is given, only before that time. It is refused unless
    /// registered in the issuer's [`InviteBook`].
    ///
    /// # Errors
    ///
    /// Returns [`CreateInviteError`] for an unusable hint or a failed random
    /// source.
    pub fn permanent(
        key: &ProfileKey,
        address: InviteAddress,
        relay_hint: Option<String>,
        expires_at: Option<u64>,
    ) -> Result<Self, CreateInviteError> {
        Self::create(key, address, relay_hint, InviteKind::Permanent, expires_at)
    }

    fn create(
        key: &ProfileKey,
        address: InviteAddress,
        relay_hint: Option<String>,
        kind: InviteKind,
        expires_at: Option<u64>,
    ) -> Result<Self, CreateInviteError> {
        if !relay_hint.as_deref().is_none_or(hint_is_valid) {
            return Err(CreateInviteError::InvalidRelayHint);
        }
        let body = InviteBody {
            issuer: key.public(),
            address,
            relay_hint,
            secret: InviteSecret(*crate::random_bytes()?),
            kind,
            expires_at,
        };
        Ok(Self(Signed::sign(key, body)))
    }

    /// The invite as URL-safe text. It contains the secret.
    #[must_use]
    pub fn to_text(&self) -> String {
        URL_SAFE_NO_PAD.encode(Zeroizing::new(self.0.encode()))
    }

    /// The invite as a `connect://` link. It contains the secret.
    #[must_use]
    pub fn to_link(&self) -> String {
        format!("{LINK_PREFIX}{}", self.to_text())
    }

    /// Reads and verifies untrusted text made by [`to_text`](Self::to_text) or
    /// [`to_link`](Self::to_link). The link's `connect://invite/` part may be in
    /// any letter case; nothing else, including spaces around the text, is
    /// forgiven.
    ///
    /// An expired invite still decodes: see [`is_expired`](Self::is_expired).
    ///
    /// # Errors
    ///
    /// Returns [`DecodeError`] for text that is too long, malformed, of an
    /// unsupported version or wrongly signed.
    pub fn parse(text: &str) -> Result<Self, DecodeError> {
        if text.len() > MAX_INVITE_TEXT_LEN {
            return Err(DecodeError::TooLarge {
                max: MAX_INVITE_TEXT_LEN,
            });
        }
        let payload = match text.split_at_checked(LINK_PREFIX.len()) {
            Some((prefix, rest)) if prefix.eq_ignore_ascii_case(LINK_PREFIX) => rest,
            _ => text,
        };
        let bytes = URL_SAFE_NO_PAD
            .decode(payload)
            .map(Zeroizing::new)
            .map_err(|_| DecodeError::Malformed)?;
        Signed::decode(&bytes).map(Self)
    }

    /// Whether the invite is past its time. It is valid strictly before
    /// [`expires_at`](Self::expires_at) and expired from that second on.
    #[must_use]
    pub fn is_expired(&self, now: u64) -> bool {
        self.expires_at().is_some_and(|end| now >= end)
    }

    /// The profile that issued and signed the invite.
    #[must_use]
    pub fn issuer(&self) -> ProfileId {
        self.0.body().issuer
    }

    /// Where the issuer receives strangers.
    #[must_use]
    pub fn address(&self) -> InviteAddress {
        self.0.body().address
    }

    /// The relay at which the issuer can be reached. Free text chosen by the
    /// issuer: whoever runs that relay sees the IP address of everyone who
    /// connects to it, so use it only if it is trusted for another reason.
    #[must_use]
    pub fn relay_hint(&self) -> Option<&str> {
        self.0.body().relay_hint.as_deref()
    }

    /// The secret to present to the issuer.
    #[must_use]
    pub fn secret(&self) -> &InviteSecret {
        &self.0.body().secret
    }

    /// Whether it can be used once or repeatedly.
    #[must_use]
    pub fn kind(&self) -> InviteKind {
        self.0.body().kind
    }

    /// First Unix second at which the invite is no longer valid. Always present
    /// for one-time invites.
    #[must_use]
    pub fn expires_at(&self) -> Option<u64> {
        self.0.body().expires_at
    }
}

impl fmt::Debug for Invite {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Invite").field(self.0.body()).finish()
    }
}

/// Why a presented secret was refused.
///
/// Meant for the issuer's own interface and logs. Telling the peer more than
/// "refused" reveals whether a guessed secret ever existed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum InviteRefusal {
    /// No registered invite has this secret.
    #[error("no such invite")]
    Unknown,
    /// The invite was revoked by the issuer.
    #[error("invite was revoked")]
    Revoked,
    /// The one-time invite was already accepted once.
    #[error("one-time invite was already used")]
    AlreadyUsed,
    /// The invite's time is over.
    #[error("invite has expired")]
    Expired,
}

/// Why an invite was not registered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum RegisterError {
    /// The invite was issued by another profile.
    #[error("invite was issued by another profile")]
    WrongIssuer,
    /// The invite is already in the book. Its state was not changed.
    #[error("invite is already registered")]
    AlreadyRegistered,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum InviteState {
    Active,
    Used,
    Revoked,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct BookEntry {
    invite: Invite,
    state: InviteState,
}

/// An entry of the book in storage. The invite is encoded like its link.
type EncodedEntry<'a> = (&'a [u8], InviteState);

/// The issuer's list of invites and what happened to them.
///
/// The book lives in memory. Store [`to_bytes`](Self::to_bytes) durably after
/// each change and before acting on an acceptance: restoring an older copy
/// makes a used or revoked invite work again. Losing the book is safe, because
/// unknown secrets are refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InviteBook {
    issuer: ProfileId,
    entries: Vec<BookEntry>,
}

// Version 1 did not store the address of an invite, version 2 not its link.
const BOOK_VERSION: u8 = 3;

impl InviteBook {
    /// An empty book for invites issued by `issuer`.
    #[must_use]
    pub fn new(issuer: ProfileId) -> Self {
        Self {
            issuer,
            entries: Vec::new(),
        }
    }

    /// The profile whose invites are in the book.
    #[must_use]
    pub fn issuer(&self) -> ProfileId {
        self.issuer
    }

    /// Makes an invite acceptable.
    ///
    /// # Errors
    ///
    /// Returns [`RegisterError`] if another profile issued the invite or it is
    /// already registered.
    pub fn register(&mut self, invite: &Invite) -> Result<(), RegisterError> {
        if invite.issuer() != self.issuer {
            return Err(RegisterError::WrongIssuer);
        }
        if self.find(invite.secret()).is_some() {
            return Err(RegisterError::AlreadyRegistered);
        }
        self.entries.push(BookEntry {
            invite: invite.clone(),
            state: InviteState::Active,
        });
        Ok(())
    }

    /// The invites that would be accepted now, in the order they were
    /// registered, for example to show their links again.
    pub fn active(&self, now: u64) -> impl Iterator<Item = &Invite> {
        self.entries
            .iter()
            .filter(move |entry| {
                entry.state == InviteState::Active && !entry.invite.is_expired(now)
            })
            .map(|entry| &entry.invite)
    }

    /// Accepts or refuses a secret presented by a peer. Accepting a one-time
    /// invite uses it up, even if the peer then disconnects.
    ///
    /// Acceptance only means the peer knew the secret. The new person still
    /// needs the user's approval. Attempts are not rate limited here.
    ///
    /// # Errors
    ///
    /// Returns the reason as an [`InviteRefusal`]. An invite that was revoked
    /// or used is reported as such even if it has also expired.
    pub fn accept(
        &mut self,
        presented: &InviteSecret,
        now: u64,
    ) -> Result<InviteKind, InviteRefusal> {
        let index = self.find(presented).ok_or(InviteRefusal::Unknown)?;
        let entry = &mut self.entries[index];
        match entry.state {
            InviteState::Revoked => Err(InviteRefusal::Revoked),
            InviteState::Used => Err(InviteRefusal::AlreadyUsed),
            InviteState::Active if entry.invite.is_expired(now) => Err(InviteRefusal::Expired),
            InviteState::Active => {
                let kind = entry.invite.kind();
                if kind == InviteKind::OneTime {
                    entry.state = InviteState::Used;
                }
                Ok(kind)
            }
        }
    }

    /// Stops an invite from being accepted again. Contacts already made through
    /// it are not affected. Returns `false` if the invite is not in the book.
    pub fn revoke(&mut self, secret: &InviteSecret) -> bool {
        let Some(index) = self.find(secret) else {
            return false;
        };
        let entry = &mut self.entries[index];
        if entry.state == InviteState::Active {
            entry.state = InviteState::Revoked;
        }
        true
    }

    /// Revokes every invite that names another address than `current`, and
    /// returns how many were still active. Call it after the invite address has
    /// changed: nobody can reach the issuer with those invites any more.
    pub fn revoke_other_addresses(&mut self, current: InviteAddress) -> usize {
        let mut revoked = 0;
        for entry in &mut self.entries {
            if entry.invite.address() != current && entry.state == InviteState::Active {
                entry.state = InviteState::Revoked;
                revoked += 1;
            }
        }
        revoked
    }

    /// Drops invites that are past their time, so the book does not grow
    /// forever. They are then refused as [`InviteRefusal::Unknown`].
    pub fn forget_expired(&mut self, now: u64) {
        self.entries.retain(|entry| !entry.invite.is_expired(now));
    }

    /// The book as bytes for storage. They contain live secrets and are not
    /// encrypted or authenticated.
    #[must_use]
    pub fn to_bytes(&self) -> Zeroizing<Vec<u8>> {
        let invites: Vec<_> = self
            .entries
            .iter()
            .map(|entry| (Zeroizing::new(entry.invite.0.encode()), entry.state))
            .collect();
        let entries: Vec<EncodedEntry> = invites
            .iter()
            .map(|(invite, state)| (invite.as_slice(), *state))
            .collect();
        Zeroizing::new(envelope::to_bytes(&(BOOK_VERSION, self.issuer, entries)))
    }

    /// Reads a book from this device's own storage. There is no signature, so
    /// never use it on bytes from a peer.
    ///
    /// # Errors
    ///
    /// Returns [`DecodeError`] if the bytes are malformed or of an unsupported
    /// version.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, DecodeError> {
        let (&version, body) = bytes.split_first().ok_or(DecodeError::Malformed)?;
        if version != BOOK_VERSION {
            return Err(DecodeError::UnsupportedVersion(version));
        }
        let ((issuer, entries), rest) =
            postcard::take_from_bytes::<(ProfileId, Vec<EncodedEntry>)>(body)
                .map_err(|_| DecodeError::Malformed)?;
        if !rest.is_empty() {
            return Err(DecodeError::Malformed);
        }
        let entries = entries
            .into_iter()
            .map(|(invite, state)| {
                let invite = Signed::decode(invite).map(Invite)?;
                if invite.issuer() == issuer {
                    Ok(BookEntry { invite, state })
                } else {
                    Err(DecodeError::Malformed)
                }
            })
            .collect::<Result<_, _>>()?;
        Ok(Self { issuer, entries })
    }

    /// Compares with every entry, without stopping at a match.
    fn find(&self, secret: &InviteSecret) -> Option<usize> {
        let mut found = None;
        for (index, entry) in self.entries.iter().enumerate() {
            if entry.invite.secret() == secret {
                found = Some(index);
            }
        }
        found
    }
}
