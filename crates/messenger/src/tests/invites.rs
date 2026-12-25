//! From an invite to the first message.

use connect_core::{
    contact_request::{ContactRequest, RequestState},
    identity::{InviteAddress, ProfileId},
    invite::{Invite, InviteKind},
};
use connect_store::{FollowState, MessageStatus, Store, StoreError};

use super::{Phone, Rogue, relay, until, until_closed};
use crate::{Error, Event, context::now};

/// Has the other person read the invite from its link.
async fn invite(phone: &Phone, kind: InviteKind) -> Invite {
    let invite = phone.messenger.create_invite(kind).await.unwrap();
    Invite::parse(&invite.to_link()).unwrap()
}

async fn request_state(phone: &Phone, of: ProfileId) -> Option<RequestState> {
    let requests = phone.messenger.read(Store::contact_requests).await;
    let requests = requests.unwrap();
    let mut requests = requests.requests().iter();
    let found = requests.find(|r| r.profile() == of);
    found.map(ContactRequest::state)
}

async fn follow_state(phone: &Phone, issuer: ProfileId) -> Option<FollowState> {
    let followed = phone
        .messenger
        .read(|store| store.followed_invites(0))
        .await;
    let mut followed = followed.unwrap().into_iter();
    followed
        .find(|followed| followed.invite.issuer() == issuer)
        .map(|followed| followed.state)
}

/// Follows an invite until the request has arrived.
async fn ask(guest: &Phone, host: &Phone, invite: Invite) {
    guest.messenger.follow_invite(invite, None).await.unwrap();
    until("the request", async || {
        guest.messenger.retry_now().await.unwrap();
        request_state(host, guest.id()).await.is_some()
    })
    .await;
}

/// The guest asks again, as it would later by itself.
async fn until_contacts(guest: &Phone, host: &Phone) {
    until("the contact on both sides", async || {
        guest.messenger.retry_now().await.unwrap();
        guest.is_contact(host.id()).await && host.is_contact(guest.id()).await
    })
    .await;
}

async fn name_of(phone: &Phone, contact: ProfileId) -> String {
    let read = move |store: &connect_store::Store| store.contact(&contact);
    phone.messenger.read(read).await.unwrap().unwrap().name
}

#[tokio::test(flavor = "multi_thread")]
async fn an_invite_leads_to_the_first_message() {
    let (relay, _server) = relay().await;
    let (mut host, guest) = tokio::join!(
        Phone::new(1, "Host", &relay),
        Phone::new(2, "Guest", &relay)
    );
    let invite = invite(&host, InviteKind::OneTime).await;
    ask(&guest, &host, invite).await;
    host.until_event(|event| *event == Event::RequestsChanged)
        .await;

    // Nobody is a contact before the decision, and nothing can be sent.
    assert!(!host.is_contact(guest.id()).await && !guest.is_contact(host.id()).await);
    let early = guest
        .messenger
        .send(host.id(), crate::Draft::text("early"))
        .await;
    assert!(matches!(
        early,
        Err(Error::Store(StoreError::UnknownContact))
    ));

    host.messenger.approve_request(guest.id()).await.unwrap();
    until_contacts(&guest, &host).await;
    assert_eq!(follow_state(&guest, host.id()).await, None);

    guest.say(host.id(), "hello").await;
    until("the first message", async || {
        host.texts(guest.id()).await == ["hello"]
    })
    .await;
    until("its confirmation", async || {
        guest.conversation(host.id()).await[0].status == MessageStatus::Delivered
    })
    .await;
    assert_eq!(name_of(&host, guest.id()).await, "Guest");
    // The invite does not tell the name of its issuer, the first connection does.
    assert_eq!(name_of(&guest, host.id()).await, "Host");
}

#[tokio::test(flavor = "multi_thread")]
async fn both_may_restart_between_the_steps() {
    let (relay, _server) = relay().await;
    let (mut host, mut guest) = tokio::join!(
        Phone::new(1, "Host", &relay),
        Phone::new(2, "Guest", &relay)
    );
    let invite = invite(&host, InviteKind::OneTime).await;
    host.restart().await;
    ask(&guest, &host, invite).await;
    tokio::join!(host.restart(), guest.restart());
    host.messenger.approve_request(guest.id()).await.unwrap();
    host.restart().await;
    until_contacts(&guest, &host).await;
}

/// The connection that tells an approval can break before the other side's
/// device is known. The first ordinary connection then makes up for it.
#[tokio::test(flavor = "multi_thread")]
async fn an_ordinary_connection_completes_an_agreement() {
    let (relay, _server) = relay().await;
    let phone = Phone::new(1, "Phone", &relay).await;
    let (guest, host) = (Rogue::new(2, &relay).await, Rogue::new(3, &relay).await);

    let invite = invite(&phone, InviteKind::OneTime).await;
    let guest_id = guest.id();
    let request = move |approve: bool| {
        let secret = invite.secret().clone();
        move |store: &mut Store| {
            let mut requests = store.contact_requests()?;
            let _ = requests.receive(guest_id, "Guest", &secret, now()).unwrap();
            if approve {
                requests.approve(guest_id);
            }
            store.save_contact_requests(&requests)
        }
    };
    // A request alone is not enough.
    phone.write(request(false)).await;
    until_closed(&guest.connect(&phone).await).await;
    assert!(!phone.is_contact(guest.id()).await);
    phone.write(request(true)).await;
    guest.join(&phone).await;
    assert_eq!(name_of(&phone, guest.id()).await, "Guest");

    // The issuer of a followed invite knows this device only by approving it.
    let address = InviteAddress::from_bytes(*host.id().as_bytes()).unwrap();
    let theirs = Invite::one_time(&host.profile, address, None, now()).unwrap();
    phone
        .write(move |store| store.follow_invite(&theirs, "Host", now()))
        .await;
    host.join(&phone).await;
    assert!(phone.is_contact(host.id()).await);
    assert_eq!(follow_state(&phone, host.id()).await, None);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_declined_guest_stops_asking() {
    let (relay, _server) = relay().await;
    let (host, guest) = tokio::join!(
        Phone::new(1, "Host", &relay),
        Phone::new(2, "Guest", &relay)
    );
    let invite = invite(&host, InviteKind::Permanent).await;
    ask(&guest, &host, invite).await;
    host.messenger.decline_request(guest.id()).await.unwrap();
    until("the refusal", async || {
        guest.messenger.retry_now().await.unwrap();
        follow_state(&guest, host.id()).await == Some(FollowState::Refused)
    })
    .await;
    assert!(!guest.is_contact(host.id()).await && !host.is_contact(guest.id()).await);
    let unknown = host.messenger.approve_request(host.id()).await;
    assert!(matches!(unknown, Err(Error::UnknownRequest)));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_blocked_person_cannot_come_back_with_an_invite() {
    let (relay, _server) = relay().await;
    let (host, guest) = super::alice_and_bob(&relay).await;
    host.messenger.block_contact(guest.id()).await.unwrap();
    let invite = invite(&host, InviteKind::OneTime).await;
    guest.messenger.follow_invite(invite, None).await.unwrap();
    until("the refusal", async || {
        guest.messenger.retry_now().await.unwrap();
        follow_state(&guest, host.id()).await == Some(FollowState::Refused)
    })
    .await;
    assert_eq!(request_state(&host, guest.id()).await, None);
    assert!(!host.is_contact(guest.id()).await);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_removed_contact_needs_a_new_invite() {
    let (relay, _server) = relay().await;
    let (host, guest) = tokio::join!(
        Phone::new(1, "Host", &relay),
        Phone::new(2, "Guest", &relay)
    );
    let first = invite(&host, InviteKind::Permanent).await;
    ask(&guest, &host, first.clone()).await;
    host.messenger.approve_request(guest.id()).await.unwrap();
    until_contacts(&guest, &host).await;

    host.messenger.remove_contact(guest.id()).await.unwrap();
    host.messenger
        .revoke_invite(first.secret().clone())
        .await
        .unwrap();
    // The old approval counts neither for a connection nor for the old invite.
    guest.say(host.id(), "still there?").await;
    guest.messenger.follow_invite(first, None).await.unwrap();
    until("the refusal", async || {
        guest.messenger.retry_now().await.unwrap();
        follow_state(&guest, host.id()).await == Some(FollowState::Refused)
    })
    .await;
    assert!(!host.is_contact(guest.id()).await);

    let second = invite(&host, InviteKind::OneTime).await;
    ask(&guest, &host, second).await;
    host.messenger.approve_request(guest.id()).await.unwrap();
    until_contacts(&guest, &host).await;
    until("the waiting message", async || {
        host.texts(guest.id()).await == ["still there?"]
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unknown_relay_is_not_contacted() {
    let (relay_1, _server_1) = relay().await;
    let (relay_2, _server_2) = relay().await;
    let (host, guest) = tokio::join!(
        Phone::new(1, "Host", &relay_1),
        Phone::new(2, "Guest", &relay_2)
    );
    until("the host's relay", async || {
        let invite = invite(&host, InviteKind::Permanent).await;
        invite.relay_hint().is_some()
    })
    .await;
    let invite = invite(&host, InviteKind::OneTime).await;
    guest.messenger.follow_invite(invite, None).await.unwrap();
    until("the reason", async || {
        follow_state(&guest, host.id()).await == Some(FollowState::UnknownRelay)
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn invites_are_listed_until_they_stop_working() {
    let (relay, _server) = relay().await;
    let (mut host, guest) = tokio::join!(
        Phone::new(1, "Host", &relay),
        Phone::new(2, "Guest", &relay)
    );
    let permanent = invite(&host, InviteKind::Permanent).await;
    let once = invite(&host, InviteKind::OneTime).await;
    host.restart().await;
    let expected = [permanent.clone(), once.clone()];
    assert_eq!(host.messenger.invites().await.unwrap(), expected);

    ask(&guest, &host, once).await;
    let left = [permanent.clone()];
    assert_eq!(host.messenger.invites().await.unwrap(), left);
    let secret = permanent.secret().clone();
    assert!(host.messenger.revoke_invite(secret).await.unwrap());
    assert!(host.messenger.invites().await.unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_name_is_told_to_new_contacts() {
    let (relay, _server) = relay().await;
    let (host, guest) = tokio::join!(
        Phone::new(1, "Host", &relay),
        Phone::new(2, "Guest", &relay)
    );
    let refused = guest.messenger.set_name("\n".into());
    assert!(matches!(refused, Err(Error::InvalidName)));
    guest.messenger.set_name("New guest".into()).unwrap();
    host.messenger.set_name("New host".into()).unwrap();

    let invite = invite(&host, InviteKind::OneTime).await;
    ask(&guest, &host, invite).await;
    host.messenger.approve_request(guest.id()).await.unwrap();
    until_contacts(&guest, &host).await;
    assert_eq!(name_of(&host, guest.id()).await, "New guest");
    until("the host's name", async || {
        name_of(&guest, host.id()).await == "New host"
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lost_relay_is_noticed() {
    let (relay, server) = relay().await;
    let phone = Phone::new(1, "Phone", &relay).await;
    assert!(phone.messenger.wait_for_relay(super::LIMIT).await);
    server.shutdown().await.unwrap();
    until("the loss", async || {
        !phone.messenger.wait_for_relay(super::TICK).await
    })
    .await;
}
