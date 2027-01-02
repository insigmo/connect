//! A note in the public hash table of `BitTorrent` (BEP 44) that tells one
//! contact where a device is now. It brings two people together who have both
//! moved to new devices, so that neither of the addresses they know still holds.
//!
//! Every contact has a note of their own, under a key and with a secret that
//! only the two of them know: nobody else can read it, tell whom it is for, or
//! link the notes of one person to each other. Somebody who is no longer a
//! contact is given no new note.
//!
//! The nodes of the table see the IP address of whoever writes or reads, so all
//! of this is for a user who has asked for it. What a note says is only a hint:
//! the connection made with it proves who answers, as every connection does.

use std::{fmt, io, time::Duration};

use chacha20poly1305::{
    Key, KeyInit, XChaCha20Poly1305, XNonce,
    aead::{Aead, Payload},
};
use connect_core::identity::ProfileId;
use n0_mainline::{Dht, MutableItem, SigningKey};
use tokio::time::timeout;
use zeroize::Zeroizing;

use crate::PeerAddress;

const SIGNING: &str = "connect beacon signing key v1";
const SEALING: &str = "connect beacon note key v1";
const ASSOCIATED: &[u8] = b"connect beacon note v1";
const NONCE_LEN: usize = 24;
/// Longer than any note, and than the table takes.
const MAX_NOTE_LEN: usize = 1000;
/// A search that takes longer finds nothing.
const PATIENCE: Duration = Duration::from_secs(20);

/// Which nodes to enter the table by.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Bootstrap {
    /// The well-known ones of the public table.
    Public,
    /// These, for a table of one's own.
    Nodes(Vec<String>),
}

/// What one contact needs to find and read the notes that are meant for them.
#[derive(Clone, PartialEq, Eq)]
pub struct BeaconPointer {
    key: [u8; 32],
    secret: Zeroizing<[u8; 32]>,
}

impl BeaconPointer {
    /// The form that is sent to the contact and stored.
    #[must_use]
    pub fn to_bytes(&self) -> [u8; 64] {
        let mut bytes = [0; 64];
        bytes[..32].copy_from_slice(&self.key);
        bytes[32..].copy_from_slice(self.secret.as_slice());
        bytes
    }

    /// Any 64 bytes are a pointer. One that nobody writes to finds nothing.
    #[must_use]
    pub fn from_bytes(bytes: &[u8; 64]) -> Self {
        let mut key = [0; 32];
        let mut secret = Zeroizing::new([0; 32]);
        key.copy_from_slice(&bytes[..32]);
        secret.copy_from_slice(&bytes[32..]);
        Self { key, secret }
    }
}

impl fmt::Debug for BeaconPointer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BeaconPointer").finish_non_exhaustive()
    }
}

/// The writing side of the notes for one contact.
pub struct BeaconKey {
    signing: SigningKey,
    secret: Zeroizing<[u8; 32]>,
}

impl BeaconKey {
    /// The key follows from the secret of the owner's profile and the profile of
    /// the contact, so that it is the same on a device the owner moves to.
    #[must_use]
    pub fn derive(profile_secret: &[u8; 32], contact: &ProfileId) -> Self {
        let mut material = Zeroizing::new([0; 64]);
        material[..32].copy_from_slice(profile_secret);
        material[32..].copy_from_slice(contact.as_bytes());
        let signing = Zeroizing::new(blake3::derive_key(SIGNING, material.as_slice()));
        Self {
            signing: SigningKey::from_bytes(&signing),
            secret: Zeroizing::new(blake3::derive_key(SEALING, material.as_slice())),
        }
    }

    /// What the contact is given.
    #[must_use]
    pub fn pointer(&self) -> BeaconPointer {
        BeaconPointer {
            key: self.signing.verifying_key().to_bytes(),
            secret: self.secret.clone(),
        }
    }
}

impl fmt::Debug for BeaconKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BeaconKey").finish_non_exhaustive()
    }
}

/// A node of the hash table that writes and reads notes.
#[derive(Debug, Clone)]
pub struct Beacon {
    table: Dht,
}

impl Beacon {
    /// Enters the table. This sends to its nodes, on a port of its own.
    ///
    /// # Errors
    ///
    /// Fails if no UDP port can be opened.
    pub fn start(bootstrap: &Bootstrap) -> io::Result<Self> {
        let mut builder = Dht::builder();
        if let Bootstrap::Nodes(nodes) = bootstrap {
            builder.bootstrap(nodes);
        }
        Ok(Self {
            table: builder.build()?,
        })
    }

    /// Writes where this device is for the contact of `key`, without its IP
    /// addresses. `now` is the time in Unix seconds: a later note replaces an
    /// earlier one. The table forgets a note after some hours.
    ///
    /// Returns whether the table took it. It does not when the address names no
    /// relay, as there is nothing a contact could use.
    pub async fn publish(&self, key: &BeaconKey, address: &PeerAddress, now: u64) -> bool {
        if address.relays().is_empty() {
            return false;
        }
        let public = key.signing.verifying_key().to_bytes();
        let text = address.clone().without_direct().to_string();
        let Some(note) = seal(&key.secret, &public, text.as_bytes()) else {
            return false;
        };
        let Ok(seq) = i64::try_from(now) else {
            return false;
        };
        let item = MutableItem::new(&key.signing, &note, seq, None);
        let put = timeout(PATIENCE, self.table.put_mutable(item, None)).await;
        matches!(put, Ok(Ok(_)))
    }

    /// Where the one who gave this pointer says they are, if the table has a note
    /// that can be read.
    pub async fn find(&self, pointer: &BeaconPointer) -> Option<PeerAddress> {
        let search = self.table.get_mutable_most_recent(&pointer.key, None);
        let item = timeout(PATIENCE, search).await.ok()?.ok()??;
        let text = open(&pointer.secret, &pointer.key, item.value())?;
        String::from_utf8(text).ok()?.parse().ok()
    }
}

pub(crate) fn seal(secret: &[u8; 32], public: &[u8; 32], text: &[u8]) -> Option<Vec<u8>> {
    let mut nonce = [0; NONCE_LEN];
    getrandom::fill(&mut nonce).ok()?;
    let payload = Payload {
        msg: text,
        aad: &[ASSOCIATED, public].concat(),
    };
    let cipher = XChaCha20Poly1305::new(&Key::from(*secret));
    let sealed = cipher.encrypt(&XNonce::from(nonce), payload).ok()?;
    let note = [&nonce[..], &sealed].concat();
    (note.len() <= MAX_NOTE_LEN).then_some(note)
}

pub(crate) fn open(secret: &[u8; 32], public: &[u8; 32], note: &[u8]) -> Option<Vec<u8>> {
    if note.len() > MAX_NOTE_LEN {
        return None;
    }
    let (nonce, sealed) = note.split_first_chunk::<NONCE_LEN>()?;
    let payload = Payload {
        msg: sealed,
        aad: &[ASSOCIATED, public].concat(),
    };
    let cipher = XChaCha20Poly1305::new(&Key::from(*secret));
    cipher.decrypt(&XNonce::from(*nonce), payload).ok()
}

#[cfg(test)]
mod tests {
    use connect_core::identity::ProfileKey;
    use n0_mainline::Testnet;

    use super::*;
    use crate::DeviceKey;

    fn address() -> PeerAddress {
        let relay = "https://relay.example./".parse().unwrap();
        let direct = "192.0.2.7:4000".parse().unwrap();
        let node = DeviceKey::generate().node_id();
        PeerAddress::new(node, vec![relay], vec![direct])
    }

    fn contact() -> ProfileId {
        ProfileKey::generate().unwrap().public()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_contact_finds_the_newest_note_and_nobody_else_reads_it() {
        let table = Testnet::new(5).await.unwrap();
        let nodes = Bootstrap::Nodes(table.bootstrap.clone());
        let writer = Beacon::start(&nodes).unwrap();
        let reader = Beacon::start(&nodes).unwrap();
        let (secret, friend) = ([7; 32], contact());
        let key = BeaconKey::derive(&secret, &friend);
        let pointer = BeaconPointer::from_bytes(&key.pointer().to_bytes());

        assert_eq!(reader.find(&pointer).await, None);
        let (first, second) = (address(), address());
        assert!(writer.publish(&key, &first, 100).await);
        assert_eq!(reader.find(&pointer).await, Some(first.without_direct()));
        assert!(writer.publish(&key, &second, 200).await);
        assert_eq!(reader.find(&pointer).await, Some(second.without_direct()));

        // The same key with another secret finds the note and cannot read it.
        let mut bytes = pointer.to_bytes();
        bytes[40] ^= 1;
        assert_eq!(reader.find(&BeaconPointer::from_bytes(&bytes)).await, None);
        // Another contact has a note of their own.
        let other = BeaconKey::derive(&secret, &contact()).pointer();
        assert_eq!(reader.find(&other).await, None);
    }

    #[tokio::test]
    async fn an_address_without_a_relay_is_not_published() {
        let nodes = Bootstrap::Nodes(vec!["127.0.0.1:9".to_owned()]);
        let writer = Beacon::start(&nodes).unwrap();
        let key = BeaconKey::derive(&[7; 32], &contact());
        let node = DeviceKey::generate().node_id();
        let address = PeerAddress::new(node, Vec::new(), Vec::new());
        assert!(!writer.publish(&key, &address, 100).await);
    }

    #[test]
    fn keys_follow_from_the_profile_and_the_contact() {
        let friend = contact();
        let pointer = |secret: u8, of: &ProfileId| BeaconKey::derive(&[secret; 32], of).pointer();
        assert_eq!(pointer(1, &friend), pointer(1, &friend));
        assert_ne!(pointer(1, &friend), pointer(2, &friend));
        assert_ne!(pointer(1, &friend), pointer(1, &contact()));
    }
}
