//! The 1:1 messenger of Connect without a user interface.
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

mod context;
mod error;
mod events;
mod files;
mod messenger;
mod network;
mod peers;
mod protocol;
mod session;
mod transfer;
mod worker;

#[cfg(test)]
mod tests;

pub use error::Error;
pub use events::{Event, Events};
pub use messenger::{Config, Draft, Messenger, OutgoingFile};
