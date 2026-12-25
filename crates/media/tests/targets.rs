//! The quality targets of section 5 of the design, measured in a simulated
//! network.
//!
//! The thresholds are the targets themselves. If a change breaks one, the change
//! or the target has to be discussed, not the number here. To see the measured
//! values:
//!
//! ```text
//! cargo test -p connect-media --test targets -- --nocapture
//! ```
//!
//! What this cannot show: whether speech is intelligible and how good a picture
//! looks. That needs codecs, recordings and real networks.

mod sim;

use std::thread;

use connect_media::{
    PathKind::{self, Direct, Relay},
    SPEECH_DELIVERED,
};
use sim::{AudioReport, Loss, MS, SECOND, Shape, Time, VideoReport, World};

const SEEDS: [u64; 3] = [1, 2, 3];
/// The rate needs this time to settle after the start.
const SETTLE: Time = 10 * SECOND;
const MEASURED: Time = 40 * SECOND;
/// Longest pause in speech: well below the length of a syllable.
const LONGEST_SPEECH_GAP: f64 = 120.0;
/// One-way delay above which a conversation becomes difficult (ITU-T G.114).
const CONVERSATION_DELAY: f64 = 400.0;

/// Runs `measure` for every seed at the same time.
fn for_each_seed<T: Send>(measure: impl Fn(u64) -> T + Sync) -> Vec<T> {
    thread::scope(|scope| {
        let runs: Vec<_> = SEEDS
            .iter()
            .map(|&seed| {
                scope.spawn({
                    let measure = &measure;
                    move || measure(seed)
                })
            })
            .collect();
        runs.into_iter()
            .map(|run| run.join().expect("simulation failed"))
            .collect()
    })
}

fn steady(name: &str, shape: Shape, path: PathKind) -> Vec<(AudioReport, VideoReport)> {
    for_each_seed(|seed| {
        let mut world = World::call(seed, shape, path);
        // Frames sent at the end need time to be played.
        world.run(SETTLE + MEASURED + SECOND);
        let audio = world.audio(SETTLE, SETTLE + MEASURED);
        let video = world.video(SETTLE, SETTLE + MEASURED);
        println!("{name}, seed {seed}:\n  {audio:.3?}\n  {video:.3?}");
        (audio, video)
    })
}

fn assert_speech(audio: &AudioReport) {
    assert!(audio.delivered >= SPEECH_DELIVERED, "{audio:?}");
    assert!(audio.longest_gap <= LONGEST_SPEECH_GAP, "{audio:?}");
}

#[test]
fn speech_gets_through_at_20_percent_loss() {
    let loss = Loss::Random(0.2);
    for (audio, _) in steady("20% loss, 60 ms", Shape::new(5.0, 60).loss(loss), Direct) {
        assert_speech(&audio);
    }
    for (audio, _) in steady("20% loss, 300 ms", Shape::new(5.0, 300).loss(loss), Direct) {
        assert_speech(&audio);
        assert!(audio.delay_p95 <= CONVERSATION_DELAY, "{audio:?}");
    }
}

#[test]
fn speech_gets_through_at_20_percent_loss_in_bursts() {
    let shape = Shape::new(5.0, 60).loss(Loss::Bursts(0.2, 3.0));
    for (audio, _) in steady("20% loss in bursts of 3, 60 ms", shape, Direct) {
        assert_speech(&audio);
    }
}

fn assert_full_hd_without_freezes(video: &VideoReport) {
    assert_eq!(video.freezes, 0, "{video:?}");
    assert!(video.full_hd > 0.99, "{video:?}");
    assert!(video.mbits >= 4.0, "{video:?}");
}

#[test]
fn full_hd_does_not_freeze_at_5_percent_loss() {
    let shape = Shape::new(20.0, 40).loss(Loss::Random(0.05));
    for (audio, video) in steady("5% loss, 40 ms", shape, Direct) {
        assert_full_hd_without_freezes(&video);
        assert_speech(&audio);
    }
}

#[test]
fn full_hd_does_not_freeze_at_5_percent_loss_between_continents() {
    let shape = Shape::new(20.0, 300).loss(Loss::Random(0.05));
    for (audio, video) in steady("5% loss, 300 ms", shape, Direct) {
        assert_full_hd_without_freezes(&video);
        assert_speech(&audio);
        assert!(audio.delay_p95 <= CONVERSATION_DELAY, "{audio:?}");
        assert!(video.delay_p95 <= CONVERSATION_DELAY, "{video:?}");
    }
}

/// Sound and picture pause for less than a second, including the time without
/// any connection.
fn assert_short_pause(
    name: &str,
    before: Shape,
    from: PathKind,
    outage: Time,
    after: Shape,
    to: PathKind,
) {
    for_each_seed(|seed| {
        let mut world = World::call(seed, before, from);
        world.run(SETTLE);
        world.reshape(before.down());
        world.run(outage);
        world.switch_path(after, to);
        world.run(11 * SECOND);
        let period = (SETTLE - SECOND, SETTLE + 10 * SECOND);
        let audio = world.audio(period.0, period.1);
        let video = world.video(period.0, period.1);
        println!("{name}, seed {seed}:\n  {audio:.3?}\n  {video:.3?}");
        assert!(audio.longest_gap < 1000.0, "{audio:?}");
        assert!(video.longest_gap < 1000.0, "{video:?}");
    });
}

#[test]
fn a_change_of_network_pauses_for_less_than_a_second() {
    let wifi = Shape::new(20.0, 40);
    let mobile = Shape::new(5.0, 100).jitter(20 * MS);
    let relayed = Shape::new(10.0, 300);
    assert_short_pause(
        "Wi-Fi to mobile, 0.4 s without network",
        wifi,
        Direct,
        400 * MS,
        mobile,
        Direct,
    );
    assert_short_pause("direct to relay", wifi, Direct, 0, relayed, Relay);
    assert_short_pause("relay to direct", relayed, Relay, 0, wifi, Direct);
}

#[test]
fn a_call_between_continents_starts_fast_and_stays_conversational() {
    let shape = Shape::new(10.0, 300)
        .jitter(15 * MS)
        .loss(Loss::Random(0.01));
    for_each_seed(|seed| {
        let mut world = World::call(seed, shape, Direct);
        world.run(SETTLE + MEASURED / 2 + SECOND);
        let audio = world.audio(SETTLE, SETTLE + MEASURED / 2);
        let video = world.video(SETTLE, SETTLE + MEASURED / 2);
        let receiver = &world.calls[0][1];
        let sound = receiver.first_sound().expect("sound") / MS;
        let picture = receiver.first_picture().expect("a picture") / MS;
        println!(
            "300 ms, seed {seed}: sound after {sound} ms, picture after {picture} ms\n  {audio:.3?}\n  {video:.3?}"
        );
        // The targets are 2 s for the whole call setup; this is the media part.
        assert!(sound < 1000 && picture < 1000);
        assert_speech(&audio);
        assert_eq!(video.freezes, 0, "{video:?}");
        assert!(audio.delay_p95 <= CONVERSATION_DELAY, "{audio:?}");
        assert!(video.delay_p95 <= CONVERSATION_DELAY, "{video:?}");
    });
}

/// Not a target of the design, but the honest limit: a burst can take more of one
/// frame than any affordable parity, and on a long path only a new keyframe
/// helps. This guards against getting worse.
#[test]
fn bursts_of_loss_freeze_the_picture_rarely() {
    for (name, round_trip) in [("40 ms", 40), ("300 ms", 300)] {
        let shape = Shape::new(20.0, round_trip).loss(Loss::Bursts(0.05, 4.0));
        let reports = steady(&format!("5% loss in bursts of 4, {name}"), shape, Direct);
        let freezes: usize = reports.iter().map(|(_, video)| video.freezes).sum();
        println!("5% loss in bursts of 4, {name}: {freezes} freezes in 120 s");
        assert!(freezes <= 8, "{freezes}");
        for (audio, video) in &reports {
            assert_speech(audio);
            assert!(video.longest_gap < 1000.0, "{video:?}");
        }
    }
}
