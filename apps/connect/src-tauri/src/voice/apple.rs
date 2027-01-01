//! The microphone of an iPhone, through an audio queue: it converts to the format of the
//! recording by itself and needs no thread of its own.

// C and Objective-C cannot promise what Rust wants to know. Every use says why it holds.
#![allow(unsafe_code)]

use std::{
    collections::VecDeque,
    ffi::c_void,
    ptr::{NonNull, null, null_mut},
    slice,
    sync::{
        Arc,
        mpsc::{Receiver, Sender, channel},
    },
    time::Duration,
};

use block2::RcBlock;
use objc2::{rc::Retained, runtime::Bool};
use objc2_audio_toolbox::{
    AudioQueueAllocateBuffer, AudioQueueBufferRef, AudioQueueDispose, AudioQueueEnqueueBuffer,
    AudioQueueNewInput, AudioQueueRef, AudioQueueStart,
};
use objc2_avf_audio::{
    AVAudioSession, AVAudioSessionCategoryOptions, AVAudioSessionCategoryPlayAndRecord,
    AVAudioSessionCategoryPlayback, AVAudioSessionRecordPermission, AVAudioSessionSetActiveOptions,
};
use objc2_core_audio_types::{
    AudioStreamBasicDescription, AudioStreamPacketDescription, AudioTimeStamp,
    kAudioFormatFlagIsPacked, kAudioFormatFlagIsSignedInteger, kAudioFormatLinearPCM,
};

use super::{
    FRAME,
    microphone::{Microphone, Open, Problem},
};

/// A microphone that says nothing for so long is gone.
const PATIENCE: Duration = Duration::from_secs(2);
/// 20 ms.
#[allow(clippy::cast_possible_truncation, reason = "a few thousand bytes")]
const BUFFER: u32 = (FRAME * size_of::<i16>()) as u32;
/// Sound that iOS can keep while nobody takes it.
const BUFFERS: usize = 10;

pub(crate) fn open() -> Open {
    Arc::new(|| {
        // SAFETY: the one session of the app, which every thread may use.
        let session = unsafe { AVAudioSession::sharedInstance() };
        ask(&session)?;
        Ok(Box::new(Queue::start(session)?))
    })
}

/// Whether the user lets the app record. Waits for the answer if they have not decided yet.
// The newer interface needs iOS 17.
#[allow(deprecated)]
fn ask(session: &AVAudioSession) -> Result<(), Problem> {
    // SAFETY: nothing but a question.
    let access = unsafe { session.recordPermission() };
    if access == AVAudioSessionRecordPermission::Granted {
        return Ok(());
    }
    if access == AVAudioSessionRecordPermission::Denied {
        return Err(Problem::Denied);
    }
    let (answer, answered) = channel();
    let done = RcBlock::new(move |is_allowed: Bool| {
        // Nobody waits any more while the app is closing.
        let _ = answer.send(is_allowed.as_bool());
    });
    // SAFETY: iOS makes a copy of the block and may call it on any thread.
    unsafe { session.requestRecordPermission(&done) };
    match answered.recv() {
        Ok(true) => Err(Problem::Allowed),
        _ => Err(Problem::Denied),
    }
}

/// A queue that records until this is dropped.
struct Queue {
    session: Retained<AVAudioSession>,
    queue: AudioQueueRef,
    /// Belongs to the callback until the queue is gone.
    sender: *mut Sender<Vec<i16>>,
    sounds: Receiver<Vec<i16>>,
    waiting: VecDeque<i16>,
}

impl Queue {
    fn start(session: Retained<AVAudioSession>) -> Result<Self, Problem> {
        // SAFETY: constants of the system. Without the option a phone would play through the
        // part that one holds to the ear.
        let prepared = unsafe {
            AVAudioSessionCategoryPlayAndRecord
                .ok_or(Problem::Failed)
                .and_then(|category| {
                    session
                        .setCategory_withOptions_error(
                            category,
                            AVAudioSessionCategoryOptions::DefaultToSpeaker
                                | AVAudioSessionCategoryOptions::AllowBluetoothHFP,
                        )
                        .and_then(|()| session.setActive_error(true))
                        .map_err(|error| {
                            eprintln!("voice: no session for sound: {}", error.code());
                            // An ordinary phone call has the microphone, for example.
                            Problem::Busy
                        })
                })
        };
        prepared?;

        let format = AudioStreamBasicDescription {
            mSampleRate: 48_000.0,
            mFormatID: kAudioFormatLinearPCM,
            mFormatFlags: kAudioFormatFlagIsSignedInteger | kAudioFormatFlagIsPacked,
            mBytesPerPacket: 2,
            mFramesPerPacket: 1,
            mBytesPerFrame: 2,
            mChannelsPerFrame: 1,
            mBitsPerChannel: 16,
            mReserved: 0,
        };
        let (sender, sounds) = channel();
        // From here on dropping it cleans up whatever there is.
        let mut this = Self {
            session,
            queue: null_mut(),
            sender: Box::into_raw(Box::new(sender)),
            sounds,
            waiting: VecDeque::new(),
        };
        // SAFETY: the format and the place for the queue live during the call, and the sender
        // until the queue is gone.
        let status = unsafe {
            AudioQueueNewInput(
                NonNull::from(&format),
                Some(recorded),
                this.sender.cast(),
                None,
                None,
                0,
                NonNull::from(&mut this.queue),
            )
        };
        check("the queue", status)?;
        for _ in 0..BUFFERS {
            let mut buffer: AudioQueueBufferRef = null_mut();
            // SAFETY: the queue exists and owns its buffers.
            unsafe {
                check(
                    "a buffer",
                    AudioQueueAllocateBuffer(this.queue, BUFFER, NonNull::from(&mut buffer)),
                )?;
                check(
                    "a place in the queue",
                    AudioQueueEnqueueBuffer(this.queue, buffer, 0, null()),
                )?;
            }
        }
        // SAFETY: the queue exists. Without a time it starts at once.
        check("the start", unsafe { AudioQueueStart(this.queue, null()) })?;
        Ok(this)
    }
}

fn check(what: &str, status: i32) -> Result<(), Problem> {
    if status == 0 {
        return Ok(());
    }
    eprintln!("voice: {what} failed: {status}");
    Err(Problem::Failed)
}

/// Called by the queue on a thread of its own whenever a buffer is full.
unsafe extern "C-unwind" fn recorded(
    sender: *mut c_void,
    queue: AudioQueueRef,
    buffer: AudioQueueBufferRef,
    _at: NonNull<AudioTimeStamp>,
    _packets: u32,
    _descriptions: *const AudioStreamPacketDescription,
) {
    // SAFETY: this is what `start` has given to the queue, and it lives longer than the
    // queue. The buffer holds whole samples of 16 bits and is ours until it is given back.
    unsafe {
        let sender = &*sender.cast::<Sender<Vec<i16>>>();
        let content = &*buffer;
        let count = content.mAudioDataByteSize as usize / size_of::<i16>();
        let samples = slice::from_raw_parts(content.mAudioData.cast::<i16>().as_ptr(), count);
        // Nobody takes it while the queue is being stopped.
        let _ = sender.send(samples.to_vec());
        AudioQueueEnqueueBuffer(queue, buffer, 0, null());
    }
}

impl Microphone for Queue {
    fn read(&mut self, samples: &mut [i16; FRAME]) -> Result<(), Problem> {
        while self.waiting.len() < FRAME {
            let sound = self.sounds.recv_timeout(PATIENCE);
            self.waiting.extend(sound.map_err(|_| Problem::Failed)?);
        }
        for (sample, recorded) in samples.iter_mut().zip(self.waiting.drain(..FRAME)) {
            *sample = recorded;
        }
        Ok(())
    }
}

impl Drop for Queue {
    fn drop(&mut self) {
        // SAFETY: after the first call, which waits, nobody uses the sender any more. The rest
        // only tells iOS that other apps may play again.
        unsafe {
            if !self.queue.is_null() {
                AudioQueueDispose(self.queue, true);
            }
            drop(Box::from_raw(self.sender));
            let _ = self.session.setActive_withOptions_error(
                false,
                AVAudioSessionSetActiveOptions::NotifyOthersOnDeactivation,
            );
            if let Some(category) = AVAudioSessionCategoryPlayback {
                let _ = self.session.setCategory_error(category);
            }
        }
    }
}
