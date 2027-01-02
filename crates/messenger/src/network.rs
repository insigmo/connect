//! The tasks that run as long as the messenger does.

use std::{collections::HashSet, sync::Arc, time::Duration};

use connect_core::{
    contact_request::{Admission, RequestRefusal},
    identity::ProfileId,
    invite::InviteSecret,
};
use connect_net::{
    Answer, ContactError, Endpoint, IncomingRequest, Introduction, InviteEndpoint, ReceivedRequest,
    Stranger,
};
use connect_store::{ContactState, FollowState, FollowedInvite, Store, StoreError};
use tokio::{select, sync::watch, task::JoinSet, time::sleep};

use crate::{
    Event, calls,
    context::{Context, Network, now},
    groups::link,
    handover,
    messenger::approved_contacts,
    moving::drive,
    session::{self, is_conflict},
    whereabouts,
};

/// Longest sleep, in case the clock was changed or the device was suspended.
const MAX_SLEEP: Duration = Duration::from_mins(1);

/// Closing a connection discards what is on its way. The end of a call gets this
/// long to reach the contact.
const LAST_WORDS: Duration = Duration::from_millis(300);

/// Runs everything until the messenger is stopped or dropped, then closes the
/// storage.
pub(crate) async fn supervise(
    context: Arc<Context>,
    mut stop: watch::Receiver<bool>,
    finished: watch::Sender<bool>,
) {
    if let Some(network) = &context.network {
        let mut is_locked = context.is_locked.subscribe();
        let mut is_held = context.is_held.subscribe();
        let mut mover = JoinSet::new();
        mover.spawn(drive(context.clone()));
        loop {
            let hold = *is_held.borrow_and_update();
            let mut tasks = if hold {
                keep_quiet(&context, network)
            } else {
                serve(&context, network)
            };
            // An error means that nobody can stop the messenger any more.
            let is_over = select! {
                _ = stop.wait_for(|stop| *stop) => true,
                _ = is_locked.wait_for(|locked| *locked) => true,
                _ = is_held.wait_for(|held| *held != hold) => false,
            };
            if !hold && context.leave_call() {
                sleep(LAST_WORDS).await;
            }
            context.is_quiet.send_replace(false);
            tasks.shutdown().await;
            if is_over {
                break;
            }
            if hold {
                // They were cut off for a while.
                let contacts = context.db.run(|store| approved_contacts(store)).await;
                if let Ok(Ok(contacts)) = contacts {
                    context.greet(contacts);
                }
                if let Err(error) = context.greet_members().await {
                    context.report_failure(&error);
                }
            }
        }
        mover.shutdown().await;
        close(network).await;
    }
    let _ = stop.wait_for(|stop| *stop).await;
    context.db.close().await;
    context.files.close().await;
    context.reporter.close();
    finished.send_replace(true);
}

/// Starts everything that an active messenger does.
fn serve(context: &Arc<Context>, network: &Network) -> JoinSet<()> {
    let mut tasks = JoinSet::new();
    tasks.spawn(accept(context.clone(), network.endpoint.clone()));
    tasks.spawn(deliver(context.clone()));
    tasks.spawn(calls::watch(context.clone()));
    tasks.spawn(whereabouts::watch(context.clone()));
    if let Some(invites) = &network.invites {
        tasks.spawn(receive_strangers(context.clone(), invites.clone()));
        tasks.spawn(follow_invites(context.clone(), invites.clone()));
    }
    tasks
}

/// Turns everyone away, so that they keep what they have and try again later. No
/// other network task runs any more when this is called.
fn keep_quiet(context: &Context, network: &Network) -> JoinSet<()> {
    let mut tasks = JoinSet::new();
    let endpoint = network.endpoint.clone();
    tasks.spawn(async move { while endpoint.accept().await.is_some() {} });
    if let Some(invites) = network.invites.clone() {
        tasks.spawn(async move { while invites.receive().await.is_some() {} });
    }
    context.is_quiet.send_replace(true);
    tasks
}

async fn close(network: &Network) {
    let close_invites = async {
        if let Some(invites) = &network.invites {
            invites.close().await;
        }
    };
    tokio::join!(network.endpoint.close(), close_invites);
}

/// Drops finished tasks, so that they do not pile up.
fn reap<T: 'static>(tasks: &mut JoinSet<T>) {
    while tasks.try_join_next().is_some() {}
}

async fn accept(context: Arc<Context>, endpoint: Endpoint) {
    let mut sessions = JoinSet::new();
    while let Some(incoming) = endpoint.accept().await {
        reap(&mut sessions);
        let context = context.clone();
        sessions.spawn(async move {
            if let Ok(conn) = incoming.accept().await {
                session::run(&context, conn, None).await;
            }
        });
    }
}

/// Connects to contacts for whom something waits, when their time has come.
async fn deliver(context: Arc<Context>) {
    let mut sessions = JoinSet::new();
    loop {
        reap(&mut sessions);
        let now = now();
        let mut due = context.take_greetings();
        let mut pause = MAX_SLEEP;
        match context.db.run(move |store| store.next_attempts(now)).await {
            Ok(Ok(attempts)) => {
                for (contact, at) in attempts {
                    if at <= now {
                        due.insert(contact);
                    } else {
                        pause = pause.min(Duration::from_secs(at - now));
                    }
                }
            }
            Ok(Err(error)) => context.report_failure(&error.into()),
            Err(_) => return,
        }
        let mut members = context.groups.take_greetings();
        match context
            .db
            .run(move |store| store.next_member_attempts(now))
            .await
        {
            Ok(Ok(attempts)) => {
                for (member, at) in attempts {
                    if at <= now {
                        members.insert(member);
                    } else {
                        pause = pause.min(Duration::from_secs(at - now));
                    }
                }
            }
            Ok(Err(error)) => context.report_failure(&error.into()),
            Err(_) => return,
        }
        if context
            .network()
            .is_ok_and(|network| network.invites.is_some())
        {
            for member in members {
                if let Some(attempt) = link::Attempt::begin(&context, member) {
                    sessions.spawn(link::dial(attempt));
                }
            }
        }
        for contact in due {
            // Whoever is connected already gets everything there.
            if let Some(dial) = context.peers.begin_dial(contact) {
                let context = context.clone();
                sessions.spawn(async move { session::dial(&context, contact, dial).await });
            }
        }
        select! {
            () = context.deliveries.notified() => {}
            () = sleep(pause) => {}
            Some(_) = sessions.join_next() => {}
        }
    }
}

async fn receive_strangers(context: Arc<Context>, invites: InviteEndpoint) {
    let mut strangers = JoinSet::new();
    while let Some(incoming) = invites.receive().await {
        reap(&mut strangers);
        let context = context.clone();
        strangers.spawn(async move { meet_stranger(&context, incoming).await });
    }
}

/// How to answer a stranger.
enum Verdict {
    Wait {
        is_new: bool,
    },
    /// With the name under which the user approved them.
    Approve(String),
    Refuse,
}

async fn meet_stranger(context: &Arc<Context>, incoming: IncomingRequest) {
    match incoming.meet().await {
        Ok(Stranger::Request(request)) => receive_stranger(context, request).await,
        Ok(Stranger::Member(member)) => link::receive(context, member).await,
        Ok(Stranger::File(ask)) => handover::give(context, ask).await,
        Err(_) => {}
    }
}

async fn receive_stranger(context: &Context, request: ReceivedRequest) {
    let profile = request.profile();
    let (name, secret) = (request.name().to_owned(), request.secret().clone());
    let verdict = context
        .db
        .run(move |store| judge(store, profile, &name, &secret, now()))
        .await;
    match verdict {
        Ok(Ok(Verdict::Wait { is_new })) => {
            if is_new {
                context.reporter.report(Event::RequestsChanged);
            }
            request.wait().await;
        }
        Ok(Ok(Verdict::Approve(name))) => {
            // If this fails, the peer asks again or connects to this device.
            if let Ok(introduction) = request.approve(&context.introduction()).await {
                introduced(context, introduction, name, None).await;
            }
        }
        Ok(Ok(Verdict::Refuse)) => request.refuse(),
        // Without an answer the peer asks again later.
        Ok(Err(error)) => context.report_failure(&error.into()),
        Err(_) => {}
    }
}

/// Decides about a request and stores the decision.
fn judge(
    store: &mut Store,
    profile: ProfileId,
    name: &str,
    secret: &InviteSecret,
    now: u64,
) -> Result<Verdict, StoreError> {
    let contact = store.contact(&profile)?;
    // Before the invite is used up. They may be blocked as a member of a group.
    if store.is_person_blocked(&profile)? {
        return Ok(Verdict::Refuse);
    }
    let before = store.contact_requests()?;
    let mut requests = before.clone();
    let mut admission = match requests.receive(profile, name, secret, now) {
        Ok(admission) => admission,
        Err(
            RequestRefusal::Invite(_)
            | RequestRefusal::Declined
            | RequestRefusal::TooMany
            | RequestRefusal::InvalidName
            | RequestRefusal::OwnProfile,
        ) => return Ok(Verdict::Refuse),
    };
    if admission == Admission::Waiting && contact.is_some() {
        // The user has approved this person before. They probably lost their
        // side of the contact.
        requests.approve(profile);
        admission = Admission::Approved;
    }
    let is_new = requests != before;
    if is_new {
        store.save_contact_requests(&requests)?;
    }
    if admission == Admission::Waiting {
        return Ok(Verdict::Wait { is_new });
    }
    let mut found = requests.requests().iter();
    let request = found.find(|request| request.profile() == profile);
    let name = request.map_or(name, |request| request.name()).to_owned();
    Ok(Verdict::Approve(name))
}

/// Stores a contact after both sides agreed, and connects to them. `followed`
/// is the owner's part if the other person issued the invite.
async fn introduced(
    context: &Context,
    introduction: Introduction,
    name: String,
    followed: Option<ProfileId>,
) {
    let contact = introduction.record().profile();
    let store_contact = move |store: &mut Store| {
        let known = store.contact(&contact)?;
        let is_wanted = match followed {
            // The user may have changed their mind while the answer was on its
            // way.
            Some(issuer) => {
                let mut asked = store.followed_invites(now())?.into_iter();
                asked.any(|asked| asked.invite.issuer() == issuer)
            }
            None => known.is_none_or(|known| known.state != ContactState::Blocked),
        };
        if !is_wanted {
            return Ok(None);
        }
        let (record, address) = (introduction.record(), introduction.address().to_string());
        store
            .complete_introduction(record, &name, Some(&address), now())
            .map(Some)
    };
    match context.db.run(store_contact).await {
        Ok(Ok(Some(outcome))) => {
            if is_conflict(outcome) {
                context.reporter.report(Event::DeviceConflict { contact });
            }
            let known = context.db.run(move |store| store.contact(&contact)).await;
            if let Ok(Ok(Some(known))) = known {
                context
                    .peers
                    .retire_other_devices(&contact, known.device.node());
            }
            context.report_new_contact();
            context.greet([contact]);
        }
        Ok(Err(error)) => context.report_failure(&error.into()),
        Ok(Ok(None)) | Err(_) => {}
    }
}

/// Asks the issuers of followed invites until they decide.
async fn follow_invites(context: Arc<Context>, invites: InviteEndpoint) {
    let mut questions = JoinSet::new();
    let mut asking: HashSet<ProfileId> = HashSet::new();
    loop {
        let now = now();
        let mut pause = MAX_SLEEP;
        let followed = match context.db.run(move |s| s.followed_invites(now)).await {
            Ok(Ok(followed)) => followed,
            Ok(Err(error)) => {
                context.report_failure(&error.into());
                Vec::new()
            }
            Err(_) => return,
        };
        for followed in followed {
            let issuer = followed.invite.issuer();
            if followed.state != FollowState::Asking || asking.contains(&issuer) {
                continue;
            }
            if followed.next_attempt_at > now {
                pause = pause.min(Duration::from_secs(followed.next_attempt_at - now));
                continue;
            }
            asking.insert(issuer);
            let (context, invites) = (context.clone(), invites.clone());
            questions.spawn(async move {
                ask(&context, &invites, followed).await;
                issuer
            });
        }
        select! {
            () = context.followed.notified() => {}
            () = sleep(pause) => {}
            Some(answered) = questions.join_next() => match answered {
                Ok(issuer) => {
                    asking.remove(&issuer);
                }
                // A task does not say whose it was when it panics.
                Err(_) => asking.clear(),
            },
        }
    }
}

async fn ask(context: &Context, invites: &InviteEndpoint, followed: FollowedInvite) {
    let FollowedInvite { invite, name, .. } = followed;
    let issuer = invite.issuer();
    let introduction = context.introduction();
    let own_name = context.name();
    let answer = invites.request(&invite, &own_name, &introduction).await;
    let state = match answer {
        Ok(Answer::Approved(introduction)) => {
            return introduced(context, introduction, name, Some(issuer)).await;
        }
        Ok(Answer::Refused) => FollowState::Refused,
        Err(ContactError::UnknownRelay) => FollowState::UnknownRelay,
        Ok(Answer::Waiting) | Err(_) => FollowState::Asking,
    };
    let stored = context
        .db
        .run(move |store| match state {
            FollowState::Asking => store.invite_unanswered(&issuer, now()).map(|_| ()),
            _ => store.stop_asking(&invite, state),
        })
        .await;
    match stored {
        Ok(Ok(())) if state != FollowState::Asking => {
            context.reporter.report(Event::FollowedInvitesChanged);
        }
        Ok(Err(error)) => {
            context.report_failure(&error.into());
            // Without a stored time the next attempt would follow at once.
            sleep(Duration::from_secs(1)).await;
        }
        _ => {}
    }
}
