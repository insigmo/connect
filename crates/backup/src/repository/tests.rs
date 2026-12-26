use std::{
    collections::BTreeMap,
    io::{Cursor, ErrorKind},
    sync::{Mutex, MutexGuard},
};

use proptest::prelude::*;

use super::*;
use crate::{Entry, Phrase};

type Objects = BTreeMap<String, Vec<u8>>;

const PROFILE: [u8; 32] = [7; 32];

/// A storage in memory that can fail after a number of writes.
#[derive(Debug, Default)]
struct Memory {
    objects: Mutex<Objects>,
    /// Names in the order in which they were written.
    written: Mutex<Vec<String>>,
    writes_left: Mutex<Option<usize>>,
    refuses_removal: bool,
}

impl Memory {
    fn objects(&self) -> MutexGuard<'_, Objects> {
        self.objects.lock().unwrap()
    }

    fn fail_after(&self, writes: Option<usize>) {
        *self.writes_left.lock().unwrap() = writes;
    }

    fn take_written(&self) -> Vec<String> {
        std::mem::take(&mut self.written.lock().unwrap())
    }

    fn parts(&self) -> Vec<String> {
        let objects = self.objects();
        let parts = objects.keys().filter(|name| name.len() == 64);
        parts.cloned().collect()
    }
}

impl Storage for Memory {
    fn list(&self) -> io::Result<Vec<Entry>> {
        let objects = self.objects();
        let entry = |(name, content): (&String, &Vec<u8>)| Entry {
            name: name.clone(),
            size: content.len() as u64,
        };
        Ok(objects.iter().map(entry).collect())
    }

    fn read(&self, name: &str, max_len: u64) -> io::Result<Option<Vec<u8>>> {
        let mut found = self.objects().get(name).cloned();
        if let Some(content) = &mut found {
            content.truncate(usize::try_from(max_len).unwrap());
        }
        Ok(found)
    }

    fn write(&self, name: &str, content: &[u8]) -> io::Result<()> {
        if let Some(left) = &mut *self.writes_left.lock().unwrap() {
            *left = left.checked_sub(1).ok_or(ErrorKind::StorageFull)?;
        }
        self.written.lock().unwrap().push(name.to_owned());
        self.objects().insert(name.to_owned(), content.to_vec());
        Ok(())
    }

    fn remove(&self, name: &str) -> io::Result<()> {
        if self.refuses_removal {
            return Err(ErrorKind::PermissionDenied.into());
        }
        self.objects().remove(name);
        Ok(())
    }
}

fn secret(seed: u8) -> BackupSecret {
    BackupSecret::from_bytes(&[seed; 32])
}

fn noise(len: usize, seed: u8) -> Vec<u8> {
    let mut content = vec![0; len];
    let mut hasher = blake3::Hasher::new();
    hasher.update(&[seed]).finalize_xof().fill(&mut content);
    content
}

/// Writes a backup with these pieces of conversations and files.
fn back_up(
    storage: &Arc<Memory>,
    conversations: &[&[u8]],
    files: &[&[u8]],
) -> Result<Summary, Error> {
    let repository = Repository::open_or_create(storage.clone(), &secret(1))?;
    let mut writer = repository.writer(&PROFILE, 1)?;
    let mut add = |contents: &[&[u8]]| {
        let blobs = contents.iter().map(|content| {
            let blob = BlobRef::of(content);
            writer.add(blob, Cursor::new(content)).map(|()| blob)
        });
        blobs.collect::<Result<Vec<_>, _>>()
    };
    let (conversations, files) = (add(conversations)?, add(files)?);
    writer.commit(1000, conversations, files)
}

/// Everything in the newest backup.
fn restore(storage: &Arc<Memory>) -> Result<(u64, Vec<Vec<u8>>), Error> {
    let repository = Repository::open(storage.clone(), &secret(1))?;
    let Backup { sequence, content } = repository.latest()?;
    assert_eq!(*content.profile, PROFILE);
    let blobs = content.conversations.iter().chain(&content.files);
    let blobs = blobs.map(|blob| repository.read(*blob).map(|content| content.to_vec()));
    Ok((sequence, blobs.collect::<Result<_, _>>()?))
}

#[test]
fn a_backup_comes_back_as_it_was() {
    let storage = Arc::new(Memory::default());
    // One that needs several parts, one that fills a part exactly, and small ones.
    let large = noise(PART_LEN + 5, 1);
    let exact = noise(PART_LEN, 2);
    let summary = back_up(&storage, &[b"chat", b"more"], &[&large, &exact, b""]).unwrap();
    assert_eq!((summary.sequence, summary.written_parts), (1, 5));
    let expected = [b"chat".to_vec(), b"more".to_vec(), large, exact, Vec::new()];
    let (sequence, contents) = restore(&storage).unwrap();
    // Without the comparison's own message, which would print megabytes.
    assert!(sequence == 1 && contents == expected);
}

#[test]
fn only_changes_are_written_and_the_unneeded_is_removed() {
    let storage = Arc::new(Memory::default());
    back_up(&storage, &[b"one", b"two"], &[b"photo"]).unwrap();
    storage.take_written();

    let same = back_up(&storage, &[b"one", b"two"], &[b"photo"]).unwrap();
    assert_eq!(same.written_parts, 0);
    assert_eq!(storage.take_written(), [manifest_name(2)]);

    let next = back_up(&storage, &[b"one", b"two, changed"], &[b"photo"]).unwrap();
    assert_eq!(next.written_parts, 1);
    assert_eq!(storage.parts().len(), 3);
    let (sequence, contents) = restore(&storage).unwrap();
    assert_eq!(sequence, 3);
    assert_eq!(contents, [&b"one"[..], b"two, changed", b"photo"]);
    let manifests = storage.objects().keys().filter(|n| is_manifest(n)).count();
    assert_eq!(manifests, 1);
}

fn is_manifest(name: &str) -> bool {
    sequence_of(name).is_some()
}

#[test]
fn an_interruption_at_any_point_leaves_the_last_backup() {
    let storage = Arc::new(Memory::default());
    back_up(&storage, &[b"old"], &[b"photo"]).unwrap();
    let new: [&[u8]; 3] = [b"new", b"newer", b"newest"];
    let mut attempts = 0;
    storage.take_written();
    loop {
        // Every attempt gets one object further and then fails.
        storage.fail_after(Some(1));
        let result = back_up(&storage, &new, &[b"photo"]);
        storage.fail_after(None);
        attempts += 1;
        let (_, contents) = restore(&storage).unwrap();
        if let Ok(summary) = result {
            assert_eq!(summary.sequence, 2);
            assert_eq!(contents, [&b"new"[..], b"newer", b"newest", b"photo"]);
            break;
        }
        assert!(matches!(result, Err(Error::Storage(_))));
        assert_eq!(contents, [&b"old"[..], b"photo"]);
    }
    // Three parts and the manifest, and nothing twice.
    assert_eq!(attempts, 4);
    assert_eq!(storage.take_written().len(), 4);
    assert_eq!(storage.parts().len(), 4);
}

#[test]
fn a_first_backup_that_never_finished_is_none() {
    let storage = Arc::new(Memory::default());
    let open = || Repository::open(storage.clone(), &secret(1)).map(|_| ());
    assert!(matches!(open(), Err(Error::NoBackup)));
    storage.fail_after(Some(2));
    assert!(back_up(&storage, &[b"one", b"two"], &[]).is_err());
    assert!(matches!(restore(&storage), Err(Error::NoBackup)));
    storage.fail_after(None);
    back_up(&storage, &[b"one", b"two"], &[]).unwrap();
    assert_eq!(restore(&storage).unwrap().0, 1);
}

#[test]
fn what_could_not_be_removed_does_no_harm() {
    let storage = Arc::new(Memory {
        refuses_removal: true,
        ..Memory::default()
    });
    back_up(&storage, &[b"old"], &[]).unwrap();
    back_up(&storage, &[b"new"], &[]).unwrap();
    assert_eq!(storage.objects().len(), 5);
    assert_eq!(restore(&storage).unwrap(), (2, vec![b"new".to_vec()]));
}

#[test]
fn another_phrase_is_told_from_damage() {
    let storage = Arc::new(Memory::default());
    back_up(&storage, &[b"chat"], &[]).unwrap();
    let before = storage.objects().clone();
    let other = Phrase::generate().unwrap().secret();
    for opened in [
        Repository::open(storage.clone(), &other),
        Repository::open_or_create(storage.clone(), &other),
    ] {
        assert!(matches!(opened, Err(Error::WrongPhrase)));
    }
    let is_same = *storage.objects() == before;
    assert!(is_same);

    let change = |change: &dyn Fn(&mut Vec<u8>)| {
        let mut header = before[HEADER].clone();
        change(&mut header);
        storage.objects().insert(HEADER.into(), header);
        Repository::open_or_create(storage.clone(), &secret(1)).map(|_| ())
    };
    for index in [0, MAGIC.len() + 1, VERSION_END, ID_END, CHECK_END] {
        let result = change(&|header| header[index] ^= 1);
        let is_right = match index {
            // The high byte of the version.
            9 => matches!(result, Err(Error::NewerVersion { found: 257 })),
            _ => matches!(result, Err(Error::Damaged)),
        };
        assert!(is_right, "{index}: {result:?}");
    }
    assert!(matches!(change(&Vec::clear), Err(Error::Damaged)));
    assert!(matches!(change(&|h| h.push(0)), Err(Error::Damaged)));
    assert!(change(&|_| {}).is_ok());
    // Without the header nothing can be read, and nothing is written over it.
    storage.objects().remove(HEADER);
    let opened = Repository::open_or_create(storage.clone(), &secret(1));
    assert!(matches!(opened, Err(Error::Missing)));
    assert!(!storage.objects().contains_key(HEADER));
}

#[test]
fn every_manipulated_object_is_noticed() {
    let storage = Arc::new(Memory::default());
    back_up(&storage, &[b"chat", b"more"], &[b"photo"]).unwrap();
    let before = storage.objects().clone();
    let names: Vec<_> = before.keys().filter(|name| *name != HEADER).collect();
    assert_eq!(names.len(), 4);
    let restore_with = |change: &dyn Fn(&mut Objects)| {
        let mut objects = before.clone();
        change(&mut objects);
        *storage.objects() = objects;
        restore(&storage).map(|_| ())
    };
    for name in &names {
        let len = before[*name].len();
        for index in [0, NONCE_LEN, len / 2, len - 1] {
            let result = restore_with(&|o| o.get_mut(*name).unwrap()[index] ^= 1);
            assert!(matches!(result, Err(Error::Damaged)), "{name} {index}");
        }
        for len in [0, 10, len / 2, len - 1] {
            let result = restore_with(&|o| o.get_mut(*name).unwrap().truncate(len));
            assert!(matches!(result, Err(Error::Damaged)), "{name} {len}");
        }
        let result = restore_with(&|o| o.get_mut(*name).unwrap().push(0));
        assert!(matches!(result, Err(Error::Damaged)), "{name} longer");
        let result = restore_with(&|o| drop(o.remove(*name)));
        // Without its only manifest there is no backup.
        let is_right = match result {
            Err(Error::NoBackup) => is_manifest(name),
            Err(Error::Missing) => !is_manifest(name),
            _ => false,
        };
        assert!(is_right, "{name} missing");
        for other in names.iter().filter(|other| other != &name) {
            let result = restore_with(&|o| drop(o.insert((*name).clone(), before[*other].clone())));
            assert!(matches!(result, Err(Error::Damaged)), "{other} as {name}");
        }
    }
}

#[test]
fn parts_of_one_file_cannot_be_exchanged() {
    let storage = Arc::new(Memory::default());
    back_up(&storage, &[], &[&noise(2 * PART_LEN, 1)]).unwrap();
    let names = storage.parts();
    let content = |name: &String| storage.objects()[name].clone();
    let contents: Vec<_> = names.iter().rev().map(content).collect();
    storage.objects().extend(names.into_iter().zip(contents));
    assert!(matches!(restore(&storage), Err(Error::Damaged)));
}

#[test]
fn older_objects_are_not_taken_for_newer_ones() {
    let storage = Arc::new(Memory::default());
    back_up(&storage, &[b"old"], &[]).unwrap();
    let old = storage.objects().clone();
    back_up(&storage, &[b"new"], &[]).unwrap();
    let new = storage.objects().clone();
    // An old manifest under the name of the new one, even with all its parts.
    let mut mixed = old.clone();
    let manifest = mixed.remove(&manifest_name(1)).unwrap();
    mixed.insert(manifest_name(2), manifest.clone());
    *storage.objects() = mixed;
    assert!(matches!(restore(&storage), Err(Error::Damaged)));
    // An old one next to the new one does not count.
    *storage.objects() = new;
    storage.objects().insert(manifest_name(1), manifest);
    assert_eq!(restore(&storage).unwrap(), (2, vec![b"new".to_vec()]));
    // The object of another backup with the same phrase.
    let other = Arc::new(Memory::default());
    back_up(&other, &[b"new"], &[]).unwrap();
    back_up(&other, &[b"new"], &[]).unwrap();
    let foreign = other.objects()[&manifest_name(2)].clone();
    storage.objects().insert(manifest_name(2), foreign);
    assert!(matches!(restore(&storage), Err(Error::Damaged)));
}

#[test]
fn a_damaged_backup_is_replaced_by_the_next_one() {
    let storage = Arc::new(Memory::default());
    back_up(&storage, &[b"one"], &[b"photo"]).unwrap();
    for content in storage.objects().values_mut().filter(|c| c.len() > 200) {
        content.truncate(100);
    }
    assert!(restore(&storage).is_err());
    let summary = back_up(&storage, &[b"one"], &[b"photo"]).unwrap();
    assert_eq!((summary.sequence, summary.written_parts), (2, 2));
    assert_eq!(restore(&storage).unwrap().1, [&b"one"[..], b"photo"]);
}

#[test]
fn only_the_newest_device_of_the_same_profile_may_write() {
    let storage = Arc::new(Memory::default());
    let repository = Repository::open_or_create(storage.clone(), &secret(1)).unwrap();
    let writer = |profile, generation| repository.writer(&[profile; 32], generation);
    let lost = writer(7, 3).unwrap();
    let new = writer(7, 4).unwrap();
    new.commit(1, Vec::new(), Vec::new()).unwrap();
    // It had begun before.
    let late = lost.commit(2, Vec::new(), Vec::new());
    assert!(matches!(late, Err(Error::ChangedMeanwhile)));
    assert!(matches!(writer(7, 3), Err(Error::OtherDevice)));
    assert!(matches!(writer(8, 4), Err(Error::OtherProfile)));
    assert_eq!(repository.latest().unwrap().content.generation, 4);
    assert!(writer(7, 4).is_ok() && writer(7, 5).is_ok());
}

#[test]
fn content_that_is_not_what_it_claims_is_never_stored() {
    let storage = Arc::new(Memory::default());
    let repository = Repository::open_or_create(storage.clone(), &secret(1)).unwrap();
    let mut writer = repository.writer(&PROFILE, 1).unwrap();
    let blob = BlobRef::of(b"right");
    let added = writer.add(blob, Cursor::new(b"wrong"));
    assert!(matches!(added, Err(Error::SourceDamaged)));
    let wrong_len = BlobRef { len: 6, ..blob };
    let added = writer.add(wrong_len, Cursor::new(b"right"));
    assert!(matches!(added, Err(Error::SourceDamaged)));
    assert!(storage.parts().is_empty());
    let committed = writer.commit(1, vec![blob], Vec::new());
    assert!(matches!(committed, Err(Error::Missing)));
}

/// The storage must not learn what is in the backup.
#[test]
fn nothing_readable_is_stored() {
    let storage = Arc::new(Memory::default());
    let text = b"a secret message that must not be readable";
    back_up(&storage, &[text], &[]).unwrap();
    let hash = ContentHash::from(blake3::hash(text));
    for (name, content) in &*storage.objects() {
        assert_ne!(*name, hash.to_string());
        for known in [&text[..], &PROFILE, hash.as_bytes(), secret(1).as_bytes()] {
            assert!(!content.windows(known.len()).any(|part| part == known));
        }
        assert!(name == HEADER || content.len() == sealed_len(0), "{name}");
    }
    // The same content is encrypted differently in another backup.
    let other = Arc::new(Memory::default());
    back_up(&other, &[text], &[]).unwrap();
    assert_ne!(storage.parts(), other.parts());
    let repository = Repository::open(storage.clone(), &secret(1)).unwrap();
    let shown = format!("{:?}", repository.latest().unwrap());
    assert!(!shown.contains("7, 7"), "{shown}");
}

#[test]
fn a_full_part_needs_no_padding() {
    assert_eq!(sealed_len(PART_LEN), 8 * 1024 * 1024 + NONCE_LEN + TAG_LEN);
    assert_eq!(sealed_len(0), MIN_PADDED_LEN + NONCE_LEN + TAG_LEN);
}

proptest! {
    #[test]
    fn padding_is_small_and_leaves_few_sizes(len in MIN_PADDED_LEN..=PART_LEN) {
        let padded = padded_len(len);
        prop_assert!(padded >= len && (padded - len) * 100 <= len * 12);
        prop_assert_eq!(padded_len(padded), padded);
        // Only the leading bits stay.
        prop_assert!(padded.ilog2() - padded.trailing_zeros() <= 5);
    }
}
