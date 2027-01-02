//! What all tasks of a messenger share.

use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::{Arc, Mutex, PoisonError, RwLock},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use connect_core::{
    content_store::ContentStore,
    identity::{DeviceRecord, InviteAddressProof, ProfileId, ProfileKey},
};
use connect_net::{
    Beacon, Endpoint, Introduction, InviteEndpoint, MAX_INTRODUCTION_RELAYS, PeerAddress, RelayUrl,
};
use connect_store::{ContactState, Store};
use tokio::sync::{Notify, Semaphore, watch};

use crate::{
    Error, Event, calls::Calls, events::Reporter, groups::Groups, handover::Offers, moving::Moves,
    peers::Peers, worker::Worker,
};

/// Connection attempts at the same time.
pub(crate) const MAX_DIALS: usize = 8;

pub(crate) struct Network {
    pub(crate) endpoint: Endpoint,
    /// Nothing without relays.
    pub(crate) invites: Option<InviteEndpoint>,
}

pub(crate) struct Context {
    pub(crate) profile: ProfileKey,
    /// It may change while the messenger runs.
    pub(crate) name: RwLock<String>,
    /// The picture of the owner, empty once they have taken it away, and nothing
    /// if they never had one.
    pub(crate) photo: watch::Sender<Option<Vec<u8>>>,
    /// What the owner says about themselves, like the picture.
    pub(crate) about: watch::Sender<Option<String>>,
    pub(crate) record: DeviceRecord,
    /// The owner's word that the invite address of this device is theirs.
    pub(crate) invite_proof: InviteAddressProof,
    /// The configured relays, as far as they are known by name.
    pub(crate) relays: Vec<RelayUrl>,
    /// Time that a peer has for one step.
    pub(crate) patience: Duration,
    /// Nothing if the messenger was locked from the start.
    pub(crate) network: Option<Network>,
    /// Writes and reads the notes of where devices are, if the user has asked
    /// for it.
    pub(crate) beacon: Option<Beacon>,
    /// When the note of a contact was last looked for.
    pub(crate) searched: Mutex<HashMap<ProfileId, tokio::time::Instant>>,
    /// Someone new may be owed a note.
    pub(crate) whereabouts_due: Notify,
    pub(crate) db: Worker<Store>,
    pub(crate) files: Worker<ContentStore>,
    pub(crate) downloads: PathBuf,
    pub(crate) reporter: Arc<Reporter>,
    pub(crate) peers: Arc<Peers>,
    pub(crate) calls: Calls,
    /// Files that wait for whoever shows their code.
    pub(crate) offers: Offers,
    pub(crate) groups: Groups,
    pub(crate) dials: Semaphore,
    /// Someone may have become due in the delivery queue.
    pub(crate) deliveries: Notify,
    /// An invite may have to be followed.
    pub(crate) followed: Notify,
    /// Contacts to connect to once even if nothing waits for them, so that they
    /// learn that this device is online.
    pub(crate) greetings: Mutex<HashSet<ProfileId>>,
    pub(crate) is_locked: watch::Sender<bool>,
    /// The profile is at the last steps of a move to another device, or was given
    /// away already. No contact is served and nothing changes.
    pub(crate) is_held: watch::Sender<bool>,
    /// Whether the network tasks have ended because of [`is_held`](Self::is_held).
    pub(crate) is_quiet: watch::Sender<bool>,
    pub(crate) moves: Moves,
    /// Settings that a move leaves out.
    pub(crate) device_settings: &'static [&'static str],
    /// Held while a backup is written.
    pub(crate) backing_up: Arc<tokio::sync::Mutex<()>>,
}

impl Context {
    pub(crate) fn name(&self) -> String {
        let name = self.name.read().unwrap_or_else(PoisonError::into_inner);
        name.clone()
    }

    /// Whether this device acts for the profile now.
    pub(crate) fn check_active(&self) -> Result<(), Error> {
        if *self.is_locked.borrow() {
            Err(Error::Locked)
        } else if *self.is_held.borrow() {
            Err(Error::Moving)
        } else {
            Ok(())
        }
    }

    pub(crate) fn network(&self) -> Result<&Network, Error> {
        self.network.as_ref().ok_or(Error::Locked)
    }

    /// Gives up the profile, which is on the device in `record` now.
    pub(crate) async fn lock(&self, record: DeviceRecord) {
        let save = move |store: &mut Store| store.save_superseding_record(&record);
        if let Ok(Err(error)) = self.db.run(save).await {
            // This device stops all the same. After a restart its contacts tell
            // it again.
            self.report_failure(&error.into());
        }
        if !self.is_locked.send_replace(true) {
            self.reporter.report(Event::Locked);
        }
    }

    pub(crate) fn report_failure(&self, error: &Error) {
        // Stopping is no failure.
        if !matches!(error, Error::Stopped) {
            let reason = error.to_string();
            self.reporter.report(Event::StorageFailed { reason });
        }
    }

    pub(crate) fn report_conversation(&self, contact: ProfileId) {
        self.reporter.report(Event::ConversationChanged { contact });
    }

    pub(crate) fn report_new_contact(&self) {
        self.reporter.report(Event::ContactsChanged);
        self.reporter.report(Event::FollowedInvitesChanged);
        self.whereabouts_due.notify_one();
    }

    /// Connects to these contacts soon, whether or not something waits.
    pub(crate) fn greet(&self, contacts: impl IntoIterator<Item = ProfileId>) {
        let mut greetings = self
            .greetings
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        greetings.extend(contacts);
        drop(greetings);
        self.deliveries.notify_one();
    }

    pub(crate) fn take_greetings(&self) -> HashSet<ProfileId> {
        std::mem::take(
            &mut *self
                .greetings
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        )
    }

    /// Something was queued for a contact.
    pub(crate) fn wake(&self, contact: &ProfileId) {
        match self.peers.current(contact) {
            Some(session) => {
                session.outbox_changed.notify_one();
                session.files_changed.notify_one();
            }
            None => self.deliveries.notify_one(),
        }
    }

    /// Relays at which this device can be reached, the one in use first.
    fn own_relays(&self) -> Vec<RelayUrl> {
        let address = self.network.as_ref().map(|net| net.endpoint.address());
        let in_use = address.iter().flat_map(PeerAddress::relays);
        merge_relays(in_use, &self.relays)
    }

    pub(crate) fn own_address(&self) -> PeerAddress {
        let address = self.network.as_ref().map(|net| net.endpoint.address());
        let direct = address.map_or_else(Vec::new, |address| address.direct().to_vec());
        let mut relays = self.own_relays();
        relays.truncate(MAX_INTRODUCTION_RELAYS);
        PeerAddress::new(self.record.node(), relays, direct)
    }

    /// What an approved contact is told about this device.
    pub(crate) fn introduction(&self) -> Introduction {
        Introduction::new(self.record.clone(), self.own_relays())
    }

    /// Where to connect to a contact, or nothing if they are not approved.
    pub(crate) async fn address_of(
        &self,
        contact: ProfileId,
    ) -> Result<Option<PeerAddress>, Error> {
        let read = move |store: &mut Store| {
            Ok::<_, Error>(match store.contact(&contact)? {
                Some(found) if found.state == ContactState::Approved => {
                    Some((found.device.node(), store.contact_address(&contact)?))
                }
                _ => None,
            })
        };
        let Some((node, text)) = self.db.run(read).await?? else {
            return Ok(None);
        };
        let known = text
            .and_then(|text| text.parse::<PeerAddress>().ok())
            .filter(|address| address.node() == node);
        // The contact probably uses the same relays, even if they have moved.
        let relays = known.iter().flat_map(PeerAddress::relays);
        let relays = merge_relays(relays, &self.relays);
        let direct = known.map_or_else(Vec::new, |address| address.direct().to_vec());
        Ok(Some(PeerAddress::new(node, relays, direct)))
    }
}

fn merge_relays<'a>(
    first: impl Iterator<Item = &'a RelayUrl>,
    others: &'a [RelayUrl],
) -> Vec<RelayUrl> {
    let mut relays: Vec<RelayUrl> = Vec::new();
    for relay in first.chain(others) {
        if !relays.contains(relay) {
            relays.push(relay.clone());
        }
    }
    relays
}

/// Whole seconds since the Unix epoch.
pub(crate) fn now() -> u64 {
    let elapsed = SystemTime::now().duration_since(UNIX_EPOCH);
    elapsed.map_or(0, |elapsed| elapsed.as_secs())
}

/// Shown until a contact has told their name.
pub(crate) fn placeholder_name(profile: &ProfileId) -> String {
    let mut name = profile.to_string();
    name.truncate(8);
    name
}
