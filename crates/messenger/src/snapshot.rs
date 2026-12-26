//! The content of a profile on its way to another device: taking it out of the
//! running messenger and putting it together again.
//!
//! This knows nothing about how the content travels. A backup is one way.

use std::{
    collections::{BTreeMap, HashMap},
    io::Read,
    path::PathBuf,
};

use connect_core::{
    content_store::{self, ContentHash, ContentStore, OwnerId},
    identity::ProfileId,
};
use connect_store::{DatabaseKey, FileState, FileUse, Store, StoreError};

use crate::{Error, files::owner_id};

/// A part of the database, see [`Store::export`].
pub(crate) struct Piece {
    pub(crate) hash: ContentHash,
    pub(crate) len: u64,
    /// Nothing if the other side has it already.
    pub(crate) content: Option<Vec<u8>>,
}

/// What a profile consists of besides its key. Files are only named.
pub(crate) struct Snapshot {
    pub(crate) pieces: Vec<Piece>,
    pub(crate) files: Vec<ContentHash>,
}

impl Snapshot {
    /// Reads the database at one point in time. Pieces for which `is_known` is true
    /// are not kept in memory.
    pub(crate) fn take(
        store: &Store,
        without_settings: &[&str],
        is_known: impl Fn(&ContentHash, u64) -> bool,
    ) -> Result<Self, StoreError> {
        let mut pieces = Vec::new();
        let mut failure = None;
        store.export(without_settings, |content| {
            let len = content.len() as u64;
            match ContentHash::of_reader(content.as_slice()) {
                Ok(hash) => pieces.push(Piece {
                    hash,
                    len,
                    content: (!is_known(&hash, len)).then_some(content),
                }),
                Err(error) => failure = Some(error),
            }
        })?;
        if let Some(error) = failure {
            return Err(error.into());
        }
        let uses = store.file_uses()?;
        let present = uses.iter().filter(|u| u.state == FileState::Available);
        let mut files: Vec<_> = present.map(|used| used.hash).collect();
        files.sort_unstable();
        files.dedup();
        Ok(Self { pieces, files })
    }
}

/// Where the content of a profile is put together. Nothing may be there yet.
#[derive(Debug)]
pub struct Destination {
    /// Path of the new database.
    pub database: PathBuf,
    /// The key that the new database gets.
    pub database_key: DatabaseKey,
    /// Folder of the new content store.
    pub files: PathBuf,
}

/// A profile that is being put together.
pub(crate) struct Assembly {
    store: Store,
    files: ContentStore,
    uses: HashMap<ContentHash, Vec<FileUse>>,
}

impl Assembly {
    /// Makes the database of `owner` from its pieces.
    pub(crate) fn begin(
        destination: &Destination,
        owner: ProfileId,
        pieces: impl IntoIterator<Item = Result<Vec<u8>, Error>>,
    ) -> Result<Self, Error> {
        let Destination {
            database,
            database_key,
            files,
        } = destination;
        let store = Store::import(database, database_key, owner, pieces)?;
        let mut uses: HashMap<_, Vec<_>> = HashMap::new();
        for used in store.file_uses()? {
            if used.state == FileState::Available {
                uses.entry(used.hash).or_default().push(used);
            }
        }
        let files = ContentStore::open(files)?;
        Ok(Self { store, files, uses })
    }

    /// Whether a message uses this file.
    pub(crate) fn needs(&self, hash: &ContentHash) -> bool {
        self.uses.contains_key(hash)
    }

    /// Adds a file with all its uses. Anything but the right content is refused.
    pub(crate) fn add_file(
        &mut self,
        hash: ContentHash,
        len: u64,
        content: impl Read,
    ) -> Result<(), content_store::StoreError> {
        let uses = self.uses.get(&hash).into_iter().flatten();
        let mut owners = uses.map(|used| owner_id(&used.contact, used.message));
        let Some(first) = owners.next() else {
            return Ok(());
        };
        self.files.import_expected(content, hash, len, &first)?;
        for owner in owners {
            self.files.add_reference(&hash, &owner)?;
        }
        Ok(())
    }

    /// Records that a file cannot be had. The user can ask the contact for it.
    pub(crate) fn give_up(&mut self, hash: &ContentHash) -> Result<(), StoreError> {
        for used in self.uses.get(hash).into_iter().flatten() {
            self.store.file_lost(&used.contact, used.message, hash)?;
        }
        Ok(())
    }

    /// The finished database. The content store is closed.
    pub(crate) fn finish(self) -> Store {
        self.store
    }
}

#[expect(dead_code, reason = "keeps the names in documentation resolvable")]
type Unused = (BTreeMap<(), ()>, OwnerId);
