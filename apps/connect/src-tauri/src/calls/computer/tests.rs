//! Calls between two computers in one process: made-up pictures and sound, but the real
//! codecs of this computer and a real connection. No device is opened.
//!
//! Where the computer has no codec for video, these tests check the sound only and say
//! so.

use std::{
    net::Ipv4Addr,
    sync::atomic::{AtomicU32, Ordering},
    time::{Duration, Instant},
};

use connect_call::media::{Config, VideoStep};
use connect_core::identity::{DeviceRecord, ProfileKey};
use connect_net::{Connection, DeviceKey, Endpoint, Relays};
use connect_windows::{
    CodecError, Decoder, Encoder, Graphics, Image, Settings, picture::number_of,
};
use tokio::{sync::OnceCell, time::sleep};

use super::{
    hardware::Display,
    made_up::{MadeUp, lock as state},
    *,
};

const LIMIT: Duration = Duration::from_secs(20);

/// What somebody saw.
#[derive(Debug, Clone, Copy)]
struct Seen {
    number: u32,
    at: Instant,
    size: (u32, u32),
    /// Whether the own picture was there as well.
    own: bool,
}

type Eyes = Arc<Mutex<Vec<Seen>>>;

struct Watcher(Eyes);

impl Display for Watcher {
    fn show(&mut self, peer: Option<&Image>, own: Option<&Image>) -> Result<(), CodecError> {
        if let Some(peer) = peer {
            let picture = peer.to_picture()?;
            let seen = Seen {
                number: number_of(&picture).expect("the number of the test picture"),
                at: Instant::now(),
                size: peer.size(),
                own: own.is_some(),
            };
            lock(&self.0).push(seen);
        }
        Ok(())
    }
}

/// One side of a call.
struct Side {
    hardware: Arc<MadeUp>,
    eyes: Eyes,
    engine: Engine,
    call: Arc<Call>,
    camera_failures: Arc<AtomicU32>,
}

impl Side {
    fn new(connection: &Connection, codec: Option<Codec>, best: VideoStep) -> Self {
        let config = Config {
            best_video: best,
            ..Config::new(1)
        };
        let call = Arc::new(Call::start(connection.clone(), config).unwrap());
        let eyes = Eyes::default();
        let display = eyes.clone();
        let watcher =
            move |_: Option<&Graphics>| -> Box<dyn Display> { Box::new(Watcher(display.clone())) };
        let hardware = Arc::new(MadeUp::new(
            best.height() as usize,
            best.frame_rate(),
            watcher,
        ));
        let camera_failures = Arc::new(AtomicU32::new(0));
        let failed = camera_failures.clone();
        let plan = Plan {
            codec,
            lines: best.height(),
            per_second: best.frame_rate(),
            muted: false,
            camera: true,
            choice: Choice::default(),
            camera_failed: Box::new(move || {
                failed.fetch_add(1, Ordering::Relaxed);
            }),
        };
        Self {
            engine: Engine::start(call.clone(), hardware.clone(), plan),
            hardware,
            eyes,
            call,
            camera_failures,
        }
    }

    fn in_use(&self) -> Vec<Kind> {
        let mut in_use = state(&self.hardware.state).in_use.clone();
        in_use.sort_by_key(|kind| *kind as u8);
        in_use
    }

    fn heard(&self) -> usize {
        state(&self.hardware.state).heard.len()
    }

    fn seen(&self) -> usize {
        lock(&self.eyes).len()
    }
}

struct Two {
    a: Side,
    b: Side,
    _endpoints: [Endpoint; 2],
    connections: [Connection; 2],
}

async fn endpoint() -> Endpoint {
    let key = DeviceKey::generate();
    let record = DeviceRecord::issue(&ProfileKey::generate().unwrap(), key.node_id(), 1, 0);
    let mut config = connect_net::Config::new(Relays::None);
    config.bind = vec![(Ipv4Addr::LOCALHOST, 0).into()];
    Endpoint::bind(key, &record, config).await.unwrap()
}

impl Two {
    async fn new(codec: Option<Codec>, best: VideoStep) -> Self {
        let (one, other) = (endpoint().await, endpoint().await);
        let address = other.address();
        let (a, b) = tokio::join!(one.connect(&address), async {
            other.accept().await.unwrap().accept().await
        });
        let connections = [a.unwrap(), b.unwrap()];
        Self {
            a: Side::new(&connections[0], codec, best),
            b: Side::new(&connections[1], codec, best),
            _endpoints: [one, other],
            connections,
        }
    }
}

async fn until(what: &str, mut is_so: impl FnMut() -> bool) {
    let start = Instant::now();
    while !is_so() {
        assert!(start.elapsed() < LIMIT, "waited too long for {what}");
        sleep(Duration::from_millis(20)).await;
    }
}

/// The formats that this computer has, asked for once.
async fn formats() -> &'static [Codec] {
    static FORMATS: OnceCell<Vec<Codec>> = OnceCell::const_new();
    let find = async || {
        let has = |codec: &Codec| {
            let settings = Settings {
                codec: *codec,
                width: 640,
                height: 360,
                frame_rate: 30,
                bitrate: 500_000,
                max_keyframe_len: 50_000,
            };
            let has = Encoder::new(settings).is_ok() && Decoder::new(*codec, None).is_ok();
            if !has {
                println!("SKIPPED: this computer has no {codec:?}");
            }
            has
        };
        [Codec::H265, Codec::H264].into_iter().filter(has).collect()
    };
    FORMATS.get_or_init(find).await
}

/// The tests share the chip and the clock, so one runs after the other.
static ONE_AT_A_TIME: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[tokio::test(flavor = "multi_thread")]
async fn both_see_and_hear_each_other() {
    let _alone = ONE_AT_A_TIME.lock().await;
    for codec in formats().await {
        let two = Two::new(Some(*codec), VideoStep::P360F30).await;
        for side in [&two.a, &two.b] {
            until("pictures", || side.seen() > 60).await;
            until("the tone", || side.heard() > 50).await;
        }
        for (side, other) in [(&two.a, &two.b), (&two.b, &two.a)] {
            assert_eq!(side.engine.problems(), Problems::default());
            let seen = lock(&side.eyes).clone();
            let taken = state(&other.hardware.state).taken.len();
            for pair in seen.windows(2) {
                assert!(pair[0].number <= pair[1].number, "pictures out of order");
            }
            let last = seen.last().unwrap();
            assert!(last.own && (last.number as usize) < taken);
            assert_eq!(last.size, (640, 360));
            assert_eq!(
                side.in_use(),
                [Kind::Camera, Kind::Microphone, Kind::Speaker]
            );
        }

        // One hangs up. Nothing stays open on either side.
        let Two {
            a, b, connections, ..
        } = two;
        a.call.hang_up().await;
        until("the end", || a.in_use().is_empty()).await;
        connections[0].close();
        until("the end on the other side", || b.in_use().is_empty()).await;
        assert!(b.call.end_reason().is_some());
        a.engine.finish();
        b.engine.finish();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_without_a_common_codec_has_sound() {
    let _alone = ONE_AT_A_TIME.lock().await;
    let two = Two::new(None, VideoStep::P360F30).await;
    until("the tone", || two.a.heard() > 20 && two.b.heard() > 20).await;
    // The camera stays off although the user wanted it.
    assert_eq!(two.a.in_use(), [Kind::Microphone, Kind::Speaker]);
    two.a.engine.set_camera(true);
    sleep(Duration::from_millis(200)).await;
    assert!(
        !state(&two.a.hardware.state)
            .opened
            .iter()
            .any(|one| one.0 == Kind::Camera)
    );

    two.a.engine.set_muted(true);
    sleep(Duration::from_millis(700)).await;
    let (before, start) = (two.b.heard(), Instant::now());
    sleep(Duration::from_millis(1_200)).await;
    assert_eq!(two.b.heard(), before, "sound of a muted person");
    two.a.engine.set_muted(false);
    until("sound again", || two.b.heard() > before).await;
    println!("sound came back {:?} after the test began", start.elapsed());

    // Dropping the engine alone releases everything as well.
    drop(two.a.engine);
    let hardware = &two.a.hardware;
    until("the release", || state(&hardware.state).in_use.is_empty()).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_camera_is_really_off_when_it_is_off() {
    let _alone = ONE_AT_A_TIME.lock().await;
    let Some(codec) = formats().await.first() else {
        return;
    };
    let two = Two::new(Some(*codec), VideoStep::P360F30).await;
    until("pictures", || two.b.seen() > 10).await;
    let camera_is_on = |side: &Side| side.in_use().contains(&Kind::Camera);
    two.a.engine.set_camera(false);
    two.a.call.set_video_enabled(false);
    until("the light to go out", || !camera_is_on(&two.a)).await;
    // She still sees him.
    let seen = two.a.seen();
    until("his pictures", || two.a.seen() > seen + 10).await;
    assert!(!lock(&two.a.eyes).last().unwrap().own);

    let before = two.b.seen();
    two.a.engine.set_camera(true);
    two.a.call.set_video_enabled(true);
    until("her pictures again", || two.b.seen() > before + 10).await;
    assert!(camera_is_on(&two.a));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_may_fail_or_change_during_the_call() {
    let _alone = ONE_AT_A_TIME.lock().await;
    let codec = formats().await.first().copied();
    let two = Two::new(codec, VideoStep::P360F30).await;
    until("the tone", || two.a.heard() > 10 && two.b.heard() > 10).await;

    // Everything is unplugged at once.
    let broken = [
        (Kind::Camera, DeviceError::Busy),
        (Kind::Microphone, DeviceError::Missing),
        (Kind::Speaker, DeviceError::Denied),
    ];
    let used = two.a.in_use();
    state(&two.a.hardware.state).broken = broken.to_vec();
    until("the release", || two.a.in_use().is_empty()).await;
    let problems = two.a.engine.problems();
    assert_eq!(problems.microphone, Some(DeviceError::Missing));
    assert_eq!(problems.speaker, Some(DeviceError::Denied));
    if codec.is_some() {
        assert_eq!(problems.camera, Some(DeviceError::Busy));
        assert_eq!(two.a.camera_failures.load(Ordering::Relaxed), 1);
    }
    assert_eq!(two.a.call.end_reason(), None);

    // Sound comes back by itself. The camera waits for the user.
    state(&two.a.hardware.state).broken.clear();
    let heard = (two.a.heard(), two.b.heard());
    until("sound again", || {
        two.a.heard() > heard.0 && two.b.heard() > heard.1
    })
    .await;
    assert_eq!(two.a.in_use(), [Kind::Microphone, Kind::Speaker]);
    two.a.engine.set_camera(true);
    until("the camera", || two.a.in_use() == used).await;
    assert_eq!(two.a.engine.problems(), Problems::default());

    // The user takes the headset.
    let choice = Choice {
        camera: None,
        microphone: Some("Microphone 2".into()),
        speaker: Some("Speaker 2".into()),
    };
    two.a.engine.choose(choice.clone());
    until("the headset", || {
        let state = state(&two.a.hardware.state);
        [Kind::Microphone, Kind::Speaker].iter().all(|kind| {
            let wanted = (*kind, choice.get(*kind).cloned());
            state.opened.contains(&wanted)
        })
    })
    .await;
    until("all devices", || two.a.in_use() == used).await;
}

#[test]
fn the_choice_of_devices_can_be_stored() {
    let choice = Choice {
        camera: Some(r"\\?\usb#vid_1".into()),
        microphone: None,
        speaker: Some("{0.0.0}".into()),
    };
    assert_eq!(read_choice(&write_choice(&choice)), choice);
    assert_eq!(read_choice(&[]), Choice::default());
    assert_eq!(read_choice(&[0xff, b'\n']), Choice::default());
}

/// For `docs/measurements.md`: a call with the best picture, for as long as it takes to
/// get there and 20 s more.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "a measurement"]
async fn measure() {
    let _alone = ONE_AT_A_TIME.lock().await;
    let runs = formats()
        .await
        .iter()
        .flat_map(|codec| [(codec, true), (codec, false)]);
    for (codec, both) in runs {
        let two = Two::new(Some(*codec), VideoStep::P1080F60).await;
        // In a real call a chip encodes only one picture.
        two.b.engine.set_camera(both);
        two.b.call.set_video_enabled(both);
        let start = Instant::now();
        let is_best = || {
            let seen = lock(&two.b.eyes);
            seen.last().is_some_and(|seen| seen.size.1 == 1080)
        };
        until("the best picture", is_best).await;
        let first = lock(&two.b.eyes).first().unwrap().at - start;
        let best = start.elapsed();
        sleep(Duration::from_secs(5)).await;
        let from = Instant::now();
        sleep(Duration::from_secs(20)).await;
        let taken = state(&two.a.hardware.state).taken.clone();
        let seen = lock(&two.b.eyes).clone();
        let seen: Vec<_> = seen.iter().filter(|seen| seen.at >= from).collect();
        let mut numbers: Vec<_> = seen.iter().map(|seen| seen.number).collect();
        numbers.dedup();
        let mut delays = Vec::new();
        let mut last = None;
        for seen in &seen {
            if last != Some(seen.number) {
                delays.push(seen.at - taken[seen.number as usize]);
            }
            last = Some(seen.number);
        }
        delays.sort();
        let at = |share: usize| delays[(delays.len() - 1) * share / 100];
        println!(
            "{codec:?}, video from both {both}: first picture after {first:?}, 1080 lines after {best:?}, {:.1} different \
             pictures/s of {:?}, camera to decoded picture p50 {:?} p95 {:?}; {:?}",
            f64::from(u32::try_from(numbers.len()).unwrap()) / 20.0,
            seen.last().unwrap().size,
            at(50),
            at(95),
            two.a.call.stats(),
        );
    }
}
