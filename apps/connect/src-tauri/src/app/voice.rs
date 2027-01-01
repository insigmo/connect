//! Voice messages, as the interface uses them. How they are made is in [`crate::voice`].

use std::{
    path::PathBuf,
    sync::{Arc, MutexGuard, PoisonError},
};

use connect_messenger::{CallPhase, CallState};
use tokio::task::spawn_blocking;

use super::App;
use crate::{
    dto::{AppEvent, PickedFile, parse_hash},
    error::{Code, Failure},
    voice::{self, News, Recording, VoiceDto, microphone::Open},
};

impl From<News> for AppEvent {
    fn from(news: News) -> Self {
        match news {
            News::Goes { millis, level } => {
                #[allow(
                    clippy::cast_possible_truncation,
                    clippy::cast_sign_loss,
                    reason = "from 0 to 100"
                )]
                let level = (level * 100.0).round() as u8;
                Self::Recording { millis, level }
            }
            News::HasEnded => Self::RecordingEnded,
        }
    }
}

impl App {
    /// For a system where the app can record, but not call yet.
    #[cfg(any(test, target_os = "ios"))]
    pub(crate) fn use_microphone(&self, open: Open) {
        // It is called once, before anybody could record.
        let _ = self.microphone.set(open);
    }

    fn microphone(&self) -> Option<Open> {
        let own = self.microphone.get().cloned();
        own.or_else(|| self.devices.as_ref()?.microphone())
    }

    /// Whether voice messages can be made here. They can be heard everywhere.
    pub(crate) fn can_record(&self) -> bool {
        self.microphone().is_some()
    }

    fn recording(&self) -> MutexGuard<'_, Option<Recording>> {
        self.recording
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Returns once the microphone works. A recording that was still there is thrown away.
    pub(crate) async fn start_recording(self: &Arc<Self>) -> Result<(), Code> {
        let open = self.microphone().ok_or(Code::NoMicrophone)?;
        let call = self.messenger()?.current_call();
        if call.is_some_and(|call| needs_microphone(&call)) {
            return Err(Code::InCall);
        }
        let app = Arc::downgrade(self);
        let (recording, begun) = Recording::begin(open, move |news| {
            if let Some(app) = app.upgrade() {
                (app.report)(news.into());
            }
        });
        *self.recording() = Some(recording);
        match begun.await {
            Ok(begun) => Ok(begun?),
            // It was cancelled in the meantime.
            Err(_) => Err(Code::Stopped),
        }
    }

    /// Ends the recording and keeps the file in `folder` until it is sent, like one that
    /// was pasted.
    pub(crate) async fn finish_recording(
        self: &Arc<Self>,
        folder: PathBuf,
        name: String,
    ) -> Result<PickedFile, Code> {
        let recording = self.recording().take();
        if !voice::is_voice_name(&name) {
            return Err(Code::BadFileName);
        }
        let recording = recording.ok_or(Code::FileUnavailable)?;
        let content = recording.finish().await.ok_or(Code::FileUnavailable)?;
        self.paste(folder, name, content).await
    }

    pub(crate) fn cancel_recording(&self) {
        *self.recording() = None;
    }

    /// Something else needs the microphone, or the user looks at another app. The interface
    /// keeps what was said so far.
    pub(crate) fn interrupt_recording(&self) {
        if let Some(recording) = &*self.recording() {
            recording.interrupt();
        }
    }

    /// Before the devices of a call are opened.
    pub(super) fn make_room_for(&self, call: &CallState) {
        if needs_microphone(call) {
            self.interrupt_recording();
        }
    }

    /// What to show of a voice message: a stored one by its hash, or one that waits to be
    /// sent by its token. Nothing if it is none.
    pub(crate) async fn voice(&self, id: &str) -> Option<VoiceDto> {
        let path = self.file_of(id).await.ok()?;
        spawn_blocking(move || voice::look(&path)).await.ok()?
    }

    /// Its sound, see [`voice::sound`].
    pub(crate) async fn voice_sound(&self, id: &str, plain: bool) -> Result<Vec<u8>, Code> {
        let path = self.file_of(id).await?;
        let read = spawn_blocking(move || voice::sound(&path, plain)).await;
        read.map_err(|_| Failure::Internal)?
            .ok_or(Code::FileUnavailable)
    }

    pub(super) async fn file_of(&self, id: &str) -> Result<PathBuf, Code> {
        match parse_hash(id) {
            Ok(hash) => self.stored(hash).await,
            Err(_) => self.paths.get(id),
        }
    }
}

/// Whether the user talks or waits for an answer. Somebody who calls does not interrupt yet.
fn needs_microphone(call: &CallState) -> bool {
    matches!(
        call.phase,
        CallPhase::Calling | CallPhase::Ringing | CallPhase::Active
    )
}
