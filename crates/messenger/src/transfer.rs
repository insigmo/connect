//! Files on their way between two contacts.
//!
//! The recipient asks for a file part by part, continuing where an earlier
//! connection stopped. It keeps only as much on the way as the connection
//! carries in about [`TARGET_DELAY`], because messages arrive in order and a new
//! text has to wait for the parts before it.

use std::{
    collections::VecDeque,
    fs::File,
    path::PathBuf,
    sync::{Arc, atomic::Ordering},
    time::Duration,
};

use connect_core::{
    content_store::{self, ContentHash, ContentStore, OwnerId},
    identity::ProfileId,
};
use connect_store::{MessageRef, Store, StoreError, WantedFile};
use tokio::{
    select,
    sync::mpsc,
    task::spawn_blocking,
    time::{Instant, timeout_at},
};

use crate::{
    Error, Event,
    context::Context,
    files,
    peers::Session,
    protocol::{FilePart, FileRequest, FileUnavailable, MAX_PART_LEN, Message},
    session::{End, Endless, Outbound},
};

/// Parts that take longer than this from request to arrival mean that too much
/// is on the way.
const TARGET_DELAY: Duration = Duration::from_millis(400);

/// A contact that does not answer a request for this long will not answer.
const ANSWER_LIMIT: Duration = Duration::from_mins(2);

/// Length of the parts during a call. They come slowly then, and a new text has to
/// wait for the end of one.
const PART_IN_CALL: u32 = 4 * 1024;
const WINDOW_IN_CALL: u32 = 2 * PART_IN_CALL;

const MIN_WINDOW: u32 = 16 * 1024;
const MAX_WINDOW: u32 = 1024 * 1024;

/// What the peer said to a [`FileRequest`].
pub(crate) enum Answer {
    Part(FilePart),
    Unavailable(ContentHash),
}

/// How many bytes to have on the way.
struct Window(u32);

impl Window {
    fn new() -> Self {
        Self(4 * MIN_WINDOW)
    }

    fn part_len(&self) -> u32 {
        (self.0 / 4).clamp(MIN_WINDOW, MAX_PART_LEN)
    }

    fn adjust(&mut self, delay: Duration) {
        self.0 = if delay < TARGET_DELAY {
            (self.0 + self.0 / 4).min(MAX_WINDOW)
        } else {
            (self.0 / 2).max(MIN_WINDOW)
        };
    }
}

/// Runs blocking file access that needs no content store.
pub(crate) async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> std::io::Result<T> + Send + 'static,
) -> Result<T, End> {
    match spawn_blocking(work).await {
        Ok(result) => Ok(result?),
        // The runtime is shutting down.
        Err(_) => Err(End::Closed),
    }
}

/// Answers the peer's requests one after the other.
pub(crate) async fn serve(
    context: &Arc<Context>,
    session: &Session,
    outbound: &Outbound,
    mut requests: mpsc::Receiver<FileRequest>,
) -> Endless {
    let contact = session.contact;
    // Kept, so that a long import by the user does not stop a transfer.
    let mut last: Option<(ContentHash, PathBuf)> = None;
    loop {
        let request = requests.recv().await.ok_or(End::Closed)?;
        let FileRequest { hash, offset, len } = request;
        // Asked every time: the message may have been deleted.
        let is_offered = context
            .db
            .run(move |store| store.is_file_offered(&contact, &hash))
            .await??;
        if !is_offered {
            last = None;
        } else if last.as_ref().is_none_or(|(known, _)| *known != hash) {
            let path = context.files.run(move |files| files.path(&hash)).await?;
            last = path.ok().map(|path| (hash, path));
        }
        let data = match last.clone() {
            // An unreadable file is the same to the peer as one that is gone.
            Some((_, path)) => spawn_blocking(move || files::read_part(&path, offset, len))
                .await
                .ok()
                .and_then(Result::ok)
                .filter(|data| !data.is_empty()),
            None => None,
        };
        let answer = match data {
            Some(data) => {
                session.has_progress.store(true, Ordering::Relaxed);
                Message::FilePart(FilePart { hash, offset, data })
            }
            None => Message::FileUnavailable(FileUnavailable { hash }),
        };
        outbound.send_part(&answer).await?;
    }
}

/// One way to ask for parts of a file, and what else matters while they arrive.
pub(crate) trait Lane {
    /// The request as a message.
    fn request(&self, request: FileRequest) -> Message;
    /// Whether to leave the connection to a call as far as possible.
    fn is_in_call(&self) -> bool;
    /// Waits until the file may not be wanted any more.
    fn changed(&self) -> impl Future<Output = ()> + Send;
    fn is_wanted(&self, hash: ContentHash) -> impl Future<Output = Result<bool, End>> + Send;
    fn progressed(&self, hash: ContentHash, received: u64, size: u64);
}

/// The way of two contacts.
struct ContactLane<'a> {
    context: &'a Context,
    session: &'a Session,
}

impl Lane for ContactLane<'_> {
    fn request(&self, request: FileRequest) -> Message {
        Message::FileRequest(request)
    }

    fn is_in_call(&self) -> bool {
        *self.session.is_in_call.borrow()
    }

    async fn changed(&self) {
        self.session.files_changed.notified().await;
    }

    async fn is_wanted(&self, hash: ContentHash) -> Result<bool, End> {
        let contact = self.session.contact;
        let waiting = waiting_messages(self.context, contact, hash).await?;
        Ok(!waiting.is_empty())
    }

    fn progressed(&self, hash: ContentHash, received: u64, size: u64) {
        self.session.has_progress.store(true, Ordering::Relaxed);
        self.context.reporter.report(Event::FileProgress {
            contact: self.session.contact,
            hash,
            received,
            size,
        });
    }
}

async fn waiting_messages(
    context: &Context,
    contact: ProfileId,
    hash: ContentHash,
) -> Result<Vec<MessageRef>, End> {
    let read = move |store: &mut Store| store.messages_waiting_for(&contact, &hash);
    Ok(context.db.run(read).await??)
}

/// Fetches the wanted files one after the other whenever this is the connection
/// in use.
pub(crate) async fn fetch(
    context: &Arc<Context>,
    session: &Session,
    outbound: &Outbound,
    answers: mpsc::Receiver<Answer>,
) -> Endless {
    let mut is_current = session.is_current.subscribe();
    let mut fetcher = Fetcher {
        context,
        session,
        contact: session.contact,
        outbound,
        answers,
    };
    loop {
        let _ = is_current.wait_for(|current| *current).await;
        select! {
            result = fetcher.run() => return result,
            _ = is_current.wait_for(|current| !*current) => {}
        }
    }
}

struct Fetcher<'a> {
    context: &'a Arc<Context>,
    session: &'a Session,
    contact: ProfileId,
    outbound: &'a Outbound,
    answers: mpsc::Receiver<Answer>,
}

/// How collecting a file ended.
pub(crate) enum Collected {
    Complete {
        was_resumed: bool,
    },
    /// No message waits for the file any more.
    Unwanted,
    Unavailable,
}

impl Fetcher<'_> {
    async fn run(&mut self) -> Endless {
        let contact = self.contact;
        loop {
            let wanted = self
                .context
                .db
                .run(move |store| store.next_wanted_file(&contact))
                .await??;
            match wanted {
                Some(wanted) => self.get(wanted).await?,
                None => self.session.files_changed.notified().await,
            }
        }
    }

    async fn get(&mut self, wanted: WantedFile) -> Result<(), End> {
        let WantedFile {
            hash,
            size,
            is_shared,
        } = wanted;
        // Both people know that this one has the file, so nothing is revealed by
        // not asking for it.
        if is_shared
            && self
                .keep(hash, move |files, owner| {
                    if files.size(&hash) != Some(size) {
                        return Err(content_store::StoreError::NotFound(hash));
                    }
                    files.add_reference(&hash, owner).map(|_| ())
                })
                .await?
                .is_ok()
        {
            return Ok(());
        }

        let path = files::partial_path(&self.context.downloads, &self.contact, &hash);
        loop {
            let lane = ContactLane {
                context: self.context,
                session: self.session,
            };
            let answers = &mut self.answers;
            let collected = collect(&lane, self.outbound, answers, hash, size, path.clone());
            match collected.await? {
                Collected::Complete { was_resumed } => {
                    let source = path.clone();
                    let import = move |files: &mut ContentStore, owner: &OwnerId| {
                        files.import_file(&source, hash, owner)
                    };
                    match self.keep(hash, import).await? {
                        Ok(()) => return self.discard(path).await,
                        Err(error) if !files::is_bad_content(&error) => {
                            return Err(Error::from(error).into());
                        }
                        Err(_) => self.discard(path.clone()).await?,
                    }
                    // What was there before may have been damaged by a power cut.
                    if was_resumed {
                        continue;
                    }
                }
                Collected::Unwanted => return self.discard(path).await,
                Collected::Unavailable => self.discard(path.clone()).await?,
            }
            let contact = self.contact;
            let failed = self
                .context
                .db
                .run(move |store| store.file_failed(&contact, &hash))
                .await?;
            failed?;
            self.context.report_conversation(contact);
            return Ok(());
        }
    }

    async fn discard(&self, path: PathBuf) -> Result<(), End> {
        blocking(move || files::remove_if_exists(&path)).await
    }

    /// Puts a file into the content store with `add` for one message and makes
    /// it available to all messages that wait for it.
    async fn keep(
        &self,
        hash: ContentHash,
        add: impl FnOnce(&mut ContentStore, &OwnerId) -> Result<(), content_store::StoreError>
        + Send
        + 'static,
    ) -> Result<Result<(), content_store::StoreError>, End> {
        let contact = self.contact;
        let waiting = waiting_messages(self.context, contact, hash).await?;
        let Some((&first, others)) = waiting.split_first() else {
            return Ok(Ok(()));
        };
        let others = others.to_vec();
        let added = self
            .context
            .files
            .run(move |files| {
                add(files, &files::owner_id(&contact, first))?;
                for message in others {
                    files.add_reference(&hash, &files::owner_id(&contact, message))?;
                }
                Ok(())
            })
            .await?;
        if added.is_err() {
            return Ok(added);
        }
        // Recorded in the content store first: a crash in between leaves a use
        // that no message has, which the next start removes.
        let unused = self
            .context
            .db
            .run(move |store| {
                let mut unused = Vec::new();
                for message in waiting {
                    match store.file_arrived(&contact, message, &hash) {
                        Ok(true) => {}
                        // Deleted in the meantime.
                        Ok(false) | Err(StoreError::UnknownContact) => {
                            unused.push((message, hash));
                        }
                        Err(error) => return Err(error),
                    }
                }
                Ok(unused)
            })
            .await??;
        if !unused.is_empty() {
            let release = move |files: &mut _| files::release(files, &contact, &unused);
            self.context.files.post(release);
        }
        self.context.report_conversation(contact);
        Ok(Ok(()))
    }
}

/// Collects the file at `path`. What is there already is not checked until
/// the end.
pub(crate) async fn collect(
    lane: &impl Lane,
    outbound: &Outbound,
    answers: &mut mpsc::Receiver<Answer>,
    hash: ContentHash,
    size: u64,
    path: PathBuf,
) -> Result<Collected, End> {
    let (mut file, start) = blocking(move || files::open_partial(&path, size)).await?;
    let was_resumed = start > 0;
    let mut window = Window::new();
    let mut received = start;
    let mut requested = start;
    let mut on_the_way: VecDeque<(u64, u32, Instant)> = VecDeque::new();
    let mut answered_at = Instant::now();
    while received < size {
        let is_in_call = lane.is_in_call();
        let (part_len, most) = if is_in_call {
            (PART_IN_CALL, WINDOW_IN_CALL)
        } else {
            (window.part_len(), window.0)
        };
        loop {
            let len = size_of_next(size - requested, part_len);
            let ahead = requested - received + u64::from(len);
            if len == 0 || (ahead > u64::from(most) && !on_the_way.is_empty()) {
                break;
            }
            let request = FileRequest {
                hash,
                offset: requested,
                len,
            };
            outbound.send(&lane.request(request)).await?;
            on_the_way.push_back((requested, len, Instant::now()));
            requested += u64::from(len);
        }
        let Some(&(offset, len, asked_at)) = on_the_way.front() else {
            return Ok(Collected::Unavailable);
        };

        // Many requests may have been on the way when a call slowed them down.
        let limit = asked_at.max(answered_at) + ANSWER_LIMIT;
        let answer = select! {
            answer = timeout_at(limit, answers.recv()) => answer,
            () = lane.changed() => {
                if !lane.is_wanted(hash).await? {
                    return Ok(Collected::Unwanted);
                }
                continue;
            }
        };
        let part = match answer {
            Err(_) => return Ok(Collected::Unavailable),
            Ok(None) => return Err(End::Closed),
            Ok(Some(Answer::Unavailable(other))) if other == hash => {
                return Ok(Collected::Unavailable);
            }
            Ok(Some(Answer::Part(part))) if part.hash == hash && part.offset == offset => part,
            // A late answer about a file that is no longer wanted.
            Ok(Some(_)) => continue,
        };
        if part.data.len() != len as usize {
            // The file is not as large as the contact said.
            return Ok(Collected::Unavailable);
        }
        on_the_way.pop_front();
        answered_at = Instant::now();
        if !is_in_call {
            window.adjust(asked_at.elapsed());
        }
        file = write(file, offset, part.data).await?;
        received += u64::from(len);
        lane.progressed(hash, received, size);
    }
    Ok(Collected::Complete { was_resumed })
}

fn size_of_next(rest: u64, part_len: u32) -> u32 {
    u32::try_from(rest).map_or(part_len, |rest| rest.min(part_len))
}

async fn write(mut file: File, offset: u64, data: Vec<u8>) -> Result<File, End> {
    blocking(move || {
        files::write_part(&mut file, offset, &data)?;
        Ok(file)
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn little_is_on_the_way_when_the_connection_is_slow() {
        let mut window = Window::new();
        for _ in 0..100 {
            window.adjust(Duration::from_millis(50));
        }
        assert_eq!((window.0, window.part_len()), (MAX_WINDOW, MAX_PART_LEN));
        // Never more requests than the peer has room for.
        assert!((window.0 / window.part_len()) < 32);
        for _ in 0..100 {
            window.adjust(Duration::from_secs(5));
        }
        assert_eq!((window.0, window.part_len()), (MIN_WINDOW, MIN_WINDOW));
    }
}
