//! Behaviour of invites and the issuer's invite book.

use connect_core::{
    DecodeError,
    identity::{InviteAddress, ProfileKey},
    invite::{
        CreateInviteError, Invite, InviteBook, InviteKind, InviteRefusal, InviteSecret,
        MAX_INVITE_TEXT_LEN, MAX_RELAY_HINT_LEN, ONE_TIME_LIFETIME_SECS, RegisterError,
    },
};
use proptest::prelude::*;

const NOW: u64 = 1_800_000_000;

fn key(seed: u8) -> ProfileKey {
    ProfileKey::from_secret_bytes(&[seed; 32])
}

fn address() -> InviteAddress {
    InviteAddress::from_bytes(*key(200).public().as_bytes()).unwrap()
}

fn one_time() -> Invite {
    Invite::one_time(
        &key(1),
        address(),
        Some("https://relay.example".into()),
        NOW,
    )
    .unwrap()
}

fn permanent() -> Invite {
    Invite::permanent(&key(1), address(), None, None).unwrap()
}

fn book_with(invites: &[&Invite]) -> InviteBook {
    let mut book = InviteBook::new(key(1).public());
    for invite in invites {
        book.register(invite).unwrap();
    }
    book
}

#[test]
fn invite_round_trips_as_text_and_link() {
    for invite in [one_time(), permanent()] {
        let text = invite.to_text();
        assert!(
            text.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        );
        assert_eq!(Invite::parse(&text).unwrap(), invite);

        let link = invite.to_link();
        assert!(link.starts_with("connect://"));
        assert_eq!(Invite::parse(&link).unwrap(), invite);
        let shouted = link.replace("connect://invite/", "CONNECT://Invite/");
        assert_eq!(Invite::parse(&shouted).unwrap(), invite);
    }
    let decoded = Invite::parse(&one_time().to_link()).unwrap();
    assert_eq!(decoded.issuer(), key(1).public());
    assert_eq!(decoded.address(), address());
    assert_eq!(decoded.relay_hint(), Some("https://relay.example"));
    assert_eq!(decoded.kind(), InviteKind::OneTime);
}

#[test]
fn secrets_are_random_and_absent_from_debug_output() {
    let (first, second) = (one_time(), one_time());
    assert_ne!(first.secret(), second.secret());

    let list = format!("{:?}", first.secret().as_bytes());
    let debug = format!("{first:?} {:?}", book_with(&[&first]));
    assert!(debug.contains("InviteSecret(..)"));
    assert!(!debug.contains(&list));
}

#[test]
fn any_changed_or_missing_character_is_rejected() {
    let text = one_time().to_text();
    for index in 0..text.len() {
        assert!(Invite::parse(&text[..index]).is_err());
        let mut tampered = text.clone();
        let other = if &text[index..=index] == "A" {
            "B"
        } else {
            "A"
        };
        tampered.replace_range(index..=index, other);
        assert!(Invite::parse(&tampered).is_err(), "character {index}");
    }
}

#[test]
fn foreign_and_oversized_text_is_rejected() {
    let text = one_time().to_text();
    for bad in [
        String::new(),
        "connect://invite/".into(),
        format!("connect://other/{text}"),
        format!("https://invite/{text}"),
        format!(" {text}"),
        format!("{text}="),
        "приглашение приглашение".into(),
    ] {
        assert!(Invite::parse(&bad).is_err(), "{bad}");
    }
    assert_eq!(
        Invite::parse(&"A".repeat(MAX_INVITE_TEXT_LEN + 1)),
        Err(DecodeError::TooLarge {
            max: MAX_INVITE_TEXT_LEN
        })
    );
}

#[test]
fn relay_hint_is_limited() {
    let longest = "h".repeat(MAX_RELAY_HINT_LEN);
    let invite = Invite::permanent(&key(1), address(), Some(longest), Some(u64::MAX)).unwrap();
    assert_eq!(Invite::parse(&invite.to_link()).unwrap(), invite);

    for bad in [
        String::new(),
        "h".repeat(MAX_RELAY_HINT_LEN + 1),
        "a\nb".into(),
    ] {
        assert!(matches!(
            Invite::one_time(&key(1), address(), Some(bad), NOW),
            Err(CreateInviteError::InvalidRelayHint)
        ));
    }
}

#[test]
fn one_time_invite_expires_after_exactly_24_hours() {
    let invite = one_time();
    let end = NOW + 24 * 60 * 60;
    assert_eq!(ONE_TIME_LIFETIME_SECS, 24 * 60 * 60);
    assert_eq!(invite.expires_at(), Some(end));
    assert!(!invite.is_expired(end - 1));
    assert!(invite.is_expired(end));

    let book = book_with(&[&invite]);
    assert_eq!(
        book.clone().accept(invite.secret(), end),
        Err(InviteRefusal::Expired)
    );
    assert_eq!(
        book.clone().accept(invite.secret(), end - 1),
        Ok(InviteKind::OneTime)
    );
}

#[test]
fn one_time_invite_works_once() {
    let invite = one_time();
    let mut book = book_with(&[&permanent(), &invite, &one_time()]);
    assert_eq!(book.accept(invite.secret(), NOW), Ok(InviteKind::OneTime));
    assert_eq!(
        book.accept(invite.secret(), NOW),
        Err(InviteRefusal::AlreadyUsed)
    );
    // Neither registering again nor a restart makes it fresh.
    assert_eq!(
        book.register(&invite),
        Err(RegisterError::AlreadyRegistered)
    );
    let mut restored = InviteBook::from_bytes(&book.to_bytes()).unwrap();
    assert_eq!(restored, book);
    assert_eq!(
        restored.accept(invite.secret(), NOW),
        Err(InviteRefusal::AlreadyUsed)
    );
}

#[test]
fn permanent_invite_works_until_revoked() {
    let (invite, other) = (permanent(), permanent());
    let mut book = book_with(&[&invite, &other]);
    for now in [NOW, u64::MAX] {
        assert_eq!(book.accept(invite.secret(), now), Ok(InviteKind::Permanent));
    }
    assert!(book.revoke(invite.secret()));
    assert_eq!(
        book.accept(invite.secret(), NOW),
        Err(InviteRefusal::Revoked)
    );
    assert_eq!(book.accept(other.secret(), NOW), Ok(InviteKind::Permanent));
}

#[test]
fn permanent_invite_can_have_an_end() {
    let invite = Invite::permanent(&key(1), address(), None, Some(NOW)).unwrap();
    let mut book = book_with(&[&invite]);
    assert!(book.accept(invite.secret(), NOW - 1).is_ok());
    assert_eq!(
        book.accept(invite.secret(), NOW),
        Err(InviteRefusal::Expired)
    );
}

#[test]
fn unknown_secrets_and_foreign_invites_are_refused() {
    let invite = one_time();
    let mut book = book_with(&[&invite]);
    let mut almost = *invite.secret().as_bytes();
    almost[15] ^= 1;
    let almost = InviteSecret::from_bytes(almost);
    assert_eq!(book.accept(&almost, NOW), Err(InviteRefusal::Unknown));
    assert!(!book.revoke(&almost));
    assert_eq!(book.accept(invite.secret(), NOW), Ok(InviteKind::OneTime));

    let foreign = Invite::one_time(&key(9), address(), None, NOW).unwrap();
    assert_eq!(book.register(&foreign), Err(RegisterError::WrongIssuer));
}

#[test]
fn a_changed_address_revokes_the_invites_that_name_the_old_one() {
    let new = InviteAddress::from_bytes(*key(201).public().as_bytes()).unwrap();
    let (old_invite, used) = (permanent(), one_time());
    let new_invite = Invite::permanent(&key(1), new, None, None).unwrap();
    let mut book = book_with(&[&old_invite, &used, &new_invite]);
    book.accept(used.secret(), NOW).unwrap();

    assert_eq!(book.revoke_other_addresses(new), 1);
    assert_eq!(book.revoke_other_addresses(new), 0);
    assert_eq!(
        book.accept(old_invite.secret(), NOW),
        Err(InviteRefusal::Revoked)
    );
    assert!(book.accept(new_invite.secret(), NOW).is_ok());
}

#[test]
fn invites_of_the_first_format_are_reported_as_unsupported() {
    // Base64 of a first byte 1.
    let old = format!("AQ{}", &one_time().to_text()[2..]);
    assert_eq!(Invite::parse(&old), Err(DecodeError::UnsupportedVersion(1)));
}

#[test]
fn forgetting_drops_only_expired_invites() {
    let (short, long) = (one_time(), permanent());
    let mut book = book_with(&[&short, &long]);
    let end = short.expires_at().unwrap();
    book.forget_expired(end - 1);
    assert_eq!(book, book_with(&[&short, &long]));
    book.forget_expired(end);
    assert_eq!(book, book_with(&[&long]));
    assert_eq!(
        book.accept(short.secret(), NOW),
        Err(InviteRefusal::Unknown)
    );
}

#[test]
fn only_invites_that_still_work_are_listed() {
    let (used, revoked, good) = (one_time(), permanent(), permanent());
    let short = one_time();
    let mut book = book_with(&[&used, &revoked, &good, &short]);
    book.accept(used.secret(), NOW).unwrap();
    book.revoke(revoked.secret());

    // The links are still there after a restart.
    let book = InviteBook::from_bytes(&book.to_bytes()).unwrap();
    let links = |now| -> Vec<_> { book.active(now).map(Invite::to_link).collect() };
    assert_eq!(links(NOW), [good.to_link(), short.to_link()]);
    assert_eq!(links(short.expires_at().unwrap()), [good.to_link()]);
}

#[test]
fn a_book_with_an_invite_of_another_profile_is_an_error() {
    let mut bytes = book_with(&[&one_time()]).to_bytes();
    // The issuer of the book follows the version.
    bytes[1..33].copy_from_slice(key(9).public().as_bytes());
    assert_eq!(InviteBook::from_bytes(&bytes), Err(DecodeError::Malformed));
}

#[test]
fn damaged_book_is_an_error() {
    let bytes = book_with(&[&one_time(), &permanent()]).to_bytes();
    for length in 0..bytes.len() {
        assert!(InviteBook::from_bytes(&bytes[..length]).is_err());
    }
    let extended = [bytes.as_slice(), &[0]].concat();
    assert_eq!(
        InviteBook::from_bytes(&extended),
        Err(DecodeError::Malformed)
    );
}

proptest! {
    #[test]
    fn arbitrary_text_never_panics(text in "(connect://invite/)?(Ag)?\\PC{0,80}") {
        prop_assert!(Invite::parse(&text).is_err());
    }

    #[test]
    fn arbitrary_book_bytes_never_panic(mut bytes in prop::collection::vec(any::<u8>(), 1..200)) {
        bytes[0] = 3;
        let _ = InviteBook::from_bytes(&bytes);
    }
}
