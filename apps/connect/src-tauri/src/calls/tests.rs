//! A call between two screens over a real connection on this computer.

use std::{net::Ipv4Addr, time::Duration};

use connect_call::media::Config;
use connect_core::identity::{DeviceRecord, ProfileKey};
use connect_net::{Connection, DeviceKey, Endpoint, Relays};

use super::{probe::Way, sound::FRAME, *};

const LIMIT: Duration = Duration::from_secs(20);
const BLOCK: Duration = Duration::from_millis(20);

async fn endpoint() -> Endpoint {
    let key = DeviceKey::generate();
    let record = DeviceRecord::issue(&ProfileKey::generate().unwrap(), key.node_id(), 1, 0);
    let mut config = connect_net::Config::new(Relays::None);
    config.bind = vec![(Ipv4Addr::LOCALHOST, 0).into()];
    Endpoint::bind(key, &record, config).await.unwrap()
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

#[tokio::test(flavor = "multi_thread")]
async fn there_is_one_call_and_its_end_is_final() {
    let reserve = |stage| CallScreen::reserve(Handle::current(), stage);
    let mut screen = reserve(Stage::Incoming).unwrap();
    assert_eq!(reserve(Stage::Calling).err(), Some(Busy));
    let slot = find(screen.id).unwrap();
    assert!(find(screen.id + 1).is_none());

    assert_eq!(news(&slot).await, ScreenEvent::Stage(Stage::Incoming));
    slot.act(Action::Answer);
    assert_eq!(screen.next_action().await, Action::Answer);
    // Before there is any media, sound is neither sent nor heard.
    slot.send_sound(Some(&mut [1; FRAME]), Duration::ZERO);
    let mut samples = [1; FRAME];
    slot.play_sound(&mut samples);
    assert_eq!(samples, [0; FRAME]);

    slot.act(Action::HangUp);
    let over = Stage::Ended(Ending::HungUp);
    assert_eq!(news(&slot).await, ScreenEvent::Stage(over));
    screen.set_stage(Stage::Active);
    screen.set_stage(Stage::Ended(Ending::Lost));
    assert_eq!(*slot.stage.borrow(), over);
    assert_eq!(screen.next_action().await, Action::HangUp);

    // The next one takes the place, and dropping it ends it.
    let next = reserve(Stage::Calling).unwrap();
    assert!(find(screen.id).is_none());
    let slot = find(next.id).unwrap();
    drop(next);
    assert!(slot.is_over());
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
            let (slot, _) = Slot::new(Handle::current(), Stage::Calling);
            slot.media.send_replace(Some(Media {
                call: call(connection),
                codec: VideoCodec::H265,
            }));
            slot.set_stage(Stage::Active);
            slot
        });
        Self { slots, endpoints }
    }

    async fn close(self) {
        for slot in &self.slots {
            slot.set_stage(Stage::Ended(Ending::HungUp));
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
    assert_eq!(news(one).await, ScreenEvent::Stage(Stage::Active));
    assert_eq!(news(one).await, ScreenEvent::Connected(VideoCodec::H265));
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
    assert_eq!(news(other).await, ScreenEvent::Stage(Stage::Active));
    assert!(other.stats().received_bitrate > 0.0);
    talk.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_picture_that_does_not_fit_is_dropped() {
    let (slot, _actions) = Slot::new(Handle::current(), Stage::Active);
    *lock(&slot.waiting) = Some(VideoFrame {
        data: vec![1; 10],
        keyframe: false,
    });
    assert_eq!(slot.take_picture(&mut [0; 9]), None);
    assert!(slot.next_picture().await.is_none());
}
