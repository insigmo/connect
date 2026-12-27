//! Changes of a group by people who do not know about each other's.

use std::collections::BTreeMap;

use connect_core::{
    group_log::{ChainId, ChainKind, GroupId},
    group_state::{
        Card, ChainStop, GroupDenied, GroupState, MAX_MEMBERS, Member, Operation, Operations, Role,
    },
    identity::{InviteAddress, InviteAddressProof, ProfileId, ProfileKey},
};
use proptest::prelude::*;

const NONCE: [u8; 16] = [7; 16];

fn key(seed: u8) -> ProfileKey {
    ProfileKey::from_secret_bytes(&[seed; 32])
}

fn id(seed: u8) -> ProfileId {
    key(seed).public()
}

fn card(seed: u8, name: &str) -> Operation {
    let address = InviteAddress::from_bytes(*id(seed).as_bytes()).unwrap();
    let proof = InviteAddressProof::issue(&key(seed), address);
    Operation::Card(Card::new(name.into(), &proof, Vec::new()))
}

/// One device with what it knows of the group of person 1.
#[derive(Clone)]
struct Device {
    seed: u8,
    generation: u64,
    known: Operations,
    messages: BTreeMap<ChainId, u64>,
}

impl Device {
    fn creator() -> Self {
        let mut device = Self {
            seed: 1,
            generation: 1,
            known: Operations::new(),
            messages: BTreeMap::new(),
        };
        device.write(Operation::Create {
            nonce: NONCE,
            name: "Hiking".into(),
        });
        device.write(card(1, "One"));
        device
    }

    /// The device of somebody else with the same knowledge.
    fn of(&self, seed: u8) -> Self {
        Self {
            seed,
            ..self.clone()
        }
    }

    fn state(&self) -> GroupState {
        GroupState::evaluate(GroupId::of(&id(1), &NONCE), id(1), &self.known)
    }

    fn chain(&self, kind: ChainKind) -> ChainId {
        let author = id(self.seed);
        let state = self.state();
        ChainId {
            author,
            period: state.member(&author).map_or(1, Member::period),
            generation: self.generation,
            kind,
        }
    }

    fn write(&mut self, operation: Operation) {
        let chain = self.chain(ChainKind::Control);
        let own = self.known.entry(chain).or_default();
        own.push((own.len() as u64, operation));
    }

    fn say(&mut self, count: u64) {
        *self
            .messages
            .entry(self.chain(ChainKind::Messages))
            .or_default() += count;
    }

    fn heads(&self) -> BTreeMap<ChainId, u64> {
        let control = self.known.iter();
        let control = control.map(|(chain, own)| (*chain, own.len() as u64));
        control
            .chain(self.messages.iter().map(|(c, n)| (*c, *n)))
            .collect()
    }

    fn try_act(
        &mut self,
        act: impl FnOnce(
            &GroupState,
            &ProfileId,
            &BTreeMap<ChainId, u64>,
        ) -> Result<Operation, GroupDenied>,
    ) -> Result<(), GroupDenied> {
        let operation = act(&self.state(), &id(self.seed), &self.heads())?;
        self.write(operation);
        Ok(())
    }

    fn add(&mut self, seed: u8) {
        self.try_act(|state, own, heads| state.add(own, id(seed), heads))
            .unwrap();
    }

    fn remove(&mut self, seed: u8) {
        self.try_act(|state, own, heads| state.remove(own, id(seed), heads))
            .unwrap();
    }

    fn set_admin(&mut self, seed: u8, is_admin: bool) {
        self.try_act(|state, own, heads| state.set_admin(own, id(seed), is_admin, heads))
            .unwrap();
    }

    fn rename(&mut self, name: &str) {
        self.try_act(|state, own, _| state.rename(own, name.into()))
            .unwrap();
    }

    fn leave(&mut self) {
        self.try_act(GroupState::leave).unwrap();
    }

    /// Learns everything that `other` knows.
    fn learn(&mut self, other: &Self) {
        for (chain, own) in &other.known {
            let known = self.known.entry(*chain).or_default();
            known.extend(own.iter().skip(known.len()).cloned());
        }
        for (chain, length) in &other.messages {
            let known = self.messages.entry(*chain).or_default();
            *known = (*known).max(*length);
        }
    }

    fn role(&self, seed: u8) -> Option<Role> {
        self.state().role(&id(seed))
    }
}

/// Lets all of them learn everything and checks that they agree.
fn meet(devices: &mut [&mut Device]) -> GroupState {
    let mut all = devices[0].clone();
    for device in devices.iter() {
        all.learn(device);
    }
    for device in devices.iter_mut() {
        device.learn(&all);
        assert_eq!(device.state(), all.state());
    }
    all.state()
}

/// A group of persons 1 to `count`, in which 2 and 3 are administrators.
fn group(count: u8) -> Vec<Device> {
    let mut creator = Device::creator();
    for seed in 2..=count {
        creator.add(seed);
    }
    creator.set_admin(2, true);
    creator.set_admin(3, true);
    let mut devices: Vec<_> = (1..=count).map(|seed| creator.of(seed)).collect();
    let mut all = creator;
    for device in &mut devices[1..] {
        device.write(card(device.seed, "Name"));
        all.learn(device);
    }
    for device in &mut devices {
        device.learn(&all);
    }
    devices
}

#[test]
fn roles_decide_who_may_do_what() {
    let mut devices = group(5);
    let roles: Vec<_> = (1..=6).map(|seed| devices[0].role(seed)).collect();
    let (admin, member) = (Some(Role::Admin), Some(Role::Member));
    assert_eq!(
        roles,
        [Some(Role::Creator), admin, admin, member, member, None]
    );
    assert!(devices[0].state().members().all(|(_, m)| m.has_joined()));

    let denied = Err(GroupDenied::NotAllowed);
    let [one, two, _, four, _] = &mut devices[..] else {
        unreachable!()
    };
    assert_eq!(four.try_act(|s, own, h| s.add(own, id(9), h)), denied);
    assert_eq!(four.try_act(|s, own, _| s.rename(own, "x".into())), denied);
    assert_eq!(two.try_act(|s, own, h| s.remove(own, id(3), h)), denied);
    assert_eq!(two.try_act(|s, own, h| s.remove(own, id(1), h)), denied);
    let appoint = two.try_act(|s, own, h| s.set_admin(own, id(4), true, h));
    assert_eq!(appoint, denied);
    let twice = one.try_act(|s, own, h| s.add(own, id(4), h));
    assert_eq!(twice, Err(GroupDenied::AlreadyMember));
    let empty = one.try_act(|s, own, _| s.rename(own, " ".into()));
    assert_eq!(empty, Err(GroupDenied::InvalidName));

    two.remove(4);
    one.rename("Climbing");
    let state = meet(&mut [one, two]);
    assert_eq!(state.role(&id(4)), None);
    assert_eq!(state.group_name(), Some("Climbing"));
}

/// Somebody who ignores the rules can sign what they like.
#[test]
fn operations_without_the_right_to_them_do_nothing() {
    let mut devices = group(5);
    let before = devices[0].state();
    let four = &mut devices[3];
    let stops = vec![ChainStop {
        generation: 1,
        control: 0,
        messages: 0,
    }];
    for operation in [
        Operation::Create {
            nonce: NONCE,
            name: "Mine".into(),
        },
        Operation::Rename {
            revision: 9,
            name: "Mine".into(),
        },
        Operation::Add {
            member: id(9),
            period: 1,
            order: 0,
            starts: Vec::new(),
        },
        Operation::Remove {
            member: id(5),
            period: 1,
            role_change: 0,
            stops: stops.clone(),
        },
        Operation::Appoint {
            member: id(4),
            period: 1,
            change: 1,
            from: Vec::new(),
        },
        Operation::Dismiss {
            member: id(2),
            period: 1,
            change: 2,
            to: Vec::new(),
        },
    ] {
        four.write(operation);
    }
    assert_eq!(four.state(), before);
    // Nor does becoming an administrator make it count afterwards.
    let four = four.clone();
    devices[0].learn(&four);
    devices[0].set_admin(4, true);
    let state = devices[0].state();
    assert_eq!(state.role(&id(4)), Some(Role::Admin));
    assert!(state.is_present(&id(5)) && state.member(&id(9)).is_none());
    assert_eq!(state.group_name(), Some("Hiking"));

    // An administrator cannot remove another one or the creator either.
    let mut two = devices[1].clone();
    for member in [1, 3] {
        two.write(Operation::Remove {
            member: id(member),
            period: 1,
            role_change: 1,
            stops: stops.clone(),
        });
    }
    let state = two.state();
    assert_eq!(state.role(&id(1)), Some(Role::Creator));
    assert_eq!(state.role(&id(3)), Some(Role::Admin));
}

#[test]
fn a_dismissed_administrator_cannot_date_back() {
    let mut devices = group(5);
    let [one, two, _, _, five] = &mut devices[..] else {
        unreachable!()
    };
    two.add(6);
    one.learn(two);
    one.set_admin(2, false);
    // Written without knowing, or pretending so.
    two.remove(4);
    two.add(7);
    let state = meet(&mut [one, two, five]);
    assert_eq!(state.role(&id(2)), Some(Role::Member));
    // What the creator had seen stays.
    assert!(state.is_present(&id(6)) && state.is_present(&id(4)));
    assert!(state.member(&id(7)).is_none());

    // A new appointment does not bring the old operations to life.
    one.set_admin(2, true);
    let state = meet(&mut [one, two]);
    assert_eq!(state.role(&id(2)), Some(Role::Admin));
    assert!(state.is_present(&id(4)) && state.member(&id(7)).is_none());
    two.remove(4);
    assert!(!meet(&mut [one, two]).is_present(&id(4)));
}

#[test]
fn a_removed_administrator_has_no_say_any_more() {
    let mut devices = group(5);
    let [one, two, three, ..] = &mut devices[..] else {
        unreachable!()
    };
    one.remove(2);
    two.remove(5);
    two.add(8);
    let state = meet(&mut [one, two, three]);
    assert!(!state.is_present(&id(2)) && state.is_present(&id(5)));
    assert!(state.member(&id(8)).is_none());
    // Coming back, they are an ordinary member.
    three.add(2);
    let state = meet(&mut [one, two, three]);
    assert_eq!(state.role(&id(2)), Some(Role::Member));
    assert_eq!(state.member(&id(2)).unwrap().period(), 2);
    assert!(!state.member(&id(2)).unwrap().has_joined());
}

#[test]
fn a_removal_wins_within_a_period_and_a_return_over_it() {
    let mut devices = group(5);
    let [one, two, three, ..] = &mut devices[..] else {
        unreachable!()
    };
    // Two remove the same person, and one of them regrets it.
    two.remove(5);
    three.remove(5);
    three.add(5);
    let state = meet(&mut [one, two, three]);
    assert!(state.is_present(&id(5)));

    // Both let somebody in, and one removes them again.
    two.add(6);
    three.add(6);
    three.remove(6);
    let state = meet(&mut [one, two, three]);
    assert!(!state.is_present(&id(6)));
}

#[test]
fn an_appointment_protects_from_administrators() {
    let mut devices = group(5);
    let [one, two, _, four, _] = &mut devices[..] else {
        unreachable!()
    };
    one.set_admin(4, true);
    two.remove(4);
    let state = meet(&mut [one, two, four]);
    assert_eq!(state.role(&id(4)), Some(Role::Admin));
    // The old removal does not come back when they are dismissed.
    one.set_admin(4, false);
    let state = meet(&mut [one, two, four]);
    assert_eq!(state.role(&id(4)), Some(Role::Member));
    two.remove(4);
    assert!(!meet(&mut [one, two, four]).is_present(&id(4)));
}

/// What one of those who removed somebody has seen still counts.
#[test]
fn messages_end_where_somebody_saw_them_last() {
    let mut devices = group(5);
    let [one, two, three, four, five] = &mut devices[..] else {
        unreachable!()
    };
    let chain = five.chain(ChainKind::Messages);
    five.say(3);
    two.learn(five);
    five.say(2);
    three.learn(five);
    five.say(4);
    two.remove(5);
    three.remove(5);
    // The removed one says that they had left before, with everything they wrote.
    five.leave();
    let state = meet(&mut [one, two, three, four, five]);
    assert_eq!(state.end(&chain), Some(5));
    assert!(!state.member(&id(5)).unwrap().has_left());
    let device = ChainId {
        generation: 2,
        ..chain
    };
    assert_eq!(state.end(&device), Some(0));

    four.say(6);
    let chain = four.chain(ChainKind::Messages);
    four.leave();
    let state = meet(&mut [one, four]);
    assert!(state.member(&id(4)).unwrap().has_left());
    assert_eq!(state.end(&chain), Some(6));
    let next = ChainId { period: 2, ..chain };
    assert_eq!(state.end(&next), None);
}

#[test]
fn a_new_member_starts_where_the_other_had_got() {
    let mut devices = group(4);
    let [one, two, ..] = &mut devices[..] else {
        unreachable!()
    };
    one.say(5);
    let (chain, control) = (
        one.chain(ChainKind::Messages),
        one.chain(ChainKind::Control),
    );
    two.learn(one);
    one.say(1);
    two.add(6);
    let state = meet(&mut [one, two]);
    assert_eq!(state.start(&id(6), &chain), 5);
    assert_eq!(state.start(&id(6), &control), 0);
    assert_eq!(state.start(&id(4), &chain), 0);
    assert_eq!(state.readable(&id(6), &chain), u64::MAX);
    assert_eq!(state.readable(&id(9), &control), 0);
    assert_eq!(state.start(&id(9), &chain), u64::MAX);
}

#[test]
fn a_removed_member_gets_only_the_proof() {
    let mut devices = group(5);
    let [one, two, _, four, _] = &mut devices[..] else {
        unreachable!()
    };
    one.set_admin(4, true);
    one.set_admin(4, false);
    let known_by_creator = one.known[&one.chain(ChainKind::Control)].len() as u64;
    let state = meet(&mut [one, two]);
    assert_eq!(state.role(&id(4)), Some(Role::Member));
    two.remove(4);
    let removal = two.known[&two.chain(ChainKind::Control)].len() as u64;
    two.add(7);
    one.learn(two);
    one.add(8);
    let state = meet(&mut [one, two]);
    let of = |device: &Device, kind| state.readable(&id(4), &device.chain(kind));
    assert_eq!(of(two, ChainKind::Control), removal);
    assert_eq!(of(one, ChainKind::Control), known_by_creator);
    assert_eq!(of(one, ChainKind::Messages), 0);
    assert_eq!(of(four, ChainKind::Control), u64::MAX);

    // That is enough to see it.
    for giver in [&*one, &*two] {
        let chain = giver.chain(ChainKind::Control);
        let limit = usize::try_from(of(giver, ChainKind::Control)).unwrap();
        let shown = giver.known[&chain][..limit].to_vec();
        four.known.insert(chain, shown);
    }
    assert!(!four.state().is_present(&id(4)));
    assert!(four.state().member(&id(7)).is_none());
}

#[test]
fn those_who_came_last_wait_when_there_is_no_room() {
    let mut devices = group(3);
    let [one, two, three] = &mut devices[..] else {
        unreachable!()
    };
    let most = u8::try_from(MAX_MEMBERS).unwrap();
    for seed in 4..most {
        one.add(seed);
    }
    two.learn(one);
    three.learn(one);
    two.add(100);
    three.add(101);
    let full = three.try_act(|s, own, h| s.add(own, id(102), h));
    assert_eq!(full, Err(GroupDenied::Full));
    let state = meet(&mut [one, two, three]);
    let present = state.members().filter(|(_, m)| m.is_present()).count();
    assert_eq!(present, MAX_MEMBERS);
    let waiting: Vec<_> = state.members().filter(|(_, m)| m.is_waiting()).collect();
    assert_eq!(waiting.len(), 1);
    assert!([id(100), id(101)].contains(waiting[0].0));
    one.remove(20);
    let state = meet(&mut [one, two, three]);
    assert!(state.is_present(&id(100)) && state.is_present(&id(101)));
}

/// A restored device goes on in chains of its own.
#[test]
fn the_creator_goes_on_from_a_new_device() {
    let mut devices = group(4);
    let [one, two, ..] = &mut devices[..] else {
        unreachable!()
    };
    let mut restored = one.clone();
    restored.generation = 50;
    one.remove(4);
    restored.write(card(1, "New phone"));
    restored.rename("After");
    restored.set_admin(3, false);
    let state = meet(&mut [one, two, &mut restored]);
    assert!(!state.is_present(&id(4)));
    assert_eq!(state.role(&id(3)), Some(Role::Member));
    assert_eq!(state.group_name(), Some("After"));
    let creator = state.member(&id(1)).unwrap();
    assert_eq!(creator.card().unwrap().name, "New phone");
    assert_eq!(creator.card_generation(), Some(50));
}

#[test]
fn a_card_of_somebody_else_is_none() {
    let mut devices = group(3);
    let two = &mut devices[1];
    two.write(card(3, "Three"));
    let state = two.state();
    let member = state.member(&id(2)).unwrap();
    assert_eq!(member.card().unwrap().name, "Name");
}

#[derive(Debug, Clone)]
enum Step {
    Add(u8, u8),
    Remove(u8, u8),
    Admin(u8, u8, bool),
    Rename(u8, u8),
    Leave(u8),
    Say(u8),
    Meet(u8, u8),
}

fn step() -> impl Strategy<Value = Step> {
    let person = || 1..8_u8;
    prop_oneof![
        (person(), person()).prop_map(|(a, b)| Step::Add(a, b)),
        (person(), person()).prop_map(|(a, b)| Step::Remove(a, b)),
        (person(), person(), any::<bool>()).prop_map(|(a, b, on)| Step::Admin(a, b, on)),
        (person(), any::<u8>()).prop_map(|(a, name)| Step::Rename(a, name)),
        person().prop_map(Step::Leave),
        person().prop_map(Step::Say),
        (person(), person()).prop_map(|(a, b)| Step::Meet(a, b)),
    ]
}

proptest! {
    /// Whatever people do while they are apart, the creator stays, nobody is an
    /// administrator without being a member, and the order of learning is irrelevant.
    #[test]
    fn everybody_ends_in_the_same_state(steps in prop::collection::vec(step(), 1..60)) {
        let mut devices = group(7);
        for step in steps {
            let act = |device: &mut Device, step: Step| match step {
                Step::Add(_, b) => device.try_act(|s, own, h| s.add(own, id(b), h)),
                Step::Remove(_, b) => device.try_act(|s, own, h| s.remove(own, id(b), h)),
                Step::Admin(_, b, on) => device.try_act(|s, own, h| s.set_admin(own, id(b), on, h)),
                Step::Rename(_, name) => device.try_act(|s, own, _| s.rename(own, name.to_string())),
                Step::Leave(_) => device.try_act(GroupState::leave),
                Step::Say(_) => { device.say(1); Ok(()) }
                Step::Meet(..) => Ok(()),
            };
            match step {
                Step::Meet(a, b) => {
                    let other = devices[usize::from(b) - 1].clone();
                    devices[usize::from(a) - 1].learn(&other);
                }
                // The creator would end the experiment.
                Step::Leave(1) => {}
                Step::Add(a, _) | Step::Remove(a, _) | Step::Admin(a, ..) | Step::Rename(a, _)
                | Step::Leave(a) | Step::Say(a) => {
                    let _ = act(&mut devices[usize::from(a) - 1], step);
                }
            }
        }
        let mut forth = devices[0].clone();
        let mut back = devices[6].clone();
        for index in 0..7 {
            forth.learn(&devices[index]);
            back.learn(&devices[6 - index]);
        }
        let state = forth.state();
        prop_assert_eq!(&state, &back.state());
        prop_assert_eq!(state.role(&id(1)), Some(Role::Creator));
        for (profile, member) in state.members() {
            let role = state.role(profile);
            prop_assert_eq!(role.is_some(), member.is_present());
        }
    }
}
