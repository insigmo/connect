//! Files of groups on their way. Whoever has got one in the group passes it on.

use std::{collections::HashSet, path::PathBuf, sync::Arc, time::Duration};

use connect_core::{
    content_store::{self, ContentHash, ContentStore, OwnerId},
    group_log::{EntryHash, GroupId},
    identity::ProfileId,
};
use connect_store::{Store, StoreError, WantedGroupFile};
use tokio::{
    select,
    sync::{mpsc, watch},
    task::spawn_blocking,
    time::sleep,
};

use super::{
    Listed,
    wire::{GroupFilePart, GroupFileRequest, GroupFileUnavailable, GroupWire},
};
use crate::{
    Error, Event,
    context::Context,
    files::{self, group_owner_id},
    protocol::{FileRequest, Message},
    session::{End, Endless, Outbound},
    transfer::{Answer, Collected, Lane, blocking, collect},
};

/// When to ask somebody again who did not have a file.
const ASK_AGAIN: Duration = Duration::from_secs(5);
/// It doubles up to this.
const ASK_AGAIN_LAST: Duration = Duration::from_mins(5);

/// Answers the requests of a member one after the other.
pub(crate) async fn serve(
    context: &Arc<Context>,
    member: ProfileId,
    outbound: &Outbound,
    mut requests: mpsc::Receiver<GroupFileRequest>,
) -> Endless {
    let mut last: Option<(ContentHash, PathBuf)> = None;
    loop {
        let request = requests.recv().await.ok_or(End::Closed)?;
        let GroupFileRequest {
            group,
            hash,
            offset,
            len,
        } = request;
        // Asked every time: the member may have been removed.
        let is_offered = context
            .db
            .run(move |store| store.is_group_file_offered(&member, &group, &hash))
            .await??;
        if !is_offered {
            last = None;
        } else if last.as_ref().is_none_or(|(known, _)| *known != hash) {
            let path = context.files.run(move |files| files.path(&hash)).await?;
            last = path.ok().map(|path| (hash, path));
        }
        let data = match last.clone() {
            Some((_, path)) => spawn_blocking(move || files::read_part(&path, offset, len))
                .await
                .ok()
                .and_then(Result::ok)
                .filter(|data| !data.is_empty()),
            None => None,
        };
        let answer = match data {
            Some(data) => GroupWire::FilePart(GroupFilePart {
                group,
                hash,
                offset,
                data,
            }),
            None => GroupWire::FileUnavailable(GroupFileUnavailable { group, hash }),
        };
        outbound.send_part(&Message::Group(answer)).await?;
    }
}

/// Fetches files that are missing in the groups in which both are. `is_in_call` slows it
/// down.
pub(crate) async fn fetch(
    context: &Arc<Context>,
    listed: &Listed,
    outbound: &Outbound,
    answers: mpsc::Receiver<Answer>,
    is_in_call: Option<watch::Receiver<bool>>,
) -> Endless {
    let mut fetcher = Fetcher {
        context,
        listed,
        outbound,
        answers,
        is_in_call,
        without: HashSet::new(),
    };
    let mut pause = ASK_AGAIN;
    loop {
        // Those that somebody else is asked for are left out only now.
        let mut without = fetcher.without.clone();
        let peer = listed.live.peer;
        let wanted = loop {
            let left_out = without.clone();
            let found = context
                .db
                .run(move |store| store.next_group_file(&peer, &left_out))
                .await??;
            let Some(wanted) = found else {
                break None;
            };
            let key = (wanted.group, wanted.hash);
            if context.groups.files.take(key, listed.live.number) {
                break Some(wanted);
            }
            without.insert(key);
        };
        if let Some(wanted) = wanted {
            let key = (wanted.group, wanted.hash);
            let result = fetcher.get(wanted).await;
            context.groups.files.release(&key, listed.live.number);
            context.groups.wake_files();
            if result? {
                pause = ASK_AGAIN;
            } else {
                fetcher.without.insert(key);
            }
            continue;
        }
        select! {
            () = listed.live.files.notified() => {}
            () = sleep(pause) => {
                fetcher.without.clear();
                pause = (2 * pause).min(ASK_AGAIN_LAST);
            }
        }
    }
}

struct Fetcher<'a> {
    context: &'a Arc<Context>,
    listed: &'a Listed,
    outbound: &'a Outbound,
    answers: mpsc::Receiver<Answer>,
    is_in_call: Option<watch::Receiver<bool>>,
    /// What this member did not have.
    without: HashSet<(GroupId, ContentHash)>,
}

struct GroupLane<'a> {
    context: &'a Arc<Context>,
    listed: &'a Listed,
    group: GroupId,
    is_in_call: Option<watch::Receiver<bool>>,
}

impl Lane for GroupLane<'_> {
    fn request(&self, request: FileRequest) -> Message {
        Message::Group(GroupWire::FileRequest(GroupFileRequest {
            group: self.group,
            hash: request.hash,
            offset: request.offset,
            len: request.len,
        }))
    }

    fn is_in_call(&self) -> bool {
        self.is_in_call.as_ref().is_some_and(|call| *call.borrow())
    }

    async fn changed(&self) {
        self.listed.live.files.notified().await;
    }

    async fn is_wanted(&self, hash: ContentHash) -> Result<bool, End> {
        Ok(!waiting(self.context, self.group, hash).await?.is_empty())
    }

    fn progressed(&self, hash: ContentHash, received: u64, size: u64) {
        self.context.reporter.report(Event::GroupFileProgress {
            group: self.group,
            hash,
            received,
            size,
        });
    }
}

async fn waiting(
    context: &Context,
    group: GroupId,
    hash: ContentHash,
) -> Result<Vec<EntryHash>, End> {
    let read = move |store: &mut Store| store.group_messages_waiting_for(&group, &hash);
    Ok(context.db.run(read).await??)
}

impl Fetcher<'_> {
    /// Returns `false` if this member does not have the file.
    async fn get(&mut self, wanted: WantedGroupFile) -> Result<bool, End> {
        let WantedGroupFile {
            group,
            hash,
            size,
            is_shared,
        } = wanted;
        if is_shared
            && self
                .keep(group, hash, move |files, owner| {
                    if files.size(&hash) != Some(size) {
                        return Err(content_store::StoreError::NotFound(hash));
                    }
                    files.add_reference(&hash, owner).map(|_| ())
                })
                .await?
                .is_ok()
        {
            return Ok(true);
        }

        // Answers to requests for another file have no meaning any more.
        while self.answers.try_recv().is_ok() {}
        let path = files::group_partial_path(&self.context.downloads, &group, &hash);
        loop {
            let lane = GroupLane {
                context: self.context,
                listed: self.listed,
                group,
                is_in_call: self.is_in_call.clone(),
            };
            let answers = &mut self.answers;
            let collected = collect(&lane, self.outbound, answers, hash, size, path.clone());
            let collected = collected.await?;
            let was_resumed = match collected {
                Collected::Complete { was_resumed } => was_resumed,
                Collected::Unwanted => {
                    self.discard(path).await?;
                    return Ok(true);
                }
                // What is there may be continued with somebody else.
                Collected::Unavailable => return Ok(false),
            };
            let source = path.clone();
            let import = move |files: &mut ContentStore, owner: &OwnerId| {
                files.import_file(&source, hash, owner)
            };
            match self.keep(group, hash, import).await? {
                Ok(()) => {
                    self.discard(path).await?;
                    return Ok(true);
                }
                Err(error) if !files::is_bad_content(&error) => {
                    return Err(Error::from(error).into());
                }
                Err(_) => self.discard(path.clone()).await?,
            }
            // The beginning may have come from somebody who does not have the right file.
            if !was_resumed {
                return Ok(false);
            }
        }
    }

    async fn discard(&self, path: PathBuf) -> Result<(), End> {
        blocking(move || files::remove_if_exists(&path)).await
    }

    /// Puts a file into the content store with `add` for one message and makes it
    /// available to all messages of the group that wait for it.
    async fn keep(
        &self,
        group: GroupId,
        hash: ContentHash,
        add: impl FnOnce(&mut ContentStore, &OwnerId) -> Result<(), content_store::StoreError>
        + Send
        + 'static,
    ) -> Result<Result<(), content_store::StoreError>, End> {
        let messages = waiting(self.context, group, hash).await?;
        let Some((first, others)) = messages.split_first() else {
            return Ok(Ok(()));
        };
        let (first, others) = (*first, others.to_vec());
        let added = self
            .context
            .files
            .run(move |files| {
                add(files, &group_owner_id(&group, &first))?;
                for message in others {
                    files.add_reference(&hash, &group_owner_id(&group, &message))?;
                }
                Ok(())
            })
            .await?;
        if added.is_err() {
            return Ok(added);
        }
        // The same order as for contacts: a crash in between leaves a use that no message
        // has, which the next start removes.
        let unused = self
            .context
            .db
            .run(move |store| {
                let mut unused = Vec::new();
                for message in messages {
                    if !store.group_file_arrived(&group, &message, &hash)? {
                        unused.push((message, hash));
                    }
                }
                Ok::<_, StoreError>(unused)
            })
            .await??;
        self.context.release_group_files(group, unused);
        // Others may want it from here now.
        self.context.group_changed(group);
        Ok(Ok(()))
    }
}
