//! What the app does, without any window. The commands in [`crate::commands`]
//! only pass on to this.

pub(crate) mod backup;
pub(crate) mod export;
pub(crate) mod groups;
mod handover;
pub(crate) mod moving;
mod network;
pub(crate) mod notice;
pub(crate) mod password;
pub(crate) mod scheduled;
pub(crate) mod shelf;
pub(crate) mod stickers;
pub(crate) mod voice;

use std::{
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak, atomic::AtomicBool},
    time::{Duration, Instant},
};

use connect_core::{content_store::ContentHash, identity::ProfileId, invite::Invite};
use connect_messenger::{
    CallState, Draft, Error, Event, Events, IncomingFile, Messenger, call::Call,
};
use connect_net::{Bootstrap, RelayState, Relays};
use connect_store::{ContactState, MessageRef, Period, Position, Store};
use tokio::{
    sync::Notify,
    task::{AbortHandle, spawn_blocking},
    time::{sleep, timeout},
};

use crate::{
    calls::Devices,
    dto::{
        AppEvent, CallDevicesDto, CallDto, CallQualityDto, CallsDto, DeviceKindDto, DraftDto,
        FoundDto, InviteDto, InviteKindDto, MessageDto, NetworkState, Overview, PageStartDto,
        PickedFile, PrivacyDto, ReadInviteDto, ReferenceDto, SettingsDto, Status, hex, now,
        parse_call, parse_hash, parse_message, parse_profile, photo_id,
    },
    error::{Code, Failure},
    files::{self, Paths},
    options::Options,
    profile::{Folder, NAME, Profile},
    secrets::SecretStorage,
    voice::{Recording, microphone::Open},
};

/// How long a relay may take before the user hears that something is in the way.
const RELAY_PATIENCE: Duration = Duration::from_secs(20);
/// Between two looks at a relay that works.
const RELAY_PAUSE: Duration = Duration::from_secs(10);
/// Switching between windows does not start new attempts more often than this.
const RETRY_PAUSE: Duration = Duration::from_secs(15);
/// The user has closed the window, so contacts who do not answer are left.
const STOP_PATIENCE: Duration = Duration::from_secs(10);
/// Messages found at once.
const FOUND_LEN: usize = 50;
/// More than anyone reads through.
const MAX_WAITING_SHOWN: usize = 200;
/// Calls of the history read at once.
const CALLS_LEN: usize = 50;

type Report = Box<dyn Fn(AppEvent) + Send + Sync>;

struct Running {
    messenger: Messenger,
    tasks: Vec<AbortHandle>,
}

struct State {
    status: Status,
    network: NetworkState,
    running: Option<Running>,
    /// Kept so that the folder stays locked, and for creating the profile.
    folder: Option<Arc<Folder>>,
    opened_invite: Option<String>,
    opened_talk: Option<String>,
    last_retry: Option<Instant>,
    last_seen: shelf::LastSeen,
    /// The media that were given to the devices last. One call can have several in a
    /// row, if its connection broke before anything was heard.
    served: Weak<Call>,
    backup: backup::Pending,
    /// A profile on its way to this device.
    receiving: Option<moving::Receiving>,
    /// Contacts are not told that the owner is writing. Kept here, because it
    /// is asked at every key.
    hides_typing: bool,
    /// The relays that the running messenger was started with.
    relays: Relays,
    /// The keys are sealed with a password.
    is_protected: bool,
    /// The app runs, and the password has to be entered again to see it.
    is_covered: bool,
}

/// The app without its window.
pub(crate) struct App {
    options: Options,
    folder: PathBuf,
    storage: Arc<dyn SecretStorage>,
    /// Nothing if this app cannot make calls.
    devices: Option<Arc<dyn Devices>>,
    /// Where the devices have none for voice messages.
    microphone: OnceLock<Open>,
    recording: Mutex<Option<Recording>>,
    report: Report,
    paths: Paths,
    /// The file of somebody's code that is being looked at.
    incoming: Mutex<Option<IncomingFile>>,
    state: Mutex<State>,
    /// Held while a profile is opened, created or closed.
    changing: tokio::sync::Mutex<()>,
    /// Held while the list of scheduled messages is read and written back.
    scheduling: tokio::sync::Mutex<()>,
    /// Held while the group for saved messages is looked for and made.
    saving: tokio::sync::Mutex<()>,
    /// The list has changed.
    rescheduled: Notify,
    /// Whether somebody can see the interface.
    is_visible: AtomicBool,
    /// Something has changed that may be news.
    changed: Notify,
}

impl App {
    /// `folder` is where the profile is. `report` tells the interface about
    /// changes. Nothing happens before [`start`](Self::start).
    pub(crate) fn new(
        mut options: Options,
        folder: PathBuf,
        storage: Arc<dyn SecretStorage>,
        devices: Option<Arc<dyn Devices>>,
        report: impl Fn(AppEvent) + Send + Sync + 'static,
    ) -> Arc<Self> {
        let state = State {
            status: Status::Starting,
            network: NetworkState::Connecting,
            running: None,
            folder: None,
            opened_invite: options.invite.take(),
            opened_talk: None,
            last_retry: None,
            last_seen: shelf::LastSeen::new(),
            served: Weak::new(),
            backup: backup::Pending::default(),
            receiving: None,
            hides_typing: false,
            relays: options.relays.clone(),
            is_protected: false,
            is_covered: false,
        };
        Arc::new(Self {
            options,
            folder,
            storage,
            devices,
            microphone: OnceLock::new(),
            recording: Mutex::default(),
            report: Box::new(report),
            paths: Paths::default(),
            incoming: Mutex::default(),
            state: Mutex::new(state),
            changing: tokio::sync::Mutex::new(()),
            scheduling: tokio::sync::Mutex::new(()),
            saving: tokio::sync::Mutex::new(()),
            rescheduled: Notify::new(),
            is_visible: AtomicBool::new(true),
            changed: Notify::new(),
        })
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn set_status(&self, status: Status) {
        self.state().status = status;
        (self.report)(AppEvent::Status { status });
    }

    pub(crate) fn status(&self) -> Status {
        let state = self.state();
        if state.is_covered {
            Status::Password
        } else {
            state.status
        }
    }

    pub(crate) fn network(&self) -> NetworkState {
        self.state().network
    }

    fn set_network(&self, network: NetworkState) {
        let before = std::mem::replace(&mut self.state().network, network);
        if before != network {
            (self.report)(AppEvent::Network { network });
        }
    }

    /// Opens the profile, or finds out that there is none yet.
    pub(crate) async fn start(self: &Arc<Self>) {
        let _changing = self.changing.lock().await;
        let status = match self.open().await {
            Ok(true) => return,
            Ok(false) => Status::New,
            Err(Failure::PasswordNeeded) => {
                self.state().is_protected = true;
                Status::Password
            }
            Err(code) => Status::Failed { code },
        };
        if status == Status::New {
            self.resume_arrival().await;
        }
        self.set_status(status);
    }

    /// Returns `false` if no profile was created yet.
    async fn open(self: &Arc<Self>) -> Result<bool, Failure> {
        let (path, storage) = (self.folder.clone(), self.storage.clone());
        let known = self.state().folder.clone();
        let opened = spawn_blocking(move || {
            let folder = match known {
                Some(folder) => folder,
                None => Arc::new(Folder::open(path)?),
            };
            let profile = folder.load(storage.as_ref());
            Ok::<_, Failure>((folder, profile))
        });
        let (folder, profile) = opened.await.map_err(|_| Failure::Internal)??;
        // The folder stays taken while the password is asked for.
        if matches!(profile, Ok(_) | Err(Failure::PasswordNeeded)) {
            self.state().folder = Some(folder);
        }
        match profile? {
            Some(profile) => self.run(profile).await.map(|()| true),
            None => Ok(false),
        }
    }

    pub(crate) async fn create_profile(self: &Arc<Self>, name: String) -> Result<(), Code> {
        let _changing = self.changing.lock().await;
        if self.status() != Status::New || self.state().receiving.is_some() {
            return Err(Failure::Internal.into());
        }
        let folder = self.profile_folder()?;
        let storage = self.storage.clone();
        let created = spawn_blocking(move || folder.create(storage.as_ref(), &name));
        let profile = created.await.map_err(|_| Failure::Internal)??;
        Ok(self.run(profile).await?)
    }

    async fn run(self: &Arc<Self>, profile: Profile) -> Result<(), Failure> {
        let calls = match self.devices.clone() {
            // A phone has to ask its other half, and that takes a moment.
            Some(devices) => {
                let support = spawn_blocking(move || devices.support()).await;
                Some(support.map_err(|_| Failure::Internal)?)
            }
            None => None,
        };
        let mut config = profile.into_config(self.options.network(), calls);
        if let Some(own) = self.chosen_relays(&config.store) {
            config.network.relays = own;
        }
        self.state().relays = config.network.relays.clone();
        config.network.local_discovery = network::looks_locally(&config.store);
        config.beacon = network::finds_moved(&config.store).then_some(Bootstrap::Public);
        let (messenger, events) = Messenger::start(config).await?;
        let locked = messenger.is_locked();
        self.recall_last_seen(&messenger).await;
        // A failure of the storage is reported where it matters.
        let hides = messenger
            .read(|store| store.setting(shelf::HIDE_TYPING))
            .await;
        self.state().hides_typing = hides.ok().flatten().is_some_and(|value| value == [1]);
        if let Some(devices) = &self.devices {
            devices.attach(&messenger);
        }
        let events = self.clone().pass_on(messenger.clone(), events);
        let events = tokio::spawn(events).abort_handle();
        let relay = tokio::spawn(self.clone().watch_relay(messenger.clone())).abort_handle();
        let news = tokio::spawn(self.clone().watch_news(messenger.clone())).abort_handle();
        let later = self.clone().send_scheduled(messenger.clone());
        let later = tokio::spawn(later).abort_handle();
        self.state().running = Some(Running {
            messenger,
            tasks: vec![events, relay, news, later],
        });
        self.set_status(Status::Ready { locked });
        self.tell_background().await;
        Ok(())
    }

    /// Closes everything properly. Afterwards every command fails.
    pub(crate) async fn stop(&self) {
        let _changing = self.changing.lock().await;
        self.stop_arrival().await;
        self.close_messenger().await;
        self.state().folder = None;
    }

    async fn close_messenger(&self) {
        self.cancel_recording();
        let running = self.state().running.take();
        if let Some(Running { messenger, tasks }) = running {
            self.saw_everyone(&messenger).await;
            if timeout(STOP_PATIENCE, messenger.stop()).await.is_err() {
                eprintln!("the messenger did not stop in time");
            }
            for task in tasks {
                task.abort();
            }
            (self.report)(AppEvent::Background { on: false });
        }
    }

    fn profile_folder(&self) -> Result<Arc<Folder>, Failure> {
        self.state().folder.clone().ok_or(Failure::Internal)
    }

    fn messenger(&self) -> Result<Messenger, Code> {
        let state = self.state();
        let running = state.running.as_ref().ok_or(Code::Stopped)?;
        Ok(running.messenger.clone())
    }

    async fn pass_on(self: Arc<Self>, messenger: Messenger, mut events: Events) {
        let (mut move_pace, mut last_move) = (moving::Pace::default(), None);
        while let Some(event) = events.next().await {
            if matches!(
                event,
                Event::ContactsChanged
                    | Event::RequestsChanged
                    | Event::ConversationChanged { .. }
                    | Event::GroupsChanged
                    | Event::GroupChanged { .. }
            ) {
                self.may_have_news();
            }
            let id = |contact: ProfileId| contact.to_string();
            let event = match event {
                Event::ContactsChanged => AppEvent::People,
                Event::RequestsChanged => AppEvent::Requests,
                Event::FollowedInvitesChanged => AppEvent::Followed,
                Event::ConversationChanged { contact } => AppEvent::Conversation {
                    contact: id(contact),
                },
                Event::Presence { contact, online } => {
                    self.saw(&messenger, &[contact]).await;
                    AppEvent::Presence {
                        contact: id(contact),
                        online,
                    }
                }
                Event::Typing { contact } => AppEvent::Typing {
                    contact: id(contact),
                },
                Event::FileProgress {
                    contact,
                    hash,
                    received,
                    size,
                } => AppEvent::Progress {
                    contact: id(contact),
                    hash: hash.to_string(),
                    received,
                    size,
                },
                Event::GroupsChanged => AppEvent::Groups,
                Event::GroupChanged { group } => AppEvent::Group {
                    group: hex(group.as_bytes()),
                },
                Event::GroupFileProgress {
                    group,
                    hash,
                    received,
                    size,
                } => AppEvent::GroupProgress {
                    group: hex(group.as_bytes()),
                    hash: hash.to_string(),
                    received,
                    size,
                },
                Event::DeviceConflict { contact } => AppEvent::DeviceConflict {
                    contact: id(contact),
                },
                Event::Unproven { contact } => AppEvent::Unproven {
                    contact: id(contact),
                },
                Event::UnreadableMessage { contact } => AppEvent::Unreadable {
                    contact: id(contact),
                },
                Event::Call(state) => {
                    self.make_room_for(&state);
                    self.serve_call(&messenger, &state);
                    self.keep_recording(&state);
                    AppEvent::Call { call: state.into() }
                }
                Event::MoveChanged => {
                    let changed = Self::move_event(&messenger, &mut move_pace, &mut last_move);
                    let Some(event) = changed else {
                        continue;
                    };
                    event
                }
                Event::Locked => {
                    self.set_status(Status::Ready { locked: true });
                    self.tell_background().await;
                    continue;
                }
                Event::StorageFailed { reason } => {
                    eprintln!("the storage failed: {reason}");
                    AppEvent::StorageFailed
                }
                // Kinds of events that this version does not know.
                _ => continue,
            };
            (self.report)(event);
        }
    }

    /// Gives the media of a call to the devices as soon as there are some.
    fn serve_call(&self, messenger: &Messenger, state: &CallState) {
        let Some(devices) = &self.devices else {
            return;
        };
        if let Some(media) = messenger.call_media(state.id) {
            let media_now = Arc::downgrade(&media);
            let before = std::mem::replace(&mut self.state().served, media_now.clone());
            if !before.ptr_eq(&media_now) {
                devices.serve(media, state);
            }
        }
        devices.changed(state);
    }

    /// Starts and ends what is kept of a call. The messenger says when the owner
    /// records, after it has told the other side.
    fn keep_recording(self: &Arc<Self>, state: &CallState) {
        let Some(tape) = self.devices.as_ref().and_then(|devices| devices.tape()) else {
            return;
        };
        let is_over = matches!(state.phase, connect_messenger::CallPhase::Ended(_));
        if state.recording.own && !is_over {
            return tape.start();
        }
        let parts = tape.stop();
        if parts.is_empty() {
            return;
        }
        let app = self.clone();
        tokio::spawn(async move {
            if app.save_recording(parts).await.is_err() {
                (app.report)(AppEvent::StorageFailed);
            }
        });
    }

    /// What calls can do here. It does not change while the app runs.
    pub(crate) fn calls(&self) -> CallsDto {
        match &self.devices {
            None => CallsDto::Unavailable,
            Some(devices) if devices.are_imitated() => CallsDto::Imitated,
            Some(devices) if devices.have_screen() => CallsDto::Native,
            Some(_) => CallsDto::Available,
        }
    }

    pub(crate) fn call(&self) -> Result<Option<CallDto>, Code> {
        Ok(self.messenger()?.current_call().map(Into::into))
    }

    pub(crate) fn call_quality(&self, id: &str) -> Result<Option<CallQualityDto>, Code> {
        let media = self.messenger()?.call_media(parse_call(id)?);
        Ok(media.map(|media| media.stats().into()))
    }

    /// Shows the call again, if the devices show it and not the interface.
    pub(crate) fn show_call(&self) {
        if let Some(devices) = &self.devices {
            devices.show();
        }
    }

    /// Leaves room for the video of a call, or takes it back.
    pub(crate) fn place_video(&self, rectangle: Option<[i32; 4]>) {
        if let Some(devices) = &self.devices {
            devices.place_video(rectangle);
        }
    }

    /// Nothing if there is no choice.
    pub(crate) async fn call_devices(&self) -> Option<CallDevicesDto> {
        let devices = self.devices.clone()?;
        // The system may have to ask every device.
        spawn_blocking(move || devices.describe()).await.ok()?
    }

    pub(crate) fn choose_call_device(&self, kind: DeviceKindDto, id: Option<String>) {
        if let Some(devices) = &self.devices {
            devices.choose(kind, id);
        }
    }

    pub(crate) async fn start_call(&self, contact: &str, video: bool) -> Result<(), Code> {
        let messenger = self.messenger()?;
        messenger.start_call(parse_profile(contact)?, video).await?;
        Ok(())
    }

    pub(crate) fn accept_call(&self, id: &str, video: bool) -> Result<(), Code> {
        Ok(self.messenger()?.accept_call(parse_call(id)?, video)?)
    }

    pub(crate) fn end_call(&self, id: &str) -> Result<(), Code> {
        Ok(self.messenger()?.end_call(parse_call(id)?)?)
    }

    pub(crate) fn set_call_muted(&self, id: &str, muted: bool) -> Result<(), Code> {
        Ok(self.messenger()?.set_call_muted(parse_call(id)?, muted)?)
    }

    pub(crate) fn set_call_recording(&self, id: &str, on: bool) -> Result<(), Code> {
        Ok(self.messenger()?.set_call_recording(parse_call(id)?, on)?)
    }

    pub(crate) fn set_call_camera(&self, id: &str, camera: bool) -> Result<(), Code> {
        Ok(self.messenger()?.set_call_camera(parse_call(id)?, camera)?)
    }

    /// Calls with everyone, newest first.
    pub(crate) async fn call_history(&self, before: Option<i64>) -> Result<Vec<FoundDto>, Code> {
        let before = before.map(Position::from_number);
        let read = move |store: &Store| {
            let calls = store.calls(before, CALLS_LEN)?.into_iter();
            calls.map(|call| FoundDto::read(store, call)).collect()
        };
        Ok(self.messenger()?.read(read).await?)
    }

    /// Finds out whether anything stands between this device and the relays.
    async fn watch_relay(self: Arc<Self>, messenger: Messenger) {
        if self.state().relays == Relays::None {
            return self.set_network(NetworkState::None);
        }
        // A locked messenger uses no network.
        while !messenger.is_locked() {
            if messenger.wait_for_relay(RELAY_PATIENCE).await {
                let had_problem = self.network().is_problem();
                self.set_network(NetworkState::Reachable);
                if had_problem {
                    // The pauses between attempts have grown in the meantime.
                    let _ = messenger.retry_now().await;
                }
                sleep(RELAY_PAUSE).await;
            } else if !self.network().is_problem() {
                // Once until the user or a working relay changes the state.
                let state = messenger.diagnose_relay().await;
                if state != Some(RelayState::Connected) && !messenger.is_locked() {
                    self.set_network(NetworkState::of_failure(state));
                }
            }
        }
    }

    /// Tries to reach everyone, because the user asked or the network is back.
    pub(crate) async fn retry_now(&self) -> Result<(), Code> {
        if self.network().is_problem() {
            self.set_network(NetworkState::Connecting);
        }
        self.state().last_retry = Some(Instant::now());
        Ok(self.messenger()?.retry_now().await?)
    }

    /// The phone has another network or other addresses. The interface of a
    /// phone hears nothing of that while it is in the background.
    #[cfg(mobile)]
    pub(crate) async fn network_changed(&self) {
        let arrival = self.current_arrival();
        if let Some(arrival) = arrival {
            arrival.network_changed().await;
        }
        // Before the profile is open there is nobody to reach.
        let _ = self.retry_now().await;
    }

    /// The window came to the front, or a phone woke the app.
    pub(crate) async fn came_to_front(&self) {
        let is_recent = |last: Instant| last.elapsed() < RETRY_PAUSE;
        if !self.state().last_retry.is_some_and(is_recent) {
            // Before the profile is open there is nobody to reach.
            let _ = self.retry_now().await;
        }
    }

    /// Someone opened a link of an invite. The interface asks before it is used.
    pub(crate) fn open_invite(&self, link: String) {
        self.state().opened_invite = Some(link);
        (self.report)(AppEvent::InviteOpened);
    }

    pub(crate) fn take_opened_invite(&self) -> Option<String> {
        self.state().opened_invite.take()
    }

    pub(crate) async fn overview(&self) -> Result<Overview, Code> {
        let messenger = self.messenger()?;
        let mut overview = messenger.read(Overview::read).await?;
        self.complete_presence(&messenger, &mut overview)?;
        Ok(overview)
    }

    /// Whether packets go straight to a contact, for tests of the whole app.
    #[cfg(debug_assertions)]
    pub(crate) fn path(&self, id: &str) -> Result<Option<String>, Code> {
        let path = self.messenger()?.path(&parse_profile(id)?);
        Ok(path.map(|path| format!("{path:?}")))
    }

    pub(crate) async fn approve_request(&self, id: &str) -> Result<(), Code> {
        Ok(self
            .messenger()?
            .approve_request(parse_profile(id)?)
            .await?)
    }

    pub(crate) async fn decline_request(&self, id: &str) -> Result<(), Code> {
        Ok(self
            .messenger()?
            .decline_request(parse_profile(id)?)
            .await?)
    }

    pub(crate) async fn forget_followed(&self, id: &str) -> Result<(), Code> {
        let messenger = self.messenger()?;
        messenger.forget_followed_invite(parse_profile(id)?).await?;
        Ok(())
    }

    pub(crate) async fn rename_contact(&self, id: &str, name: String) -> Result<(), Code> {
        let messenger = self.messenger()?;
        Ok(messenger.rename_contact(parse_profile(id)?, name).await?)
    }

    pub(crate) async fn block_contact(&self, id: &str) -> Result<(), Code> {
        Ok(self.messenger()?.block_contact(parse_profile(id)?).await?)
    }

    pub(crate) async fn unblock_contact(&self, id: &str) -> Result<(), Code> {
        Ok(self
            .messenger()?
            .unblock_contact(parse_profile(id)?)
            .await?)
    }

    pub(crate) async fn clear_chat(&self, id: &str) -> Result<(), Code> {
        let contact = parse_profile(id)?;
        self.messenger()?.clear_conversation(contact).await?;
        // What has not left yet is not sent.
        self.unschedule_talk(id).await
    }

    pub(crate) async fn remove_contact(&self, id: &str) -> Result<(), Code> {
        let (messenger, contact) = (self.messenger()?, parse_profile(id)?);
        messenger.remove_contact(contact).await?;
        self.forget_last_seen(&messenger, &contact).await;
        self.unschedule_talk(id).await
    }

    pub(crate) async fn messages(
        &self,
        contact: &str,
        start: PageStartDto,
        limit: usize,
    ) -> Result<Vec<MessageDto>, Code> {
        let contact = parse_profile(contact)?;
        let read = move |store: &Store| {
            let messages = store.messages(&contact, start.into(), limit)?.into_iter();
            messages
                .map(|message| MessageDto::read(store, message))
                .collect()
        };
        Ok(self.messenger()?.read(read).await?)
    }

    pub(crate) async fn search(
        &self,
        query: String,
        contact: Option<&str>,
        before: Option<i64>,
        period: Period,
    ) -> Result<Vec<FoundDto>, Code> {
        let contact = contact.map(parse_profile).transpose()?;
        let before = before.map(Position::from_number);
        let read = move |store: &Store| {
            let found = store.search_within(&query, contact.as_ref(), period, before, FOUND_LEN)?;
            let found = found.into_iter();
            found
                .map(|message| FoundDto::read(store, message))
                .collect()
        };
        Ok(self.messenger()?.read(read).await?)
    }

    /// The messages that wait for their recipients, of all conversations.
    pub(crate) async fn waiting(&self) -> Result<Vec<FoundDto>, Code> {
        let read = |store: &Store| {
            let waiting = store.waiting_messages(MAX_WAITING_SHOWN)?.into_iter();
            waiting
                .map(|message| FoundDto::read(store, message))
                .collect()
        };
        Ok(self.messenger()?.read(read).await?)
    }

    pub(crate) async fn send(&self, contact: &str, draft: DraftDto) -> Result<(), Code> {
        let messenger = self.messenger()?;
        let contact = parse_profile(contact)?;
        let reply_to = draft.reply_to.as_ref();
        let reply_to = reply_to.map(|to| to.parse(messenger.profile(), contact));
        let outgoing = Draft {
            text: draft.text,
            files: self.paths.outgoing(&draft.files)?,
            reply_to: reply_to.transpose()?,
            quiet: draft.quiet,
        };
        messenger.send(contact, outgoing).await?;
        // Only now, so that the user can try again after a failure.
        self.paths.forget(&draft.files);
        Ok(())
    }

    /// The owner's message with this id.
    fn own(messenger: &Messenger, id: &str) -> Result<MessageRef, Code> {
        Ok(MessageRef {
            author: messenger.profile(),
            id: parse_message(id)?,
        })
    }

    pub(crate) async fn edit(&self, contact: &str, id: &str, text: String) -> Result<(), Code> {
        let messenger = self.messenger()?;
        let message = Self::own(&messenger, id)?;
        Ok(messenger
            .edit(parse_profile(contact)?, message, text)
            .await?)
    }

    pub(crate) async fn remove(&self, contact: &str, id: &str) -> Result<(), Code> {
        let messenger = self.messenger()?;
        let message = Self::own(&messenger, id)?;
        Ok(messenger.delete(parse_profile(contact)?, message).await?)
    }

    pub(crate) async fn react(
        &self,
        contact: &str,
        message: &ReferenceDto,
        reaction: Option<String>,
    ) -> Result<(), Code> {
        let messenger = self.messenger()?;
        let contact = parse_profile(contact)?;
        let message = message.parse(messenger.profile(), contact)?;
        Ok(messenger.react(contact, message, reaction).await?)
    }

    /// Pins a message for both sides, or takes the pin away.
    pub(crate) async fn pin_message(
        &self,
        contact: &str,
        message: Option<&ReferenceDto>,
    ) -> Result<(), Code> {
        let messenger = self.messenger()?;
        let contact = parse_profile(contact)?;
        let message = message.map(|message| message.parse(messenger.profile(), contact));
        Ok(messenger.pin(contact, message.transpose()?).await?)
    }

    pub(crate) async fn mark_read(&self, contact: &str, through: i64) -> Result<(), Code> {
        let (contact, through) = (parse_profile(contact)?, Position::from_number(through));
        self.messenger()?.mark_read(contact, through).await?;
        // The number of unread messages is part of the list of people.
        (self.report)(AppEvent::People);
        self.may_have_news();
        Ok(())
    }

    /// Takes files that the user picked or dropped.
    pub(crate) async fn pick(
        self: &Arc<Self>,
        paths: Vec<PathBuf>,
    ) -> Result<Vec<PickedFile>, Code> {
        let app = self.clone();
        // A file may be on a slow network drive.
        let picked = spawn_blocking(move || app.paths.pick(paths));
        picked.await.map_err(|_| Failure::Internal)?
    }

    /// Takes a file of a message, to send it to somebody else as well.
    pub(crate) async fn pick_stored(&self, hash: &str, name: &str) -> Result<PickedFile, Code> {
        let path = self.stored(parse_hash(hash)?).await?;
        self.paths.add_stored(path, name)
    }

    /// Takes what the user has pasted, and keeps it in `folder` until it is sent.
    pub(crate) async fn paste(
        self: &Arc<Self>,
        folder: PathBuf,
        name: String,
        content: Vec<u8>,
    ) -> Result<PickedFile, Code> {
        let app = self.clone();
        let pasted = spawn_blocking(move || {
            std::fs::create_dir_all(&folder).map_err(|_| Code::Storage)?;
            let path = folder.join(files::random_name()?);
            std::fs::write(&path, &content).map_err(|_| Code::Storage)?;
            app.paths.add_copy(path, &name, content.len() as u64)
        });
        pasted.await.map_err(|_| Failure::Internal)?
    }

    /// The user drags files over the window, or has stopped.
    #[cfg(desktop)]
    /// `window` is the conversation of a window of its own, nothing for the main one.
    pub(crate) fn files_over(&self, window: Option<String>, on: bool) {
        (self.report)(AppEvent::FilesOver { on, window });
    }

    pub(crate) async fn files_dropped(
        self: &Arc<Self>,
        window: Option<String>,
        paths: Vec<PathBuf>,
    ) {
        if let Ok(files) = self.pick(paths).await
            && !files.is_empty()
        {
            (self.report)(AppEvent::FilesDropped { files, window });
        }
    }

    /// Takes a copy that was made of a picked file, see [`Paths::add_copy`].
    #[cfg(mobile)]
    pub(crate) fn add_copy(
        &self,
        path: PathBuf,
        name: &str,
        size: u64,
    ) -> Result<PickedFile, Code> {
        self.paths.add_copy(path, name, size)
    }

    pub(crate) fn forget_files(&self, tokens: &[String]) {
        self.paths.forget(tokens);
    }

    pub(crate) async fn request_file(
        &self,
        contact: &str,
        message: &str,
        hash: &str,
    ) -> Result<(), Code> {
        let contact = parse_profile(contact)?;
        // Only files of the contact have to be fetched.
        let message = MessageRef {
            author: contact,
            id: parse_message(message)?,
        };
        let messenger = self.messenger()?;
        Ok(messenger
            .request_file(contact, message, parse_hash(hash)?)
            .await?)
    }

    async fn stored(&self, hash: ContentHash) -> Result<PathBuf, Code> {
        Ok(self.messenger()?.file_path(hash).await?)
    }

    /// Where a stored file is. Nobody may change it there.
    #[cfg(mobile)]
    pub(crate) async fn stored_file(&self, hash: &str) -> Result<PathBuf, Code> {
        self.stored(parse_hash(hash)?).await
    }

    /// Copies a stored file to `target`. The returned token shows it in its
    /// folder.
    #[cfg(any(test, desktop))]
    pub(crate) async fn save_file(&self, hash: &str, target: PathBuf) -> Result<String, Code> {
        let source = self.stored(parse_hash(hash)?).await?;
        let copied = spawn_blocking(move || files::copy_out(&source, &target).map(|()| target));
        let copied = copied.await.map_err(|_| Failure::Internal)?;
        self.paths.add(copied.map_err(|_| Code::Storage)?)
    }

    pub(crate) fn saved_path(&self, token: &str) -> Result<PathBuf, Code> {
        self.paths.get(token)
    }

    /// A stored picture by its hash, or one that the user picked by its token.
    pub(crate) async fn picture(
        &self,
        id: &str,
        range: Option<(u64, Option<u64>)>,
    ) -> Option<files::Served> {
        if self.status() == Status::Password {
            return None;
        }
        if let Some(name) = id.strip_prefix("sticker-") {
            return self.shown_sticker(name).await;
        }
        if let Some(name) = id.strip_prefix("photo-") {
            return self.photo_of(name.split('-').next()?).await;
        }
        let path = self.file_of(id).await.ok()?;
        let read = spawn_blocking(move || files::read_media(&path, range));
        read.await.ok()?.ok()?
    }

    /// A stored file as plain text.
    pub(crate) async fn read_text(&self, hash: &str) -> Result<String, Code> {
        let source = self.stored(parse_hash(hash)?).await?;
        let read = spawn_blocking(move || files::read_text(&source));
        read.await.map_err(|_| Failure::Internal)?
    }

    pub(crate) async fn invites(&self) -> Result<Vec<InviteDto>, Code> {
        let invites = self.messenger()?.invites().await?;
        // The newest is the one that the user wants to see again.
        Ok(invites.iter().rev().map(Into::into).collect())
    }

    pub(crate) async fn create_invite(&self, kind: InviteKindDto) -> Result<InviteDto, Code> {
        let invite = self.messenger()?.create_invite(kind.into()).await?;
        Ok((&invite).into())
    }

    pub(crate) async fn revoke_invite(&self, link: &str) -> Result<(), Code> {
        let secret = Invite::parse(link)?.secret().clone();
        self.messenger()?.revoke_invite(secret).await?;
        Ok(())
    }

    pub(crate) async fn read_invite(&self, text: &str) -> Result<ReadInviteDto, Code> {
        let messenger = self.messenger()?;
        let invite = Invite::parse(text)?;
        let issuer = invite.issuer();
        if issuer == messenger.profile() {
            return Err(Code::OwnInvite);
        }
        let known = messenger.read(move |store| store.contact(&issuer)).await?;
        let known = known.filter(|contact| contact.state == ContactState::Approved);
        Ok(ReadInviteDto {
            issuer: issuer.to_string(),
            kind: invite.kind().into(),
            expired: invite.is_expired(now()),
            known_as: known.map(|contact| contact.name),
        })
    }

    pub(crate) async fn follow_invite(&self, text: &str, name: Option<String>) -> Result<(), Code> {
        let invite = Invite::parse(text)?;
        Ok(self.messenger()?.follow_invite(invite, name).await?)
    }

    pub(crate) async fn settings(&self) -> Result<SettingsDto, Code> {
        let messenger = self.messenger()?;
        let read = |store: &Store| Ok((store.setting(NAME)?, store.incoming_file_limit()?));
        let (name, download_limit) = messenger.read(read).await?;
        let notices = self.notices().await?;
        let public_relays = self.state().relays == Relays::PublicForDevelopment;
        Ok(SettingsDto {
            id: messenger.profile().to_string(),
            name: String::from_utf8(name.unwrap_or_default()).unwrap_or_default(),
            download_limit,
            notices,
            privacy: self.privacy().await?,
            protection: self.protection().await?,
            version: env!("CARGO_PKG_VERSION"),
            public_relays,
            photo: connect_store::photo_mark(&messenger.photo()).map(|mark| photo_id("me", mark)),
            about: messenger.about(),
        })
    }

    pub(crate) async fn set_name(&self, name: String) -> Result<(), Code> {
        let messenger = self.messenger()?;
        if messenger.is_locked() {
            return Err(Error::Locked.into());
        }
        // Checks the name before it is stored.
        messenger.set_name(name.clone())?;
        Ok(messenger.save_setting(NAME, name.into_bytes()).await?)
    }

    /// Shows this picture to the contacts from now on, or none if it is empty.
    pub(crate) async fn set_photo(&self, jpeg: Vec<u8>) -> Result<(), Code> {
        let messenger = self.messenger()?;
        if messenger.is_locked() {
            return Err(Error::Locked.into());
        }
        Ok(messenger.set_photo(jpeg).await?)
    }

    /// Shows these words to the contacts about the owner from now on.
    pub(crate) async fn set_about(&self, about: &str) -> Result<(), Code> {
        let messenger = self.messenger()?;
        if messenger.is_locked() {
            return Err(Error::Locked.into());
        }
        Ok(messenger.set_about(about).await?)
    }

    /// The picture that the owner or a contact shows of themselves.
    async fn photo_of(&self, owner: &str) -> Option<files::Served> {
        let messenger = self.messenger().ok()?;
        let content = if owner == "me" {
            messenger.photo()
        } else {
            let contact = parse_profile(owner).ok()?;
            let read = move |store: &Store| store.contact_photo(&contact);
            messenger.read(read).await.ok()??
        };
        files::shown_photo(content)
    }

    pub(crate) async fn set_download_limit(&self, bytes: u64) -> Result<(), Code> {
        Ok(self.messenger()?.set_incoming_file_limit(bytes).await?)
    }

    pub(crate) async fn privacy(&self) -> Result<PrivacyDto, Code> {
        let read_receipts = self.messenger()?.read(Store::read_receipts).await?;
        Ok(PrivacyDto {
            read_receipts,
            typing: !self.state().hides_typing,
        })
    }

    /// The number to compare with a contact, once there is one.
    pub(crate) async fn safety_number(&self, contact: &str) -> Result<Option<String>, Code> {
        Ok(self
            .messenger()?
            .safety_number(parse_profile(contact)?)
            .await?)
    }

    /// What contacts are told about the owner besides the messages.
    pub(crate) async fn set_privacy(&self, privacy: PrivacyDto) -> Result<(), Code> {
        let messenger = self.messenger()?;
        messenger.set_read_receipts(privacy.read_receipts).await?;
        let hides = vec![u8::from(!privacy.typing)];
        messenger.save_setting(shelf::HIDE_TYPING, hides).await?;
        self.state().hides_typing = !privacy.typing;
        Ok(())
    }
}

#[cfg(test)]
mod tests;
