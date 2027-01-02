//! Calls over real connections on this computer. No internet is needed.
//!
//! A busy machine disturbs a call in real time, so these tests wait until a call
//! has gone well for some seconds in a row. How well it goes is measured by
//! `tests/measure.rs` and, exactly and repeatably, by the simulation in
//! `connect-media`.

mod support;

use std::{
    collections::VecDeque,
    net::Ipv4Addr,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use connect_call::{
    Call, EndReason, StartError,
    media::{self, PathKind, Stats},
    synthetic::{self, Recording},
};
use connect_net::{CloseReason, Connection, MAX_MESSAGE_LEN, Rates};
use support::{Loss, Pair, Shape, endpoint, join, relay};
use tokio::{
    task::JoinHandle,
    time::{MissedTickBehavior, timeout},
};

/// How long an event may take on a machine that has other things to do.
const PATIENCE: Duration = Duration::from_mins(1);

/// A call whose devices run until the test has seen enough.
struct Conversation {
    calls: [Arc<Call>; 2],
    devices: [JoinHandle<Recording>; 2],
}

impl Conversation {
    /// Video comes from `a`, and from `b` if `both`.
    fn start(a: &Connection, b: &Connection, both: bool) -> Self {
        let config = media::Config::new(1);
        let calls = [a, b].map(|conn| Arc::new(Call::start(conn.clone(), config).unwrap()));
        calls[1].set_video_enabled(both);
        let start = Instant::now();
        let devices = calls.clone().map(|call| {
            // The devices stop when the call ends.
            tokio::task::spawn_blocking(move || synthetic::run(&call, start, 4 * PATIENCE))
        });
        Self { calls, devices }
    }

    /// Waits for a stretch of the call of at least `seconds` in which every
    /// given side satisfies `good`. A busy machine only delays that.
    async fn stretch(&self, sides: &[usize], seconds: u64, good: impl Fn(&Stretch) -> bool) {
        let length = Duration::from_secs(seconds);
        let started = Instant::now();
        let mut history = VecDeque::new();
        let mut last = Vec::new();
        while started.elapsed() < PATIENCE {
            let now = Instant::now();
            let stats: Vec<Stats> = sides.iter().map(|&side| self.calls[side].stats()).collect();
            history.push_back((now, stats.clone()));
            while history.get(1).is_some_and(|(at, _)| now - *at >= length) {
                history.pop_front();
            }
            let (since, before) = &history[0];
            if now - *since >= length {
                last = std::iter::zip(before, &stats)
                    .map(|(before, after)| Stretch::new(before, after, now - *since))
                    .collect();
                if last.iter().all(&good) {
                    println!("{last:.2?}");
                    return;
                }
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("not good for {seconds} s: {last:#?}");
    }

    async fn end(self) -> Vec<(Recording, Stats)> {
        let mut sides = Vec::new();
        for (call, device) in self.calls.into_iter().zip(self.devices) {
            let stats = call.hang_up().await;
            sides.push((device.await.unwrap(), stats));
        }
        sides
    }
}

/// What one side heard and saw in a part of the call.
#[derive(Debug)]
struct Stretch {
    /// Share of the audio frames of that time that were played.
    delivered: f64,
    frames: u64,
    /// Received at the end of it, everything together.
    mbits: f64,
    path: Option<PathKind>,
}

impl Stretch {
    #[expect(clippy::cast_precision_loss, reason = "a few hundred frames")]
    fn new(before: &Stats, after: &Stats, length: Duration) -> Self {
        let played = after.audio_played - before.audio_played;
        Self {
            delivered: played as f64 / (length.as_secs_f64() * 50.0),
            frames: after.video_shown - before.video_shown,
            mbits: after.received_bitrate / 1e6,
            path: after.path,
        }
    }
}

/// A steady stream of datagrams with 20% loss: the worst that a call has to get
/// through. Returns the share that QUIC never sent.
async fn withheld(granted: bool) -> f64 {
    let shape = Shape::new(50.0, 60).loss(Loss::Random(0.2));
    let pair = Pair::new(1, &[shape]).await;
    let mut control = granted.then(|| pair.a.start_media().unwrap());
    let before = pair.a.datagrams_sent();
    let mut queued = 0_u32;
    let mut turn = tokio::time::interval(Duration::from_millis(10));
    // After a pause of the machine the missed turns are left out, because a
    // flood would overflow the queue in either case.
    turn.set_missed_tick_behavior(MissedTickBehavior::Delay);
    while queued < 2500 {
        turn.tick().await;
        if let Some(control) = &mut control {
            control.set_rates(Rates {
                alone: 6_000_000,
                shared: 6_000_000,
                messages: 0,
                files: 0,
            });
        }
        // 4.4 Mbit/s.
        for _ in 0..5 {
            pair.a.send_datagram(vec![0; 1100]).unwrap();
            queued += 1;
        }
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
    let talk = Conversation::start(&pair.a, &pair.b, true);
    talk.stretch(&[0, 1], 6, |side| {
        side.delivered > 0.9 && side.frames > 60 && side.mbits > 0.5
    })
    .await;
    for (recording, stats) in talk.end().await {
        assert_eq!(recording.damaged, 0);
        assert!(stats.datagrams_missing > 0, "the loss was real");
        assert_eq!(stats.datagrams_refused, 0);
    }
    pair.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn messages_pass_during_a_call_without_silencing_it() {
    let pair = Pair::new(3, &[Shape::new(6.0, 40)]).await;
    let message = vec![7; MAX_MESSAGE_LEN];
    let arrived = AtomicUsize::new(0);
    // They are on their way when the call begins.
    let transfer = async {
        tokio::join!(
            async {
                for _ in 0..4 {
                    pair.a.send_message(&message).await.unwrap();
                }
            },
            async {
                for _ in 0..4 {
                    assert_eq!(pair.b.recv_message().await.unwrap(), message);
                    arrived.fetch_add(1, Ordering::Relaxed);
                }
            }
        )
    };
    let talk = async {
        let talk = Conversation::start(&pair.a, &pair.b, false);
        talk.stretch(&[1], 7, |side| side.delivered > 0.9).await;
        talk
    };
    // Messages get a share of the rate of the call, which is low while the machine
    // is busy. So the time says little, but the numbers tell why it took too long.
    let (moved, talk) = tokio::join!(timeout(3 * PATIENCE, transfer), talk);
    assert!(
        moved.is_ok(),
        "{} of 4 messages arrived: {:#?}",
        arrived.load(Ordering::Relaxed),
        talk.calls[0].stats()
    );
    for (recording, _) in talk.end().await {
        assert_eq!(recording.damaged, 0);
    }
    pair.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_follows_a_narrower_path() {
    let pair = Pair::new(4, &[Shape::new(20.0, 20)]).await;
    let talk = Conversation::start(&pair.a, &pair.b, false);
    let size_is = async |wanted: fn(usize) -> bool| {
        while !pair.a.max_datagram_len().is_some_and(wanted) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    // QUIC finds out that larger packets fit, and later that they do not.
    timeout(PATIENCE, size_is(|len| len > 1250)).await.unwrap();
    pair.paths[0].limit_packets(1250);
    timeout(PATIENCE, size_is(|len| len <= 1250)).await.unwrap();
    talk.stretch(&[1], 3, |side| side.frames > 30).await;
    for (recording, _) in talk.end().await {
        assert_eq!(recording.damaged, 0);
    }
    pair.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_moves_from_the_relay_to_a_direct_path() {
    let (_server, relays) = relay().await;
    let loopback = (Ipv4Addr::LOCALHOST, 0).into();
    let dialer = endpoint(loopback, relays.clone()).await;
    let listener = endpoint(loopback, relays).await;
    assert!(dialer.wait_for_relay(PATIENCE).await && listener.wait_for_relay(PATIENCE).await);
    let address = listener.address().without_direct();
    let [a, b] = join(&dialer, &listener, &address).await;
    // The move may already be over when the call begins, so only the result can
    // be checked here.
    let talk = Conversation::start(&a, &b, false);
    talk.stretch(&[0, 1], 3, |side| {
        side.path == Some(PathKind::Direct) && side.delivered > 0.9
    })
    .await;
    for (recording, _) in talk.end().await {
        assert_eq!(recording.damaged, 0);
    }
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
    let ((), video, reason, ()) = timeout(PATIENCE, async {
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
