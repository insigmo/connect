//! Authenticated connections between two devices.
//!
//! An [`Endpoint`] is one device on the network. Its [`DeviceKey`] is the
//! secret half of a [`NodeId`](connect_core::identity::NodeId). A connection
//! goes directly between the devices when a path can be found and through a
//! relay otherwise. It starts on whichever works first and can move to a better
//! path later without a new connection.
//!
//! # Who is on the other side
//!
//! QUIC proves which device answered. Both sides then exchange their
//! [`DeviceRecord`](connect_core::identity::DeviceRecord), and a [`Connection`]
//! exists only if the peer's record is validly signed and names that very
//! device.
//!
//! This does **not** decide whether the peer is welcome. Anyone who knows the
//! address can connect with a profile of their own. The caller must
//!
//! - look up [`Connection::profile`] among the known contacts, and
//! - pass [`Connection::record`] to
//!   [`DeviceRecord::evaluate`](connect_core::identity::DeviceRecord::evaluate)
//!   together with the stored record, because a device that no longer holds the
//!   profile can still present its old, validly signed one.
//!
//! # What a peer learns
//!
//! Devices that are allowed to connect directly tell each other their IP
//! addresses as soon as they are connected, before the caller has seen the
//! profile. To hide them from a stranger, use [`Paths::RelayOnly`]. Relay
//! operators see the IP address, the time and the traffic volume, not the
//! contents.
//!
//! This crate publishes nothing: the caller passes a [`PeerAddress`] around.

mod address;
mod connection;
mod endpoint;
mod key;

#[cfg(test)]
mod tests;

pub use address::{InvalidAddress, MAX_ADDRESS_TEXT_LEN, PeerAddress};
pub use bytes::Bytes;
pub use connection::{
    CloseReason, Connection, DatagramError, MAX_MESSAGE_LEN, MessageError, PathChanges, PathInfo,
    PathKind,
};
pub use endpoint::{BindError, Config, ConnectError, Endpoint, Incoming, Paths, Relays};
pub use iroh::RelayUrl;
pub use key::DeviceKey;

/// Protocol name sent in the TLS handshake. The number changes with every
/// incompatible change, so that different versions refuse each other cleanly.
pub const ALPN: &[u8] = b"connect/1";
