//! Behaviour of the encrypted store, through its public API.

mod calls;
mod contacts;
mod conversation;
mod copy;
mod crash;
mod files;
mod groups;
mod moving;
mod queue;
mod search;
mod settings;
mod transfers;

use std::path::{Path, PathBuf};

use connect_core::{
    content_store::ContentHash,
    identity::{DeviceRecord, InviteAddress, NodeId, ProfileId, ProfileKey},
};
use connect_store::{
    Attachment, ContactState, DatabaseKey, Event, Message, MessageContent, MessageId, MessageRef,
    PageStart, ReceiveOutcome, Store,
};
use tempfile::TempDir;

const NOW: u64 = 1_800_000_000;

fn key(seed: u8) -> ProfileKey {
    ProfileKey::from_secret_bytes(&[seed; 32])
}

fn profile(seed: u8) -> ProfileId {
    key(seed).public()
}

fn node(seed: u8) -> NodeId {
    NodeId::from_bytes(*profile(seed).as_bytes()).unwrap()
}

fn invite_address(seed: u8) -> InviteAddress {
    InviteAddress::from_bytes(*profile(seed).as_bytes()).unwrap()
}

fn record(seed: u8, generation: u64) -> DeviceRecord {
    DeviceRecord::issue(&key(seed), node(seed + 100), generation, NOW)
}

fn database_key() -> DatabaseKey {
    DatabaseKey::from_bytes(&[0xA7; 32])
}

fn id(number: u8) -> MessageId {
    MessageId::from_bytes([number; 16])
}

fn attachment(name: &str) -> Attachment {
    Attachment {
        hash: ContentHash::of_reader(name.as_bytes()).unwrap(),
        file_name: name.into(),
        size: name.len() as u64,
    }
}

/// One person's database in a folder of its own.
struct Person {
    seed: u8,
    dir: TempDir,
    store: Store,
}

impl Person {
    fn new(seed: u8) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::create(&dir.path().join("db"), &database_key(), profile(seed)).unwrap();
        Self { seed, dir, store }
    }

    fn path(&self) -> PathBuf {
        self.dir.path().join("db")
    }

    fn profile(&self) -> ProfileId {
        profile(self.seed)
    }

    /// Closes the database and opens it again.
    fn reopen(self) -> Self {
        let Self { seed, dir, store } = self;
        drop(store);
        let store = open(&dir.path().join("db"), seed);
        Self { seed, dir, store }
    }

    fn approve(&mut self, seed: u8) {
        let outcome =
            self.store
                .add_contact(&record(seed, 1), "Contact", ContactState::Approved, NOW);
        let _ = outcome.unwrap();
    }

    fn say(&mut self, to: ProfileId, number: u8, text: &str) -> MessageRef {
        self.store
            .send_message(&to, id(number), MessageContent::text(text), NOW)
            .unwrap();
        self.reference(number)
    }

    fn reference(&self, number: u8) -> MessageRef {
        MessageRef {
            author: self.profile(),
            id: id(number),
        }
    }

    fn queue(&self, to: ProfileId) -> Vec<Event> {
        self.store.outgoing(&to, 200).unwrap()
    }

    fn conversation(&self, with: ProfileId) -> Vec<Message> {
        self.store.messages(&with, PageStart::Newest, 200).unwrap()
    }

    fn texts(&self, with: ProfileId) -> Vec<String> {
        let messages = self.conversation(with).into_iter();
        messages.map(|message| message.content.text).collect()
    }
}

/// Alice and Bob, who have approved each other.
fn alice_and_bob() -> (Person, Person) {
    let (mut alice, mut bob) = (Person::new(1), Person::new(2));
    alice.approve(2);
    bob.approve(1);
    (alice, bob)
}

/// Sends everything that waits, as the network layer would, and returns what
/// the recipient did with it.
fn deliver(from: &mut Person, to: &mut Person) -> Vec<ReceiveOutcome> {
    let events = from.queue(to.profile());
    let sender = from.profile();
    let deliver_one = |event: &Event| {
        let received = Event::decode(&event.encode()).unwrap();
        let outcome = to.store.receive(&sender, &received, NOW + 1).unwrap();
        if outcome.should_acknowledge() {
            let recipient = to.profile();
            assert!(from.store.acknowledge(&recipient, event.id).unwrap());
        }
        outcome
    };
    events.iter().map(deliver_one).collect()
}

fn open(path: &Path, seed: u8) -> Store {
    Store::open(path, &database_key(), profile(seed)).unwrap()
}

/// Opens the database without this crate, with the right key.
fn raw_connection(path: &Path) -> rusqlite::Connection {
    let conn = rusqlite::Connection::open(path).unwrap();
    let key = "a7".repeat(32);
    conn.execute_batch(&format!("PRAGMA key = \"x'{key}'\""))
        .unwrap();
    conn
}
