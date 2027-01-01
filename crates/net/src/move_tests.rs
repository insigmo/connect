//! A new device that waits for a profile. Everything runs on loopback.

use std::{net::Ipv4Addr, time::Duration};

use connect_core::identity::{DeviceRecord, ProfileKey};
use tokio::time::timeout;

use crate::{
    CloseReason, Config, ConnectError, DeviceKey, Endpoint, MAX_MOVE_FRAME_LEN, MessageError,
    MoveConnection, MoveEndpoint, Relays,
};

const SOON: Duration = Duration::from_secs(10);

fn config() -> Config {
    Config {
        bind: vec![(Ipv4Addr::LOCALHOST, 0).into()],
        connect_timeout: SOON,
        ..Config::new(Relays::None)
    }
}

async fn old_device() -> Endpoint {
    let key = DeviceKey::generate();
    let profile = ProfileKey::generate().unwrap();
    let record = DeviceRecord::issue(&profile, key.node_id(), 1, 0);
    Endpoint::bind(key, &profile, &record, config())
        .await
        .unwrap()
}

async fn new_device() -> MoveEndpoint {
    let key = DeviceKey::generate();
    MoveEndpoint::bind(key, config()).await.unwrap()
}

async fn connect(old: &Endpoint, new: &MoveEndpoint) -> (MoveConnection, MoveConnection) {
    let address = new.address();
    let connect = async {
        let mut conn = old.connect_to_move(&address).await.unwrap();
        conn.send(b"hello").await.unwrap();
        conn
    };
    let accept = async {
        let mut conn = new.receive().await.unwrap().accept().await.unwrap();
        assert_eq!(conn.recv().await.unwrap(), b"hello");
        conn
    };
    timeout(SOON, async { tokio::join!(connect, accept) })
        .await
        .unwrap()
}

#[tokio::test]
async fn frames_go_both_ways_at_the_same_time() {
    let (old, new) = (old_device().await, new_device().await);
    let (mut at_old, mut at_new) = connect(&old, &new).await;
    assert_eq!(at_old.peer(), new.node_id());
    assert_eq!(at_new.peer(), old.node_id());

    // More than fits on the way, so both have to read while they write.
    let large = vec![7; MAX_MOVE_FRAME_LEN];
    let exchange = async |conn: &mut MoveConnection| {
        let (sender, receiver) = conn.split();
        let send = async {
            for _ in 0..80 {
                sender.send(&large).await.unwrap();
            }
        };
        let receive = async {
            for _ in 0..80 {
                let is_same = receiver.recv().await.unwrap() == large;
                assert!(is_same);
            }
        };
        tokio::join!(send, receive);
    };
    let both = async { tokio::join!(exchange(&mut at_old), exchange(&mut at_new)) };
    timeout(SOON * 3, both).await.unwrap();

    let too_large = at_old.send(&vec![0; MAX_MOVE_FRAME_LEN + 1]).await;
    assert!(matches!(too_large, Err(MessageError::TooLarge { .. })));
    at_new.refuse();
    let end = timeout(SOON, at_old.recv()).await.unwrap();
    assert_eq!(end, Err(MessageError::Closed(CloseReason::Refused)));
}

/// The old device has to tell a device that waits from one that has a profile.
#[tokio::test]
async fn the_protocols_of_contacts_and_of_a_move_do_not_mix() {
    let (old, new) = (old_device().await, new_device().await);
    let other = old_device().await;
    let accepting = tokio::spawn({
        let other = other.clone();
        async move {
            while let Some(incoming) = other.accept().await {
                let _ = incoming.accept().await;
            }
        }
    });
    let refused = old.connect_to_move(&other.address()).await.unwrap_err();
    assert!(
        matches!(
            refused,
            ConnectError::Closed(CloseReason::IncompatibleVersion)
        ),
        "{refused:?}"
    );

    let waiting = new.clone();
    let receiving = tokio::spawn(async move {
        while let Some(incoming) = waiting.receive().await {
            let _ = incoming.accept().await;
        }
    });
    let refused = old.connect(&new.address()).await.unwrap_err();
    assert!(
        matches!(
            refused,
            ConnectError::Closed(CloseReason::IncompatibleVersion)
        ),
        "{refused:?}"
    );
    accepting.abort();
    receiving.abort();
}

#[tokio::test]
async fn an_end_is_noticed_by_the_other_side() {
    let (old, new) = (old_device().await, new_device().await);
    let (mut at_old, at_new) = connect(&old, &new).await;
    drop(at_new);
    let end = timeout(SOON, at_old.recv()).await.unwrap();
    assert_eq!(end, Err(MessageError::Closed(CloseReason::ByPeer)));
    new.close().await;
    assert!(new.receive().await.is_none());
}
