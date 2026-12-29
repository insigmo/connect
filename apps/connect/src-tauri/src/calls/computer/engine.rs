//! Serves the media of one call: from the devices to the network and back.
//!
//! Four threads, each of which owns what it opens: the camera with the encoder, the
//! decoder with the display, the microphone, and the loudspeaker. They look at the same
//! [`Shared`] state and end by themselves with the call, so no device outlives it.

use std::{
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use connect_messenger::call::{
    Call,
    media::{Event, PushError, VideoTarget},
};
use connect_windows::{
    Codec, CodecError, Decoder, DeviceError, Encoder, Graphics, Image, Settings, camera::Shot,
    picture::Picture, set_low_latency_thread,
};
use tokio::{runtime::Handle, sync::Notify};

use super::{
    echo::Echo,
    hardware::{Display, Hardware, Kind, SAMPLES},
};
use crate::calls::sound::{SoundDecoder, SoundEncoder};

/// Every thread looks at least this often whether it should end.
const PATIENCE: Duration = Duration::from_millis(50);
/// Pause before a device that does not work is tried again.
const RETRY: Duration = Duration::from_secs(2);
const SOUND: Duration = Duration::from_millis(20);
/// The own picture alone does not have to be drawn more often.
const OWN_PAUSE: Duration = Duration::from_millis(30);
/// A camera that gives a picture so quickly had it ready.
const AT_ONCE: Duration = Duration::from_millis(1);
/// Then a picture of this age is left out.
const OLD: Duration = Duration::from_millis(100);
/// So many encoders in a row may fail before video is given up.
const MOST_FAILURES: u32 = 5;

/// The devices that the user has chosen, by their ids.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Choice {
    pub(super) camera: Option<String>,
    pub(super) microphone: Option<String>,
    pub(super) speaker: Option<String>,
}

impl Choice {
    pub(super) fn get(&self, kind: Kind) -> Option<&String> {
        match kind {
            Kind::Camera => self.camera.as_ref(),
            Kind::Microphone => self.microphone.as_ref(),
            Kind::Speaker => self.speaker.as_ref(),
        }
    }

    pub(super) fn set(&mut self, kind: Kind, id: Option<String>) {
        *match kind {
            Kind::Camera => &mut self.camera,
            Kind::Microphone => &mut self.microphone,
            Kind::Speaker => &mut self.speaker,
        } = id;
    }
}

/// What does not work, by device.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Problems {
    pub(super) camera: Option<DeviceError>,
    pub(super) microphone: Option<DeviceError>,
    pub(super) speaker: Option<DeviceError>,
}

/// How to serve a call.
pub(super) struct Plan {
    /// Nothing if there is only sound.
    pub(super) codec: Option<Codec>,
    /// The best picture of the call.
    pub(super) lines: u32,
    pub(super) per_second: u32,
    pub(super) muted: bool,
    pub(super) camera: bool,
    pub(super) choice: Choice,
    /// The camera cannot be used. It stays off until somebody turns it on again.
    pub(super) camera_failed: Box<dyn Fn() + Send + Sync>,
}

struct Shared {
    call: Arc<Call>,
    hardware: Arc<dyn Hardware>,
    codec: Option<Codec>,
    best: (u32, u32),
    camera_failed: Box<dyn Fn() + Send + Sync>,

    stopped: AtomicBool,
    muted: AtomicBool,
    camera: AtomicBool,
    choice: Mutex<Choice>,
    problems: Mutex<Problems>,

    /// What the call asks of the encoders.
    target: Mutex<Option<VideoTarget>>,
    keyframe: AtomicBool,
    sound_bitrate: AtomicU32,
    peer_video: AtomicBool,

    own: Mutex<Option<Arc<Picture>>>,
    own_changed: Notify,
    echo: Mutex<Echo>,
    /// How long sound takes to the loudspeaker, in milliseconds.
    output_delay: AtomicU32,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Shared {
    fn is_over(&self) -> bool {
        self.stopped.load(Ordering::Relaxed) || self.call.end_reason().is_some()
    }

    fn chosen(&self, kind: Kind) -> Option<String> {
        lock(&self.choice).get(kind).cloned()
    }

    fn report(&self, kind: Kind, problem: Option<DeviceError>) {
        let mut problems = lock(&self.problems);
        let place = match kind {
            Kind::Camera => &mut problems.camera,
            Kind::Microphone => &mut problems.microphone,
            Kind::Speaker => &mut problems.speaker,
        };
        // Another default device is no problem. It is opened at once.
        *place = problem.filter(|problem| *problem != DeviceError::Changed);
    }

    fn set_own(&self, picture: Option<Arc<Picture>>) {
        *lock(&self.own) = picture;
        self.own_changed.notify_one();
    }

    fn needs_camera(&self) -> bool {
        self.camera.load(Ordering::Relaxed) && !self.is_over()
    }

    /// Turns the camera off, because it does not work.
    fn give_up_camera(&self, problem: DeviceError) {
        self.report(Kind::Camera, Some(problem));
        self.camera.store(false, Ordering::Relaxed);
        self.set_own(None);
        (self.camera_failed)();
    }
}

/// The devices of one call. Dropping it releases them.
pub(super) struct Engine {
    shared: Arc<Shared>,
    threads: Vec<JoinHandle<()>>,
}

impl Engine {
    /// Opens the devices and lets the media flow. Only inside of a Tokio runtime.
    pub(super) fn start(call: Arc<Call>, hardware: Arc<dyn Hardware>, plan: Plan) -> Self {
        let shared = Arc::new(Shared {
            call,
            hardware,
            codec: plan.codec,
            best: (plan.lines, plan.per_second),
            camera_failed: plan.camera_failed,
            stopped: AtomicBool::new(false),
            muted: AtomicBool::new(plan.muted),
            camera: AtomicBool::new(plan.camera && plan.codec.is_some()),
            choice: Mutex::new(plan.choice),
            problems: Mutex::default(),
            target: Mutex::default(),
            keyframe: AtomicBool::new(false),
            sound_bitrate: AtomicU32::new(0),
            peer_video: AtomicBool::new(false),
            own: Mutex::default(),
            own_changed: Notify::new(),
            echo: Mutex::new(Echo::new()),
            output_delay: AtomicU32::new(0),
        });
        let runtime = Handle::current();
        runtime.spawn(follow(shared.clone()));
        let mut threads = Vec::new();
        let mut begin = |name: &str, work: fn(&Shared, &Handle)| {
            let (shared, runtime) = (shared.clone(), runtime.clone());
            let thread = thread::Builder::new().name(name.into());
            // Without a thread this part of the call is missing, the others go on.
            threads.extend(thread.spawn(move || work(&shared, &runtime)));
        };
        begin("call-microphone", record);
        begin("call-speaker", play);
        if shared.codec.is_some() {
            begin("call-camera", film);
            begin("call-screen", watch);
        }
        Self { shared, threads }
    }

    pub(super) fn set_muted(&self, muted: bool) {
        self.shared.muted.store(muted, Ordering::Relaxed);
    }

    /// Turning it on also tries a camera again that did not work.
    pub(super) fn set_camera(&self, on: bool) {
        let on = on && self.shared.codec.is_some();
        let before = self.shared.camera.swap(on, Ordering::Relaxed);
        if on && !before {
            self.shared.report(Kind::Camera, None);
        }
    }

    pub(super) fn choose(&self, choice: Choice) {
        *lock(&self.shared.choice) = choice;
    }

    pub(super) fn problems(&self) -> Problems {
        *lock(&self.shared.problems)
    }

    fn stop(&self) {
        self.shared.stopped.store(true, Ordering::Relaxed);
        self.shared.own_changed.notify_one();
    }

    /// Waits until every device is released.
    #[cfg(test)]
    pub(super) fn finish(mut self) {
        self.stop();
        for thread in self.threads.drain(..) {
            thread.join().expect("no thread has panicked");
        }
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        // Nobody waits here: a driver may need a moment to let go of a device.
        self.stop();
        self.threads.clear();
    }
}

/// Passes on what the call says.
async fn follow(shared: Arc<Shared>) {
    while let Some(event) = shared.call.next_event().await {
        match event {
            Event::Encoder(target) => {
                *lock(&shared.target) = target.video;
                let bitrate = target.audio_bitrate;
                shared.sound_bitrate.store(bitrate, Ordering::Relaxed);
            }
            Event::KeyframeNeeded => shared.keyframe.store(true, Ordering::Relaxed),
            Event::PeerVideo { on } => {
                shared.peer_video.store(on, Ordering::Relaxed);
                shared.own_changed.notify_one();
            }
            // A kind that this version does not know.
            _ => {}
        }
        if shared.stopped.load(Ordering::Relaxed) {
            break;
        }
    }
}

// The microphone

fn record(shared: &Shared, _: &Handle) {
    set_low_latency_thread(true);
    let mut encoder = SoundEncoder::new();
    let mut bitrate = 0;
    while !shared.is_over() {
        let chosen = shared.chosen(Kind::Microphone);
        let opened = shared.hardware.microphone(chosen.as_deref());
        let problem = match opened {
            Ok(mut microphone) => {
                shared.report(Kind::Microphone, None);
                loop {
                    if shared.is_over() || shared.chosen(Kind::Microphone) != chosen {
                        break DeviceError::Changed;
                    }
                    let mut samples = [0; SAMPLES];
                    let captured = match microphone.read(&mut samples) {
                        Ok(captured) => captured,
                        Err(problem) => break problem,
                    };
                    let output = shared.output_delay.load(Ordering::Relaxed);
                    let output = Duration::from_millis(output.into());
                    // Also while muted, so that it knows the room afterwards.
                    lock(&shared.echo).clean(&mut samples, output + captured.elapsed());
                    let wanted = shared.sound_bitrate.load(Ordering::Relaxed);
                    if let Some(encoder) = &mut encoder
                        && wanted != bitrate
                        && wanted > 0
                    {
                        encoder.set_bitrate(wanted);
                        bitrate = wanted;
                    }
                    let is_muted = shared.muted.load(Ordering::Relaxed);
                    let frame = encoder
                        .as_mut()
                        .filter(|_| !is_muted)
                        .and_then(|encoder| encoder.encode(&samples));
                    // The encoder never makes a frame that is too large.
                    let frame = frame.as_deref().unwrap_or_default();
                    let _ = shared.call.send_audio(captured, frame);
                }
            }
            Err(problem) => problem,
        };
        if problem == DeviceError::Changed {
            continue;
        }
        shared.report(Kind::Microphone, Some(problem));
        // The peer needs the rhythm.
        idle(shared, Kind::Microphone, chosen.as_ref(), || {
            let _ = shared.call.send_audio(Instant::now(), &[]);
        });
    }
}

/// Does something every 20 ms in the place of a device that does not work, until it is
/// time to try it again.
fn idle(shared: &Shared, kind: Kind, chosen: Option<&String>, mut work: impl FnMut()) {
    let start = Instant::now();
    let mut next = start;
    while start.elapsed() < RETRY && !shared.is_over() && shared.chosen(kind).as_ref() == chosen {
        work();
        next += SOUND;
        thread::sleep(next.saturating_duration_since(Instant::now()));
    }
}

// The loudspeaker

fn play(shared: &Shared, _: &Handle) {
    set_low_latency_thread(true);
    let mut decoder = SoundDecoder::new();
    let mut next = |samples: &mut [i16; SAMPLES]| {
        let playout = shared.call.play_audio();
        match &mut decoder {
            Some(decoder) => decoder.play(&playout, samples),
            None => samples.fill(0),
        }
    };
    while !shared.is_over() {
        let chosen = shared.chosen(Kind::Speaker);
        let opened = shared.hardware.speaker(chosen.as_deref());
        let problem = match opened {
            Ok(mut speaker) => {
                shared.report(Kind::Speaker, None);
                let mut frames = 0_u32;
                loop {
                    if shared.is_over() || shared.chosen(Kind::Speaker) != chosen {
                        break DeviceError::Changed;
                    }
                    if let Err(problem) = speaker.wait() {
                        break problem;
                    }
                    let mut samples = [0; SAMPLES];
                    next(&mut samples);
                    lock(&shared.echo).played(&samples);
                    let delay = match speaker.play(&samples) {
                        Ok(delay) => delay,
                        Err(problem) => break problem,
                    };
                    let millis = u32::try_from(delay.as_millis()).unwrap_or(u32::MAX);
                    shared.output_delay.store(millis, Ordering::Relaxed);
                    if frames.is_multiple_of(50) {
                        shared.call.set_audio_output_delay(delay);
                    }
                    frames = frames.wrapping_add(1);
                }
            }
            Err(problem) => problem,
        };
        if problem == DeviceError::Changed {
            continue;
        }
        shared.report(Kind::Speaker, Some(problem));
        // Sound that nobody hears must not pile up.
        idle(shared, Kind::Speaker, chosen.as_ref(), || {
            let mut samples = [0; SAMPLES];
            next(&mut samples);
        });
    }
}

// The camera

fn film(shared: &Shared, _: &Handle) {
    set_low_latency_thread(false);
    let mut film = Film::default();
    while !shared.is_over() {
        if !shared.needs_camera() {
            film = Film::default();
            thread::sleep(PATIENCE);
            continue;
        }
        let chosen = shared.chosen(Kind::Camera);
        let (lines, per_second) = shared.best;
        let opened = (shared.hardware).camera(chosen.as_deref(), lines, per_second);
        let mut camera = match opened {
            Ok(camera) => camera,
            Err(problem) => {
                shared.give_up_camera(problem);
                continue;
            }
        };
        shared.report(Kind::Camera, None);
        while shared.needs_camera() && shared.chosen(Kind::Camera) == chosen {
            let asked = Instant::now();
            let done = camera.next().and_then(|shot| {
                shared.set_own(Some(shot.picture.clone()));
                // It was waiting already, so the encoder is too slow for this camera. Old
                // pictures would pile up in front of it.
                let is_queued = asked.elapsed() < AT_ONCE;
                if is_queued && shot.captured.elapsed() > OLD {
                    return Ok(());
                }
                film.add(shared, &shot, camera.rate())
            });
            if let Err(problem) = done {
                shared.give_up_camera(problem);
                break;
            }
        }
        // Its light goes out before anything else happens.
        drop(camera);
        shared.set_own(None);
    }
}

/// Turns the pictures of a camera into those that the call asks for.
#[derive(Default)]
struct Film {
    encoder: Option<Encoder>,
    /// When the next picture is due, by the clock of the camera.
    due: Option<Instant>,
    failures: u32,
    /// An encoder has failed in this call. Some do if a keyframe needs more room than
    /// they were given, so the next ones get more.
    needs_room: bool,
}

impl Film {
    /// Encodes and sends a picture, if the call has a use for it.
    fn add(&mut self, shared: &Shared, shot: &Shot, rate: u32) -> Result<(), DeviceError> {
        let target = *lock(&shared.target);
        let (Some(target), Some(codec)) = (target, shared.codec) else {
            // The link is too slow for video.
            self.encoder = None;
            return Ok(());
        };
        let mut settings = settings(codec, &target, &shot.picture, rate);
        if self.needs_room {
            settings.max_keyframe_len = settings.max_keyframe_len.saturating_mul(4);
        }
        if !self.is_due(shot.captured, settings.frame_rate, rate) || !shared.call.video_ready() {
            return Ok(());
        }
        match self.encode(shared, shot, settings) {
            Ok(()) => {
                self.failures = 0;
                Ok(())
            }
            Err(error) => {
                eprintln!("the video encoder failed: {error}");
                self.encoder = None;
                self.needs_room = true;
                self.failures += 1;
                if self.failures < MOST_FAILURES {
                    return Ok(());
                }
                self.failures = 0;
                Err(DeviceError::Failed(match error {
                    CodecError::Failed(error) => error.code().0,
                    _ => 0,
                }))
            }
        }
    }

    fn is_due(&mut self, captured: Instant, per_second: u32, rate: u32) -> bool {
        let pause = Duration::from_secs(1) / per_second.max(1);
        let due = self.due.unwrap_or(captured);
        // Cameras are not exact, so the picture that is closest to the time is the right
        // one.
        let half = Duration::from_secs(1) / rate.max(1) / 2;
        if captured + half <= due {
            return false;
        }
        // After a gap it does not catch up.
        self.due = Some(due.max(captured.checked_sub(pause).unwrap_or(captured)) + pause);
        true
    }

    fn encode(&mut self, shared: &Shared, shot: &Shot, wanted: Settings) -> Result<(), CodecError> {
        let known = self.encoder.take().filter(|encoder| {
            let now = encoder.settings();
            (now.width, now.height, now.frame_rate, now.codec)
                == (wanted.width, wanted.height, wanted.frame_rate, wanted.codec)
        });
        let mut encoder = match known {
            Some(mut encoder) => {
                let now = encoder.settings().bitrate;
                // Where a change needs a new encoder and with it a keyframe, small ones are
                // not worth it.
                let is_ok = now == wanted.bitrate || encoder.set_bitrate(wanted.bitrate);
                if is_ok || now.abs_diff(wanted.bitrate) < now / 5 {
                    encoder
                } else {
                    drop(encoder);
                    Encoder::new(wanted)?
                }
            }
            None => Encoder::new(wanted)?,
        };
        let (width, height) = (wanted.width as usize, wanted.height as usize);
        let keyframe = shared.keyframe.swap(false, Ordering::Relaxed);
        let results = if (shot.picture.width(), shot.picture.height()) == (width, height) {
            encoder.encode(&shot.picture, shot.captured, keyframe)?
        } else {
            let scaled = shot.picture.scaled(width, height);
            encoder.encode(&scaled, shot.captured, keyframe)?
        };
        for picture in results {
            let sent = (shared.call).send_video(picture.captured, picture.keyframe, &picture.data);
            if sent == Err(PushError::KeyframeNeeded) {
                shared.keyframe.store(true, Ordering::Relaxed);
            }
        }
        self.encoder = Some(encoder);
        Ok(())
    }
}

/// What the encoder has to be for a target. A picture is never enlarged.
fn settings(codec: Codec, target: &VideoTarget, picture: &Picture, rate: u32) -> Settings {
    let (width, height) = (picture.width(), picture.height());
    // The shorter side counts, as for a phone that is held upright.
    let shorter = width.min(height);
    let lines = shorter.min(target.step.height() as usize);
    let side = |side: usize| {
        let scaled = (side * lines + shorter / 2) / shorter;
        u32::try_from(scaled.next_multiple_of(2)).unwrap_or(2)
    };
    Settings {
        codec,
        width: side(width),
        height: side(height),
        frame_rate: target.step.frame_rate().min(rate.max(1)),
        bitrate: target.bitrate,
        max_keyframe_len: target.max_keyframe_len,
    }
}

// The screen

fn watch(shared: &Shared, runtime: &Handle) {
    set_low_latency_thread(false);
    let graphics = Graphics::new().ok();
    let mut screen = Screen {
        display: shared.hardware.display(graphics.as_ref()),
        graphics,
        decoder: None,
        peer: None,
        painted: None,
    };
    while !shared.is_over() {
        let next = runtime.block_on(async {
            tokio::select! {
                biased;
                frame = shared.call.next_video() => frame,
                () = shared.own_changed.notified() => None,
                () = tokio::time::sleep(PATIENCE) => None,
            }
        });
        let mut has_news = false;
        let mut next = next;
        // If several are due, only the last one is worth the drawing.
        while let Some(frame) = next {
            screen.decode(shared, &frame.data, frame.keyframe);
            has_news = true;
            next = shared.call.try_video();
        }
        screen.paint(shared, has_news);
    }
    let _ = screen.display.show(None, None);
}

struct Screen {
    display: Box<dyn Display>,
    graphics: Option<Graphics>,
    decoder: Option<Decoder>,
    peer: Option<Image>,
    painted: Option<Instant>,
}

impl Screen {
    fn decode(&mut self, shared: &Shared, data: &[u8], keyframe: bool) {
        // The keyframe says what it is. The other side may prefer another format.
        let codec = crate::calls::picture::codec_of_keyframe(data).filter(|_| keyframe);
        let codec = codec.map(super::codec_of);
        if codec.is_some_and(|codec| self.decoder.as_ref().map(Decoder::codec) != Some(codec)) {
            self.decoder = None;
        }
        let result = match (&mut self.decoder, codec) {
            (Some(decoder), _) => decoder.decode(data),
            (None, Some(codec)) => {
                Decoder::new(codec, self.graphics.as_ref()).and_then(|mut decoder| {
                    let images = decoder.decode(data);
                    self.decoder = Some(decoder);
                    images
                })
            }
            // A keyframe was asked for already, or this one has a format that nobody knows.
            (None, None) => return,
        };
        match result {
            Ok(images) => self.peer = images.into_iter().last().or(self.peer.take()),
            Err(error) => {
                eprintln!("a picture could not be decoded: {error}");
                self.decoder = None;
                if error != CodecError::Missing {
                    shared.call.request_keyframe();
                }
            }
        }
    }

    fn paint(&mut self, shared: &Shared, has_news: bool) {
        if !shared.peer_video.load(Ordering::Relaxed) && !has_news {
            self.peer = None;
        }
        let is_recent = (self.painted).is_some_and(|at| at.elapsed() < OWN_PAUSE);
        if !has_news && is_recent {
            return;
        }
        let own = lock(&shared.own).clone().map(Image::Memory);
        if let Err(error) = self.display.show(self.peer.as_ref(), own.as_ref()) {
            eprintln!("the picture could not be shown: {error}");
        }
        self.painted = Some(Instant::now());
    }
}

#[cfg(test)]
mod tests {
    use connect_messenger::call::media::VideoStep;
    use connect_windows::picture::test_picture;

    use super::*;

    #[test]
    fn the_encoder_gets_what_camera_and_call_have_in_common() {
        let of = |step, width, height, rate| {
            let target = VideoTarget {
                bitrate: 1_000_000,
                step,
                max_keyframe_len: 50_000,
            };
            let picture = test_picture(width, height, 0);
            let settings = settings(Codec::H265, &target, &picture, rate);
            (settings.width, settings.height, settings.frame_rate)
        };
        assert_eq!(of(VideoStep::P1080F60, 1920, 1080, 60), (1920, 1080, 60));
        assert_eq!(of(VideoStep::P1080F60, 1280, 720, 30), (1280, 720, 30));
        assert_eq!(of(VideoStep::P540F30, 1920, 1080, 60), (960, 540, 30));
        assert_eq!(of(VideoStep::P360F15, 640, 480, 30), (480, 360, 15));
        assert_eq!(of(VideoStep::P180F15, 1080, 1920, 30), (180, 320, 15));
    }

    #[test]
    fn pictures_that_nobody_asked_for_are_left_out() {
        let start = Instant::now();
        let count = |camera: u64, wanted: u32| {
            let mut film = Film::default();
            let rate = u32::try_from(camera).unwrap();
            let times =
                (0..camera * 2).map(|n| start + Duration::from_micros(n * 1_000_000 / camera));
            // Every other picture is 2 ms late.
            let times = times.zip([0, 2].into_iter().cycle());
            let due = times
                .filter(|(at, late)| film.is_due(*at + Duration::from_millis(*late), wanted, rate));
            due.count()
        };
        assert_eq!(count(60, 60), 120);
        assert_eq!(count(60, 30), 60);
        assert_eq!(count(30, 30), 60);
        assert_eq!(count(60, 15), 30);
        assert!((29..=31).contains(&count(25, 15)), "{}", count(25, 15));
    }
}
