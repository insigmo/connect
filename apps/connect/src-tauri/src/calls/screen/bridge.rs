//! What the threads of the call screen call. The other half is `CallCore.kt`,
//! and the numbers mean the same on both sides.
//!
//! Every function gets the number of a call. If that call is no longer the one on
//! the screen, it does nothing and says so. Sound and pictures are read and
//! written in place, in buffers that the caller keeps for the time of the call.

#![allow(
    unsafe_code,
    reason = "exported functions and buffers that belong to Java"
)]
#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    reason = "Java has no unsigned numbers; all of these are small"
)]

use std::{slice, sync::Arc, time::Duration};

use connect_call::media::PathKind;
use connect_messenger::{CallEnd, CallPhase, VideoCodec};
use jni::{
    Env, EnvUnowned,
    errors::{Error, Result, ThrowRuntimeExAndDefault},
    objects::{JByteBuffer, JClass, JLongArray},
    sys::{jboolean, jint, jlong},
};

use super::{super::sound::FRAME, Action, ScreenEvent, Slot, find};

/// The call is no longer on the screen.
const GONE: jint = -1;
const NOTHING: jint = 0;

/// Runs `work` for the call `id`. A failure becomes an exception in Java.
fn with_slot<'a>(
    mut env: EnvUnowned<'a>,
    id: jlong,
    work: impl FnOnce(&mut Env<'a>, Arc<Slot>) -> Result<jint>,
) -> jint {
    env.with_env(|env| find(id).map_or(Ok(GONE), |slot| work(env, slot)))
        .resolve::<ThrowRuntimeExAndDefault>()
}

/// The memory of a direct buffer.
///
/// # Safety
///
/// Nobody else may use the memory during `'b`. The Kotlin side keeps every
/// buffer to one thread, which waits for the function that uses this.
unsafe fn memory<'b>(env: &Env, buffer: &'b mut JByteBuffer) -> Result<&'b mut [u8]> {
    let start = env.get_direct_buffer_address(buffer)?;
    let len = env.get_direct_buffer_capacity(buffer)?;
    // SAFETY: Java gives a valid address and the length for a direct buffer, and
    // it stays valid while the caller's reference to the buffer exists.
    Ok(unsafe { slice::from_raw_parts_mut(start, len) })
}

/// The 20 ms of sound in a direct buffer.
///
/// # Safety
///
/// See [`memory`].
pub(crate) unsafe fn samples<'b>(env: &Env, buffer: &'b mut JByteBuffer) -> Result<&'b mut [i16]> {
    // SAFETY: as demanded from the caller.
    let bytes = unsafe { memory(env, buffer)? };
    // SAFETY: every pattern of bits is a valid number.
    let (_, samples, _) = unsafe { bytes.align_to_mut::<i16>() };
    samples
        .get_mut(..FRAME)
        .ok_or(Error::NullPtr("20 ms of sound"))
}

fn age(micros: jlong) -> Duration {
    Duration::from_micros(micros.max(0).unsigned_abs())
}

fn codec_number(codec: VideoCodec) -> i64 {
    match codec {
        VideoCodec::H265 => 1,
        VideoCodec::H264 => 2,
    }
}

fn phase_number(phase: CallPhase) -> i64 {
    match phase {
        CallPhase::Calling => 0,
        CallPhase::Ringing => 1,
        CallPhase::Incoming => 2,
        CallPhase::Active => 3,
        CallPhase::Ended(end) => match end {
            CallEnd::HungUp => 10,
            CallEnd::HungUpByPeer => 11,
            CallEnd::Declined => 12,
            CallEnd::DeclinedByPeer => 13,
            CallEnd::Busy => 14,
            CallEnd::Cancelled => 15,
            CallEnd::Missed => 16,
            CallEnd::NoAnswer => 17,
            CallEnd::Unreachable => 18,
            CallEnd::Unsupported => 19,
            CallEnd::ConnectionLost => 20,
            CallEnd::Failed => 21,
        },
    }
}

/// Waits a moment for something to act on. Returns its kind and puts the details
/// into `details`, which has room for eight numbers.
#[unsafe(no_mangle)]
extern "system" fn Java_dev_connect_messenger_CallCore_nextEvent(
    env: EnvUnowned,
    _class: JClass,
    id: jlong,
    details: JLongArray,
) -> jint {
    with_slot(env, id, |env, slot| {
        let (kind, numbers) = match slot.runtime.block_on(slot.next_event()) {
            ScreenEvent::Nothing => (NOTHING, [0; 8]),
            ScreenEvent::View(view) => (
                1,
                [
                    phase_number(view.phase),
                    view.peer.muted.into(),
                    view.interrupted.into(),
                    view.can_video.into(),
                    view.peer.camera.into(),
                    view.recording.own.into(),
                    view.recording.peer.into(),
                    view.recording.possible.into(),
                ],
            ),
            ScreenEvent::Connected(codec) => {
                (2, [codec.map_or(0, codec_number), 0, 0, 0, 0, 0, 0, 0])
            }
            ScreenEvent::Encoder(None) => (3, [0; 8]),
            ScreenEvent::Encoder(Some(video)) => (
                3,
                [
                    video.bitrate.into(),
                    video.step.height().into(),
                    video.step.frame_rate().into(),
                    video.max_keyframe_len as i64,
                    0,
                    0,
                    0,
                    0,
                ],
            ),
            ScreenEvent::Keyframe => (4, [0; 8]),
            ScreenEvent::PeerVideo(on) => (5, [on.into(), 0, 0, 0, 0, 0, 0, 0]),
        };
        details.set_region(env, 0, &numbers)?;
        Ok(kind)
    })
}

/// The user pressed something. An unknown number does nothing.
#[unsafe(no_mangle)]
extern "system" fn Java_dev_connect_messenger_CallCore_act(
    env: EnvUnowned,
    _class: JClass,
    id: jlong,
    action: jint,
) -> jint {
    with_slot(env, id, |_, slot| {
        let action = match action {
            1 => Action::Answer { video: false },
            2 => Action::Answer { video: true },
            3 => Action::HangUp,
            4 => Action::Mute(true),
            5 => Action::Mute(false),
            6 => Action::Camera(true),
            7 => Action::Camera(false),
            8 => Action::Record(true),
            9 => Action::Record(false),
            _ => return Ok(NOTHING),
        };
        slot.act(action);
        Ok(NOTHING)
    })
}

/// 20 ms of sound that was recorded `age_us` ago, or silence without `buffer`.
#[unsafe(no_mangle)]
extern "system" fn Java_dev_connect_messenger_CallCore_sendSound(
    env: EnvUnowned,
    _class: JClass,
    id: jlong,
    mut buffer: JByteBuffer,
    age_us: jlong,
) -> jint {
    with_slot(env, id, |env, slot| {
        let samples = if buffer.is_null() {
            None
        } else {
            // SAFETY: only the recording thread, which waits here, uses it.
            Some(unsafe { samples(env, &mut buffer)? })
        };
        slot.send_sound(samples, age(age_us));
        Ok(NOTHING)
    })
}

/// Puts the next 20 ms to play into `buffer`.
#[unsafe(no_mangle)]
extern "system" fn Java_dev_connect_messenger_CallCore_playSound(
    env: EnvUnowned,
    _class: JClass,
    id: jlong,
    mut buffer: JByteBuffer,
) -> jint {
    with_slot(env, id, |env, slot| {
        // SAFETY: only the playing thread, which waits here, uses it.
        slot.play_sound(unsafe { samples(env, &mut buffer)? });
        Ok(NOTHING)
    })
}

/// Tells how long it takes until sound that was given to Android is heard.
#[unsafe(no_mangle)]
extern "system" fn Java_dev_connect_messenger_CallCore_setOutputDelay(
    env: EnvUnowned,
    _class: JClass,
    id: jlong,
    delay_us: jlong,
) -> jint {
    with_slot(env, id, |_, slot| {
        if let Some(call) = slot.call() {
            call.set_audio_output_delay(age(delay_us));
        }
        Ok(NOTHING)
    })
}

/// 1 if the next picture of the camera should be encoded.
#[unsafe(no_mangle)]
extern "system" fn Java_dev_connect_messenger_CallCore_videoReady(
    env: EnvUnowned,
    _class: JClass,
    id: jlong,
) -> jint {
    with_slot(env, id, |_, slot| {
        Ok(slot.call().is_some_and(|call| call.video_ready()).into())
    })
}

/// An encoded picture at the start of `buffer`, captured `age_us` ago.
#[unsafe(no_mangle)]
extern "system" fn Java_dev_connect_messenger_CallCore_sendPicture(
    env: EnvUnowned,
    _class: JClass,
    id: jlong,
    mut buffer: JByteBuffer,
    len: jint,
    keyframe: jboolean,
    age_us: jlong,
) -> jint {
    with_slot(env, id, |env, slot| {
        // SAFETY: the encoder has given this buffer to the thread that waits
        // here, and gets it back afterwards.
        let memory = unsafe { memory(env, &mut buffer)? };
        let frame = memory
            .get(..len as usize)
            .ok_or(Error::NullPtr("the whole picture"))?;
        slot.send_picture(age(age_us), keyframe, frame);
        Ok(NOTHING)
    })
}

/// Waits a moment for a picture. Returns its length, and in `details` whether it
/// is a keyframe, its format or 0, and the microseconds since this phone captured
/// it or -1.
#[unsafe(no_mangle)]
extern "system" fn Java_dev_connect_messenger_CallCore_nextPicture(
    env: EnvUnowned,
    _class: JClass,
    id: jlong,
    details: JLongArray,
) -> jint {
    with_slot(env, id, |env, slot| {
        let Some(next) = slot.runtime.block_on(slot.next_picture()) else {
            return Ok(NOTHING);
        };
        let numbers = [
            next.keyframe.into(),
            next.codec.map_or(0, codec_number),
            next.age.map_or(-1, |age| age.as_micros() as i64),
        ];
        details.set_region(env, 0, &numbers)?;
        Ok(next.len as jint)
    })
}

/// Copies the picture that was announced into `buffer`. Returns its length, or 0
/// if it did not fit. Without a buffer the picture is dropped.
#[unsafe(no_mangle)]
extern "system" fn Java_dev_connect_messenger_CallCore_takePicture(
    env: EnvUnowned,
    _class: JClass,
    id: jlong,
    mut buffer: JByteBuffer,
) -> jint {
    with_slot(env, id, |env, slot| {
        if buffer.is_null() {
            slot.take_picture(&mut []);
            return Ok(NOTHING);
        }
        // SAFETY: the decoder has given this buffer to the thread that waits
        // here.
        let memory = unsafe { memory(env, &mut buffer)? };
        Ok(slot.take_picture(memory).unwrap_or(0) as jint)
    })
}

/// The decoder failed and begins anew, for which it needs a keyframe.
#[unsafe(no_mangle)]
extern "system" fn Java_dev_connect_messenger_CallCore_pictureLost(
    env: EnvUnowned,
    _class: JClass,
    id: jlong,
) -> jint {
    with_slot(env, id, |_, slot| {
        if let Some(call) = slot.call() {
            call.request_keyframe();
        }
        Ok(NOTHING)
    })
}

/// Puts numbers for the screen into `details`: the path (1 direct, 2 through a
/// server, 0 unknown) and the round trip in milliseconds or -1.
#[unsafe(no_mangle)]
extern "system" fn Java_dev_connect_messenger_CallCore_stats(
    env: EnvUnowned,
    _class: JClass,
    id: jlong,
    details: JLongArray,
) -> jint {
    with_slot(env, id, |env, slot| {
        let stats = slot.stats();
        let path = match stats.path {
            Some(PathKind::Direct) => 1,
            Some(PathKind::Relay) => 2,
            None => 0,
        };
        let round_trip = stats.rtt.map_or(-1, |rtt| rtt.as_millis() as i64);
        details.set_region(env, 0, &[path, round_trip])?;
        Ok(NOTHING)
    })
}
