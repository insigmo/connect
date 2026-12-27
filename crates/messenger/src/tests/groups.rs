//! Groups of five phones. Only the first person has the others as contacts, so everybody
//! else meets over links that hide the IP address.

use std::fs;

use connect_core::{
    content_store::ContentHash,
    group_log::{ChainEnd, ChainId, ChainKind, EntryHash, GroupId},
    group_state::{Card, Operation, Role},
    identity::{InviteAddressProof, ProfileId},
};
use connect_net::{InviteEndpoint, InviteKey, RelayUrl, Relays};
use connect_store::{
    FileState, Group, GroupItem, GroupMessage, GroupStanding, PageStart, Store, StoreError,
};
use tokio::time::timeout;

use super::{
    LIMIT, Phone, Rogue, befriend, device_secret, hear, moving::Empty, profile_key, relay, tell,
    until, until_closed,
};
use crate::{
    Error, Event, GroupDraft, OutgoingFile,
    groups::wire::{GroupEntries, GroupHave, GroupRequest, GroupWire, LinkGreeting},
    protocol::{Hello, Message},
};

const NAMES: [&str; 6] = ["Alice", "Bob", "Carol", "Dave", "Eve", "Frank"];

impl Phone {
    pub(super) async fn group(&self, id: GroupId) -> Option<Group> {
        let read = move |store: &Store| store.group(&id);
        self.messenger.read(read).await.unwrap()
    }

    async fn standing(&self, id: GroupId) -> Option<GroupStanding> {
        self.group(id).await.map(|group| group.standing)
    }

    async fn role(&self, group: GroupId, member: ProfileId) -> Option<Role> {
        let group = self.group(group).await?;
        let member = group.members.iter().find(|m| m.profile == member);
        member.and_then(|member| member.role)
    }

    async fn group_messages(&self, id: GroupId) -> Vec<GroupMessage> {
        let read = move |store: &Store| store.group_messages(&id, PageStart::Newest, 200);
        self.messenger.read(read).await.unwrap()
    }

    /// The texts in the order of the alphabet, because everybody has them in another one.
    pub(super) async fn group_texts(&self, id: GroupId) -> Vec<String> {
        let messages = self.group_messages(id).await.into_iter();
        let mut texts: Vec<_> = messages.map(|message| message.content.text).collect();
        texts.sort();
        texts
    }

    pub(super) async fn say_to_group(&self, id: GroupId, text: &str) -> EntryHash {
        let sent = self.messenger.send_to_group(id, GroupDraft::text(text));
        sent.await.unwrap()
    }

    async fn send_file_to_group(&self, id: GroupId, content: &[u8]) -> EntryHash {
        let path = self.dir.path().join("source");
        fs::write(&path, content).unwrap();
        let name = "photo.jpg".into();
        let draft = GroupDraft {
            files: vec![OutgoingFile { path, name }],
            ..GroupDraft::default()
        };
        self.messenger.send_to_group(id, draft).await.unwrap()
    }

    async fn until_group_texts(&self, id: GroupId, expected: &[&str]) {
        until(&format!("{expected:?} at {}", self.name), async || {
            self.group_texts(id).await == expected
        })
        .await;
    }

    async fn until_group_file(&self, id: GroupId, message: EntryHash) {
        until("the file of the group", async || {
            let messages = self.group_messages(id).await;
            let found = messages.iter().find(|m| m.id == message);
            found.is_some_and(|m| m.file_states == [FileState::Available])
        })
        .await;
    }
}

/// People 1 to `count` in a group. Everybody has agreed and knows the others.
pub(super) async fn group_of(count: u8, relay: &RelayUrl) -> (GroupId, Vec<Phone>) {
    let mut phones = Vec::new();
    for seed in 1..=count {
        phones.push(Phone::new(seed, NAMES[usize::from(seed) - 1], relay).await);
    }
    for other in &phones[1..] {
        befriend(&phones[0], other).await;
    }
    let others = phones[1..].iter().map(Phone::id).collect();
    let group = phones[0].messenger.create_group("Hiking".into(), others);
    let group = group.await.unwrap();
    for phone in &phones[1..] {
        until("the invitation", async || {
            phone.standing(group).await == Some(GroupStanding::Invited)
        })
        .await;
        phone.messenger.join_group(group).await.unwrap();
    }
    for phone in &phones {
        until("everybody", async || {
            let shown = phone.group(group).await.unwrap();
            shown.members.len() == usize::from(count) && shown.members.iter().all(|m| m.has_joined)
        })
        .await;
    }
    (group, phones)
}

#[tokio::test(flavor = "multi_thread")]
async fn five_people_talk_and_do_not_have_to_know_each_other() {
    let (relay, _server) = relay().await;
    let (group, phones) = group_of(5, &relay).await;
    let mut expected = Vec::new();
    for phone in &phones {
        phone.say_to_group(group, phone.name).await;
        expected.push(phone.name);
    }
    for phone in &phones {
        phone.until_group_texts(group, &expected).await;
        // Everybody learns that all the others have it.
        until("four recipients", async || {
            let messages = phone.group_messages(group).await;
            let own = messages.iter().find(|m| m.author == phone.id()).unwrap();
            (own.received, own.recipients) == (4, 4)
        })
        .await;
    }
    let [alice, bob, carol, ..] = &phones[..] else {
        unreachable!()
    };
    // Nobody has become a contact, and there is no ordinary connection.
    assert!(!bob.is_contact(carol.id()).await);
    assert_eq!(bob.messenger.context.peers.count(&carol.id()), 0);
    let shown = bob.group(group).await.unwrap();
    let names: Vec<_> = shown
        .members
        .iter()
        .filter_map(|m| m.name.clone())
        .collect();
    assert!(names.contains(&"Carol".to_owned()));

    let message = alice.say_to_group(group, "Tomorow").await;
    let edited = alice
        .messenger
        .edit_in_group(group, message, "Tomorrow".into());
    edited.await.unwrap();
    until("the edited text", async || {
        carol
            .group_texts(group)
            .await
            .contains(&"Tomorrow".to_owned())
    })
    .await;
    let reaction = Some("👍".to_owned());
    let reacted = carol.messenger.react_in_group(group, message, reaction);
    reacted.await.unwrap();
    until("the reaction", async || {
        let messages = bob.group_messages(group).await;
        let found = messages.iter().find(|m| m.id == message);
        found.is_some_and(|m| m.reactions.first().is_some_and(|r| r.author == carol.id()))
    })
    .await;
    alice
        .messenger
        .delete_in_group(group, message)
        .await
        .unwrap();
    until("the deletion", async || {
        let messages = bob.group_messages(group).await;
        messages.iter().any(|m| m.id == message && m.deleted)
    })
    .await;
    assert!(alice.messenger.group_gaps(group).await.unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn what_was_missed_comes_from_somebody_else() {
    let (relay, _server) = relay().await;
    let (group, mut phones) = group_of(5, &relay).await;
    phones[4].stop().await;
    let photo: Vec<u8> = (0..700_000_u32).map(|n| n.to_le_bytes()[1]).collect();
    let picture = phones[1].send_file_to_group(group, &photo).await;
    phones[1].say_to_group(group, "While you were away").await;
    phones[2].until_group_file(group, picture).await;
    phones[2]
        .until_group_texts(group, &["", "While you were away"])
        .await;
    // The author is gone, and so is the only contact of the one who comes back.
    let recipients = async |author: &Phone| {
        let read = move |store: &Store| store.group_recipients(&group, &picture);
        author.messenger.read(read).await.unwrap()
    };
    let eve = phones[4].id();
    assert!(recipients(&phones[1]).await.contains(&(eve, false)));
    phones[1].stop().await;
    phones[0].stop().await;
    phones[4].start().await;
    phones[4]
        .until_group_texts(group, &["", "While you were away"])
        .await;
    phones[4].until_group_file(group, picture).await;
    let hash = ContentHash::of_reader(photo.as_slice()).unwrap();
    let is_same = fs::read(phones[4].object(&hash)).unwrap() == photo;
    assert!(is_same);
    let messages = phones[4].group_messages(group).await;
    assert!(messages.iter().all(|m| m.author == phones[1].id()));

    // The author learns later who has it.
    phones[1].start().await;
    until("news about the recipient", async || {
        recipients(&phones[1]).await.contains(&(eve, true))
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_removed_member_hears_of_it_and_nothing_else() {
    let (relay, _server) = relay().await;
    let (group, mut phones) = group_of(5, &relay).await;
    phones[0].say_to_group(group, "Before").await;
    phones[4].until_group_texts(group, &["Before"]).await;
    phones[4].stop().await;
    let eve = phones[4].id();
    let removed = phones[0].messenger.remove_from_group(group, eve);
    removed.await.unwrap();
    phones[0].say_to_group(group, "After").await;
    for phone in &phones[1..4] {
        phone.until_group_texts(group, &["After", "Before"]).await;
        assert_eq!(phone.role(group, eve).await, None);
    }
    // Only strangers are left, who do not have to talk to her any more.
    phones[0].stop().await;
    phones[4].start().await;
    until("the news", async || {
        phones[4].standing(group).await == Some(GroupStanding::Gone)
    })
    .await;
    assert_eq!(phones[4].group_texts(group).await, ["Before"]);
    let late = phones[4]
        .messenger
        .send_to_group(group, GroupDraft::text("Hi"));
    assert!(matches!(
        late.await,
        Err(Error::Store(StoreError::NotInGroup))
    ));

    // A new membership shows only what comes then.
    phones[0].start().await;
    phones[0].messenger.add_to_group(group, eve).await.unwrap();
    until("the second invitation", async || {
        phones[4].standing(group).await == Some(GroupStanding::Invited)
    })
    .await;
    phones[4].messenger.join_group(group).await.unwrap();
    phones[2].say_to_group(group, "Welcome back").await;
    phones[4]
        .until_group_texts(group, &["Before", "Welcome back"])
        .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn changes_made_apart_end_in_one_state() {
    let (relay, _server) = relay().await;
    let (group, mut phones) = group_of(6, &relay).await;
    let ids: Vec<ProfileId> = phones.iter().map(Phone::id).collect();
    for admin in [1, 2] {
        let made = phones[0].messenger.set_group_admin(group, ids[admin], true);
        made.await.unwrap();
    }
    for phone in &phones {
        until("two administrators", async || {
            phone.role(group, ids[1]).await == Some(Role::Admin)
                && phone.role(group, ids[2]).await == Some(Role::Admin)
        })
        .await;
    }
    for phone in &phones {
        phone.stop().await;
    }
    // Everybody is alone with their phone.
    phones[0].start().await;
    let dismissed = phones[0].messenger.set_group_admin(group, ids[1], false);
    dismissed.await.unwrap();
    phones[0].stop().await;
    phones[1].start().await;
    let removed = phones[1].messenger.remove_from_group(group, ids[4]);
    removed.await.unwrap();
    let renamed = phones[1].messenger.rename_group(group, "Mine".into());
    renamed.await.unwrap();
    phones[1].stop().await;
    phones[2].start().await;
    let removed = phones[2].messenger.remove_from_group(group, ids[5]);
    removed.await.unwrap();
    phones[2].stop().await;
    phones[5].start().await;
    phones[5].say_to_group(group, "Too late").await;
    phones[5].stop().await;
    phones[3].start().await;
    phones[3].messenger.leave_group(group).await.unwrap();

    for index in [1, 5, 4, 0, 2] {
        phones[index].start().await;
    }
    let (member, admin) = (Some(Role::Member), Some(Role::Admin));
    let expected = [Some(Role::Creator), member, admin, None, member, None];
    for index in [0, 1, 2, 4] {
        let phone = &phones[index];
        until("the common state", async || {
            let mut roles = Vec::new();
            for id in &ids {
                roles.push(phone.role(group, *id).await);
            }
            roles == expected
        })
        .await;
        assert_eq!(phone.group(group).await.unwrap().name.unwrap(), "Hiking");
        until("the end of a message that does not count", async || {
            phone.group_texts(group).await.is_empty()
        })
        .await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_invitation_can_be_declined() {
    let (relay, _server) = relay().await;
    let (group, phones) = group_of(5, &relay).await;
    let mut frank = Phone::new(6, "Frank", &relay).await;
    befriend(&phones[0], &frank).await;
    phones[1].say_to_group(group, "Before Frank").await;
    phones[0].until_group_texts(group, &["Before Frank"]).await;
    let added = phones[0].messenger.add_to_group(group, frank.id());
    added.await.unwrap();
    frank
        .until_event(|event| *event == Event::GroupsChanged)
        .await;
    let shown = frank.group(group).await.unwrap();
    assert_eq!(shown.standing, GroupStanding::Invited);
    assert_eq!(shown.invited_by, [phones[0].id()]);
    // Before he has agreed he sees nothing, and nobody sees his name.
    assert!(shown.last.is_none());
    let at_bob = phones[1].group(group).await.unwrap();
    assert!(
        at_bob
            .members
            .iter()
            .all(|m| m.name.as_deref() != Some("Frank"))
    );
    frank.messenger.leave_group(group).await.unwrap();
    assert!(frank.group(group).await.is_none());
    until("the refusal", async || {
        phones[2].role(group, frank.id()).await.is_none()
            && phones[0].role(group, frank.id()).await.is_none()
    })
    .await;
    until("the end of the group on his phone", async || {
        let left = frank.messenger.read(Store::groups_to_sync).await;
        left.unwrap().is_empty()
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_blocked_member_has_no_link() {
    let (relay, _server) = relay().await;
    let (group, phones) = group_of(5, &relay).await;
    let [_, bob, carol, dave, _] = &phones[..] else {
        unreachable!()
    };
    let has_link = |phone: &Phone, other: &Phone| {
        let groups = &phone.messenger.context.groups;
        groups.has_link(&other.id())
    };
    until("a link", async || has_link(bob, carol)).await;
    let blocked = bob.messenger.set_person_blocked(carol.id(), true);
    blocked.await.unwrap();
    until("the end of the link", async || {
        !has_link(bob, carol) && !has_link(carol, bob)
    })
    .await;
    carol.say_to_group(group, "Can you hear me?").await;
    // It comes from others and is not shown.
    until("the hidden message", async || {
        let messages = bob.group_messages(group).await;
        messages.first().is_some_and(|m| m.is_blocked)
    })
    .await;
    assert_eq!(bob.group(group).await.unwrap().unread, 0);
    carol.messenger.retry_now().await.unwrap();
    bob.say_to_group(group, "To everybody").await;
    dave.until_group_texts(group, &["Can you hear me?", "To everybody"])
        .await;
    assert!(!has_link(bob, carol));
    let unblocked = bob.messenger.set_person_blocked(carol.id(), false);
    unblocked.await.unwrap();
    until("a new link", async || has_link(bob, carol)).await;
}

/// After a restored backup the groups go on, and the lost phone is out.
#[tokio::test(flavor = "multi_thread")]
async fn a_restored_phone_goes_on_in_its_groups() {
    let (relay, _server) = relay().await;
    let (group, mut phones) = group_of(5, &relay).await;
    let photo = vec![5; 300_000];
    let picture = phones[1].send_file_to_group(group, &photo).await;
    phones[0].until_group_file(group, picture).await;
    let disk = tempfile::tempdir().unwrap();
    super::backup::back_up(&phones[0], &disk).await.unwrap();
    // Known to the others, but not to the backup.
    phones[0].say_to_group(group, "After the backup").await;
    phones[2]
        .until_group_texts(group, &["", "After the backup"])
        .await;
    phones[0].stop().await;
    phones[3].stop().await;

    let new = super::backup::replacement(&disk, 40, &relay).await;
    let hash = ContentHash::of_reader(photo.as_slice()).unwrap();
    assert!(new.object(&hash).exists());
    // At once, before anybody could tell what is missing.
    new.say_to_group(group, "From the new phone").await;
    let all = ["", "After the backup", "From the new phone"];
    new.until_group_texts(group, &all).await;
    phones[3].start().await;
    for phone in &phones[1..] {
        phone.until_group_texts(group, &all).await;
        let shown = phone.group(group).await.unwrap();
        assert!(shown.members.iter().all(|m| !m.is_split));
        let (id, generation) = (new.id(), new.generation);
        until("the card of the new phone", async || {
            let read = move |store: &Store| store.newest_card(&id);
            let card = phone.messenger.read(read).await.unwrap();
            card.is_some_and(|(newest, _)| newest == generation)
        })
        .await;
    }
    // Still the creator.
    let renamed = new.messenger.rename_group(group, "Climbing".into());
    renamed.await.unwrap();
    until("the new name", async || {
        phones[4].group(group).await.unwrap().name.as_deref() == Some("Climbing")
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn groups_move_with_the_profile() {
    let (relay, _server) = relay().await;
    let (group, mut phones) = group_of(5, &relay).await;
    let photo = vec![6; 300_000];
    let picture = phones[0].send_file_to_group(group, &photo).await;
    phones[4].until_group_file(group, picture).await;
    let mut empty = Empty::new(41, &relay).await;
    let code = empty.code();
    phones[0].messenger.start_move(&code).await.unwrap();
    let arrived = empty.arrived().await;
    let new = empty.take_over(arrived, true).await;
    phones[0].stop().await;
    let old = phones.remove(0);
    let hash = ContentHash::of_reader(photo.as_slice()).unwrap();
    assert!(new.object(&hash).exists());
    let recipients = new
        .messenger
        .read(move |store| store.group_recipients(&group, &picture));
    assert_eq!(recipients.await.unwrap().len(), 4);

    new.say_to_group(group, "I have moved").await;
    for phone in &phones {
        phone.until_group_texts(group, &["", "I have moved"]).await;
        until("the new device", async || {
            let id = new.id();
            let read = move |store: &Store| store.newest_card(&id);
            let card = phone.messenger.read(read).await.unwrap();
            card.is_some_and(|(generation, _)| generation == new.generation)
        })
        .await;
    }
    phones[1].say_to_group(group, "Welcome").await;
    let expected = ["", "I have moved", "Welcome"];
    new.until_group_texts(group, &expected).await;
    drop(old);
}

/// The invite endpoint of somebody who follows no rules.
async fn rogue_endpoint(seed: u8, relay: &RelayUrl) -> (InviteEndpoint, InviteAddressProof) {
    let key = InviteKey::from_secret_bytes(&device_secret(seed.wrapping_add(77), relay));
    let proof = InviteAddressProof::issue(&profile_key(seed), key.address());
    let relays = Relays::Urls(vec![relay.clone()]);
    let endpoint = InviteEndpoint::bind(key, &proof, relays, LIMIT).await;
    let endpoint = endpoint.unwrap();
    assert!(endpoint.wait_for_relay(LIMIT).await);
    (endpoint, proof)
}

fn control_chain(seed: u8, generation: u64) -> ChainId {
    ChainId {
        author: profile_key(seed).public(),
        period: 1,
        generation,
        kind: ChainKind::Control,
    }
}

/// A greeting with a card that `seed` has signed.
fn greeting(seed: u8, group: GroupId, generation: u64, proof: &InviteAddressProof) -> Vec<u8> {
    let card = Card::new("Rogue".into(), proof, Vec::new());
    let payload = Operation::Card(card).encode();
    let chain = control_chain(seed, generation);
    let entry = ChainEnd::default().append(&profile_key(seed), group, chain, &payload);
    let greeting = LinkGreeting {
        group,
        entry: entry.unwrap().encode(),
        payload,
    };
    postcard::to_stdvec(&greeting).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn only_members_with_their_newest_device_are_let_in() {
    let (relay, _server) = relay().await;
    let (group, phones) = group_of(5, &relay).await;
    let bob = &phones[1];
    let address = InviteAddressProof::issue(
        &profile_key(2),
        InviteKey::from_secret_bytes(&device_secret(202, &relay)).address(),
    );
    let connect = async |endpoint: &InviteEndpoint, greeting: &[u8]| {
        let connecting = endpoint.connect_member(&address, &[], greeting);
        timeout(LIMIT, connecting).await.unwrap()
    };
    // A stranger who knows the group.
    let (stranger, proof) = rogue_endpoint(9, &relay).await;
    let refused = connect(&stranger, &greeting(9, group, 1, &proof)).await;
    assert!(refused.is_err());
    // A member's old phone, whose card is older than the one that Bob knows.
    let (old, proof) = rogue_endpoint(3, &relay).await;
    let refused = connect(&old, &greeting(3, group, 0, &proof)).await;
    assert!(refused.is_err());
    // A card of another group, and one of somebody else.
    let other = GroupId::from_bytes([1; 32]);
    assert!(connect(&old, &greeting(3, other, 5, &proof)).await.is_err());
    assert!(connect(&old, &greeting(4, group, 5, &proof)).await.is_err());
    assert!(connect(&old, b"").await.is_err());

    // With the right to it, but talking nonsense.
    let link = connect(&old, &greeting(3, group, 5, &proof)).await.unwrap();
    let hello = Message::Hello(Hello {
        version: 1,
        name: "x".into(),
        address: "x".into(),
    });
    link.send_message(&hello.encode()).await.unwrap();
    timeout(LIMIT, link.closed()).await.expect("still open");
    assert_eq!(bob.group(group).await.unwrap().members.len(), 5);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_member_cannot_forge_or_withhold() {
    let (relay, _server) = relay().await;
    let (group, mut phones) = group_of(5, &relay).await;
    // Eve's phone is replaced by a program that follows no rules.
    phones[4].stop().await;
    let bob_message = phones[1].say_to_group(group, "Yes").await;
    phones[0].until_group_texts(group, &["Yes"]).await;
    phones[1].stop().await;
    phones[3].stop().await;
    let rogue = Rogue::new(5, &relay).await;
    let alice = &phones[0];
    let conn = rogue.join(alice).await;
    let bob_chain = ChainId {
        kind: ChainKind::Messages,
        ..control_chain(2, 1)
    };
    // She gets Bob's entry, as she should.
    let ask = Message::Group(GroupWire::Request(GroupRequest {
        group,
        chain: bob_chain,
        from: 0,
    }));
    tell(&conn, &ask).await;
    let items = loop {
        if let Message::Group(GroupWire::Entries(entries)) = hear(&conn).await {
            break entries.items;
        }
    };
    let genuine = GroupItem::from(items[0].clone());
    assert!(genuine.payload.is_some());

    // Now she says that there is more of Bob, and is asked for it.
    let news = alice
        .messenger
        .read(move |store| store.group_news(&group, &profile_key(5).public()));
    let news = news.await.unwrap().unwrap();
    let claim = GroupHave {
        group,
        creator: news.creator,
        nonce: news.nonce,
        heads: vec![(bob_chain, 5)],
    };
    tell(&conn, &Message::Group(GroupWire::Have(claim.clone()))).await;
    let asked = loop {
        if let Message::Group(GroupWire::Request(request)) = hear(&conn).await
            && request.chain == bob_chain
        {
            break request;
        }
    };
    assert_eq!(asked.from, 1);
    let gaps = alice.messenger.group_gaps(group).await.unwrap();
    let of_bob = gaps.iter().find(|gap| gap.author == bob_chain.author);
    assert_eq!(of_bob.map(|gap| gap.count), Some(4));
    // Her own words under his name.
    let payload = genuine.payload.clone().unwrap();
    let end = ChainEnd {
        next: 1,
        last: Some(bob_message),
    };
    let own = ChainId {
        author: rogue.id(),
        ..bob_chain
    };
    let forged = end.append(&profile_key(5), group, own, &payload).unwrap();
    let forged = GroupItem {
        entry: forged.encode(),
        payload: Some(payload),
        deletion: None,
    };
    let answer = GroupEntries {
        group,
        chain: bob_chain,
        items: vec![forged.into()],
    };
    tell(&conn, &Message::Group(GroupWire::Entries(answer))).await;
    until_closed(&conn).await;
    assert_eq!(alice.group_texts(group).await, ["Yes"]);

    // Whoever has nothing to give does not stop the others.
    let conn = rogue.join(alice).await;
    tell(&conn, &Message::Group(GroupWire::Have(claim))).await;
    phones[1].start().await;
    phones[1].say_to_group(group, "And no").await;
    let alice = &phones[0];
    // The rogue is asked first and never answers, so this takes as long as the patience.
    alice.until_group_texts(group, &["And no", "Yes"]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_older_app_hears_nothing_about_groups() {
    let (relay, _server) = relay().await;
    let alice = Phone::new(1, "Alice", &relay).await;
    let rogue = Rogue::new(2, &relay).await;
    rogue.befriend(&alice).await;
    let conn = rogue.connect(&alice).await;
    let hello = Message::Hello(Hello {
        version: 2,
        name: "Old".into(),
        address: rogue.endpoint.address().to_string(),
    });
    tell(&conn, &hello).await;
    assert!(matches!(hear(&conn).await, Message::Hello(_)));
    let group = alice.messenger.create_group("New".into(), vec![rogue.id()]);
    let group = group.await.unwrap();
    alice.say_to_group(group, "Not for you").await;
    alice.say(rogue.id(), "For you").await;
    // The next message is the one of the conversation.
    assert!(matches!(hear(&conn).await, Message::Event(_)));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_contact_cannot_put_the_owner_into_a_group_of_strangers() {
    let (relay, _server) = relay().await;
    let alice = Phone::new(1, "Alice", &relay).await;
    let rogue = Rogue::new(2, &relay).await;
    rogue.befriend(&alice).await;
    let conn = rogue.join(&alice).await;
    // Many groups about which there is nothing to say.
    let creator = profile_key(8).public();
    for number in 0..100 {
        let nonce = [number; 16];
        let have = GroupHave {
            group: GroupId::of(&creator, &nonce),
            creator,
            nonce,
            heads: vec![(control_chain(8, 1), 1)],
        };
        tell(&conn, &Message::Group(GroupWire::Have(have))).await;
    }
    // A stranger has made this one and added Alice.
    let (nonce, group) = loop {
        if let Message::Group(GroupWire::Request(request)) = hear(&conn).await {
            let known = (0..100).map(|number| [number; 16]);
            let mut known = known.map(|nonce| (nonce, GroupId::of(&creator, &nonce)));
            break known.find(|(_, group)| *group == request.group).unwrap();
        }
    };
    let chain = control_chain(8, 1);
    let mut end = ChainEnd::default();
    let mut sign = |operation: Operation| {
        let payload = operation.encode();
        let entry = end.append(&profile_key(8), group, chain, &payload).unwrap();
        end = ChainEnd::after(&entry);
        GroupItem {
            entry: entry.encode(),
            payload: Some(payload),
            deletion: None,
        }
    };
    let name = "Prizes".into();
    let items = vec![
        sign(Operation::Create { nonce, name }).into(),
        sign(Operation::Add {
            member: alice.id(),
            period: 1,
            order: 1,
            starts: Vec::new(),
        })
        .into(),
    ];
    let entries = GroupEntries {
        group,
        chain,
        items,
    };
    tell(&conn, &Message::Group(GroupWire::Entries(entries))).await;
    // She has looked at it: the next question comes only after that.
    loop {
        if let Message::Group(GroupWire::Request(request)) = hear(&conn).await
            && request.group != group
        {
            break;
        }
    }
    assert!(alice.group(group).await.is_none());
    let invited = alice.messenger.join_group(group).await;
    assert!(matches!(
        invited,
        Err(Error::Store(StoreError::UnknownGroup))
    ));
    conn.close();
    until("the end of what was offered", async || {
        let count = alice.messenger.context.db.run(|store| {
            let nonce = [200; 16];
            let creator = profile_key(8).public();
            let group = GroupId::of(&creator, &nonce);
            let outcome = store.offer_group(&group, creator, nonce, 0).unwrap();
            store.forget_offered_groups(Some(&group)).unwrap();
            outcome
        });
        count.await.unwrap() == connect_store::OfferOutcome::Offered
    })
    .await;
}
