//! A backup in a folder, a phone that is lost, and another one that takes over.

use std::{fs, path::Path, sync::Arc};

use connect_backup::{BackupSecret, LocalFolder, Phrase, Repository};
use connect_core::identity::{DeviceRecord, ProfileId};
use connect_net::{DeviceKey, RelayUrl};
use connect_store::{FileState, Store};
use tempfile::TempDir;

use super::{Phone, StoredMessage, alice_and_bob, database_key, device_key, launch, relay, until};
use crate::{
    BackupProgress, BackupSummary, CallSupport, Destination, Error, Event, FoundBackup, LostFiles,
    Restored,
};

const RECORD: &str = "device-record";

fn secret() -> BackupSecret {
    BackupSecret::from_bytes(&[3; 32])
}

pub(super) async fn back_up(phone: &Phone, disk: &TempDir) -> Result<BackupSummary, Error> {
    let folder = Arc::new(LocalFolder::create(disk.path()).unwrap());
    let messenger = &phone.messenger;
    messenger.back_up(folder, secret(), &[RECORD], |_| {}).await
}

fn find(disk: &TempDir, secret: &BackupSecret) -> Result<FoundBackup, connect_backup::Error> {
    let folder = Arc::new(LocalFolder::open(disk.path()).unwrap());
    FoundBackup::open(folder, secret)
}

fn restore(disk: &TempDir, dir: &TempDir, lost_files: LostFiles) -> Result<Restored, Error> {
    let destination = Destination {
        database: dir.path().join("db"),
        database_key: database_key(),
        files: dir.path().join("files"),
    };
    find(disk, &secret())?.restore(&destination, lost_files, &|_| {})
}

/// Restores the backup of the profile 1 on another device and starts there.
pub(super) async fn replacement(disk: &TempDir, device: u8, relay: &RelayUrl) -> Phone {
    let dir = tempfile::tempdir().unwrap();
    let restored = restore(disk, &dir, LostFiles::Refuse).unwrap();
    assert_eq!(restored.lost_files, 0);
    drop(restored);
    let found = find(disk, &secret()).unwrap();
    let record = found
        .issue_record(device_key(device, relay).node_id())
        .unwrap();
    let (seed, generation, name) = (1, record.generation(), "Alice");
    let calls = Some(CallSupport::default());
    let parts = (seed, device, generation, name);
    let (messenger, events) = launch(parts, calls.clone(), None, relay, &dir).await;
    Phone {
        seed,
        device,
        generation,
        name,
        calls,
        beacon: None,
        relay: relay.clone(),
        dir,
        messenger,
        events,
    }
}

fn objects(disk: &TempDir) -> Vec<std::path::PathBuf> {
    let entries = fs::read_dir(disk.path().join("connect-backup")).unwrap();
    entries.map(|entry| entry.unwrap().path()).collect()
}

fn is_part(path: &Path) -> bool {
    path.file_name().unwrap().len() == 64
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lost_phone_is_replaced() {
    let (relay, _server) = relay().await;
    let (mut lost, bob) = alice_and_bob(&relay).await;
    // More than one part of a backup holds.
    let photo: Vec<u8> = (0..9_000_000_u32).map(|n| n.to_le_bytes()[1]).collect();
    lost.send_file(bob.id(), &photo).await;
    bob.until_file(lost.id(), FileState::Available).await;
    bob.say(lost.id(), "What a photo").await;
    until("the answer", async || lost.texts(bob.id()).await.len() == 2).await;
    bob.stop().await;
    lost.say(bob.id(), "Still on its way").await;

    let disk = tempfile::tempdir().unwrap();
    back_up(&lost, &disk).await.unwrap();
    let before = lost.conversation(bob.id()).await;
    lost.stop().await;

    let mut bob = bob;
    bob.start().await;
    let new = replacement(&disk, 9, &relay).await;
    assert_eq!(new.id(), lost.id());
    assert_ne!(new.record().node(), lost.record().node());
    let after = new.conversation(bob.id()).await;
    assert_eq!(after.len(), 3);
    assert_eq!(after[0], before[0]);
    let hash = after[0].content.attachments[0].hash;
    let path = new.messenger.file_path(hash).await.unwrap();
    let is_same = fs::read(path).unwrap() == photo;
    assert!(is_same);

    // The contact learns about the new phone and gets what was in the queue.
    until("the waiting message", async || {
        bob.texts(new.id()).await.last().unwrap() == "Still on its way"
    })
    .await;
    bob.say(new.id(), "Welcome back").await;
    until("the answer", async || {
        new.texts(bob.id()).await.last().unwrap() == "Welcome back"
    })
    .await;

    // The lost phone comes on again.
    lost.start().await;
    lost.until_event(|event| *event == Event::Locked).await;
    assert!(lost.messenger.is_locked() && !new.messenger.is_locked());
    assert!(matches!(back_up(&lost, &disk).await, Err(Error::Locked)));
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_changes_are_written_again() {
    let (relay, _server) = relay().await;
    let (phone, bob) = alice_and_bob(&relay).await;
    bob.stop().await;
    phone.send_file(bob.id(), &vec![7; 1_000_000]).await;
    let disk = tempfile::tempdir().unwrap();
    let first = back_up(&phone, &disk).await.unwrap();
    assert!(first.written_bytes > 1_000_000);

    phone.say(bob.id(), "One more").await;
    let second = back_up(&phone, &disk).await.unwrap();
    assert!(second.written_bytes > 0 && second.written_bytes < 100_000);

    // The same file in another message takes no more room.
    phone.send_file(bob.id(), &vec![7; 1_000_000]).await;
    let third = back_up(&phone, &disk).await.unwrap();
    assert!(third.written_bytes < 100_000);
    let dir = tempfile::tempdir().unwrap();
    let restored = restore(&disk, &dir, LostFiles::Refuse).unwrap();
    assert_eq!(restored.store.file_uses().unwrap().len(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_phone_that_was_replaced_leaves_the_backup_alone() {
    let (relay, _server) = relay().await;
    let (lost, bob) = alice_and_bob(&relay).await;
    bob.stop().await;
    let disk = tempfile::tempdir().unwrap();
    back_up(&lost, &disk).await.unwrap();
    let new = replacement(&disk, 9, &relay).await;
    new.say(bob.id(), "From the new phone").await;
    back_up(&new, &disk).await.unwrap();

    // It has met nobody and does not know yet.
    assert!(!lost.messenger.is_locked());
    let refused = back_up(&lost, &disk).await;
    assert!(matches!(
        refused,
        Err(Error::Backup(connect_backup::Error::OtherDevice))
    ));
    let dir = tempfile::tempdir().unwrap();
    let store = restore(&disk, &dir, LostFiles::Refuse).unwrap().store;
    let found = store.search("new phone", None, None, 1).unwrap();
    assert_eq!(found.len(), 1);
    // The next replacement is newer than this one.
    let next = find(&disk, &secret()).unwrap();
    let next = next.issue_record(device_key(10, &relay).node_id()).unwrap();
    assert!(next.generation() > new.generation);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_backup_says_nothing_about_the_device() {
    let (relay, _server) = relay().await;
    let (phone, _bob) = alice_and_bob(&relay).await;
    let record = phone.record().encode();
    phone
        .write(move |store| store.set_setting(RECORD, &record))
        .await;
    let disk = tempfile::tempdir().unwrap();
    back_up(&phone, &disk).await.unwrap();

    let folder = Arc::new(LocalFolder::open(disk.path()).unwrap());
    let repository = Repository::open(folder, &secret()).unwrap();
    let content = repository.latest().unwrap().content;
    let device = device_key(phone.device, &relay);
    let node = *device.node_id().as_bytes();
    let mut pieces = Vec::new();
    for blob in &content.conversations {
        pieces.extend_from_slice(&repository.read(*blob).unwrap());
    }
    let contains = |bytes: &[u8]| pieces.windows(bytes.len()).any(|part| part == bytes);
    assert!(!contains(&node) && !contains(device.secret_bytes().as_slice()));
    // The search would have found it: the contact's device has to be there.
    assert!(contains(device_key(2, &relay).node_id().as_bytes()));
}

#[tokio::test(flavor = "multi_thread")]
async fn damage_is_reported_and_files_can_be_given_up() {
    let (relay, _server) = relay().await;
    let (phone, bob) = alice_and_bob(&relay).await;
    let mine = phone.send_file(bob.id(), &vec![1; 300_000]).await;
    bob.send_file(phone.id(), &vec![2; 300_000]).await;
    until("both files", async || {
        let messages = phone.conversation(bob.id()).await;
        let is_there = |message: &StoredMessage| message.file_states == [FileState::Available];
        messages.len() == 2 && messages.iter().all(is_there)
    })
    .await;
    let disk = tempfile::tempdir().unwrap();
    back_up(&phone, &disk).await.unwrap();
    let wrong = Phrase::generate().unwrap().secret();
    let error = find(&disk, &wrong).unwrap_err();
    assert!(matches!(error, connect_backup::Error::WrongPhrase));

    let is_large = |path: &&std::path::PathBuf| fs::metadata(path).unwrap().len() > 300_000;
    let all = objects(&disk);
    let files: Vec<_> = all.iter().filter(is_large).collect();
    assert_eq!(files.len(), 2);
    fs::remove_file(files[0]).unwrap();
    let mut content = fs::read(files[1]).unwrap();
    content[1000] ^= 1;
    fs::write(files[1], content).unwrap();

    let dir = tempfile::tempdir().unwrap();
    let error = restore(&disk, &dir, LostFiles::Refuse).unwrap_err();
    assert!(matches!(error, Error::BackupFileDamaged));
    let dir = tempfile::tempdir().unwrap();
    let Restored { store, lost_files } = restore(&disk, &dir, LostFiles::Skip).unwrap();
    assert_eq!(lost_files, 2);
    for used in store.file_uses().unwrap() {
        let expected = if used.message == mine {
            FileState::Failed
        } else {
            // Asked for again as soon as the contact is online.
            FileState::Waiting
        };
        assert_eq!(used.state, expected);
    }

    // Without a part of the conversations nothing is restored, whatever is allowed.
    let small = all
        .iter()
        .find(|path| is_part(path) && !files.contains(path));
    fs::remove_file(small.unwrap()).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let error = restore(&disk, &dir, LostFiles::Skip).unwrap_err();
    let missing = connect_backup::Error::Missing;
    assert_eq!(error.to_string(), missing.to_string());
    assert!(!dir.path().join("db").exists());

    // The next backup writes what is missing.
    back_up(&phone, &disk).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn progress_reaches_the_end_and_bad_files_stay_out() {
    let (relay, _server) = relay().await;
    let (phone, bob) = alice_and_bob(&relay).await;
    bob.stop().await;
    let bad = phone.send_file(bob.id(), &vec![1; 50_000]).await;
    phone.send_file(bob.id(), &vec![2; 50_000]).await;
    let uses = phone.messenger.read(Store::file_uses).await.unwrap();
    let hash = uses.iter().find(|used| used.message == bad).unwrap().hash;
    fs::write(phone.object(&hash), vec![9; 50_000]).unwrap();

    let disk = tempfile::tempdir().unwrap();
    let folder = Arc::new(LocalFolder::create(disk.path()).unwrap());
    let (sender, receiver) = std::sync::mpsc::channel();
    let report = move |progress| sender.send(progress).unwrap();
    let written = phone.messenger.back_up(folder, secret(), &[], report);
    let summary = written.await.unwrap();
    assert_eq!(summary.unreadable_files, 1);
    let all: Vec<BackupProgress> = receiver.into_iter().collect();
    let last = all.last().unwrap();
    assert!(last.done == last.total && last.total > 100_000);
    assert!(all.is_sorted_by_key(|progress| progress.done));
    let dir = tempfile::tempdir().unwrap();
    let restored = restore(&disk, &dir, LostFiles::Refuse).unwrap();
    assert_eq!(restored.lost_files, 0);
}

/// What contacts know must always be older than a restored device.
#[test]
fn a_restored_record_is_newer_than_what_the_backup_knows() {
    let key = super::profile_key(1);
    let node = DeviceKey::from_secret_bytes(&[9; 32]).node_id();
    let generation = |known, backed_up_at, now| {
        let issued = DeviceRecord::issue_after_restore(&key, node, known, backed_up_at, now);
        issued.map(|record| record.generation())
    };
    let owner: ProfileId = key.public();
    assert_eq!(owner, super::profile_key(1).public());
    // The profile may have moved several times after the backup.
    assert!(generation(1, 1000, 2000).unwrap() > 1 + 100);
    // Restored twice from the same backup.
    assert!(generation(1, 1000, 2001).unwrap() > generation(1, 1000, 2000).unwrap());
    // The clock of the new device is behind.
    assert_eq!(generation(1, 1000, 5), Ok(1001));
    assert_eq!(generation(3000, 1000, 2000), Ok(3001));
    assert!(generation(u64::MAX, 1000, 2000).is_err());
}
