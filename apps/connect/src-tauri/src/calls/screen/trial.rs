//! Calls for tests without profiles and contacts. Only in development builds.
//!
//! `CallTrialReceiver.kt` starts a call when `adb` tells it to. The app then waits
//! at an address of its own, with new keys, for `phone_peer`, an example program
//! of `connect-call`, and does what the messenger would do.
//!
//! The peer can send two commands as messages: `keyframe`, because the decoder
//! that sees the pictures is not where they are asked for, and `ceiling <bits>`.

#![allow(unsafe_code, reason = "exported functions")]

use std::sync::{Arc, Mutex, OnceLock};

use connect_call::media;
use connect_core::identity::{DeviceRecord, ProfileKey};
use connect_net::{Config, Connection, DeviceKey, Endpoint, Relays};
use jni::{
    EnvUnowned,
    errors::ThrowRuntimeExAndDefault,
    objects::{JClass, JString},
    sys::{jboolean, jint},
};
use serde_json::{Value, json};
use tauri::{AppHandle, Manager, async_runtime};

use super::{
    Action, Actions, CALLS, Call, CallEnd, CallPhase, CallScreen, Duration, Handle, Party, Slot,
    VideoCodec, View, lock, probe::Way,
};
use crate::phone::Phone;

/// Both sides use the same one.
const CALL: u16 = 1;
const RELAY_PATIENCE: Duration = Duration::from_secs(10);

type Error = Box<dyn std::error::Error + Send + Sync>;

struct Setting {
    phone: Phone,
    relays: Relays,
}

#[derive(Default)]
struct Trial {
    ticket: Option<String>,
    error: Option<String>,
}

static SETTING: OnceLock<Setting> = OnceLock::new();
static TRIAL: Mutex<Trial> = Mutex::new(Trial {
    ticket: None,
    error: None,
});

/// Has to be called once before the first trial.
pub(crate) fn prepare(handle: &AppHandle, relays: Relays) {
    let phone = handle.state::<Phone>().inner().clone();
    let _ = SETTING.set(Setting { phone, relays });
}

async fn run(video: bool, incoming: bool, codec: VideoCodec) -> Result<(), Error> {
    let setting = SETTING.get().ok_or("the app has not started yet")?;
    let key = DeviceKey::generate();
    let record = DeviceRecord::issue(&ProfileKey::generate()?, key.node_id(), 1, 0);
    let endpoint = Endpoint::bind(key, &record, Config::new(setting.relays.clone())).await?;
    if setting.relays != Relays::None {
        endpoint.wait_for_relay(RELAY_PATIENCE).await;
    }
    lock(&TRIAL).ticket = Some(endpoint.address().to_string());

    let party = Party {
        name: "Тимур".into(),
        video,
    };
    let phase = if incoming {
        CallPhase::Incoming
    } else {
        CallPhase::Calling
    };
    let (screen, mut actions) = CallScreen::new(Handle::current(), view(phase));
    let shown = setting.phone.show_call(screen.id, &party).await;
    shown.map_err(|_| "the screen did not open")?;
    let end = talk(&endpoint, &screen, &mut actions, incoming, codec).await;
    screen.set_view(view(CallPhase::Ended(end)));
    // The end of the call needs a moment to reach the peer.
    tokio::time::sleep(Duration::from_millis(300)).await;
    endpoint.close().await;
    Ok(())
}

async fn talk(
    endpoint: &Endpoint,
    screen: &CallScreen,
    actions: &mut Actions,
    incoming: bool,
    codec: VideoCodec,
) -> CallEnd {
    let mut camera = false;
    let mut is_waiting = incoming;
    let connection = loop {
        tokio::select! {
            action = actions.next() => match action {
                None | Some(Action::HangUp) => return CallEnd::HungUp,
                Some(Action::Answer { .. }) => is_waiting = false,
                Some(Action::Camera(on)) => camera = on,
                Some(Action::Mute(_)) => {}
            },
            connection = connect(endpoint), if !is_waiting => match connection {
                Some(connection) => break connection,
                None => return CallEnd::Unreachable,
            },
        }
    };
    let Ok(call) = Call::start(connection.clone(), media::Config::new(CALL)) else {
        return CallEnd::Failed;
    };
    let call = Arc::new(call);
    call.set_video_enabled(camera);
    screen.connect(call.clone(), Some(codec));
    screen.set_view(view(CallPhase::Active));
    loop {
        let message = tokio::select! {
            action = actions.next() => {
                match action {
                    None | Some(Action::HangUp) => {
                        connection.close();
                        return CallEnd::HungUp;
                    }
                    Some(Action::Camera(on)) => call.set_video_enabled(on),
                    Some(_) => {}
                }
                continue;
            }
            message = connection.recv_message() => message,
        };
        let Ok(message) = message else {
            return CallEnd::ConnectionLost;
        };
        let text = String::from_utf8_lossy(&message);
        match text.split_once(' ') {
            None if text == "keyframe" => screen.slot.keyframe.notify_one(),
            Some(("ceiling", bits)) => {
                let bits = bits.parse().unwrap_or(1_000_000);
                call.set_ceilings(bits, bits);
            }
            _ => eprintln!("unknown command"),
        }
    }
}

fn view(phase: CallPhase) -> View {
    View {
        phase,
        peer_muted: false,
        interrupted: false,
        can_video: true,
    }
}

/// The call that began last, whoever began it.
fn latest() -> Option<Arc<Slot>> {
    lock(&CALLS).back().map(|(_, slot)| slot.clone())
}

async fn connect(endpoint: &Endpoint) -> Option<Connection> {
    loop {
        if let Ok(connection) = endpoint.accept().await?.accept().await {
            return Some(connection);
        }
    }
}

fn report() -> Value {
    let trial = lock(&TRIAL);
    let mut report = json!({ "ticket": trial.ticket, "error": trial.error });
    let Some(slot) = latest() else {
        return report;
    };
    let stats = slot.stats();
    let probe = lock(&slot.probe);
    let millis = |delay: &Duration| delay.as_secs_f64() * 1000.0;
    report["stage"] = format!("{:?}", slot.view.borrow().phase).into();
    report["clicks"] = json!({
        "delays_ms": probe.delays.iter().map(millis).collect::<Vec<_>>(),
        "peaks": probe.peaks,
        "lost": probe.lost,
        "recording_ms": millis(&probe.recording),
    });
    report["stats"] = json!({
        "path": stats.path.map(|path| format!("{path:?}")),
        "rtt_ms": stats.rtt.as_ref().map(millis),
        "target_kbit": stats.target_bitrate / 1000.0,
        "sent_kbit": stats.sent_bitrate / 1000.0,
        "received_kbit": stats.received_bitrate / 1000.0,
        "encoder": stats.encoder.map(|encoder| format!("{encoder:?}")),
        "loss_percent": stats.loss_sent * 100.0,
        "sound_played": stats.audio_played,
        "sound_concealed": stats.audio_concealed,
        "sound_dropped": stats.audio_dropped,
        "sound_buffer_ms": millis(&stats.audio_buffer),
        "video_shown": stats.video_shown,
        "video_skipped": stats.video_skipped,
        "video_per_second": stats.video_frame_rate,
        "video_freezes": stats.video_freezes,
        "video_suspensions": stats.video_suspensions,
        "video_flushes": stats.video_flushes,
        "video_behind_sound_ms": stats.video_behind_audio_ms,
        "keyframes_requested": stats.keyframes_requested,
    });
    report
}

/// Opens the call screen and waits for the peer.
#[unsafe(no_mangle)]
extern "system" fn Java_dev_connect_messenger_CallTrial_begin(
    _env: EnvUnowned,
    _class: JClass,
    video: jboolean,
    incoming: jboolean,
    h264: jboolean,
) {
    *lock(&TRIAL) = Trial::default();
    let codec = if h264 {
        VideoCodec::H264
    } else {
        VideoCodec::H265
    };
    async_runtime::spawn(async move {
        if let Err(error) = run(video, incoming, codec).await {
            eprintln!("the trial failed: {error}");
            lock(&TRIAL).error = Some(error.to_string());
        }
    });
}

/// Measures the delay of sound: 1 through the air, 2 through the network, 0 not.
#[unsafe(no_mangle)]
extern "system" fn Java_dev_connect_messenger_CallTrial_click(
    _env: EnvUnowned,
    _class: JClass,
    way: jint,
) {
    let way = match way {
        1 => Way::Air,
        2 => Way::Network,
        _ => Way::Off,
    };
    if let Some(slot) = latest() {
        lock(&slot.probe).start(way);
    }
}

/// Everything that is known about the trial, as JSON.
#[unsafe(no_mangle)]
extern "system" fn Java_dev_connect_messenger_CallTrial_report<'a>(
    mut env: EnvUnowned<'a>,
    _class: JClass<'a>,
) -> JString<'a> {
    env.with_env(|env| env.new_string(report().to_string()))
        .resolve::<ThrowRuntimeExAndDefault>()
}
