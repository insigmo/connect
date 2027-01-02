//! The messenger of Connect without a user interface: conversations of two and groups.
//!
//! [`Messenger::start`] joins the database and the content store with the
//! network and returns the one object an application talks to, together with a
//! stream of [`Events`]. Commands change the local state, which is stored before
//! they return, and the messenger delivers it when the contact is online.
//!
//! # Guarantees
//!
//! - A message leaves the queue only when the recipient has stored it. Either
//!   side may stop at any point: afterwards the rest is sent, and what was sent
//!   twice is stored once.
//! - A change caused by a peer is stored before the peer is answered.
//! - Only approved contacts are served. Strangers can do nothing but follow an
//!   invite, at an address that does not lead to this device.
//! - A device whose record is outdated is refused and told so with proof. A
//!   device that receives such proof about itself locks: it leaves the network
//!   and accepts no more changes.
//! - Files are fetched by the recipient, who knows what is missing. The
//!   contact learns that the recipient has a file already only if the two have
//!   exchanged it in this very conversation.
//!
//! # Calls
//!
//! [`Messenger::start_call`] calls a contact, and [`Event::Call`] tells every
//! change of the call that is going on, in either direction. Once it is
//! [active](CallPhase::Active), [`Messenger::call_media`] gives the running
//! [`Call`](call::Call), which camera, microphone, codecs and screen have to serve.
//! Everything else is done here: ringing, agreeing on the codec, hanging up, the
//! path, and the history.
//!
//! # Groups
//!
//! [`Messenger::create_group`] makes a group of contacts, and every member keeps a copy of
//! it. An entry is signed by its author, so it can be fetched from anybody who has it.
//! [`Messenger::read`] with [`Store::groups`](connect_store::Store::groups) and
//! [`Store::group_messages`](connect_store::Store::group_messages) shows what is there.
//!
//! Members do not have to be contacts of each other. Then they connect through a relay at
//! an address that says nothing about the device, and neither learns the IP address of the
//! other. Without relays only contacts exchange anything.
//!
//! # Backups
//!
//! [`Messenger::back_up`] writes what has changed into an encrypted backup.
//! [`FoundBackup`] opens one on a new device and puts the profile together again,
//! before there is a messenger. The format is that of [`storage`].
//!
//! # Moving to a new device
//!
//! The new device waits as an [`Arrival`] and shows a [`MoveCode`].
//! [`Messenger::start_move`] on the old device reads it and sends everything
//! directly. At no moment both devices act for the profile, and an interruption leaves
//! the old one usable until the new one is complete.
//!
//! # Threads
//!
//! The database and the content store each run on a thread of their own, so
//! slow disks do not hold up the network. All other work happens in tasks of the
//! tokio runtime in which the messenger was started.
//!
//! # When contacts connect
//!
//! At the start the messenger connects once to every approved contact, so that
//! they send what they have. Later it connects when something waits, with pauses
//! that grow up to an hour. [`Messenger::retry_now`] ends the pauses: call it
//! when the network is back or the application comes to the foreground.
//!
//! After a move or a restored backup every contact counts as someone for whom
//! something waits, until they have accepted the new device record.

mod backup;
mod calls;
mod context;
mod error;
mod events;
mod files;
mod groups;
mod handover;
mod messenger;
mod moving;
mod network;
mod peers;
mod protocol;
mod session;
mod snapshot;
mod transfer;
mod whereabouts;
mod worker;

#[cfg(test)]
mod tests;

pub use backup::{BackupProgress, BackupSummary, FoundBackup, LostFiles, Restored};
pub use calls::{
    CallEnd, CallId, CallPhase, CallRecording, CallSources, CallState, CallSupport, VideoCodec,
};
pub use connect_backup as storage;
pub use connect_call as call;
pub use error::Error;
pub use events::{Event, Events};
pub use groups::commands::{GroupDraft, GroupGap};
pub use handover::{IncomingFile, OfferState};
pub use messenger::{Config, Draft, Messenger, OutgoingFile};
pub use moving::{
    Arrival, ArrivalConfig, ArrivalPhase, ArrivalState, Arrived, Confirmation, InvalidMoveCode,
    MoveCode, MovePhase, MoveProblem, MoveProgress, MoveState,
};
pub use snapshot::Destination;
