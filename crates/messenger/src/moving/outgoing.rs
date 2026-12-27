//! The old device: sends the profile away and then lets go of it.

use std::{
    collections::HashSet,
    path::PathBuf,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use connect_core::{
    content_store::{ContentHash, ContentStore},
    identity::{DeviceRecord, RecordDecision},
    move_secret::MoveSecret,
};
use connect_net::{CloseReason, ConnectError, MoveConnection, MoveSender, PeerAddress};
use connect_store::{SCHEMA_VERSION, Store};
use serde::{Deserialize, Serialize};
use tokio::{
    select,
    sync::Notify,
    task::spawn_blocking,
    time::{sleep, timeout},
};

use super::{
    Answer, Blob, Broken, Hello, Listing, MoveCode, MoveProblem, MoveProgress, PART_LEN, Refusal,
    ReleasedKey, Reply, Request, VERSION, encode, hear, tell,
};
use crate::{
    Error, Event, Messenger,
    context::{Context, now},
    files,
    protocol::{self, Message},
    snapshot::{Snapshot, StoredFile, find_files},
};

/// The device pauses when no more than this is missing on the new one. It takes a
/// few seconds even on a slow connection.
const SMALL_REST: u64 = 16 * 1024 * 1024;

/// If ever more arrives, the device pauses all the same after so many listings.
const MAX_ROUNDS: usize = 5;

const FIRST_PAUSE: Duration = Duration::from_secs(1);
const LONGEST_PAUSE: Duration = Duration::from_secs(30);

/// How often a waiting transfer looks whether the call is over.
const CALL_LOOK: Duration = Duration::from_millis(500);

/// How far the move to a new device is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MovePhase {
    /// There is no connection to the new device yet, or not any more.
    Connecting,
    /// The content is being copied. This device works as always.
    Copying,
    /// The rest is copied and checked. This device has paused: it neither sends nor
    /// receives messages and accepts no changes. If the move fails now, it goes on
    /// as before.
    Finishing,
    /// The profile was given away, and the new device has not confirmed yet. This
    /// device stays paused. The move cannot be cancelled any more; see
    /// [`Messenger::take_back`].
    HandingOver,
    /// The move is over without success, for the reason in
    /// [`MoveState::problem`]. This device works as always.
    Failed,
}

/// The move to a new device, as an interface shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MoveState {
    /// How far it is.
    pub phase: MovePhase,
    /// How much is on the new device.
    pub progress: MoveProgress,
    /// Why it does not go on at the moment.
    pub problem: Option<MoveProblem>,
}

/// What the database remembers about a move.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Outgoing {
    /// The text form of the new device's address.
    address: String,
    secret: MoveSecret,
    /// The new device may have the key of the profile. From here on this device must
    /// not act for the profile.
    pub(crate) is_released: bool,
}

impl Outgoing {
    pub(crate) fn read(store: &Store) -> Result<Option<Self>, Error> {
        let Some(bytes) = store.outgoing_move()? else {
            return Ok(None);
        };
        let damaged = connect_store::StoreError::Damaged;
        Ok(Some(postcard::from_bytes(&bytes).map_err(|_| damaged)?))
    }

    fn save(&self, store: &mut Store) -> Result<(), Error> {
        let bytes = zeroize::Zeroizing::new(encode(self));
        Ok(store.save_outgoing_move(&bytes)?)
    }

    fn address(&self) -> Option<PeerAddress> {
        self.address.parse().ok()
    }
}

/// What the messenger keeps about moves while it runs.
#[derive(Default)]
pub(crate) struct Moves {
    /// The note in the database has changed.
    changed: Notify,
    /// The network may be better now.
    retry: Notify,
    state: Mutex<Option<MoveState>>,
    /// The owner has taken the profile back. Nothing may be sent any more, and the
    /// messenger has to be started again with the new record.
    is_taken_back: AtomicBool,
    #[cfg(test)]
    pub(crate) checkpoint: super::Checkpoint,
}

impl Moves {
    pub(crate) fn retry(&self) {
        self.retry.notify_one();
    }

    fn state(&self) -> Option<MoveState> {
        *self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Context {
    fn set_move(&self, state: Option<MoveState>) {
        let known = &self.moves.state;
        let mut known = known.lock().unwrap_or_else(PoisonError::into_inner);
        if std::mem::replace(&mut *known, state) != state {
            drop(known);
            self.reporter.report(Event::MoveChanged);
        }
    }

    fn change_move(&self, change: impl FnOnce(&mut MoveState)) {
        if let Some(mut state) = self.moves.state() {
            change(&mut state);
            self.set_move(Some(state));
        }
    }

    /// Reads the note and pauses the messenger accordingly.
    async fn stored_move(&self) -> Result<Option<Outgoing>, Error> {
        let stored = self.db.run(|store| Outgoing::read(store)).await??;
        let is_released = stored.as_ref().is_some_and(|stored| stored.is_released);
        // Without the note this device would act again, but its record is outdated.
        let is_taken_back = self.moves.is_taken_back.load(Ordering::Relaxed);
        self.is_held.send_replace(is_released || is_taken_back);
        Ok(stored)
    }

    /// Leaves all contacts and refuses changes, and returns when nothing is going on
    /// any more.
    async fn pause(&self) {
        while self.calls.current().is_some() {
            sleep(CALL_LOOK).await;
        }
        self.is_held.send_replace(true);
        // The sender lives as long as this context.
        let _ = self.is_quiet.subscribe().wait_for(|quiet| *quiet).await;
    }
}

impl Messenger {
    /// Begins to move the profile to the new device that shows `code`. Ask the owner
    /// first: whoever holds that device will be the owner.
    ///
    /// It goes on in the background, and after a restart by itself.
    /// [`Event::MoveChanged`] tells how it is going. At the end this messenger
    /// [locks](Event::Locked).
    ///
    /// If there is a move already, a new code of the same device continues it, for
    /// example because the device has another address now. A code of another device
    /// begins from the start.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Moving`] if the profile was given to another device already,
    /// [`Error::Locked`], or another [`Error`].
    pub async fn start_move(&self, code: &MoveCode) -> Result<(), Error> {
        if self.is_locked() {
            return Err(Error::Locked);
        }
        let node = code.address.node();
        let mut outgoing = Outgoing {
            address: code.address.to_string(),
            secret: code.secret.clone(),
            is_released: false,
        };
        let save = move |store: &mut Store| {
            if let Some(known) = Outgoing::read(store)?
                && known.is_released
            {
                if known.address().is_none_or(|known| known.node() != node) {
                    return Err(Error::Moving);
                }
                outgoing.is_released = true;
            }
            outgoing.save(store)?;
            Ok(outgoing.is_released)
        };
        let is_released = self.context.db.run(save).await??;
        self.context.show_move(is_released);
        self.context.moves.changed.notify_one();
        Ok(())
    }

    /// Gives up a move. This device keeps the profile, and the new one cannot use
    /// what it has got.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Moving`] if the profile was given away already, so that it is
    /// too late, or another [`Error`].
    pub async fn cancel_move(&self) -> Result<(), Error> {
        if self.is_locked() {
            return Err(Error::Locked);
        }
        let forget = |store: &mut Store| {
            if Outgoing::read(store)?.is_some_and(|known| known.is_released) {
                return Err(Error::Moving);
            }
            Ok(store.forget_outgoing_move()?)
        };
        self.context.db.run(forget).await??;
        self.context.set_move(None);
        self.context.moves.changed.notify_one();
        Ok(())
    }

    /// The move that is going on, or the last one if it has failed.
    #[must_use]
    pub fn outgoing_move(&self) -> Option<MoveState> {
        self.context.moves.state()
    }

    /// Makes this device the one of the profile again, although the profile was given
    /// away. It is the way out if the new device is lost or broken before it has
    /// confirmed.
    ///
    /// Ask the owner first whether the profile is open on the new device: if it is,
    /// both devices act for the profile until the new one learns about this and
    /// locks.
    ///
    /// The new record is stored as the setting `record_setting` and returned. Stop
    /// this messenger afterwards and start another one with it.
    ///
    /// # Errors
    ///
    /// Returns [`Error::NoMove`] if the profile was not given away, [`Error::Locked`]
    /// if the new device has confirmed, or another [`Error`].
    pub async fn take_back(&self, record_setting: &'static str) -> Result<DeviceRecord, Error> {
        if self.is_locked() {
            return Err(Error::Locked);
        }
        let context = self.context.clone();
        let take = move |store: &mut Store| {
            if !Outgoing::read(store)?.is_some_and(|known| known.is_released) {
                return Err(Error::NoMove);
            }
            let own = &context.record;
            let newer = store.superseding_record()?;
            if newer.is_some_and(|newer| own.evaluate(&newer) == RecordDecision::Replace) {
                return Err(Error::Locked);
            }
            // The new device may have signed the next generation. Like the record
            // after a restored backup, this one is newer than all that came before.
            let taken = own.generation().saturating_add(1);
            let (key, node) = (&context.profile, own.node());
            let record = DeviceRecord::issue_after_restore(key, node, taken, 0, now())
                .map_err(|_| Error::Moving)?;
            // In this order: a crash in between leaves a device that can take the
            // profile back once more.
            store.set_setting(record_setting, &record.encode())?;
            store.announce_device()?;
            store.forget_outgoing_move()?;
            context.moves.is_taken_back.store(true, Ordering::Relaxed);
            Ok(record)
        };
        let record = self.context.db.run(take).await?;
        self.context.moves.changed.notify_one();
        record
    }
}

/// Why an attempt has ended without success.
enum Stop {
    Broken(Broken),
    Unreachable,
    Refused(Refusal),
}

impl From<Broken> for Stop {
    fn from(broken: Broken) -> Self {
        Self::Broken(broken)
    }
}

impl Stop {
    fn problem(&self) -> MoveProblem {
        match self {
            Self::Broken(broken) => broken.problem(),
            Self::Unreachable => MoveProblem::Unreachable,
            Self::Refused(Refusal::Code) => MoveProblem::CodeRefused,
            Self::Refused(Refusal::Outdated) => MoveProblem::NewDeviceOutdated,
        }
    }
}

/// Carries out the move that the database names, as long as the messenger runs.
pub(crate) async fn drive(context: Arc<Context>) {
    let mut pause = FIRST_PAUSE;
    loop {
        if context.moves.is_taken_back.load(Ordering::Relaxed) {
            return;
        }
        let outgoing = match context.stored_move().await {
            Ok(Some(outgoing)) => outgoing,
            Ok(None) => {
                context.moves.changed.notified().await;
                pause = FIRST_PAUSE;
                continue;
            }
            Err(Error::Stopped) => return,
            Err(error) => {
                context.report_failure(&error);
                sleep(LONGEST_PAUSE).await;
                continue;
            }
        };
        let is_released = outgoing.is_released;
        context.show_move(is_released);

        let stop = select! {
            result = attempt(&context, &outgoing) => match result {
                Ok(record) => return context.lock(record).await,
                Err(stop) => stop,
            },
            () = context.moves.changed.notified() => {
                pause = FIRST_PAUSE;
                continue;
            }
        };
        let problem = stop.problem();
        if let Stop::Broken(Broken::Own(error)) = &stop {
            context.report_failure(error);
        }
        #[cfg(test)]
        context.moves.checkpoint.pass(super::Step::Stopped).await;
        // The attempt may have come to the point of no return.
        let is_released = match context.stored_move().await {
            Ok(Some(stored)) => stored.is_released,
            _ => continue,
        };
        if problem == MoveProblem::CodeRefused && !is_released {
            let forget = move |store: &mut Store| {
                // The owner may have read another code in the meantime.
                let is_same = Outgoing::read(store)?.is_some_and(|stored| stored == outgoing);
                if is_same {
                    store.forget_outgoing_move()?;
                }
                Ok::<_, Error>(is_same)
            };
            if !matches!(context.db.run(forget).await, Ok(Ok(true))) {
                continue;
            }
            context.change_move(|state| {
                state.phase = MovePhase::Failed;
                state.problem = Some(problem);
            });
            continue;
        }
        if context
            .moves
            .state()
            .is_some_and(|s| s.phase != MovePhase::Connecting)
        {
            // There was a connection, so the next one is probably near.
            pause = FIRST_PAUSE;
        }
        context.change_move(|state| {
            state.phase = resting_phase(is_released);
            state.problem = Some(problem);
        });
        select! {
            () = sleep(pause) => pause = (pause * 2).min(LONGEST_PAUSE),
            () = context.moves.retry.notified() => pause = FIRST_PAUSE,
            () = context.moves.changed.notified() => pause = FIRST_PAUSE,
        }
    }
}

fn resting_phase(is_released: bool) -> MovePhase {
    if is_released {
        MovePhase::HandingOver
    } else {
        MovePhase::Connecting
    }
}

impl Context {
    /// Shows that there is a move, and keeps the last problem until it is over.
    fn show_move(&self, is_released: bool) {
        let known = self.moves.state();
        let known = known.filter(|state| state.phase != MovePhase::Failed);
        self.set_move(Some(MoveState {
            phase: resting_phase(is_released),
            progress: known.map(|state| state.progress).unwrap_or_default(),
            problem: known.and_then(|state| state.problem),
        }));
    }
}

/// Connects to the new device and does all that is left to do. Returns the record
/// with which the new device has taken over.
async fn attempt(context: &Arc<Context>, outgoing: &Outgoing) -> Result<DeviceRecord, Stop> {
    let address = outgoing.address().ok_or(Broken::Protocol)?;
    let endpoint = &context.network().map_err(Broken::from)?.endpoint;
    let mut conn = match endpoint.connect_to_move(&address).await {
        Ok(conn) => conn,
        Err(ConnectError::Closed(CloseReason::IncompatibleVersion)) if outgoing.is_released => {
            return ask_for_record(context, &address).await;
        }
        Err(_) => return Err(Stop::Unreachable),
    };
    let greeting = timeout(context.patience, greet(context, &mut conn, outgoing)).await;
    greeting.map_err(|_| Stop::Unreachable)??;

    let mut giver = Giver {
        context,
        conn,
        known: HashSet::new(),
    };
    if !outgoing.is_released {
        context.change_move(|state| {
            state.phase = MovePhase::Copying;
            state.problem = None;
        });
        #[cfg(test)]
        context.moves.checkpoint.pass(super::Step::Welcomed).await;
        for _ in 0..MAX_ROUNDS {
            if giver.give(false).await? <= SMALL_REST {
                break;
            }
        }
        context.pause().await;
        context.change_move(|state| state.phase = MovePhase::Finishing);
        #[cfg(test)]
        context.moves.checkpoint.pass(super::Step::Paused).await;
    }
    giver.give(true).await?;
    #[cfg(test)]
    context.moves.checkpoint.pass(super::Step::Finished).await;
    release(context, outgoing).await?;
    context.change_move(|state| {
        state.phase = MovePhase::HandingOver;
        state.problem = None;
    });
    #[cfg(test)]
    context.moves.checkpoint.pass(super::Step::Released).await;
    let key = ReleasedKey(*context.profile.secret_bytes());
    let frame = zeroize::Zeroizing::new(encode(&Answer::Release(key)));
    let mut conn = giver.conn;
    conn.send(&frame).await.map_err(Broken::from)?;
    #[cfg(test)]
    context.moves.checkpoint.pass(super::Step::KeySent).await;

    let Request::Taken { record } = hear(conn.split().1).await? else {
        return Err(Broken::Protocol.into());
    };
    let record = newer_record(context, &address, &record).ok_or(Broken::Protocol)?;
    conn.close();
    Ok(record)
}

async fn greet(
    context: &Context,
    conn: &mut MoveConnection,
    outgoing: &Outgoing,
) -> Result<(), Stop> {
    let hello = Hello {
        version: VERSION,
        schema: SCHEMA_VERSION,
        secret: outgoing.secret.clone(),
        record: context.record.encode(),
        name: context.name(),
    };
    tell(conn, &hello).await?;
    match hear(conn.split().1).await? {
        Reply::Welcome => Ok(()),
        Reply::Refused(refusal) => Err(Stop::Refused(refusal)),
    }
}

/// The step after which this device does not act for the profile any more. The note
/// is on the disk when this returns.
async fn release(context: &Context, outgoing: &Outgoing) -> Result<(), Broken> {
    let address = outgoing.address.clone();
    let save = move |store: &mut Store| {
        // The owner may have cancelled a moment ago.
        let known = Outgoing::read(store)?.filter(|known| known.address == address);
        let mut known = known.ok_or(Error::NoMove)?;
        known.is_released = true;
        known.save(store)
    };
    match context.db.run(save).await? {
        Err(Error::NoMove) => Err(Broken::Connection),
        saved => Ok(saved?),
    }
}

/// The record in `bytes`, if it proves that the profile is on the new device.
fn newer_record(context: &Context, address: &PeerAddress, bytes: &[u8]) -> Option<DeviceRecord> {
    let record = DeviceRecord::decode(bytes).ok()?;
    let is_newer = context.record.evaluate(&record) == RecordDecision::Replace;
    (is_newer && record.node() == address.node()).then_some(record)
}

/// The new device does not wait any more, probably because it has the profile and its
/// confirmation was lost. Then it answers like everyone else who knows a newer
/// record.
async fn ask_for_record(context: &Context, address: &PeerAddress) -> Result<DeviceRecord, Stop> {
    let ask = async {
        let endpoint = &context.network().map_err(Broken::from)?.endpoint;
        let conn = endpoint.connect(address).await;
        let conn = conn.map_err(|_| Stop::Unreachable)?;
        loop {
            let bytes = conn.recv_message().await.map_err(Broken::from)?;
            if let Ok(Some(Message::Outdated(protocol::Outdated { record }))) =
                Message::decode(&bytes)
            {
                let record = newer_record(context, address, &record);
                return Ok(record.ok_or(Broken::Protocol)?);
            }
        }
    };
    let answer = timeout(context.patience * 2, ask).await;
    answer.unwrap_or(Err(Stop::Unreachable))
}

/// Sends the content over one connection.
struct Giver<'a> {
    context: &'a Arc<Context>,
    conn: MoveConnection,
    /// Pieces that the new device has stored.
    known: HashSet<ContentHash>,
}

impl Giver<'_> {
    /// Lists everything and sends what is asked for. Returns how many bytes were
    /// missing.
    async fn give(&mut self, is_final: bool) -> Result<u64, Broken> {
        let context = self.context;
        let known = std::mem::take(&mut self.known);
        let settings = context.device_settings;
        let take = move |store: &mut Store| {
            Snapshot::take(store, settings, |hash, _| known.contains(hash))
        };
        let Snapshot { pieces, files } = context.db.run(take).await??;
        let find = move |store: &mut ContentStore| find_files(store, files);
        let files = context.files.run(find).await?;
        let listing = Listing {
            is_final,
            pieces: pieces
                .iter()
                .map(|piece| Blob {
                    hash: piece.hash,
                    len: piece.len,
                })
                .collect(),
            files: files
                .iter()
                .map(|file| Blob {
                    hash: file.hash,
                    len: file.len,
                })
                .collect(),
        };
        let total = listing.total();
        let bytes = encode(&listing);
        let len = bytes.len() as u64;
        tell(&mut self.conn, &Answer::Listing { len }).await?;
        let (sender, receiver) = self.conn.split();
        send_parts(sender, &bytes).await?;

        let mut missing = 0;
        let mut done = 0;
        let report = |done: u64| {
            let progress = MoveProgress {
                done: done.min(total),
                total,
            };
            context.change_move(|state| state.progress = progress);
        };
        loop {
            match hear(receiver).await? {
                Request::Missing { bytes } => {
                    missing = bytes;
                    done = total.saturating_sub(bytes);
                    report(done);
                }
                Request::Piece { index } => {
                    let piece = pieces.get(index as usize).ok_or(Broken::Protocol)?;
                    let bytes = piece.content.as_ref().ok_or(Broken::Protocol)?;
                    send_parts(sender, bytes).await?;
                    sender.send(&encode(&Answer::End)).await?;
                    done += piece.len;
                    report(done);
                }
                Request::File { index, offset } => {
                    let file = files.get(index as usize).ok_or(Broken::Protocol)?;
                    let sent = |part| {
                        done += part;
                        report(done);
                    };
                    send_file(context, sender, file, offset, sent).await?;
                }
                Request::Complete => break,
                Request::Taken { .. } => return Err(Broken::Protocol),
            }
        }
        report(total);
        self.known = pieces.iter().map(|piece| piece.hash).collect();
        Ok(missing)
    }
}

async fn send_parts(sender: &mut MoveSender, content: &[u8]) -> Result<(), Broken> {
    for part in content.chunks(PART_LEN as usize) {
        sender.send(&encode(&Answer::Part(part.to_vec()))).await?;
    }
    Ok(())
}

/// Sends a file from `offset` on, or says that it cannot be read.
async fn send_file(
    context: &Context,
    sender: &mut MoveSender,
    file: &StoredFile,
    mut offset: u64,
    mut sent: impl FnMut(u64),
) -> Result<(), Broken> {
    while offset < file.len {
        // A call needs the whole connection to the network.
        while context.calls.current().is_some() {
            sleep(CALL_LOOK).await;
        }
        let path: PathBuf = file.path.clone();
        let read = spawn_blocking(move || files::read_part(&path, offset, PART_LEN)).await;
        let part = read.ok().and_then(Result::ok).unwrap_or_default();
        if part.is_empty() {
            return Ok(sender.send(&encode(&Answer::Unavailable)).await?);
        }
        let len = part.len() as u64;
        sender.send(&encode(&Answer::Part(part))).await?;
        offset += len;
        sent(len);
        #[cfg(test)]
        context.moves.checkpoint.pass(super::Step::PartSent).await;
    }
    Ok(sender.send(&encode(&Answer::End)).await?)
}
