//! A conversation as a file that the user keeps: JSON, by wish under a password.

use connect_core::identity::ProfileId;
use connect_store::{MAX_PAGE_LEN, Message, PageStart, Position, Store, StoreError};
use serde::Serialize;
use tokio::task::spawn_blocking;
use zeroize::Zeroizing;

use super::App;
use crate::{
    dto::parse_profile,
    error::{Code, Failure},
    password::{self, Lock, MIN_LENGTH, Opened},
};

/// How a file under a password begins. What follows is sealed like the keys of
/// a profile, which a quantum computer does not open faster in any way that
/// matters: there is no public key in it.
const SEALED_FILE: &[u8] = b"connect-export\n";

#[derive(Serialize)]
struct Export {
    name: String,
    profile: String,
    messages: Vec<Line>,
}

#[derive(Serialize)]
struct Line {
    /// Unix seconds.
    at: u64,
    mine: bool,
    text: String,
    files: Vec<String>,
    reactions: Vec<String>,
    edited: bool,
    call: bool,
}

impl From<Message> for Line {
    fn from(message: Message) -> Self {
        let files = message.content.attachments.into_iter();
        let reactions = message.reactions.into_iter();
        Self {
            at: message.stored_at,
            mine: message.reference.author != message.contact,
            text: message.content.text,
            files: files.map(|file| file.file_name).collect(),
            reactions: reactions.map(|reaction| reaction.reaction).collect(),
            edited: message.edited,
            call: message.call.is_some(),
        }
    }
}

/// Oldest first, without what was deleted.
fn lines(store: &Store, contact: &ProfileId) -> Result<Vec<Line>, StoreError> {
    let mut lines = Vec::new();
    let mut after = Position::from_number(0);
    loop {
        let page = store.messages(contact, PageStart::After(after), MAX_PAGE_LEN)?;
        let Some(last) = page.last() else {
            return Ok(lines);
        };
        after = last.position;
        let kept = page.into_iter().filter(|message| !message.deleted);
        lines.extend(kept.map(Line::from));
    }
}

impl App {
    /// The conversation with `contact` as the content of a file.
    pub(crate) async fn export_chat(
        &self,
        contact: &str,
        password: Option<Zeroizing<String>>,
    ) -> Result<Vec<u8>, Code> {
        let contact = parse_profile(contact)?;
        let is_short = |password: &Zeroizing<String>| password.chars().count() < MIN_LENGTH;
        if password.as_ref().is_some_and(is_short) {
            return Err(Code::WeakPassword);
        }
        let read = move |store: &Store| {
            let found = store.contact(&contact)?.ok_or(StoreError::UnknownContact)?;
            Ok(Export {
                name: found.name,
                profile: contact.to_string(),
                messages: lines(store, &contact)?,
            })
        };
        let export = self.messenger()?.read(read).await?;
        let json = serde_json::to_vec_pretty(&export).map_err(|_| Failure::Internal)?;
        let Some(password) = password else {
            return Ok(json);
        };
        let json = Zeroizing::new(json);
        // Stretching the password takes a moment.
        let seal = move || -> Result<Vec<u8>, Failure> {
            let sealed = Lock::new()?.seal(&json, &password)?;
            Ok([SEALED_FILE, &sealed].concat())
        };
        Ok(spawn_blocking(seal)
            .await
            .map_err(|_| Failure::Internal)??)
    }
}

/// What is in a file that was saved under a password.
// A phone only saves such files.
#[cfg_attr(mobile, allow(dead_code))]
pub(crate) fn open_export(file: &[u8], password: &str) -> Result<Zeroizing<Vec<u8>>, Code> {
    let sealed = file
        .strip_prefix(SEALED_FILE)
        .ok_or(Code::FileUnavailable)?;
    match password::open(sealed, password).map_err(|_| Code::FileUnavailable)? {
        Opened::Keys(json) => Ok(json),
        Opened::Panic | Opened::Wrong => Err(Code::WrongPassword),
    }
}
