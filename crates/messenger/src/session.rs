//! One connection to a contact, from the decision to let the peer in to the end.

use std::{
    collections::HashSet,
    sync::{Arc, atomic::Ordering},
    time::Duration,
};

use connect_core::{
    contact_request::{RequestState, is_valid_name},
    identity::{DeviceRecord, ProfileId, RecordDecision},
    quantum::QuantumId,
};
use connect_net::{BeaconKey, Connection, MAX_INTRODUCTION_RELAYS, MessageError, PeerAddress};
use connect_store::{
    AddContactOutcome, Change, ContactState, Event as ConversationChange, EventId, FollowState,
    MessageRef, ReceiveOutcome, Store, StoreError,
};
use tokio::{
    select,
    sync::{
        mpsc::{self, error::TrySendError},
        watch,
    },
    time::{sleep, timeout},
};

use crate::{
    Error, Event,
    context::{Context, now, placeholder_name},
    files,
    groups::{
        Listed,
        exchange::{Exchange, Inbox, Queues, inbox},
        files as group_files,
    },
    peers::{Dial, Session},
    protocol::{
        Acknowledgement, Card, ConversationEvent, FIRST_WITH_GROUPS, FIRST_WITH_PINS,
        FIRST_WITH_WHEREABOUTS, Hello, MAX_FILE_REQUESTS, MAX_UNACKNOWLEDGED, Message, Outdated,
        Photo, Signal, VERSION, Violation, Whereabouts,
    },
    transfer::{self, Answer},
    whereabouts,
};

/// Messages that wait to be sent. An honest peer can cause at most
/// [`MAX_UNACKNOWLEDGED`] acknowledgements at a time, and this side adds a
/// bounded number of its own, so the queue fills up only if the peer breaks the
/// rules.
pub(crate) const MAX_QUEUED: usize = 256;

/// Parts of files that wait to be sent. Few, so that nothing is read from the
/// disk long before it is needed.
pub(crate) const MAX_QUEUED_PARTS: usize = 2;

/// Direct addresses that are accepted from a contact.
const MAX_DIRECT_ADDRESSES: usize = 16;

/// Why a session is over.
pub(crate) enum End {
    /// The connection ended.
    Closed,
    /// The peer broke the rules or is not welcome any more.
    Refused,
    /// The contact has moved to another device.
    Outdated,
    /// This device's own storage failed.
    Failed(Error),
    /// The owner's profile has moved to the device in this record.
    Superseded(Box<DeviceRecord>),
}

impl From<MessageError> for End {
    fn from(_: MessageError) -> Self {
        // Neither side ever gives up on a single message, so anything but a
        // complete one means that something is wrong.
        Self::Closed
    }
}

impl From<Violation> for End {
    fn from(Violation: Violation) -> Self {
        Self::Refused
    }
}

impl From<Error> for End {
    fn from(error: Error) -> Self {
        match error {
            // The contact was removed while the connection was open.
            Error::Store(StoreError::UnknownContact) => Self::Refused,
            error => Self::Failed(error),
        }
    }
}

impl From<StoreError> for End {
    fn from(error: StoreError) -> Self {
        Error::from(error).into()
    }
}

impl From<std::io::Error> for End {
    fn from(error: std::io::Error) -> Self {
        Error::from(error).into()
    }
}

/// What to do with a peer whose device and profile are proven.
enum Admission {
    Serve {
        is_new: bool,
    },
    /// The peer's profile has moved on to the device in this record.
    TellOutdated(DeviceRecord),
    Refuse,
    Conflict,
    /// The peer did not prove the second key that the contact has shown before.
    Unproven,
    /// This device's own profile has moved on.
    Superseded(DeviceRecord),
}

/// Serves an authenticated connection until it ends. `dial` is the claim of the
/// side that connected.
pub(crate) async fn run(context: &Arc<Context>, conn: Connection, dial: Option<Dial>) {
    let contact = conn.profile();
    let has_dialed = dial.is_some();
    let (own, peer) = (context.record.clone(), conn.record().clone());
    // Deriving the key takes a moment, and only another device of the owner has
    // to be checked against it.
    let own_key = (contact == own.profile()).then(|| context.profile.quantum().id());
    let proof = Proof {
        shown: conn.quantum_id(),
        own_key,
    };
    let admission = context
        .db
        .run(move |store| admit(store, &own, &peer, proof, now()))
        .await;
    match admission {
        Ok(Ok(Admission::Serve { is_new })) => {
            if is_new {
                let peers = &context.peers;
                peers.retire_other_devices(&contact, conn.node_id());
                context.report_new_contact();
            }
            return serve(context, conn, dial).await;
        }
        Ok(Ok(Admission::TellOutdated(record))) => tell_outdated(context, &conn, &record).await,
        Ok(Ok(Admission::Superseded(record))) => context.lock(record).await,
        Ok(Ok(Admission::Conflict)) => context.reporter.report(Event::DeviceConflict { contact }),
        Ok(Ok(Admission::Unproven)) => context.reporter.report(Event::Unproven { contact }),
        Ok(Ok(Admission::Refuse)) | Err(_) => {}
        Ok(Err(error)) => context.report_failure(&error.into()),
    }
    if has_dialed {
        postpone(context, contact).await;
    }
}

/// Tells a peer that its profile has moved on, and closes the connection.
async fn tell_outdated(context: &Context, conn: &Connection, newer: &DeviceRecord) {
    let record = newer.encode();
    let message = Message::Outdated(Outdated { record }).encode();
    // Closing at once would discard the message.
    let _ = timeout(context.patience, async {
        conn.send_message(&message).await?;
        Ok::<_, MessageError>(conn.closed().await)
    })
    .await;
    conn.close();
}

/// Waits longer before the next attempt to reach a contact.
async fn postpone(context: &Context, contact: ProfileId) {
    let failed = move |store: &mut Store| store.sending_failed(&contact, now());
    if !matches!(context.db.run(failed).await, Ok(Ok(_))) {
        // Without a stored time the next attempt would follow at once.
        sleep(Duration::from_secs(1)).await;
    }
}

/// What the connection has shown of the peer's second key.
#[derive(Clone, Copy)]
struct Proof {
    shown: Option<QuantumId>,
    /// The owner's own, if the peer claims the owner's profile.
    own_key: Option<QuantumId>,
}

fn admit(
    store: &mut Store,
    own: &DeviceRecord,
    peer: &DeviceRecord,
    proof: Proof,
    now: u64,
) -> Result<Admission, StoreError> {
    let profile = peer.profile();
    if profile == own.profile() {
        // Only the owner has the owner's second key.
        if proof.shown.is_some() && proof.shown != proof.own_key {
            return Ok(Admission::Refuse);
        }
        return Ok(match own.evaluate(peer) {
            RecordDecision::Replace => Admission::Superseded(peer.clone()),
            // The old device after a move whose confirmation was lost.
            RecordDecision::Outdated => Admission::TellOutdated(own.clone()),
            _ => Admission::Refuse,
        });
    }
    let Some(contact) = store.contact(&profile)? else {
        let Some(name) = agreed_name(store, &profile, now)? else {
            return Ok(Admission::Refuse);
        };
        let _ = store.complete_introduction(peer, &name, None, now)?;
        if let Some(key) = proof.shown {
            store.remember_quantum_id(&profile, key)?;
        }
        return Ok(Admission::Serve { is_new: true });
    };
    if contact.state != ContactState::Approved {
        return Ok(Admission::Refuse);
    }
    // Checked before the record is taken: a forged one must change nothing.
    if contact.quantum.is_some() && contact.quantum != proof.shown {
        return Ok(Admission::Unproven);
    }
    let decision = store.update_device_record(peer)?;
    let is_their_device = matches!(
        decision,
        RecordDecision::Replace | RecordDecision::AlreadyKnown
    );
    if is_their_device && let Some(key) = proof.shown {
        store.remember_quantum_id(&profile, key)?;
    }
    Ok(match decision {
        RecordDecision::Replace => Admission::Serve { is_new: true },
        RecordDecision::AlreadyKnown => Admission::Serve { is_new: false },
        RecordDecision::Outdated => Admission::TellOutdated(contact.device),
        RecordDecision::Conflict => Admission::Conflict,
        RecordDecision::DifferentProfile => Admission::Refuse,
    })
}

/// The name of someone who is not a contact yet although both sides agreed: the
/// connection that would have told their device broke. Either the owner approved
/// their request, or they know this device because they approved the owner's.
fn agreed_name(store: &Store, profile: &ProfileId, now: u64) -> Result<Option<String>, StoreError> {
    let requests = store.contact_requests()?;
    let approved = requests
        .requests()
        .iter()
        .find(|r| r.profile() == *profile && r.state() == RequestState::Approved);
    if let Some(request) = approved {
        return Ok(Some(request.name().to_owned()));
    }
    let mut followed = store.followed_invites(now)?.into_iter();
    Ok(followed
        .find(|f| f.invite.issuer() == *profile && f.state == FollowState::Asking)
        .map(|followed| followed.name))
}

async fn serve(context: &Arc<Context>, conn: Connection, dial: Option<Dial>) {
    let entry = context.peers.register(conn, context.reporter.clone());
    drop(dial);
    let session = entry.session.clone();
    let contact = session.contact;

    let establish = || {
        if entry.establish() {
            context.call_connected(&session);
        }
    };
    let end = converse(context, &session, establish).await;
    if matches!(end, End::Outdated) {
        let known = context.db.run(move |store| store.contact(&contact)).await;
        if let Ok(Ok(Some(known))) = known {
            tell_outdated(context, &session.conn, &known.device).await;
        }
    }
    session.conn.close();
    let has_failed = matches!(end, End::Failed(_));
    match end {
        End::Superseded(record) => {
            context.call_disconnected(&session);
            return context.lock(*record).await;
        }
        End::Failed(error) => context.report_failure(&error),
        End::Closed | End::Refused | End::Outdated => {}
    }
    if !entry.has_successor() {
        if session.has_progress.load(Ordering::Relaxed) && !has_failed {
            let _ = context.db.run(move |store| store.retry_now(&contact)).await;
        } else {
            postpone(context, contact).await;
        }
    }
    drop(entry);
    context.call_disconnected(&session);
    context.deliveries.notify_one();
}

/// The ways out of a session, shared by its parts.
#[derive(Clone)]
pub(crate) struct Outbound {
    urgent: mpsc::Sender<Vec<u8>>,
    parts: mpsc::Sender<Vec<u8>>,
}

impl Outbound {
    pub(crate) fn new(urgent: mpsc::Sender<Vec<u8>>, parts: mpsc::Sender<Vec<u8>>) -> Self {
        Self { urgent, parts }
    }

    /// For the part that reads: it must not wait for the peer to read, or two
    /// devices could wait for each other.
    fn reply(&self, message: &Message) -> Result<(), End> {
        self.urgent
            .try_send(message.encode())
            .map_err(|error| match error {
                TrySendError::Full(_) => End::Refused,
                TrySendError::Closed(_) => End::Closed,
            })
    }

    pub(crate) async fn send(&self, message: &Message) -> Result<(), End> {
        let sent = self.urgent.send(message.encode()).await;
        sent.map_err(|_| End::Closed)
    }

    /// Everything else overtakes parts of files.
    pub(crate) async fn send_part(&self, message: &Message) -> Result<(), End> {
        let sent = self.parts.send(message.encode()).await;
        sent.map_err(|_| End::Closed)
    }
}

async fn converse(context: &Arc<Context>, session: &Arc<Session>, establish: impl FnOnce()) -> End {
    let contact = session.contact;
    // Asked again now that the session is listed: if the contact was blocked or
    // changed the device in between, either this sees it or the session is
    // ended from there.
    let state = context.db.run(move |store| store.contact(&contact)).await;
    match state.map_err(End::from).and_then(|r| r.map_err(End::from)) {
        Ok(Some(contact)) if contact.state == ContactState::Approved => {
            if contact.device.node() != session.conn.node_id() {
                return End::Outdated;
            }
        }
        Ok(_) => return End::Refused,
        Err(end) => return end,
    }

    let (urgent, urgent_queue) = mpsc::channel(MAX_QUEUED);
    let (parts, part_queue) = mpsc::channel(MAX_QUEUED_PARTS);
    let (requests, request_queue) = mpsc::channel(MAX_FILE_REQUESTS);
    let (answers, answer_queue) = mpsc::channel(MAX_FILE_REQUESTS);
    let (group_inbox, group_queues) = inbox();
    let outbound = Outbound::new(urgent, parts);
    let hello = Message::Hello(Hello {
        version: VERSION,
        name: context.name(),
        address: context.own_address().to_string(),
    });
    if let Err(end) = outbound.reply(&hello) {
        return end;
    }

    let (greeted, is_greeted) = watch::channel(false);
    let establish = || {
        establish();
        greeted.send_replace(true);
    };

    // All in one task, so that they end together.
    let reader = Reader {
        context,
        session,
        outbound: outbound.clone(),
        requests,
        answers,
        group_inbox,
    };
    let is_greeted_too = is_greeted.clone();
    let is_greeted_for_profile = is_greeted.clone();
    let result = select! {
        () = session.is_outdated.notified() => Err(End::Outdated),
        result = write(&session.conn, urgent_queue, part_queue) => result,
        result = write_signals(session) => result,
        result = read_signals(context, session, is_greeted) => result,
        result = reader.run(establish) => result,
        result = send_events(context, session, &outbound) => result,
        result = show_profile(context, session, &outbound, is_greeted_for_profile) => result,
        result = transfer::serve(context, session, &outbound, request_queue) => result,
        result = transfer::fetch(context, session, &outbound, answer_queue) => result,
        result = talk_about_groups(context, session, &outbound, is_greeted_too, group_queues) => {
            result
        }
    };
    match result {
        Ok(never) => match never {},
        Err(end) => end,
    }
}

/// A part of a session that runs until something ends the whole.
pub(crate) type Endless = Result<std::convert::Infallible, End>;

async fn write(
    conn: &Connection,
    mut urgent: mpsc::Receiver<Vec<u8>>,
    mut parts: mpsc::Receiver<Vec<u8>>,
) -> Endless {
    // The part that waits for its turn, which depends on a call.
    let mut next_part = None;
    loop {
        let part = async {
            if next_part.is_none() {
                next_part = parts.recv().await;
            }
            if let Some(part) = &next_part {
                conn.file_turn(part.len()).await;
            }
        };
        let message = select! {
            biased;
            message = urgent.recv() => message,
            () = part => next_part.take(),
        };
        let message = message.ok_or(End::Closed)?;
        conn.send_message(&message).await?;
    }
}

async fn write_signals(session: &Session) -> Endless {
    let mut signals = session.take_signals().ok_or(End::Closed)?;
    loop {
        let signal = signals.recv().await.ok_or(End::Closed)?;
        session.conn.send_signal(&signal).await?;
    }
}

/// Handles the signals of the peer once both sides have said hello.
async fn read_signals(
    context: &Arc<Context>,
    session: &Arc<Session>,
    mut is_greeted: watch::Receiver<bool>,
) -> Endless {
    // The sender lives as long as this future.
    let _ = is_greeted.wait_for(|greeted| *greeted).await;
    loop {
        let bytes = session.conn.recv_signal().await?;
        if let Some(signal) = Signal::decode(&bytes)? {
            context.receive_signal(session, signal);
        }
    }
}

/// Everything about groups, once both sides have said hello and if the contact's app knows
/// them.
async fn talk_about_groups(
    context: &Arc<Context>,
    session: &Session,
    outbound: &Outbound,
    mut is_greeted: watch::Receiver<bool>,
    queues: Queues,
) -> Endless {
    let _ = is_greeted.wait_for(|greeted| *greeted).await;
    if session.version() < FIRST_WITH_GROUPS {
        return std::future::pending().await;
    }
    let listed = Listed::new(context, session.contact);
    let progress = &session.has_progress;
    let exchange = Exchange::new(context, &listed, outbound, queues.messages, progress, true);
    let is_in_call = Some(session.is_in_call.subscribe());
    let (requests, answers) = (queues.file_requests, queues.file_answers);
    select! {
        result = exchange.run() => result,
        result = group_files::serve(context, session.contact, outbound, requests) => result,
        result = group_files::fetch(context, &listed, outbound, answers, is_in_call) => result,
    }
}

/// Shows the contact the picture of the owner and what they say about themselves,
/// and either again whenever it changes.
async fn show_profile(
    context: &Context,
    session: &Session,
    outbound: &Outbound,
    mut is_greeted: watch::Receiver<bool>,
) -> Endless {
    // Nothing goes ahead of the greeting.
    if is_greeted.wait_for(|greeted| *greeted).await.is_ok() {
        // What the contact needs to find this device again.
        if context.beacon.is_some() && session.version() >= FIRST_WITH_WHEREABOUTS {
            let secret = context.profile.secret_bytes();
            let pointer = BeaconKey::derive(&secret, &session.contact).pointer();
            let told = Whereabouts::from(pointer.to_bytes());
            outbound.reply(&Message::Whereabouts(told))?;
        }
        let mut photo = context.photo.subscribe();
        let mut about = context.about.subscribe();
        photo.mark_changed();
        about.mark_changed();
        loop {
            select! {
                changed = photo.changed() => {
                    if changed.is_err() {
                        break;
                    }
                    let shown = photo.borrow_and_update().clone();
                    if let Some(jpeg) = shown {
                        outbound.reply(&Message::Photo(Photo { jpeg }))?;
                    }
                }
                changed = about.changed() => {
                    if changed.is_err() {
                        break;
                    }
                    let said = about.borrow_and_update().clone();
                    if let Some(about) = said {
                        outbound.reply(&Message::Card(Card { about }))?;
                    }
                }
            }
        }
    }
    std::future::pending().await
}

/// Sends the queue in order whenever this is the connection in use.
async fn send_events(context: &Arc<Context>, session: &Session, outbound: &Outbound) -> Endless {
    let contact = session.contact;
    let mut is_current = session.is_current.subscribe();
    // Sent on this connection and not acknowledged yet.
    let mut sent: HashSet<EventId> = HashSet::new();
    loop {
        let _ = is_current.wait_for(|current| *current).await;
        let events = context
            .db
            .run(move |store| store.outgoing(&contact, MAX_UNACKNOWLEDGED))
            .await??;
        sent.retain(|id| events.iter().any(|event| event.id == *id));
        for event in events {
            if sent.insert(event.id) {
                let id = event.id;
                let is_unknown = matches!(event.change, Change::Pin { .. })
                    && session.version() < FIRST_WITH_PINS;
                if is_unknown {
                    // An older version could not read it: it does without the pin.
                    context
                        .db
                        .run(move |store| store.acknowledge(&contact, id))
                        .await??;
                    continue;
                }
                let quiet = matches!(event.change, Change::Message { .. })
                    && context
                        .db
                        .run(move |store| store.is_quiet(&contact, id))
                        .await??;
                let message = Message::Event(ConversationEvent {
                    id,
                    event: event.encode(),
                    quiet,
                });
                outbound.send(&message).await?;
            }
        }
        // After a time as the second connection everything has to be read again.
        select! {
            () = session.outbox_changed.notified() => {}
            _ = is_current.wait_for(|current| !*current) => {}
        }
    }
}

/// Handles what the peer sends, one message after the other.
struct Reader<'a> {
    context: &'a Arc<Context>,
    session: &'a Session,
    outbound: Outbound,
    requests: mpsc::Sender<crate::protocol::FileRequest>,
    answers: mpsc::Sender<Answer>,
    group_inbox: Inbox,
}

impl Reader<'_> {
    async fn run(self, establish: impl FnOnce()) -> Endless {
        let greeting = timeout(self.context.patience, self.greeting()).await;
        let hello = greeting.map_err(|_| End::Refused)??;
        self.greeted(hello).await?;
        establish();
        loop {
            let bytes = self.session.conn.recv_message().await?;
            let Some(message) = Message::decode(&bytes)? else {
                continue;
            };
            match message {
                // Nothing in a second one matters.
                Message::Hello(_) => {}
                Message::Outdated(outdated) => self.outdated(&outdated)?,
                Message::Event(event) => self.event(event).await?,
                Message::Acknowledgement(Acknowledgement { event }) => {
                    self.acknowledged(event).await?;
                }
                Message::FileRequest(request) => queue(&self.requests, request)?,
                Message::FilePart(part) => queue(&self.answers, Answer::Part(part))?,
                Message::FileUnavailable(answer) => {
                    queue(&self.answers, Answer::Unavailable(answer.hash))?;
                }
                Message::Group(message) => self.group_inbox.put(message)?,
                Message::Photo(photo) => self.photo(photo.jpeg).await?,
                Message::Card(card) => self.card(card.about).await?,
                Message::Whereabouts(told) => self.whereabouts(&told).await?,
            }
        }
    }

    /// Keeps what the contact says about themselves.
    async fn card(&self, about: String) -> Result<(), End> {
        let contact = self.session.contact;
        let is_new = self
            .context
            .db
            .run(move |store| store.set_contact_about(&contact, &about))
            .await??;
        if is_new {
            self.context.reporter.report(Event::ContactsChanged);
        }
        Ok(())
    }

    /// Keeps what the contact gave to find their device again.
    async fn whereabouts(&self, told: &Whereabouts) -> Result<(), End> {
        let contact = self.session.contact;
        let pointer = told.pointer();
        self.context
            .db
            .run(move |store| store.set_contact_beacon(&contact, &pointer))
            .await??;
        Ok(())
    }

    /// Keeps the picture that the contact shows of themselves.
    async fn photo(&self, jpeg: Vec<u8>) -> Result<(), End> {
        let contact = self.session.contact;
        let is_new = self
            .context
            .db
            .run(move |store| store.set_contact_photo(&contact, &jpeg))
            .await??;
        if is_new {
            self.context.reporter.report(Event::ContactsChanged);
        }
        Ok(())
    }

    async fn greeting(&self) -> Result<Hello, End> {
        loop {
            let bytes = self.session.conn.recv_message().await?;
            match Message::decode(&bytes)? {
                Some(Message::Hello(hello)) => return Ok(hello),
                Some(Message::Outdated(outdated)) => self.outdated(&outdated)?,
                Some(_) => return Err(End::Refused),
                None => {}
            }
        }
    }

    async fn greeted(&self, hello: Hello) -> Result<(), End> {
        let contact = self.session.contact;
        self.session.set_version(hello.version);
        let address = Some(hello.address).filter(|text| self.is_acceptable_address(text));
        let name = Some(hello.name).filter(|name| is_valid_name(name));
        let is_renamed = self
            .context
            .db
            .run(move |store| {
                // The hello comes only after the contact has stored this device's
                // record.
                store.contact_informed(&contact)?;
                if let Some(address) = address {
                    store.set_contact_address(&contact, &address)?;
                }
                // A name that the user chose stays.
                let known = store.contact(&contact)?.map(|contact| contact.name);
                match name {
                    Some(name) if known == Some(placeholder_name(&contact)) => {
                        store.rename_contact(&contact, &name).map(|()| true)
                    }
                    _ => Ok(false),
                }
            })
            .await??;
        if is_renamed {
            self.context.reporter.report(Event::ContactsChanged);
        }
        Ok(())
    }

    fn is_acceptable_address(&self, text: &str) -> bool {
        text.parse::<PeerAddress>().is_ok_and(|address| {
            address.node() == self.session.conn.node_id()
                && address.relays().len() <= MAX_INTRODUCTION_RELAYS
                && address.direct().len() <= MAX_DIRECT_ADDRESSES
        })
    }

    /// The peer says that this device is outdated. Only a newer record signed by
    /// the owner's own profile proves it.
    fn outdated(&self, outdated: &Outdated) -> Result<(), End> {
        match DeviceRecord::decode(&outdated.record) {
            Ok(record) if self.context.record.evaluate(&record) == RecordDecision::Replace => {
                Err(End::Superseded(Box::new(record)))
            }
            _ => Err(End::Refused),
        }
    }

    async fn event(&self, message: ConversationEvent) -> Result<(), End> {
        let contact = self.session.contact;
        let (id, quiet) = (message.id, message.quiet);
        match ConversationChange::decode(&message.event) {
            Ok(event) if event.id == id => {
                let has_files = matches!(
                    &event.change,
                    Change::Message { content, .. } if !content.attachments.is_empty()
                );
                let (outcome, unused) = self
                    .context
                    .db
                    .run(move |store| receive(store, &contact, &event, quiet, now()))
                    .await??;
                if !outcome.should_acknowledge() {
                    return Err(End::Refused);
                }
                if outcome == ReceiveOutcome::Applied {
                    self.context.report_conversation(contact);
                }
                if has_files || !unused.is_empty() {
                    self.session.files_changed.notify_one();
                }
                if !unused.is_empty() {
                    let release = move |files: &mut _| files::release(files, &contact, &unused);
                    self.context.files.post(release);
                }
            }
            // It would hold up everything behind it, so it is confirmed all the
            // same, and the user is told.
            _ => self
                .context
                .reporter
                .report(Event::UnreadableMessage { contact }),
        }
        self.session.has_progress.store(true, Ordering::Relaxed);
        self.outbound
            .reply(&Message::Acknowledgement(Acknowledgement { event: id }))
    }

    async fn acknowledged(&self, event: EventId) -> Result<(), End> {
        let contact = self.session.contact;
        let is_news = self
            .context
            .db
            .run(move |store| store.acknowledge(&contact, event))
            .await??;
        if is_news {
            self.session.has_progress.store(true, Ordering::Relaxed);
            self.context.report_conversation(contact);
            self.session.outbox_changed.notify_one();
        }
        Ok(())
    }
}

/// Stores an event and returns the files that its message no longer uses.
fn receive(
    store: &mut Store,
    contact: &ProfileId,
    event: &ConversationChange,
    quiet: bool,
    now: u64,
) -> Result<(ReceiveOutcome, files::Uses), StoreError> {
    let used = match &event.change {
        Change::Delete { target } if target.author == *contact => {
            files::used_by(store, contact, *target)?
        }
        _ => Vec::new(),
    };
    let outcome = store.receive(contact, event, now)?;
    if quiet
        && outcome == ReceiveOutcome::Applied
        && let Change::Message { id, .. } = event.change
    {
        let message = MessageRef {
            author: *contact,
            id,
        };
        store.set_quiet(contact, message)?;
    }
    Ok((outcome, used))
}

pub(crate) fn queue<T>(queue: &mpsc::Sender<T>, item: T) -> Result<(), End> {
    queue.try_send(item).map_err(|error| match error {
        TrySendError::Full(_) => End::Refused,
        TrySendError::Closed(_) => End::Closed,
    })
}

/// Connects to a contact and serves the connection until it ends.
pub(crate) async fn dial(context: &Arc<Context>, contact: ProfileId, dial: Dial) {
    let result = async {
        let _permit = context.dials.acquire().await;
        let address = context.address_of(contact).await?;
        let Some(address) = address else {
            return Ok(None);
        };
        Ok::<_, Error>(context.network()?.endpoint.connect(&address).await.ok())
    };
    match result.await {
        Ok(Some(conn)) => return run(context, conn, Some(dial)).await,
        Ok(None) => {}
        Err(error) => context.report_failure(&error),
    }
    // They may have moved to another device, and this one too.
    if let Some(conn) = Box::pin(whereabouts::seek(context, contact)).await {
        return run(context, conn, Some(dial)).await;
    }
    postpone(context, contact).await;
}

/// Whether [`Store::complete_introduction`] found two devices with equal right.
pub(crate) fn is_conflict(outcome: AddContactOutcome) -> bool {
    outcome == AddContactOutcome::AlreadyKnown(RecordDecision::Conflict)
}
