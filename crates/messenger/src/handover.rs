//! A file handed to somebody who is not a contact, by a code.
//!
//! The owner offers a file and shows the code. Whoever has it takes the file, through a
//! relay, and neither of the two becomes a contact of the other. A code works once. The
//! offers live only in memory: closing the app withdraws them all.

use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard, PoisonError},
};

use connect_core::invite::{Invite, InviteSecret};
use connect_net::{ContactError, FILE_PIECE, FileAsk, FileDownload, FileHeader};
use connect_store::MessageId;
use tokio::task::spawn_blocking;

use crate::{Error, Messenger, context::Context, context::now, files::short_hex};

/// Offers that are kept at most; the oldest makes room.
const MAX_OFFERS: usize = 16;

/// Where an offer stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OfferState {
    /// Nobody has taken the file yet.
    Waiting,
    /// Somebody is taking it now.
    Sending,
    /// It arrived whole.
    Delivered,
    /// Withdrawn, expired or never made.
    Gone,
}

struct Offer {
    secret: InviteSecret,
    path: PathBuf,
    header: FileHeader,
    expires_at: u64,
    state: OfferState,
}

/// The files that are offered at the moment.
#[derive(Default)]
pub(crate) struct Offers(Mutex<Vec<Offer>>);

impl Offers {
    fn all(&self) -> MutexGuard<'_, Vec<Offer>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn add(&self, offer: Offer) {
        let mut all = self.all();
        if all.len() >= MAX_OFFERS {
            all.remove(0);
        }
        all.push(offer);
    }

    /// The file for this secret, if it is still to be had. Nobody else gets it while
    /// this one takes it.
    fn claim(&self, secret: &InviteSecret, now: u64) -> Option<(PathBuf, FileHeader)> {
        let mut all = self.all();
        let offer = all.iter_mut().find(|offer| offer.secret == *secret)?;
        if offer.state != OfferState::Waiting || offer.expires_at <= now {
            return None;
        }
        offer.state = OfferState::Sending;
        Some((offer.path.clone(), offer.header.clone()))
    }

    /// If it did not arrive, the code can be used again.
    fn settle(&self, secret: &InviteSecret, arrived: bool) {
        let mut all = self.all();
        if let Some(offer) = all.iter_mut().find(|offer| offer.secret == *secret) {
            offer.state = if arrived {
                OfferState::Delivered
            } else {
                OfferState::Waiting
            };
        }
    }

    fn state(&self, secret: &InviteSecret, now: u64) -> OfferState {
        let all = self.all();
        let found = all.iter().find(|offer| offer.secret == *secret);
        match found {
            None => OfferState::Gone,
            Some(offer) if offer.state == OfferState::Waiting && offer.expires_at <= now => {
                OfferState::Gone
            }
            Some(offer) => offer.state,
        }
    }

    fn withdraw(&self, secret: &InviteSecret) {
        self.all().retain(|offer| offer.secret != *secret);
    }
}

impl Messenger {
    /// Offers a file to whoever is shown the returned code, for a day at most and only
    /// while the messenger runs. The file has to stay as it is until it is taken.
    ///
    /// # Errors
    ///
    /// Returns [`Error::NoRelay`] without relays, [`Error::Io`] if the file cannot be
    /// read, or another [`Error`].
    pub async fn offer_file(&self, path: PathBuf, name: String) -> Result<Invite, Error> {
        self.context.check_active()?;
        let invites = self.context.network()?.invites.as_ref();
        let invites = invites.ok_or(Error::NoRelay)?;
        let (address, relay) = (invites.address(), invites.relay_hint());
        let read = path.clone();
        let (size, hash) = spawn_blocking(move || measure(&read))
            .await
            .map_err(|_| Error::Stopped)??;
        // Not registered for contact requests, so it opens nothing but the file.
        let code = Invite::one_time(&self.context.profile, address, relay, now())?;
        self.context.offers.add(Offer {
            secret: code.secret().clone(),
            path,
            header: FileHeader { name, size, hash },
            expires_at: code.expires_at().unwrap_or(0),
            state: OfferState::Waiting,
        });
        Ok(code)
    }

    /// Where the offer of this code stands.
    #[must_use]
    pub fn offer_state(&self, code: &Invite) -> OfferState {
        self.context.offers.state(code.secret(), now())
    }

    /// The code no longer leads to anything.
    pub fn withdraw_file(&self, code: &Invite) {
        self.context.offers.withdraw(code.secret());
    }

    /// Reaches whoever shows the code and learns what their file is. Nothing of its
    /// content comes before [`IncomingFile::take`].
    ///
    /// # Errors
    ///
    /// Returns [`Error::FileCode`] if the other side cannot be reached, or the code was
    /// used or withdrawn.
    pub async fn ask_for_file(&self, code: &Invite) -> Result<IncomingFile, Error> {
        self.context.check_active()?;
        let invites = self.context.network()?.invites.as_ref();
        let invites = invites.ok_or(Error::NoRelay)?;
        Ok(IncomingFile(invites.fetch_file(code).await?))
    }
}

/// A file that somebody's code leads to, of which nothing has come yet. Dropping it
/// leaves the code as it was.
#[derive(Debug)]
pub struct IncomingFile(FileDownload);

impl IncomingFile {
    /// What they call it: a name without any folder, but otherwise theirs to choose.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.0.header().name
    }

    /// In bytes.
    #[must_use]
    pub fn size(&self) -> u64 {
        self.0.header().size
    }

    /// Takes the content into `folder` and returns where it is.
    ///
    /// # Errors
    ///
    /// Returns [`Error::FileCode`] if what came is not the whole file, and
    /// [`Error::Io`] if it cannot be stored.
    pub async fn take(mut self, folder: &Path) -> Result<PathBuf, Error> {
        fs::create_dir_all(folder)?;
        let path = folder.join(short_hex(MessageId::generate()?.as_bytes()));
        let download = &mut self.0;
        let stored = async {
            let mut file = File::create_new(&path)?;
            // Pieces are small, so writing them does not hold up anything else.
            while let Some(piece) = download.piece().await? {
                file.write_all(&piece)?;
            }
            file.sync_all()?;
            Ok::<_, Error>(())
        };
        if let Err(error) = stored.await {
            let _ = fs::remove_file(&path);
            return Err(error);
        }
        self.0.received().await;
        Ok(path)
    }
}

/// The length and the hash of a file.
fn measure(path: &Path) -> io::Result<(u64, [u8; 32])> {
    let mut hasher = blake3::Hasher::new();
    let mut file = File::open(path)?;
    let size = io::copy(&mut file, &mut hasher)?;
    Ok((size, *hasher.finalize().as_bytes()))
}

/// Serves a stranger who shows a code.
pub(crate) async fn give(context: &Context, ask: FileAsk) {
    let found = context.offers.claim(ask.secret(), now());
    let Some((path, header)) = found.filter(|_| context.check_active().is_ok()) else {
        return ask.refuse();
    };
    let secret = ask.secret().clone();
    let arrived = send(ask, &path, &header).await.is_ok();
    context.offers.settle(&secret, arrived);
}

async fn send(mut ask: FileAsk, path: &Path, header: &FileHeader) -> Result<(), ContactError> {
    // A file that cannot be read any more looks to them like a refusal.
    let Ok(file) = File::open(path) else {
        ask.refuse();
        return Err(ContactError::Malformed);
    };
    // No more than was announced, even if the file has grown.
    let mut file = file.take(header.size);
    ask.begin(header).await?;
    let mut piece = vec![0; FILE_PIECE];
    loop {
        let read = file.read(&mut piece).map_err(|_| ContactError::Malformed)?;
        if read == 0 {
            break;
        }
        ask.piece(&piece[..read]).await?;
    }
    ask.finish().await
}
