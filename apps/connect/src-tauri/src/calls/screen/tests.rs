//! A call between two screens over a real connection on this computer.

use std::{net::Ipv4Addr, time::Duration};

use connect_call::media::Config;
use connect_core::identity::{DeviceRecord, ProfileKey};
use connect_net::{Connection, DeviceKey, Endpoint, Relays};

use super::{super::sound::FRAME, probe::Way, *};

const LIMIT: Duration = Duration::from_secs(20);
const BLOCK: Duration = Duration::from_millis(20);

async fn endpoint() -> Endpoint {
    let key = DeviceKey::generate();
    let profile = ProfileKey::generate().unwrap();
    let record = DeviceRecord::issue(&profile, key.node_id(), 1, 0);
    let mut config = connect_net::Config::new(Relays::None);
    config.bind = vec![(Ipv4Addr::LOCALHOST, 0).into()];
    Endpoint::bind(key, &profile, &record, config)
        .await
        .unwrap()
}

async fn connections() -> ([Endpoint; 2], [Connection; 2]) {
    let (one, other) = (endpoint().await, endpoint().await);
    let address = other.address();
    let (a, b) = tokio::join!(one.connect(&address), async {
        other.accept().await.unwrap().accept().await
    });
    ([one, other], [a.unwrap(), b.unwrap()])
}

fn call(connection: &Connection) -> Arc<Call> {
    Arc::new(Call::start(connection.clone(), Config::new(1)).unwrap())
}

/// The next event that is not about the encoder or nothing.
async fn news(slot: &Slot) -> ScreenEvent {
    let next = async {
        loop {
            match slot.next_event().await {
                ScreenEvent::Nothing | ScreenEvent::Encoder(_) | ScreenEvent::Keyframe => {}
                event => return event,
            }
        }
    };
    timeout(LIMIT, next).await.expect("an event")
}

fn view(phase: CallPhase) -> View {
    View {
        recording: connect_messenger::CallRecording::default(),
        phase,
        peer: CallSources {
            muted: false,
            camera: true,
        },
        interrupted: false,
        can_video: true,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_end_of_a_call_is_final() {
    let incoming = view(CallPhase::Incoming);
    let (screen, mut actions) = CallScreen::new(Handle::current(), incoming);
    let slot = find(screen.id).unwrap();
    assert!(find(i64::MAX).is_none());

    assert_eq!(news(&slot).await, ScreenEvent::View(incoming));
    let answer = Action::Answer { video: true };
    slot.act(answer);
    assert_eq!(actions.next().await, Some(answer));
    // Before there is any media, sound is neither sent nor heard.
    slot.send_sound(Some(&mut [1; FRAME]), Duration::ZERO);
    let mut samples = [1; FRAME];
    slot.play_sound(&mut samples);
    assert_eq!(samples, [0; FRAME]);

    slot.act(Action::HangUp);
    let over = view(CallPhase::Ended(CallEnd::HungUp));
    assert_eq!(news(&slot).await, ScreenEvent::View(over));
    screen.set_view(view(CallPhase::Active));
    screen.set_view(view(CallPhase::Ended(CallEnd::ConnectionLost)));
    assert_eq!(*slot.view.borrow(), over);
    // What was pressed before the end still counts.
    assert_eq!(actions.next().await, Some(Action::HangUp));
    assert_eq!(actions.next().await, None);

    // Whoever loses interest ends the call. The screen can still read why.
    let (other, mut actions) = CallScreen::new(Handle::current(), incoming);
    let (id, slot) = (other.id, find(other.id).unwrap());
    drop(other);
    assert!(slot.is_over() && find(id).is_some());
    assert_eq!(actions.next().await, None);
}

#[tokio::test(flavor = "multi_thread")]
async fn other_media_take_the_place_of_the_first() {
    let (endpoints, [a, b]) = connections().await;
    let (screen, _actions) = CallScreen::new(Handle::current(), view(CallPhase::Active));
    let slot = find(screen.id).unwrap();
    let first = call(&a);
    screen.connect(first.clone(), None);
    first.hang_up().await;
    let config = Config::new(2);
    let [here, there] = [&a, &b].map(|conn| Call::start(conn.clone(), config).unwrap());
    screen.connect(Arc::new(here), Some(VideoCodec::H264));
    let connected =
        async { while news(&slot).await != ScreenEvent::Connected(Some(VideoCodec::H264)) {} };
    timeout(LIMIT, connected).await.expect("the second media");
    there
        .send_video(Instant::now(), true, &[0, 0, 1, 0x67, 1, 2])
        .unwrap();
    let arrives = async { while slot.next_picture().await.is_none() {} };
    timeout(LIMIT, arrives).await.expect("a picture");
    drop(screen);
    for endpoint in &endpoints {
        endpoint.close().await;
    }
}

/// Two screens that talk, without going through the reservation.
struct Talk {
    slots: [Arc<Slot>; 2],
    endpoints: [Endpoint; 2],
}

impl Talk {
    async fn new() -> Self {
        let (endpoints, connections) = connections().await;
        let slots = connections.each_ref().map(|connection| {
            let (slot, _) = Slot::new(Handle::current(), view(CallPhase::Calling));
            slot.media.send_replace(Some(Media {
                call: call(connection),
                codec: Some(VideoCodec::H265),
            }));
            slot.set_view(view(CallPhase::Active));
            slot
        });
        Self { slots, endpoints }
    }

    async fn close(self) {
        for slot in &self.slots {
            slot.set_end(CallEnd::HungUp);
        }
        for endpoint in &self.endpoints {
            endpoint.close().await;
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn sound_goes_there_and_a_muted_phone_is_silent() {
    let talk = Talk::new().await;
    let [one, other] = &talk.slots;
    lock(&one.probe).start(Way::Network);
    lock(&other.probe).start(Way::Network);
    let mut clock = tokio::time::interval(BLOCK);
    let mut samples = [0; FRAME];
    let heard = async {
        loop {
            clock.tick().await;
            for slot in [one, other] {
                slot.send_sound(Some(&mut [0; FRAME]), Duration::ZERO);
                slot.play_sound(&mut samples);
            }
            // Each one hears the clicks of the other, not its own, but both
            // click at the same time.
            if lock(&other.probe).peaks.len() >= 2 {
                break;
            }
        }
    };
    timeout(LIMIT, heard).await.expect("a click");

    let is_quiet = async {
        let mut quiet = 0;
        // Until everything that was on its way has been heard.
        while quiet < 25 {
            clock.tick().await;
            one.send_sound(None, Duration::ZERO);
            other.play_sound(&mut samples);
            quiet = if samples == [0; FRAME] { quiet + 1 } else { 0 };
        }
    };
    timeout(LIMIT, is_quiet).await.expect("silence");
    talk.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn pictures_go_there_and_events_come_back() {
    let talk = Talk::new().await;
    let [one, other] = &talk.slots;
    let active = ScreenEvent::View(view(CallPhase::Active));
    assert_eq!(news(one).await, active);
    assert_eq!(
        news(one).await,
        ScreenEvent::Connected(Some(VideoCodec::H265))
    );
    let target = async {
        loop {
            if let ScreenEvent::Encoder(target) = one.next_event().await {
                return target;
            }
        }
    };
    assert!(timeout(LIMIT, target).await.unwrap().is_some());

    let mut frame = vec![0, 0, 0, 1, 0x40, 1, 0x0c, 1];
    frame.resize(5000, 3);
    one.send_picture(Duration::ZERO, true, &frame);
    let arrives = async {
        loop {
            if let Some(next) = other.next_picture().await {
                return next;
            }
        }
    };
    let next = timeout(LIMIT, arrives).await.expect("a picture");
    let expected = NextPicture {
        len: frame.len(),
        keyframe: true,
        codec: Some(VideoCodec::H265),
        age: None,
    };
    assert_eq!(next, expected);
    // It is the same one until it is taken.
    assert_eq!(other.next_picture().await, Some(expected));
    let mut buffer = vec![0; 6000];
    assert_eq!(other.take_picture(&mut buffer), Some(frame.len()));
    assert_eq!(buffer[..frame.len()], frame);
    assert_eq!(other.take_picture(&mut buffer), None);

    // The one who receives knows what itself has sent, for measurements.
    assert!(lock(&one.probe).picture_came_back(&frame).is_some());
    assert_eq!(news(other).await, active);
    assert!(other.stats().received_bitrate > 0.0);
    talk.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_picture_that_does_not_fit_is_dropped() {
    let (slot, _actions) = Slot::new(Handle::current(), view(CallPhase::Active));
    *lock(&slot.waiting) = Some(VideoFrame {
        data: vec![1; 10],
        keyframe: false,
    });
    assert_eq!(slot.take_picture(&mut [0; 9]), None);
    assert!(slot.next_picture().await.is_none());
}
