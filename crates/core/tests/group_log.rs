//! Behaviour of the signed chains of a group.

use connect_core::{
    DecodeError,
    group_log::{
        AppendError, ChainEnd, ChainId, ChainKind, Fit, GroupEntry, GroupId, MAX_ENTRY_LEN,
        MAX_PAYLOAD_LEN,
    },
    identity::ProfileKey,
};

fn key(seed: u8) -> ProfileKey {
    ProfileKey::from_secret_bytes(&[seed; 32])
}

fn group() -> GroupId {
    GroupId::of(&key(1).public(), &[7; 16])
}

fn chain_of(seed: u8) -> ChainId {
    ChainId {
        author: key(seed).public(),
        period: 1,
        generation: 1,
        kind: ChainKind::Messages,
    }
}

/// A valid chain of `count` entries whose contents start with `tag`.
fn chain(seed: u8, tag: u8, count: u8) -> Vec<GroupEntry> {
    let mut end = ChainEnd::default();
    let sign = |number| {
        let entry = end.append(&key(seed), group(), chain_of(seed), &[tag, number]);
        let entry = entry.unwrap();
        end = ChainEnd::after(&entry);
        entry
    };
    (0..count).map(sign).collect()
}

#[test]
fn entries_round_trip_and_link_to_each_other() {
    let entries = chain(1, 0, 3);
    assert_eq!(entries[0].previous(), None);
    assert_eq!(entries[1].previous(), Some(entries[0].hash()));
    for (number, entry) in (0..).zip(&entries) {
        let decoded = GroupEntry::decode(&entry.encode()).unwrap();
        assert_eq!(&decoded, entry);
        assert_eq!(decoded.hash(), entry.hash());
        assert_eq!(decoded.sequence(), u64::from(number));
        assert_eq!((decoded.group(), decoded.chain()), (group(), chain_of(1)));
        assert!(decoded.matches(&[0, number]));
        assert!(!decoded.matches(&[1, number]) && !decoded.matches(&[]));
    }
}

#[test]
fn tampered_and_truncated_entries_are_rejected() {
    let bytes = chain(1, 0, 2)[1].encode();
    for index in 0..bytes.len() {
        assert!(GroupEntry::decode(&bytes[..index]).is_err());
        let mut tampered = bytes.clone();
        tampered[index] ^= 1;
        assert!(GroupEntry::decode(&tampered).is_err(), "byte {index}");
    }
}

#[test]
fn an_entry_cannot_be_given_to_somebody_else() {
    let mut bytes = chain(1, 0, 1)[0].encode();
    let author = *key(1).public().as_bytes();
    let place = bytes.windows(32).position(|part| part == author).unwrap();
    bytes[place..place + 32].copy_from_slice(key(2).public().as_bytes());
    assert_eq!(GroupEntry::decode(&bytes), Err(DecodeError::BadSignature));
}

#[test]
fn the_end_of_a_chain_tells_what_fits() {
    let entries = chain(1, 0, 3);
    let end = ChainEnd::after(&entries[0]);
    assert_eq!(ChainEnd::default().check(&entries[0]), Fit::Next);
    assert_eq!(ChainEnd::default().check(&entries[1]), Fit::Gap);
    assert_eq!(end.check(&entries[0]), Fit::Earlier);
    assert_eq!(end.check(&entries[1]), Fit::Next);
    assert_eq!(end.check(&entries[2]), Fit::Gap);
    // The author has signed another beginning as well.
    assert_eq!(end.check(&chain(1, 9, 2)[1]), Fit::Split);
    // A new member cannot see what was before.
    let start = ChainEnd {
        next: 2,
        last: None,
    };
    assert_eq!(start.check(&entries[2]), Fit::Next);
}

#[test]
fn limits_are_kept() {
    let end = ChainEnd::default();
    let sign = |end: ChainEnd, chain, payload: &[u8]| end.append(&key(1), group(), chain, payload);
    let too_large = sign(end, chain_of(1), &vec![0; MAX_PAYLOAD_LEN + 1]);
    assert_eq!(too_large, Err(AppendError::PayloadTooLarge));
    let last = ChainEnd {
        next: i64::MAX.unsigned_abs(),
        last: Some(chain(1, 0, 1)[0].hash()),
    };
    let widest = ChainId {
        period: u32::MAX,
        generation: i64::MAX.unsigned_abs(),
        ..chain_of(1)
    };
    let entry = sign(last, widest, &[]).unwrap();
    assert!(entry.encode().len() <= MAX_ENTRY_LEN);
    let exhausted = sign(ChainEnd::after(&entry), widest, &[]);
    assert_eq!(exhausted, Err(AppendError::SequenceExhausted));
}

#[test]
fn a_group_belongs_to_its_creator() {
    let of = |seed, nonce| GroupId::of(&key(seed).public(), &[nonce; 16]);
    assert_eq!(of(1, 1), of(1, 1));
    assert_ne!(of(1, 1), of(2, 1));
    assert_ne!(of(1, 1), of(1, 2));
    assert_ne!(GroupId::new_nonce().unwrap(), GroupId::new_nonce().unwrap());
}
