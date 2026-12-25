//! The media of a call over a connection between two devices.
//!
//! A [`Call`] joins a [`connect_media::Session`], which decides what to send and
//! when, with a [`connect_net::Connection`], which carries it. It reads and sends
//! the datagrams, follows the path and the size of the datagrams, and keeps the
//! congestion control of the connection in step with the call.
//!
//! # What belongs around it
//!
//! - **Signalling** comes before and after: ringing, answering, agreeing on the
//!   codec and on [`Config::call`](connect_media::Config::call), hanging up.
//!   It uses the messages of the same connection. This crate never reads or sends
//!   one, so [`Call::hang_up`] does not tell the peer.
//! - **Camera, microphone and encoders** follow [`Call::next_event`] and deliver
//!   to [`Call::send_video`] and [`Call::send_audio`].
//! - **Decoders, loudspeaker and screen** take from [`Call::next_video`] and
//!   [`Call::play_audio`].
//!
//! The feature `synthetic` contains an imitation of all devices and codecs.
//!
//! # Messages and files during a call
//!
//! They can use the connection as usual. Media goes first, everything together
//! stays within the rate that the call found, and messages get what is left.
//! See [`MediaControl`](connect_net::MediaControl).

mod call;
#[cfg(feature = "synthetic")]
pub mod synthetic;

pub use call::{Call, EndReason, StartError};
pub use connect_media as media;
