//! Longer measurements over real connections with an imitated bad network. They
//! take minutes, depend on the load of the machine and check nothing, so they run
//! only on request:
//!
//! ```text
//! cargo test -p connect-call --test measure -- --ignored --nocapture --test-threads 1
//! ```
//!
//! `SEEDS` and `SECONDS` in the environment change the number of runs and the
//! measured time of each call.

mod support;

use std::time::{Duration, Instant};

use connect_net::Connection;
use support::{Loss, MS, Pair, SECOND, Shape, Time, talk};

fn from_env(name: &str, default: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(default)
}

/// What became of a steady stream of datagrams.
#[derive(Debug)]
struct Flow {
    sent: usize,
    /// Handed to QUIC but never put on the wire.
    withheld: u64,
    arrived: usize,
    /// One-way delay in milliseconds, including the time in the sender's queue.
    delay_p50: f64,
    delay_p95: f64,
    /// Largest queue inside QUIC, in bytes.
    queue: usize,
}

const DATAGRAM: usize = 1100;

/// Sends `mbits` for `seconds` without looking at the queue, as a sender does that
/// trusts QUIC to pass datagrams on.
async fn stream(
    pair: &Pair,
    mbits: f64,
    seconds: u64,
    granted: bool,
    mut change: impl FnMut(&Pair, f64),
) -> Flow {
    let control = granted.then(|| pair.a.start_media().unwrap());
    let start = Instant::now();
    let end = start + Duration::from_secs(seconds);
    let receive = async |conn: &Connection| {
        let mut delays = Vec::new();
        let until = tokio::time::sleep_until((end + Duration::from_secs(2)).into());
        tokio::pin!(until);
        loop {
            tokio::select! {
                datagram = conn.recv_datagram() => {
                    let datagram = datagram.unwrap();
                    let sent = u64::from_be_bytes(datagram[..8].try_into().unwrap());
                    let now = u64::try_from(start.elapsed().as_micros()).unwrap();
                    delays.push(Time::try_from(now - sent).unwrap());
                }
                () = &mut until => return delays,
            }
        }
    };
    let send = async {
        let (mut sent, mut queue) = (0, 0);
        while Instant::now() < end {
            let elapsed = start.elapsed().as_secs_f64();
            change(pair, elapsed);
            if let Some(control) = &control {
                control.set_rate((mbits * 1.5e6) as u64);
            }
            while (sent as f64) < elapsed * mbits * 1e6 / 8.0 / DATAGRAM as f64 {
                let mut datagram = vec![0; DATAGRAM];
                let now = u64::try_from(start.elapsed().as_micros()).unwrap();
                datagram[..8].copy_from_slice(&now.to_be_bytes());
                pair.a.send_datagram(datagram).unwrap();
                sent += 1;
            }
            queue = queue.max(pair.a.datagram_queue_len());
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        (sent, queue)
    };
    let before = pair.a.datagrams_sent();
    let (mut delays, (sent, queue)) = tokio::join!(receive(&pair.b), send);
    let wire = pair.a.datagrams_sent() - before;
    delays.sort_unstable();
    let quantile = |share: f64| {
        let index = (delays.len().saturating_sub(1) as f64 * share) as usize;
        delays
            .get(index)
            .map_or(f64::NAN, |delay| *delay as f64 / 1e3)
    };
    Flow {
        sent,
        withheld: (sent as u64).saturating_sub(wire),
        arrived: delays.len(),
        delay_p50: quantile(0.5),
        delay_p95: quantile(0.95),
        queue,
    }
}

/// How QUIC treats datagrams, with its ordinary congestion control and with the
/// rate granted by a call.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "takes a minute"]
async fn quic() {
    let seconds = from_env("SECONDS", 12);
    let wide = |rtt| Shape::new(50.0, rtt);
    let cases = [
        ("no loss, 40 ms", wide(40)),
        ("1% random, 40 ms", wide(40).loss(Loss::Random(0.01))),
        ("5% random, 40 ms", wide(40).loss(Loss::Random(0.05))),
        ("5% random, 300 ms", wide(300).loss(Loss::Random(0.05))),
        (
            "5% bursts of 4, 40 ms",
            wide(40).loss(Loss::Bursts(0.05, 4.0)),
        ),
        ("20% random, 60 ms", wide(60).loss(Loss::Random(0.2))),
        ("bottleneck 3 Mbit/s, 40 ms", Shape::new(3.0, 40)),
        ("delay grows 40 to 240 ms", wide(40)),
    ];
    println!("4 Mbit/s of datagrams, {seconds} s");
    for granted in [false, true] {
        let runs = cases.iter().enumerate().map(async |(n, (name, shape))| {
            let pair = Pair::new(n as u64, &[*shape]).await;
            let grows = name.starts_with("delay grows");
            let change = |pair: &Pair, elapsed: f64| {
                if grows {
                    let delay = 40.0 + 200.0 * (elapsed / seconds as f64);
                    pair.paths[0].reshape(wide(delay as i64));
                }
            };
            let flow = stream(&pair, 4.0, seconds, granted, change).await;
            pair.close().await;
            (*name, flow)
        });
        let control = if granted { "granted" } else { "ordinary" };
        for (name, flow) in join_all(runs).await {
            println!(
                "{control:8} {name:27} arrived {:5.1}%  withheld {:5.1}%  \
                 delay {:6.0} / {:6.0} ms  queue {:6} B",
                100.0 * flow.arrived as f64 / flow.sent as f64,
                100.0 * flow.withheld as f64 / flow.sent as f64,
                flow.delay_p50,
                flow.delay_p95,
                flow.queue,
            );
        }
    }
}

/// Runs all futures at the same time on this task.
async fn join_all<F: Future>(futures: impl Iterator<Item = F>) -> Vec<F::Output> {
    let mut futures: Vec<_> = futures.map(|f| (Box::pin(f), None)).collect();
    std::future::poll_fn(|context| {
        let mut waiting = false;
        for (future, output) in &mut futures {
            if output.is_none() {
                match future.as_mut().poll(context) {
                    std::task::Poll::Ready(value) => *output = Some(value),
                    std::task::Poll::Pending => waiting = true,
                }
            }
        }
        if waiting {
            std::task::Poll::Pending
        } else {
            std::task::Poll::Ready(())
        }
    })
    .await;
    futures
        .into_iter()
        .filter_map(|(_, output)| output)
        .collect()
}

/// The conditions of `tests/targets.rs` in `connect-media`, over the real stack.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "takes minutes"]
async fn calls() {
    let seconds = from_env("SECONDS", 40);
    let seeds = from_env("SEEDS", 3);
    let settle = 10 * SECOND;
    let random = |mbits, rtt, share| Shape::new(mbits, rtt).loss(Loss::Random(share));
    let bursts = |mbits, rtt, share, mean| Shape::new(mbits, rtt).loss(Loss::Bursts(share, mean));
    let cases = [
        ("5% random, 40 ms", random(20.0, 40, 0.05)),
        ("5% random, 300 ms", random(20.0, 300, 0.05)),
        ("5% bursts of 4, 40 ms", bursts(20.0, 40, 0.05, 4.0)),
        ("5% bursts of 4, 300 ms", bursts(20.0, 300, 0.05, 4.0)),
        ("20% random, 60 ms", random(5.0, 60, 0.2)),
        ("20% random, 300 ms", random(5.0, 300, 0.2)),
        ("20% bursts of 3, 60 ms", bursts(5.0, 60, 0.2, 3.0)),
        (
            "1% random, 300 ms, jitter 15 ms",
            random(10.0, 300, 0.01).jitter(15 * MS),
        ),
    ];
    for seed in 1..=seeds {
        let runs = cases.iter().map(async |(name, shape)| {
            let pair = Pair::new(seed, &[*shape]).await;
            let length = settle + SECOND * (seconds + 1) as Time;
            let length = Duration::from_micros(length as u64);
            let talk = talk(&pair.a, &pair.b, false, length).await;
            pair.close().await;
            (*name, talk)
        });
        for (name, talk) in join_all(runs).await {
            let (from, to) = (settle, settle + SECOND * seconds as Time);
            let audio = talk.at_b.audio(from, to, 0);
            let video = talk.at_b.video(from, to, 0);
            println!("{name}, seed {seed}:\n  {audio:.3?}\n  {video:.3?}");
            assert_eq!(talk.at_b.damaged, 0);
        }
    }
}
