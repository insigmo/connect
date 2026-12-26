//! Signed chains of entries, of which the history of a group consists.
//!
//! Each author numbers their own entries from zero and names the hash of their
//! previous one. Members can therefore see gaps, fetch missing entries from
//! anyone, and prove that an author signed two versions of one entry.
//!
//! # Chains
//!
//! An author has more than one chain, see [`ChainId`]:
//!
//! - One for the changes of the group itself, which every member may read from the
//!   beginning, and one for messages, which a new member reads only from the moment
//!   of joining.
//! - New ones for every period of membership, so that nothing written after a removal
//!   can be passed off as written after a return.
//! - New ones for every device. A device that was restored from an old backup does
//!   not know the last entries of the profile. In the old chain it would use their
//!   numbers again, which looks like a forgery. In a new one it cannot.
//!
//! There is no order between different authors, and an author who stops sending
//! cannot be told apart from one whose latest entries have not arrived.
//!
//! # Content
//!
//! What is signed is the hash of the content, not the content itself. So a deleted
//! message can lose its content everywhere, and the chain can still be checked. The
//! content should hold something random, or its hash would confirm a guess.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::{
    DecodeError, RandomError, envelope,
    envelope::{Signed, SignedBody},
    identity::{ProfileId, ProfileKey},
};

/// Largest content of one entry, in bytes. Files travel separately, by hash.
pub const MAX_PAYLOAD_LEN: usize = 100 * 1024;

/// Longest [encoded](GroupEntry::encode) entry without its content, in bytes.
pub const MAX_ENTRY_LEN: usize = 320;

/// Largest generation and number of an entry. Databases count with signed numbers.
const MAX_NUMBER: u64 = i64::MAX.unsigned_abs();

macro_rules! hash_type {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        pub struct $name([u8; 32]);

        impl $name {
            /// Wraps existing bytes.
            #[must_use]
            pub fn from_bytes(bytes: [u8; 32]) -> Self {
                Self(bytes)
            }

            /// The raw bytes.
            #[must_use]
            pub fn as_bytes(&self) -> &[u8; 32] {
                &self.0
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(concat!(stringify!($name), "("))?;
                crate::write_hex(f, &self.0)?;
                f.write_str(")")
            }
        }
    };
}

hash_type! {
    /// Identifier of a group. It is derived from who created it, so nobody else can
    /// claim that. Knowing it gives no rights.
    GroupId
}

hash_type! {
    /// Hash of everything an author signed in one entry. The signature itself is
    /// not included, so signing the same entry twice gives the same hash. It also
    /// names a message.
    EntryHash
}

/// What makes the groups of one creator different.
pub type GroupNonce = [u8; 16];

impl GroupId {
    /// The identifier of the group that `creator` made with `nonce`.
    #[must_use]
    pub fn of(creator: &ProfileId, nonce: &GroupNonce) -> Self {
        let mut hasher = blake3::Hasher::new_derive_key("connect group id v1");
        hasher.update(creator.as_bytes());
        hasher.update(nonce);
        Self(*hasher.finalize().as_bytes())
    }

    /// Picks the nonce for a new group.
    ///
    /// # Errors
    ///
    /// Returns [`RandomError`] if the system cannot supply random bytes.
    pub fn new_nonce() -> Result<GroupNonce, RandomError> {
        Ok(*crate::random_bytes()?)
    }
}

/// What the entries of a chain are about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum ChainKind {
    /// Changes of the group: [`Operation`](crate::group_state::Operation)s.
    Control,
    /// Messages and what is done to them.
    Messages,
}

/// Names one chain within a group.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ChainId {
    /// Who signs its entries.
    pub author: ProfileId,
    /// Which membership of the author it belongs to, counted from one.
    pub period: u32,
    /// Generation of the [`DeviceRecord`](crate::identity::DeviceRecord) of the device
    /// that writes it.
    pub generation: u64,
    /// What its entries are about.
    pub kind: ChainKind,
}

impl ChainId {
    /// The chain of the same device in the same period about something else.
    #[must_use]
    pub fn with_kind(self, kind: ChainKind) -> Self {
        Self { kind, ..self }
    }

    /// Whether the numbers in it are possible.
    #[must_use]
    pub fn is_valid(&self) -> bool {
        self.period > 0 && self.generation <= MAX_NUMBER
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
struct EntryBody {
    group: GroupId,
    chain: ChainId,
    sequence: u64,
    previous: Option<EntryHash>,
    payload: [u8; 32],
}

impl SignedBody for EntryBody {
    const DOMAIN: &'static str = "connect/group-entry";
    const VERSION: u8 = 1;
    const MAX_LEN: usize = MAX_ENTRY_LEN;

    fn signer(&self) -> ProfileId {
        self.chain.author
    }

    fn is_well_formed(&self) -> bool {
        self.chain.is_valid()
            && self.sequence <= MAX_NUMBER
            && (self.sequence == 0) == self.previous.is_none()
    }
}

/// One signed entry of one author in one group.
///
/// The signature of a value of this type is always valid. That does not show
/// that the author is, or was, a member of the group. The content travels next to
/// it and is checked with [`matches`](Self::matches).
#[derive(Clone, PartialEq, Eq)]
pub struct GroupEntry {
    signed: Signed<EntryBody>,
    hash: EntryHash,
}

impl GroupEntry {
    fn new(signed: Signed<EntryBody>) -> Self {
        let mut hasher = blake3::Hasher::new_derive_key("connect group entry hash v1");
        hasher.update(&envelope::to_bytes(signed.body()));
        let hash = EntryHash(*hasher.finalize().as_bytes());
        Self { signed, hash }
    }

    /// Bytes to send or store, without the content.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        self.signed.encode()
    }

    /// Reads and verifies an entry from untrusted bytes. Its place in the
    /// author's chain is checked later, by [`ChainEnd::check`].
    ///
    /// # Errors
    ///
    /// Returns [`DecodeError`] for oversized, malformed or unsupported input
    /// and for a signature that does not match.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        Signed::decode(bytes).map(Self::new)
    }

    /// The group the entry was written for.
    #[must_use]
    pub fn group(&self) -> GroupId {
        self.signed.body().group
    }

    /// The chain it belongs to, which names its author.
    #[must_use]
    pub fn chain(&self) -> ChainId {
        self.signed.body().chain
    }

    /// The profile that signed the entry.
    #[must_use]
    pub fn author(&self) -> ProfileId {
        self.chain().author
    }

    /// The author's own number for the entry, starting at zero.
    #[must_use]
    pub fn sequence(&self) -> u64 {
        self.signed.body().sequence
    }

    /// Hash of the author's previous entry. Absent only for number zero.
    #[must_use]
    pub fn previous(&self) -> Option<EntryHash> {
        self.signed.body().previous
    }

    /// Whether this is the content that the author signed.
    #[must_use]
    pub fn matches(&self, payload: &[u8]) -> bool {
        payload.len() <= MAX_PAYLOAD_LEN && hash_of(payload) == self.signed.body().payload
    }

    /// The hash that the author's next entry has to name.
    #[must_use]
    pub fn hash(&self) -> EntryHash {
        self.hash
    }
}

fn hash_of(payload: &[u8]) -> [u8; 32] {
    blake3::derive_key("connect group content v1", payload)
}

impl fmt::Debug for GroupEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GroupEntry")
            .field("group", &self.group())
            .field("chain", &self.chain())
            .field("sequence", &self.sequence())
            .field("previous", &self.previous())
            .finish_non_exhaustive()
    }
}

/// The end of a chain as far as this device has it.
///
/// Entries are taken only in their order, so this is all that has to be known about
/// a chain to check the next one, and nothing is ever kept that cannot be used yet.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ChainEnd {
    /// The number of the next entry.
    pub next: u64,
    /// Hash of the entry before it. Nothing at the beginning, and where the history
    /// that this member may see begins: then the link cannot be checked.
    pub last: Option<EntryHash>,
}

/// How an entry fits to the end of its chain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[must_use]
pub enum Fit {
    /// It is the next one.
    Next,
    /// There is an entry with this number already. Compare the hashes: a different one
    /// proves that the author signed two versions.
    Earlier,
    /// Entries between the end and this one are missing.
    Gap,
    /// It has the next number but follows another entry than the one held here. The
    /// author's chain is split.
    Split,
}

/// Why no entry can be signed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum AppendError {
    /// The content is longer than [`MAX_PAYLOAD_LEN`].
    #[error("payload is larger than {MAX_PAYLOAD_LEN} bytes")]
    PayloadTooLarge,
    /// The chain has the largest possible number.
    #[error("no sequence numbers are left")]
    SequenceExhausted,
}

impl ChainEnd {
    /// Compares an entry of this chain with its end.
    pub fn check(&self, entry: &GroupEntry) -> Fit {
        let is_linked = self.last.is_none() || self.last == entry.previous();
        match entry.sequence().cmp(&self.next) {
            std::cmp::Ordering::Less => Fit::Earlier,
            std::cmp::Ordering::Greater => Fit::Gap,
            std::cmp::Ordering::Equal if is_linked => Fit::Next,
            std::cmp::Ordering::Equal => Fit::Split,
        }
    }

    /// The end after an entry that [fits](Fit::Next).
    #[must_use]
    pub fn after(entry: &GroupEntry) -> Self {
        Self {
            next: entry.sequence() + 1,
            last: Some(entry.hash()),
        }
    }

    /// Signs the next entry of a chain, whose author has to be the owner of `key`.
    ///
    /// Store the entry durably before sending it. If it is sent and then
    /// forgotten, the next one uses its number again, and other members take the
    /// author for a forger.
    ///
    /// # Errors
    ///
    /// Returns [`AppendError`] if the content is too large or no numbers are left.
    pub fn append(
        &self,
        key: &ProfileKey,
        group: GroupId,
        chain: ChainId,
        payload: &[u8],
    ) -> Result<GroupEntry, AppendError> {
        if payload.len() > MAX_PAYLOAD_LEN {
            return Err(AppendError::PayloadTooLarge);
        }
        if self.next > MAX_NUMBER {
            return Err(AppendError::SequenceExhausted);
        }
        let body = EntryBody {
            group,
            chain,
            sequence: self.next,
            previous: self.last,
            payload: hash_of(payload),
        };
        Ok(GroupEntry::new(Signed::sign(key, body)))
    }
}
