//! What the user interface is told.

use std::{
    collections::{HashMap, VecDeque},
    mem,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use connect_core::{content_store::ContentHash, group_log::GroupId, identity::ProfileId};
use tokio::sync::Notify;

use crate::CallState;

/// Something changed that the interface may want to show.
///
/// Most events only say what to read again with
/// [`Messenger::read`](crate::Messenger::read).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Event {
    /// The list of contacts, or a contact's name, state or device.
    ContactsChanged,
    /// The requests of people who follow the owner's invites.
    RequestsChanged,
    /// The invites of others that the owner follows.
    FollowedInvitesChanged,
    /// Messages, their status, reactions or files in one conversation.
    ConversationChanged {
        /// The other person.
        contact: ProfileId,
    },
    /// A contact came online or went offline.
    Presence {
        /// The contact.
        contact: ProfileId,
        /// Whether there is a connection now.
        online: bool,
    },
    /// A contact is writing a message. It comes again every few seconds while they go on,
    /// and nothing says that they have stopped.
    Typing {
        /// The contact.
        contact: ProfileId,
    },
    /// Part of a file arrived. The end is a [`Event::ConversationChanged`].
    FileProgress {
        /// Who sends the file.
        contact: ProfileId,
        /// Which file.
        hash: ContentHash,
        /// Bytes on this device.
        received: u64,
        /// Size of the whole file.
        size: u64,
    },
    /// The list of groups: an invitation, or that the owner has joined, left or deleted
    /// one.
    GroupsChanged,
    /// Messages, members, or who has received what in one group.
    GroupChanged {
        /// The group.
        group: GroupId,
    },
    /// Part of a file of a group arrived. The end is a [`Event::GroupChanged`].
    GroupFileProgress {
        /// The group in which it was sent.
        group: GroupId,
        /// Which file.
        hash: ContentHash,
        /// Bytes on this device.
        received: u64,
        /// Size of the whole file.
        size: u64,
    },
    /// Two devices claim to be this contact with equal right. The known one was
    /// kept and the other one refused. The contact's key may have been stolen.
    DeviceConflict {
        /// The contact.
        contact: ProfileId,
    },
    /// Somebody connected as this contact without the second key that the contact
    /// has proven before, and was refused. Either the contact went back to an
    /// older app, or somebody is posing as them.
    Unproven {
        /// The contact.
        contact: ProfileId,
    },
    /// A contact sent something that this version cannot read. It is lost: the
    /// app has to be updated, and the contact asked to send it again.
    UnreadableMessage {
        /// The contact.
        contact: ProfileId,
    },
    /// The call that is going on has changed, or has just ended.
    ///
    /// A call with another id means that the one before is over, even if its last
    /// event was not read: a newer event replaces an unread one.
    Call(CallState),
    /// The move of the profile to another device has begun, got further or failed; see
    /// [`Messenger::outgoing_move`](crate::Messenger::outgoing_move).
    MoveChanged,
    /// The profile has moved to another device. This one has stopped using the
    /// network and accepts no more changes; see
    /// [`Messenger::is_locked`](crate::Messenger::is_locked).
    Locked,
    /// The database or the files could not be read or written, for example
    /// because the disk is full. The operation will be tried again.
    StorageFailed {
        /// The error, for the log.
        reason: String,
    },
}

/// Events with the same key replace each other.
type Key = (mem::Discriminant<Event>, Option<ProfileId>, Option<GroupId>);

impl Event {
    fn key(&self) -> Key {
        let contact = match self {
            Self::ConversationChanged { contact }
            | Self::Presence { contact, .. }
            | Self::Typing { contact }
            | Self::FileProgress { contact, .. }
            | Self::DeviceConflict { contact }
            | Self::Unproven { contact }
            | Self::UnreadableMessage { contact } => Some(*contact),
            _ => None,
        };
        let group = match self {
            Self::GroupChanged { group } | Self::GroupFileProgress { group, .. } => Some(*group),
            _ => None,
        };
        (mem::discriminant(self), contact, group)
    }
}

#[derive(Default)]
struct Pending {
    order: VecDeque<Key>,
    latest: HashMap<Key, Event>,
    is_closed: bool,
}

#[derive(Default)]
struct Shared {
    pending: Mutex<Pending>,
    changed: Notify,
}

impl Shared {
    fn pending(&self) -> MutexGuard<'_, Pending> {
        self.pending.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The interface's side: the changes since the last call.
///
/// Nobody waits for a slow reader. While an event is unread, a newer one of the
/// same kind about the same contact takes its place, so the last state is never
/// lost and at most a few events per contact are kept.
pub struct Events(Arc<Shared>);

impl Events {
    /// Waits for the next event. Returns `None` once the messenger has stopped
    /// and everything was read. Can be cancelled without losing an event.
    pub async fn next(&mut self) -> Option<Event> {
        loop {
            {
                let mut pending = self.0.pending();
                if let Some(key) = pending.order.pop_front() {
                    return pending.latest.remove(&key);
                }
                if pending.is_closed {
                    return None;
                }
            }
            self.0.changed.notified().await;
        }
    }
}

/// The messenger's side.
pub(crate) struct Reporter(Arc<Shared>);

pub(crate) fn channel() -> (Reporter, Events) {
    let shared = Arc::<Shared>::default();
    (Reporter(shared.clone()), Events(shared))
}

impl Reporter {
    pub(crate) fn report(&self, event: Event) {
        let key = event.key();
        let mut pending = self.0.pending();
        if pending.latest.insert(key, event).is_none() {
            pending.order.push_back(key);
        }
        drop(pending);
        self.0.changed.notify_one();
    }

    pub(crate) fn close(&self) {
        self.0.pending().is_closed = true;
        self.0.changed.notify_one();
    }
}

#[cfg(test)]
mod tests {
    use connect_core::identity::ProfileKey;

    use super::*;

    #[tokio::test]
    async fn an_unread_event_is_replaced_by_the_newest_of_its_kind() {
        let contact = ProfileKey::from_secret_bytes(&[1; 32]).public();
        let other = ProfileKey::from_secret_bytes(&[2; 32]).public();
        let (reporter, mut events) = channel();
        for received in 0..100_000 {
            reporter.report(Event::FileProgress {
                contact,
                hash: ContentHash::from_bytes([1; 32]),
                received,
                size: 100_000,
            });
            let online = received % 2 == 1;
            reporter.report(Event::Presence { contact, online });
        }
        let away = Event::Presence {
            contact: other,
            online: false,
        };
        reporter.report(away.clone());
        assert_eq!(events.0.pending().latest.len(), 3);
        reporter.close();

        let Some(Event::FileProgress { received, .. }) = events.next().await else {
            panic!("the progress came first");
        };
        assert_eq!(received, 99_999);
        let online = true;
        assert_eq!(
            events.next().await,
            Some(Event::Presence { contact, online })
        );
        assert_eq!(events.next().await, Some(away));
        assert_eq!(events.next().await, None);
    }
}
