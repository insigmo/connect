//! Which contacts are connected.
//!
//! Both sides may connect at the same time, and a peer may connect again before
//! this side has noticed that the old connection is dead. If both sides closed
//! what they think is the duplicate, they could close both connections. So only
//! the one with the smaller profile id closes: it keeps the newest connection.
//! The other side uses the newest too and waits for its peer to decide.

use std::{
    collections::{HashMap, HashSet},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
};

use connect_core::identity::{NodeId, ProfileId};
use connect_net::Connection;
use tokio::sync::{Notify, watch};

use crate::events::{Event, Reporter};

/// Connections of one contact beyond this number are too many to be the result
/// of a coincidence. The oldest is closed.
const MAX_SESSIONS: usize = 4;

/// One connection to an approved contact.
pub(crate) struct Session {
    pub(crate) contact: ProfileId,
    pub(crate) conn: Connection,
    /// Whether this is the connection to send events and fetch files on.
    pub(crate) is_current: watch::Sender<bool>,
    /// The queue for this contact has changed.
    pub(crate) outbox_changed: Notify,
    /// The files wanted from this contact have changed.
    pub(crate) files_changed: Notify,
    /// The contact has moved to another device than the one on this connection.
    pub(crate) is_outdated: Notify,
    /// Whether anything was delivered in either direction.
    pub(crate) has_progress: AtomicBool,
    is_established: AtomicBool,
}

#[derive(Default)]
struct State {
    /// Oldest first.
    sessions: HashMap<ProfileId, Vec<Arc<Session>>>,
    dialing: HashSet<ProfileId>,
}

pub(crate) struct Peers {
    own: ProfileId,
    state: Mutex<State>,
}

impl Peers {
    pub(crate) fn new(own: ProfileId) -> Self {
        Self {
            own,
            state: Mutex::default(),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Claims the right to connect to a contact. Returns nothing if there is a
    /// connection already or someone else is about to make one.
    pub(crate) fn begin_dial(self: &Arc<Self>, contact: ProfileId) -> Option<Dial> {
        let mut state = self.state();
        if state.sessions.contains_key(&contact) || !state.dialing.insert(contact) {
            return None;
        }
        Some(Dial {
            peers: self.clone(),
            contact,
        })
    }

    pub(crate) fn register(self: &Arc<Self>, conn: Connection, reporter: Arc<Reporter>) -> Entry {
        let session = Arc::new(Session {
            contact: conn.profile(),
            conn,
            is_current: watch::Sender::new(false),
            outbox_changed: Notify::new(),
            files_changed: Notify::new(),
            is_outdated: Notify::new(),
            has_progress: AtomicBool::new(false),
            is_established: AtomicBool::new(false),
        });
        let mut state = self.state();
        let sessions = state.sessions.entry(session.contact).or_default();
        if sessions.len() >= MAX_SESSIONS {
            sessions[0].conn.close();
        }
        sessions.push(session.clone());
        Entry {
            peers: self.clone(),
            session,
            reporter,
        }
    }

    /// The contact's connection, once both sides have said hello.
    pub(crate) fn current(&self, contact: &ProfileId) -> Option<Arc<Session>> {
        let state = self.state();
        let mut sessions = state.sessions.get(contact)?.iter();
        sessions.find(|s| *s.is_current.borrow()).cloned()
    }

    /// Ends the connections to other devices of a contact than `device`. They
    /// are told the reason.
    pub(crate) fn retire_other_devices(&self, contact: &ProfileId, device: NodeId) {
        for session in self.state().sessions.get(contact).into_iter().flatten() {
            if session.conn.node_id() != device {
                session.is_outdated.notify_one();
            }
        }
    }

    /// Closes every connection of a contact.
    pub(crate) fn close(&self, contact: &ProfileId) {
        for session in self.state().sessions.get(contact).into_iter().flatten() {
            session.conn.close();
        }
    }

    #[cfg(test)]
    pub(crate) fn count(&self, contact: &ProfileId) -> usize {
        self.state().sessions.get(contact).map_or(0, Vec::len)
    }
}

/// While it exists, no second attempt to connect to the contact is made.
pub(crate) struct Dial {
    peers: Arc<Peers>,
    contact: ProfileId,
}

impl Drop for Dial {
    fn drop(&mut self) {
        self.peers.state().dialing.remove(&self.contact);
    }
}

/// A session's place in the list. Dropping it closes the connection.
pub(crate) struct Entry {
    peers: Arc<Peers>,
    pub(crate) session: Arc<Session>,
    reporter: Arc<Reporter>,
}

impl Entry {
    /// Makes this the connection in use, after the peer has said hello.
    pub(crate) fn establish(&self) {
        let mut state = self.peers.state();
        let contact = self.session.contact;
        let sessions = state.sessions.entry(contact).or_default();
        let was_online = is_online(sessions);
        self.session.is_established.store(true, Ordering::Relaxed);
        for other in sessions.iter().filter(|s| !Arc::ptr_eq(s, &self.session)) {
            other.is_current.send_replace(false);
            if self.peers.own < contact {
                other.conn.close();
            }
        }
        self.session.is_current.send_replace(true);
        if !was_online {
            // Reported under the lock, so that the order is right.
            let online = true;
            self.reporter.report(Event::Presence { contact, online });
        }
    }

    /// Whether the contact has another connection.
    pub(crate) fn has_successor(&self) -> bool {
        let state = self.peers.state();
        let sessions = state.sessions.get(&self.session.contact);
        sessions.is_some_and(|sessions| {
            sessions
                .iter()
                .any(|other| !Arc::ptr_eq(other, &self.session) && is_established(other))
        })
    }
}

impl Drop for Entry {
    fn drop(&mut self) {
        self.session.conn.close();
        let mut state = self.peers.state();
        let contact = self.session.contact;
        let Some(sessions) = state.sessions.get_mut(&contact) else {
            return;
        };
        sessions.retain(|other| !Arc::ptr_eq(other, &self.session));
        let newest = sessions.iter().rev().find(|other| is_established(other));
        if let Some(newest) = newest {
            let is_new = |current: &mut bool| !std::mem::replace(current, true);
            newest.is_current.send_if_modified(is_new);
        } else if is_established(&self.session) {
            let online = false;
            self.reporter.report(Event::Presence { contact, online });
        }
        if sessions.is_empty() {
            state.sessions.remove(&contact);
        }
    }
}

fn is_established(session: &Arc<Session>) -> bool {
    session.is_established.load(Ordering::Relaxed)
}

fn is_online(sessions: &[Arc<Session>]) -> bool {
    sessions.iter().any(is_established)
}
