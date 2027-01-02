//! Several messengers in one process, connected over loopback and a relay on
//! this computer.
//!
//! The tests wait for conditions. [`LIMIT`] only ends a test that has failed.

mod backup;
mod calls;
mod connections;
mod delivery;
mod files;
mod groups;
mod handover;
mod hostile;
mod invites;
mod moving;
mod whereabouts;

use std::{
    fs,
    net::{Ipv4Addr, SocketAddr},
    path::PathBuf,
    time::Duration,
};

use connect_core::{
    content_store::{ContentHash, ContentStore},
    identity::{DeviceRecord, ProfileId, ProfileKey},
};
use connect_net::{
    Bootstrap, Connection, DeviceKey, Endpoint, InviteKey, PeerAddress, RelayUrl, Relays,
};
use connect_store::{
    Change, ContactState, DatabaseKey, Event as ConversationChange, EventId, FileState,
    Message as StoredMessage, MessageContent, MessageId, MessageRef, PageStart, Store, StoreError,
};
use iroh_relay::server::{RelayConfig, Server, ServerConfig};
use tempfile::TempDir;
use tokio::time::{sleep, timeout};

use crate::{
    CallSupport, Config, Draft, Event, Events, Messenger, OutgoingFile,
    context::now,
    protocol::{Acknowledgement, ConversationEvent, Hello, Message, VERSION},
};

const LIMIT: Duration = Duration::from_secs(90);

/// Between two looks at a condition.
const TICK: Duration = Duration::from_millis(10);

fn loopback() -> SocketAddr {
    (Ipv4Addr::LOCALHOST, 0).into()
}

/// A relay without encryption of its own, which needs no certificate. What it
/// forwards is encrypted between the devices as always.
async fn relay() -> (RelayUrl, Server) {
    let mut config = ServerConfig::default();
    config.relay = Some(RelayConfig::new(loopback()));
    let server = Server::spawn(config).await.unwrap();
    let url = format!("http://{}", server.http_addr().unwrap());
    (url.parse().unwrap(), server)
}

fn network(relay: &RelayUrl) -> connect_net::Config {
    let mut config = connect_net::Config::new(Relays::Urls(vec![relay.clone()]));
    config.bind = vec![loopback()];
    config
}

fn profile_key(seed: u8) -> ProfileKey {
    ProfileKey::from_secret_bytes(&[seed; 32])
}

/// One installation of the app. Its folder outlives the messenger.
struct Phone {
    seed: u8,
    /// Differs between two devices of one profile.
    device: u8,
    generation: u64,
    name: &'static str,
    /// Used from the next start on.
    calls: Option<CallSupport>,
    beacon: Option<Bootstrap>,
    relay: RelayUrl,
    dir: TempDir,
    messenger: Messenger,
    events: Events,
}

impl Phone {
    async fn new(seed: u8, name: &'static str, relay: &RelayUrl) -> Self {
        Self::on_device(seed, seed, 1, name, relay).await
    }

    async fn on_device(
        seed: u8,
        device: u8,
        generation: u64,
        name: &'static str,
        relay: &RelayUrl,
    ) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let owner = profile_key(seed).public();
        drop(Store::create(&dir.path().join("db"), &database_key(), owner).unwrap());
        let parts = (seed, device, generation, name);
        let calls = Some(CallSupport::default());
        let (messenger, events) = launch(parts, calls.clone(), None, relay, &dir).await;
        Self {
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

    async fn stop(&self) {
        timeout(LIMIT, self.messenger.stop()).await.unwrap();
    }

    /// Starts after [`stop`](Self::stop). Whatever was not stored is gone.
    async fn start(&mut self) {
        let parts = (self.seed, self.device, self.generation, self.name);
        let calls = self.calls.clone();
        let beacon = self.beacon.clone();
        (self.messenger, self.events) = launch(parts, calls, beacon, &self.relay, &self.dir).await;
    }

    async fn restart(&mut self) {
        self.stop().await;
        self.start().await;
    }

    fn id(&self) -> ProfileId {
        profile_key(self.seed).public()
    }

    fn record(&self) -> DeviceRecord {
        let node = device_key(self.device, &self.relay).node_id();
        DeviceRecord::issue(&profile_key(self.seed), node, self.generation, 0)
    }

    fn address(&self) -> PeerAddress {
        self.messenger.context.own_address()
    }

    async fn write<T: Send + 'static>(
        &self,
        change: impl FnOnce(&mut Store) -> Result<T, StoreError> + Send + 'static,
    ) -> T {
        self.messenger
            .context
            .db
            .run(change)
            .await
            .unwrap()
            .unwrap()
    }

    /// Makes someone an approved contact without an invite.
    async fn add(&self, record: DeviceRecord, name: &'static str, address: PeerAddress) {
        let address = address.to_string();
        self.write(move |store| {
            store
                .complete_introduction(&record, name, Some(&address), now())
                .map(|_| ())
        })
        .await;
    }

    async fn say(&self, to: ProfileId, text: &str) -> MessageRef {
        self.messenger.send(to, Draft::text(text)).await.unwrap()
    }

    async fn send_file(&self, to: ProfileId, content: &[u8]) -> MessageRef {
        let path = self.dir.path().join("source");
        fs::write(&path, content).unwrap();
        let name = "photo.jpg".into();
        let draft = Draft {
            files: vec![OutgoingFile { path, name }],
            ..Draft::default()
        };
        self.messenger.send(to, draft).await.unwrap()
    }

    async fn conversation(&self, with: ProfileId) -> Vec<StoredMessage> {
        let read = move |store: &Store| {
            let mut all = Vec::new();
            let mut start = PageStart::Newest;
            loop {
                let mut page = store.messages(&with, start, 200)?;
                let Some(first) = page.first() else {
                    return Ok(all);
                };
                start = PageStart::Before(first.position);
                page.append(&mut all);
                all = page;
            }
        };
        self.messenger.read(read).await.unwrap()
    }

    async fn texts(&self, with: ProfileId) -> Vec<String> {
        let messages = self.conversation(with).await.into_iter();
        messages.map(|message| message.content.text).collect()
    }

    async fn is_contact(&self, profile: ProfileId) -> bool {
        let read = move |store: &Store| store.contact(&profile);
        let found = self.messenger.read(read).await.unwrap();
        found.is_some_and(|contact| contact.state == ContactState::Approved)
    }

    /// Waits until the last message with this person has a file in `state`.
    async fn until_file(&self, with: ProfileId, state: FileState) {
        let what = format!("a file that is {state:?}");
        until(&what, async || {
            let last = self.conversation(with).await.pop();
            last.is_some_and(|message| message.file_states.first() == Some(&state))
        })
        .await;
    }

    /// Reads events until `wanted` comes.
    async fn until_event(&mut self, wanted: impl Fn(&Event) -> bool) -> Event {
        let search = async {
            loop {
                let event = self.events.next().await.expect("the messenger runs");
                if wanted(&event) {
                    return event;
                }
            }
        };
        timeout(LIMIT, search).await.expect("the event never came")
    }

    fn object(&self, hash: &ContentHash) -> PathBuf {
        let folder = self.dir.path().join("files").join("objects");
        folder.join(hash.to_string())
    }
}

fn database_key() -> DatabaseKey {
    DatabaseKey::from_bytes(&[7; 32])
}

/// A secret that belongs to one test, because every test has its own relay.
///
/// Tests run at the same time, and a port that one of them gives up may go to
/// another. With equal keys a device would then take the stranger there for its
/// contact.
fn device_secret(number: u8, relay: &RelayUrl) -> [u8; 32] {
    let port = relay.port().expect("the relay of a test has a port");
    let mut secret = [number; 32];
    secret[..2].copy_from_slice(&port.to_be_bytes());
    secret
}

fn device_key(device: u8, relay: &RelayUrl) -> DeviceKey {
    DeviceKey::from_secret_bytes(&device_secret(device.wrapping_add(100), relay))
}

async fn launch(
    (seed, device, generation, name): (u8, u8, u64, &str),
    calls: Option<CallSupport>,
    beacon: Option<Bootstrap>,
    relay: &RelayUrl,
    dir: &TempDir,
) -> (Messenger, Events) {
    let profile = profile_key(seed);
    let device_key = device_key(device, relay);
    let config = Config {
        name: name.into(),
        record: DeviceRecord::issue(&profile, device_key.node_id(), generation, 0),
        device_key,
        invite_key: InviteKey::from_secret_bytes(&device_secret(device.wrapping_add(200), relay)),
        network: network(relay),
        beacon,
        store: Store::open(&dir.path().join("db"), &database_key(), profile.public()).unwrap(),
        files: ContentStore::open(dir.path().join("files")).unwrap(),
        downloads: dir.path().join("downloads"),
        calls,
        profile,
        device_settings: &[],
    };
    timeout(LIMIT, Messenger::start(config))
        .await
        .unwrap()
        .unwrap()
}

/// Two messengers whose owners are contacts of each other.
async fn alice_and_bob(relay: &RelayUrl) -> (Phone, Phone) {
    let (alice, bob) = tokio::join!(Phone::new(1, "Alice", relay), Phone::new(2, "Bob", relay));
    befriend(&alice, &bob).await;
    (alice, bob)
}

async fn befriend(one: &Phone, other: &Phone) {
    one.add(other.record(), other.name, other.address()).await;
    other.add(one.record(), one.name, one.address()).await;
}

async fn until(what: &str, mut condition: impl AsyncFnMut() -> bool) {
    let wait = async {
        while !condition().await {
            sleep(TICK).await;
        }
    };
    assert!(
        timeout(LIMIT, wait).await.is_ok(),
        "waited too long for {what}"
    );
}

/// A contact whose app follows no rules. It speaks the protocol by hand.
struct Rogue {
    profile: ProfileKey,
    record: DeviceRecord,
    endpoint: Endpoint,
}

impl Rogue {
    async fn new(seed: u8, relay: &RelayUrl) -> Self {
        Self::on_device(seed, seed, 1, relay).await
    }

    async fn on_device(seed: u8, device: u8, generation: u64, relay: &RelayUrl) -> Self {
        let profile = profile_key(seed);
        let key = device_key(device, relay);
        let record = DeviceRecord::issue(&profile, key.node_id(), generation, 0);
        let endpoint = Endpoint::bind(key, &profile, &record, network(relay))
            .await
            .unwrap();
        Self {
            profile,
            record,
            endpoint,
        }
    }

    fn id(&self) -> ProfileId {
        self.profile.public()
    }

    async fn befriend(&self, phone: &Phone) {
        let address = self.endpoint.address();
        phone.add(self.record.clone(), "Rogue", address).await;
    }

    async fn connect(&self, phone: &Phone) -> Connection {
        let address = phone.address();
        let connecting = self.endpoint.connect(&address);
        timeout(LIMIT, connecting).await.unwrap().unwrap()
    }

    /// Connects and exchanges hellos.
    async fn join(&self, phone: &Phone) -> Connection {
        let conn = self.connect(phone).await;
        let hello = Message::Hello(Hello {
            version: VERSION,
            name: "Rogue".into(),
            address: self.endpoint.address().to_string(),
        });
        tell(&conn, &hello).await;
        assert!(matches!(hear(&conn).await, Message::Hello(_)));
        conn
    }
}

fn text_event(text: &str) -> ConversationChange {
    ConversationChange {
        id: EventId::generate().unwrap(),
        sent_at: 1,
        change: Change::Message {
            id: MessageId::generate().unwrap(),
            content: MessageContent::text(text),
        },
    }
}

async fn tell(conn: &Connection, message: &Message) {
    conn.send_message(&message.encode()).await.unwrap();
}

async fn tell_event(conn: &Connection, event: &ConversationChange) {
    let message = Message::Event(ConversationEvent {
        id: event.id,
        event: event.encode(),
        quiet: false,
    });
    tell(conn, &message).await;
}

/// The next message, which has to come.
async fn hear(conn: &Connection) -> Message {
    let bytes = timeout(LIMIT, conn.recv_message()).await.unwrap().unwrap();
    Message::decode(&bytes).unwrap().expect("a known kind")
}

/// Expects the acknowledgement of `event` and nothing before it.
async fn hear_acknowledgement(conn: &Connection, event: &ConversationChange) {
    let expected = Acknowledgement { event: event.id };
    assert_eq!(hear(conn).await, Message::Acknowledgement(expected));
}

/// Waits for the end of a connection.
async fn until_closed(conn: &Connection) {
    timeout(LIMIT, conn.closed()).await.expect("still open");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_picture_is_shown_to_contacts() {
    let (relay, _server) = relay().await;
    let (mut alice, bob) = alice_and_bob(&relay).await;
    let refused = alice.messenger.set_photo(b"GIF89a".to_vec()).await;
    assert!(matches!(refused, Err(crate::Error::InvalidPhoto)));

    let photo = vec![0xFF, 0xD8, 0xFF, 0xE0, 1, 2, 3];
    alice.messenger.set_photo(photo.clone()).await.unwrap();
    let from = alice.messenger.profile();
    let seen = async || {
        let read = move |store: &Store| store.contact_photo(&from);
        bob.messenger.read(read).await.unwrap()
    };
    until("the picture", async || seen().await == Some(photo.clone())).await;

    alice.restart().await;
    assert_eq!(alice.messenger.photo(), photo);
    alice.messenger.set_photo(Vec::new()).await.unwrap();
    until("no picture", async || seen().await.is_none()).await;
}
