//! Camera, sound and video of a computer. The interface draws the call around them.
//!
//! [`Engine`](engine::Engine) serves one call. [`ComputerDevices`] starts and stops it
//! as the messenger says, and remembers which devices the user has chosen.

mod attempt;
mod dictation;
mod echo;
mod engine;
mod hardware;
#[cfg(any(test, feature = "test-devices"))]
mod made_up;

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use connect_messenger::{
    CallId, CallPhase, CallState, CallSupport, Messenger, VideoCodec, call::Call,
};
use connect_windows::{Codec, DeviceError, VideoWindow, codecs};
use tokio::runtime::Handle;

use super::{Devices, Tape, best_step};
use crate::{
    dto::{CallDeviceDto, CallDevicesDto, DeviceKindDto, DeviceNameDto, DeviceProblemDto},
    voice::microphone::Open,
};
use dictation::Dictation;
use engine::{Choice, Engine, Plan, Problems};
use hardware::{Area, Hardware, Kind};

/// Under which the choice of the user is stored.
const SETTING: &str = "call-devices";

fn codec_of(codec: VideoCodec) -> Codec {
    match codec {
        VideoCodec::H265 => Codec::H265,
        VideoCodec::H264 => Codec::H264,
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Runs something on the thread of the window and gives it the handle of the window.
type OnWindow = Box<dyn Fn(Box<dyn FnOnce(isize) + Send>) + Send + Sync>;

pub(crate) struct ComputerDevices {
    hardware: Arc<dyn Hardware>,
    area: Area,
    on_window: OnWindow,
    messenger: Mutex<Option<Messenger>>,
    choice: Arc<Mutex<Choice>>,
    tape: Tape,
    engine: Mutex<Option<(CallId, Engine)>>,
    /// The last problems, also of a camera that has been turned off since.
    problems: Mutex<Problems>,
}

impl ComputerDevices {
    /// The devices of this computer. In a build for tests with devices, made-up ones.
    pub(crate) fn new(
        on_window: impl Fn(Box<dyn FnOnce(isize) + Send>) + Send + Sync + 'static,
    ) -> Self {
        let area = Area::default();
        #[cfg(not(feature = "test-devices"))]
        let hardware = hardware::Real { area: area.clone() };
        #[cfg(feature = "test-devices")]
        let hardware = made_up::MadeUp::in_window(area.clone());
        Self::with(Arc::new(hardware), area, on_window)
    }

    fn with(
        hardware: Arc<dyn Hardware>,
        area: Area,
        on_window: impl Fn(Box<dyn FnOnce(isize) + Send>) + Send + Sync + 'static,
    ) -> Self {
        Self {
            hardware,
            area,
            on_window: Box::new(on_window),
            messenger: Mutex::default(),
            choice: Arc::default(),
            tape: Tape::default(),
            engine: Mutex::default(),
            problems: Mutex::default(),
        }
    }

    /// With made-up devices and without a window. The function breaks the camera.
    #[cfg(test)]
    pub(crate) fn made_up() -> (Self, impl Fn()) {
        let area = Area::default();
        let hardware = made_up::MadeUp::in_window(area.clone());
        let state = hardware.state.clone();
        let break_camera = move || {
            let broken = (Kind::Camera, DeviceError::Denied);
            made_up::lock(&state).broken.push(broken);
        };
        (Self::with(Arc::new(hardware), area, |_| {}), break_camera)
    }

    fn device(&self, kind: Kind, problem: Option<DeviceError>) -> CallDeviceDto {
        let devices = self.hardware.list(kind).into_iter();
        let devices: Vec<_> = devices
            .map(|device| DeviceNameDto {
                id: device.id,
                name: device.name,
            })
            .collect();
        CallDeviceDto {
            chosen: lock(&self.choice).get(kind).cloned(),
            devices,
            problem: problem.map(|problem| match problem {
                DeviceError::Missing => DeviceProblemDto::Missing,
                DeviceError::Busy => DeviceProblemDto::Busy,
                DeviceError::Denied => DeviceProblemDto::Denied,
                DeviceError::Stuck => DeviceProblemDto::Stuck,
                DeviceError::Silent => DeviceProblemDto::Silent,
                _ => DeviceProblemDto::Failed,
            }),
        }
    }
}

/// Three lines, the camera first. An empty one means that Windows chooses.
fn write_choice(choice: &Choice) -> Vec<u8> {
    let all = [&choice.camera, &choice.microphone, &choice.speaker];
    all.map(|id| id.as_deref().unwrap_or_default())
        .join("\n")
        .into_bytes()
}

fn read_choice(stored: &[u8]) -> Choice {
    let text = std::str::from_utf8(stored).unwrap_or_default();
    let mut lines = text
        .split('\n')
        .map(|id| (!id.is_empty()).then(|| id.to_owned()));
    let mut next = || lines.next().flatten();
    Choice {
        camera: next(),
        microphone: next(),
        speaker: next(),
    }
}

impl Devices for ComputerDevices {
    fn support(&self) -> CallSupport {
        let found = codecs();
        let named = |codec| match codec {
            Codec::H265 => VideoCodec::H265,
            Codec::H264 => VideoCodec::H264,
        };
        // One limit goes for all formats, so it has to fit the weakest.
        let steps = found.iter().map(|one| best_step(one.lines, one.per_second));
        CallSupport {
            best_video: steps.min().unwrap_or_else(|| best_step(0, 0)),
            codecs: found.iter().map(|one| named(one.codec)).collect(),
            ..CallSupport::default()
        }
    }

    fn attach(&self, messenger: &Messenger) {
        *lock(&self.messenger) = Some(messenger.clone());
        let (messenger, choice) = (messenger.clone(), self.choice.clone());
        tokio::spawn(async move {
            let stored = messenger.read(|store| store.setting(SETTING)).await;
            if let Ok(Some(stored)) = stored {
                *lock(&choice) = read_choice(&stored);
            }
        });
    }

    fn tape(&self) -> Option<Tape> {
        Some(self.tape.clone())
    }

    fn serve(&self, call: Arc<Call>, state: &CallState) {
        *lock(&self.problems) = Problems::default();
        let (messenger, id) = (lock(&self.messenger).clone(), state.id);
        let runtime = Handle::current();
        let camera_failed = move || {
            // The contact learns that no picture comes.
            let _in_runtime = runtime.enter();
            if let Some(messenger) = &messenger {
                let _ = messenger.set_call_camera(id, false);
            }
        };
        let plan = Plan {
            codec: state.codec.map(codec_of),
            lines: state.best_video.height(),
            per_second: state.best_video.frame_rate(),
            muted: state.own.muted,
            camera: state.own.camera,
            choice: lock(&self.choice).clone(),
            camera_failed: Box::new(camera_failed),
            tape: self.tape.clone(),
        };
        let mut engine = lock(&self.engine);
        // The devices of an earlier connection are free before they are needed again.
        *engine = None;
        *engine = Some((id, Engine::start(call, self.hardware.clone(), plan)));
    }

    fn changed(&self, state: &CallState) {
        let mut engine = lock(&self.engine);
        let Some((id, running)) = engine.as_ref() else {
            return;
        };
        if *id != state.id {
            return;
        }
        if matches!(state.phase, CallPhase::Ended(_)) {
            *engine = None;
            drop(engine);
            self.place_video(None);
            return;
        }
        running.set_muted(state.own.muted);
        running.set_camera(state.own.camera);
    }

    fn place_video(&self, rectangle: Option<[i32; 4]>) {
        if let Some(window) = self.area.get() {
            return window.place(rectangle);
        }
        if rectangle.is_none() {
            return;
        }
        let area = self.area.clone();
        (self.on_window)(Box::new(move |parent| {
            let window = match area.get() {
                Some(window) => window,
                None => match VideoWindow::new(parent) {
                    Ok(window) => window,
                    Err(error) => return eprintln!("there is no place for video: {error}"),
                },
            };
            window.place(rectangle);
            area.set(window);
        }));
    }

    fn describe(&self) -> Option<CallDevicesDto> {
        if let Some((_, engine)) = &*lock(&self.engine) {
            *lock(&self.problems) = engine.problems();
        }
        let problems = *lock(&self.problems);
        let mut camera = self.device(Kind::Camera, problems.camera);
        if problems.own_paused && camera.problem.is_none() {
            camera.problem = Some(DeviceProblemDto::Paused);
        }
        Some(CallDevicesDto {
            peer_paused: problems.peer_paused,
            camera,
            microphone: self.device(Kind::Microphone, problems.microphone),
            speaker: self.device(Kind::Speaker, problems.speaker),
        })
    }

    fn choose(&self, kind: DeviceKindDto, id: Option<String>) {
        let kind = match kind {
            DeviceKindDto::Camera => Kind::Camera,
            DeviceKindDto::Microphone => Kind::Microphone,
            DeviceKindDto::Speaker => Kind::Speaker,
        };
        // It would become two lines of the setting.
        let id = id.filter(|id| !id.is_empty() && !id.contains('\n'));
        let choice = {
            let mut choice = lock(&self.choice);
            choice.set(kind, id);
            choice.clone()
        };
        if let Some((_, engine)) = &*lock(&self.engine) {
            engine.choose(choice.clone());
        }
        if let Some(messenger) = lock(&self.messenger).clone() {
            tokio::spawn(async move {
                let saved = messenger.save_setting(SETTING, write_choice(&choice)).await;
                if saved.is_err() {
                    eprintln!("the choice of devices was not stored");
                }
            });
        }
    }

    fn microphone(&self) -> Option<Open> {
        let (hardware, choice) = (self.hardware.clone(), self.choice.clone());
        Some(Arc::new(move || {
            let wanted = lock(&choice).microphone.clone();
            Ok(Box::new(Dictation::open(hardware.clone(), wanted)?))
        }))
    }
}

#[cfg(test)]
mod tests;
