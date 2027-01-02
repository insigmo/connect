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
//! QUIC proves which device answered, with keys that only the hybrid X25519MLKEM768 has
//! agreed, so that recorded traffic stays closed to a quantum computer. Both sides then exchange their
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
//! profile. Relay operators see the IP address, the time and the traffic volume,
//! not the contents.
//!
//! So a stranger must not learn the [`NodeId`](connect_core::identity::NodeId)
//! of a device. Strangers meet at an [`InviteEndpoint`] instead, which has a key
//! of its own and uses only relays. See its documentation for what each side
//! learns and when.
//!
//! People who are in a group together do not have to be contacts. They connect in the same
//! way, see [`MemberLink`].
//!
//! # A new device
//!
//! A device without a profile has no record and cannot take part in any of this. It
//! waits at a [`MoveEndpoint`] for the device from which the profile comes.
//!
//! The caller passes a [`PeerAddress`] around. The crate publishes one only
//! through a [`Beacon`], and only when the caller asks for it.
//!
//! # The transport
//!
//! The endpoints, the key exchange, the relays and the congestion control are those
//! of the crate `knocknock`. What Connect chooses there is in `transport.rs`.

mod address;
mod beacon;
mod connection;
mod endpoint;
mod file_handover;
mod invite_endpoint;
mod key;
mod media;
mod member_link;
mod move_endpoint;
mod transport;

#[cfg(test)]
mod frozen_tests;
#[cfg(test)]
mod invite_tests;
#[cfg(test)]
mod member_tests;
#[cfg(test)]
mod move_tests;
#[cfg(test)]
mod tests;

pub use address::{InvalidAddress, MAX_ADDRESS_TEXT_LEN, PeerAddress};
pub use beacon::{Beacon, BeaconKey, BeaconPointer, Bootstrap};
pub use bytes::Bytes;
pub use connection::{
    CloseReason, Connection, DatagramError, MAX_MESSAGE_LEN, MAX_SIGNAL_LEN, MessageError,
    PathChanges, PathInfo, PathKind,
};
pub use endpoint::{BindError, Config, ConnectError, Endpoint, Incoming, Paths, Relays};
pub use file_handover::{FILE_PIECE, FileAsk, FileDownload, FileHeader};
pub use invite_endpoint::{
    Answer, ContactError, IncomingRequest, Introduction, InviteEndpoint, MAX_INTRODUCTION_RELAYS,
    ReceivedRequest, Stranger,
};
pub use key::{DeviceKey, InviteKey};
pub use knocknock::{RelayState, iroh::RelayUrl};
pub use media::{GRANT_LIFETIME, MAX_GRANT, MediaControl, Rates};
pub use member_link::{MAX_GREETING_LEN, MemberLink, ReceivedLink};
pub use move_endpoint::{
    IncomingMove, MAX_MOVE_FRAME_LEN, MoveConnection, MoveEndpoint, MoveReceiver, MoveSender,
};

/// Protocol name sent in the TLS handshake. The number changes with every
/// incompatible change, so that different versions refuse each other cleanly.
pub const ALPN: &[u8] = b"connect/1";

/// The same protocol, with one step more: after its device record each side
/// proves its profile with the key that a quantum computer cannot forge, see
/// [`connect_core::quantum`]. It is preferred; [`ALPN`] remains for apps that do
/// not know it, and a contact who has proven the key once may not go back.
pub const PROVEN_ALPN: &[u8] = b"connect/2";

/// Protocol name of contact requests, which are made only at an
/// [`InviteEndpoint`]. Its number changes independently of [`ALPN`].
pub const INVITE_ALPN: &[u8] = b"connect-invite/1";

/// Protocol name of connections between members of a group who are no contacts, which are
/// made only between two [`InviteEndpoint`]s. Its number changes independently of
/// [`ALPN`].
pub const MEMBER_ALPN: &[u8] = b"connect-member/1";

/// Protocol name of a file handed over by its code, at an [`InviteEndpoint`].
pub const FILE_ALPN: &[u8] = b"connect-file/1";

/// Protocol name of the move of a profile to a new device, which waits at a
/// [`MoveEndpoint`]. Its number changes independently of [`ALPN`].
pub const MOVE_ALPN: &[u8] = b"connect-move/1";
