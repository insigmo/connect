//! The microphone of an Android phone. The other half is `VoiceSound.kt`, whose thread brings
//! the sound here for as long as somebody wants it.

#![allow(
    unsafe_code,
    reason = "an exported function and a buffer that belongs to Java"
)]

use std::{
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicI64, Ordering},
        mpsc::{Receiver, SyncSender, sync_channel},
    },
    time::Duration,
};

use jni::{
    EnvUnowned,
    errors::{Result as JavaResult, ThrowRuntimeExAndDefault},
    objects::{JByteBuffer, JClass},
    sys::{jint, jlong},
};

use super::{
    FRAME,
    microphone::{Microphone, Open, Problem},
};
use crate::{
    calls::samples_of,
    phone::{MicrophoneAccess, Phone},
};

/// A microphone that says nothing for so long is gone.
const PATIENCE: Duration = Duration::from_secs(2);
/// A second of sound waits for a recording that is slow.
const QUEUE: usize = 50;

/// Nobody wants the sound any more.
const GONE: jint = -1;
const WANTED: jint = 0;

/// Nothing instead of sound if the phone gives no microphone.
type Sound = Option<[i16; FRAME]>;

/// The recording that goes on, by its number.
static LISTENER: Mutex<Option<(i64, SyncSender<Sound>)>> = Mutex::new(None);

fn listener() -> MutexGuard<'static, Option<(i64, SyncSender<Sound>)>> {
    LISTENER.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(crate) fn open(phone: Phone) -> Open {
    Arc::new(move || {
        match phone.ask_for_microphone().map_err(|_| Problem::Failed)? {
            MicrophoneAccess::Granted => {}
            MicrophoneAccess::Allowed => return Err(Problem::Allowed),
            MicrophoneAccess::Refused => return Err(Problem::Denied),
        }
        static NEXT: AtomicI64 = AtomicI64::new(1);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let (sender, sounds) = sync_channel(QUEUE);
        *listener() = Some((id, sender));
        let microphone = PhoneMicrophone { id, sounds };
        phone.record_voice(id).map_err(|_| Problem::Failed)?;
        Ok(Box::new(microphone))
    })
}

struct PhoneMicrophone {
    id: i64,
    sounds: Receiver<Sound>,
}

impl Microphone for PhoneMicrophone {
    fn read(&mut self, samples: &mut [i16; FRAME]) -> Result<(), Problem> {
        let sound = self.sounds.recv_timeout(PATIENCE);
        *samples = sound.map_err(|_| Problem::Failed)?.ok_or(Problem::Busy)?;
        Ok(())
    }
}

impl Drop for PhoneMicrophone {
    /// The other half notices it with the next 20 ms.
    fn drop(&mut self) {
        let mut listener = listener();
        if listener.as_ref().is_some_and(|(id, _)| *id == self.id) {
            *listener = None;
        }
    }
}

/// 20 ms of sound for the recording `id`, or none if the microphone does not work.
#[unsafe(no_mangle)]
extern "system" fn Java_dev_connect_messenger_VoiceSound_add(
    mut env: EnvUnowned,
    _class: JClass,
    id: jlong,
    mut buffer: JByteBuffer,
) -> jint {
    env.with_env(|env| -> JavaResult<jint> {
        let wanted = listener()
            .as_ref()
            .filter(|(wanted, _)| *wanted == id)
            .map(|(_, sender)| sender.clone());
        let Some(sender) = wanted else {
            return Ok(GONE);
        };
        let sound = if buffer.is_null() {
            None
        } else {
            let mut sound = [0; FRAME];
            // SAFETY: only the recording thread, which waits here, uses it.
            sound.copy_from_slice(unsafe { samples_of(env, &mut buffer)? });
            Some(sound)
        };
        // If the recording is a second behind, something is lost rather than the phone.
        let _ = sender.try_send(sound);
        Ok(WANTED)
    })
    .resolve::<ThrowRuntimeExAndDefault>()
}
