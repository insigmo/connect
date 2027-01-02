//! Groups of several databases that talk to each other without a network.

use std::collections::BTreeMap;

use connect_core::{
    content_store::ContentHash,
    group_log::{ChainEnd, ChainId, ChainKind, EntryHash, GroupEntry, GroupId},
    group_state::{Card, GroupDenied, Operation, Role},
    identity::{InviteAddressProof, ProfileId},
};
use connect_store::{
    Accepted, Attachment, BOARD_COLORS, BOARD_HEIGHT, BOARD_WIDTH, Deed, FileState, GroupContent,
    GroupItem, GroupLimits, GroupMessage, GroupRules, GroupSigner, GroupStanding, InvalidContent,
    MAX_STROKE_POINTS, OfferOutcome, PageStart, Position, Store, StoreError, Stroke, Withheld,
};

use super::{NOW, Person, attachment, database_key, invite_address, key, profile};

/// Somebody with a device of a certain generation.
struct Member {
    person: Person,
    generation: u64,
}

fn card(seed: u8) -> Card {
    let proof = InviteAddressProof::issue(&key(seed), invite_address(seed));
    Card::new(format!("Person {seed}"), &proof, Vec::new())
}

fn signed<T>(seed: u8, generation: u64, act: impl FnOnce(&GroupSigner<'_>) -> T) -> T {
    let key = key(seed);
    let signer = GroupSigner {
        key: &key,
        generation,
    };
    act(&signer)
}

impl Member {
    fn new(seed: u8) -> Self {
        Self {
            person: Person::new(seed),
            generation: 1,
        }
    }

    fn id(&self) -> ProfileId {
        self.person.profile()
    }

    fn act<T>(&mut self, act: impl FnOnce(&mut Store, &GroupSigner<'_>) -> T) -> T {
        let store = &mut self.person.store;
        signed(self.person.seed, self.generation, |signer| {
            act(store, signer)
        })
    }

    fn try_send(
        &mut self,
        group: &GroupId,
        content: GroupContent,
    ) -> Result<EntryHash, StoreError> {
        self.act(|store, signer| {
            store.send_group_message(signer, group, content, NOW, |_| Ok::<_, StoreError>(()))
        })
    }

    fn say(&mut self, group: &GroupId, text: &str) -> EntryHash {
        self.try_send(group, GroupContent::text(text)).unwrap()
    }

    fn send_file(&mut self, group: &GroupId, file: Attachment) -> EntryHash {
        let content = GroupContent {
            attachments: vec![file],
            ..GroupContent::default()
        };
        self.try_send(group, content).unwrap()
    }

    fn add(&mut self, group: &GroupId, seed: u8) -> Result<(), StoreError> {
        self.act(|store, signer| store.add_group_member(signer, group, profile(seed), NOW))
    }

    fn remove(&mut self, group: &GroupId, seed: u8) {
        self.act(|store, signer| store.remove_group_member(signer, group, profile(seed), NOW))
            .unwrap();
    }

    fn set_admin(&mut self, group: &GroupId, seed: u8, is_admin: bool) {
        self.act(|store, signer| {
            store.set_group_admin(signer, group, profile(seed), is_admin, NOW)
        })
        .unwrap();
    }

    fn join(&mut self, group: &GroupId) {
        let card = card(self.person.seed);
        self.act(|store, signer| store.join_group(signer, group, card, NOW))
            .unwrap();
    }

    fn leave(&mut self, group: &GroupId) {
        self.act(|store, signer| store.leave_group(signer, group, NOW))
            .unwrap();
    }

    fn messages(&self, group: &GroupId) -> Vec<GroupMessage> {
        let store = &self.person.store;
        store.group_messages(group, PageStart::Newest, 200).unwrap()
    }

    fn texts(&self, group: &GroupId) -> Vec<String> {
        let messages = self.messages(group).into_iter();
        messages.map(|message| message.content.text).collect()
    }

    /// The same in an order that does not depend on the way.
    fn sorted(&self, group: &GroupId) -> Vec<String> {
        let mut texts = self.texts(group);
        texts.sort();
        texts
    }

    fn message(&self, group: &GroupId, id: EntryHash) -> GroupMessage {
        let found = self.person.store.group_message(group, &id).unwrap();
        found.expect("the message is there")
    }

    fn role(&self, group: &GroupId, seed: u8) -> Option<Role> {
        let group = self.person.store.group(group).unwrap().unwrap();
        let member = group.members.iter().find(|m| m.profile == profile(seed));
        member.and_then(|member| member.role)
    }

    fn standing(&self, group: &GroupId) -> Option<GroupStanding> {
        let group = self.person.store.group(group).unwrap();
        group.map(|group| group.standing)
    }

    /// Asks `giver` for everything that is missing, as the network would. Returns what
    /// happened with each answer.
    fn fetch(&mut self, giver: &Self, group: &GroupId) -> Vec<Accepted> {
        self.fetch_at(giver, group, NOW)
    }

    fn fetch_at(&mut self, giver: &Self, group: &GroupId, now: u64) -> Vec<Accepted> {
        let mut answers = Vec::new();
        let reader = self.id();
        for _ in 0..200 {
            let news = giver.person.store.group_news(group, &reader).unwrap();
            let Some(news) = news else {
                break;
            };
            let store = &mut self.person.store;
            let offer = store.offer_group(group, news.creator, news.nonce, now);
            assert_ne!(offer.unwrap(), OfferOutcome::Refused);
            let theirs: BTreeMap<_, _> = news.heads.into_iter().collect();
            let wanted = store.wanted_group_entries(group, self.generation, &theirs, now);
            let Some(wanted) = wanted.unwrap().entries.first().copied() else {
                break;
            };
            let (chain, from) = (wanted.chain, wanted.from);
            let items = given_entries(&giver.person.store, &reader, group, &chain, from);
            let accepted = store.accept_group_entries(group, &chain, &items, now);
            let accepted = accepted.unwrap();
            let is_stuck = accepted.stored == 0;
            answers.push(accepted);
            if is_stuck {
                break;
            }
        }
        answers
    }
}

fn given_entries(
    giver: &Store,
    reader: &ProfileId,
    group: &GroupId,
    chain: &ChainId,
    from: u64,
) -> Vec<GroupItem> {
    // So little at a time that several answers are needed.
    let items = giver.group_entries_for(reader, group, chain, from, 2000);
    items.unwrap()
}

/// Everybody fetches from everybody until nobody learns anything new.
fn meet(members: &mut [Member], group: &GroupId) {
    loop {
        let mut is_news = false;
        for reader in 0..members.len() {
            for giver in 0..members.len() {
                if reader != giver {
                    let (reader, giver) = pair(members, reader, giver);
                    let answers = reader.fetch(giver, group);
                    is_news |= answers.iter().any(|a| a.stored > 0);
                }
            }
        }
        if !is_news {
            return;
        }
    }
}

fn pair(members: &mut [Member], one: usize, other: usize) -> (&mut Member, &Member) {
    let [one, other] = members.get_disjoint_mut([one, other]).unwrap();
    (one, other)
}

/// Persons 1 to `count` in a group of person 1. Only the first one has the others as
/// contacts.
fn group_of(count: u8) -> (GroupId, Vec<Member>) {
    let mut members: Vec<_> = (1..=count).map(Member::new).collect();
    let create = |store: &mut Store, signer: &GroupSigner<'_>| {
        store.create_group(signer, "Hiking".into(), card(1), NOW)
    };
    let group = members[0].act(create).unwrap();
    for seed in 2..=count {
        members[0].person.approve(seed);
        members[usize::from(seed) - 1].person.approve(1);
        members[0].add(&group, seed).unwrap();
        let (new, creator) = pair(&mut members, usize::from(seed) - 1, 0);
        new.fetch(creator, &group);
        assert_eq!(new.standing(&group), Some(GroupStanding::Invited));
        new.join(&group);
    }
    meet(&mut members, &group);
    (group, members)
}

#[test]
fn everybody_has_everything_and_knows_who_wrote_it() {
    let (group, mut members) = group_of(5);
    let first = members[0].say(&group, "Where to?");
    meet(&mut members, &group);
    let reply = GroupContent {
        text: "To the lake".into(),
        attachments: vec![attachment("Map.pdf")],
        reply_to: Some(first),
        channel: None,
    };
    let reply = members[2].try_send(&group, reply).unwrap();
    meet(&mut members, &group);
    members[4]
        .act(|store, signer| store.react_in_group(signer, &group, reply, Some("👍".into()), NOW))
        .unwrap();
    members[0]
        .act(|store, signer| {
            store.edit_group_message(signer, &group, first, "Where to go?".into(), NOW)
        })
        .unwrap();
    meet(&mut members, &group);
    for member in &members {
        let [question, answer] = &member.messages(&group)[..] else {
            panic!("two messages");
        };
        assert_eq!((question.author, question.id), (profile(1), first));
        assert!(question.edited && question.content.text == "Where to go?");
        assert_eq!((answer.author, answer.id), (profile(3), reply));
        assert_eq!(answer.content.reply_to, Some(first));
        assert_eq!(answer.reactions[0].author, profile(5));
        let state = answer.file_states[0];
        assert_eq!(state == FileState::Available, member.id() == profile(3));
        let shown = member.person.store.group(&group).unwrap().unwrap();
        assert_eq!(shown.members.len(), 5);
        assert!(shown.members.iter().all(|m| m.has_joined));
    }

    // Reading.
    let store = &mut members[1].person.store;
    let unread = |store: &Store| store.group(&group).unwrap().unwrap().unread;
    assert_eq!(unread(store), 2);
    let all = store.group_messages(&group, PageStart::Newest, 9).unwrap();
    assert!(store.mark_group_read(&group, all[0].position).unwrap());
    assert_eq!(unread(store), 1);
    let far = Position::from_number(i64::MAX);
    assert!(store.mark_group_read(&group, far).unwrap());
    members[0].say(&group, "One more");
    meet(&mut members, &group);
    assert_eq!(unread(&members[1].person.store), 1);
}

#[test]
fn what_is_missing_comes_from_somebody_else_than_the_author() {
    let (group, mut members) = group_of(5);
    for number in 0..40 {
        members[1].say(&group, &format!("Message {number}"));
    }
    // The author meets one member and is never seen again.
    let (three, two) = pair(&mut members, 2, 1);
    three.fetch(two, &group);
    let author = members.remove(1);
    meet(&mut members, &group);
    for member in &members {
        assert_eq!(member.texts(&group), author.texts(&group));
    }
    // Fetching again brings nothing.
    let (one, three) = pair(&mut members, 0, 1);
    assert!(one.fetch(three, &group).is_empty());
}

#[test]
fn a_new_member_sees_nothing_older() {
    let (group, mut members) = group_of(5);
    members[1].say(&group, "Secret");
    meet(&mut members, &group);
    let mut new = Member::new(6);
    new.person.approve(1);
    members[0].person.approve(6);
    members[0].add(&group, 6).unwrap();
    // An old member who does not know about the new one gives them nothing.
    new.fetch(&members[0], &group);
    assert!(new.fetch(&members[3], &group).is_empty());
    new.join(&group);
    members.push(new);
    meet(&mut members, &group);
    members[1].say(&group, "Welcome");
    meet(&mut members, &group);
    assert_eq!(members[5].texts(&group), ["Welcome"]);
    assert_eq!(members[3].texts(&group), ["Secret", "Welcome"]);

    // Nor when asking for it.
    let chain = ChainId {
        author: profile(2),
        period: 1,
        generation: 1,
        kind: ChainKind::Messages,
    };
    let given = given_entries(&members[1].person.store, &profile(6), &group, &chain, 0);
    assert_eq!(given.len(), 1);
}

#[test]
fn an_invitation_needs_a_contact_and_consent() {
    let (group, mut members) = group_of(3);
    // Member 2 does not know person 6, and person 6 nobody.
    let denied = members[1].add(&group, 6);
    assert!(matches!(denied, Err(StoreError::UnknownContact)));
    members[0].person.approve(6);
    members[0].add(&group, 6).unwrap();
    let mut stranger = Member::new(6);
    stranger.fetch(&members[0], &group);
    assert_eq!(stranger.standing(&group), None);
    stranger
        .person
        .store
        .forget_offered_groups(Some(&group))
        .unwrap();

    // Now the inviter is a contact. Whoever passes it on does not matter.
    stranger.person.approve(1);
    let (two, one) = pair(&mut members, 1, 0);
    two.fetch(one, &group);
    stranger.fetch(&members[1], &group);
    assert_eq!(stranger.standing(&group), Some(GroupStanding::Invited));
    let shown = stranger.person.store.group(&group).unwrap().unwrap();
    assert_eq!(shown.invited_by, [profile(1)]);
    let early = stranger.try_send(&group, GroupContent::text("Hi"));
    assert!(matches!(early, Err(StoreError::NotInGroup)));
    let card = |member: &Member| {
        let newest = member.person.store.newest_card(&profile(6));
        newest.unwrap()
    };
    assert_eq!(card(&members[0]), None);

    // Declining is told, and then nothing is left of it.
    stranger.leave(&group);
    assert_eq!(stranger.standing(&group), None);
    let (one, _) = members.split_first_mut().unwrap();
    one.fetch(&stranger, &group);
    assert_eq!(one.role(&group, 6), None);
    let news = one.person.store.group_news(&group, &profile(6)).unwrap();
    assert!(news.is_some_and(|news| !news.is_member));
    let heads = one
        .person
        .store
        .wanted_group_entries(&group, 1, &BTreeMap::new(), NOW);
    assert!(heads.unwrap().entries.is_empty());
    let had = stranger.person.store.group_news(&group, &profile(1));
    let had = had.unwrap().unwrap().heads;
    assert!(
        stranger
            .person
            .store
            .group_received(&group, &profile(1), &had)
            .unwrap()
    );
    let left = stranger.person.store.groups_to_sync().unwrap();
    assert!(left.is_empty());
}

#[test]
fn a_removed_member_gets_nothing_new_and_keeps_the_old() {
    let (group, mut members) = group_of(5);
    members[0].say(&group, "Before");
    meet(&mut members, &group);
    members[0].remove(&group, 5);
    members[0].say(&group, "After");
    members[4].say(&group, "Written without knowing");
    // Has not heard of the removal yet.
    let (four, five) = pair(&mut members, 3, 4);
    four.fetch(five, &group);
    assert_eq!(four.texts(&group).len(), 2);
    meet(&mut members, &group);

    assert_eq!(members[4].standing(&group), Some(GroupStanding::Gone));
    let texts = members[4].texts(&group);
    assert_eq!(texts, ["Before", "Written without knowing"]);
    for member in &members[..4] {
        assert_eq!(member.role(&group, 5), None);
        assert_eq!(member.texts(&group), ["Before", "After"]);
    }
    let late = members[4].try_send(&group, GroupContent::text("Hello?"));
    assert!(matches!(late, Err(StoreError::NotInGroup)));

    // Coming back is a new membership with a new agreement.
    members[0].add(&group, 5).unwrap();
    meet(&mut members, &group);
    assert_eq!(members[4].standing(&group), Some(GroupStanding::Invited));
    members[4].join(&group);
    members[0].say(&group, "Again");
    members[4].say(&group, "Here");
    meet(&mut members, &group);
    let texts = members[4].sorted(&group);
    assert_eq!(
        texts,
        ["Again", "Before", "Here", "Written without knowing"]
    );
    assert_eq!(
        members[1].sorted(&group),
        ["After", "Again", "Before", "Here"]
    );
}

#[test]
fn conflicting_changes_end_the_same_way_for_all() {
    let (group, mut members) = group_of(6);
    members[0].set_admin(&group, 2, true);
    members[0].set_admin(&group, 3, true);
    meet(&mut members, &group);
    // All of this happens while nobody sees anybody.
    members[0].set_admin(&group, 2, false);
    members[1].remove(&group, 5);
    members[2].remove(&group, 6);
    members[1].act(|store, signer| {
        store
            .rename_group(signer, &group, "Mine".into(), NOW)
            .unwrap();
    });
    members[5].say(&group, "Still here");
    members[4].say(&group, "Me too");
    members[3].leave(&group);

    // In whatever order they meet.
    members.reverse();
    let (one, other) = pair(&mut members, 0, 3);
    one.fetch(other, &group);
    meet(&mut members, &group);
    members.reverse();
    let shown = |member: &Member| {
        let group = member.person.store.group(&group).unwrap().unwrap();
        let roles: Vec<_> = group.members.iter().map(|m| (m.profile, m.role)).collect();
        (group.name, roles)
    };
    // Person 2 was dismissed, so their removal of 5 and the new name do not count.
    for member in [&members[0], &members[1], &members[2], &members[4]] {
        assert_eq!(shown(member), shown(&members[0]));
        assert_eq!(member.sorted(&group), ["Me too"]);
    }
    let one = &members[0];
    assert_eq!(shown(one).0.as_deref(), Some("Hiking"));
    let roles: Vec<_> = (1..=6).map(|seed| one.role(&group, seed)).collect();
    let (member, admin) = (Some(Role::Member), Some(Role::Admin));
    assert_eq!(
        roles,
        [Some(Role::Creator), member, admin, None, member, None]
    );
}

#[test]
fn a_deleted_message_is_gone_everywhere() {
    let (group, mut members) = group_of(5);
    let file = attachment("Photo.jpg");
    let message = members[1].send_file(&group, file.clone());
    let edit = members[1].act(|store, signer| {
        store.edit_group_message(signer, &group, message, "Private caption".into(), NOW)
    });
    edit.unwrap();
    let (three, two) = pair(&mut members, 2, 1);
    three.fetch(two, &group);
    let hash = file.hash;
    let store = &mut members[2].person.store;
    assert!(store.group_file_arrived(&group, &message, &hash).unwrap());

    let foreign =
        members[2].act(|store, signer| store.delete_group_message(signer, &group, message, NOW));
    assert!(matches!(foreign, Err(StoreError::NotAuthor)));
    let unused =
        members[1].act(|store, signer| store.delete_group_message(signer, &group, message, NOW));
    assert_eq!(unused.unwrap(), [(message, hash)]);
    members[1].say(&group, "Next");
    let (three, two) = pair(&mut members, 2, 1);
    let unused: Vec<_> = three.fetch(two, &group);
    let unused: Vec<_> = unused.into_iter().flat_map(|a| a.unused).collect();
    assert_eq!(unused, [(message, hash)]);

    // The others get it from somebody else and never see the text.
    members.swap(1, 4);
    let two = members.pop().unwrap();
    meet(&mut members, &group);
    for member in members.iter().chain([&two]) {
        let gone = member.message(&group, message);
        assert!(gone.deleted && gone.content == GroupContent::default());
        assert_eq!(member.texts(&group), ["", "Next"]);
        let mut found = false;
        let look = |piece: Vec<u8>| {
            found |= piece.windows(7).any(|part| part == b"Private");
        };
        member.person.store.export(&[], look).unwrap();
        assert!(!found, "the text is still in the database");
    }
    let mut two = two;
    let again =
        two.act(|store, signer| store.edit_group_message(signer, &group, message, "x".into(), NOW));
    assert!(matches!(again, Err(StoreError::MessageDeleted)));
}

/// The entries that person 2 would send to person 3.
fn intercepted(members: &[Member], group: &GroupId) -> (ChainId, Vec<GroupItem>) {
    let chain = ChainId {
        author: profile(2),
        period: 1,
        generation: 1,
        kind: ChainKind::Messages,
    };
    let items = given_entries(&members[1].person.store, &profile(3), group, &chain, 0);
    (chain, items)
}

#[test]
fn forged_entries_are_refused() {
    let (group, mut members) = group_of(5);
    members[1].say(&group, "One");
    members[1].say(&group, "Two");
    let (chain, items) = intercepted(&members, &group);
    let three = &mut members[2].person.store;
    let mut accept = |chain: &ChainId, items: &[GroupItem]| {
        three
            .accept_group_entries(&group, chain, items, NOW)
            .unwrap()
    };

    let mut other_text = items.clone();
    other_text[0].payload = items[1].payload.clone();
    let mut no_text = items.clone();
    no_text[0].payload = None;
    let mut excused = no_text.clone();
    // Something else that the author has signed is no deletion.
    let excuse = (items[1].entry.clone(), items[1].payload.clone().unwrap());
    excused[0].deletion = Some(excuse);
    let mut other_signature = items.clone();
    *other_signature[0].entry.last_mut().unwrap() ^= 1;
    for forged in [other_text, no_text, excused, other_signature] {
        let accepted = accept(&chain, &forged);
        assert!(accepted.is_forged && accepted.stored == 0);
    }
    // Under the name of somebody else.
    let foreign = ChainId {
        author: profile(4),
        ..chain
    };
    assert!(accept(&foreign, &items).is_forged);
    // Out of order, and then as it should be, twice.
    assert_eq!(accept(&chain, &items[1..]).stored, 0);
    assert_eq!(accept(&chain, &items).stored, 2);
    let again = accept(&chain, &items);
    assert!(again.stored == 0 && !again.is_forged);
    assert_eq!(members[2].texts(&group), ["One", "Two"]);
}

#[test]
fn who_signs_two_versions_is_noticed() {
    let (group, mut members) = group_of(5);
    members[1].say(&group, "To Alice: yes");
    let (one, two) = pair(&mut members, 0, 1);
    one.fetch(two, &group);
    let (chain, mut items) = intercepted(&members, &group);
    let payload = items[0].payload.clone().unwrap();
    let other = ChainEnd::default().append(&key(2), group, chain, &payload[1..]);
    let other = other.unwrap();
    items[0].entry = other.encode();
    items[0].payload = Some(payload[1..].to_vec());
    let store = &mut members[0].person.store;
    let accepted = store.accept_group_entries(&group, &chain, &items, NOW);
    let accepted = accepted.unwrap();
    // Whoever has passed it on is not to blame.
    assert!(accepted.stored == 0 && !accepted.is_forged);
    let shown = store.group(&group).unwrap().unwrap();
    let split = shown.members.iter().filter(|m| m.is_split);
    assert_eq!(split.map(|m| m.profile).collect::<Vec<_>>(), [profile(2)]);

    // A new membership makes a new start.
    members[0].remove(&group, 2);
    members[0].add(&group, 2).unwrap();
    meet(&mut members, &group);
    members[1].join(&group);
    members[1].say(&group, "Sorry");
    meet(&mut members, &group);
    assert_eq!(members[0].texts(&group), ["To Alice: yes", "Sorry"]);
}

#[test]
fn a_flood_is_held_back_and_not_lost() {
    let (group, mut members) = group_of(5);
    let limits = GroupLimits {
        entries_per_hour: 20,
        ..GroupLimits::default()
    };
    members[0].person.store.set_group_limits(limits);
    for number in 0..100 {
        members[1].say(&group, &number.to_string());
    }
    members[2].say(&group, "Quiet");
    let (one, two) = pair(&mut members, 0, 1);
    one.fetch(two, &group);
    let count = one.texts(&group).len();
    assert!((18..=40).contains(&count), "{count}");
    let news = two.person.store.group_news(&group, &profile(1)).unwrap();
    let theirs = news.unwrap().heads.into_iter().collect();
    let store = &one.person.store;
    let wanted = store.wanted_group_entries(&group, 1, &theirs, NOW).unwrap();
    assert!(wanted.is_paused && wanted.entries.is_empty());
    // Others are not affected.
    let (one, three) = pair(&mut members, 0, 2);
    one.fetch(three, &group);
    assert!(one.texts(&group).contains(&"Quiet".to_owned()));
    let (one, two) = pair(&mut members, 0, 1);
    for hour in 1..8 {
        one.fetch_at(two, &group, NOW + hour * 3700);
    }
    assert_eq!(one.texts(&group).len(), 101);
}

#[test]
fn files_are_offered_only_within_the_group() {
    let (group, mut members) = group_of(5);
    let secret = attachment("Contract.pdf");
    let old = members[0].send_file(&group, secret.clone());
    meet(&mut members, &group);
    let hash = secret.hash;
    let offers = |member: &Member, peer: u8| {
        let store = &member.person.store;
        store.is_group_file_offered(&profile(peer), &group, &hash)
    };
    assert!(offers(&members[0], 2).unwrap());
    // Not before it was fetched here, wherever else the device has it from.
    assert!(!offers(&members[1], 3).unwrap());
    let none = std::collections::HashSet::new();
    let next = |member: &Member, peer: u8| {
        let store = &member.person.store;
        store.next_group_file(&profile(peer), &none).unwrap()
    };
    let wanted = next(&members[1], 1).unwrap();
    assert!(wanted.hash == hash && !wanted.is_shared);
    let store = &mut members[1].person.store;
    assert_eq!(
        store.group_messages_waiting_for(&group, &hash).unwrap(),
        [old]
    );
    assert!(store.group_file_arrived(&group, &old, &hash).unwrap());
    // Now anybody can have it from here.
    assert!(offers(&members[1], 3).unwrap() && next(&members[1], 1).is_none());

    // A new member names the same file to find out who has it.
    members[0].person.approve(6);
    members[0].add(&group, 6).unwrap();
    let mut new = Member::new(6);
    new.person.approve(1);
    new.fetch(&members[0], &group);
    new.join(&group);
    members.push(new);
    meet(&mut members, &group);
    let probe = members[5].send_file(&group, secret.clone());
    meet(&mut members, &group);
    assert!(!offers(&members[1], 6).unwrap());
    let wanted = next(&members[1], 6).unwrap();
    assert!(
        !wanted.is_shared,
        "not fetching it would tell the new member"
    );
    assert_eq!(
        members[1].message(&group, probe).file_states,
        [FileState::Waiting]
    );
    // The others do know that it is here.
    let again = members[2].send_file(&group, secret);
    let (two, three) = pair(&mut members, 1, 2);
    two.fetch(three, &group);
    assert_eq!(two.message(&group, again).file_states, [FileState::Waiting]);
    let waiting = two.person.store.group_messages_waiting_for(&group, &hash);
    assert_eq!(waiting.unwrap().len(), 2);
}

#[test]
fn many_large_files_wait_for_the_user() {
    let (group, mut members) = group_of(5);
    let limits = GroupLimits {
        file_bytes_per_day: 250,
        ..GroupLimits::default()
    };
    members[0].person.store.set_group_limits(limits);
    let sent: Vec<_> = (0..4)
        .map(|number| {
            let file = Attachment {
                hash: ContentHash::from_bytes([number; 32]),
                file_name: "File".into(),
                size: 100,
            };
            members[1].send_file(&group, file)
        })
        .collect();
    let (one, two) = pair(&mut members, 0, 1);
    one.fetch(two, &group);
    let states: Vec<_> = sent
        .iter()
        .map(|id| one.message(&group, *id).file_states[0])
        .collect();
    let (waiting, large) = (FileState::Waiting, FileState::TooLarge);
    assert_eq!(states, [waiting, waiting, large, large]);
    let hash = ContentHash::from_bytes([3; 32]);
    let store = &mut one.person.store;
    assert!(store.request_group_file(&group, &sent[3], &hash).unwrap());
    assert_eq!(one.message(&group, sent[3]).file_states, [waiting]);
}

#[test]
fn the_author_learns_who_has_a_message() {
    let (group, mut members) = group_of(5);
    let message = members[0].say(&group, "Who comes?");
    let counts = |member: &Member| {
        let shown = member.message(&group, message);
        (shown.received, shown.recipients)
    };
    assert_eq!(counts(&members[0]), (0, 4));
    let due = members[0].person.store.contacts_due(NOW).unwrap();
    assert_eq!(due.len(), 4);
    let (two, one) = pair(&mut members, 1, 0);
    two.fetch(one, &group);
    let (one, two) = pair(&mut members, 0, 1);
    let heads = two.person.store.group_news(&group, &profile(1)).unwrap();
    let heads = heads.unwrap().heads;
    let store = &mut one.person.store;
    assert!(store.group_received(&group, &profile(2), &heads).unwrap());
    assert!(!store.group_received(&group, &profile(2), &heads).unwrap());
    // Nobody can have more than was written.
    let lie: Vec<_> = heads.iter().map(|(chain, _)| (*chain, u64::MAX)).collect();
    store.group_received(&group, &profile(3), &lie).unwrap();
    assert_eq!(counts(one), (2, 4));
    let store = &one.person.store;
    let recipients = store.group_recipients(&group, &message).unwrap();
    let without: Vec<_> = recipients.iter().filter(|(_, has_it)| !has_it).collect();
    assert_eq!(without.len(), 2);
    let due = store.contacts_due(NOW).unwrap();
    assert!(!due.contains(&profile(2)) && due.contains(&profile(4)));
    members[0].say(&group, "And this?");
    let due = members[0].person.store.contacts_due(NOW).unwrap();
    assert_eq!(due.len(), 4);
}

#[test]
fn a_blocked_member_is_hidden_and_not_called() {
    let (group, mut members) = group_of(5);
    let message = members[0].say(&group, "Question");
    meet(&mut members, &group);
    members[2].say(&group, "Insult");
    members[2]
        .act(|store, signer| store.react_in_group(signer, &group, message, Some("👎".into()), NOW))
        .unwrap();
    let store = &mut members[1].person.store;
    let strangers = store.group_acquaintances().unwrap();
    assert_eq!(strangers.len(), 3);
    store.set_person_blocked(&profile(3), true).unwrap();
    let strangers = store.group_acquaintances().unwrap();
    assert!(!strangers.contains(&profile(3)) && strangers.len() == 2);
    meet(&mut members, &group);
    let two = &members[1];
    let shown = two.messages(&group);
    assert!(shown[1].is_blocked && shown[0].reactions.is_empty());
    let shown = two.person.store.group(&group).unwrap().unwrap();
    assert_eq!(shown.unread, 1);
    // It is kept for the others.
    let news = two.person.store.group_news(&group, &profile(4)).unwrap();
    let theirs = news.unwrap().heads;
    let is_there = |(chain, _): &(ChainId, u64)| {
        chain.author == profile(3) && chain.kind == ChainKind::Messages
    };
    assert!(theirs.iter().any(is_there));
    let store = &mut members[1].person.store;
    assert_eq!(store.blocked_people().unwrap(), [profile(3)]);
    store.set_person_blocked(&profile(3), false).unwrap();
    assert!(!store.is_person_blocked(&profile(3)).unwrap());
}

#[test]
fn a_copy_goes_on_in_chains_of_its_own() {
    let (group, mut members) = group_of(5);
    members[1].say(&group, "Before the backup");
    meet(&mut members, &group);
    let mut pieces = Vec::new();
    let store = &members[1].person.store;
    store.export(&[], |piece| pieces.push(piece)).unwrap();
    let last = members[1].say(&group, "After the backup");
    let (three, two) = pair(&mut members, 2, 1);
    three.fetch(two, &group);
    let old_phone = members.remove(1);

    let dir = tempfile::tempdir().unwrap();
    let pieces = pieces.into_iter().map(Ok::<_, StoreError>);
    let path = dir.path().join("db");
    let store = Store::import(&path, &database_key(), profile(2), pieces).unwrap();
    store.check_integrity().unwrap();
    let person = Person {
        seed: 2,
        dir,
        store,
    };
    let mut restored = Member {
        person,
        generation: 100,
    };
    // Written before anybody was met. In the old chain this would be a second version.
    restored.say(&group, "From the new phone");
    let new_card = Card {
        name: "New phone".into(),
        ..card(2)
    };
    let introduce = |store: &mut Store, signer: &GroupSigner<'_>| {
        store.introduce_to_groups(signer, &new_card, NOW).unwrap()
    };
    assert!(restored.act(introduce));
    assert!(!restored.act(introduce));
    members.push(restored);
    meet(&mut members, &group);
    let expected = [
        "After the backup",
        "Before the backup",
        "From the new phone",
    ];
    for member in &members {
        assert_eq!(member.sorted(&group), expected);
        let shown = member.person.store.group(&group).unwrap().unwrap();
        assert!(shown.members.iter().all(|m| !m.is_split));
        let (generation, card) = {
            let newest = member.person.store.newest_card(&profile(2));
            newest.unwrap().unwrap()
        };
        assert_eq!((generation, card.name.as_str()), (100, "New phone"));
    }
    // What the lost phone wrote can be changed from the new one.
    let restored = members.last_mut().unwrap();
    restored
        .act(|store, signer| store.edit_group_message(signer, &group, last, "Changed".into(), NOW))
        .unwrap();
    meet(&mut members, &group);
    assert_eq!(members[0].message(&group, last).content.text, "Changed");
    drop(old_phone);
}

#[test]
fn a_group_is_deleted_only_after_leaving() {
    let (group, mut members) = group_of(5);
    let file = attachment("Photo.jpg");
    members[4].send_file(&group, file);
    let early = members[4].person.store.delete_group(&group);
    assert!(matches!(early, Err(StoreError::StillInGroup)));
    members[4].leave(&group);
    assert_eq!(members[4].standing(&group), Some(GroupStanding::Gone));
    assert_eq!(members[4].texts(&group).len(), 1);
    let store = &mut members[4].person.store;
    assert_eq!(store.delete_group(&group).unwrap().len(), 1);
    assert!(store.groups().unwrap().is_empty());
    // Until somebody knows.
    let due = store.contacts_due(NOW).unwrap();
    assert_eq!(due, [profile(1)]);
    let (one, leaver) = pair(&mut members, 0, 4);
    one.fetch(leaver, &group);
    assert_eq!(one.role(&group, 5), None);
    let heads = one.person.store.group_news(&group, &profile(5)).unwrap();
    let heads = heads.unwrap().heads;
    let store = &mut members[4].person.store;
    assert!(store.group_received(&group, &profile(1), &heads).unwrap());
    assert!(store.contacts_due(NOW).unwrap().is_empty());
    assert!(store.groups_to_sync().unwrap().is_empty());
}

#[test]
fn limits_and_rules_have_their_errors() {
    let (group, mut members) = group_of(5);
    let one = &mut members[0];
    let empty = one.try_send(&group, GroupContent::default());
    let is_empty = |error| {
        matches!(
            error,
            Err(StoreError::InvalidContent(InvalidContent::Empty))
        )
    };
    assert!(is_empty(empty));
    let message = one.say(&group, "Text");
    let edit = one.act(|store, signer| {
        store
            .edit_group_message(signer, &group, message, String::new(), NOW)
            .map(|()| message)
    });
    assert!(is_empty(edit));
    let unknown = GroupId::from_bytes([1; 32]);
    let sent = one.try_send(&unknown, GroupContent::text("x"));
    assert!(matches!(sent, Err(StoreError::UnknownGroup)));
    let twice = one.add(&group, 2);
    let denied = GroupDenied::AlreadyMember;
    assert!(matches!(twice, Err(StoreError::GroupDenied(reason)) if reason == denied));
    // Nothing is stored if the files cannot be kept.
    let failed = one.act(|store, signer| {
        let content = GroupContent::text("Never");
        store.send_group_message(signer, &group, content, NOW, |_| {
            Err(StoreError::MessageIdInUse)
        })
    });
    assert!(failed.is_err() && one.texts(&group) == ["Text"]);

    // A group that its creator did not make.
    let two = &mut members[1].person.store;
    let offer = two.offer_group(&unknown, profile(1), [0; 16], NOW);
    assert_eq!(offer.unwrap(), OfferOutcome::Refused);
    for number in 0..40 {
        let nonce = [number; 16];
        let id = GroupId::of(&profile(9), &nonce);
        let _ = two.offer_group(&id, profile(9), nonce, NOW).unwrap();
    }
    let nonce = [99; 16];
    let id = GroupId::of(&profile(9), &nonce);
    let offer = two.offer_group(&id, profile(9), nonce, NOW).unwrap();
    assert_eq!(offer, OfferOutcome::Refused);
    two.forget_offered_groups(None).unwrap();
    let offer = two.offer_group(&id, profile(9), nonce, NOW).unwrap();
    assert_eq!(offer, OfferOutcome::Offered);
}

#[test]
fn an_ordinary_member_has_little_to_say_about_the_group() {
    let (group, mut members) = group_of(5);
    let limits = GroupLimits {
        member_control_bytes: 10_000,
        ..GroupLimits::default()
    };
    members[0].person.store.set_group_limits(limits);
    // As if the name changed all the time.
    for number in 0..100 {
        members[1].act(|store, signer| {
            let card = Card {
                name: number.to_string(),
                ..card(2)
            };
            store.introduce_to_groups(signer, &card, NOW).unwrap();
        });
    }
    let (one, two) = pair(&mut members, 0, 1);
    one.fetch(two, &group);
    let length = |member: &Member| {
        let news = member.person.store.group_news(&group, &profile(3)).unwrap();
        let heads = news.unwrap().heads.into_iter();
        let mut own = heads
            .filter(|(chain, _)| chain.author == profile(2) && chain.kind == ChainKind::Control);
        own.next().unwrap().1
    };
    assert_eq!(length(two), 101);
    assert!(length(one) < 60);
    // For an administrator everything matters.
    one.set_admin(&group, 2, true);
    one.fetch(two, &group);
    assert_eq!(length(one), 101);
}

/// Somebody who ignores the rules has a lot to say about a group.
#[test]
fn chains_that_nobody_was_let_in_for_are_not_wanted() {
    let (group, mut members) = group_of(5);
    let own = members[1].person.store.group_news(&group, &profile(1));
    let own = own.unwrap().unwrap().heads[0].0;
    let mut theirs = BTreeMap::new();
    for number in 0..100_u32 {
        let changed = [
            ChainId {
                author: profile(200),
                generation: number.into(),
                ..own
            },
            ChainId {
                period: number + 2,
                ..own
            },
            ChainId {
                author: profile(3),
                generation: u64::MAX,
                ..own
            },
        ];
        theirs.extend(changed.map(|chain| (chain, u64::MAX)));
    }
    let store = &members[0].person.store;
    let wanted = store.wanted_group_entries(&group, 1, &theirs, NOW).unwrap();
    assert!(wanted.entries.is_empty() && !wanted.is_paused);

    // A member can sign as many chains as they like, but only some are taken.
    let mut stored = 0;
    for generation in 2..60 {
        let chain = ChainId {
            author: profile(2),
            generation,
            period: 1,
            kind: ChainKind::Control,
        };
        let theirs = BTreeMap::from([(chain, 1)]);
        let store = &mut members[0].person.store;
        let wanted = store.wanted_group_entries(&group, 1, &theirs, NOW).unwrap();
        if wanted.entries.is_empty() {
            continue;
        }
        let payload = Operation::Card(card(2)).encode();
        let entry: GroupEntry = ChainEnd::default()
            .append(&key(2), group, chain, &payload)
            .unwrap();
        let item = GroupItem {
            entry: entry.encode(),
            payload: Some(payload),
            deletion: None,
        };
        let accepted = store.accept_group_entries(&group, &chain, &[item], NOW);
        stored += accepted.unwrap().stored;
    }
    assert_eq!(stored, 31);
}

#[test]
fn a_group_shares_one_pin_and_knows_which_message_is_quiet() {
    let (group, mut members) = group_of(3);
    let first = members[0].say(&group, "first");
    let quiet =
        members[1]
            .act(|store, signer| {
                let content = GroupContent::text("quiet");
                store.send_quiet_group_message(signer, &group, content, NOW, |_| {
                    Ok::<_, StoreError>(())
                })
            })
            .unwrap();
    meet(&mut members, &group);
    assert!(members[2].message(&group, quiet).quiet);
    assert!(!members[2].message(&group, first).quiet);

    let pin = |member: &mut Member, target| {
        member
            .act(|store, signer| store.pin_in_group(signer, &group, target, NOW))
            .unwrap();
    };
    let pinned = |member: &Member| member.person.store.group_pinned(&group).unwrap();
    pin(&mut members[1], Some(first));
    meet(&mut members, &group);
    assert!(members.iter().all(|member| pinned(member) == Some(first)));
    // Whoever has seen a pin replaces it, whatever their place in the order of members.
    pin(&mut members[2], Some(quiet));
    meet(&mut members, &group);
    assert!(members.iter().all(|member| pinned(member) == Some(quiet)));
    pin(&mut members[0], None);
    meet(&mut members, &group);
    assert!(members.iter().all(|member| pinned(member).is_none()));
}

#[test]
fn the_rules_of_an_administrator_hold_back_what_members_write_against_them() {
    let (group, mut members) = group_of(3);
    let rules = GroupRules {
        slow_seconds: 60,
        max_file_bytes: 10,
        words: vec!["Реклама".to_owned()],
        welcome: "Здравствуйте".to_owned(),
        banned: vec![profile(3)],
        channels: Vec::new(),
    };
    // Written before the rules arrived, and held back by them all the same.
    let spam = members[2].say(&group, "тут реклама");
    let by_member =
        members[1].act(|store, signer| store.set_group_rules(signer, &group, &rules, NOW));
    assert!(matches!(by_member, Err(StoreError::GroupDenied(_))));
    members[0]
        .act(|store, signer| store.set_group_rules(signer, &group, &rules, NOW))
        .unwrap();
    meet(&mut members, &group);
    for member in &members {
        assert_eq!(member.person.store.group_rules(&group).unwrap(), rules);
        assert_eq!(member.message(&group, spam).withheld, Some(Withheld::Word));
    }

    // The own application does not send against them.
    let refused = members[1].try_send(&group, GroupContent::text("ещё РЕКЛАМА"));
    assert!(matches!(
        refused,
        Err(StoreError::AgainstRules(Withheld::Word))
    ));
    let first = members[1].say(&group, "раз");
    let soon = members[1].try_send(&group, GroupContent::text("два"));
    assert!(matches!(
        soon,
        Err(StoreError::AgainstRules(Withheld::TooSoon))
    ));
    // Nobody binds an administrator.
    let own = members[0].say(&group, "реклама");
    let again = members[0].say(&group, "сразу ещё");
    meet(&mut members, &group);
    for id in [first, own, again] {
        assert_eq!(members[2].message(&group, id).withheld, None);
    }

    members[0].remove(&group, 3);
    let added = members[0].add(&group, 3);
    assert!(matches!(added, Err(StoreError::Banned)));

    // The rules of somebody who is not an administrator any more do not count.
    members[0].set_admin(&group, 2, true);
    meet(&mut members, &group);
    let open = GroupRules::default();
    members[1]
        .act(|store, signer| store.set_group_rules(signer, &group, &open, NOW))
        .unwrap();
    meet(&mut members, &group);
    assert_eq!(members[0].message(&group, spam).withheld, None);
    members[0].set_admin(&group, 2, false);
    meet(&mut members, &group);
    assert_eq!(
        members[0].message(&group, spam).withheld,
        Some(Withheld::Word)
    );
}

#[test]
fn the_log_tells_what_was_done_and_by_whom() {
    let (group, mut members) = group_of(3);
    members[0].set_admin(&group, 2, true);
    meet(&mut members, &group);
    members[1].remove(&group, 3);
    meet(&mut members, &group);
    let history = members[0].person.store.group_history(&group).unwrap();
    let done = |deed: &Deed, by: u8| {
        history
            .iter()
            .any(|event| event.deed == *deed && event.author == profile(by))
    };
    assert!(done(&Deed::Created, 1));
    assert!(done(&Deed::Added(profile(2)), 1));
    assert!(done(&Deed::Added(profile(3)), 1));
    assert!(done(&Deed::Appointed(profile(2)), 1));
    assert!(done(&Deed::Removed(profile(3)), 2));
    // Nobody else has more to tell.
    assert_eq!(history.len(), 5);
    let theirs = members[1].person.store.group_history(&group).unwrap();
    assert_eq!(theirs.len(), 5);
}

#[test]
fn a_channel_holds_what_was_written_in_it() {
    let (group, mut members) = group_of(3);
    let rules = GroupRules {
        channels: vec!["Объявления".to_owned(), "Еда".to_owned()],
        ..GroupRules::default()
    };
    members[0]
        .act(|store, signer| store.set_group_rules(signer, &group, &rules, NOW))
        .unwrap();
    meet(&mut members, &group);
    assert_eq!(members[1].person.store.group_rules(&group).unwrap(), rules);
    let common = members[1].say(&group, "everywhere");
    let content = GroupContent {
        channel: Some("Еда".to_owned()),
        ..GroupContent::text("soup")
    };
    let soup = members[1].try_send(&group, content).unwrap();
    meet(&mut members, &group);
    let read = |channel| {
        let store = &members[2].person.store;
        let found = store
            .group_channel_messages(&group, channel, PageStart::Newest, 10)
            .unwrap();
        found.iter().map(|message| message.id).collect::<Vec<_>>()
    };
    assert_eq!(read(None), [common, soup]);
    assert_eq!(read(Some("Еда")), [soup]);
    assert!(read(Some("Объявления")).is_empty());
    assert_eq!(
        members[2].message(&group, soup).content.channel.as_deref(),
        Some("Еда")
    );
}

#[test]
fn the_board_is_the_same_for_everybody() {
    let (group, mut members) = group_of(3);
    let line = |color| Stroke {
        color,
        width: 4,
        points: vec![(0, 0), (BOARD_WIDTH, BOARD_HEIGHT)],
    };
    let draw = |member: &mut Member, color, at| {
        let stroke = line(color);
        let drawn = member.act(|store, signer| store.draw_in_group(signer, &group, stroke, at));
        drawn.unwrap()
    };
    let board = |member: &Member| {
        let drawn = member.person.store.group_board(&group).unwrap();
        drawn
            .into_iter()
            .map(|d| (d.stroke.color, d.author))
            .collect::<Vec<_>>()
    };
    // Drawn while nobody sees anybody. The order is that of the clocks.
    let first = draw(&mut members[1], 1, NOW + 2);
    draw(&mut members[2], 2, NOW + 1);
    draw(&mut members[0], 0, NOW + 3);
    meet(&mut members, &group);
    let [one, two, three] = [1, 2, 3].map(|seed| members[seed - 1].id());
    for member in &members {
        assert_eq!(board(member), [(2, three), (1, two), (0, one)]);
        // A stroke is no message.
        assert_eq!(member.texts(&group), Vec::<String>::new());
    }

    // Anybody may take a stroke off, and it stays off.
    let erase = members[2].act(|store, signer| store.erase_in_group(signer, &group, &[first], NOW));
    erase.unwrap();
    meet(&mut members, &group);
    for member in &members {
        assert_eq!(board(member), [(2, three), (0, one)]);
    }

    // What somebody draws after being removed does not count.
    members[0].remove(&group, 2);
    draw(&mut members[1], 5, NOW + 4);
    meet(&mut members, &group);
    assert_eq!(board(&members[0]), [(2, three), (0, one)]);
    assert_eq!(board(&members[2]), [(2, three), (0, one)]);

    // What does not fit on a board is not drawn.
    for (color, width, points) in [
        (BOARD_COLORS, 4, vec![(1, 1)]),
        (0, 0, vec![(1, 1)]),
        (0, 4, vec![]),
        (0, 4, vec![(BOARD_WIDTH + 1, 0)]),
        (0, 4, vec![(1, 1); MAX_STROKE_POINTS + 1]),
    ] {
        let stroke = Stroke {
            color,
            width,
            points,
        };
        let refused =
            members[0].act(|store, signer| store.draw_in_group(signer, &group, stroke, NOW));
        assert!(matches!(
            refused,
            Err(StoreError::InvalidContent(InvalidContent::Stroke))
        ));
    }
}
