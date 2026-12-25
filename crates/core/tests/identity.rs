//! Behaviour of profile keys, node ids and device records.

use connect_core::{
    DecodeError,
    identity::{DeviceRecord, NodeId, ProfileId, ProfileKey, RecordDecision, SuccessorError},
};
use proptest::prelude::*;

fn key(seed: u8) -> ProfileKey {
    ProfileKey::from_secret_bytes(&[seed; 32])
}

fn node(seed: u8) -> NodeId {
    NodeId::from_bytes(*key(seed).public().as_bytes()).unwrap()
}

#[test]
fn generated_keys_differ_and_survive_transfer() {
    let first = ProfileKey::generate().unwrap();
    let second = ProfileKey::generate().unwrap();
    assert_ne!(first.public(), second.public());

    let moved = ProfileKey::from_secret_bytes(&first.secret_bytes());
    assert_eq!(moved.public(), first.public());
}

#[test]
fn debug_output_hides_the_secret() {
    let key = key(0xAB);
    let debug = format!("{key:?} {key:#?}").to_lowercase();
    assert!(!debug.contains("abab"));
    assert!(!debug.contains("171, 171"));
    assert!(debug.contains(&key.public().to_string()));
}

#[test]
fn unusable_public_keys_are_rejected() {
    // The neutral element: a weak key that accepts forged signatures.
    let mut neutral = [0; 32];
    neutral[0] = 1;
    assert!(ProfileId::from_bytes(neutral).is_err());
    assert!(NodeId::from_bytes(neutral).is_err());
    // y = 2 is not on the curve.
    let mut off_curve = [0; 32];
    off_curve[0] = 2;
    assert!(NodeId::from_bytes(off_curve).is_err());
}

#[test]
fn record_round_trips() {
    let record = DeviceRecord::issue(&key(1), node(2), 7, 1_700_000_000);
    let decoded = DeviceRecord::decode(&record.encode()).unwrap();
    assert_eq!(decoded, record);
    assert_eq!(decoded.profile(), key(1).public());
    assert_eq!(decoded.node(), node(2));
    assert_eq!(decoded.generation(), 7);
    assert_eq!(decoded.issued_at(), 1_700_000_000);
}

#[test]
fn any_changed_bit_is_rejected() {
    let bytes = DeviceRecord::issue(&key(1), node(2), 7, 1_700_000_000).encode();
    for index in 0..bytes.len() {
        for bit in 0..8 {
            let mut tampered = bytes.clone();
            tampered[index] ^= 1 << bit;
            assert!(
                DeviceRecord::decode(&tampered).is_err(),
                "byte {index} bit {bit}"
            );
        }
    }
}

#[test]
fn truncated_extended_and_oversized_records_are_rejected() {
    let mut bytes = DeviceRecord::issue(&key(1), node(2), 7, 0).encode();
    for length in 0..bytes.len() {
        assert!(DeviceRecord::decode(&bytes[..length]).is_err());
    }
    bytes.push(0);
    assert!(DeviceRecord::decode(&bytes).is_err());
    assert!(matches!(
        DeviceRecord::decode(&vec![1; 100_000]),
        Err(DecodeError::TooLarge { .. })
    ));
}

#[test]
fn record_signed_by_another_key_is_rejected() {
    let real = DeviceRecord::issue(&key(1), node(2), 7, 0).encode();
    let mut forged = DeviceRecord::issue(&key(9), node(2), 7, 0).encode();
    // The attacker's record, claiming the victim's profile.
    forged[1..33].copy_from_slice(&real[1..33]);
    assert_eq!(
        DeviceRecord::decode(&forged),
        Err(DecodeError::BadSignature)
    );
}

#[test]
fn other_versions_are_reported_as_such() {
    let mut bytes = DeviceRecord::issue(&key(1), node(2), 7, 0).encode();
    bytes[0] = 2;
    assert_eq!(
        DeviceRecord::decode(&bytes),
        Err(DecodeError::UnsupportedVersion(2))
    );
}

#[test]
fn second_encoding_of_the_same_record_is_rejected() {
    let mut bytes = DeviceRecord::issue(&key(1), node(2), 7, 0).encode();
    // Generation 7 as a padded two-byte integer.
    assert_eq!(bytes[65], 7);
    bytes.splice(65..66, [0x87, 0x00]);
    assert_eq!(DeviceRecord::decode(&bytes), Err(DecodeError::Malformed));
}

#[test]
fn only_a_higher_generation_replaces_the_known_record() {
    let known = DeviceRecord::issue(&key(1), node(2), 5, 100);
    let cases = [
        (
            DeviceRecord::issue(&key(1), node(3), 6, 1),
            RecordDecision::Replace,
        ),
        // Replay of an old generation, even with a later time.
        (
            DeviceRecord::issue(&key(1), node(3), 4, 999),
            RecordDecision::Outdated,
        ),
        (known.clone(), RecordDecision::AlreadyKnown),
        (
            DeviceRecord::issue(&key(1), node(2), 5, 999),
            RecordDecision::AlreadyKnown,
        ),
        (
            DeviceRecord::issue(&key(1), node(3), 5, 999),
            RecordDecision::Conflict,
        ),
        (
            DeviceRecord::issue(&key(9), node(3), 6, 999),
            RecordDecision::DifferentProfile,
        ),
    ];
    for (incoming, expected) in cases {
        assert_eq!(known.evaluate(&incoming), expected, "{incoming:?}");
    }
}

#[test]
fn successor_replaces_its_predecessor() {
    let old = DeviceRecord::issue(&key(1), node(2), 5, 100);
    let new = old.successor(&key(1), node(3), 200).unwrap();
    assert_eq!(old.evaluate(&new), RecordDecision::Replace);
    assert_eq!(new.evaluate(&old), RecordDecision::Outdated);
    assert_eq!(
        old.successor(&key(9), node(3), 200),
        Err(SuccessorError::WrongKey)
    );
    let last = DeviceRecord::issue(&key(1), node(2), u64::MAX, 100);
    assert_eq!(
        last.successor(&key(1), node(3), 200),
        Err(SuccessorError::GenerationExhausted)
    );
}

proptest! {
    #[test]
    fn arbitrary_bytes_never_panic(mut bytes in prop::collection::vec(any::<u8>(), 0..300)) {
        prop_assert!(DeviceRecord::decode(&bytes).is_err());
        if let Some(version) = bytes.first_mut() {
            *version = 1;
        }
        prop_assert!(DeviceRecord::decode(&bytes).is_err());
    }
}
