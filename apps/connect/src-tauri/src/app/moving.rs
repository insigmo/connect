//! Moving the profile to another device, on both sides, as the interface sees it.

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use connect_messenger::{
    Arrival, ArrivalPhase, ArrivalState, Arrived, InvalidMoveCode, Messenger, MoveCode, MovePhase,
    MoveProblem, MoveProgress, MoveState,
};
use serde::Serialize;
use tokio::{
    select,
    task::{AbortHandle, spawn_blocking},
    time::sleep,
};

use super::App;
use crate::{
    dto::{AppEvent, Status, now},
    error::{Code, Failure},
    profile::RECORD,
};

/// Long enough to find the other device and open the app there.
const CODE_LIFETIME: Duration = Duration::from_mins(10);
/// A code without a relay works only within the same network.
const RELAY_PATIENCE: Duration = Duration::from_secs(5);
/// Before the next attempt if this device cannot store what has arrived.
const STORAGE_PAUSE: Duration = Duration::from_secs(5);
/// The interface draws a bar, which needs no more than this.
const PROGRESS_PAUSE: Duration = Duration::from_millis(100);

/// A profile that is on its way to this device.
pub(super) struct Receiving {
    /// Nothing for a moment between two attempts.
    arrival: Option<Arc<Arrival>>,
    state: ArrivalDto,
    task: Option<AbortHandle>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum MovePhaseDto {
    Connecting,
    Copying,
    Finishing,
    HandingOver,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum MoveProblemDto {
    Unreachable,
    Interrupted,
    CodeRefused,
    NewDeviceOutdated,
    Storage,
    Unusable,
}

impl From<MoveProblem> for MoveProblemDto {
    fn from(problem: MoveProblem) -> Self {
        match problem {
            MoveProblem::Unreachable => Self::Unreachable,
            MoveProblem::CodeRefused => Self::CodeRefused,
            MoveProblem::NewDeviceOutdated => Self::NewDeviceOutdated,
            MoveProblem::Storage => Self::Storage,
            MoveProblem::Unusable => Self::Unusable,
            _ => Self::Interrupted,
        }
    }
}

/// The move of this profile to another device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub(crate) struct MoveDto {
    pub(crate) phase: MovePhaseDto,
    pub(crate) done: u64,
    pub(crate) total: u64,
    pub(crate) problem: Option<MoveProblemDto>,
}

impl From<MoveState> for MoveDto {
    fn from(state: MoveState) -> Self {
        let MoveProgress { done, total } = state.progress;
        Self {
            phase: match state.phase {
                MovePhase::Connecting => MovePhaseDto::Connecting,
                MovePhase::Copying => MovePhaseDto::Copying,
                MovePhase::Finishing => MovePhaseDto::Finishing,
                MovePhase::HandingOver => MovePhaseDto::HandingOver,
                MovePhase::Failed => MovePhaseDto::Failed,
            },
            done,
            total,
            problem: state.problem.map(Into::into),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum ArrivalPhaseDto {
    Waiting,
    Copying,
    Checking,
}

/// Whose profile arrives.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct SourceDto {
    pub(crate) id: String,
    pub(crate) name: String,
}

/// The arrival of a profile on this device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct ArrivalDto {
    pub(crate) phase: ArrivalPhaseDto,
    pub(crate) from: Option<SourceDto>,
    pub(crate) done: u64,
    pub(crate) total: u64,
    pub(crate) problem: Option<MoveProblemDto>,
}

impl From<&ArrivalState> for ArrivalDto {
    fn from(state: &ArrivalState) -> Self {
        let MoveProgress { done, total } = state.progress;
        let source = state.from.as_ref().map(|(profile, name)| SourceDto {
            id: profile.to_string(),
            name: name.clone(),
        });
        Self {
            phase: match state.phase {
                ArrivalPhase::Waiting => ArrivalPhaseDto::Waiting,
                ArrivalPhase::Copying => ArrivalPhaseDto::Copying,
                ArrivalPhase::Checking => ArrivalPhaseDto::Checking,
            },
            from: source,
            done,
            total,
            problem: state.problem.map(Into::into),
        }
    }
}

/// What a new device shows. The text holds a secret, which is there to be shown.
#[derive(Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MoveCodeDto {
    pub(crate) text: String,
    pub(crate) expires_at: u64,
}

impl From<InvalidMoveCode> for Code {
    fn from(error: InvalidMoveCode) -> Self {
        match error {
            InvalidMoveCode::Malformed => Self::BadMove,
            InvalidMoveCode::NewerVersion => Self::MoveCodeTooNew,
        }
    }
}

/// Leaves out most of the steps that differ only in the progress.
#[derive(Default)]
pub(super) struct Pace(Option<Instant>);

impl Pace {
    fn admits(&mut self, is_mere_progress: bool) -> bool {
        let is_soon = self.0.is_some_and(|last| last.elapsed() < PROGRESS_PAUSE);
        if is_mere_progress && is_soon {
            return false;
        }
        self.0 = Some(Instant::now());
        true
    }
}

/// The old device.
impl App {
    /// The event about a change of the outgoing move, unless it is not worth one.
    pub(super) fn move_event(
        messenger: &Messenger,
        pace: &mut Pace,
        last: &mut Option<MoveDto>,
    ) -> Option<AppEvent> {
        let state = messenger.outgoing_move().map(MoveDto::from);
        let is_mere_progress = match (&state, &*last) {
            (Some(state), Some(last)) => {
                (state.phase, state.problem) == (last.phase, last.problem)
                    && state.done < state.total
            }
            _ => false,
        };
        if !pace.admits(is_mere_progress) {
            return None;
        }
        *last = state;
        Some(AppEvent::Move { state })
    }

    /// The move that is going on, or the last one if it has failed.
    pub(crate) fn outgoing_move(&self) -> Result<Option<MoveDto>, Code> {
        Ok(self.messenger()?.outgoing_move().map(Into::into))
    }

    /// Whether the text is a code for a move. Nothing is done with it yet.
    pub(crate) fn check_move_code(text: &str) -> Result<(), Code> {
        text.parse::<MoveCode>()?;
        Ok(())
    }

    pub(crate) async fn start_move(&self, text: &str) -> Result<(), Code> {
        let code: MoveCode = text.parse()?;
        Ok(self.messenger()?.start_move(&code).await?)
    }

    pub(crate) async fn cancel_move(&self) -> Result<(), Code> {
        Ok(self.messenger()?.cancel_move().await?)
    }

    /// Makes this device the one of the profile again and opens it anew.
    pub(crate) async fn take_back(self: &Arc<Self>) -> Result<(), Code> {
        let _changing = self.changing.lock().await;
        self.messenger()?.take_back(RECORD).await?;
        self.close_messenger().await;
        match self.open().await {
            Ok(_) => Ok(()),
            Err(code) => {
                self.set_status(Status::Failed { code });
                Err(code.into())
            }
        }
    }

    /// Deletes everything from this device after the profile has moved away.
    pub(crate) async fn erase(&self) -> Result<(), Code> {
        let _changing = self.changing.lock().await;
        if !self.messenger()?.is_locked() {
            // The only copy may be here.
            return Err(Failure::Internal.into());
        }
        self.close_messenger().await;
        let (folder, storage) = (self.profile_folder()?, self.storage.clone());
        let erased = spawn_blocking(move || folder.erase(storage.as_ref())).await;
        match erased.map_err(|_| Failure::Internal)? {
            Ok(()) => {
                self.set_status(Status::New);
                Ok(())
            }
            Err(code) => {
                // The next start goes on with it.
                self.set_status(Status::Failed { code });
                Err(code.into())
            }
        }
    }
}

/// The new device.
impl App {
    fn set_arrival(&self, state: ArrivalDto) {
        let mut known = self.state();
        let Some(receiving) = &mut known.receiving else {
            return;
        };
        receiving.state = state.clone();
        drop(known);
        (self.report)(AppEvent::Arrival { state: Some(state) });
    }

    /// The arrival of a profile, if this device waits for one.
    pub(crate) fn arrival(&self) -> Option<ArrivalDto> {
        self.state().receiving.as_ref().map(|r| r.state.clone())
    }

    /// Begins to wait for a profile.
    pub(crate) async fn prepare_arrival(self: &Arc<Self>) -> Result<(), Code> {
        let _changing = self.changing.lock().await;
        if self.status() != Status::New {
            return Err(Failure::Internal.into());
        }
        if self.state().receiving.is_none() {
            // Tells the user at once if it cannot work.
            let arrival = self.open_arrival().await?;
            self.begin_arrival(Some(arrival));
        }
        Ok(())
    }

    /// Goes on with a profile that had begun to arrive when the app ended.
    pub(super) async fn resume_arrival(self: &Arc<Self>) {
        let Ok(folder) = self.profile_folder() else {
            return;
        };
        let is_arriving = spawn_blocking(move || folder.is_arriving()).await;
        if matches!(is_arriving, Ok(Ok(true))) {
            self.begin_arrival(None);
        }
    }

    fn begin_arrival(self: &Arc<Self>, arrival: Option<Arc<Arrival>>) {
        let state = ArrivalDto {
            phase: ArrivalPhaseDto::Waiting,
            from: None,
            done: 0,
            total: 0,
            problem: None,
        };
        self.state().receiving = Some(Receiving {
            arrival: arrival.clone(),
            state: state.clone(),
            task: None,
        });
        self.set_arrival(state);
        let task = tokio::spawn(self.clone().receive_profile(arrival)).abort_handle();
        if let Some(receiving) = &mut self.state().receiving {
            receiving.task = Some(task);
        }
    }

    async fn open_arrival(&self) -> Result<Arc<Arrival>, Code> {
        let (folder, storage) = (self.profile_folder()?, self.storage.clone());
        let network = self.options.network();
        let prepare = move || folder.prepare_arrival(storage.as_ref(), network);
        let config = spawn_blocking(prepare).await;
        let config = config.map_err(|_| Failure::Internal)??;
        Ok(Arc::new(Arrival::open(config).await?))
    }

    /// Waits until a profile has arrived and opens it.
    async fn receive_profile(self: Arc<Self>, mut opened: Option<Arc<Arrival>>) {
        loop {
            let arrival = match opened.take() {
                Some(arrival) => Ok(arrival),
                None => self.open_arrival().await,
            };
            if let Ok(arrival) = arrival {
                if let Some(receiving) = &mut self.state().receiving {
                    receiving.arrival = Some(arrival.clone());
                }
                let result = self.receive_over(&arrival).await;
                if let Some(receiving) = &mut self.state().receiving {
                    receiving.arrival = None;
                }
                match result {
                    Ok(arrived) => {
                        if self.settle(&arrival, arrived).await {
                            return;
                        }
                    }
                    Err(_) => arrival.close().await,
                }
            }
            if let Some(mut state) = self.arrival() {
                state.phase = ArrivalPhaseDto::Waiting;
                state.problem = Some(MoveProblemDto::Storage);
                self.set_arrival(state);
            }
            sleep(STORAGE_PAUSE).await;
        }
    }

    async fn receive_over(&self, arrival: &Arrival) -> Result<Arrived, connect_messenger::Error> {
        let mut states = arrival.state();
        let mut pace = Pace::default();
        let show = async {
            loop {
                let state = ArrivalDto::from(&*states.borrow_and_update());
                let last = self.arrival();
                let is_mere_progress = last.is_some_and(|last| {
                    (last.phase, last.problem) == (state.phase, state.problem)
                        && last.from == state.from
                        && state.done < state.total
                });
                if pace.admits(is_mere_progress) {
                    self.set_arrival(state);
                }
                if states.changed().await.is_err() {
                    // Never while the arrival exists.
                    std::future::pending::<()>().await;
                }
            }
        };
        select! {
            arrived = arrival.receive() => arrived,
            () = show => unreachable!("it runs until it is dropped"),
        }
    }

    /// Makes the arrived profile the one of this device. Returns `false` if that
    /// failed, so that it has to arrive again. The old device keeps the key until it
    /// hears that all is well.
    async fn settle(self: &Arc<Self>, arrival: &Arrival, arrived: Arrived) -> bool {
        // Whoever cancels holds it too, so either the profile is here or it is not.
        let _changing = self.changing.lock().await;
        let Arrived {
            profile,
            record,
            store,
            conn,
            ..
        } = arrived;
        let Ok(folder) = self.profile_folder() else {
            return false;
        };
        let (storage, kept) = (self.storage.clone(), record.clone());
        let keep = move || folder.keep_arrived(storage.as_ref(), profile, &kept, store);
        if !matches!(spawn_blocking(keep).await, Ok(Ok(()))) {
            drop(conn);
            arrival.close().await;
            return false;
        }
        conn.confirm(&record).await;
        arrival.close().await;
        self.state().receiving = None;
        let status = match self.open().await {
            Ok(true) => return true,
            Ok(false) => Status::Failed {
                code: Failure::Internal,
            },
            Err(code) => Status::Failed { code },
        };
        self.set_status(status);
        true
    }

    /// A new code for the old device. The one before stops working.
    pub(crate) async fn move_code(&self) -> Result<MoveCodeDto, Code> {
        let arrival = self.current_arrival().ok_or(Failure::Network)?;
        let _ = arrival.wait_for_relay(RELAY_PATIENCE).await;
        let code = arrival.new_code(CODE_LIFETIME)?;
        Ok(MoveCodeDto {
            text: code.to_text(),
            expires_at: now().saturating_add(CODE_LIFETIME.as_secs()),
        })
    }

    /// The device that waits for a profile, if it does.
    pub(super) fn current_arrival(&self) -> Option<Arc<Arrival>> {
        self.state().receiving.as_ref()?.arrival.clone()
    }

    /// Gives up the arrival and deletes what has come so far.
    pub(crate) async fn cancel_arrival(&self) -> Result<(), Code> {
        let _changing = self.changing.lock().await;
        self.stop_arrival().await;
        if self.status() != Status::New {
            // It was faster.
            return Err(Failure::Internal.into());
        }
        let (folder, storage) = (self.profile_folder()?, self.storage.clone());
        let forgotten = spawn_blocking(move || folder.forget_arrival(storage.as_ref())).await;
        forgotten.map_err(|_| Failure::Internal)??;
        (self.report)(AppEvent::Arrival { state: None });
        Ok(())
    }

    /// Stops waiting. What has come so far stays.
    pub(super) async fn stop_arrival(&self) {
        let receiving = self.state().receiving.take();
        if let Some(Receiving { arrival, task, .. }) = receiving {
            if let Some(task) = task {
                task.abort();
            }
            if let Some(arrival) = arrival {
                arrival.close().await;
            }
        }
    }
}
