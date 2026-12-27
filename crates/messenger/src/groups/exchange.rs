//! Two members bring each other up to date.

use std::{
    collections::{HashMap, HashSet},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use connect_core::{
    group_log::{ChainId, GroupId},
    identity::ProfileId,
};
use connect_store::{Accepted, GroupItem, OfferOutcome, Store, StoreError};
use tokio::{
    select,
    sync::mpsc,
    time::{Instant, sleep_until},
};

use super::{
    Listed, Live, if_known, lock,
    wire::{GroupEntries, GroupFileRequest, GroupHave, GroupRequest, GroupWire, PORTION_LEN},
};
use crate::{
    Event,
    context::{Context, now},
    protocol::{FilePart, MAX_FILE_REQUESTS, Message},
    session::{End, Endless, Outbound, queue},
    transfer::Answer,
};

/// Messages of a peer that wait to be handled. More of them mean that the peer does not
/// wait for answers.
const MAX_WAITING: usize = 256;

/// A peer that does not answer a request within this time is not asked for the same
/// again.
const ANSWER_LIMIT: Duration = Duration::from_secs(30);

/// When to look again for somebody who has written too much.
const PAUSE: Duration = Duration::from_mins(1);

/// How long somebody may stay connected who is in no group with the owner any more.
const FAREWELL: Duration = Duration::from_secs(10);

/// Where the reading part of a connection puts what the peer says about groups.
pub(crate) struct Inbox {
    messages: mpsc::Sender<GroupWire>,
    file_requests: mpsc::Sender<GroupFileRequest>,
    file_answers: mpsc::Sender<Answer>,
}

/// The other ends of an [`Inbox`].
pub(crate) struct Queues {
    pub(crate) messages: mpsc::Receiver<GroupWire>,
    pub(crate) file_requests: mpsc::Receiver<GroupFileRequest>,
    pub(crate) file_answers: mpsc::Receiver<Answer>,
}

pub(crate) fn inbox() -> (Inbox, Queues) {
    let (message_sender, messages) = mpsc::channel(MAX_WAITING);
    let (request_sender, file_requests) = mpsc::channel(MAX_FILE_REQUESTS);
    let (answer_sender, file_answers) = mpsc::channel(MAX_FILE_REQUESTS);
    let inbox = Inbox {
        messages: message_sender,
        file_requests: request_sender,
        file_answers: answer_sender,
    };
    let queues = Queues {
        messages,
        file_requests,
        file_answers,
    };
    (inbox, queues)
}

impl Inbox {
    /// Never waits, so that two peers cannot wait for each other.
    pub(crate) fn put(&self, message: GroupWire) -> Result<(), End> {
        match message {
            GroupWire::FileRequest(request) => queue(&self.file_requests, request),
            GroupWire::FilePart(part) => {
                let part = FilePart {
                    hash: part.hash,
                    offset: part.offset,
                    data: part.data,
                };
                queue(&self.file_answers, Answer::Part(part))
            }
            GroupWire::FileUnavailable(answer) => {
                queue(&self.file_answers, Answer::Unavailable(answer.hash))
            }
            message => queue(&self.messages, message),
        }
    }
}

/// A request that has not been answered.
struct Asked {
    group: GroupId,
    chain: ChainId,
    until: Instant,
}

pub(crate) struct Exchange<'a> {
    context: &'a Arc<Context>,
    live: Arc<Live>,
    outbound: &'a Outbound,
    messages: mpsc::Receiver<GroupWire>,
    /// Whether anything was delivered in either direction.
    has_progress: &'a AtomicBool,
    /// Only contacts can invite, and only they may stay without a common group.
    is_contact: bool,
    /// The lengths that the peer was told.
    told: HashMap<(GroupId, ChainId), u64>,
    /// Groups in which something may be missing that the peer has.
    to_ask: HashSet<GroupId>,
    asked: Option<Asked>,
    /// When to look at `paused` again.
    paused: HashSet<GroupId>,
    pause_ends: Option<Instant>,
    /// Groups that this peer has mentioned first.
    offered: Vec<GroupId>,
    farewell: Option<Instant>,
}

/// Whichever part of the connection ends first, the others are dropped.
impl Drop for Exchange<'_> {
    fn drop(&mut self) {
        // The peer had enough time to show that the owner belongs to them.
        for group in std::mem::take(&mut self.offered) {
            let forget = move |store: &mut Store| {
                // The next start does it as well.
                let _ = store.forget_offered_groups(Some(&group));
            };
            self.context.db.post(forget);
        }
    }
}

impl<'a> Exchange<'a> {
    pub(crate) fn new(
        context: &'a Arc<Context>,
        listed: &Listed,
        outbound: &'a Outbound,
        messages: mpsc::Receiver<GroupWire>,
        has_progress: &'a AtomicBool,
        is_contact: bool,
    ) -> Self {
        Self {
            context,
            live: listed.live.clone(),
            outbound,
            messages,
            has_progress,
            is_contact,
            told: HashMap::new(),
            to_ask: HashSet::new(),
            asked: None,
            paused: HashSet::new(),
            pause_ends: None,
            offered: Vec::new(),
            farewell: None,
        }
    }

    pub(crate) async fn run(mut self) -> Endless {
        let groups = self.db(|store| store.groups_to_sync()).await?;
        lock(&self.live.changed).extend(groups);
        loop {
            self.tell().await?;
            self.ask().await?;
            let waits = [
                self.asked.as_ref().map(|asked| asked.until),
                self.pause_ends,
                self.farewell,
            ];
            let next = waits.into_iter().flatten().min();
            let timer = async {
                match next {
                    Some(at) => sleep_until(at).await,
                    None => std::future::pending().await,
                }
            };
            select! {
                message = self.messages.recv() => {
                    self.handle(message.ok_or(End::Closed)?).await?;
                }
                () = self.live.wake.notified() => {}
                () = timer => self.time_is_up()?,
            }
        }
    }

    async fn db<T: Send + 'static>(
        &self,
        job: impl FnOnce(&mut Store) -> Result<T, StoreError> + Send + 'static,
    ) -> Result<T, End> {
        Ok(self.context.db.run(job).await??)
    }

    async fn say(&self, message: GroupWire) -> Result<(), End> {
        self.outbound.send(&Message::Group(message)).await
    }

    /// Tells the peer what is new since the last time.
    async fn tell(&mut self) -> Result<(), End> {
        let changed = std::mem::take(&mut *lock(&self.live.changed));
        if changed.is_empty() {
            return Ok(());
        }
        let peer = self.live.peer;
        for group in changed {
            self.to_ask.insert(group);
            let Some(news) = self
                .db(move |store| store.group_news(&group, &peer))
                .await?
            else {
                continue;
            };
            let heads = {
                let theirs = lock(&self.live.theirs);
                let theirs = theirs.get(&group);
                if !news.is_member && theirs.is_none() {
                    // Somebody who was removed hears about it when they ask.
                    continue;
                }
                let is_news = |(chain, length): &(ChainId, u64)| {
                    let told = self.told.get(&(group, *chain));
                    let known = theirs.and_then(|theirs| theirs.get(chain));
                    // The author wants to know who has it. Others only want what they miss.
                    let matters = chain.author == peer || known < Some(length);
                    told < Some(length) && matters
                };
                let heads = news.heads.into_iter().filter(is_news);
                heads.collect::<Vec<_>>()
            };
            if heads.is_empty() {
                continue;
            }
            let told = heads
                .iter()
                .map(|(chain, length)| ((group, *chain), *length));
            self.told.extend(told);
            self.say(GroupWire::Have(GroupHave {
                group,
                creator: news.creator,
                nonce: news.nonce,
                heads,
            }))
            .await?;
        }
        if !self.is_contact {
            let is_welcome = self.db(move |store| is_in_common_group(store, &peer));
            let is_welcome = is_welcome.await?;
            let ends = || Instant::now() + FAREWELL;
            self.farewell = (!is_welcome).then(|| self.farewell.unwrap_or_else(ends));
        }
        Ok(())
    }

    /// Asks for the next thing that is missing and that nobody else is asked for.
    async fn ask(&mut self) -> Result<(), End> {
        while self.asked.is_none() {
            let Some(group) = self.to_ask.iter().next().copied() else {
                return Ok(());
            };
            let theirs = lock(&self.live.theirs).get(&group).cloned();
            let Some(theirs) = theirs else {
                self.to_ask.remove(&group);
                continue;
            };
            let generation = self.context.record.generation();
            let wanted = self
                .db(move |store| store.wanted_group_entries(&group, generation, &theirs, now()))
                .await?;
            if wanted.is_paused {
                self.paused.insert(group);
                self.pause_ends = self.pause_ends.or(Some(Instant::now() + PAUSE));
            }
            let (claims, number) = (&self.context.groups.entries, self.live.number);
            let mut missing = wanted.entries.into_iter();
            let free = missing.find(|missing| claims.take((group, missing.chain), number));
            let Some(missing) = free else {
                // Whoever has claimed the rest wakes this connection at the end.
                self.to_ask.remove(&group);
                continue;
            };
            let (chain, from) = (missing.chain, missing.from);
            self.asked = Some(Asked {
                group,
                chain,
                until: Instant::now() + ANSWER_LIMIT,
            });
            let request = GroupRequest { group, chain, from };
            self.say(GroupWire::Request(request)).await?;
        }
        Ok(())
    }

    fn time_is_up(&mut self) -> Result<(), End> {
        let now = Instant::now();
        let is_over = |at: Option<Instant>| at.is_some_and(|at| at <= now);
        if is_over(self.farewell) {
            return Err(End::Refused);
        }
        if is_over(self.pause_ends) {
            self.pause_ends = None;
            self.to_ask.extend(self.paused.drain());
        }
        if is_over(self.asked.as_ref().map(|asked| asked.until))
            && let Some(asked) = self.asked.take()
        {
            self.give_up(&asked);
        }
        Ok(())
    }

    /// The peer does not have what it said, so that somebody else has to be asked.
    fn give_up(&self, asked: &Asked) {
        if let Some(theirs) = lock(&self.live.theirs).get_mut(&asked.group) {
            theirs.remove(&asked.chain);
        }
        self.release(asked);
        self.context.groups.wake(asked.group);
    }

    fn release(&self, asked: &Asked) {
        let claims = &self.context.groups.entries;
        claims.release(&(asked.group, asked.chain), self.live.number);
    }

    async fn handle(&mut self, message: GroupWire) -> Result<(), End> {
        match message {
            GroupWire::Have(have) => self.noted(have).await,
            GroupWire::Request(request) => self.answer(request).await,
            GroupWire::Entries(entries) => self.received(entries).await,
            // These have queues of their own.
            GroupWire::FileRequest(_) | GroupWire::FilePart(_) | GroupWire::FileUnavailable(_) => {
                Ok(())
            }
        }
    }

    async fn noted(&mut self, have: GroupHave) -> Result<(), End> {
        let GroupHave {
            group,
            creator,
            nonce,
            heads,
        } = have;
        let peer = self.live.peer;
        let may_offer = self.is_contact;
        let is_first = !lock(&self.live.theirs).contains_key(&group);
        let lengths = heads.clone();
        let (outcome, is_news) = self
            .db(move |store| {
                let outcome = if may_offer {
                    Some(store.offer_group(&group, creator, nonce, now())?)
                } else {
                    None
                };
                let is_news = if_known(store.group_received(&group, &peer, &lengths))?;
                Ok((outcome, is_news.unwrap_or(false)))
            })
            .await?;
        match outcome {
            Some(OfferOutcome::Refused) => return Ok(()),
            Some(OfferOutcome::Offered) => self.offered.push(group),
            Some(OfferOutcome::Known) | None => {}
        }
        self.live.note(group, &heads);
        self.to_ask.insert(group);
        self.live.files.notify_one();
        if is_first {
            // They may have been removed and not know it.
            lock(&self.live.changed).insert(group);
        }
        if is_news {
            self.has_progress.store(true, Ordering::Relaxed);
            let event = Event::GroupChanged { group };
            self.context.reporter.report(event);
        }
        Ok(())
    }

    async fn answer(&self, request: GroupRequest) -> Result<(), End> {
        let peer = self.live.peer;
        let GroupRequest { group, chain, from } = request;
        let items = self
            .db(move |store| store.group_entries_for(&peer, &group, &chain, from, PORTION_LEN))
            .await?;
        if !items.is_empty() {
            self.has_progress.store(true, Ordering::Relaxed);
        }
        let items = items.into_iter().map(Into::into).collect();
        let entries = GroupEntries {
            group,
            chain,
            items,
        };
        self.say(GroupWire::Entries(entries)).await
    }

    async fn received(&mut self, entries: GroupEntries) -> Result<(), End> {
        let GroupEntries {
            group,
            chain,
            items,
        } = entries;
        let is_expected = |asked: &mut Asked| asked.group == group && asked.chain == chain;
        // A late answer is of no use any more.
        let Some(asked) = self.asked.take_if(is_expected) else {
            return Ok(());
        };
        let items: Vec<GroupItem> = items.into_iter().map(Into::into).collect();
        let accept = move |store: &mut Store| {
            if_known(store.accept_group_entries(&group, &chain, &items, now()))
        };
        let accepted = self.db(accept).await;
        let Accepted {
            stored,
            is_forged,
            is_standing_changed,
            unused,
            ..
        } = match accepted {
            Ok(accepted) => accepted.unwrap_or_default(),
            Err(end) => {
                self.release(&asked);
                return Err(end);
            }
        };
        self.context.release_group_files(group, unused);
        if stored == 0 {
            self.give_up(&asked);
        } else {
            self.release(&asked);
            self.has_progress.store(true, Ordering::Relaxed);
            self.context.group_changed(group);
        }
        if is_standing_changed {
            self.offered.retain(|offered| *offered != group);
            self.context.reporter.report(Event::GroupsChanged);
        }
        if is_forged {
            return Err(End::Refused);
        }
        Ok(())
    }
}

fn is_in_common_group(store: &Store, peer: &ProfileId) -> Result<bool, StoreError> {
    for group in store.groups_to_sync()? {
        if store
            .group_news(&group, peer)?
            .is_some_and(|news| news.is_member)
        {
            return Ok(true);
        }
    }
    Ok(false)
}
