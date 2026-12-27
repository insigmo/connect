//! Connections to members of a group who are no contacts.
//!
//! They go through a relay from one invite address to another, so neither side learns the
//! device or the IP address of the other, and nothing but groups can be talked about.

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use connect_core::{
    group_log::{ChainKind, GroupEntry},
    group_state::Operation,
    identity::{InviteAddress, ProfileId},
};
use connect_net::{MemberLink, ReceivedLink};
use connect_store::{Store, StoreError};
use tokio::{select, sync::mpsc};

use super::{
    Listed, MAX_LINKS, address_in,
    exchange::{Exchange, Inbox, inbox},
    files, lock,
    wire::LinkGreeting,
};
use crate::{
    context::{Context, now},
    protocol::Message,
    session::{End, Endless, MAX_QUEUED, MAX_QUEUED_PARTS, Outbound},
};

/// The right to connect to a member. While it exists, no second attempt is made.
pub(crate) struct Attempt {
    context: Arc<Context>,
    member: ProfileId,
}

impl Attempt {
    /// Returns nothing if there is a link already or an attempt is being made.
    pub(crate) fn begin(context: &Arc<Context>, member: ProfileId) -> Option<Self> {
        let groups = &context.groups;
        if groups.has_link(&member) || !lock(&groups.dialing).insert(member) {
            return None;
        }
        let context = context.clone();
        Some(Self { context, member })
    }
}

impl Drop for Attempt {
    fn drop(&mut self) {
        lock(&self.context.groups.dialing).remove(&self.member);
    }
}

/// Connects to a member and serves the link until it ends.
pub(crate) async fn dial(attempt: Attempt) {
    let context = attempt.context.clone();
    let member = attempt.member;
    let link = connect(&context, member).await;
    drop(attempt);
    let has_progress = match link {
        Some(link) => serve(&context, link).await,
        None => false,
    };
    let note = move |store: &mut Store| {
        if has_progress {
            store.retry_member_now(&member)
        } else {
            store.reaching_member_failed(&member, now())
        }
    };
    if !matches!(context.db.run(note).await, Ok(Ok(()))) {
        // Without a stored time the next attempt would follow at once.
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    }
    context.deliveries.notify_one();
}

async fn connect(context: &Arc<Context>, member: ProfileId) -> Option<MemberLink> {
    let _permit = context.groups.dials.acquire().await;
    let invites = context.network().ok()?.invites.as_ref()?;
    let generation = context.record.generation();
    let prepare = move |store: &mut Store| {
        let card = store.newest_card(&member)?.map(|(_, card)| card);
        Ok::<_, StoreError>((card, store.proof_for_member(&member, generation)?))
    };
    let (card, proof) = match context.db.run(prepare).await {
        Ok(Ok(found)) => found,
        Ok(Err(error)) => {
            context.report_failure(&error.into());
            return None;
        }
        Err(_) => return None,
    };
    let (address, relays) = address_in(&card?, &member)?;
    let proof = proof?;
    let greeting = LinkGreeting {
        group: proof.group,
        entry: proof.entry,
        payload: proof.payload,
    };
    let greeting = postcard::to_stdvec(&greeting).ok()?;
    let connecting = invites.connect_member(&address, &relays, &greeting);
    connecting.await.ok()
}

/// Decides about somebody who says to be a member, and serves the link.
pub(crate) async fn receive(context: &Arc<Context>, received: ReceivedLink) {
    let (profile, address) = (received.profile(), received.address());
    let greeting = postcard::take_from_bytes::<LinkGreeting>(received.greeting());
    let Ok((greeting, _later_fields)) = greeting else {
        return received.refuse();
    };
    let judge = move |store: &mut Store| is_welcome(store, profile, address, &greeting);
    match context.db.run(judge).await {
        Ok(Ok(true)) => {}
        Ok(Ok(false)) | Err(_) => return received.refuse(),
        Ok(Err(error)) => {
            context.report_failure(&error.into());
            return received.refuse();
        }
    }
    if let Ok(link) = received.accept().await {
        serve(context, link).await;
    }
}

/// Whether somebody belongs or has belonged to a group of the owner, and connects from
/// their newest device. One that was lost or replaced can still show an old card.
fn is_welcome(
    store: &Store,
    profile: ProfileId,
    address: InviteAddress,
    greeting: &LinkGreeting,
) -> Result<bool, StoreError> {
    let LinkGreeting {
        group,
        entry,
        payload,
    } = greeting;
    let Ok(entry) = GroupEntry::decode(entry) else {
        return Ok(false);
    };
    let chain = entry.chain();
    let is_own = entry.group() == *group
        && chain.author == profile
        && chain.kind == ChainKind::Control
        && entry.matches(payload);
    let is_from_there = matches!(
        Operation::decode(payload),
        Some(Operation::Card(card)) if card.address_of(&profile) == Some(address)
    );
    if !is_own || !is_from_there || store.is_person_blocked(&profile)? {
        return Ok(false);
    }
    let newest = store.newest_card(&profile)?;
    let is_newest = newest.is_none_or(|(generation, _)| generation <= chain.generation);
    Ok(is_newest && store.has_been_member(group, &profile)?)
}

/// The place of a link in the list.
struct Linked<'a> {
    context: &'a Arc<Context>,
    member: ProfileId,
    number: u64,
}

impl<'a> Linked<'a> {
    fn new(context: &'a Arc<Context>, link: &MemberLink) -> Self {
        let (member, number) = (link.profile(), context.groups.number());
        let mut links = lock(&context.groups.links);
        let own = links.entry(member).or_default();
        if own.len() >= MAX_LINKS {
            own[0].1.close();
        }
        own.push((number, link.clone()));
        Self {
            context,
            member,
            number,
        }
    }
}

impl Drop for Linked<'_> {
    fn drop(&mut self) {
        let mut links = lock(&self.context.groups.links);
        if let Some(own) = links.get_mut(&self.member) {
            own.retain(|(number, _)| *number != self.number);
            if own.is_empty() {
                links.remove(&self.member);
            }
        }
    }
}

/// Runs a link until it ends. Returns whether anything was delivered.
async fn serve(context: &Arc<Context>, link: MemberLink) -> bool {
    let linked = Linked::new(context, &link);
    let member = link.profile();
    // Asked again now that the link is listed: if they were blocked in between, either
    // this sees it or the link is closed from there.
    let is_blocked = context
        .db
        .run(move |store| store.is_person_blocked(&member));
    if !matches!(is_blocked.await, Ok(Ok(false))) {
        link.close();
        return false;
    }
    let has_progress = AtomicBool::new(false);
    let listed = Listed::new(context, member);
    let (urgent, urgent_queue) = mpsc::channel(MAX_QUEUED);
    let (parts, part_queue) = mpsc::channel(MAX_QUEUED_PARTS);
    let outbound = Outbound::new(urgent, parts);
    let (inbox, queues) = inbox();
    let exchange = Exchange::new(
        context,
        &listed,
        &outbound,
        queues.messages,
        &has_progress,
        false,
    );
    let result = select! {
        result = write(&link, urgent_queue, part_queue) => result,
        result = read(&link, &inbox) => result,
        result = exchange.run() => result,
        result = files::serve(context, member, &outbound, queues.file_requests) => result,
        result = files::fetch(context, &listed, &outbound, queues.file_answers, None) => result,
    };
    link.close();
    if let Err(End::Failed(error)) = result {
        context.report_failure(&error);
    }
    drop((listed, linked));
    has_progress.load(Ordering::Relaxed)
}

async fn write(
    link: &MemberLink,
    mut urgent: mpsc::Receiver<Vec<u8>>,
    mut parts: mpsc::Receiver<Vec<u8>>,
) -> Endless {
    loop {
        let message = select! {
            biased;
            message = urgent.recv() => message,
            message = parts.recv() => message,
        };
        link.send_message(&message.ok_or(End::Closed)?).await?;
    }
}

/// Nothing but groups is talked about here.
async fn read(link: &MemberLink, inbox: &Inbox) -> Endless {
    loop {
        let bytes = link.recv_message().await?;
        match Message::decode(&bytes)? {
            Some(Message::Group(message)) => inbox.put(message)?,
            Some(_) => return Err(End::Refused),
            None => {}
        }
    }
}
