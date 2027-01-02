//! Finding a contact again when both sides have moved to other devices, so that
//! neither of the addresses they know holds any more. See [`connect_net::Beacon`].

use std::{
    sync::{Arc, PoisonError},
    time::Duration,
};

use connect_core::identity::ProfileId;
use connect_net::{
    Beacon, BeaconKey, BeaconPointer, Bootstrap, Connection, MAX_INTRODUCTION_RELAYS, Paths,
};
use connect_store::{ContactState, Store};
use tokio::{
    select,
    task::JoinSet,
    time::{Instant, sleep},
};

use crate::{
    context::{Context, now},
    error::Error,
    messenger::approved_contacts,
    session,
};

/// The table forgets a note after some hours.
const EVERY: Duration = Duration::from_hours(1);
/// When a note could not be written: no relay is in use yet, or there is no
/// internet.
const SOON: Duration = Duration::from_mins(1);
/// Between two searches for a contact who cannot be reached.
const SEARCH_PAUSE: Duration = Duration::from_mins(10);

/// Nothing where the address is to be hidden, and nothing without a free port.
pub(crate) fn enter(nodes: Option<Bootstrap>, is_locked: bool, paths: Paths) -> Option<Beacon> {
    let nodes = nodes.filter(|_| !is_locked && paths == Paths::DirectOrRelay)?;
    Beacon::start(&nodes).ok()
}

/// Keeps a note for every contact, and once in a while looks for the notes of
/// those who are not connected. Does nothing if the user has not asked for it.
pub(crate) async fn watch(context: Arc<Context>) {
    let Some(beacon) = context.beacon.clone() else {
        return;
    };
    let mut sessions = JoinSet::new();
    loop {
        while sessions.try_join_next().is_some() {}
        let Ok(Ok(contacts)) = context.db.run(|store| approved_contacts(store)).await else {
            return;
        };
        let address = context.own_address();
        let secret = context.profile.secret_bytes();
        let mut is_written = true;
        for contact in &contacts {
            let key = BeaconKey::derive(&secret, contact);
            if !beacon.publish(&key, &address, now()).await {
                is_written = false;
                // What stops one note most likely stops the others too.
                break;
            }
        }
        for contact in contacts {
            if context.peers.current(&contact).is_some() {
                continue;
            }
            if let Some(conn) = seek(&context, contact).await {
                // The usual way may still be waiting at the old address, and holds
                // the claim until it gives up.
                let dial = context.peers.begin_dial(contact);
                let context = context.clone();
                sessions.spawn(async move { session::run(&context, conn, dial).await });
            }
        }
        select! {
            () = context.whereabouts_due.notified() => {}
            () = sleep(if is_written { EVERY } else { SOON }) => {}
        }
    }
}

/// A connection to the device that the contact's note names, if it is another
/// one than the owner knows. Searches for one contact are spaced out.
pub(crate) async fn seek(context: &Arc<Context>, contact: ProfileId) -> Option<Connection> {
    let beacon = context.beacon.as_ref()?;
    let read = move |store: &mut Store| {
        Ok::<_, Error>(match store.contact(&contact)? {
            Some(found) if found.state == ContactState::Approved => store
                .contact_beacon(&contact)?
                .map(|pointer| (found.device.node(), pointer)),
            _ => None,
        })
    };
    let (node, pointer) = context.db.run(read).await.ok()?.ok()??;
    if !may_search(context, contact) {
        return None;
    }
    let address = beacon.find(&BeaconPointer::from_bytes(&pointer)).await?;
    // A note is held to the same bounds as what a contact says in a greeting.
    if address.node() == node || address.relays().len() > MAX_INTRODUCTION_RELAYS {
        return None;
    }
    let address = address.without_direct();
    let conn = context
        .network()
        .ok()?
        .endpoint
        .connect(&address)
        .await
        .ok()?;
    (conn.profile() == contact).then_some(conn)
}

fn may_search(context: &Context, contact: ProfileId) -> bool {
    let mut searched = context
        .searched
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let now = Instant::now();
    match searched.get(&contact) {
        Some(last) if now.duration_since(*last) < SEARCH_PAUSE => false,
        _ => {
            searched.insert(contact, now);
            true
        }
    }
}
