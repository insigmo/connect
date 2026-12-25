//! Calls over real connections on this computer. No internet is needed.
//!
//! These tests run in real time, so their limits leave room for a slow machine:
//! they tell a call that works from one that does not. How well it works is
//! measured by `tests/measure.rs` and, exactly and repeatably, by the simulation
//! in `connect-media`.

mod support;

use std::{net::Ipv4Addr, time::Duration};

use connect_call::{Call, EndReason, StartError, media, media::PathKind};
use connect_net::{CloseReason, MAX_MESSAGE_LEN, Relays};
use iroh_relay::server::{RelayConfig, Server, ServerConfig};
use support::{Loss, Pair, SECOND, Shape, endpoint, join, talk};
use tokio::time::timeout;

const SOON: Duration = Duration::from_secs(10);

/// A steady stream of datagrams with 5% loss: what a radio link does to a call.
/// Returns the share that QUIC never sent.
async fn withheld(granted: bool) -> f64 {
    let shape = Shape::new(50.0, 40).loss(Loss::Random(0.05));
    let pair = Pair::new(1, &[shape]).await;
    let control = granted.then(|| pair.a.start_media().unwrap());
    let before = pair.a.datagrams_sent();
    let start = std::time::Instant::now();
    let mut queued = 0_u32;
    while start.elapsed() < Duration::from_secs(6) {
        if let Some(control) = &control {
            control.set_rate(6_000_000);
        }
        // 4 Mbit/s.
        while f64::from(queued) < start.elapsed().as_secs_f64() * 455.0 {
            pair.a.send_datagram(vec![0; 1100]).unwrap();
            queued += 1;
        }
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    #[expect(clippy::cast_precision_loss, reason = "a few thousand")]
    let sent = (pair.a.datagrams_sent() - before) as f64;
    drop(control);
    pair.close().await;
    1.0 - sent / f64::from(queued)
}

/// The reason why this crate does not leave the sending rate to QUIC.
#[tokio::test(flavor = "multi_thread")]
async fn only_a_granted_rate_keeps_datagrams_flowing_through_loss() {
    let (ordinary, granted) = tokio::join!(withheld(false), withheld(true));
    println!("withheld by QUIC: {ordinary:.3} ordinary, {granted:.3} granted");
    assert!(granted < 0.05, "{granted}");
    assert!(ordinary > granted + 0.1, "{ordinary}");
}

#[tokio::test(flavor = "multi_thread")]
async fn sound_and_video_get_through_loss_in_both_directions() {
    let shape = Shape::new(20.0, 40).loss(Loss::Random(0.05));
    let pair = Pair::new(2, &[shape]).await;
    let talk = talk(&pair.a, &pair.b, true, Duration::from_secs(9)).await;
    for (recording, stats) in [(&talk.at_a, &talk.stats_a), (&talk.at_b, &talk.stats_b)] {
        let audio = recording.audio(2 * SECOND, 8 * SECOND, 0);
        let video = recording.video(2 * SECOND, 8 * SECOND, 0);
        println!("{audio:.2?}\n  {video:.2?}");
        assert_eq!(recording.damaged, 0);
        assert!(audio.delivered > 0.9, "{audio:?}");
        assert!(video.frames > 60 && video.mbits > 0.5, "{video:?}");
        assert!(stats.datagrams_missing > 0, "the loss was real");
        assert_eq!(stats.datagrams_refused, 0);
    }
    pair.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn messages_pass_during_a_call_without_silencing_it() {
    let pair = Pair::new(3, &[Shape::new(6.0, 40)]).await;
    let message = vec![7; MAX_MESSAGE_LEN];
    let transfer = async {
        let send = async {
            for _ in 0..4 {
                pair.a.send_message(&message).await.unwrap();
            }
        };
        let receive = async {
            for _ in 0..4 {
                assert!(pair.b.recv_message().await.unwrap() == message);
            }
        };
        let started = std::time::Instant::now();
        tokio::join!(send, receive);
        started.elapsed()
    };
    let call = talk(&pair.a, &pair.b, false, Duration::from_secs(9));
    let (talk, took) = tokio::join!(call, timeout(4 * SOON, transfer));
    let audio = talk.at_b.audio(SECOND, 8 * SECOND, 0);
    println!("1 MiB took {:?}\n{audio:.2?}", took.unwrap());
    assert!(audio.delivered > 0.9, "{audio:?}");
    assert_eq!(talk.at_b.damaged, 0);
    pair.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_follows_a_narrower_path() {
    let pair = Pair::new(4, &[Shape::new(20.0, 20)]).await;
    let narrow = async {
        // QUIC has found by now that larger packets fit.
        tokio::time::sleep(Duration::from_secs(3)).await;
        let before = pair.a.max_datagram_len().unwrap();
        pair.paths[0].limit_packets(1250);
        before
    };
    let call = talk(&pair.a, &pair.b, false, Duration::from_secs(10));
    let (talk, before) = tokio::join!(call, narrow);
    let after = pair.a.max_datagram_len().unwrap();
    let video = talk.at_b.video(7 * SECOND, 10 * SECOND, 0);
    println!("datagrams of {before}, then {after} bytes\n{video:.2?}");
    assert!(after < before && after <= 1250);
    assert_eq!(talk.at_b.damaged, 0);
    assert!(video.frames > 30, "{video:?}");
    pair.close().await;
}

/// A relay without encryption of its own, for which no certificate is needed.
async fn relay() -> (Server, Relays) {
    let mut config = ServerConfig::default();
    config.relay = Some(RelayConfig::new((Ipv4Addr::LOCALHOST, 0)));
    let server = Server::spawn(config).await.unwrap();
    let url = format!("http://{}", server.http_addr().unwrap());
    let relays = Relays::Urls(vec![url.parse().unwrap()]);
    (server, relays)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_moves_from_the_relay_to_a_direct_path() {
    let (_server, relays) = relay().await;
    let loopback = (Ipv4Addr::LOCALHOST, 0).into();
    let dialer = endpoint(loopback, relays.clone()).await;
    let listener = endpoint(loopback, relays).await;
    assert!(dialer.wait_for_relay(SOON).await && listener.wait_for_relay(SOON).await);
    let address = listener.address().without_direct();
    let [a, b] = join(&dialer, &listener, &address).await;
    // The move may already be over when the call begins, so only the result can
    // be checked here.
    let talk = talk(&a, &b, false, Duration::from_secs(5)).await;
    let audio = talk.at_b.audio(SECOND, 4 * SECOND, 0);
    println!("{} moves\n{audio:.2?}", talk.stats_a.path_changes);
    assert_eq!(talk.stats_a.path, Some(PathKind::Direct));
    assert_eq!(talk.stats_b.path, Some(PathKind::Direct));
    assert!(audio.delivered > 0.9, "{audio:?}");
    a.close();
    dialer.close().await;
    listener.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_ends_cleanly_and_the_connection_remains() {
    let pair = Pair::new(5, &[Shape::new(20.0, 10)]).await;
    let first = Call::start(pair.a.clone(), media::Config::new(1)).unwrap();
    assert_eq!(
        Call::start(pair.a.clone(), media::Config::new(2)).err(),
        Some(StartError::Busy)
    );
    assert_eq!(first.end_reason(), None);
    first.hang_up().await;

    // Another call and messages work on the same connection.
    let second = Call::start(pair.a.clone(), media::Config::new(2)).unwrap();
    pair.a.send_message(b"still here").await.unwrap();
    assert_eq!(pair.b.recv_message().await.unwrap(), b"still here");

    // Everybody who waits learns that the connection is gone.
    let waiting = async { while second.next_event().await.is_some() {} };
    let ((), video, reason, ()) = timeout(SOON, async {
        tokio::join!(waiting, second.next_video(), second.ended(), async {
            pair.b.close();
        })
    })
    .await
    .unwrap();
    assert_eq!(video, None);
    assert_eq!(reason, EndReason::ConnectionLost(CloseReason::ByPeer));
    pair.close().await;
}
