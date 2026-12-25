//! Behaviour of the signed group history.

use connect_core::{
    DecodeError,
    group_log::{
        AppendError, GroupEntry, GroupId, GroupLog, InsertError, InsertOutcome, MAX_PAYLOAD_LEN,
        StartError,
    },
    identity::ProfileKey,
};
use proptest::prelude::*;

const GROUP: [u8; 32] = [7; 32];

fn key(seed: u8) -> ProfileKey {
    ProfileKey::from_secret_bytes(&[seed; 32])
}

fn new_log() -> GroupLog {
    GroupLog::new(GroupId::from_bytes(GROUP))
}

/// A valid chain of `count` entries whose payloads start with `tag`.
fn chain(author: &ProfileKey, tag: u8, count: u8) -> Vec<GroupEntry> {
    let mut log = new_log();
    (0..count)
        .map(|number| log.append(author, vec![tag, number]).unwrap())
        .collect()
}

#[test]
fn entries_round_trip_and_link_to_each_other() {
    let entries = chain(&key(1), 0, 3);
    assert_eq!(entries[0].previous(), None);
    assert_eq!(entries[1].previous(), Some(entries[0].hash()));
    assert_eq!(entries[2].previous(), Some(entries[1].hash()));
    for (number, entry) in (0..).zip(&entries) {
        let decoded = GroupEntry::decode(&entry.encode()).unwrap();
        assert_eq!(&decoded, entry);
        assert_eq!(decoded.hash(), entry.hash());
        assert_eq!(decoded.sequence(), number);
        assert_eq!(decoded.author(), key(1).public());
        assert_eq!(decoded.payload(), [0, u8::try_from(number).unwrap()]);
    }
}

#[test]
fn tampered_and_truncated_entries_are_rejected() {
    let bytes = chain(&key(1), 0, 2)[1].encode();
    for index in 0..bytes.len() {
        assert!(GroupEntry::decode(&bytes[..index]).is_err());
        let mut tampered = bytes.clone();
        tampered[index] ^= 1;
        assert!(GroupEntry::decode(&tampered).is_err(), "byte {index}");
    }
}

#[test]
fn entry_cannot_be_attributed_to_someone_else() {
    let mut bytes = chain(&key(1), 0, 1)[0].encode();
    // Version byte, group id, author.
    bytes[33..65].copy_from_slice(key(2).public().as_bytes());
    assert_eq!(GroupEntry::decode(&bytes), Err(DecodeError::BadSignature));
}

#[test]
fn payload_size_is_limited() {
    let mut log = new_log();
    let largest = log.append(&key(1), vec![0; MAX_PAYLOAD_LEN]).unwrap();
    assert!(GroupEntry::decode(&largest.encode()).is_ok());
    assert_eq!(
        log.append(&key(1), vec![0; MAX_PAYLOAD_LEN + 1]),
        Err(AppendError::PayloadTooLarge)
    );
    assert!(matches!(
        GroupEntry::decode(&vec![1; MAX_PAYLOAD_LEN * 2]),
        Err(DecodeError::TooLarge { .. })
    ));
}

#[test]
fn gaps_are_reported_and_close_when_filled() {
    let author = key(1).public();
    let entries = chain(&key(1), 0, 8);
    let mut log = new_log();
    for number in [6, 2, 3] {
        assert_eq!(
            log.insert(entries[number].clone()),
            Ok(InsertOutcome::Added)
        );
    }
    assert_eq!(log.missing(&author, None), [0..=1, 4..=5]);
    assert_eq!(log.missing(&author, Some(7)), [0..=1, 4..=5, 7..=7]);
    assert_eq!(log.heads().collect::<Vec<_>>(), [(author, 6)]);

    for number in [5, 0, 7, 1, 4] {
        assert_eq!(
            log.insert(entries[number].clone()),
            Ok(InsertOutcome::Added)
        );
    }
    assert!(log.missing(&author, Some(7)).is_empty());
    assert!(log.entries(&author).eq(&entries));
    assert_eq!(log.insert(entries[3].clone()), Ok(InsertOutcome::Duplicate));
    assert_eq!(log.broken_links(&author).count(), 0);
}

#[test]
fn extreme_claims_give_one_range() {
    let mut log = new_log();
    let author = key(1).public();
    assert!(log.missing(&author, None).is_empty());
    assert_eq!(log.missing(&author, Some(u64::MAX)), [0..=u64::MAX]);
    log.set_start(author, u64::MAX).unwrap();
    assert_eq!(log.missing(&author, Some(u64::MAX)), [u64::MAX..=u64::MAX]);
}

#[test]
fn two_entries_with_one_number_are_detected() {
    let author = key(1).public();
    let ours = chain(&key(1), 0, 2);
    let theirs = chain(&key(1), 1, 2);
    let mut log = new_log();
    let _ = log.insert(ours[0].clone()).unwrap();
    assert!(log.equivocation(&author).is_none());
    assert_eq!(
        log.insert(theirs[0].clone()),
        Ok(InsertOutcome::Equivocation)
    );
    // The first entry stays and the proof holds both.
    assert_eq!(log.get(&author, 0), Some(&ours[0]));
    let proof = log.equivocation(&author).unwrap();
    assert_eq!((&proof.kept, &proof.rejected), (&ours[0], &theirs[0]));
    // Others are not affected.
    let _ = log.insert(chain(&key(2), 0, 1)[0].clone()).unwrap();
    assert!(log.equivocation(&key(2).public()).is_none());
}

#[test]
fn chain_that_skips_to_another_version_is_detected_in_any_order() {
    let author = key(1).public();
    let ours = chain(&key(1), 0, 2);
    let theirs = chain(&key(1), 1, 2);
    for order in [[&ours[0], &theirs[1]], [&theirs[1], &ours[0]]] {
        let mut log = new_log();
        assert_eq!(log.insert(order[0].clone()), Ok(InsertOutcome::Added));
        assert_eq!(log.insert(order[1].clone()), Ok(InsertOutcome::ChainBroken));
        assert_eq!(log.broken_links(&author).collect::<Vec<_>>(), [1]);
    }
}

#[test]
fn entry_of_another_group_is_refused() {
    let mut other = GroupLog::new(GroupId::generate().unwrap());
    let entry = other.append(&key(1), vec![1]).unwrap();
    let mut log = new_log();
    assert_eq!(log.insert(entry), Err(InsertError::WrongGroup));
    assert_eq!(log.heads().count(), 0);
}

#[test]
fn late_member_sees_history_from_joining() {
    let author = key(1).public();
    let entries = chain(&key(1), 0, 5);
    let mut log = new_log();
    log.set_start(author, 2).unwrap();
    assert_eq!(
        log.insert(entries[1].clone()),
        Err(InsertError::BeforeStart)
    );
    assert_eq!(log.insert(entries[4].clone()), Ok(InsertOutcome::Added));
    assert_eq!(log.missing(&author, None), [2..=3]);
    assert_eq!(log.set_start(author, 0), Err(StartError));
}

#[test]
fn own_history_must_be_complete_before_writing() {
    let entries = chain(&key(1), 0, 3);
    let mut log = new_log();
    let _ = log.insert(entries[2].clone()).unwrap();
    assert_eq!(
        log.append(&key(1), vec![]),
        Err(AppendError::IncompleteHistory)
    );
    let _ = log.insert(entries[0].clone()).unwrap();
    let _ = log.insert(entries[1].clone()).unwrap();
    let next = log.append(&key(1), vec![]).unwrap();
    assert_eq!(next.sequence(), 3);
    assert_eq!(next.previous(), Some(entries[2].hash()));
}

proptest! {
    #[test]
    fn arrival_order_does_not_matter(
        order in Just((0..20_usize).collect::<Vec<_>>()).prop_shuffle(),
        held in 0..=20_usize,
    ) {
        let entries: Vec<_> = chain(&key(1), 0, 10)
            .into_iter()
            .chain(chain(&key(2), 0, 10))
            .collect();
        let mut log = new_log();
        for &index in &order[..held] {
            prop_assert_eq!(log.insert(entries[index].clone()), Ok(InsertOutcome::Added));
        }
        for (author, offset) in [(key(1).public(), 0), (key(2).public(), 10)] {
            let missing: Vec<u64> = log.missing(&author, Some(9)).into_iter().flatten().collect();
            let expected: Vec<u64> = (0..10)
                .filter(|&number: &u64| {
                    let index = offset + usize::try_from(number).unwrap();
                    !order[..held].contains(&index)
                })
                .collect();
            prop_assert_eq!(missing, expected);
        }
    }

    #[test]
    fn arbitrary_bytes_never_panic(mut bytes in prop::collection::vec(any::<u8>(), 1..400)) {
        prop_assert!(GroupEntry::decode(&bytes).is_err());
        bytes[0] = 1;
        prop_assert!(GroupEntry::decode(&bytes).is_err());
    }
}
