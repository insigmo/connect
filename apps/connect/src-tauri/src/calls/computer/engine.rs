//! Serves the media of one call: from the devices to the network and back.
//!
//! Four threads: the camera with the encoder, the decoder with the display, the
//! microphone, and the loudspeaker. They look at the same [`Shared`] state and end by
//! themselves with the call. A device is opened and used by a thread of its own, see
//! [`attempt`](super::attempt). If Windows does not answer it, that thread may outlive the
//! call, and lets go of the device as soon as there is an answer.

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
    attempt::{Attempt, Turn},
    echo::{Echo, Heard},
    hardware::{Display, Hardware, Kind, SAMPLES},
};
use crate::calls::{
    Tape,
    sound::{SoundDecoder, SoundEncoder},
};

/// Every thread looks at least this often whether it should end.
const PATIENCE: Duration = Duration::from_millis(50);
/// Pause before a device that does not work is tried again.
const RETRY: Duration = Duration::from_secs(2);
const SOUND: Duration = Duration::from_millis(20);
/// A device that is silent for so long is replaced by silence.
const GAP: Duration = Duration::from_millis(200);
/// The time that a device has to stop after it is no longer wanted.
const GRACE: Duration = Duration::from_millis(500);
/// Then the user learns that a device does not answer.
const SLOW: Duration = Duration::from_secs(5);
/// Then a device that has worked is opened again.
const HANGS: Duration = Duration::from_secs(10);
/// Then one that has never answered is opened again. Slow ones need up to 30 s.
const LONGEST: Duration = Duration::from_mins(1);
/// The own picture alone does not have to be drawn more often.
const OWN_PAUSE: Duration = Duration::from_millis(30);
/// A camera that gives a picture so quickly had it ready.
const AT_ONCE: Duration = Duration::from_millis(1);
/// Then a picture of this age is left out.
const OLD: Duration = Duration::from_millis(100);
/// So many encoders in a row may fail before the camera is opened again.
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
    /// The link is too slow for the own pictures. The camera is fine.
    pub(super) own_paused: bool,
    /// The same for those of the contact.
    pub(super) peer_paused: bool,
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
    /// Where the sound goes while the call is recorded.
    pub(super) tape: Tape,
    pub(super) camera_failed: Box<dyn Fn() + Send + Sync>,
}

struct Shared {
    call: Arc<Call>,
    tape: Tape,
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
    /// The contact has said that no pictures come, for whatever reason.
    peer_paused: AtomicBool,

    own: Mutex<Option<Arc<Picture>>>,
    own_changed: Notify,
    /// When a picture of the camera was last used.
    filmed: Mutex<Option<Instant>>,
    /// An encoder has failed in this call. Some do if a keyframe needs more room than
    /// they were given, so the next ones get more.
    needs_room: AtomicBool,
    echo: Mutex<Echo>,
    heard: Mutex<Heard>,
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

    /// Whether a device of this kind should work now.
    fn needs(&self, kind: Kind) -> bool {
        let is_on = kind != Kind::Camera || self.camera.load(Ordering::Relaxed);
        is_on && !self.is_over()
    }

    /// The loudspeaker is about to play this sound of the call.
    fn played(&self, samples: &[i16; SAMPLES]) {
        // Whoever listens to the loudspeaker hears it there, together with everything else.
        if !lock(&self.heard).is_fresh() {
            lock(&self.echo).played(samples);
        }
    }

    /// Removes from the microphone what the loudspeaker plays.
    fn clean(&self, samples: &mut [i16; SAMPLES], captured: Instant) {
        let mut echo = lock(&self.echo);
        let mut output = Duration::from_millis(self.output_delay.load(Ordering::Relaxed).into());
        // All that has been played until now, so that nothing in the microphone is news.
        let mut heard = lock(&self.heard);
        if heard.is_fresh() {
            // It is being heard already.
            output = Duration::ZERO;
        }
        while let Some(played) = heard.next() {
            echo.played(&played);
        }
        drop(heard);
        echo.clean(samples, output + captured.elapsed());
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
            tape: plan.tape,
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
            peer_paused: AtomicBool::new(false),
            own: Mutex::default(),
            own_changed: Notify::new(),
            filmed: Mutex::default(),
            needs_room: AtomicBool::new(false),
            heard: Mutex::default(),
            echo: Mutex::new(Echo::new()),
            output_delay: AtomicU32::new(0),
        });
        let runtime = Handle::current();
        runtime.spawn(follow(shared.clone()));
        let mut threads = Vec::new();
        let mut begin = |name: &str, work: fn(&Arc<Shared>, &Handle)| {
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
        let mut problems = *lock(&self.shared.problems);
        let is_filming = self.shared.camera.load(Ordering::Relaxed);
        let is_decided = self.shared.sound_bitrate.load(Ordering::Relaxed) > 0;
        problems.peer_paused = self.shared.peer_paused.load(Ordering::Relaxed);
        problems.own_paused = is_filming && is_decided && lock(&self.shared.target).is_none();
        problems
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
                shared.peer_paused.store(!on, Ordering::Relaxed);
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

// Devices

/// Lets a device work for the call until there is a reason to stop, and returns that.
/// While the device does not do its part, `meanwhile` takes its place every 20 ms.
fn serve(
    shared: &Arc<Shared>,
    kind: Kind,
    patience: &mut Patience,
    work: fn(&Arc<Shared>, &Turn, Option<&str>) -> DeviceError,
    mut meanwhile: impl FnMut(),
) -> DeviceError {
    let chosen = shared.chosen(kind);
    let attempt = {
        let (shared, chosen) = (shared.clone(), chosen.clone());
        let name = format!("call-device-{kind:?}");
        Attempt::begin(&name, move |turn| work(&shared, turn, chosen.as_deref()))
    };
    let (mut next, mut was_slow) = (Instant::now(), false);
    loop {
        next += SOUND;
        if let Some(problem) = attempt.wait(next.saturating_duration_since(Instant::now())) {
            if problem != DeviceError::Stuck {
                patience.0 = 0;
            }
            return problem;
        }
        let silence = attempt.silence();
        if !attempt.works() || silence > GAP {
            meanwhile();
        }
        // Usually the thread notices that itself and lets go of the device first.
        let is_wanted = shared.needs(kind) && shared.chosen(kind) == chosen;
        if !is_wanted && silence > GRACE {
            return DeviceError::Changed;
        }
        let is_slow = silence > SLOW;
        if is_slow != was_slow {
            shared.report(kind, is_slow.then_some(DeviceError::Stuck));
            was_slow = is_slow;
        }
        if silence > patience.limit(attempt.works()) {
            eprintln!("call: {kind:?} has not answered for {silence:?}, trying again");
            patience.0 += 1;
            return DeviceError::Stuck;
        }
    }
}

/// How often in a row a device had to be left behind.
#[derive(Default)]
struct Patience(u32);

impl Patience {
    /// A device that is slow every time gets more time every time, so that it works in the
    /// end.
    fn limit(&self, works: bool) -> Duration {
        if works {
            HANGS
        } else {
            LONGEST * 2_u32.pow(self.0.min(4))
        }
    }
}

/// Does something every 20 ms in the place of a device that does not work, until it is
/// time to try it again.
fn idle(shared: &Shared, kind: Kind, mut work: impl FnMut()) {
    let chosen = shared.chosen(kind);
    let start = Instant::now();
    let mut next = start;
    while start.elapsed() < RETRY && shared.needs(kind) && shared.chosen(kind) == chosen {
        work();
        next += SOUND;
        thread::sleep(next.saturating_duration_since(Instant::now()));
    }
}

/// Uses a device for sound for as long as there is a call.
fn keep_serving(
    shared: &Arc<Shared>,
    kind: Kind,
    work: fn(&Arc<Shared>, &Turn, Option<&str>) -> DeviceError,
    mut meanwhile: impl FnMut(),
) {
    set_low_latency_thread(true);
    let mut patience = Patience::default();
    while !shared.is_over() {
        let problem = serve(shared, kind, &mut patience, work, &mut meanwhile);
        if problem == DeviceError::Changed {
            continue;
        }
        shared.report(kind, Some(problem));
        idle(shared, kind, &mut meanwhile);
    }
}

// The microphone

fn record(shared: &Arc<Shared>, _: &Handle) {
    keep_serving(shared, Kind::Microphone, record_with, || {
        // The peer needs the rhythm.
        let _ = shared.call.send_audio(Instant::now(), &[]);
    });
}

fn record_with(shared: &Arc<Shared>, turn: &Turn, chosen: Option<&str>) -> DeviceError {
    set_low_latency_thread(true);
    let Some(mut encoder) = SoundEncoder::new() else {
        return DeviceError::Failed(0);
    };
    let mut bitrate = 0;
    let start = Instant::now();
    let mut microphone = match shared.hardware.microphone(chosen) {
        Ok(microphone) => microphone,
        Err(problem) => return problem,
    };
    if !turn.goes_on() {
        return DeviceError::Changed;
    }
    eprintln!(
        "call: records with {}, opened in {:?}",
        microphone.name(),
        start.elapsed()
    );
    shared.report(Kind::Microphone, None);
    loop {
        if shared.is_over() || shared.chosen(Kind::Microphone).as_deref() != chosen {
            return DeviceError::Changed;
        }
        let mut samples = [0; SAMPLES];
        let captured = match microphone.read(&mut samples) {
            Ok(captured) => captured,
            Err(problem) => return problem,
        };
        if !turn.goes_on() {
            return DeviceError::Changed;
        }
        // Also while muted, so that it knows the room afterwards.
        shared.clean(&mut samples, captured);
        let wanted = shared.sound_bitrate.load(Ordering::Relaxed);
        if wanted != bitrate && wanted > 0 {
            encoder.set_bitrate(wanted);
            bitrate = wanted;
        }
        let is_muted = shared.muted.load(Ordering::Relaxed);
        // The other side hears nothing while muted, and neither does the recording.
        shared
            .tape
            .own(if is_muted { &[0; SAMPLES] } else { &samples });
        let frame = (!is_muted).then(|| encoder.encode(&samples)).flatten();
        // The encoder never makes a frame that is too large.
        let _ = (shared.call).send_audio(captured, frame.as_deref().unwrap_or_default());
    }
}

// The loudspeaker

fn play(shared: &Arc<Shared>, _: &Handle) {
    keep_serving(shared, Kind::Speaker, play_with, || {
        // Sound that nobody hears must not pile up.
        let _ = shared.call.play_audio();
    });
}

fn play_with(shared: &Arc<Shared>, turn: &Turn, chosen: Option<&str>) -> DeviceError {
    set_low_latency_thread(true);
    let Some(mut decoder) = SoundDecoder::new() else {
        eprintln!("call: there is no decoder for sound");
        return DeviceError::Failed(0);
    };
    let start = Instant::now();
    let mut speaker = match shared.hardware.speaker(chosen) {
        Ok(speaker) => speaker,
        Err(problem) => return problem,
    };
    if !turn.goes_on() {
        return DeviceError::Changed;
    }
    let mut played = Played::new(speaker.name());
    eprintln!(
        "call: plays on {}, opened in {:?}",
        played.name,
        start.elapsed()
    );
    let _listener = Listener::begin(shared, speaker.id());
    loop {
        if shared.is_over() || shared.chosen(Kind::Speaker).as_deref() != chosen {
            return DeviceError::Changed;
        }
        if let Err(problem) = speaker.wait() {
            return problem;
        }
        if !turn.goes_on() {
            return DeviceError::Changed;
        }
        let mut samples = [0; SAMPLES];
        decoder.play(&shared.call.play_audio(), &mut samples);
        shared.played(&samples);
        shared.tape.peer(&samples);
        let delay = match speaker.play(&samples) {
            Ok(delay) => delay,
            Err(problem) => return problem,
        };
        let millis = u32::try_from(delay.as_millis()).unwrap_or(u32::MAX);
        shared.output_delay.store(millis, Ordering::Relaxed);
        if played.frames.is_multiple_of(50) {
            shared.call.set_audio_output_delay(delay);
            let problem = speaker.is_silent().then_some(DeviceError::Silent);
            shared.report(Kind::Speaker, problem);
        }
        played.add(&samples);
    }
}

/// Counts what a loudspeaker was given, and says so from time to time.
struct Played {
    name: String,
    frames: u32,
    /// Those in which the contact could be heard.
    with_sound: u32,
}

impl Played {
    fn new(name: &str) -> Self {
        Self {
            name: name.into(),
            frames: 0,
            with_sound: 0,
        }
    }

    fn add(&mut self, samples: &[i16; SAMPLES]) {
        self.frames = self.frames.wrapping_add(1);
        self.with_sound += u32::from(samples.iter().any(|sample| *sample != 0));
        // After 10 s and then every minute.
        if self.frames == 500 || self.frames.is_multiple_of(3_000) {
            self.tell();
        }
    }

    fn tell(&self) {
        let Self {
            name,
            frames,
            with_sound,
        } = self;
        eprintln!("call: {frames} frames of 20 ms to {name}, {with_sound} of them with sound");
    }
}

impl Drop for Played {
    fn drop(&mut self) {
        self.tell();
    }
}

/// Listens to what a loudspeaker plays, also for other programs, until this is dropped.
/// The canceller needs that to remove it from the microphone.
struct Listener(Arc<AtomicBool>);

impl Listener {
    fn begin(shared: &Arc<Shared>, speaker: &str) -> Self {
        let is_done = Arc::new(AtomicBool::new(false));
        let (shared, speaker, end) = (shared.clone(), speaker.to_owned(), is_done.clone());
        let thread = thread::Builder::new().name("call-playback".into());
        // Without it the canceller knows only the sound of the call.
        let _ = thread.spawn(move || {
            set_low_latency_thread(true);
            let listen = || {
                let mut playback = shared.hardware.playback(&speaker)?;
                let mut samples = Vec::new();
                while !end.load(Ordering::Relaxed) {
                    playback.read(&mut samples)?;
                    lock(&shared.heard).add(&samples);
                    samples.clear();
                }
                Ok::<_, DeviceError>(())
            };
            if let Err(problem) = listen() {
                eprintln!("call: cannot listen to what other programs play: {problem}");
            }
        });
        Self(is_done)
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

// The camera

fn film(shared: &Arc<Shared>, _: &Handle) {
    let mut patience = Patience::default();
    // Since when it has not worked.
    let mut failing: Option<Instant> = None;
    while !shared.is_over() {
        if !shared.needs(Kind::Camera) {
            failing = None;
            thread::sleep(PATIENCE);
            continue;
        }
        let problem = serve(shared, Kind::Camera, &mut patience, film_with, || {});
        shared.set_own(None);
        if problem == DeviceError::Changed || !shared.needs(Kind::Camera) {
            failing = None;
            continue;
        }
        eprintln!("call: the camera has stopped: {problem}");
        let last = *lock(&shared.filmed);
        let since = failing.filter(|since| last.is_none_or(|last| last < *since));
        let since = *failing.insert(since.unwrap_or_else(Instant::now));
        if since.elapsed() >= hope(problem) {
            shared.give_up_camera(problem);
            continue;
        }
        // The contact need not know. Most of this passes.
        shared.report(Kind::Camera, Some(problem));
        idle(shared, Kind::Camera, || {});
    }
}

/// For how long a camera with this problem is tried again before video is turned off for
/// the contact as well.
fn hope(problem: DeviceError) -> Duration {
    match problem {
        // Only the user can change that.
        DeviceError::Denied => Duration::ZERO,
        // A plug that is loose, or a camera that starts anew, is back soon.
        DeviceError::Missing => Duration::from_secs(6),
        _ => Duration::from_secs(20),
    }
}

fn film_with(shared: &Arc<Shared>, turn: &Turn, chosen: Option<&str>) -> DeviceError {
    set_low_latency_thread(false);
    let mut film = Film::default();
    let (lines, per_second) = shared.best;
    let start = Instant::now();
    let mut camera = match shared.hardware.camera(chosen, lines, per_second) {
        Ok(camera) => camera,
        Err(problem) => return problem,
    };
    let mut is_first = true;
    while shared.needs(Kind::Camera) && shared.chosen(Kind::Camera).as_deref() == chosen {
        let asked = Instant::now();
        let shot = match camera.next() {
            Ok(shot) => shot,
            Err(problem) => return problem,
        };
        if !turn.goes_on() {
            return DeviceError::Changed;
        }
        if is_first {
            // Some say that they are open long before they give anything.
            let after = start.elapsed();
            eprintln!(
                "call: films with {}, first picture after {after:?}",
                camera.name()
            );
            shared.report(Kind::Camera, None);
            is_first = false;
        }
        shared.set_own(Some(shot.picture.clone()));
        // It was waiting already, so the encoder is too slow for this camera. Old pictures
        // would pile up in front of it.
        let is_queued = asked.elapsed() < AT_ONCE;
        if is_queued && shot.captured.elapsed() > OLD {
            continue;
        }
        match film.add(shared, &shot, camera.rate()) {
            Ok(true) => *lock(&shared.filmed) = Some(Instant::now()),
            Ok(false) => {}
            Err(problem) => return problem,
        }
    }
    DeviceError::Changed
}

/// Turns the pictures of a camera into those that the call asks for.
#[derive(Default)]
struct Film {
    encoder: Option<Encoder>,
    /// When the next picture is due, by the clock of the camera.
    due: Option<Instant>,
    failures: u32,
}

impl Film {
    /// Encodes and sends a picture, if the call has a use for it. Returns whether
    /// everything is well.
    fn add(&mut self, shared: &Shared, shot: &Shot, rate: u32) -> Result<bool, DeviceError> {
        let target = *lock(&shared.target);
        let (Some(target), Some(codec)) = (target, shared.codec) else {
            // The link is too slow for video.
            self.encoder = None;
            return Ok(true);
        };
        let mut settings = settings(codec, &target, &shot.picture, rate);
        if shared.needs_room.load(Ordering::Relaxed) {
            settings.max_keyframe_len = settings.max_keyframe_len.saturating_mul(4);
        }
        if !self.is_due(shot.captured, settings.frame_rate, rate) || !shared.call.video_ready() {
            return Ok(self.failures == 0);
        }
        match self.encode(shared, shot, settings) {
            Ok(()) => {
                self.failures = 0;
                Ok(true)
            }
            Err(error) => {
                eprintln!("the video encoder failed: {error}");
                self.encoder = None;
                shared.needs_room.store(true, Ordering::Relaxed);
                self.failures += 1;
                if self.failures < MOST_FAILURES {
                    return Ok(false);
                }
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

fn watch(shared: &Arc<Shared>, runtime: &Handle) {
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
