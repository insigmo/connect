//! Behaviour of requests by strangers and the user's decisions about them.

use connect_core::{
    DecodeError,
    contact_request::{
        Admission, ContactRequest, ContactRequests, MAX_DECLINED, MAX_NAME_LEN, MAX_WAITING,
        MAX_WAITING_PER_INVITE, RequestRefusal, RequestState,
    },
    identity::{InviteAddress, ProfileId, ProfileKey},
    invite::{Invite, InviteBook, InviteRefusal, InviteSecret, ONE_TIME_LIFETIME_SECS},
};

const NOW: u64 = 1_800_000_000;
const LATER: u64 = NOW + 100 * ONE_TIME_LIFETIME_SECS;

fn key(seed: u8) -> ProfileKey {
    ProfileKey::from_secret_bytes(&[seed; 32])
}

fn ann() -> ProfileId {
    key(2).public()
}

fn bob() -> ProfileId {
    key(3).public()
}

fn stranger(number: usize) -> ProfileId {
    let mut seed = [7; 32];
    seed[..8].copy_from_slice(&number.to_le_bytes());
    ProfileKey::from_secret_bytes(&seed).public()
}

fn address() -> InviteAddress {
    InviteAddress::from_bytes(*key(200).public().as_bytes()).unwrap()
}

fn one_time() -> Invite {
    Invite::one_time(&key(1), address(), None, NOW).unwrap()
}

fn permanent() -> Invite {
    Invite::permanent(&key(1), address(), None, None).unwrap()
}

fn requests_with(invites: &[&Invite]) -> ContactRequests {
    let mut book = InviteBook::new(key(1).public());
    for invite in invites {
        book.register(invite).unwrap();
    }
    ContactRequests::new(book)
}

#[test]
fn a_request_waits_until_approved_and_survives_a_restart() {
    let invite = one_time();
    let mut requests = requests_with(&[&invite]);
    let ask = |requests: &mut ContactRequests, name, now| {
        requests.receive(ann(), name, invite.secret(), now)
    };
    assert_eq!(ask(&mut requests, "Ann", NOW), Ok(Admission::Waiting));

    // Long after the invite itself has expired.
    let mut requests = ContactRequests::from_bytes(&requests.to_bytes()).unwrap();
    assert_eq!(ask(&mut requests, "Boss", LATER), Ok(Admission::Waiting));
    let [request] = requests.requests() else {
        panic!("one request expected");
    };
    assert_eq!(request.profile(), ann());
    assert_eq!(request.name(), "Ann");
    assert_eq!(request.received_at(), NOW);
    assert_eq!(request.secret(), invite.secret());
    assert_eq!(request.state(), RequestState::Waiting);

    assert!(requests.approve(ann()));
    let mut requests = ContactRequests::from_bytes(&requests.to_bytes()).unwrap();
    for _ in 0..2 {
        assert_eq!(ask(&mut requests, "Ann", LATER), Ok(Admission::Approved));
    }
}

#[test]
fn a_one_time_invite_serves_one_person() {
    let invite = one_time();
    let mut requests = requests_with(&[&invite]);
    assert!(requests.receive(ann(), "Ann", invite.secret(), NOW).is_ok());
    assert_eq!(
        requests.receive(bob(), "Bob", invite.secret(), NOW),
        Err(RequestRefusal::Invite(InviteRefusal::AlreadyUsed))
    );
    assert_eq!(requests.requests().len(), 1);
}

#[test]
fn bad_requests_leave_no_trace_and_do_not_use_up_the_invite() {
    let invite = one_time();
    let mut requests = requests_with(&[&invite]);
    let before = requests.clone();
    let wrong = InviteSecret::from_bytes([9; 16]);
    assert_eq!(
        requests.receive(ann(), "Ann", &wrong, NOW),
        Err(RequestRefusal::Invite(InviteRefusal::Unknown))
    );
    assert_eq!(
        requests.receive(key(1).public(), "Me", invite.secret(), NOW),
        Err(RequestRefusal::OwnProfile)
    );
    for name in ["", " ", "a\nb", &"n".repeat(MAX_NAME_LEN + 1)] {
        assert_eq!(
            requests.receive(ann(), name, invite.secret(), NOW),
            Err(RequestRefusal::InvalidName)
        );
    }
    assert!(!requests.approve(ann()) && !requests.decline(ann()));
    assert_eq!(requests, before);
}

#[test]
fn a_declined_person_needs_a_new_invite() {
    let (public, personal) = (permanent(), one_time());
    let mut requests = requests_with(&[&public, &personal]);
    let _ = requests.receive(ann(), "Ann", public.secret(), NOW);
    assert!(requests.decline(ann()));
    assert_eq!(
        requests.receive(ann(), "Ann", public.secret(), NOW),
        Err(RequestRefusal::Declined)
    );
    assert_eq!(
        requests.receive(ann(), "Ann", personal.secret(), NOW + 1),
        Ok(Admission::Waiting)
    );
    assert_eq!(requests.requests().len(), 1);
    assert_eq!(requests.requests()[0].received_at(), NOW + 1);
}

#[test]
fn a_second_invite_does_not_change_a_request_that_was_not_declined() {
    let (first, second) = (one_time(), one_time());
    let mut requests = requests_with(&[&first, &second]);
    let _ = requests.receive(ann(), "Ann", first.secret(), NOW);
    let wrong = InviteSecret::from_bytes([9; 16]);
    assert!(requests.receive(ann(), "Ann", &wrong, NOW).is_err());
    assert_eq!(
        requests.receive(ann(), "Ann", second.secret(), NOW),
        Ok(Admission::Waiting)
    );
    requests.approve(ann());
    assert_eq!(
        requests.receive(ann(), "Ann", second.secret(), LATER),
        Ok(Admission::Approved)
    );
    assert_eq!(requests.requests().len(), 1);
}

#[test]
fn revoking_stops_new_requests_and_can_decline_the_waiting_ones() {
    let (leaked, other) = (permanent(), permanent());
    let mut requests = requests_with(&[&leaked, &other]);
    for (number, invite) in [&leaked, &leaked, &leaked, &other].iter().enumerate() {
        let _ = requests.receive(stranger(number), "Someone", invite.secret(), NOW);
    }
    requests.approve(stranger(0));
    assert!(requests.invites_mut().revoke(leaked.secret()));
    assert_eq!(
        requests.receive(ann(), "Ann", leaked.secret(), NOW),
        Err(RequestRefusal::Invite(InviteRefusal::Revoked))
    );
    assert_eq!(
        requests.receive(stranger(1), "Someone", leaked.secret(), NOW),
        Ok(Admission::Waiting)
    );

    assert_eq!(requests.decline_all_from(leaked.secret()), 2);
    let states: Vec<_> = requests
        .requests()
        .iter()
        .map(ContactRequest::state)
        .collect();
    assert_eq!(
        states,
        [
            RequestState::Approved,
            RequestState::Declined,
            RequestState::Declined,
            RequestState::Waiting
        ]
    );
}

#[test]
fn waiting_and_declined_requests_are_limited() {
    let invites: Vec<_> = (0..=MAX_WAITING / MAX_WAITING_PER_INVITE)
        .map(|_| permanent())
        .collect();
    let personal = one_time();
    let mut requests = requests_with(&invites.iter().chain([&personal]).collect::<Vec<_>>());

    let mut number = 0;
    for invite in &invites[1..] {
        for _ in 0..MAX_WAITING_PER_INVITE {
            let admitted = requests.receive(stranger(number), "S", invite.secret(), NOW);
            assert_eq!(admitted, Ok(Admission::Waiting));
            number += 1;
        }
        // This invite is full. Another one still works, unless all are.
        assert_eq!(
            requests.receive(ann(), "Ann", invite.secret(), NOW),
            Err(RequestRefusal::TooMany)
        );
    }
    assert_eq!(number, MAX_WAITING);
    assert_eq!(
        requests.receive(ann(), "Ann", personal.secret(), NOW),
        Err(RequestRefusal::TooMany)
    );
    // Those already waiting can still ask, and room lets the invite work.
    assert!(
        requests
            .receive(stranger(0), "S", invites[1].secret(), NOW)
            .is_ok()
    );
    requests.decline(stranger(0));
    assert_eq!(
        requests.receive(ann(), "Ann", personal.secret(), NOW),
        Ok(Admission::Waiting)
    );
    requests.approve(ann());

    for number in 0..=MAX_DECLINED {
        let profile = stranger(1000 + number);
        let _ = requests.receive(profile, "S", invites[0].secret(), NOW);
        assert!(requests.decline(profile));
    }
    let remembered = |state| {
        let all = requests.requests().iter();
        all.filter(|r| r.state() == state).count()
    };
    assert_eq!(remembered(RequestState::Declined), MAX_DECLINED);
    assert_eq!(remembered(RequestState::Waiting), MAX_WAITING - 1);
    assert_eq!(remembered(RequestState::Approved), 1);
    // The oldest were dropped, the newest kept.
    let last = stranger(1000 + MAX_DECLINED);
    assert_eq!(requests.requests().last().unwrap().profile(), last);
}

#[test]
fn old_and_unwanted_requests_can_be_dropped() {
    let invite = permanent();
    let mut requests = requests_with(&[&invite]);
    let _ = requests.receive(ann(), "Ann", invite.secret(), NOW);
    let _ = requests.receive(bob(), "Bob", invite.secret(), NOW + 1);
    requests.forget_before(NOW + 1);
    assert_eq!(requests.requests().len(), 1);
    assert_eq!(requests.requests()[0].profile(), bob());
    requests.forget(bob());
    assert!(requests.requests().is_empty());
}

#[test]
fn damaged_bytes_are_an_error_and_secrets_stay_out_of_debug_output() {
    let invite = permanent();
    let mut requests = requests_with(&[&invite]);
    let _ = requests.receive(ann(), "Ann", invite.secret(), NOW);
    let bytes = requests.to_bytes();
    for length in 0..bytes.len() {
        assert!(ContactRequests::from_bytes(&bytes[..length]).is_err());
    }
    let extended = [bytes.as_slice(), &[0]].concat();
    assert_eq!(
        ContactRequests::from_bytes(&extended),
        Err(DecodeError::Malformed)
    );
    let secret = format!("{:?}", invite.secret().as_bytes());
    assert!(!format!("{requests:?}").contains(&secret));
}
