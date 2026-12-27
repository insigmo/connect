//! The new device: collects a profile, checks it and takes it over.

use std::{
    collections::{HashMap, HashSet},
    fs::{self, File},
    io,
    path::{Path, PathBuf},
    pin::Pin,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use connect_core::{
    content_store::{ContentHash, ContentStore, retry_while_busy},
    identity::{DeviceRecord, NodeId, ProfileId, ProfileKey},
    move_secret::MoveSecret,
};
use connect_net::{DeviceKey, IncomingMove, MoveConnection, MoveEndpoint};
use connect_store::{SCHEMA_VERSION, Staging, Store, StoreError};
use tokio::{
    select,
    sync::{OwnedMutexGuard, watch},
    task::{JoinSet, spawn_blocking},
    time::timeout,
};

use super::{
    Answer, Blob, Broken, Hello, Listing, MAX_LISTING_LEN, MAX_PIECE_LEN, MoveCode, MoveProblem,
    MoveProgress, Refusal, Reply, Request, VERSION, decode, encode, hear, tell, unique,
};
use crate::{Destination, Error, context::now, files, snapshot::Assembly};

/// Devices that may introduce themselves at the same time.
const MAX_GREETINGS: usize = 16;

/// A device that was refused gets this long to read the reason.
const LAST_WORDS: Duration = Duration::from_secs(5);

/// The value under which the old device is remembered.
const SOURCE: &str = "source";

/// Everything that a new device needs to receive a profile.
#[derive(Debug)]
pub struct ArrivalConfig {
    /// The secret key of this device, which it keeps afterwards.
    pub device_key: DeviceKey,
    /// Relays and paths.
    pub network: connect_net::Config,
    /// Folder for what has arrived so far, on the same file system as the files of
    /// `destination`. It is created if needed. Nothing else may use it, and it is of
    /// no use once the profile is complete.
    pub collected: PathBuf,
    /// Where the finished profile will be. The conversations in `collected` are
    /// encrypted with the same key.
    pub destination: Destination,
}

/// How far the arrival of a profile is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArrivalPhase {
    /// No device is connected. A new [code](Arrival::new_code) can be shown.
    Waiting,
    /// The content is being copied.
    Copying,
    /// Everything is there and is put together and checked.
    Checking,
}

/// The arrival of a profile, as an interface shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArrivalState {
    /// How far it is.
    pub phase: ArrivalPhase,
    /// Whose profile it is and what they call themselves, once the old device has
    /// presented the secret of a code. From then on no other device is accepted.
    pub from: Option<(ProfileId, String)>,
    /// How much has arrived.
    pub progress: MoveProgress,
    /// Why it does not go on at the moment.
    pub problem: Option<MoveProblem>,
}

/// The device from which the profile comes.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Source {
    node: NodeId,
    profile: ProfileId,
    name: String,
}

impl Source {
    fn encode(&self) -> Vec<u8> {
        encode(&(self.node, self.profile, &self.name))
    }

    fn decode(bytes: &[u8]) -> Result<Self, StoreError> {
        let (node, profile, name) = postcard::from_bytes(bytes).map_err(|_| StoreError::Damaged)?;
        Ok(Self {
            node,
            profile,
            name,
        })
    }
}

/// Who may send a profile.
struct Gate {
    /// The secret of the code that is shown now, and when it ends.
    code: Option<(MoveSecret, u64)>,
    source: Option<Source>,
}

impl Gate {
    /// Lets the known device in, or the first one that knows the secret. After that
    /// the secret is worth nothing.
    fn admit(&mut self, source: &Source, secret: &MoveSecret, now: u64) -> bool {
        if let Some(known) = &self.source {
            return known.node == source.node && known.profile == source.profile;
        }
        let is_valid = |(known, ends_at): &(MoveSecret, u64)| known == secret && now < *ends_at;
        if !self.code.as_ref().is_some_and(is_valid) {
            return false;
        }
        self.code = None;
        self.source = Some(source.clone());
        true
    }
}

/// Files on the disk. One transfer at a time holds it, also while blocking work of
/// a transfer that was given up is still running.
struct Desk {
    collected: PathBuf,
    destination: Destination,
    /// Nothing once the profile was handed out.
    staging: Option<Staging>,
}

type HeldDesk = OwnedMutexGuard<Desk>;

/// A device without a profile that waits for one.
pub struct Arrival {
    endpoint: MoveEndpoint,
    gate: Mutex<Gate>,
    desk: Arc<tokio::sync::Mutex<Desk>>,
    state: watch::Sender<ArrivalState>,
    patience: Duration,
    #[cfg(test)]
    pub(crate) checkpoint: super::Checkpoint,
}

impl Arrival {
    /// Opens the network and goes on with what `config.collected` has. Must be called
    /// within a tokio runtime.
    ///
    /// # Errors
    ///
    /// Returns [`Error`] if the storage or the network fails.
    pub async fn open(config: ArrivalConfig) -> Result<Self, Error> {
        let ArrivalConfig {
            device_key,
            network,
            collected,
            destination,
        } = config;
        let prepare = move || {
            fs::create_dir_all(incoming(&collected))?;
            let key = &destination.database_key;
            let staging = Staging::open(&collected.join("staging.db"), key)?;
            let source = staging.value(SOURCE)?;
            let source = source.as_deref().map(Source::decode).transpose()?;
            let staging = Some(staging);
            let desk = Desk {
                collected,
                destination,
                staging,
            };
            Ok::<_, Error>((desk, source))
        };
        let prepared = spawn_blocking(prepare).await;
        let (desk, source) = prepared.map_err(|_| Error::Stopped)??;
        let patience = network.connect_timeout;
        let endpoint = Box::pin(MoveEndpoint::bind(device_key, network)).await?;
        let state = ArrivalState {
            phase: ArrivalPhase::Waiting,
            from: source.as_ref().map(|s| (s.profile, s.name.clone())),
            progress: MoveProgress::default(),
            problem: None,
        };
        let code = None;
        Ok(Self {
            endpoint,
            gate: Mutex::new(Gate { code, source }),
            desk: Arc::new(tokio::sync::Mutex::new(desk)),
            state: watch::Sender::new(state),
            patience,
            #[cfg(test)]
            checkpoint: super::Checkpoint::default(),
        })
    }

    fn gate(&self) -> MutexGuard<'_, Gate> {
        self.gate.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Waits up to `limit` until this device is connected to a relay, and returns
    /// whether it is. Do this before a code is made: without a relay the old device
    /// finds this one only in the same network.
    pub async fn wait_for_relay(&self, limit: Duration) -> bool {
        self.endpoint.wait_for_relay(limit).await
    }

    /// See [`connect_net::Endpoint::network_changed`].
    pub async fn network_changed(&self) {
        self.endpoint.network_changed().await;
    }

    /// Makes a code for the old device, valid for `lifetime`. The one before stops
    /// working.
    ///
    /// If the old device is known already, a new code only tells it where this device
    /// is now.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Random`] if the system cannot supply random bytes.
    pub fn new_code(&self, lifetime: Duration) -> Result<MoveCode, Error> {
        let secret = MoveSecret::generate()?;
        let ends_at = now().saturating_add(lifetime.as_secs());
        self.gate().code = Some((secret.clone(), ends_at));
        Ok(MoveCode::new(&self.endpoint.address(), secret))
    }

    /// How far it is now, and every change from now on.
    #[must_use]
    pub fn state(&self) -> watch::Receiver<ArrivalState> {
        self.state.subscribe()
    }

    /// Receives the profile. Returns when it is complete and the old device has let
    /// go of it. Connections may break and come back in the meantime.
    ///
    /// If the caller stops waiting, what has arrived so far is kept, and it can be
    /// called again. After it has returned a profile, there is nothing more to do
    /// but to [`close`](Self::close) this.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Stopped`] after [`close`](Self::close).
    pub async fn receive(&self) -> Result<Arrived, Error> {
        type Transfer<'a> = Pin<Box<dyn Future<Output = Result<Arrived, Broken>> + Send + 'a>>;
        let mut greetings = JoinSet::new();
        let mut transfer: Option<Transfer<'_>> = None;
        loop {
            select! {
                incoming = self.endpoint.receive(), if greetings.len() < MAX_GREETINGS => {
                    let incoming = incoming.ok_or(Error::Stopped)?;
                    greetings.spawn(meet(incoming, self.patience));
                }
                Some(met) = greetings.join_next() => {
                    let Ok(Some((conn, hello))) = met else {
                        continue;
                    };
                    match self.judge(&conn, &hello) {
                        // A second connection of the old device means that the first
                        // one is dead.
                        Ok((source, record)) => {
                            transfer = Some(Box::pin(self.transfer(conn, source, record)));
                        }
                        Err(refusal) => {
                            tokio::spawn(refuse(conn, refusal));
                        }
                    }
                }
                result = async {
                    match &mut transfer {
                        Some(transfer) => transfer.await,
                        None => std::future::pending().await,
                    }
                } => {
                    transfer = None;
                    match result {
                        Ok(arrived) => return Ok(arrived),
                        Err(broken) => self.state.send_modify(|state| {
                            state.phase = ArrivalPhase::Waiting;
                            state.problem = Some(broken.problem());
                        }),
                    }
                }
            }
        }
    }

    /// Decides whether a device may send its profile.
    fn judge(
        &self,
        conn: &MoveConnection,
        hello: &Hello,
    ) -> Result<(Source, DeviceRecord), Refusal> {
        let record = DeviceRecord::decode(&hello.record).map_err(|_| Refusal::Code)?;
        if record.node() != conn.peer() {
            return Err(Refusal::Code);
        }
        let source = Source {
            node: record.node(),
            profile: record.profile(),
            name: hello.name.clone(),
        };
        let is_readable = hello.version == VERSION && hello.schema <= SCHEMA_VERSION;
        let mut gate = self.gate();
        if is_readable {
            let is_welcome = gate.admit(&source, &hello.secret, now());
            return is_welcome.then_some((source, record)).ok_or(Refusal::Code);
        }
        // Only someone who may come in learns the reason, and the code stays good.
        let mut tried = Gate {
            code: gate.code.clone(),
            source: gate.source.clone(),
        };
        drop(gate);
        Err(if tried.admit(&source, &hello.secret, now()) {
            Refusal::Outdated
        } else {
            Refusal::Code
        })
    }

    /// Receives over one connection.
    async fn transfer(
        &self,
        mut conn: MoveConnection,
        source: Source,
        record: DeviceRecord,
    ) -> Result<Arrived, Broken> {
        let desk = self.desk.clone().lock_owned().await;
        let bytes = source.encode();
        let remember = move |desk: &mut Desk| desk.staging()?.set_value(SOURCE, &bytes);
        let (mut desk, remembered) = at(desk, remember).await?;
        remembered?;
        self.state.send_modify(|state| {
            state.phase = ArrivalPhase::Copying;
            state.from = Some((source.profile, source.name));
            state.problem = None;
        });
        tell(&mut conn, &Reply::Welcome).await?;
        #[cfg(test)]
        self.checkpoint.pass(super::Step::Welcomed).await;

        loop {
            let listing = Arc::new(read_listing(&mut conn).await?);
            let mut collector = Collector {
                arrival: self,
                conn: &mut conn,
                listing: listing.clone(),
                gone: HashSet::new(),
            };
            desk = collector.collect(desk).await?;
            if !listing.is_final {
                tell(&mut conn, &Request::Complete).await?;
                continue;
            }

            self.state
                .send_modify(|state| state.phase = ArrivalPhase::Checking);
            #[cfg(test)]
            self.checkpoint.pass(super::Step::Collected).await;
            let owner = record.profile();
            let assembled;
            (desk, assembled) = at(desk, move |desk| assemble(desk, owner, &listing)).await?;
            let Some((store, lost_files)) = assembled? else {
                // A file was damaged on the disk of this device and is gone now, so
                // the next connection brings it again.
                return Err(Broken::Protocol);
            };
            #[cfg(test)]
            self.checkpoint.pass(super::Step::Assembled).await;
            tell(&mut conn, &Request::Complete).await?;

            // From here to the end nothing waits, so the key is not lost halfway.
            let bytes = zeroize::Zeroizing::new(conn.recv().await?);
            let Answer::Release(key) = decode(&bytes)? else {
                return Err(Broken::Protocol);
            };
            #[cfg(test)]
            self.checkpoint.pass(super::Step::KeyReceived).await;
            let profile = ProfileKey::from_secret_bytes(&key.0);
            // It fails if this is the key of somebody else.
            let record = record
                .successor(&profile, self.endpoint.node_id(), now())
                .map_err(|_| Broken::Protocol)?;
            desk.staging = None;
            return Ok(Arrived {
                profile,
                record,
                store,
                lost_files,
                conn: Confirmation(conn, self.patience),
            });
        }
    }

    /// Closes the network and the files. What has arrived so far stays.
    pub async fn close(&self) {
        self.endpoint.close().await;
        self.desk.lock().await.staging = None;
    }
}

impl std::fmt::Debug for Arrival {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Arrival")
            .field("node", &self.endpoint.node_id())
            .finish_non_exhaustive()
    }
}

/// A profile that is complete on this device. The old device does not act for it any
/// more.
///
/// Store the key and the record so that they survive a crash. Then
/// [`confirm`](Confirmation::confirm), close the [`Arrival`] and start a
/// [`Messenger`](crate::Messenger), which tells all contacts. If the app ends before
/// they are stored, the old device sends the key again.
#[derive(Debug)]
pub struct Arrived {
    /// The identity.
    pub profile: ProfileKey,
    /// The new record, which names this device.
    pub record: DeviceRecord,
    /// The new database.
    pub store: Store,
    /// Files that the old device could not read any more.
    pub lost_files: usize,
    /// The way to tell the old device.
    pub conn: Confirmation,
}

/// Tells the old device that this one has taken over.
#[derive(Debug)]
pub struct Confirmation(MoveConnection, Duration);

impl Confirmation {
    /// Sends the new `record`, after it and the key were stored for good. The old
    /// device then locks at once. If this does not reach it, it asks this device
    /// later, or a contact tells it.
    pub async fn confirm(self, record: &DeviceRecord) {
        let Self(mut conn, patience) = self;
        let record = record.encode();
        let _ = timeout(patience, async {
            if tell(&mut conn, &Request::Taken { record }).await.is_ok() {
                // Closing at once would discard the message.
                conn.closed().await;
            }
        })
        .await;
    }
}

/// Reads the first frame of a device.
async fn meet(incoming: IncomingMove, patience: Duration) -> Option<(MoveConnection, Hello)> {
    let mut conn = incoming.accept().await.ok()?;
    let hello = timeout(patience, hear(conn.split().1)).await;
    Some((conn, hello.ok()?.ok()?))
}

async fn refuse(mut conn: MoveConnection, refusal: Refusal) {
    if tell(&mut conn, &Reply::Refused(refusal)).await.is_ok() {
        let _ = timeout(LAST_WORDS, conn.closed()).await;
    }
}

async fn read_listing(conn: &mut MoveConnection) -> Result<Listing, Broken> {
    let receiver = conn.split().1;
    let Answer::Listing { len } = hear(receiver).await? else {
        return Err(Broken::Protocol);
    };
    if len > MAX_LISTING_LEN {
        return Err(Broken::Protocol);
    }
    let mut bytes = Vec::new();
    while (bytes.len() as u64) < len {
        match hear(receiver).await? {
            Answer::Part(part) if !part.is_empty() => bytes.extend(part),
            _ => return Err(Broken::Protocol),
        }
    }
    let listing: Listing = decode(&bytes)?;
    if listing.pieces.iter().any(|piece| piece.len > MAX_PIECE_LEN) {
        return Err(Broken::Protocol);
    }
    Ok(listing)
}

/// Does blocking work with the files. If the caller stops waiting, the work goes on to
/// its end, and nobody else gets the files before.
async fn at<T: Send + 'static>(
    mut desk: HeldDesk,
    work: impl FnOnce(&mut Desk) -> T + Send + 'static,
) -> Result<(HeldDesk, T), Broken> {
    let run = move || {
        let result = work(&mut desk);
        (desk, result)
    };
    let done = spawn_blocking(run).await;
    done.map_err(|_| Broken::Own(Error::Stopped))
}

/// Something that is missing.
#[derive(Clone, Copy)]
enum Want {
    Piece(u32, Blob),
    File(u32, Blob, u64),
}

impl Want {
    fn bytes(&self) -> u64 {
        match self {
            Self::Piece(_, blob) => blob.len,
            Self::File(_, blob, offset) => blob.len - offset,
        }
    }

    fn request(&self) -> Request {
        match *self {
            Self::Piece(index, _) => Request::Piece { index },
            Self::File(index, _, offset) => Request::File { index, offset },
        }
    }
}

/// Fetches what a listing names.
struct Collector<'a> {
    arrival: &'a Arrival,
    conn: &'a mut MoveConnection,
    listing: Arc<Listing>,
    /// Files that the old device cannot read.
    gone: HashSet<ContentHash>,
}

impl Collector<'_> {
    async fn collect(&mut self, mut desk: HeldDesk) -> Result<HeldDesk, Broken> {
        let total = self.listing.total();
        let mut is_first = true;
        loop {
            let (listing, gone) = (self.listing.clone(), self.gone.clone());
            let wants;
            (desk, wants) = at(desk, move |desk| desk.missing(&listing, &gone)).await?;
            let wants = wants?;
            let bytes = wants.iter().map(Want::bytes).sum();
            if std::mem::take(&mut is_first) {
                tell(self.conn, &Request::Missing { bytes }).await?;
            }
            self.report(total.saturating_sub(bytes), total);
            if wants.is_empty() {
                return Ok(desk);
            }
            desk = self.fetch(desk, &wants, total).await?;
        }
    }

    fn report(&self, done: u64, total: u64) {
        let progress = MoveProgress { done, total };
        self.arrival
            .state
            .send_modify(|state| state.progress = progress);
    }

    /// Asks for everything at once and stores the answers as they come.
    async fn fetch(
        &mut self,
        mut desk: HeldDesk,
        wants: &[Want],
        total: u64,
    ) -> Result<HeldDesk, Broken> {
        let mut done = total.saturating_sub(wants.iter().map(Want::bytes).sum());
        let state = &self.arrival.state;
        let (sender, receiver) = self.conn.split();
        let ask = async {
            for want in wants {
                sender.send(&encode(&want.request())).await?;
            }
            Ok::<_, Broken>(())
        };
        let gone = &mut self.gone;
        let mut arrived = |bytes: usize| {
            done += bytes as u64;
            let progress = MoveProgress { done, total };
            state.send_modify(|state| state.progress = progress);
        };
        let store = async {
            for want in wants {
                match *want {
                    Want::Piece(_, blob) => {
                        let mut content = Vec::new();
                        loop {
                            match hear(receiver).await? {
                                Answer::Part(part) => {
                                    arrived(part.len());
                                    content.extend(part);
                                }
                                Answer::End => break,
                                _ => return Err(Broken::Protocol),
                            }
                            if content.len() as u64 > blob.len {
                                return Err(Broken::Protocol);
                            }
                        }
                        let stored;
                        (desk, stored) =
                            at(desk, move |desk| desk.add_piece(blob, &content)).await?;
                        stored?;
                    }
                    Want::File(_, blob, offset) => {
                        let path = desk.partial(&blob.hash);
                        let open = move |_: &mut Desk| files::open_partial(&path, blob.len);
                        let opened;
                        (desk, opened) = at(desk, open).await?;
                        let (mut file, len) = opened?;
                        if len != offset {
                            return Err(Broken::Own(Error::Stopped));
                        }
                        let mut end = offset;
                        let is_there = loop {
                            match hear(receiver).await? {
                                Answer::Part(part) => {
                                    let (start, len) = (end, part.len());
                                    end += len as u64;
                                    if end > blob.len {
                                        return Err(Broken::Protocol);
                                    }
                                    let write = move |_: &mut Desk| {
                                        files::write_part(&mut file, start, &part).map(|()| file)
                                    };
                                    let written;
                                    (desk, written) = at(desk, write).await?;
                                    file = written?;
                                    #[cfg(test)]
                                    self.arrival.checkpoint.pass(super::Step::PartStored).await;
                                    arrived(len);
                                }
                                Answer::End => break true,
                                Answer::Unavailable => break false,
                                _ => return Err(Broken::Protocol),
                            }
                        };
                        let finish = move |desk: &mut Desk| desk.finish_file(file, blob, is_there);
                        let is_good;
                        (desk, is_good) = at(desk, finish).await?;
                        // What was there before may have been damaged by a power cut.
                        // Then the file is asked for again from the start.
                        if !is_good? && (!is_there || offset == 0) {
                            gone.insert(blob.hash);
                        }
                    }
                }
            }
            Ok(desk)
        };
        let ((), desk) = tokio::try_join!(ask, store)?;
        Ok(desk)
    }
}

fn incoming(collected: &Path) -> PathBuf {
    collected.join("incoming")
}

impl Desk {
    fn staging(&mut self) -> Result<&mut Staging, StoreError> {
        self.staging.as_mut().ok_or(StoreError::NotFound)
    }

    /// Where a complete file waits. Its content was checked before it got this name.
    fn complete(&self, hash: &ContentHash) -> PathBuf {
        incoming(&self.collected).join(hash.to_string())
    }

    fn partial(&self, hash: &ContentHash) -> PathBuf {
        incoming(&self.collected).join(format!("{hash}.part"))
    }

    /// What has to be fetched, except for the files in `gone`.
    fn missing(
        &mut self,
        listing: &Listing,
        gone: &HashSet<ContentHash>,
    ) -> Result<Vec<Want>, Error> {
        let mut wants = Vec::new();
        for (index, piece) in unique(&listing.pieces) {
            if !self.staging()?.has_piece(&piece.hash)? {
                wants.push(Want::Piece(index, piece));
            }
        }
        // An earlier attempt to put the profile together may have moved some.
        let placed: HashMap<ContentHash, u64> = if self.destination.files.is_dir() {
            let store = ContentStore::open(&self.destination.files)?;
            let sizes = listing
                .files
                .iter()
                .filter(|file| store.contains(&file.hash))
                .filter_map(|file| Some((file.hash, store.size(&file.hash)?)));
            sizes.collect()
        } else {
            HashMap::new()
        };
        for (index, file) in unique(&listing.files) {
            let is_there = placed.get(&file.hash) == Some(&file.len)
                || len_of(&self.complete(&file.hash))? == Some(file.len);
            if !is_there && !gone.contains(&file.hash) {
                let part = len_of(&self.partial(&file.hash))?.unwrap_or(0);
                // More than the whole cannot be right.
                let offset = if part > file.len { 0 } else { part };
                wants.push(Want::File(index, file, offset));
            }
        }
        Ok(wants)
    }

    fn add_piece(&mut self, piece: Blob, content: &[u8]) -> Result<(), Broken> {
        if ContentHash::of_reader(content)? != piece.hash {
            return Err(Broken::Protocol);
        }
        Ok(self.staging()?.add_piece(&piece.hash, content)?)
    }

    /// Checks a file and gives it its name. Returns `false`, and deletes it, if it is
    /// not what it should be.
    fn finish_file(&self, file: File, blob: Blob, is_there: bool) -> Result<bool, io::Error> {
        let partial = self.partial(&blob.hash);
        let is_good = is_there && {
            file.sync_all()?;
            ContentHash::of_reader(File::open(&partial)?)? == blob.hash
        };
        drop(file);
        if is_good {
            let complete = self.complete(&blob.hash);
            retry_while_busy(|| fs::rename(&partial, &complete))?;
        } else {
            retry_while_busy(|| files::remove_if_exists(&partial))?;
        }
        Ok(is_good)
    }
}

fn len_of(path: &Path) -> io::Result<Option<u64>> {
    match fs::metadata(path) {
        Ok(found) => Ok(found.is_file().then_some(found.len())),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// Puts the profile of `owner` together from what was collected, and checks it.
/// Returns the database and how many files could not be had, or nothing if a file has
/// to be fetched again.
///
/// It can be interrupted and repeated.
fn assemble(
    desk: &mut Desk,
    owner: ProfileId,
    listing: &Listing,
) -> Result<Option<(Store, usize)>, Error> {
    let staging = desk.staging.take().ok_or(StoreError::NotFound)?;
    let result = assemble_from(desk, &staging, owner, listing);
    desk.staging = Some(staging);
    result
}

fn assemble_from(
    desk: &Desk,
    staging: &Staging,
    owner: ProfileId,
    listing: &Listing,
) -> Result<Option<(Store, usize)>, Error> {
    let destination = &desk.destination;
    if let Some(folder) = destination.database.parent() {
        fs::create_dir_all(folder)?;
    }
    // Of an earlier attempt. The key of the profile was never there, so nobody has
    // used it.
    for suffix in ["", "-wal", "-shm", ".key-check"] {
        let mut path = destination.database.clone().into_os_string();
        path.push(suffix);
        files::remove_if_exists(Path::new(&path))?;
    }
    let pieces = listing.pieces.iter().map(|piece| {
        let content = staging.piece(&piece.hash)?;
        content.ok_or(Error::Store(StoreError::Damaged))
    });
    let mut assembly = Assembly::begin(destination, owner, pieces)?;
    let mut lost_files = 0;
    for hash in assembly.needed() {
        if assembly.keep_file(&hash)? {
            continue;
        }
        let path = desk.complete(&hash);
        if len_of(&path)?.is_none() {
            assembly.give_up(&hash)?;
            lost_files += 1;
            continue;
        }
        match assembly.move_file(hash, &path) {
            Err(error) if files::is_bad_content(&error) => {
                files::remove_if_exists(&path)?;
                return Ok(None);
            }
            moved => moved?,
        }
    }
    let store = assembly.finish()?;
    store.check_integrity()?;
    Ok(Some((store, lost_files)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(seed: u8) -> Source {
        let key = ProfileKey::from_secret_bytes(&[seed; 32]).public();
        Source {
            node: NodeId::from_bytes(*key.as_bytes()).unwrap(),
            profile: key,
            name: "Alice".into(),
        }
    }

    #[test]
    fn a_code_lets_one_device_in_before_its_time_is_over() {
        let secret = MoveSecret::generate().unwrap();
        let gate = || Gate {
            code: Some((secret.clone(), 100)),
            source: None,
        };
        let other = MoveSecret::generate().unwrap();
        assert!(!gate().admit(&source(1), &other, 50));
        assert!(!gate().admit(&source(1), &secret, 100));

        let mut gate = gate();
        assert!(gate.admit(&source(1), &secret, 99));
        // The first device may come back at any time, everyone else is too late.
        assert!(gate.admit(&source(1), &other, 1000));
        assert!(!gate.admit(&source(2), &secret, 99));
        gate.code = Some((other.clone(), 2000));
        assert!(!gate.admit(&source(2), &other, 1500));
        let same_device = Source {
            profile: source(2).profile,
            ..source(1)
        };
        assert!(!gate.admit(&same_device, &other, 1500));
    }

    #[test]
    fn the_source_is_remembered() {
        let source = source(3);
        assert_eq!(Source::decode(&source.encode()).unwrap(), source);
        assert!(Source::decode(b"nonsense").is_err());
    }
}
