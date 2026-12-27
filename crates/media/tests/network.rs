//! Behaviour of whole calls on changing, narrow and shared links.

mod sim;

use connect_media::{
    Config,
    PathKind::{Direct, Relay},
    SPEECH_DELIVERED,
};
use sim::{AudioReport, Loss, MS, SECOND, Shape, VideoReport, World};

#[test]
fn the_same_seed_gives_the_same_call() {
    let run = || {
        let shape = Shape::new(4.0, 80).loss(Loss::Random(0.1));
        let mut world = World::call(9, shape, Direct);
        world.run(5 * SECOND);
        let device = &world.calls[0][1];
        let stats = device.session.stats(device.clock(world.now));
        (stats, format!("{:?}", world.video(0, 5 * SECOND)))
    };
    assert_eq!(run(), run());
}

#[test]
fn the_relay_ceiling_holds() {
    let mut world = World::call(1, Shape::new(50.0, 60), Relay);
    world.run(15 * SECOND);
    for second in 0..15 {
        let rate = world.links[0].throughput(0, second * SECOND, (second + 1) * SECOND);
        // Keyframes may exceed the rate for a moment.
        assert!(rate < 2.5e6 * 1.1, "second {second}: {rate}");
    }
    let used = world.links[0].throughput(0, 8 * SECOND, 15 * SECOND);
    println!("relay: {:.2} of 2.5 Mbit/s used", used / 1e6);
    assert!(used > 2e6, "{used}");
}

#[test]
fn a_direct_path_is_used_soon_after_the_relay() {
    let mut world = World::call(1, Shape::new(50.0, 60), Relay);
    world.run(8 * SECOND);
    world.switch_path(Shape::new(20.0, 40), Direct);
    world.run(8 * SECOND);
    let video = world.video(13 * SECOND, 16 * SECOND);
    println!("5 s after moving to a direct path: {video:.2?}");
    assert!(video.full_hd > 0.99 && video.mbits > 6.0, "{video:?}");
}

#[test]
fn video_follows_the_bandwidth_down_and_up() {
    let mut world = World::call(1, Shape::new(8.0, 60), Direct);
    world.run(15 * SECOND);
    world.reshape(Shape::new(1.0, 60));
    world.run(12 * SECOND);
    world.reshape(Shape::new(8.0, 60));
    world.run(13 * SECOND);
    let drop = world.audio(14 * SECOND, 20 * SECOND);
    let narrow = world.video(20 * SECOND, 27 * SECOND);
    let again = world.video(35 * SECOND, 40 * SECOND);
    println!("8 to 1 Mbit/s: {drop:.3?}\n  narrow {narrow:.2?}\n  again {again:.2?}");
    assert!(
        drop.delivered > 0.93 && drop.longest_gap < 500.0,
        "{drop:?}"
    );
    assert_eq!(narrow.freezes, 0, "{narrow:?}");
    // Losses from the overflow keep the protection expensive for ten seconds.
    assert!(
        narrow.mbits > 0.25 && narrow.delay_p95 < 300.0,
        "{narrow:?}"
    );
    assert!(again.mbits > 4.0 && again.full_hd > 0.9, "{again:?}");
}

#[test]
fn a_link_too_slow_for_video_carries_audio_and_gets_video_back() {
    let mut world = World::call(1, Shape::new(3.0, 60), Direct);
    world.run(10 * SECOND);
    world.reshape(Shape::new(0.12, 60));
    world.run(20 * SECOND);
    let audio = world.audio(15 * SECOND, 29 * SECOND);
    assert!(world.calls[0][0].target.is_some_and(|t| t.video.is_none()));
    assert_eq!(world.calls[0][1].peer_video, Some(false));
    let stats = world.calls[0][1]
        .session
        .stats(world.calls[0][1].clock(world.now));
    world.reshape(Shape::new(3.0, 60));
    world.run(20 * SECOND);
    let switches = &world.calls[0][0].video_switches;
    println!("0.12 Mbit/s: {audio:.3?}\n  video switched {switches:?}");
    assert!(audio.delivered >= SPEECH_DELIVERED, "{audio:?}");
    assert!(
        stats.video_freezes <= 1,
        "a stopped video is no freeze: {stats:?}"
    );
    assert_eq!(switches.len(), 2, "off once and on once");
    let back = world.video(45 * SECOND, 50 * SECOND);
    assert!(back.freezes == 0 && back.mbits > 0.5, "{back:?}");
}

#[test]
fn an_outage_unknown_to_the_caller_is_survived() {
    let shape = Shape::new(8.0, 60);
    let mut world = World::call(1, shape, Direct);
    world.run(10 * SECOND);
    world.reshape(shape.down());
    world.run(3 * SECOND);
    world.reshape(shape);
    world.run(8 * SECOND);
    let audio = world.audio(13 * SECOND, 20 * SECOND);
    let video = world.video(12 * SECOND, 20 * SECOND);
    println!("after 3 s without network: {audio:.3?}\n  {video:.2?}");
    assert!(audio.delivered > 0.97, "{audio:?}");
    // One second of the outage is part of the period.
    assert!(video.longest_gap < 2000.0, "{video:?}");
}

/// A mobile network or a busy device delays datagrams by tens of milliseconds, up
/// and down, without any queue. The rate must not sink to its floor then.
#[test]
fn jitter_is_not_taken_for_a_queue() {
    for jitter in [40, 80, 120] {
        let mean = |seed| {
            let shape = Shape::new(6.0, 40).jitter(jitter * MS);
            let mut world = World::call(seed, shape, Direct);
            world.run(10 * SECOND);
            let targets = (0..60).map(|_| {
                world.run(SECOND / 2);
                let device = &world.calls[0][0];
                let stats = device.session.stats(device.clock(world.now));
                stats.target_bitrate / 60.0
            });
            targets.sum::<f64>() / 1e6
        };
        let means = [1, 2, 3, 4].map(mean);
        println!("{jitter} ms of jitter: {means:.2?} of 6 Mbit/s");
        assert!(means.iter().sum::<f64>() / 4.0 > 2.0, "{means:?}");
    }
}

/// Slower than the jitter above, so a few hundred milliseconds without a low delay
/// look like a queue. Some calls still lose the video for a while.
#[test]
fn a_drifting_delay_seldom_stops_the_video() {
    let mut rates = Vec::new();
    for slot in [100, 300] {
        for seed in 3..9 {
            let mut shape = Shape::new(20.0, 50).jitter(130 * MS);
            shape.jitter_slot = slot * MS;
            let mut world = World::call(seed, shape, Direct);
            world.run(40 * SECOND);
            rates.push(world.video(10 * SECOND, 40 * SECOND).mbits);
        }
    }
    let mean = rates.iter().sum::<f64>() / rates.len() as f64;
    let without = rates.iter().filter(|mbits| **mbits < 0.1).count();
    println!("drifting delay: {rates:.2?}, mean {mean:.2} Mbit/s, {without} without video");
    assert!(mean > 4.0 && without <= 2, "{rates:?}");
}

/// Everything arrives at once after a pause, so there is room for the old rate.
#[test]
fn pauses_of_a_radio_do_not_stop_the_video() {
    let shape = Shape::new(20.0, 50).loss(Loss::Random(0.05));
    let mut world = World::call(1, shape.pause(SECOND, 0, 350 * MS), Direct);
    world.run(30 * SECOND);
    let video = world.video(10 * SECOND, 30 * SECOND);
    println!("pauses up to 350 ms, 5% loss: {video:.2?}");
    assert!(video.mbits > 5.0, "{video:?}");
}

#[test]
fn calls_share_a_link() {
    for count in [2, 3] {
        let shape = Shape::new(6.0, 60);
        let mut world = World::new(1, shape, shape);
        for _ in 0..count {
            world.add_call(1, Config::new(1), Direct, [0.0, 0.0]);
        }
        world.run(31 * SECOND);
        let (from, to) = (10 * SECOND, 30 * SECOND);
        let mut rates = Vec::new();
        for (flow, [a, b]) in world.calls.iter().enumerate() {
            let audio = AudioReport::new(a, b, from, to);
            let video = VideoReport::new(b, from, to);
            assert!(audio.delivered >= SPEECH_DELIVERED, "{audio:?}");
            assert!(video.longest_gap < 1000.0, "{video:?}");
            rates.push(world.links[0].throughput(flow, from, to) / 1e6);
        }
        println!("{count} calls on 6 Mbit/s: {rates:.2?}");
        let total: f64 = rates.iter().sum();
        assert!(total > 4.2, "{rates:?}");
        // Nobody starves: at least 40% of an equal share.
        assert!(
            rates.iter().all(|r| *r > 6.0 / f64::from(count) * 0.4),
            "{rates:?}"
        );
    }
}

#[test]
fn a_download_does_not_silence_the_call() {
    for queue in [50, 200] {
        let shape = Shape::new(10.0, 60).queue(queue * MS);
        let mut world = World::call(1, shape, Direct);
        world.run(8 * SECOND);
        world.start_download();
        world.run(28 * SECOND);
        let (from, to) = (15 * SECOND, 35 * SECOND);
        let audio = world.audio(from, to);
        let video = world.video(from, to);
        println!(
            "TCP, {queue} ms queue: call {:.2}, download {:.2} Mbit/s\n  {audio:.3?}\n  {video:.2?}",
            world.links[0].throughput(0, from, to) / 1e6,
            world.tcp_throughput(from, to) / 1e6,
        );
        assert!(audio.delivered >= SPEECH_DELIVERED, "{audio:?}");
        // Behind a long queue TCP takes most of the link, but not all of it.
        assert!(video.mbits > 0.1, "{video:?}");
    }
}

#[test]
fn clocks_that_differ_keep_sound_and_picture_together() {
    // Real devices differ by up to about 100 ppm. Video in both directions.
    let shape = Shape::new(6.0, 80).jitter(20 * MS).loss(Loss::Random(0.01));
    let mut world = World::new(5, shape, shape);
    world.add_call(5, Config::new(1), Direct, [150.0, -150.0]);
    world.run(91 * SECOND);
    let [a, b] = &world.calls[0];
    for (from, to) in [(a, b), (b, a)] {
        let audio = AudioReport::new(from, to, 60 * SECOND, 90 * SECOND);
        let video = VideoReport::new(to, 60 * SECOND, 90 * SECOND);
        println!("300 ppm apart: {audio:.3?}\n  {video:.2?}");
        assert!(audio.delivered >= SPEECH_DELIVERED, "{audio:?}");
        assert!(audio.delay_p95 < 200.0, "{audio:?}");
        // Limits of perception according to ITU-R BT.1359.
        let (least, most) = video.behind_sound;
        assert!(least > -45.0 && most < 125.0, "{video:?}");
    }
}

#[test]
fn a_player_without_speed_control_works_too() {
    let shape = Shape::new(6.0, 80).jitter(40 * MS);
    let mut world = World::new(6, shape, shape);
    world.add_call(6, Config::new(1), Direct, [100.0, -100.0]);
    world.calls[0][1].stretches = false;
    world.run(61 * SECOND);
    let audio = world.audio(10 * SECOND, 60 * SECOND);
    println!("no speed control: {audio:.3?}");
    assert!(audio.delivered >= SPEECH_DELIVERED, "{audio:?}");
    assert!(audio.delay_p95 < 250.0, "{audio:?}");
}

#[test]
fn reordering_and_duplicates_do_no_harm() {
    let mut shape = Shape::new(10.0, 60).loss(Loss::Random(0.01));
    shape.duplicates = 0.05;
    shape.reordered = 0.05;
    let mut world = World::call(1, shape, Direct);
    world.run(31 * SECOND);
    let audio = world.audio(10 * SECOND, 30 * SECOND);
    let video = world.video(10 * SECOND, 30 * SECOND);
    println!("5% reordered, 5% duplicated: {audio:.3?}\n  {video:.2?}");
    assert!(audio.delivered >= SPEECH_DELIVERED, "{audio:?}");
    assert_eq!(video.freezes, 0, "{video:?}");
    assert!(video.mbits > 4.0, "{video:?}");
}
