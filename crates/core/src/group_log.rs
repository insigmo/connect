//! Signed history of a group, kept by every member.
//!
//! Each author numbers their own entries from zero and names the hash of their
//! previous one. Members can therefore see gaps, fetch missing entries from
//! anyone, and prove that an author signed two versions of one entry.
//!
//! There is no order between different authors, and an author who stops sending
//! cannot be told apart from one whose latest entries have not arrived.

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    ops::RangeInclusive,
};

use serde::{Deserialize, Serialize};

use crate::{
    DecodeError, RandomError, envelope,
    envelope::{Signed, SignedBody},
    identity::{ProfileId, ProfileKey},
};

/// Largest payload of one entry, in bytes. Files travel separately, by hash.
pub const MAX_PAYLOAD_LEN: usize = 64 * 1024;

/// Random identifier of a group. Knowing it gives no rights.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct GroupId([u8; 32]);

impl GroupId {
    /// Picks an identifier for a new group.
    ///
    /// # Errors
    ///
    /// Returns [`RandomError`] if the system cannot supply random bytes.
    pub fn generate() -> Result<Self, RandomError> {
        Ok(Self(*crate::random_bytes()?))
    }

    /// Wraps an existing identifier.
    #[must_use]
    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    /// The raw identifier.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl fmt::Debug for GroupId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("GroupId(")?;
        crate::write_hex(f, &self.0)?;
        f.write_str(")")
    }
}

/// Hash of everything an author signed in one entry. The signature itself is
/// not included, so signing the same entry twice gives the same hash.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct EntryHash([u8; 32]);

impl EntryHash {
    /// The raw hash.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl fmt::Debug for EntryHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("EntryHash(")?;
        crate::write_hex(f, &self.0)?;
        f.write_str(")")
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
struct EntryBody {
    group: GroupId,
    author: ProfileId,
    sequence: u64,
    previous: Option<EntryHash>,
    payload: Vec<u8>,
}

impl SignedBody for EntryBody {
    const DOMAIN: &'static str = "connect/group-entry";
    const VERSION: u8 = 1;
    /// Leaves ample room for the fixed fields and the signature.
    const MAX_LEN: usize = MAX_PAYLOAD_LEN + 256;

    fn signer(&self) -> ProfileId {
        self.author
    }

    fn is_well_formed(&self) -> bool {
        self.payload.len() <= MAX_PAYLOAD_LEN && (self.sequence == 0) == self.previous.is_none()
    }
}

/// One signed entry of one author in one group.
///
/// The signature of a value of this type is always valid. That does not show
/// that the author is, or was, a member of the group. The payload is not
/// encrypted here.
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

    /// Bytes to send or store.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        self.signed.encode()
    }

    /// Reads and verifies an entry from untrusted bytes. Its place in the
    /// author's chain is checked later, by [`GroupLog::insert`].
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

    /// The profile that signed the entry.
    #[must_use]
    pub fn author(&self) -> ProfileId {
        self.signed.body().author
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

    /// The content, exactly as signed.
    #[must_use]
    pub fn payload(&self) -> &[u8] {
        &self.signed.body().payload
    }

    /// The hash that the author's next entry has to name.
    #[must_use]
    pub fn hash(&self) -> EntryHash {
        self.hash
    }
}

/// Shows the payload's length, not its content.
impl fmt::Debug for GroupEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GroupEntry")
            .field("group", &self.group())
            .field("author", &self.author())
            .field("sequence", &self.sequence())
            .field("previous", &self.previous())
            .field("payload_len", &self.payload().len())
            .finish_non_exhaustive()
    }
}

/// What [`GroupLog::insert`] did with an entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[must_use]
pub enum InsertOutcome {
    /// Stored, and it agrees with the neighbouring entries held so far.
    Added,
    /// The same entry was already there.
    Duplicate,
    /// Not stored: the author signed a different entry with the same number.
    /// The first one received is kept. Other members may have received the
    /// other one first, so they may show different content.
    Equivocation,
    /// Stored, but this entry or the next one names a different previous entry
    /// than the one held here. The author's chain is inconsistent.
    ChainBroken,
}

/// Why [`GroupLog::insert`] refused an entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum InsertError {
    /// The entry was written for another group.
    #[error("entry belongs to another group")]
    WrongGroup,
    /// The entry is older than the first one this member may see.
    #[error("entry precedes the visible history")]
    BeforeStart,
}

/// Why [`GroupLog::append`] did not write an entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum AppendError {
    /// The payload is longer than [`MAX_PAYLOAD_LEN`].
    #[error("payload is larger than {MAX_PAYLOAD_LEN} bytes")]
    PayloadTooLarge,
    /// Some of the author's own earlier entries are not in the log.
    #[error("own earlier entries are missing")]
    IncompleteHistory,
    /// The author's last entry has the largest possible number.
    #[error("no sequence numbers are left")]
    SequenceExhausted,
}

/// The start of an author's history is fixed once entries are held.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("entries of this author are already in the log")]
pub struct StartError;

/// Two different entries that one author signed with the same number.
///
/// Both signatures are valid, so the pair convinces anyone, not only the member
/// who noticed. It does not show intent: restoring an old copy of one's own
/// history and writing on has the same effect.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EquivocationProof {
    /// The entry that was received first and stays in the log.
    pub kept: GroupEntry,
    /// The entry that contradicts it.
    pub rejected: GroupEntry,
}

#[derive(Debug, Clone, Default)]
struct AuthorLog {
    start: u64,
    entries: BTreeMap<u64, GroupEntry>,
    /// Numbers of entries that do not name the stored entry before them.
    broken_links: BTreeSet<u64>,
    equivocation: Option<Box<EquivocationProof>>,
}

impl AuthorLog {
    fn insert(&mut self, entry: GroupEntry) -> Result<InsertOutcome, InsertError> {
        let sequence = entry.sequence();
        if sequence < self.start {
            return Err(InsertError::BeforeStart);
        }
        if let Some(kept) = self.entries.get(&sequence) {
            if kept.hash() == entry.hash() {
                return Ok(InsertOutcome::Duplicate);
            }
            self.equivocation.get_or_insert_with(|| {
                Box::new(EquivocationProof {
                    kept: kept.clone(),
                    rejected: entry,
                })
            });
            return Ok(InsertOutcome::Equivocation);
        }

        let before = sequence
            .checked_sub(1)
            .and_then(|number| self.entries.get(&number));
        let after = sequence
            .checked_add(1)
            .and_then(|number| self.entries.get(&number));
        let own_link_broken = before.is_some_and(|e| entry.previous() != Some(e.hash()));
        let next_link_broken = after.is_some_and(|e| e.previous() != Some(entry.hash()));
        if own_link_broken {
            self.broken_links.insert(sequence);
        }
        if next_link_broken {
            self.broken_links.insert(sequence + 1);
        }
        self.entries.insert(sequence, entry);
        Ok(if own_link_broken || next_link_broken {
            InsertOutcome::ChainBroken
        } else {
            InsertOutcome::Added
        })
    }

    fn missing(&self, up_to: Option<u64>) -> Vec<RangeInclusive<u64>> {
        let mut ranges = Vec::new();
        // The next number we expect; `None` after the largest possible one.
        let mut next = Some(self.start);
        for &held in self.entries.keys() {
            if let Some(expected) = next.filter(|&expected| expected < held) {
                ranges.push(expected..=held - 1);
            }
            next = held.checked_add(1);
        }
        if let (Some(expected), Some(last)) = (next, up_to)
            && expected <= last
        {
            ranges.push(expected..=last);
        }
        ranges
    }
}

/// All entries of one group that this device holds.
///
/// It lives in memory: the caller stores encoded entries and inserts them again
/// at start. Membership is not checked, so refuse entries of non-members before
/// inserting them. Otherwise strangers can fill the memory.
#[derive(Debug, Clone)]
pub struct GroupLog {
    group: GroupId,
    authors: BTreeMap<ProfileId, AuthorLog>,
}

impl GroupLog {
    /// An empty log.
    #[must_use]
    pub fn new(group: GroupId) -> Self {
        Self {
            group,
            authors: BTreeMap::new(),
        }
    }

    /// The group this log belongs to.
    #[must_use]
    pub fn group(&self) -> GroupId {
        self.group
    }

    /// Sets the first entry of `author` that this member may see, for someone
    /// who joined later. Older entries are refused and not reported missing.
    /// Without this call an author's history starts at zero.
    ///
    /// The link from the first visible entry to the hidden one before it cannot
    /// be checked.
    ///
    /// # Errors
    ///
    /// Returns [`StartError`] once entries of this author are held.
    pub fn set_start(&mut self, author: ProfileId, sequence: u64) -> Result<(), StartError> {
        let log = self.authors.entry(author).or_default();
        if !log.entries.is_empty() {
            return Err(StartError);
        }
        log.start = sequence;
        Ok(())
    }

    /// Adds an entry. Any arrival order works.
    ///
    /// # Errors
    ///
    /// Returns [`InsertError`] if the entry does not belong in this log.
    pub fn insert(&mut self, entry: GroupEntry) -> Result<InsertOutcome, InsertError> {
        if entry.group() != self.group {
            return Err(InsertError::WrongGroup);
        }
        self.authors
            .entry(entry.author())
            .or_default()
            .insert(entry)
    }

    /// Signs the next entry of the key's owner and adds it to the log.
    ///
    /// Store the entry durably before sending it. If it is sent and then
    /// forgotten, the next one reuses its number and other members see an
    /// equivocation. For the same reason, after restoring a backup first fetch
    /// your own latest entries from other members: this log cannot know about
    /// entries it has never seen.
    ///
    /// # Errors
    ///
    /// Returns [`AppendError`] if the payload is too large, the author's own
    /// history has gaps or no numbers are left.
    pub fn append(
        &mut self,
        key: &ProfileKey,
        payload: Vec<u8>,
    ) -> Result<GroupEntry, AppendError> {
        if payload.len() > MAX_PAYLOAD_LEN {
            return Err(AppendError::PayloadTooLarge);
        }
        let author = key.public();
        let log = self.authors.entry(author).or_default();
        if !log.missing(None).is_empty() || (log.entries.is_empty() && log.start > 0) {
            return Err(AppendError::IncompleteHistory);
        }
        let (sequence, previous) = match log.entries.last_key_value() {
            None => (0, None),
            Some((last, entry)) => (
                last.checked_add(1).ok_or(AppendError::SequenceExhausted)?,
                Some(entry.hash()),
            ),
        };
        let body = EntryBody {
            group: self.group,
            author,
            sequence,
            previous,
            payload,
        };
        let entry = GroupEntry::new(Signed::sign(key, body));
        log.entries.insert(sequence, entry.clone());
        Ok(entry)
    }

    /// The numbers of `author`'s entries that are not held, lowest first.
    ///
    /// By default this covers gaps below the highest entry held. Pass the last
    /// number a peer claims to have in `up_to` to include the newest ones. Such
    /// a claim is unproven, and a range can be as large as `u64` allows, so
    /// request it in limited portions.
    #[must_use]
    pub fn missing(&self, author: &ProfileId, up_to: Option<u64>) -> Vec<RangeInclusive<u64>> {
        match self.authors.get(author) {
            Some(log) => log.missing(up_to),
            None => AuthorLog::default().missing(up_to),
        }
    }

    /// The entries held for `author`, in the author's order. Gaps are skipped.
    pub fn entries(&self, author: &ProfileId) -> impl Iterator<Item = &GroupEntry> {
        self.authors
            .get(author)
            .into_iter()
            .flat_map(|log| log.entries.values())
    }

    /// One entry, if it is held.
    #[must_use]
    pub fn get(&self, author: &ProfileId, sequence: u64) -> Option<&GroupEntry> {
        self.authors.get(author)?.entries.get(&sequence)
    }

    /// The highest number held for each author, for comparing with a peer.
    pub fn heads(&self) -> impl Iterator<Item = (ProfileId, u64)> {
        self.authors
            .iter()
            .filter_map(|(author, log)| Some((*author, *log.entries.last_key_value()?.0)))
    }

    /// The first proof found that `author` signed two entries with one number.
    /// Later proofs are not kept, so that memory stays bounded.
    #[must_use]
    pub fn equivocation(&self, author: &ProfileId) -> Option<&EquivocationProof> {
        self.authors.get(author)?.equivocation.as_deref()
    }

    /// Numbers of `author`'s entries that name a different previous entry than
    /// the one held.
    pub fn broken_links(&self, author: &ProfileId) -> impl Iterator<Item = u64> {
        self.authors
            .get(author)
            .into_iter()
            .flat_map(|log| log.broken_links.iter().copied())
    }
}
