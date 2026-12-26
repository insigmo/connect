//! Reading and writing the objects of a backup. The crate's documentation
//! describes the format.

use std::{
    collections::{BTreeSet, HashMap},
    fmt,
    io::{self, Read, Seek, SeekFrom},
    sync::Arc,
};

use chacha20poly1305::{
    Key, Tag, XChaCha20Poly1305, XNonce,
    aead::{AeadInOut, KeyInit},
};
use connect_core::content_store::ContentHash;
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::{BackupSecret, Error, Storage};

/// The format that this crate writes, and the only one that it reads.
pub const FORMAT_VERSION: u16 = 1;

const HEADER: &str = "header";
const MANIFEST_PREFIX: &str = "manifest-";

/// These and the version after them stay the same in every format.
const MAGIC: &[u8; 8] = b"CNCTBAK\0";
const VERSION_END: usize = MAGIC.len() + 2;
const ID_LEN: usize = 16;
const ID_END: usize = VERSION_END + ID_LEN;
const CHECK_END: usize = ID_END + 32;
const HEADER_LEN: usize = CHECK_END + 32;

const NONCE_LEN: usize = 24;
const TAG_LEN: usize = 16;
/// Length of the content without its padding, in front of it.
const LEN_LEN: usize = 4;
const CONTENT_START: usize = NONCE_LEN + LEN_LEN;

/// Smallest padded size.
const MIN_PADDED_LEN: usize = 16 * 1024;
/// Largest content of a part. Together with its length it needs no padding.
const PART_LEN: usize = 8 * 1024 * 1024 - LEN_LEN;
/// Room for more than a million files.
const MAX_MANIFEST_LEN: usize = 64 * 1024 * 1024;

/// Names a file or a piece of the conversations by its content.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct BlobRef {
    /// BLAKE3 hash of the content.
    pub hash: ContentHash,
    /// Length of the content in bytes.
    pub len: u64,
}

impl BlobRef {
    /// The reference to `content`.
    #[must_use]
    pub fn of(content: &[u8]) -> Self {
        Self {
            hash: blake3::hash(content).into(),
            len: content.len() as u64,
        }
    }

    /// Lengths of the parts. Empty content has none.
    fn parts(&self) -> impl Iterator<Item = (u64, usize)> + use<> {
        let len = self.len;
        let count = len.div_ceil(PART_LEN as u64);
        (0..count).map(move |number| {
            let rest = len - number * PART_LEN as u64;
            (
                number,
                usize::try_from(rest).map_or(PART_LEN, |rest| rest.min(PART_LEN)),
            )
        })
    }
}

/// What a backup consists of.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Content {
    /// The secret key of the profile.
    #[serde(with = "secret")]
    pub profile: Zeroizing<[u8; 32]>,
    /// Generation of the record of the device that wrote the backup.
    pub generation: u64,
    /// When the backup was made, in Unix seconds by the clock of that device.
    pub created_at: u64,
    /// The pieces of the conversations, in order.
    pub conversations: Vec<BlobRef>,
    /// The files.
    pub files: Vec<BlobRef>,
}

impl fmt::Debug for Content {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Content")
            .field("generation", &self.generation)
            .field("created_at", &self.created_at)
            .field("conversations", &self.conversations.len())
            .field("files", &self.files.len())
            .finish_non_exhaustive()
    }
}

mod secret {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use zeroize::Zeroizing;

    pub(super) fn serialize<S: Serializer>(
        key: &Zeroizing<[u8; 32]>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        (**key).serialize(serializer)
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Zeroizing<[u8; 32]>, D::Error> {
        <[u8; 32]>::deserialize(deserializer).map(Zeroizing::new)
    }
}

/// A complete backup in a [`Repository`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Backup {
    /// Grows by one with every backup.
    pub sequence: u64,
    /// What it consists of.
    pub content: Content,
}

/// Keys of one repository. They are wiped from memory when dropped.
struct Keys {
    encryption: XChaCha20Poly1305,
    names: Zeroizing<[u8; 32]>,
    check: Zeroizing<[u8; 32]>,
}

impl Keys {
    fn new(secret: &BackupSecret, id: &[u8]) -> Self {
        let derive = |context: &str| {
            let mut hasher = blake3::Hasher::new_derive_key(context);
            hasher.update(secret.as_bytes()).update(id);
            Zeroizing::new(*hasher.finalize().as_bytes())
        };
        let encryption = derive("connect-backup v1 encryption");
        Self {
            encryption: XChaCha20Poly1305::new(&Key::from(*encryption)),
            names: derive("connect-backup v1 names of parts"),
            check: derive("connect-backup v1 check of the phrase"),
        }
    }
}

/// The objects of one backup in a storage, with the keys to them.
pub struct Repository {
    storage: Arc<dyn Storage>,
    keys: Keys,
}

impl fmt::Debug for Repository {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Repository")
            .field("storage", &self.storage)
            .finish_non_exhaustive()
    }
}

impl Repository {
    /// Opens what is in `storage` to read it. Writes nothing.
    ///
    /// # Errors
    ///
    /// Returns [`Error::NoBackup`], [`Error::WrongPhrase`],
    /// [`Error::NewerVersion`], [`Error::Damaged`] or [`Error::Storage`].
    pub fn open(storage: Arc<dyn Storage>, secret: &BackupSecret) -> Result<Self, Error> {
        let header = storage.read(HEADER, HEADER_LEN as u64 + 1);
        match header.map_err(Error::Storage)? {
            Some(header) => Ok(Self {
                keys: read_header(&header, secret)?,
                storage,
            }),
            None if has_objects(storage.as_ref())? => Err(Error::Missing),
            None => Err(Error::NoBackup),
        }
    }

    /// Opens the backup in `storage` to write to it, or begins one if there is
    /// nothing yet.
    ///
    /// # Errors
    ///
    /// As for [`open`](Self::open), and [`Error::Random`]. A backup that cannot be
    /// opened is left alone.
    pub fn open_or_create(storage: Arc<dyn Storage>, secret: &BackupSecret) -> Result<Self, Error> {
        match Self::open(storage.clone(), secret) {
            Err(Error::NoBackup) => {
                let mut id = [0; ID_LEN];
                getrandom::fill(&mut id).map_err(Error::Random)?;
                let keys = Keys::new(secret, &id);
                let header = write_header(&id, &keys);
                storage.write(HEADER, &header).map_err(Error::Storage)?;
                Ok(Self { storage, keys })
            }
            opened => opened,
        }
    }

    /// The newest complete backup.
    ///
    /// # Errors
    ///
    /// Returns [`Error::NoBackup`] if the first one was never finished,
    /// [`Error::Missing`] or [`Error::Damaged`] if it cannot be used, and
    /// [`Error::Storage`].
    pub fn latest(&self) -> Result<Backup, Error> {
        let entries = self.storage.list().map_err(Error::Storage)?;
        let sequences = entries.iter().filter_map(|entry| sequence_of(&entry.name));
        self.manifest(sequences.max().ok_or(Error::NoBackup)?)
    }

    fn manifest(&self, sequence: u64) -> Result<Backup, Error> {
        let bytes = self.unseal(&manifest_name(sequence), MAX_MANIFEST_LEN)?;
        let content = bytes.get(CONTENT_START..).ok_or(Error::Damaged)?;
        match postcard::take_from_bytes(content) {
            Ok((content, [])) => Ok(Backup { sequence, content }),
            _ => Err(Error::Damaged),
        }
    }

    /// Reads a blob part by part. At its end the hash of the whole is checked, so
    /// the content must not be used before it was read completely.
    ///
    /// Errors of the reader contain an [`Error`]; see [`Error::from_reader`].
    #[must_use]
    pub fn reader(&self, blob: BlobRef) -> BlobReader<'_> {
        BlobReader {
            repository: self,
            blob,
            next_part: 0,
            buffer: Zeroizing::default(),
            position: 0,
            hasher: blake3::Hasher::new(),
            is_checked: false,
        }
    }

    /// Reads a whole blob into memory. For the conversations, not for files.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Missing`], [`Error::Damaged`] or [`Error::Storage`].
    pub fn read(&self, blob: BlobRef) -> Result<Zeroizing<Vec<u8>>, Error> {
        let mut content = Zeroizing::default();
        let mut reader = self.reader(blob);
        Read::read_to_end(&mut reader, &mut content).map_err(Error::from_reader)?;
        Ok(content)
    }

    /// Prepares a new backup of the profile with this secret key by the device
    /// with the record of this generation.
    ///
    /// # Errors
    ///
    /// Returns [`Error::OtherProfile`] or [`Error::OtherDevice`] if this device
    /// must not write here, or [`Error::Storage`].
    pub fn writer(&self, profile: &[u8; 32], generation: u64) -> Result<Writer<'_>, Error> {
        let entries = self.storage.list().map_err(Error::Storage)?;
        let sequence = entries.iter().filter_map(|e| sequence_of(&e.name)).max();
        let previous = match sequence.map(|sequence| self.manifest(sequence)) {
            // It is of no use to anybody. The new backup takes its place.
            None | Some(Err(Error::Damaged | Error::Missing)) => None,
            Some(previous) => Some(previous?),
        };
        if let Some(Backup { content, .. }) = &previous {
            if *content.profile != *profile {
                return Err(Error::OtherProfile);
            }
            if content.generation > generation {
                return Err(Error::OtherDevice);
            }
        }
        let stored = entries.into_iter().map(|entry| (entry.name, entry.size));
        Ok(Writer {
            repository: self,
            profile: Zeroizing::new(*profile),
            generation,
            sequence,
            previous: previous.map(|previous| previous.content),
            stored: stored.collect(),
            summary: Summary::default(),
        })
    }

    /// Name of a part. It says nothing without the key.
    fn part_name(&self, blob: &BlobRef, number: u64) -> String {
        let mut hasher = blake3::Hasher::new_keyed(&self.keys.names);
        hasher.update(blob.hash.as_bytes());
        hasher.update(&blob.len.to_le_bytes());
        hasher.update(&number.to_le_bytes());
        hasher.finalize().to_hex().to_string()
    }

    /// Reads and checks an object. Its content begins at [`CONTENT_START`].
    fn unseal(&self, name: &str, max_len: usize) -> Result<Zeroizing<Vec<u8>>, Error> {
        // One more byte shows that an object is too long.
        let read = self.storage.read(name, max_len as u64 + 1);
        let object = read.map_err(Error::Storage)?.ok_or(Error::Missing)?;
        let mut object = Zeroizing::new(object);
        if object.len() > max_len || object.len() < CONTENT_START + TAG_LEN {
            return Err(Error::Damaged);
        }
        let (rest, tag) = object.split_last_chunk_mut().ok_or(Error::Damaged)?;
        let (nonce, sealed) = rest.split_first_chunk_mut().ok_or(Error::Damaged)?;
        let (nonce, tag): (&[u8; NONCE_LEN], &[u8; TAG_LEN]) = (nonce, tag);
        self.keys
            .encryption
            .decrypt_inout_detached(
                &XNonce::from(*nonce),
                &associated_data(name),
                sealed.into(),
                &Tag::from(*tag),
            )
            .map_err(|_| Error::Damaged)?;
        let len = object[NONCE_LEN..].first_chunk().copied();
        let len = u32::from_le_bytes(len.ok_or(Error::Damaged)?) as usize;
        if len > object.len() - CONTENT_START - TAG_LEN {
            return Err(Error::Damaged);
        }
        object.truncate(CONTENT_START + len);
        Ok(object)
    }

    /// Encrypts `len` bytes that `fill` puts into the object.
    fn seal(
        &self,
        name: &str,
        len: usize,
        fill: impl FnOnce(&mut [u8]) -> Result<(), Error>,
    ) -> Result<Vec<u8>, Error> {
        let mut object = Zeroizing::new(vec![0; sealed_len(len)]);
        let (rest, tag) = object
            .split_last_chunk_mut::<TAG_LEN>()
            .expect("a sealed object has room for the tag");
        let (nonce, sealed) = rest
            .split_first_chunk_mut::<NONCE_LEN>()
            .expect("a sealed object has room for the nonce");
        getrandom::fill(nonce).map_err(Error::Random)?;
        let stated = u32::try_from(len).map_err(|_| Error::TooLarge)?;
        sealed[..LEN_LEN].copy_from_slice(&stated.to_le_bytes());
        fill(&mut sealed[LEN_LEN..LEN_LEN + len])?;
        let sealing = self.keys.encryption.encrypt_inout_detached(
            &XNonce::from(*nonce),
            &associated_data(name),
            sealed.into(),
        );
        *tag = sealing.map_err(|_| Error::TooLarge)?.into();
        Ok(std::mem::take(&mut *object))
    }
}

/// Reads one blob, see [`Repository::reader`].
pub struct BlobReader<'a> {
    repository: &'a Repository,
    blob: BlobRef,
    next_part: u64,
    /// The part that is being read, with [`CONTENT_START`] bytes in front of it.
    buffer: Zeroizing<Vec<u8>>,
    position: usize,
    hasher: blake3::Hasher,
    is_checked: bool,
}

impl fmt::Debug for BlobReader<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BlobReader")
            .field("blob", &self.blob)
            .finish_non_exhaustive()
    }
}

impl BlobReader<'_> {
    /// Returns `false` at the end of the blob.
    fn load_part(&mut self) -> Result<bool, Error> {
        let number = self.next_part;
        let part = usize::try_from(number).ok();
        let Some((_, len)) = part.and_then(|part| self.blob.parts().nth(part)) else {
            if !self.is_checked && self.blob.hash != self.hasher.finalize().into() {
                return Err(Error::Damaged);
            }
            self.is_checked = true;
            return Ok(false);
        };
        let name = self.repository.part_name(&self.blob, number);
        self.buffer = self.repository.unseal(&name, sealed_len(PART_LEN))?;
        if self.buffer.len() != CONTENT_START + len {
            return Err(Error::Damaged);
        }
        self.position = CONTENT_START;
        self.hasher.update(&self.buffer[CONTENT_START..]);
        self.next_part += 1;
        Ok(true)
    }
}

impl Read for BlobReader<'_> {
    fn read(&mut self, target: &mut [u8]) -> io::Result<usize> {
        if target.is_empty() {
            return Ok(0);
        }
        if self.position == self.buffer.len() && !self.load_part().map_err(io::Error::other)? {
            return Ok(0);
        }
        let rest = &self.buffer[self.position..];
        let len = rest.len().min(target.len());
        target[..len].copy_from_slice(&rest[..len]);
        self.position += len;
        Ok(len)
    }
}

/// What a finished backup has cost.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Summary {
    /// Number of the backup.
    pub sequence: u64,
    /// Parts of blobs that were new.
    pub written_parts: u64,
    /// Bytes written for them, with their padding.
    pub written_bytes: u64,
}

/// Writes one backup: first every blob, then [`commit`](Self::commit).
///
/// If it is dropped before that, the last backup stays the newest. What was
/// written is used by the next attempt.
#[derive(Debug)]
pub struct Writer<'a> {
    repository: &'a Repository,
    profile: Zeroizing<[u8; 32]>,
    generation: u64,
    /// Number of the newest backup so far.
    sequence: Option<u64>,
    previous: Option<Content>,
    /// Sizes of the stored objects.
    stored: HashMap<String, u64>,
    summary: Summary,
}

impl Writer<'_> {
    /// The newest backup so far, if there is one that can be read.
    #[must_use]
    pub fn previous(&self) -> Option<&Content> {
        self.previous.as_ref()
    }

    /// Whether every part of the blob is stored already, as far as names and
    /// sizes tell.
    #[must_use]
    pub fn contains(&self, blob: &BlobRef) -> bool {
        blob.parts()
            .all(|(number, len)| self.has_part(blob, number, len))
    }

    fn has_part(&self, blob: &BlobRef, number: u64, len: usize) -> bool {
        let name = self.repository.part_name(blob, number);
        self.stored.get(&name) == Some(&(sealed_len(len) as u64))
    }

    /// Writes those parts of a blob that are not stored yet. `source` is read
    /// twice, because content must never be stored under a hash that it does not
    /// have: it would be taken for the right one from then on.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Source`] or [`Error::SourceDamaged`] if the content cannot
    /// be had, and [`Error::Storage`], [`Error::Random`].
    pub fn add(&mut self, blob: BlobRef, mut source: impl Read + Seek) -> Result<(), Error> {
        if self.contains(&blob) {
            return Ok(());
        }
        source.rewind().map_err(Error::Source)?;
        let hash = ContentHash::of_reader(&mut source).map_err(Error::Source)?;
        if hash != blob.hash || source.stream_position().map_err(Error::Source)? != blob.len {
            return Err(Error::SourceDamaged);
        }
        for (number, len) in blob.parts() {
            if self.has_part(&blob, number, len) {
                continue;
            }
            let start = SeekFrom::Start(number * PART_LEN as u64);
            source.seek(start).map_err(Error::Source)?;
            let name = self.repository.part_name(&blob, number);
            let object = self.repository.seal(&name, len, |content| {
                source.read_exact(content).map_err(Error::Source)
            })?;
            self.write(name, &object)?;
            self.summary.written_parts += 1;
            self.summary.written_bytes += object.len() as u64;
        }
        Ok(())
    }

    fn write(&mut self, name: String, object: &[u8]) -> Result<(), Error> {
        let storage = &self.repository.storage;
        storage.write(&name, object).map_err(Error::Storage)?;
        self.stored.insert(name, object.len() as u64);
        Ok(())
    }

    /// Makes this the newest backup, and then removes what it does not need.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Missing`] if a blob was not [added](Self::add),
    /// [`Error::ChangedMeanwhile`] if there is another new backup,
    /// [`Error::TooLarge`], [`Error::Random`] or [`Error::Storage`]. The last
    /// backup is then still the newest one.
    pub fn commit(
        mut self,
        created_at: u64,
        conversations: Vec<BlobRef>,
        files: Vec<BlobRef>,
    ) -> Result<Summary, Error> {
        let blobs = || conversations.iter().chain(&files);
        if !blobs().all(|blob| self.contains(blob)) {
            return Err(Error::Missing);
        }
        let mut needed: BTreeSet<String> = blobs()
            .flat_map(|blob| blob.parts().map(move |(number, _)| (blob, number)))
            .map(|(blob, number)| self.repository.part_name(blob, number))
            .collect();

        let storage = self.repository.storage.clone();
        let entries = storage.list().map_err(Error::Storage)?;
        if entries.iter().filter_map(|e| sequence_of(&e.name)).max() != self.sequence {
            return Err(Error::ChangedMeanwhile);
        }
        let sequence = self.sequence.map_or(Some(1), |last| last.checked_add(1));
        let sequence = sequence.ok_or(Error::TooLarge)?;
        let content = Content {
            profile: self.profile.clone(),
            generation: self.generation,
            created_at,
            conversations,
            files,
        };
        let content = postcard::to_stdvec(&content).map_err(|_| Error::TooLarge)?;
        let content = Zeroizing::new(content);
        if sealed_len(content.len()) > MAX_MANIFEST_LEN {
            return Err(Error::TooLarge);
        }
        let name = manifest_name(sequence);
        let object = self.repository.seal(&name, content.len(), |target| {
            target.copy_from_slice(&content);
            Ok(())
        })?;
        self.write(name.clone(), &object)?;
        needed.insert(name);
        self.summary.sequence = sequence;

        // The new backup is complete. Whatever cannot be removed now is removed by
        // the next one. Manifests go first, so that none is left without its parts.
        let unneeded = self.stored.keys().filter(|name| !needed.contains(*name));
        let (manifests, parts): (Vec<_>, Vec<_>) = unneeded
            .filter(|name| is_object(name))
            .partition(|name| sequence_of(name).is_some());
        let mut removing = manifests.into_iter().chain(parts);
        let _ = removing.try_for_each(|name| storage.remove(name));
        Ok(self.summary)
    }
}

fn manifest_name(sequence: u64) -> String {
    format!("{MANIFEST_PREFIX}{sequence:016x}")
}

/// The number of a manifest, or nothing if this is not the name of one.
fn sequence_of(name: &str) -> Option<u64> {
    let digits = name.strip_prefix(MANIFEST_PREFIX)?;
    let sequence = u64::from_str_radix(digits, 16).ok()?;
    (manifest_name(sequence) == name).then_some(sequence)
}

/// Whether this is a manifest or a part, and not something foreign.
fn is_object(name: &str) -> bool {
    sequence_of(name).is_some() || name.parse::<ContentHash>().is_ok()
}

fn has_objects(storage: &dyn Storage) -> Result<bool, Error> {
    let entries = storage.list().map_err(Error::Storage)?;
    Ok(entries.iter().any(|entry| is_object(&entry.name)))
}

fn associated_data(name: &str) -> Vec<u8> {
    [MAGIC, &FORMAT_VERSION.to_le_bytes()[..], name.as_bytes()].concat()
}

/// Size of an object with content of this length.
fn sealed_len(len: usize) -> usize {
    NONCE_LEN + padded_len((LEN_LEN + len).max(MIN_PADDED_LEN)) + TAG_LEN
}

/// "Padmé" from "Reducing Metadata Leakage from Encrypted Files and Communication
/// with PURBs" (2019): rounds up so that only the leading bits of the length stay.
fn padded_len(len: usize) -> usize {
    let exponent = len.ilog2();
    let kept = exponent.ilog2() + 1;
    let mask = (1 << (exponent - kept)) - 1;
    (len + mask) & !mask
}

/// Magic, version, id, check of the phrase, and a checksum that tells damage from
/// a wrong phrase.
fn write_header(id: &[u8; ID_LEN], keys: &Keys) -> Vec<u8> {
    let mut header = Vec::with_capacity(HEADER_LEN);
    header.extend_from_slice(MAGIC);
    header.extend_from_slice(&FORMAT_VERSION.to_le_bytes());
    header.extend_from_slice(id);
    let check = blake3::keyed_hash(&keys.check, &header);
    header.extend_from_slice(check.as_bytes());
    let checksum = blake3::hash(&header);
    header.extend_from_slice(checksum.as_bytes());
    header
}

fn read_header(header: &[u8], secret: &BackupSecret) -> Result<Keys, Error> {
    let version = header.get(MAGIC.len()..VERSION_END);
    let version: Option<[u8; 2]> = version.and_then(|version| version.try_into().ok());
    let version = version.ok_or(Error::Damaged)?;
    if !header.starts_with(MAGIC) {
        return Err(Error::Damaged);
    }
    let found = u16::from_le_bytes(version);
    if found > FORMAT_VERSION {
        return Err(Error::NewerVersion { found });
    }
    if found != FORMAT_VERSION || header.len() != HEADER_LEN {
        return Err(Error::Damaged);
    }
    if blake3::hash(&header[..CHECK_END]) != header[CHECK_END..] {
        return Err(Error::Damaged);
    }
    let keys = Keys::new(secret, &header[VERSION_END..ID_END]);
    // This comparison takes the same time for every phrase.
    if blake3::keyed_hash(&keys.check, &header[..ID_END]) != header[ID_END..CHECK_END] {
        return Err(Error::WrongPhrase);
    }
    Ok(keys)
}

#[cfg(test)]
mod tests;
