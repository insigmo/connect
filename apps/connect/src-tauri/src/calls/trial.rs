//! Calls for tests, before there is any signalling. Only in development builds.
//!
//! `CallTrialReceiver.kt` starts a call when `adb` tells it to. The app then waits
//! at an address of its own, with new keys, for `phone_peer`, an example program
//! of `connect-call`, and does what a user of the real signalling would do.
//!
//! The peer can send two commands as messages: `keyframe`, because the decoder
//! that sees the pictures is not where they are asked for, and `ceiling <bits>`.

#![allow(unsafe_code, reason = "exported functions")]

use std::sync::{Mutex, OnceLock};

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
    Action, Call, CallScreen, Duration, Ending, Party, Stage, VideoCodec, find, lock, probe::Way,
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
    call: Option<i64>,
}

static SETTING: OnceLock<Setting> = OnceLock::new();
static TRIAL: Mutex<Trial> = Mutex::new(Trial {
    ticket: None,
    error: None,
    call: None,
});

/// Has to be called once before the first trial.
pub(crate) fn prepare(handle: &AppHandle, relays: Relays) {
    let phone = handle.state::<Phone>().inner().clone();
    let _ = SETTING.set(Setting { phone, relays });
}

async fn run(video: bool, incoming: bool, codec: VideoCodec) -> Result<(), Error> {
    let setting = SETTING.get().ok_or("the app has not started yet")?;
    let codecs = setting.phone.video_codecs().await;
    eprintln!("video codecs of this phone: {codecs:?}");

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
    let stage = if incoming {
        Stage::Incoming
    } else {
        Stage::Calling
    };
    let opened = setting.phone.open_call(&party, stage).await;
    let mut screen = opened.map_err(|_| "there is a call already")?;
    lock(&TRIAL).call = Some(screen.id);
    let ending = talk(&endpoint, &mut screen, incoming, codec).await;
    screen.set_stage(Stage::Ended(ending));
    // The end of the call needs a moment to reach the peer.
    tokio::time::sleep(Duration::from_millis(300)).await;
    endpoint.close().await;
    Ok(())
}

async fn talk(
    endpoint: &Endpoint,
    screen: &mut CallScreen,
    incoming: bool,
    codec: VideoCodec,
) -> Ending {
    if incoming && screen.next_action().await == Action::HangUp {
        return Ending::HungUp;
    }
    let connection = tokio::select! {
        action = screen.next_action() => {
            eprintln!("{action:?} before anybody was there");
            return Ending::HungUp;
        }
        connection = connect(endpoint) => connection,
    };
    let Some(connection) = connection else {
        return Ending::Unreachable;
    };
    let Ok(call) = Call::start(connection.clone(), media::Config::new(CALL)) else {
        return Ending::Unreachable;
    };
    let call = std::sync::Arc::new(call);
    screen.connect(call.clone(), codec);
    loop {
        let message = tokio::select! {
            action = screen.next_action() => match action {
                Action::HangUp => {
                    connection.close();
                    return Ending::HungUp;
                }
                Action::Answer => continue,
            },
            message = connection.recv_message() => message,
        };
        let Ok(message) = message else {
            return Ending::Lost;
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
    let Some(slot) = trial.call.and_then(find) else {
        return report;
    };
    let stats = slot.stats();
    let probe = lock(&slot.probe);
    let millis = |delay: &Duration| delay.as_micros() as f64 / 1000.0;
    report["stage"] = format!("{:?}", *slot.stage.borrow()).into();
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
    let call = lock(&TRIAL).call;
    if let Some(slot) = call.and_then(find) {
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
