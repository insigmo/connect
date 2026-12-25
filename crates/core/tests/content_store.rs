//! Behaviour of the content-addressed file store.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, Read},
    path::Path,
    thread,
    time::Duration,
};

use connect_core::content_store::{
    ContentHash, ContentStore, MAX_OWNER_ID_LEN, OwnerId, ReleaseOutcome, StoreError,
};
use proptest::prelude::*;
use tempfile::TempDir;

fn owner(name: &str) -> OwnerId {
    OwnerId::new(name).unwrap()
}

fn hash_of(data: &[u8]) -> ContentHash {
    ContentHash::of_reader(data).unwrap()
}

fn new_store() -> (TempDir, ContentStore) {
    let dir = TempDir::new().unwrap();
    let store = ContentStore::open(dir.path()).unwrap();
    (dir, store)
}

fn files_in(dir: &Path) -> usize {
    fs::read_dir(dir).unwrap().count()
}

/// Windows can list a deleted file until a virus scanner closes it, so this
/// waits for the expected state. A file that was not deleted still fails.
fn assert_file_counts(root: &Path, objects: usize) {
    for _ in 0..100 {
        if files_in(&root.join("objects")) == objects && files_in(&root.join("tmp")) == 0 {
            return;
        }
        thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(files_in(&root.join("objects")), objects, "stored files");
    assert_eq!(files_in(&root.join("tmp")), 0, "unfinished files");
}

/// Yields some data and then fails.
struct BrokenReader(usize);

impl Read for BrokenReader {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if self.0 == 0 {
            return Err(io::Error::other("connection lost"));
        }
        let count = self.0.min(buffer.len());
        self.0 -= count;
        Ok(count)
    }
}

#[test]
fn a_finished_file_is_moved_into_the_store() {
    let (dir, mut store) = new_store();
    let download = dir.path().join("download");
    fs::write(&download, "holiday").unwrap();

    let expected = hash_of(b"another");
    let error = store.import_file(&download, expected, &owner("m1"));
    assert!(matches!(error, Err(StoreError::HashMismatch { .. })));
    assert!(download.exists());
    assert_eq!(store.references().count(), 0);

    let hash = hash_of(b"holiday");
    store.import_file(&download, hash, &owner("m1")).unwrap();
    assert!(!download.exists());
    assert!(store.verify(&hash).unwrap());
    assert_eq!(store.size(&hash), Some(7));

    // The second copy is not kept.
    fs::write(&download, "holiday").unwrap();
    store.import_file(&download, hash, &owner("m2")).unwrap();
    assert!(!download.exists());
    assert_file_counts(dir.path(), 1);
    let references: Vec<_> = store.references().collect();
    assert_eq!(references, [(&hash, &owner("m1")), (&hash, &owner("m2"))]);
}

#[test]
fn imported_file_is_named_by_its_hash_and_survives_reopening() {
    let (dir, mut store) = new_store();
    // Larger than one copy buffer.
    let data: Vec<u8> = (0..=255).cycle().take(200_000).collect();
    let hash = store.import(data.as_slice(), &owner("m1")).unwrap();
    assert_eq!(hash.as_bytes(), blake3::hash(&data).as_bytes());
    drop(store);

    let store = ContentStore::open(dir.path()).unwrap();
    let path = store.path(&hash).unwrap();
    assert_eq!(
        path.file_name().unwrap().to_str().unwrap(),
        hash.to_string()
    );
    assert_eq!(fs::read(path).unwrap(), data);
    assert!(store.verify(&hash).unwrap());
    assert_eq!(store.reference_count(&hash), 1);
}

#[test]
fn identical_content_is_stored_once() {
    let (dir, mut store) = new_store();
    let first = store.import(&b"sticker"[..], &owner("m1")).unwrap();
    let second = store.import(&b"sticker"[..], &owner("m2")).unwrap();
    assert_eq!(first, second);
    assert_file_counts(dir.path(), 1);
    assert_eq!(store.reference_count(&first), 2);
}

#[test]
fn file_goes_only_with_its_last_reference() {
    let (dir, mut store) = new_store();
    let hash = store.import(&b"gif"[..], &owner("m1")).unwrap();
    assert!(store.add_reference(&hash, &owner("m2")).unwrap());
    assert!(!store.add_reference(&hash, &owner("m2")).unwrap());
    store.import(&b"gif"[..], &owner("m2")).unwrap();
    assert_eq!(store.reference_count(&hash), 2);

    let release = |store: &mut ContentStore, name| store.release(&hash, &owner(name)).unwrap();
    assert_eq!(
        release(&mut store, "stranger"),
        ReleaseOutcome::NotReferenced
    );
    assert_eq!(release(&mut store, "m2"), ReleaseOutcome::StillReferenced);
    assert_eq!(release(&mut store, "m2"), ReleaseOutcome::NotReferenced);
    assert!(store.contains(&hash));
    assert_eq!(release(&mut store, "m1"), ReleaseOutcome::Removed);
    assert_eq!(release(&mut store, "m1"), ReleaseOutcome::NotReferenced);
    assert!(!store.contains(&hash));
    assert_file_counts(dir.path(), 0);
    assert!(matches!(
        store.add_reference(&hash, &owner("m3")),
        Err(StoreError::NotFound(_))
    ));
}

#[test]
fn unexpected_content_leaves_nothing_behind() {
    let (dir, mut store) = new_store();
    let expected = hash_of(b"photo");
    let index = fs::read(dir.path().join("index")).unwrap();

    let result = store.import_expected(&b"other"[..], expected, 100, &owner("m1"));
    assert!(matches!(
        result,
        Err(StoreError::HashMismatch { expected: e, actual }) if e == expected && actual == hash_of(b"other")
    ));
    let result = store.import_expected(&b"photo"[..], expected, 4, &owner("m1"));
    assert!(matches!(result, Err(StoreError::TooLarge { max: 4 })));
    let result = store.import(BrokenReader(100_000), &owner("m1"));
    assert!(matches!(result, Err(StoreError::Source(_))));

    assert_file_counts(dir.path(), 0);
    assert_eq!(fs::read(dir.path().join("index")).unwrap(), index);

    store
        .import_expected(&b"photo"[..], expected, 5, &owner("m1"))
        .unwrap();
    assert!(store.contains(&expected));
}

#[test]
fn compressed_result_is_reused_while_it_exists() {
    let (dir, mut store) = new_store();
    let original = hash_of(b"large original, never stored");
    assert!(matches!(
        store.record_compressed(original, hash_of(b"absent")),
        Err(StoreError::NotFound(_))
    ));
    let compressed = store.import(&b"small"[..], &owner("m1")).unwrap();
    store.record_compressed(original, compressed).unwrap();
    drop(store);

    let mut store = ContentStore::open(dir.path()).unwrap();
    assert_eq!(store.compressed_for(&original), Some(compressed));
    store.release(&compressed, &owner("m1")).unwrap();
    assert_eq!(store.compressed_for(&original), None);
    // Storing the same file again does not revive the forgotten pair.
    store.import(&b"small"[..], &owner("m2")).unwrap();
    assert_eq!(store.compressed_for(&original), None);
}

#[test]
fn unfinished_writes_are_cleaned_up_on_opening() {
    let (dir, mut store) = new_store();
    let hash = store.import(&b"kept"[..], &owner("m1")).unwrap();
    drop(store);
    fs::write(dir.path().join("tmp/import"), b"half a fi").unwrap();
    fs::write(dir.path().join("tmp/index"), b"half an ind").unwrap();

    let store = ContentStore::open(dir.path()).unwrap();
    assert_file_counts(dir.path(), 1);
    assert_eq!(store.reference_count(&hash), 1);
}

#[test]
fn file_stored_just_before_a_crash_can_be_adopted_or_removed() {
    let (dir, mut store) = new_store();
    let kept = store.import(&b"kept"[..], &owner("m1")).unwrap();
    drop(store);
    // The state after the file was renamed but before the index was written.
    for data in [&b"adopted"[..], b"unused"] {
        let name = hash_of(data).to_string();
        fs::write(dir.path().join("objects").join(name), data).unwrap();
    }

    let mut store = ContentStore::open(dir.path()).unwrap();
    assert!(!store.contains(&hash_of(b"adopted")));
    let adopted = store.import(&b"adopted"[..], &owner("m2")).unwrap();
    assert_eq!(store.remove_orphans().unwrap(), 1);
    assert_file_counts(dir.path(), 2);
    assert!(store.contains(&kept) && store.contains(&adopted));
}

#[test]
fn damaged_index_is_an_error_and_nothing_is_touched() {
    let (dir, mut store) = new_store();
    store.import(&b"precious"[..], &owner("m1")).unwrap();
    drop(store);
    let index = dir.path().join("index");
    let good = fs::read(&index).unwrap();
    fs::write(dir.path().join("tmp/import"), b"leftover").unwrap();

    let mut damaged: Vec<Vec<u8>> = (0..good.len()).map(|len| good[..len].to_vec()).collect();
    damaged.extend((0..good.len()).map(|position| {
        let mut bytes = good.clone();
        bytes[position] ^= 0x10;
        bytes
    }));
    for bytes in damaged {
        fs::write(&index, &bytes).unwrap();
        assert!(matches!(
            ContentStore::open(dir.path()),
            Err(StoreError::IndexCorrupt)
        ));
        assert_eq!(fs::read(&index).unwrap(), bytes);
    }
    fs::remove_file(&index).unwrap();
    assert!(matches!(
        ContentStore::open(dir.path()),
        Err(StoreError::IndexMissing)
    ));
    assert!(!index.exists());
    assert_eq!(files_in(&dir.path().join("objects")), 1);
    assert_eq!(files_in(&dir.path().join("tmp")), 1);

    fs::write(&index, &good).unwrap();
    let store = ContentStore::open(dir.path()).unwrap();
    assert_eq!(store.reference_count(&hash_of(b"precious")), 1);
}

#[test]
fn lost_or_damaged_file_is_noticed_and_repaired_by_importing() {
    let (_dir, mut store) = new_store();
    let hash = store.import(&b"video"[..], &owner("m1")).unwrap();
    let path = store.path(&hash).unwrap();

    fs::write(&path, b"wideo").unwrap();
    assert!(!store.verify(&hash).unwrap());

    fs::write(&path, b"vid").unwrap();
    store.import(&b"video"[..], &owner("m1")).unwrap();
    assert!(store.verify(&hash).unwrap());

    fs::remove_file(&path).unwrap();
    assert!(!store.contains(&hash));
    assert!(matches!(store.path(&hash), Err(StoreError::FileMissing(_))));
    store.import(&b"video"[..], &owner("m1")).unwrap();
    assert!(store.verify(&hash).unwrap());
    assert_eq!(store.reference_count(&hash), 1);
}

#[test]
fn store_cannot_be_opened_twice() {
    let (dir, store) = new_store();
    assert!(matches!(
        ContentStore::open(dir.path()),
        Err(StoreError::Locked)
    ));
    drop(store);
    assert!(ContentStore::open(dir.path()).is_ok());
}

#[test]
fn hashes_and_owner_ids_are_validated() {
    let hash = hash_of(b"x");
    assert_eq!(hash.to_string().parse(), Ok(hash));
    for bad in ["", "../../secret", &"g".repeat(64), &"a".repeat(63)] {
        assert!(bad.parse::<ContentHash>().is_err());
    }
    assert!(OwnerId::new("").is_err());
    assert!(OwnerId::new("a".repeat(MAX_OWNER_ID_LEN)).is_ok());
    assert!(OwnerId::new("a".repeat(MAX_OWNER_ID_LEN + 1)).is_err());
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]

    /// Compares the store with a plain map after random imports and releases.
    #[test]
    fn store_matches_a_simple_model(
        steps in prop::collection::vec((any::<bool>(), 0..4_u8, 0..3_u8), 0..25),
    ) {
        let (dir, mut store) = new_store();
        let mut model: BTreeMap<u8, BTreeSet<u8>> = BTreeMap::new();
        for (add, content, user) in steps {
            let name = owner(&user.to_string());
            if add {
                store.import(&[content][..], &name).unwrap();
                model.entry(content).or_default().insert(user);
            } else {
                store.release(&hash_of(&[content]), &name).unwrap();
                if let Some(users) = model.get_mut(&content) {
                    users.remove(&user);
                }
            }
        }
        model.retain(|_, users| !users.is_empty());
        drop(store);

        let store = ContentStore::open(dir.path()).unwrap();
        assert_file_counts(dir.path(), model.len());
        for content in 0..4 {
            let expected = model.get(&content).map_or(0, BTreeSet::len);
            prop_assert_eq!(store.reference_count(&hash_of(&[content])), expected);
        }
    }
}

/// Other programs, such as virus scanners, holding files of the store.
#[cfg(windows)]
mod files_in_use {
    use super::*;
    use std::{
        fs::{File, OpenOptions},
        os::windows::fs::OpenOptionsExt,
    };

    /// Opens a file so that nobody can delete or rename it meanwhile.
    fn hold(path: &Path) -> File {
        const SHARE_READ: u32 = 1;
        OpenOptions::new()
            .read(true)
            .share_mode(SHARE_READ)
            .open(path)
            .unwrap()
    }

    #[test]
    fn leftover_in_use_does_not_block_the_store() {
        let (dir, store) = new_store();
        drop(store);
        let leftover = dir.path().join("tmp").join("leftover");
        fs::write(&leftover, b"half").unwrap();
        let held = hold(&leftover);
        let mut store = ContentStore::open(dir.path()).unwrap();
        store.import(&b"photo"[..], &owner("m1")).unwrap();
        drop((store, held));

        ContentStore::open(dir.path()).unwrap();
        assert_file_counts(dir.path(), 1);
    }

    #[test]
    fn file_in_use_is_deleted_later() {
        let (dir, mut store) = new_store();
        let hash = store.import(&b"photo"[..], &owner("m1")).unwrap();
        let held = hold(&store.path(&hash).unwrap());
        assert_eq!(
            store.release(&hash, &owner("m1")).unwrap(),
            ReleaseOutcome::RemovalPending
        );
        assert!(!store.contains(&hash));
        drop(held);
        assert_eq!(store.remove_orphans().unwrap(), 1);
        assert_file_counts(dir.path(), 0);
    }

    #[test]
    fn briefly_held_index_does_not_fail_a_change() {
        let (dir, mut store) = new_store();
        let held = hold(&dir.path().join("index"));
        let release = thread::spawn(move || {
            thread::sleep(Duration::from_millis(50));
            drop(held);
        });
        store.import(&b"photo"[..], &owner("m1")).unwrap();
        release.join().unwrap();
    }
}
