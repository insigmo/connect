//! Who belongs to a group and what they may do.
//!
//! The members change a group by signing [`Operation`]s in their control
//! [chains](crate::group_log). There is no server that would put them in order, and
//! people may be offline for weeks. So the state is a function of the *set* of
//! operations: [`GroupState::evaluate`] gives the same result on every device that has
//! the same ones, in whatever order they arrived.
//!
//! # Rules
//!
//! 1. The creator decides about everything. Nobody else can appoint, dismiss or remove
//!    administrators. Since one person's operations have an order of their own, there
//!    is never a conflict about who is an administrator.
//! 2. Administrators add and remove ordinary members and rename the group. An operation
//!    counts if the author was an administrator at that place of their own chain. The
//!    one who dismisses or removes somebody writes down how much of the chain they have
//!    seen. What comes after that place never counts, even if it claims to be older.
//! 3. Memberships of one person are numbered: the first is period 1, a return after a
//!    removal is period 2. The highest number wins. Within one period a removal wins
//!    over everything else, because it can be undone with a new period.
//! 4. An administrator's removal does not count if the creator has appointed the person
//!    in the meantime.
//! 5. After a removal, messages count as far as one of those who removed the person had
//!    seen them. Others disappear everywhere. Who leaves says themselves where their
//!    messages end.
//! 6. If several people add members at the same time and the group gets too large, those
//!    who were added later do not get in until there is room.
//!
//! The creator could sign two versions of one entry and show them to different members.
//! Then these members see different groups. Nothing can prevent that; the chain shows it.

use std::{
    collections::{BTreeMap, btree_map::Entry},
    fmt,
};

use serde::{Deserialize, Serialize};

use crate::{
    contact_request::is_valid_name,
    group_log::{ChainId, ChainKind, GroupId, GroupNonce},
    identity::{InviteAddress, InviteAddressProof, ProfileId},
};

/// Most members of a group, with the creator.
pub const MAX_MEMBERS: usize = 50;

/// Most chains that a new member can be told the beginning of. Every person has one for
/// each device and each membership.
pub const MAX_STARTS: usize = 1500;

/// Most relays in a [`Card`].
pub const MAX_CARD_RELAYS: usize = 4;
const MAX_RELAY_LEN: usize = 255;

/// Where the part of a message chain begins that a new member may read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChainStart {
    /// The author of the chain.
    pub author: ProfileId,
    /// The period of the chain.
    pub period: u32,
    /// The generation of the chain.
    pub generation: u64,
    /// Entries before this number are hidden.
    pub first: u64,
}

/// How much of the chains of one device counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChainStop {
    /// The generation of the chains.
    pub generation: u64,
    /// Entries of the control chain that count.
    pub control: u64,
    /// Entries of the message chain that count.
    pub messages: u64,
}

/// What a member tells the others about themselves. It names no device, so it does not
/// lead to an IP address.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Card {
    /// What they call themselves. Not proven by anything.
    pub name: String,
    /// Where members who are no contacts can reach them: an encoded
    /// [`InviteAddressProof`].
    pub proof: Vec<u8>,
    /// Relays of this address.
    pub relays: Vec<String>,
}

impl Card {
    /// Makes the card of the profile that signed `proof`.
    #[must_use]
    pub fn new(name: String, proof: &InviteAddressProof, mut relays: Vec<String>) -> Self {
        relays.retain(|relay| relay.len() <= MAX_RELAY_LEN);
        relays.truncate(MAX_CARD_RELAYS);
        Self {
            name,
            proof: proof.encode(),
            relays,
        }
    }

    /// The address in it, if the card is a proper one of `profile`.
    #[must_use]
    pub fn address_of(&self, profile: &ProfileId) -> Option<InviteAddress> {
        let is_proper = is_valid_name(&self.name)
            && self.relays.len() <= MAX_CARD_RELAYS
            && self.relays.iter().all(|relay| relay.len() <= MAX_RELAY_LEN);
        let proof = InviteAddressProof::decode(&self.proof).ok()?;
        (is_proper && proof.profile() == *profile).then(|| proof.address())
    }
}

/// Leaves out the name, which is private.
impl fmt::Debug for Card {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Card")
            .field("relays", &self.relays)
            .finish_non_exhaustive()
    }
}

/// One change of a group.
///
/// A later version may add operations at the end and append fields. This one ignores
/// them.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Operation {
    /// The first entry of the creator.
    Create {
        /// Belongs to the [`GroupId`].
        nonce: GroupNonce,
        /// The first name of the group.
        name: String,
    },
    /// Another name for the group. The highest revision wins, and among equal ones that
    /// of the creator.
    Rename {
        /// One more than the last one known.
        revision: u32,
        /// The new name.
        name: String,
    },
    /// Lets somebody in.
    Add {
        /// Who.
        member: ProfileId,
        /// Which membership of theirs this is.
        period: u32,
        /// One more than the highest known, to tell who came first.
        order: u32,
        /// Where the history begins for them. All of a chain that is not listed is
        /// newer than their membership.
        starts: Vec<ChainStart>,
    },
    /// Ends a membership.
    Remove {
        /// Whose.
        member: ProfileId,
        /// Which.
        period: u32,
        /// The last change of their role that the author knows, or 0.
        role_change: u32,
        /// What of the member still counts. Nothing of a chain that is not listed.
        stops: Vec<ChainStop>,
    },
    /// Makes a member an administrator. Only the creator can do it.
    Appoint {
        /// Whom.
        member: ProfileId,
        /// In which membership.
        period: u32,
        /// The changes of a role are counted from one. This is an odd number.
        change: u32,
        /// Generations and lengths of the member's control chains. What is in them
        /// already was written without the right to do so.
        from: Vec<(u64, u64)>,
    },
    /// Takes the role back. Only the creator can do it.
    Dismiss {
        /// From whom.
        member: ProfileId,
        /// In which membership.
        period: u32,
        /// An even number.
        change: u32,
        /// Generations and lengths of the member's control chains that still count.
        to: Vec<(u64, u64)>,
    },
    /// The author goes.
    Leave {
        /// What of theirs counts, by their own word.
        stops: Vec<ChainStop>,
    },
    /// The author introduces themselves, or a new device of theirs.
    Card(Card),
}

impl Operation {
    /// The operation as the content of an entry.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        crate::envelope::to_bytes(self)
    }

    /// Reads the content of an entry. Returns nothing if a newer version wrote it or if
    /// it is no operation.
    #[must_use]
    pub fn decode(payload: &[u8]) -> Option<Self> {
        let (operation, _later_fields) = postcard::take_from_bytes(payload).ok()?;
        Some(operation)
    }
}

impl fmt::Debug for Operation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (name, member, period) = match self {
            Self::Create { .. } => ("Create", None, None),
            Self::Rename { .. } => ("Rename", None, None),
            Self::Add { member, period, .. } => ("Add", Some(member), Some(period)),
            Self::Remove { member, period, .. } => ("Remove", Some(member), Some(period)),
            Self::Appoint { member, period, .. } => ("Appoint", Some(member), Some(period)),
            Self::Dismiss { member, period, .. } => ("Dismiss", Some(member), Some(period)),
            Self::Leave { .. } => ("Leave", None, None),
            Self::Card(_) => ("Card", None, None),
        };
        f.debug_struct(name)
            .field("member", &member)
            .field("period", &period)
            .finish_non_exhaustive()
    }
}

/// The operations of a group by chain, each with its number. They have to be in the
/// order of the chain. Those that this version cannot read are left out.
pub type Operations = BTreeMap<ChainId, Vec<(u64, Operation)>>;

/// What a member may do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Role {
    /// Writes messages.
    Member,
    /// Also adds and removes members and renames the group.
    Admin,
    /// Made the group. Also decides who is an administrator.
    Creator,
}

/// Why a person cannot change a group in this way.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum GroupDenied {
    /// The role does not allow it.
    #[error("this role does not allow it")]
    NotAllowed,
    /// The person it is about, or the one who does it, is not in the group.
    #[error("not a member of the group")]
    NotMember,
    /// The person is in the group.
    #[error("already a member of the group")]
    AlreadyMember,
    /// There are [`MAX_MEMBERS`] already, or too many chains to tell a new member about.
    #[error("the group is full")]
    Full,
    /// The name is empty, too long or has control characters.
    #[error("the name is not acceptable")]
    InvalidName,
    /// A number has reached its end.
    #[error("no numbers are left")]
    Exhausted,
}

/// A place in a chain.
type Place = (ChainId, u64);

/// Ends of the chains of one period, by generation: control and messages.
type Stops = BTreeMap<u64, (u64, u64)>;

#[derive(Debug, Clone, PartialEq, Eq)]
struct Admission {
    order: u32,
    /// By author, period and generation.
    starts: BTreeMap<(ProfileId, u32, u64), u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Closing {
    stops: Stops,
    /// The operation of somebody else that did it. Nothing if the person has left.
    removal: Option<Place>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Period {
    admission: Admission,
    closing: Option<Closing>,
}

/// One person who is or was in a group.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Member {
    periods: BTreeMap<u32, Period>,
    card: Option<(Place, Card)>,
    is_present: bool,
    is_waiting: bool,
    is_admin: bool,
}

impl Member {
    /// The number of the last membership.
    #[must_use]
    pub fn period(&self) -> u32 {
        self.periods
            .last_key_value()
            .map_or(0, |(number, _)| *number)
    }

    /// Whether the person belongs to the group now.
    #[must_use]
    pub fn is_present(&self) -> bool {
        self.is_present
    }

    /// Whether the person was added but there is no room.
    #[must_use]
    pub fn is_waiting(&self) -> bool {
        self.is_waiting
    }

    /// Whether the person themselves has gone, as opposed to having been removed.
    #[must_use]
    pub fn has_left(&self) -> bool {
        let last = self.periods.last_key_value();
        let closing = last.and_then(|(_, period)| period.closing.as_ref());
        closing.is_some_and(|closing| closing.removal.is_none())
    }

    /// What the person last told about themselves.
    #[must_use]
    pub fn card(&self) -> Option<&Card> {
        self.card.as_ref().map(|(_, card)| card)
    }

    /// The generation of the device that wrote the [`card`](Self::card).
    #[must_use]
    pub fn card_generation(&self) -> Option<u64> {
        self.card.as_ref().map(|((chain, _), _)| chain.generation)
    }

    /// Whether the person has accepted the present membership.
    #[must_use]
    pub fn has_joined(&self) -> bool {
        let period = self.card.as_ref().map(|((chain, _), _)| chain.period);
        period == Some(self.period())
    }
}

/// What the operations of a group amount to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupState {
    creator: ProfileId,
    name: Option<String>,
    revision: u32,
    members: BTreeMap<ProfileId, Member>,
    roles: Roles,
}

/// A change of a role by the creator.
#[derive(Debug, Clone, PartialEq, Eq)]
struct RoleChange {
    place: Place,
    lengths: BTreeMap<u64, u64>,
}

/// A stretch of somebody's control chains in which they were an administrator.
struct Tenure<'a> {
    appointed: &'a RoleChange,
    dismissed: Option<&'a RoleChange>,
}

impl Tenure<'_> {
    fn covers(&self, generation: u64, number: u64) -> bool {
        let length = |change: &RoleChange| change.lengths.get(&generation).copied().unwrap_or(0);
        number >= length(self.appointed)
            && self.dismissed.is_none_or(|change| number < length(change))
    }
}

/// Changes of roles by person and period, then by their number.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Roles(BTreeMap<(ProfileId, u32), BTreeMap<u32, RoleChange>>);

impl Roles {
    fn add(&mut self, person: (ProfileId, u32), number: u32, change: RoleChange) {
        // Two devices of the creator may have used the same number. The newer one is
        // right.
        match self.0.entry(person).or_default().entry(number) {
            Entry::Vacant(place) => {
                place.insert(change);
            }
            Entry::Occupied(mut known) => {
                let order = |change: &RoleChange| (change.place.0.generation, change.place.1);
                if order(&change) > order(known.get()) {
                    known.insert(change);
                }
            }
        }
    }

    fn changes(&self, person: ProfileId, period: u32) -> impl Iterator<Item = (&u32, &RoleChange)> {
        self.0.get(&(person, period)).into_iter().flatten()
    }

    /// The number of the last change, or 0.
    fn last(&self, person: ProfileId, period: u32) -> u32 {
        let last = self.changes(person, period).last();
        last.map_or(0, |(number, _)| *number)
    }

    fn tenures(&self, person: ProfileId, period: u32) -> Vec<Tenure<'_>> {
        let mut tenures = Vec::new();
        let mut open = None;
        for (number, change) in self.changes(person, period) {
            if number % 2 == 1 {
                open = open.or(Some(change));
            } else if let Some(appointed) = open.take() {
                let dismissed = Some(change);
                tenures.push(Tenure {
                    appointed,
                    dismissed,
                });
            }
        }
        tenures.extend(open.map(|appointed| Tenure {
            appointed,
            dismissed: None,
        }));
        tenures
    }
}

/// An operation of somebody who had the right to it.
struct Order<'a> {
    place: Place,
    operation: &'a Operation,
}

impl Order<'_> {
    fn author(&self) -> ProfileId {
        self.place.0.author
    }
}

/// Lengthens `stops` where `more` allows more.
fn extend(stops: &mut Stops, more: &[ChainStop]) {
    for stop in more {
        let (control, messages) = stops.entry(stop.generation).or_default();
        *control = (*control).max(stop.control);
        *messages = (*messages).max(stop.messages);
    }
}

fn control_stop(stops: &Stops, generation: u64) -> u64 {
    stops.get(&generation).map_or(0, |(control, _)| *control)
}

/// The operations that the one who wrote them had the right to, in the order in
/// which they are applied, and the changes of roles.
fn counted(creator: ProfileId, operations: &Operations) -> (Vec<Order<'_>>, Roles) {
    let is_authority = |chain: &ChainId| chain.author == creator && chain.period == 1;
    let control = || {
        let all = operations.iter();
        all.filter(|(chain, _)| chain.kind == ChainKind::Control)
    };

    // First what the creator says, which depends on nobody else.
    let mut orders = Vec::new();
    for (chain, own) in control().filter(|(chain, _)| is_authority(chain)) {
        orders.extend(until_leaving(own).map(|(number, operation)| Order {
            place: (*chain, *number),
            operation,
        }));
    }
    let mut roles = Roles::default();
    let mut dismissals: BTreeMap<(ProfileId, u32), Stops> = BTreeMap::new();
    for Order { place, operation } in &orders {
        let place = *place;
        match operation {
            Operation::Appoint {
                member,
                period,
                change,
                from: lengths,
            } if change % 2 == 1 && *member != creator && *period > 0 => {
                let lengths = lengths.iter().copied().collect();
                roles.add((*member, *period), *change, RoleChange { place, lengths });
            }
            Operation::Dismiss {
                member,
                period,
                change,
                to: lengths,
            } if change.is_multiple_of(2) && *change > 0 => {
                let lengths = lengths.iter().copied().collect();
                roles.add((*member, *period), *change, RoleChange { place, lengths });
            }
            Operation::Remove {
                member,
                period,
                stops,
                ..
            } => extend(dismissals.entry((*member, *period)).or_default(), stops),
            _ => {}
        }
    }

    // Then what administrators say, which depends only on the creator.
    for (chain, own) in control().filter(|(chain, _)| !is_authority(chain)) {
        let (author, period, generation) = (chain.author, chain.period, chain.generation);
        let tenures = roles.tenures(author, period);
        let stops = dismissals.get(&(author, period));
        let counts = |number: u64| {
            tenures.iter().any(|t| t.covers(generation, number))
                && stops.is_none_or(|stops| number < control_stop(stops, generation))
        };
        let counting = until_leaving(own).filter(|(number, _)| counts(*number));
        orders.extend(counting.map(|(number, operation)| Order {
            place: (*chain, *number),
            operation,
        }));
    }
    // Where only one can win, the creator does, and else always the same one.
    orders.sort_by_key(|order| (!is_authority(&order.place.0), order.place));

    (orders, roles)
}

/// Operations up to the one with which the author leaves.
fn until_leaving(operations: &[(u64, Operation)]) -> impl Iterator<Item = &(u64, Operation)> {
    let mut has_left = false;
    operations.iter().take_while(move |(_, operation)| {
        let is_before = !has_left;
        has_left |= matches!(operation, Operation::Leave { .. });
        is_before
    })
}

impl GroupState {
    /// Works out the state of the group `group` that `creator` has made.
    #[must_use]
    pub fn evaluate(group: GroupId, creator: ProfileId, operations: &Operations) -> Self {
        let (orders, roles) = counted(creator, operations);
        let control = || {
            let all = operations.iter();
            all.filter(|(chain, _)| chain.kind == ChainKind::Control)
        };

        let mut state = Self {
            creator,
            name: None,
            revision: 0,
            members: BTreeMap::new(),
            roles,
        };
        state.admit(&orders);
        state.name(group, &orders);
        state.close(&orders, control());
        state.introduce(control());
        state.count();
        state
    }

    /// The entries that tell what was done to the group, as far as it counts:
    /// its making, its names, who came and went, and who got another role.
    #[must_use]
    pub fn history(
        group: GroupId,
        creator: ProfileId,
        operations: &Operations,
    ) -> Vec<(ChainId, u64)> {
        let state = Self::evaluate(group, creator, operations);
        let (orders, _) = counted(creator, operations);
        let counting = orders.iter().filter(|order| match order.operation {
            Operation::Create { .. } => order.author() == creator,
            Operation::Remove {
                member,
                period,
                role_change,
                ..
            } => state.removes(order, *member, *period, *role_change),
            Operation::Card(_) | Operation::Leave { .. } => false,
            _ => true,
        });
        let mut all: Vec<_> = counting.map(|order| order.place).collect();
        for (chain, own) in operations {
            let period = state.members.get(&chain.author);
            let period = period.and_then(|member| member.periods.get(&chain.period));
            let is_removed = period.is_none_or(|period| {
                period
                    .closing
                    .as_ref()
                    .is_some_and(|closing| closing.removal.is_some())
            });
            if chain.kind != ChainKind::Control || is_removed {
                continue;
            }
            let leaving = own
                .iter()
                .find(|(_, operation)| matches!(operation, Operation::Leave { .. }));
            all.extend(leaving.map(|(number, _)| (*chain, *number)));
        }
        all
    }

    /// Whether this removal is one that its author may make.
    fn removes(&self, order: &Order<'_>, member: ProfileId, period: u32, role_change: u32) -> bool {
        let is_first_of_creator = member == self.creator && period == 1;
        let is_by_creator = order.author() == self.creator && order.place.0.period == 1;
        let last_change = self.roles.last(member, period);
        let is_ordinary = last_change.is_multiple_of(2) && role_change == last_change;
        !is_first_of_creator && member != order.author() && (is_by_creator || is_ordinary)
    }

    /// Finds out who was ever let in.
    fn admit(&mut self, orders: &[Order<'_>]) {
        let mut let_in = |member: ProfileId, period: u32, order: u32, starts: &[ChainStart]| {
            let member = self.members.entry(member).or_insert_with(|| Member {
                periods: BTreeMap::new(),
                card: None,
                is_present: false,
                is_waiting: false,
                is_admin: false,
            });
            member.periods.entry(period).or_insert_with(|| Period {
                admission: Admission {
                    order,
                    starts: starts
                        .iter()
                        .map(|s| ((s.author, s.period, s.generation), s.first))
                        .collect(),
                },
                closing: None,
            });
        };
        let_in(self.creator, 1, 0, &[]);
        for order in orders {
            if let Operation::Add {
                member,
                period: period @ 1..,
                order,
                starts,
            } = order.operation
            {
                let_in(*member, *period, *order, starts);
            }
        }
        // Whoever was appointed is a member, even if the one who added them had no
        // right to do so.
        for (member, period) in self.roles.0.keys() {
            let_in(*member, *period, 0, &[]);
        }
    }

    fn name(&mut self, group: GroupId, orders: &[Order<'_>]) {
        for Order { place, operation } in orders {
            let (revision, name) = match operation {
                Operation::Create { nonce, name }
                    if place.0.author == self.creator
                        && GroupId::of(&self.creator, nonce) == group =>
                {
                    (0, name)
                }
                Operation::Rename { revision, name } => (*revision, name),
                _ => continue,
            };
            let is_newer = self.name.is_none() || revision > self.revision;
            // The creator may have used a number twice, on two devices.
            let is_later = revision == self.revision && place.0.author == self.creator;
            if is_valid_name(name) && (is_newer || is_later) {
                self.name = Some(name.clone());
                self.revision = revision;
            }
        }
    }

    fn close<'a>(
        &mut self,
        orders: &[Order<'_>],
        control: impl Iterator<Item = (&'a ChainId, &'a Vec<(u64, Operation)>)>,
    ) {
        for order in orders {
            let Operation::Remove {
                member,
                period: number,
                role_change,
                stops,
            } = order.operation
            else {
                continue;
            };
            if !self.removes(order, *member, *number, *role_change) {
                continue;
            }
            let known = self.members.get_mut(member);
            if let Some(period) = known.and_then(|known| known.periods.get_mut(number)) {
                let closing = period.closing.get_or_insert_with(|| Closing {
                    stops: Stops::new(),
                    removal: Some(order.place),
                });
                extend(&mut closing.stops, stops);
            }
        }
        for (chain, own) in control {
            let known = self.members.get_mut(&chain.author);
            let Some(period) = known.and_then(|known| known.periods.get_mut(&chain.period)) else {
                continue;
            };
            let leaving = own.iter().find_map(|(number, operation)| match operation {
                Operation::Leave { stops } => Some((*number, stops)),
                _ => None,
            });
            let Some((number, stops)) = leaving else {
                continue;
            };
            if period.closing.as_ref().is_some_and(|c| c.removal.is_some()) {
                continue;
            }
            let closing = period.closing.get_or_insert_with(|| Closing {
                stops: Stops::new(),
                removal: None,
            });
            extend(&mut closing.stops, stops);
            let own = ChainStop {
                generation: chain.generation,
                control: number + 1,
                messages: 0,
            };
            extend(&mut closing.stops, &[own]);
        }
    }

    fn introduce<'a>(
        &mut self,
        control: impl Iterator<Item = (&'a ChainId, &'a Vec<(u64, Operation)>)>,
    ) {
        // Chains come in the order of their periods and generations, so the last card
        // is the newest.
        for (chain, own) in control {
            let Some(member) = self.members.get_mut(&chain.author) else {
                continue;
            };
            let Some(period) = member.periods.get(&chain.period) else {
                continue;
            };
            let end = period.closing.as_ref().map_or(u64::MAX, |closing| {
                control_stop(&closing.stops, chain.generation)
            });
            for (number, operation) in own.iter().filter(|(number, _)| *number < end) {
                if let Operation::Card(card) = operation
                    && card.address_of(&chain.author).is_some()
                {
                    member.card = Some(((*chain, *number), card.clone()));
                }
            }
        }
    }

    /// Finds out who is there now, as far as there is room.
    fn count(&mut self) {
        let mut present: Vec<(u32, ProfileId)> = Vec::new();
        for (profile, member) in &self.members {
            if let Some((_, last)) = member.periods.last_key_value()
                && last.closing.is_none()
            {
                present.push((last.admission.order, *profile));
            }
        }
        present.sort_unstable();
        for (index, (_, profile)) in present.iter().enumerate() {
            if let Some(member) = self.members.get_mut(profile) {
                member.is_present = index < MAX_MEMBERS;
                member.is_waiting = !member.is_present;
                let last_change = self.roles.last(*profile, member.period());
                member.is_admin = member.is_present && last_change % 2 == 1;
            }
        }
    }

    /// Who made the group.
    #[must_use]
    pub fn creator(&self) -> ProfileId {
        self.creator
    }

    /// The name of the group. Nothing while the creator's first entry is missing.
    #[must_use]
    pub fn group_name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    /// Everybody who was ever let in.
    pub fn members(&self) -> impl Iterator<Item = (&ProfileId, &Member)> {
        self.members.iter()
    }

    /// One of them.
    #[must_use]
    pub fn member(&self, profile: &ProfileId) -> Option<&Member> {
        self.members.get(profile)
    }

    /// Whether this person belongs to the group now.
    #[must_use]
    pub fn is_present(&self, profile: &ProfileId) -> bool {
        self.member(profile).is_some_and(Member::is_present)
    }

    /// What this person may do now. Nothing if they are not in the group.
    #[must_use]
    pub fn role(&self, profile: &ProfileId) -> Option<Role> {
        let member = self.member(profile).filter(|member| member.is_present)?;
        Some(if *profile == self.creator && member.period() == 1 {
            Role::Creator
        } else if member.is_admin {
            Role::Admin
        } else {
            Role::Member
        })
    }

    /// Who let this person in for the present membership.
    #[must_use]
    pub fn added_by(&self, profile: &ProfileId, operations: &Operations) -> Vec<ProfileId> {
        let Some(period) = self.member(profile).map(Member::period) else {
            return Vec::new();
        };
        let adds = |(_, operation): &(u64, Operation)| {
            matches!(operation, Operation::Add { member, period: number, .. }
                if member == profile && *number == period)
        };
        let authors = operations.iter().filter(|(_, own)| own.iter().any(adds));
        let mut authors: Vec<_> = authors.map(|(chain, _)| chain.author).collect();
        authors.dedup();
        authors
    }

    /// Whether the author of a chain was ever more than an ordinary member in its period.
    /// Of everybody else only a few entries of the control chain matter.
    #[must_use]
    pub fn had_office(&self, chain: &ChainId) -> bool {
        let is_creator = chain.author == self.creator && chain.period == 1;
        is_creator || self.roles.last(chain.author, chain.period) > 0
    }

    fn period(&self, chain: &ChainId) -> Option<&Period> {
        self.member(&chain.author)?.periods.get(&chain.period)
    }

    /// How many entries of a chain count. Nothing if there should be no such chain. The
    /// end of a chain of somebody who is still there is not known: [`u64::MAX`].
    ///
    /// An entry after the end may already be here. It was written by somebody who had
    /// been removed, or was no administrator any more.
    #[must_use]
    pub fn end(&self, chain: &ChainId) -> Option<u64> {
        let period = self.period(chain)?;
        let Some(closing) = &period.closing else {
            return Some(u64::MAX);
        };
        let stop = closing.stops.get(&chain.generation).copied();
        let (control, messages) = stop.unwrap_or_default();
        if chain.kind == ChainKind::Messages {
            return Some(messages);
        }
        // What the person did as an administrator counts as far as the creator says,
        // whatever another administrator has seen of it.
        let is_final = closing
            .removal
            .is_some_and(|(removal, _)| removal.author == self.creator && removal.period == 1);
        let ends = self.roles.tenures(chain.author, chain.period).into_iter();
        let ends = ends.filter_map(|tenure| tenure.dismissed);
        let ends = ends.map(|change| change.lengths.get(&chain.generation).copied().unwrap_or(0));
        let as_admin = if is_final { 0 } else { ends.max().unwrap_or(0) };
        Some(control.max(as_admin))
    }

    /// The first entry of a message chain that `reader` may see.
    #[must_use]
    pub fn start(&self, reader: &ProfileId, chain: &ChainId) -> u64 {
        if chain.kind == ChainKind::Control || chain.author == *reader {
            return 0;
        }
        let member = self.member(reader);
        let last = member.and_then(|member| member.periods.last_key_value());
        last.map_or(u64::MAX, |(_, period)| {
            let key = (chain.author, chain.period, chain.generation);
            period.admission.starts.get(&key).copied().unwrap_or(0)
        })
    }

    /// How many entries of a chain `reader` may have.
    ///
    /// Somebody who was removed gets only what proves it: the chain of the one who did
    /// it up to that entry, and that of the creator up to where they were appointed.
    /// All of that is older than the removal.
    #[must_use]
    pub fn readable(&self, reader: &ProfileId, chain: &ChainId) -> u64 {
        let Some(member) = self.member(reader) else {
            return 0;
        };
        if member.is_present || chain.author == *reader {
            return u64::MAX;
        }
        if chain.kind == ChainKind::Messages {
            return 0;
        }
        if member.is_waiting {
            return u64::MAX;
        }
        let last = member.periods.last_key_value();
        let closing = last.and_then(|(_, period)| period.closing.as_ref());
        let Some((removal, number)) = closing.and_then(|closing| closing.removal) else {
            return 0;
        };
        let mut allowed = if removal == *chain { number + 1 } else { 0 };
        let tenures = self.roles.tenures(removal.author, removal.period);
        let tenure = tenures
            .iter()
            .find(|t| t.covers(removal.generation, number));
        let appointed = tenure.map(|tenure| tenure.appointed.place);
        let own = self.roles.changes(*reader, member.period());
        for (place, number) in own.map(|(_, change)| change.place).chain(appointed) {
            if place == *chain {
                allowed = allowed.max(number + 1);
            }
        }
        allowed
    }

    fn check_role(&self, actor: &ProfileId, least: Role) -> Result<Role, GroupDenied> {
        let role = self.role(actor).ok_or(GroupDenied::NotMember)?;
        if role >= least {
            Ok(role)
        } else {
            Err(GroupDenied::NotAllowed)
        }
    }

    /// The operation with which `actor` lets somebody in. `heads` are the lengths of all
    /// chains that are known.
    ///
    /// # Errors
    ///
    /// Returns [`GroupDenied`] if that is not possible.
    pub fn add(
        &self,
        actor: &ProfileId,
        member: ProfileId,
        heads: &BTreeMap<ChainId, u64>,
    ) -> Result<Operation, GroupDenied> {
        self.check_role(actor, Role::Admin)?;
        let known = self.member(&member);
        if known.is_some_and(|known| known.is_present || known.is_waiting) {
            return Err(GroupDenied::AlreadyMember);
        }
        let present = self.members.values().filter(|m| m.is_present);
        if present.count() >= MAX_MEMBERS {
            return Err(GroupDenied::Full);
        }
        let chains = heads.iter();
        let chains =
            chains.filter(|(chain, first)| chain.kind == ChainKind::Messages && **first > 0);
        let starts: Vec<_> = chains
            .map(|(chain, first)| ChainStart {
                author: chain.author,
                period: chain.period,
                generation: chain.generation,
                first: *first,
            })
            .collect();
        if starts.len() > MAX_STARTS {
            return Err(GroupDenied::Full);
        }
        let all = self.members.values().flat_map(|m| m.periods.values());
        let order = all.map(|period| period.admission.order).max();
        Ok(Operation::Add {
            member,
            period: next(known.map_or(0, Member::period))?,
            order: order.unwrap_or(0).saturating_add(1),
            starts,
        })
    }

    /// The operation with which `actor` removes somebody else.
    ///
    /// # Errors
    ///
    /// Returns [`GroupDenied`] if that is not possible.
    pub fn remove(
        &self,
        actor: &ProfileId,
        member: ProfileId,
        heads: &BTreeMap<ChainId, u64>,
    ) -> Result<Operation, GroupDenied> {
        let role = self.check_role(actor, Role::Admin)?;
        let known = self.member(&member);
        let known = known.filter(|known| known.is_present || known.is_waiting);
        let period = known.ok_or(GroupDenied::NotMember)?.period();
        let is_protected = self.role(&member).is_some_and(|other| other >= Role::Admin);
        if member == *actor || (is_protected && role != Role::Creator) {
            return Err(GroupDenied::NotAllowed);
        }
        Ok(Operation::Remove {
            member,
            period,
            role_change: self.roles.last(member, period),
            stops: stops_of(&member, period, heads),
        })
    }

    /// The operation with which `actor` makes somebody an administrator or takes that
    /// back.
    ///
    /// # Errors
    ///
    /// Returns [`GroupDenied`] if that is not possible, also if nothing would change.
    pub fn set_admin(
        &self,
        actor: &ProfileId,
        member: ProfileId,
        is_admin: bool,
        heads: &BTreeMap<ChainId, u64>,
    ) -> Result<Operation, GroupDenied> {
        self.check_role(actor, Role::Creator)?;
        let role = self.role(&member).ok_or(GroupDenied::NotMember)?;
        if role == Role::Creator || (role == Role::Admin) == is_admin {
            return Err(GroupDenied::NotAllowed);
        }
        let period = self.member(&member).map_or(0, Member::period);
        let change = next(self.roles.last(member, period))?;
        let lengths = stops_of(&member, period, heads).into_iter();
        let lengths = lengths.map(|stop| (stop.generation, stop.control));
        let lengths = lengths.collect();
        Ok(if is_admin {
            Operation::Appoint {
                member,
                period,
                change,
                from: lengths,
            }
        } else {
            Operation::Dismiss {
                member,
                period,
                change,
                to: lengths,
            }
        })
    }

    /// The operation with which `actor` renames the group.
    ///
    /// # Errors
    ///
    /// Returns [`GroupDenied`] if that is not possible.
    pub fn rename(&self, actor: &ProfileId, name: String) -> Result<Operation, GroupDenied> {
        self.check_role(actor, Role::Admin)?;
        if !is_valid_name(&name) {
            return Err(GroupDenied::InvalidName);
        }
        Ok(Operation::Rename {
            revision: next(self.revision)?,
            name,
        })
    }

    /// The operation with which `actor` leaves the group, or declines to join it.
    ///
    /// # Errors
    ///
    /// Returns [`GroupDenied::NotMember`].
    pub fn leave(
        &self,
        actor: &ProfileId,
        heads: &BTreeMap<ChainId, u64>,
    ) -> Result<Operation, GroupDenied> {
        let member = self.member(actor);
        let member = member.filter(|member| member.is_present || member.is_waiting);
        let period = member.ok_or(GroupDenied::NotMember)?.period();
        Ok(Operation::Leave {
            stops: stops_of(actor, period, heads),
        })
    }
}

fn next(number: u32) -> Result<u32, GroupDenied> {
    number.checked_add(1).ok_or(GroupDenied::Exhausted)
}

fn stops_of(author: &ProfileId, period: u32, heads: &BTreeMap<ChainId, u64>) -> Vec<ChainStop> {
    let mut stops = Stops::new();
    let own = heads.iter();
    for (chain, length) in own.filter(|(c, _)| c.author == *author && c.period == period) {
        let (control, messages) = stops.entry(chain.generation).or_default();
        match chain.kind {
            ChainKind::Control => *control = *length,
            ChainKind::Messages => *messages = *length,
        }
    }
    let stops = stops.into_iter();
    stops
        .map(|(generation, (control, messages))| ChainStop {
            generation,
            control,
            messages,
        })
        .collect()
}
