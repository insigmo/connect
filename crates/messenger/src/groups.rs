//! Groups: what all connections share, and how they learn about changes.
//!
//! Every connection to a member, whether contact or not, runs an [`exchange`]. The two
//! sides tell each other how much they have and ask for the rest, so an entry can come from
//! anybody who has it. Contacts use their ordinary connection. Everybody else is reached
//! over a [`link`], which goes through a relay and hides the IP address.

pub(crate) mod commands;
pub(crate) mod exchange;
pub(crate) mod files;
pub(crate) mod link;
pub(crate) mod wire;

use std::{
    collections::{BTreeMap, HashMap, HashSet, hash_map::Entry},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
};

use connect_core::{
    content_store::ContentHash,
    group_log::{ChainId, GroupId},
    group_state::Card,
    identity::{InviteAddressProof, ProfileId},
};
use connect_net::MemberLink;
use connect_store::{GroupSigner, StoreError, UnusedGroupFiles};
use tokio::sync::{Notify, Semaphore};

use crate::{
    Error, Event,
    context::{Context, now},
    files::group_owner_id,
};

/// Attempts to connect to members who are no contacts, at the same time.
const MAX_MEMBER_DIALS: usize = 4;

/// Links to one person. Both sides may connect at the same time; both links work then.
const MAX_LINKS: usize = 2;

/// Groups about which one peer can tell something, and chains in each of them.
const MAX_GROUPS_OF_PEER: usize = 256;
const MAX_HEADS_OF_PEER: usize = 8192;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What a peer has, by group and chain.
type Heads = HashMap<GroupId, BTreeMap<ChainId, u64>>;

/// A connection over which something about groups can be said.
pub(crate) struct Live {
    number: u64,
    pub(crate) peer: ProfileId,
    /// Groups that have changed since this connection was told.
    changed: Mutex<HashSet<GroupId>>,
    wake: Notify,
    /// A file may be wanted, or can be had from this peer now.
    files: Notify,
    /// What the peer says to have. Unproven.
    theirs: Mutex<Heads>,
}

impl Live {
    fn mark(&self, group: GroupId) {
        lock(&self.changed).insert(group);
        self.wake.notify_one();
        self.files.notify_one();
    }

    /// Remembers what the peer says. Whatever is too much is ignored.
    fn note(&self, group: GroupId, heads: &[(ChainId, u64)]) {
        let mut theirs = lock(&self.theirs);
        if theirs.len() >= MAX_GROUPS_OF_PEER && !theirs.contains_key(&group) {
            return;
        }
        let known = theirs.entry(group).or_default();
        for (chain, length) in heads {
            if known.len() < MAX_HEADS_OF_PEER || known.contains_key(chain) {
                let known = known.entry(*chain).or_default();
                *known = (*known).max(*length);
            }
        }
    }
}

/// Something that only one connection fetches at a time.
struct Claims<K>(Mutex<HashMap<K, u64>>);

impl<K> Default for Claims<K> {
    fn default() -> Self {
        Self(Mutex::default())
    }
}

impl<K: std::hash::Hash + Eq + Copy> Claims<K> {
    fn take(&self, key: K, owner: u64) -> bool {
        match lock(&self.0).entry(key) {
            Entry::Occupied(taken) => *taken.get() == owner,
            Entry::Vacant(free) => {
                free.insert(owner);
                true
            }
        }
    }

    fn release(&self, key: &K, owner: u64) {
        let mut claims = lock(&self.0);
        if claims.get(key) == Some(&owner) {
            claims.remove(key);
        }
    }

    fn release_all(&self, owner: u64) -> Vec<K> {
        let mut claims = lock(&self.0);
        let own = claims.iter().filter(|(_, taken)| **taken == owner);
        let own: Vec<K> = own.map(|(key, _)| *key).collect();
        for key in &own {
            claims.remove(key);
        }
        own
    }
}

/// What the connections share.
pub(crate) struct Groups {
    next: AtomicU64,
    lives: Mutex<Vec<Arc<Live>>>,
    entries: Claims<(GroupId, ChainId)>,
    files: Claims<(GroupId, ContentHash)>,
    links: Mutex<HashMap<ProfileId, Vec<(u64, MemberLink)>>>,
    dialing: Mutex<HashSet<ProfileId>>,
    dials: Semaphore,
    /// Members to connect to once, even if nothing waits for them.
    greetings: Mutex<HashSet<ProfileId>>,
}

impl Default for Groups {
    fn default() -> Self {
        Self {
            next: AtomicU64::new(1),
            lives: Mutex::default(),
            entries: Claims::default(),
            files: Claims::default(),
            links: Mutex::default(),
            dialing: Mutex::default(),
            dials: Semaphore::new(MAX_MEMBER_DIALS),
            greetings: Mutex::default(),
        }
    }
}

impl Groups {
    fn number(&self) -> u64 {
        self.next.fetch_add(1, Ordering::Relaxed)
    }

    /// Lets every connection look at a group again.
    fn wake(&self, group: GroupId) {
        for live in lock(&self.lives).iter() {
            live.mark(group);
        }
    }

    fn wake_files(&self) {
        for live in lock(&self.lives).iter() {
            live.files.notify_one();
        }
    }

    /// What anybody who is connected now has of a group.
    fn heads(&self, group: &GroupId) -> BTreeMap<ChainId, u64> {
        let mut all: BTreeMap<ChainId, u64> = BTreeMap::new();
        for live in lock(&self.lives).iter() {
            for (chain, length) in lock(&live.theirs).get(group).into_iter().flatten() {
                let known = all.entry(*chain).or_default();
                *known = (*known).max(*length);
            }
        }
        all
    }

    pub(crate) fn greet(&self, members: impl IntoIterator<Item = ProfileId>) {
        lock(&self.greetings).extend(members);
    }

    pub(crate) fn take_greetings(&self) -> HashSet<ProfileId> {
        std::mem::take(&mut *lock(&self.greetings))
    }

    /// Whether there is a link to this member.
    pub(crate) fn has_link(&self, member: &ProfileId) -> bool {
        lock(&self.links).contains_key(member)
    }

    /// Ends all links to somebody.
    pub(crate) fn close(&self, member: &ProfileId) {
        for (_, link) in lock(&self.links).get(member).into_iter().flatten() {
            link.close();
        }
    }
}

/// The place of a connection in the list. Dropping it lets others go on with what this
/// one was fetching.
pub(crate) struct Listed {
    context: Arc<Context>,
    pub(crate) live: Arc<Live>,
}

impl Listed {
    pub(crate) fn new(context: &Arc<Context>, peer: ProfileId) -> Self {
        let live = Arc::new(Live {
            number: context.groups.number(),
            peer,
            changed: Mutex::default(),
            wake: Notify::new(),
            files: Notify::new(),
            theirs: Mutex::default(),
        });
        lock(&context.groups.lives).push(live.clone());
        Self {
            context: context.clone(),
            live,
        }
    }
}

impl Drop for Listed {
    fn drop(&mut self) {
        let groups = &self.context.groups;
        lock(&groups.lives).retain(|live| live.number != self.live.number);
        for (group, _) in groups.entries.release_all(self.live.number) {
            groups.wake(group);
        }
        if !groups.files.release_all(self.live.number).is_empty() {
            groups.wake_files();
        }
    }
}

impl Context {
    pub(crate) fn signer(&self) -> GroupSigner<'_> {
        GroupSigner {
            key: &self.profile,
            generation: self.record.generation(),
        }
    }

    /// What the owner tells the members of a group about themselves.
    pub(crate) fn card(&self) -> Card {
        let relays = self.relays.iter().map(ToString::to_string).collect();
        Card::new(self.name(), &self.invite_proof, relays)
    }

    /// Something in a group has changed: the user should see it and the others get it.
    pub(crate) fn group_changed(&self, group: GroupId) {
        self.reporter.report(Event::GroupChanged { group });
        self.groups.wake(group);
        self.deliveries.notify_one();
    }

    pub(crate) fn release_group_files(&self, group: GroupId, unused: UnusedGroupFiles) {
        if unused.is_empty() {
            return;
        }
        self.files.post(move |files| {
            for (message, hash) in unused {
                // The next start tries again.
                let _ = files.release(&hash, &group_owner_id(&group, &message));
            }
        });
    }

    /// Tells all groups about this device if they do not know it, and finds out who is in
    /// them.
    pub(crate) async fn enter_groups(self: &Arc<Self>) -> Result<(), Error> {
        let context = self.clone();
        let members = self.db.run(move |store| {
            store.forget_offered_groups(None)?;
            store.introduce_to_groups(&context.signer(), &context.card(), now())?;
            store.group_acquaintances()
        });
        self.groups.greet(members.await??);
        Ok(())
    }

    /// Connects soon to everybody who is in a group with the owner.
    pub(crate) async fn greet_members(&self) -> Result<(), Error> {
        let members = self.db.run(|store| store.group_acquaintances()).await?;
        self.groups.greet(members?);
        self.deliveries.notify_one();
        Ok(())
    }
}

/// The proof in somebody's card, and the relays where they can be reached.
fn address_in(card: &Card, profile: &ProfileId) -> Option<(InviteAddressProof, Vec<String>)> {
    card.address_of(profile)?;
    let proof = InviteAddressProof::decode(&card.proof).ok()?;
    Some((proof, card.relays.clone()))
}

/// A group that is not known (any more) is no failure of the storage.
fn if_known<T>(result: Result<T, StoreError>) -> Result<Option<T>, StoreError> {
    match result {
        Ok(found) => Ok(Some(found)),
        Err(StoreError::UnknownGroup) => Ok(None),
        Err(error) => Err(error),
    }
}
