//! Which contacts are connected.
//!
//! Both sides may connect at the same time, and a peer may connect again before
//! this side has noticed that the old connection is dead. If both sides closed
//! what they think is the duplicate, they could close both connections. So only
//! the one with the smaller profile id closes: it keeps the newest connection.
//! The other side uses the newest too and waits for its peer to decide.
//!
//! A connection with a call is spared until the call is over: the media cannot move
//! to another one.
//!
//! Only two connections to the same device are duplicates. A connection to a
//! device that the contact has left is not closed here: its session first tells
//! that device why, and closing discards what is on its way.

use std::{
    collections::{HashMap, HashSet},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, AtomicU16, Ordering},
    },
};

use connect_core::identity::{NodeId, ProfileId};
use connect_net::Connection;
use tokio::sync::{Notify, mpsc, watch};

use crate::{
    events::{Event, Reporter},
    protocol::Signal,
};

/// Connections of one contact beyond this number are too many to be the result
/// of a coincidence. The oldest is closed.
const MAX_SESSIONS: usize = 4;

/// Signals that wait to be sent. There are few in a call, so more of them mean that
/// the peer does not read, or causes answers without end.
const MAX_SIGNALS: usize = 32;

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
    /// Whether a call uses this connection, also while it rings. Files give way
    /// then, and the connection is not closed as a duplicate.
    pub(crate) is_in_call: watch::Sender<bool>,
    signals: mpsc::Sender<Vec<u8>>,
    signal_queue: Mutex<Option<mpsc::Receiver<Vec<u8>>>>,
    /// The version of the peer's protocol, known since its hello.
    version: AtomicU16,
    /// The number of the last call on this connection, whoever made it.
    last_call: AtomicU16,
    is_established: AtomicBool,
}

impl Session {
    pub(crate) fn version(&self) -> u16 {
        self.version.load(Ordering::Relaxed)
    }

    pub(crate) fn set_version(&self, version: u16) {
        self.version.store(version, Ordering::Relaxed);
    }

    /// A number that no earlier call on this connection had.
    pub(crate) fn next_call(&self) -> u16 {
        self.last_call
            .fetch_add(1, Ordering::Relaxed)
            .wrapping_add(1)
    }

    pub(crate) fn saw_call(&self, number: u16) {
        self.last_call.store(number, Ordering::Relaxed);
    }

    /// Queues a signal without waiting.
    pub(crate) fn signal(&self, signal: &Signal) {
        if let Err(mpsc::error::TrySendError::Full(_)) = self.signals.try_send(signal.encode()) {
            self.conn.close();
        }
    }

    /// What [`signal`](Self::signal) queues. Only once.
    pub(crate) fn take_signals(&self) -> Option<mpsc::Receiver<Vec<u8>>> {
        let mut queue = self.signal_queue.lock();
        queue.as_mut().map_or(None, |queue| queue.take())
    }

    pub(crate) fn set_in_call(&self, is_in_call: bool) {
        self.is_in_call.send_replace(is_in_call);
    }

    fn is_to_same_device(&self, other: &Self) -> bool {
        self.conn.node_id() == other.conn.node_id()
    }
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
        let (signals, signal_queue) = mpsc::channel(MAX_SIGNALS);
        let session = Arc::new(Session {
            contact: conn.profile(),
            conn,
            is_current: watch::Sender::new(false),
            outbox_changed: Notify::new(),
            files_changed: Notify::new(),
            is_outdated: Notify::new(),
            has_progress: AtomicBool::new(false),
            is_in_call: watch::Sender::new(false),
            signals,
            signal_queue: Mutex::new(Some(signal_queue)),
            version: AtomicU16::new(0),
            last_call: AtomicU16::new(0),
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

    /// Closes a duplicate that was spared because of a call.
    pub(crate) fn close_duplicate(&self, session: &Arc<Session>) {
        // Under the lock, so that it is not the one in use a moment later.
        let state = self.state();
        let is_needed = *session.is_current.borrow() || *session.is_in_call.borrow();
        let mut sessions = state.sessions.get(&session.contact).into_iter().flatten();
        let is_duplicate =
            sessions.any(|used| *used.is_current.borrow() && used.is_to_same_device(session));
        if self.own < session.contact && is_duplicate && !is_needed {
            session.conn.close();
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
    /// Makes this the connection in use, after the peer has said hello. Returns
    /// false for a connection that has ended in the meantime.
    pub(crate) fn establish(&self) -> bool {
        let mut state = self.peers.state();
        // It may have been closed as a duplicate while its greeting was still being
        // handled. Then it must not close the one that stayed, or none is left.
        // Duplicates are closed under this lock, so the answer holds.
        if self.session.conn.is_closed() {
            return false;
        }
        let contact = self.session.contact;
        let sessions = state.sessions.entry(contact).or_default();
        let was_online = is_online(sessions);
        self.session.is_established.store(true, Ordering::Relaxed);
        for other in sessions.iter().filter(|s| !Arc::ptr_eq(s, &self.session)) {
            other.is_current.send_replace(false);
            let is_duplicate = other.is_to_same_device(&self.session);
            if self.peers.own < contact && is_duplicate && !*other.is_in_call.borrow() {
                other.conn.close();
            }
        }
        self.session.is_current.send_replace(true);
        if !was_online {
            // Reported under the lock, so that the order is right.
            let online = true;
            self.reporter.report(Event::Presence { contact, online });
        }
        true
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
