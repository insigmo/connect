use std::{
    collections::HashSet,
    fmt,
    fs::File,
    path::PathBuf,
    sync::{Arc, Mutex, PoisonError, RwLock},
    time::Duration,
};

use connect_core::{
    contact_request::is_valid_name,
    content_store::{ContentHash, ContentStore},
    identity::{
        DeviceRecord, InviteAddress, InviteAddressProof, ProfileId, ProfileKey, RecordDecision,
    },
    invite::{Invite, InviteKind, InviteSecret},
    quantum::safety_number,
};
use connect_net::{
    Bootstrap, DeviceKey, Endpoint, InviteEndpoint, InviteKey, PathInfo, RelayState, Relays,
};
use connect_store::{
    Attachment, ContactState, MessageContent, MessageId, MessageRef, Position, Store, StoreError,
};
use tokio::{
    sync::{Notify, Semaphore, watch},
    task::spawn_blocking,
};

use crate::{
    CallId, CallState, CallSupport, Error, Event, Events,
    call::Call,
    calls::Calls,
    context::{Context, MAX_DIALS, Network, now, placeholder_name},
    events, files,
    groups::Groups,
    handover::Offers,
    moving::{Moves, Outgoing},
    network,
    peers::Peers,
    protocol::{FIRST_WITH_CALLS, Signal, is_about, is_photo},
    whereabouts,
    worker::Worker,
};

/// The setting that holds the picture of the owner.
const PHOTO: &str = "photo";
/// The setting that holds what the owner says about themselves.
const ABOUT: &str = "about";

/// Everything a [`Messenger`] needs.
#[derive(Debug)]
pub struct Config {
    /// The owner's identity.
    pub profile: ProfileKey,
    /// What the owner calls themselves. Contacts and the issuers of followed
    /// invites see it, and members of groups.
    pub name: String,
    /// The secret key of this device.
    pub device_key: DeviceKey,
    /// The owner's signed statement that their profile is on this device.
    pub record: DeviceRecord,
    /// The key of the address at which strangers are received.
    pub invite_key: InviteKey,
    /// Relays and paths. Without relays there are no invites.
    pub network: connect_net::Config,
    /// Whether contacts are to find this device through the public hash table
    /// after it and theirs have both changed, and by which nodes it is entered.
    /// Its nodes see the IP address of this device.
    pub beacon: Option<Bootstrap>,
    /// The owner's database.
    pub store: Store,
    /// The files of the owner.
    pub files: ContentStore,
    /// Folder for unfinished downloads, on the same file system as `files`. It
    /// is created if needed. Nothing else may use it.
    pub downloads: PathBuf,
    /// What this device can do in a call. Nothing if it cannot make calls: then
    /// callers are told so.
    pub calls: Option<CallSupport>,
    /// The names of [settings](Store::setting) that belong to this device, above all
    /// that of its record. A move to a new device leaves them out.
    pub device_settings: &'static [&'static str],
}

/// A file to send.
#[derive(Clone, PartialEq, Eq)]
pub struct OutgoingFile {
    /// Where it is now. It is copied unless its content is already stored.
    pub path: PathBuf,
    /// The name that the recipient sees.
    pub name: String,
}

/// Shows no names, which are private.
impl fmt::Debug for OutgoingFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("OutgoingFile(..)")
    }
}

/// A message to send.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Draft {
    /// The text, or the caption of the files.
    pub text: String,
    /// Files in the order in which to show them.
    pub files: Vec<OutgoingFile>,
    /// The message that this one answers.
    pub reply_to: Option<MessageRef>,
    /// It is to make no sound where it arrives.
    pub quiet: bool,
}

impl Draft {
    /// A message that is only text.
    #[must_use]
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            ..Self::default()
        }
    }
}

/// Shows no text, which is private.
impl fmt::Debug for Draft {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Draft")
            .field("files", &self.files.len())
            .finish_non_exhaustive()
    }
}

/// A running messenger. Clones share it.
///
/// Call [`stop`](Self::stop) at the end. When the last clone is dropped without
/// that, the messenger stops by itself a little later.
#[derive(Clone)]
pub struct Messenger {
    pub(crate) context: Arc<Context>,
    /// Dropping the last one stops the messenger.
    stop: Arc<watch::Sender<bool>>,
    finished: watch::Receiver<bool>,
}

impl Messenger {
    /// Opens the network and starts delivering. Must be called within a tokio
    /// runtime.
    ///
    /// If the profile is known to have moved to another device, the messenger
    /// starts [locked](Self::is_locked) and without network.
    ///
    /// # Errors
    ///
    /// Returns [`Error`] if the parts of `config` do not belong together, or if
    /// the storage or the network fails.
    pub async fn start(config: Config) -> Result<(Self, Events), Error> {
        let Config {
            profile,
            name,
            device_key,
            record,
            invite_key,
            network: net,
            beacon,
            mut store,
            mut files,
            downloads,
            calls,
            device_settings,
        } = config;
        let own = profile.public();
        if record.profile() != own || store.owner() != own {
            return Err(Error::WrongProfile);
        }
        if !is_valid_name(&name) {
            return Err(Error::InvalidName);
        }

        let folder = downloads.clone();
        let invite_address = invite_key.address();
        let own_record = record.clone();
        let prepare = move || {
            let is_locked = prepare(&mut store, &mut files, &folder, &own_record, invite_address)?;
            let contacts = approved_contacts(&store)?;
            let is_held = Outgoing::read(&store)?.is_some_and(|known| known.is_released);
            Ok::<_, Error>((store, files, is_locked, is_held, contacts))
        };
        let prepared = spawn_blocking(prepare).await;
        let (store, files, is_locked, is_held, contacts) =
            prepared.map_err(|_| Error::Stopped)??;

        let relays = match &net.relays {
            Relays::Urls(urls) => urls.clone(),
            _ => Vec::new(),
        };
        let has_relays = !relays.is_empty() || net.relays == Relays::PublicForDevelopment;
        let patience = net.connect_timeout;
        let net_paths = net.paths;
        let invite_proof = InviteAddressProof::issue(&profile, invite_address);
        let network = if is_locked {
            None
        } else {
            let invites = if has_relays {
                let relays = net.relays.clone();
                let binding = InviteEndpoint::bind(invite_key, &invite_proof, relays, patience);
                Some(Box::pin(binding).await?)
            } else {
                None
            };
            let endpoint = Box::pin(Endpoint::bind(device_key, &profile, &record, net)).await?;
            Some(Network { endpoint, invites })
        };

        let (reporter, events) = events::channel();
        if is_locked {
            reporter.report(Event::Locked);
        }
        let photo = watch::Sender::new(store.setting(PHOTO)?);
        let about = store.setting(ABOUT)?;
        let about =
            watch::Sender::new(about.map(|bytes| String::from_utf8_lossy(&bytes).into_owned()));
        let context = Arc::new(Context {
            beacon: whereabouts::enter(beacon, is_locked, net_paths),
            searched: Mutex::default(),
            whereabouts_due: Notify::new(),
            photo,
            about,
            profile,
            name: RwLock::new(name),
            record,
            invite_proof,
            relays,
            patience,
            network,
            db: Worker::start("connect-database", store)?,
            files: Worker::start("connect-files", files)?,
            downloads,
            reporter: Arc::new(reporter),
            peers: Arc::new(Peers::new(own)),
            calls: Calls::new(calls),
            offers: Offers::default(),
            groups: Groups::default(),
            dials: Semaphore::new(MAX_DIALS),
            deliveries: Notify::new(),
            followed: Notify::new(),
            greetings: Mutex::new(contacts),
            is_locked: watch::Sender::new(is_locked),
            is_held: watch::Sender::new(is_held),
            is_quiet: watch::Sender::new(false),
            moves: Moves::default(),
            device_settings,
            backing_up: Arc::default(),
        });
        if !is_locked && !is_held {
            context.enter_groups().await?;
        }
        Ok((Self::supervised(context), events))
    }

    /// Keeps the connections of `context` up until the messenger is stopped.
    fn supervised(context: Arc<Context>) -> Self {
        let (stop, stop_signal) = watch::channel(false);
        let (finished_signal, finished) = watch::channel(false);
        tokio::spawn(network::supervise(
            context.clone(),
            stop_signal,
            finished_signal,
        ));
        Self {
            context,
            stop: Arc::new(stop),
            finished,
        }
    }

    /// Closes all connections, the database and the content store. When it
    /// returns, both can be opened again. Every later command fails with
    /// [`Error::Stopped`].
    pub async fn stop(&self) {
        self.stop.send_replace(true);
        // An error means that the runtime is shutting down.
        let _ = self.finished.clone().wait_for(|finished| *finished).await;
    }

    /// The owner's profile.
    #[must_use]
    pub fn profile(&self) -> ProfileId {
        self.context.record.profile()
    }

    /// Whether the profile has moved to another device. The database can still
    /// be [read](Self::read); every change fails with [`Error::Locked`]. During the
    /// last steps of a [move](Self::start_move) changes fail with [`Error::Moving`].
    #[must_use]
    pub fn is_locked(&self) -> bool {
        *self.context.is_locked.borrow()
    }

    /// Whether there is a connection to this contact now.
    #[must_use]
    pub fn is_online(&self, contact: &ProfileId) -> bool {
        self.context.peers.current(contact).is_some()
    }

    /// Tells a contact that the owner is writing to them, if there is a connection. Later it
    /// is worth nothing, so it is neither stored nor repeated.
    pub fn tell_typing(&self, contact: &ProfileId) {
        if self.is_locked() {
            return;
        }
        if let Some(session) = self.context.peers.current(contact)
            && session.version() >= FIRST_WITH_CALLS
        {
            session.signal(&Signal::Typing);
        }
    }

    /// How packets reach this contact now. `None` without a connection, and for a
    /// moment while no path is selected.
    #[must_use]
    pub fn path(&self, contact: &ProfileId) -> Option<PathInfo> {
        self.context.peers.current(contact)?.conn.path()
    }

    /// Waits up to `limit` until this device is connected to a relay, and
    /// returns whether it is. Returns `false` at once without relays and when
    /// the messenger is locked. Without a relay nobody can be reached except on
    /// the paths that contacts remember.
    pub async fn wait_for_relay(&self, limit: Duration) -> bool {
        match &self.context.network {
            Some(network) if !self.is_locked() => network.endpoint.wait_for_relay(limit).await,
            _ => false,
        }
    }

    /// Finds out why [`wait_for_relay`](Self::wait_for_relay) failed, to tell the
    /// user. Call it once after a failure, not in a loop; see
    /// [`Endpoint::diagnose_relay`]. Nothing if the messenger is locked and uses
    /// no network.
    pub async fn diagnose_relay(&self) -> Option<RelayState> {
        match &self.context.network {
            Some(network) if !self.is_locked() => Some(network.endpoint.diagnose_relay().await),
            _ => None,
        }
    }

    /// Changes what the owner calls themselves. Those who get to know the owner
    /// from now on see it; for others the name they have stays. Groups get it at the next
    /// start. The caller
    /// stores it and passes it to [`start`](Self::start) the next time.
    ///
    /// # Errors
    ///
    /// Returns [`Error::InvalidName`].
    pub fn set_name(&self, name: String) -> Result<(), Error> {
        if !is_valid_name(&name) {
            return Err(Error::InvalidName);
        }
        let known = &self.context.name;
        *known.write().unwrap_or_else(PoisonError::into_inner) = name;
        Ok(())
    }

    /// Shows `jpeg` to the contacts as the picture of the owner from now on, or
    /// none if it is empty.
    ///
    /// # Errors
    ///
    /// Returns [`Error::InvalidPhoto`] if it is not a JPEG of at most 48 KiB, or
    /// another [`Error`] if it cannot be stored.
    pub async fn set_photo(&self, jpeg: Vec<u8>) -> Result<(), Error> {
        if !is_photo(&jpeg) {
            return Err(Error::InvalidPhoto);
        }
        self.save_setting(PHOTO, jpeg.clone()).await?;
        self.context.photo.send_replace(Some(jpeg));
        // Those who are not connected get it now, not with the next message.
        self.context.greet(self.read(approved_contacts).await?);
        Ok(())
    }

    /// Shows these words to the contacts about the owner from now on, or nothing
    /// if they are empty.
    ///
    /// # Errors
    ///
    /// Returns [`Error::InvalidAbout`] for more than 200 characters or control
    /// characters, or another [`Error`] if they cannot be stored.
    pub async fn set_about(&self, about: &str) -> Result<(), Error> {
        let about = about.trim();
        if !is_about(about) {
            return Err(Error::InvalidAbout);
        }
        self.save_setting(ABOUT, about.as_bytes().to_vec()).await?;
        self.context.about.send_replace(Some(about.to_owned()));
        self.context.greet(self.read(approved_contacts).await?);
        Ok(())
    }

    /// What the owner says about themselves, often nothing.
    #[must_use]
    pub fn about(&self) -> String {
        self.context.about.borrow().clone().unwrap_or_default()
    }

    /// The picture of the owner, empty if they show none.
    #[must_use]
    pub fn photo(&self) -> Vec<u8> {
        self.context.photo.borrow().clone().unwrap_or_default()
    }

    /// Stores a value of the application with [`Store::set_setting`].
    ///
    /// # Errors
    ///
    /// Returns [`Error`] if it cannot be stored.
    pub async fn save_setting(&self, name: &'static str, value: Vec<u8>) -> Result<(), Error> {
        self.write(move |store| store.set_setting(name, &value))
            .await
    }

    /// Reads from the database, for example with
    /// [`Store::messages`] or [`Store::contacts`]. `query` runs on the database
    /// thread, so everything else waits while it does.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Stopped`] or the error of `query`.
    pub async fn read<T: Send + 'static>(
        &self,
        query: impl FnOnce(&Store) -> Result<T, StoreError> + Send + 'static,
    ) -> Result<T, Error> {
        Ok(self.context.db.run(|store| query(store)).await??)
    }

    pub(crate) async fn write<T: Send + 'static>(
        &self,
        change: impl FnOnce(&mut Store) -> Result<T, StoreError> + Send + 'static,
    ) -> Result<T, Error> {
        let context = self.context.clone();
        let checked = move |store: &mut Store| {
            // Here and not before: a change that comes after the last look at the
            // content for a move would be lost.
            context.check_active()?;
            Ok::<_, Error>(change(store)?)
        };
        self.context.db.run(checked).await?
    }

    /// Where a stored file is, for reading only.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Files`] if it is not in the content store.
    pub async fn file_path(&self, hash: ContentHash) -> Result<PathBuf, Error> {
        Ok(self
            .context
            .files
            .run(move |files| files.path(&hash))
            .await??)
    }

    /// Makes an invite and gets ready to receive those who follow it. A
    /// permanent one is valid until it is revoked.
    ///
    /// # Errors
    ///
    /// Returns [`Error::NoRelay`] without relays, or another [`Error`].
    pub async fn create_invite(&self, kind: InviteKind) -> Result<Invite, Error> {
        self.context.check_active()?;
        let invites = self.context.network()?.invites.as_ref();
        let invites = invites.ok_or(Error::NoRelay)?;
        let (key, address, relay) = (
            &self.context.profile,
            invites.address(),
            invites.relay_hint(),
        );
        let invite = match kind {
            InviteKind::OneTime => Invite::one_time(key, address, relay, now()),
            InviteKind::Permanent => Invite::permanent(key, address, relay, None),
        }?;
        let registered = invite.clone();
        self.write(move |store| {
            let mut requests = store.contact_requests()?;
            requests.invites_mut().forget_expired(now());
            // It fails only for a foreign or known invite. This one is neither.
            let _ = requests.invites_mut().register(&registered);
            store.save_contact_requests(&requests)
        })
        .await?;
        Ok(invite)
    }

    /// The owner's invites that can still be followed, oldest first.
    ///
    /// # Errors
    ///
    /// Returns [`Error`] if the database cannot be read.
    pub async fn invites(&self) -> Result<Vec<Invite>, Error> {
        self.read(|store| {
            let requests = store.contact_requests()?;
            Ok(requests.invites().active(now()).cloned().collect())
        })
        .await
    }

    /// Stops an invite from being accepted. Requests that came in through it
    /// stay. Returns `false` if there is no such invite.
    ///
    /// # Errors
    ///
    /// Returns [`Error`] if the change cannot be stored.
    pub async fn revoke_invite(&self, secret: InviteSecret) -> Result<bool, Error> {
        self.write(move |store| {
            let mut requests = store.contact_requests()?;
            let is_known = requests.invites_mut().revoke(&secret);
            store.save_contact_requests(&requests)?;
            Ok(is_known)
        })
        .await
    }

    /// Asks the issuer of an invite to become a contact, now and later until
    /// they decide. The outcome is an [`Event::FollowedInvitesChanged`]; see
    /// [`Store::followed_invites`] and [`Store::contacts`].
    ///
    /// Call it only after the user agreed to add this person: the issuer may
    /// approve at once and then learns this device. Without a `name` the
    /// contact gets the one that they use themselves.
    ///
    /// # Errors
    ///
    /// Returns [`Error::NoRelay`] without relays, [`StoreError::OwnProfile`] for
    /// the owner's invite, or another [`Error`].
    pub async fn follow_invite(&self, invite: Invite, name: Option<String>) -> Result<(), Error> {
        self.context.check_active()?;
        if self.context.network()?.invites.is_none() {
            return Err(Error::NoRelay);
        }
        let name = name.unwrap_or_else(|| placeholder_name(&invite.issuer()));
        self.write(move |store| store.follow_invite(&invite, &name, now()))
            .await?;
        self.context.reporter.report(Event::FollowedInvitesChanged);
        self.context.followed.notify_one();
        Ok(())
    }

    /// Stops asking the issuer of an invite. Returns `false` if none of theirs
    /// was followed.
    ///
    /// # Errors
    ///
    /// Returns [`Error`] if the change cannot be stored.
    pub async fn forget_followed_invite(&self, issuer: ProfileId) -> Result<bool, Error> {
        let is_known = self
            .write(move |store| store.forget_followed_invite(&issuer))
            .await?;
        self.context.reporter.report(Event::FollowedInvitesChanged);
        Ok(is_known)
    }

    /// Accepts a person who asked to become a contact. They appear among the
    /// contacts when they ask the next time, because only then their device
    /// becomes known.
    ///
    /// # Errors
    ///
    /// Returns [`Error::UnknownRequest`] if they have not asked, or another
    /// [`Error`].
    pub async fn approve_request(&self, profile: ProfileId) -> Result<(), Error> {
        self.decide(profile, true).await
    }

    /// Turns a person away who asked to become a contact. They learn only that
    /// they were refused.
    ///
    /// # Errors
    ///
    /// Returns [`Error::UnknownRequest`] if they have not asked, or another
    /// [`Error`].
    pub async fn decline_request(&self, profile: ProfileId) -> Result<(), Error> {
        self.decide(profile, false).await
    }

    async fn decide(&self, profile: ProfileId, approve: bool) -> Result<(), Error> {
        let is_known = self
            .write(move |store| {
                let mut requests = store.contact_requests()?;
                let is_known = if approve {
                    requests.approve(profile)
                } else {
                    requests.decline(profile)
                };
                if is_known {
                    store.save_contact_requests(&requests)?;
                }
                Ok(is_known)
            })
            .await?;
        if !is_known {
            return Err(Error::UnknownRequest);
        }
        self.context.reporter.report(Event::RequestsChanged);
        Ok(())
    }

    /// Stores a message and sends it as soon as the contact is online.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Files`] or [`Error::Io`] if a file cannot be read or
    /// copied, or another [`Error`]. Nothing is sent then.
    pub async fn send(&self, contact: ProfileId, draft: Draft) -> Result<MessageRef, Error> {
        self.context.check_active()?;
        let message = MessageRef {
            author: self.profile(),
            id: MessageId::generate()?,
        };
        let Draft {
            text,
            files: outgoing,
            reply_to,
            quiet,
        } = draft;
        let attachments = if outgoing.is_empty() {
            Vec::new()
        } else {
            self.context
                .files
                .run(move |files| import(files, contact, message, outgoing))
                .await??
        };
        let used: files::Uses = attachments.iter().map(|a| (message, a.hash)).collect();
        let content = MessageContent {
            text,
            attachments,
            reply_to,
        };
        let queued = self
            .change_conversation(contact, move |store| {
                store.send_message(&contact, message.id, content, now())?;
                if quiet {
                    store.set_quiet(&contact, message)?;
                }
                Ok(())
            })
            .await;
        if queued.is_err() {
            self.release(contact, used).await?;
        }
        queued.map(|()| message)
    }

    /// Pins a message for both sides of a conversation, or takes the pin away.
    ///
    /// # Errors
    ///
    /// Returns the errors of [`Store::pin_message`] or another [`Error`].
    pub async fn pin(&self, contact: ProfileId, message: Option<MessageRef>) -> Result<(), Error> {
        self.change_conversation(contact, move |store| {
            store.pin_message(&contact, message, now())
        })
        .await
    }

    /// Changes the text of one of the owner's messages.
    ///
    /// # Errors
    ///
    /// Returns the errors of [`Store::edit_message`] or another [`Error`].
    pub async fn edit(
        &self,
        contact: ProfileId,
        message: MessageRef,
        text: String,
    ) -> Result<(), Error> {
        self.change_conversation(contact, move |store| {
            store.edit_message(&contact, message, text, now())
        })
        .await
    }

    /// Deletes one of the owner's messages on both devices, with its files.
    ///
    /// # Errors
    ///
    /// Returns the errors of [`Store::delete_message`] or another [`Error`].
    pub async fn delete(&self, contact: ProfileId, message: MessageRef) -> Result<(), Error> {
        let used = self
            .change_conversation(contact, move |store| {
                let used = files::used_by(store, &contact, message)?;
                store.delete_message(&contact, message, now())?;
                Ok(used)
            })
            .await?;
        self.release(contact, used).await
    }

    /// Empties the conversation with a contact on this device, files included.
    /// The contact stays one, keeps their own copy and is not told.
    ///
    /// # Errors
    ///
    /// Returns the errors of [`Store::clear_conversation`] or another [`Error`].
    pub async fn clear_conversation(&self, contact: ProfileId) -> Result<(), Error> {
        let used: files::Uses = self
            .change_conversation(contact, move |store| {
                let all = store.file_uses()?.into_iter();
                let theirs = all.filter(|used| used.contact == contact);
                let released = theirs.map(|used| (used.message, used.hash)).collect();
                store.clear_conversation(&contact)?;
                Ok(released)
            })
            .await?;
        self.release(contact, used).await
    }

    /// Sets the owner's reaction to any message, or takes it back.
    ///
    /// # Errors
    ///
    /// Returns the errors of [`Store::react`] or another [`Error`].
    pub async fn react(
        &self,
        contact: ProfileId,
        message: MessageRef,
        reaction: Option<String>,
    ) -> Result<(), Error> {
        self.change_conversation(contact, move |store| {
            store.react(&contact, message, reaction, now())
        })
        .await
    }

    /// The number to compare with a contact, see
    /// [`safety_number`](connect_core::quantum::safety_number). Nothing until
    /// the contact has proven their second key.
    ///
    /// # Errors
    ///
    /// Returns an [`Error`] if the database cannot be read.
    pub async fn safety_number(&self, contact: ProfileId) -> Result<Option<String>, Error> {
        let known = self.read(move |store| store.contact(&contact)).await?;
        let Some(theirs) = known.and_then(|known| known.quantum) else {
            return Ok(None);
        };
        let own = (self.profile(), self.context.profile.quantum().id());
        Ok(Some(safety_number(own, (contact, theirs))))
    }

    /// Sets whether contacts are told what the owner has read.
    ///
    /// # Errors
    ///
    /// Returns the errors of [`Store::set_read_receipts`] or another [`Error`].
    pub async fn set_read_receipts(&self, send: bool) -> Result<(), Error> {
        self.write(move |store| store.set_read_receipts(send)).await
    }

    /// Marks the contact's messages up to and including `through` as read and
    /// tells the contact, unless [read receipts](Store::read_receipts) are off.
    ///
    /// # Errors
    ///
    /// Returns the errors of [`Store::mark_read`] or another [`Error`].
    pub async fn mark_read(&self, contact: ProfileId, through: Position) -> Result<(), Error> {
        self.change_conversation(contact, move |store| {
            store.mark_read(&contact, through, now()).map(|_| ())
        })
        .await
    }

    /// Fetches a file of the contact's message that was larger than the limit
    /// or could not be had before.
    ///
    /// # Errors
    ///
    /// Returns [`Error::UnknownFile`] if there is no such file, or another
    /// [`Error`].
    pub async fn request_file(
        &self,
        contact: ProfileId,
        message: MessageRef,
        hash: ContentHash,
    ) -> Result<(), Error> {
        let is_known = self
            .change_conversation(contact, move |store| {
                store.request_file(&contact, message, &hash)
            })
            .await?;
        if is_known {
            Ok(())
        } else {
            Err(Error::UnknownFile)
        }
    }

    /// Sets the size in bytes up to which files are fetched without asking. See
    /// [`Store::incoming_file_limit`].
    ///
    /// # Errors
    ///
    /// Returns [`Error`] if the change cannot be stored.
    pub async fn set_incoming_file_limit(&self, limit: u64) -> Result<(), Error> {
        let contacts = self
            .write(move |store| {
                store.set_incoming_file_limit(limit)?;
                approved_contacts(store)
            })
            .await?;
        for contact in &contacts {
            self.context.wake(contact);
        }
        Ok(())
    }

    /// Changes the name shown for a contact.
    ///
    /// # Errors
    ///
    /// Returns the errors of [`Store::rename_contact`] or another [`Error`].
    pub async fn rename_contact(&self, contact: ProfileId, name: String) -> Result<(), Error> {
        self.write(move |store| store.rename_contact(&contact, &name))
            .await?;
        self.context.reporter.report(Event::ContactsChanged);
        Ok(())
    }

    /// Cuts a contact off. The conversation stays, and what waits for them is
    /// kept until they are unblocked.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownContact`] or another [`Error`].
    pub async fn block_contact(&self, contact: ProfileId) -> Result<(), Error> {
        self.write(move |store| store.set_contact_state(&contact, ContactState::Blocked))
            .await?;
        self.context.leave_call_with(&contact);
        self.context.peers.close(&contact);
        self.context.groups.close(&contact);
        self.context.reporter.report(Event::ContactsChanged);
        self.context.reporter.report(Event::GroupsChanged);
        Ok(())
    }

    /// Lets a blocked contact in again.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownContact`] or another [`Error`].
    pub async fn unblock_contact(&self, contact: ProfileId) -> Result<(), Error> {
        self.write(move |store| {
            store.set_contact_state(&contact, ContactState::Approved)?;
            store.retry_now(&contact)
        })
        .await?;
        self.context.reporter.report(Event::ContactsChanged);
        self.context.greet([contact]);
        Ok(())
    }

    /// Removes a contact with the whole conversation and its files. They have
    /// to be invited again to come back, and are not told.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownContact`] or another [`Error`].
    pub async fn remove_contact(&self, contact: ProfileId) -> Result<(), Error> {
        let used: files::Uses = self
            .write(move |store| {
                let all = store.file_uses()?.into_iter();
                let theirs = all.filter(|used| used.contact == contact);
                let released = theirs.map(|used| (used.message, used.hash)).collect();
                store.remove_contact(&contact)?;
                Ok(released)
            })
            .await?;
        self.context.leave_call_with(&contact);
        self.context.peers.close(&contact);
        self.context.reporter.report(Event::ContactsChanged);
        self.release(contact, used).await?;
        let downloads = self.context.downloads.clone();
        // What a download is still writing to is removed at the next start.
        let remove = move || files::remove_partials_of(&downloads, &contact);
        let _ = spawn_blocking(remove).await;
        Ok(())
    }

    /// Tries again at once to reach everyone, for example because the network is
    /// back or the application came to the foreground.
    ///
    /// # Errors
    ///
    /// Returns [`Error`] if the messenger is stopped or locked or the database
    /// fails.
    pub async fn retry_now(&self) -> Result<(), Error> {
        if let Some(network) = &self.context.network {
            // First, so that nobody is called through a network that is gone.
            network.endpoint.network_changed().await;
            if let Some(invites) = &network.invites {
                invites.network_changed().await;
            }
        }
        self.context.moves.retry();
        if *self.context.is_held.borrow() {
            // Nobody but the new device matters now.
            return Ok(());
        }
        let contacts = self
            .write(|store| {
                store.retry_all_now()?;
                approved_contacts(store)
            })
            .await?;
        self.context.greet(contacts);
        self.context.followed.notify_one();
        self.context.greet_members().await
    }

    /// Calls a contact and returns the id of the call. It does not need a
    /// connection yet: the messenger tries to make one until the time to ring is
    /// over. [`Event::Call`] tells how it goes on.
    ///
    /// If this contact is calling at the same moment, their call is accepted
    /// instead. If the devices have no video codec in common, a video call becomes
    /// an audio call.
    ///
    /// # Errors
    ///
    /// Returns [`Error::NoCalls`] if this device cannot make calls,
    /// [`Error::InCall`] during a call with someone else,
    /// [`StoreError::UnknownContact`], [`StoreError::ContactNotApproved`] or
    /// another [`Error`].
    pub async fn start_call(&self, contact: ProfileId, video: bool) -> Result<CallId, Error> {
        self.context.check_active()?;
        self.context.network()?;
        let known = self.read(move |store| store.contact(&contact)).await?;
        let known = known.ok_or(StoreError::UnknownContact)?;
        if known.state != ContactState::Approved {
            return Err(StoreError::ContactNotApproved.into());
        }
        self.context.start_call(contact, video)
    }

    /// Answers an incoming call, with the camera on if `video`. It becomes
    /// [active](crate::CallPhase::Active) at once if the caller is connected. Must
    /// be called within a tokio runtime.
    ///
    /// # Errors
    ///
    /// Returns [`Error::UnknownCall`] if the call is over.
    pub fn accept_call(&self, id: CallId, video: bool) -> Result<(), Error> {
        self.context.accept_call(id, video)
    }

    /// Declines an incoming call, gives up an outgoing one or hangs up. Must be
    /// called within a tokio runtime.
    ///
    /// # Errors
    ///
    /// Returns [`Error::UnknownCall`] if the call is over already.
    pub fn end_call(&self, id: CallId) -> Result<(), Error> {
        self.context.end_call(id)
    }

    /// Tells the contact that the microphone is off or on. The caller stops
    /// recording: this only passes on the state.
    ///
    /// # Errors
    ///
    /// Returns [`Error::UnknownCall`] if the call is over.
    pub fn set_call_muted(&self, id: CallId, muted: bool) -> Result<(), Error> {
        self.context.set_call_sources(id, |own| own.muted = muted)
    }

    /// Turns the video of this side on or off and tells the contact. It stays off if
    /// the devices have no codec in common.
    ///
    /// # Errors
    ///
    /// Returns [`Error::UnknownCall`] if the call is over.
    pub fn set_call_camera(&self, id: CallId, camera: bool) -> Result<(), Error> {
        self.context.set_call_sources(id, |own| own.camera = camera)
    }

    /// Starts or ends a recording of the call by the owner and tells the contact. It
    /// stays off while the contact cannot be told, see [`CallRecording::possible`](crate::CallRecording). The
    /// caller keeps the sound: this only passes on the state.
    ///
    /// # Errors
    ///
    /// Returns [`Error::UnknownCall`] if the call is over.
    pub fn set_call_recording(&self, id: CallId, on: bool) -> Result<(), Error> {
        self.context.set_call_recording(id, on)
    }

    /// The call that is going on, for an interface that has just been opened.
    #[must_use]
    pub fn current_call(&self) -> Option<CallState> {
        self.context.calls.current()
    }

    /// The media of an active call. One set of devices has to serve them: take
    /// frames and events from it, and feed it with sound for every 20 ms, silence
    /// included. It ends by itself together with the call.
    ///
    /// Ask on every [`Event::Call`]: if the connection breaks before anything was
    /// heard, the same call gets other media.
    #[must_use]
    pub fn call_media(&self, id: CallId) -> Option<Arc<Call>> {
        self.context.calls.media(id)
    }

    /// Changes a conversation and gets the change on its way. The user is
    /// active, so an earlier failure to reach the contact does not count.
    async fn change_conversation<T: Send + 'static>(
        &self,
        contact: ProfileId,
        change: impl FnOnce(&mut Store) -> Result<T, StoreError> + Send + 'static,
    ) -> Result<T, Error> {
        let result = self
            .write(move |store| {
                let result = change(store)?;
                // The change is stored already, so this must not turn it into a
                // failure.
                let _ = store.retry_now(&contact);
                Ok(result)
            })
            .await?;
        self.context.report_conversation(contact);
        self.context.wake(&contact);
        Ok(result)
    }

    async fn release(&self, contact: ProfileId, used: files::Uses) -> Result<(), Error> {
        if used.is_empty() {
            return Ok(());
        }
        let release = move |files: &mut ContentStore| files::release(files, &contact, &used);
        self.context.files.run(release).await
    }
}

impl fmt::Debug for Messenger {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Messenger")
            .field("profile", &self.profile())
            .finish_non_exhaustive()
    }
}

/// Repairs the storage after a crash and returns whether the profile has moved
/// to another device.
fn prepare(
    store: &mut Store,
    files: &mut ContentStore,
    downloads: &std::path::Path,
    record: &DeviceRecord,
    invite_address: InviteAddress,
) -> Result<bool, Error> {
    files::reconcile(store, files, downloads)?;
    store.close_open_call(now())?;
    let superseding = store.superseding_record()?;
    if superseding.is_some_and(|newer| record.evaluate(&newer) == RecordDecision::Replace) {
        return Ok(true);
    }
    let mut requests = store.contact_requests()?;
    if requests
        .invites_mut()
        .revoke_other_addresses(invite_address)
        > 0
    {
        store.save_contact_requests(&requests)?;
    }
    Ok(false)
}

pub(crate) fn approved_contacts(store: &Store) -> Result<HashSet<ProfileId>, StoreError> {
    let contacts = store.contacts()?.into_iter();
    let approved = contacts.filter(|contact| contact.state == ContactState::Approved);
    Ok(approved.map(|contact| contact.profile).collect())
}

/// Puts files into the content store for a message that is about to be stored.
fn import(
    files: &mut ContentStore,
    contact: ProfileId,
    message: MessageRef,
    outgoing: Vec<OutgoingFile>,
) -> Result<Vec<Attachment>, Error> {
    let owner = files::owner_id(&contact, message);
    let mut attachments: Vec<Attachment> = Vec::new();
    for OutgoingFile { path, name } in outgoing {
        let imported = File::open(path)
            .map_err(Error::from)
            .and_then(|file| Ok(files.import(file, &owner)?));
        match imported {
            Ok(hash) => attachments.push(Attachment {
                hash,
                file_name: name,
                size: files.size(&hash).unwrap_or(0),
            }),
            Err(error) => {
                let unused: Vec<_> = attachments.iter().map(|a| (message, a.hash)).collect();
                files::release(files, &contact, &unused);
                return Err(error);
            }
        }
    }
    Ok(attachments)
}
