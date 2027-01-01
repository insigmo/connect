//! From the phrase to a restored profile, as the user goes through it.

use connect_messenger::storage::Phrase;

use super::*;
use crate::{
    app::backup::{FindDto, PhraseDto},
    secrets::SecretStorage,
};

/// Makes a phrase, confirms it and chooses a folder.
async fn prepare(computer: &Computer, disk: &TempDir) -> String {
    let PhraseDto { words, repeated } = computer.app.new_phrase().unwrap();
    let typed = repeated.map(|index| format!(" {} ", words[index].to_uppercase()));
    let confirmed = computer.app.confirm_phrase(typed.to_vec().into()).await;
    confirmed.unwrap();
    let chosen = computer.app.set_backup_folder(disk.path().to_owned()).await;
    chosen.unwrap();
    words.join(" ")
}

async fn find(computer: &Computer, disk: &TempDir, phrase: &str) -> Result<FindDto, Code> {
    computer.app.set_restore_folder(disk.path().to_owned());
    computer.app.find_backup(phrase.to_owned().into()).await
}

fn profile_folder(computer: &Computer) -> PathBuf {
    computer.dir.path().join("profile")
}

#[tokio::test(flavor = "multi_thread")]
async fn a_profile_comes_back_on_another_computer() {
    let (relays, _server) = relay().await;
    let (mut old, bob) = (
        Computer::new("Ира", &relays).await,
        Computer::new("Боб", &relays).await,
    );
    let (id, bob_id) = introduce(&old, &bob).await;
    old.say(&bob_id, "Привет").await;
    until("the message", async || !bob.texts(&id).await.is_empty()).await;

    let nothing = old.app.backup().await.unwrap();
    assert!(!nothing.has_phrase && nothing.folder.is_none() && nothing.last.is_none());
    assert_eq!(old.app.back_up().await, Err(Code::NoPhrase));
    let disk = tempfile::tempdir().unwrap();
    let phrase = prepare(&old, &disk).await;
    let last = old.app.back_up().await.unwrap();
    let state = old.app.backup().await.unwrap();
    assert!(state.has_phrase && state.folder.is_some());
    assert_eq!(state.last, Some(last));

    let mut new = Computer::empty(&relays).await;
    let found = find(&new, &disk, &phrase).await.unwrap();
    let FindDto::Found { created_at, size } = found else {
        panic!("the phrase is right");
    };
    assert!(created_at == last.at && size > 0);
    assert_eq!(new.app.status(), Status::New);
    assert_eq!(new.app.restore_backup(false).await, Ok(0));
    assert_eq!(new.app.status(), Status::Ready { locked: false });
    let settings = new.app.settings().await.unwrap();
    assert_eq!((settings.id, settings.name), (id.clone(), "Ира".into()));
    assert_eq!(new.texts(&bob_id).await, ["Привет"]);

    // Bob learns about the new device, and the old one that it is not the one any more.
    new.say(&bob_id, "Я на новом компьютере").await;
    until("the message from the new device", async || {
        bob.texts(&id).await.last().unwrap() == "Я на новом компьютере"
    })
    .await;
    until("the old device to lock", async || {
        let _ = old.app.retry_now().await;
        old.app.status() == Status::Ready { locked: true }
    })
    .await;
    assert_eq!(old.app.back_up().await, Err(Code::Locked));
    assert!(matches!(old.app.new_phrase(), Err(Code::Locked)));

    // The new device goes on with the same backup, also after a restart.
    new.app.stop().await;
    new.start_again().await;
    assert_eq!(new.app.status(), Status::Ready { locked: false });
    assert_eq!(new.texts(&bob_id).await.len(), 2);
    new.app.back_up().await.unwrap();
    for name in ["restoring", "restored"] {
        assert!(!profile_folder(&new).join(name).exists());
    }
    old.start_again().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_phrase_counts_only_after_it_was_repeated() {
    let computer = Computer::new("Ира", &Relays::None).await;
    let app = &computer.app;
    let PhraseDto { words, repeated } = app.new_phrase().unwrap();
    assert_eq!(words.len(), 12);
    assert!(repeated.is_sorted() && repeated[0] != repeated[1] && repeated[1] != repeated[2]);
    for bad in [vec![], vec!["legal".into()], vec![String::new(); 3]] {
        assert_eq!(app.confirm_phrase(bad.into()).await, Err(Code::WrongWords));
    }
    assert!(!app.backup().await.unwrap().has_phrase);
    app.forget_phrase();
    let right: Vec<_> = repeated.map(|index| words[index].to_owned()).to_vec();
    assert!(app.confirm_phrase(right.into()).await.is_err());

    let disk = tempfile::tempdir().unwrap();
    let phrase = prepare(&computer, &disk).await;
    app.back_up().await.unwrap();
    // The phrase is kept nowhere. What follows from it is in the database, which
    // is encrypted, and not in the key storage or the folder.
    let secret = *Phrase::parse(&phrase).unwrap().secret().as_bytes();
    let entries = computer.storage.entries.lock().unwrap().clone();
    let holds = |content: &[u8], part: &[u8]| content.windows(part.len()).any(|w| w == part);
    assert!(entries.values().all(|entry| !holds(entry, &secret)));
    let words: Vec<_> = phrase.split(' ').collect();
    let pair = words[..2].join(" ");
    assert!(entries.values().all(|entry| !holds(entry, pair.as_bytes())));
    for entry in fs::read_dir(profile_folder(&computer)).unwrap() {
        let path = entry.unwrap().path();
        // The lock cannot be read while the app runs.
        if path.is_file() && !path.ends_with("lock") {
            let content = fs::read(&path).unwrap_or_default();
            assert!(!holds(&content, &secret) && !holds(&content, pair.as_bytes()));
        }
    }

    // Another phrase needs another folder.
    let PhraseDto { words, repeated } = app.new_phrase().unwrap();
    let right: Vec<_> = repeated.map(|index| words[index].to_owned()).to_vec();
    app.confirm_phrase(right.into()).await.unwrap();
    let state = app.backup().await.unwrap();
    assert!(state.folder.is_none() && state.last.is_none());
    let same = app.set_backup_folder(disk.path().to_owned()).await;
    assert_eq!(same, Err(Code::WrongPhrase));
    assert_eq!(app.back_up().await, Err(Code::NoBackupFolder));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_restore_leaves_the_app_as_it_was() {
    let owner = Computer::new("Ира", &Relays::None).await;
    let disk = tempfile::tempdir().unwrap();
    let phrase = prepare(&owner, &disk).await;
    let new = Computer::empty(&Relays::None).await;
    assert_eq!(new.app.restore_backup(false).await, Err(Code::NoBackup));
    assert_eq!(find(&new, &disk, &phrase).await, Err(Code::NoBackup));
    owner.app.back_up().await.unwrap();

    let empty = tempfile::tempdir().unwrap();
    assert_eq!(find(&new, &empty, &phrase).await, Err(Code::NoBackup));
    let gone = empty.path().join("gone");
    new.app.set_restore_folder(gone);
    let missing = new.app.find_backup(phrase.clone().into()).await;
    assert_eq!(missing, Err(Code::NoBackup));
    let other = Phrase::generate().unwrap().words().join(" ");
    assert_eq!(find(&new, &disk, &other).await, Err(Code::WrongPhrase));
    assert_eq!(find(&new, &disk, "one two").await, Err(Code::WordCount));
    let misspelt = phrase.replacen(' ', "x ", 1);
    let number = 1;
    assert_eq!(
        find(&new, &disk, &misspelt).await,
        Ok(FindDto::UnknownWord { number })
    );

    find(&new, &disk, &phrase).await.unwrap();
    let mut parts = Vec::new();
    for entry in fs::read_dir(disk.path().join("connect-backup")).unwrap() {
        let path = entry.unwrap().path();
        if path.file_name().unwrap().len() == 64 {
            parts.push((path.clone(), fs::read(&path).unwrap()));
            fs::write(&path, b"damaged").unwrap();
        }
    }
    let failed = new.app.restore_backup(true).await;
    assert_eq!(failed, Err(Code::BackupDamaged));
    assert_eq!(new.app.status(), Status::New);
    assert!(new.storage.entries.lock().unwrap().is_empty());
    assert!(!profile_folder(&new).join("restoring").exists());

    // Afterwards both ways are still open.
    for (path, content) in parts {
        fs::write(path, content).unwrap();
    }
    assert_eq!(new.app.restore_backup(false).await, Ok(0));
    let again = new.app.restore_backup(false).await;
    assert_eq!(again, Err(Failure::Internal.into()));
}

/// The app can be ended while the finished profile is moved to its place.
#[tokio::test(flavor = "multi_thread")]
async fn an_interrupted_restore_is_finished_or_forgotten() {
    let owner = Computer::new("Ира", &Relays::None).await;
    let id = owner.id().await;
    let disk = tempfile::tempdir().unwrap();
    let phrase = prepare(&owner, &disk).await;
    owner.app.back_up().await.unwrap();
    let mut new = Computer::empty(&Relays::None).await;
    find(&new, &disk, &phrase).await.unwrap();
    new.app.restore_backup(false).await.unwrap();
    new.app.stop().await;

    // As it was after the first of the moves.
    let folder = profile_folder(&new);
    let waiting = folder.join("restored");
    fs::create_dir(&waiting).unwrap();
    for part in ["files", "messages.db", "messages.db.key-check"] {
        fs::rename(folder.join(part), waiting.join(part)).unwrap();
    }
    // And what is left of an attempt that never got so far.
    fs::create_dir(folder.join("restoring")).unwrap();
    fs::write(folder.join("restoring").join("messages.db"), "half").unwrap();
    new.start_again().await;
    assert_eq!(new.app.status(), Status::Ready { locked: false });
    assert_eq!(new.id().await, id);
    assert!(!waiting.exists() && !folder.join("restoring").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn the_secret_of_an_earlier_version_leaves_the_key_storage() {
    let computer = Computer::new("Ира", &Relays::None).await;
    let id = fs::read_to_string(profile_folder(&computer).join("id")).unwrap();
    let kept = [[1].as_slice(), &[7; 32]].concat();
    let name = format!("{id}.backup");
    computer.storage.save(&name, &kept).unwrap();

    computer.app.stop().await;
    computer.app.start().await;

    assert!(computer.app.backup().await.unwrap().has_phrase);
    assert!(computer.storage.load(&name).unwrap().is_none());
}
