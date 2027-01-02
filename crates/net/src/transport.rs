//! What Connect chooses for its transport, the crate `knocknock`, all in one place:
//! the protocols of each endpoint and what a peer may do on a connection.
//!
//! Connect uses the endpoints of that crate and nothing else of it. Its node with
//! public servers, its rendezvous over Nostr and its obfuscated path are left out of
//! the build: they would tell others the IP address of a user, see the crate
//! documentation for who may know it.

use std::sync::{Arc, LazyLock};

use knocknock::{
    AppSettings, KeyExchange, Traffic,
    iroh::endpoint::{QuicTransportConfig, VarInt},
    traffic::quic_config,
};

use crate::{
    ALPN, FILE_ALPN, INVITE_ALPN, MEMBER_ALPN, MOVE_ALPN, PROVEN_ALPN,
    connection::{DATAGRAM_BUFFER, RECEIVE_WINDOW},
    media::Shared,
};

/// The identifier of the app. The transport derives names from it which Connect does
/// not use, so that they are at least nobody else's.
const APP: &str = "dev.connect.messenger";

/// Tells the app in a local network from other programs that use iroh.
pub(crate) const LOCAL_SERVICE: &str = "connect-p2p";

/// Unread data accepted from a stranger. Every message fits.
const STRANGER_WINDOW: u32 = 4096;

/// Unread data accepted from a device that moves. Enough for 80 MB/s in a home network
/// and for 160 Mbit/s over a delay of 400 ms.
const MOVE_WINDOW: u32 = 8 * 1024 * 1024;

/// An [`Endpoint`](crate::Endpoint), its preferred protocol first.
pub(crate) static DEVICE: LazyLock<AppSettings> = LazyLock::new(|| settings(&[PROVEN_ALPN, ALPN]));

/// An [`InviteEndpoint`](crate::InviteEndpoint).
pub(crate) static STRANGERS: LazyLock<AppSettings> =
    LazyLock::new(|| settings(&[INVITE_ALPN, MEMBER_ALPN, FILE_ALPN]));

/// A [`MoveEndpoint`](crate::MoveEndpoint).
pub(crate) static NEW_DEVICE: LazyLock<AppSettings> = LazyLock::new(|| settings(&[MOVE_ALPN]));

fn settings(alpns: &'static [&'static [u8]]) -> AppSettings {
    AppSettings {
        alpns,
        control_alpn: alpns[0],
        // A connection whose keys were not agreed with X25519MLKEM768 is closed
        // before anything is said on it. Traffic that somebody records today could
        // otherwise be read once X25519 falls.
        key_exchange: KeyExchange::RequirePostQuantum,
        traffic: Traffic::General,
        ..*AppSettings::for_app(APP).expect("the name is a valid one")
    }
}

/// Limits what a peer can make this device hold in memory. Message streams are
/// allowed only after authentication, see
/// [`Connection::new`](crate::Connection::new).
///
/// Each connection has its own, because `media` belongs to it: with it a call takes
/// over how fast the connection sends.
pub(crate) fn with_call(media: &Arc<Shared>) -> QuicTransportConfig {
    quic_config(Traffic::General, Some(media.rate()))
        .max_concurrent_bidi_streams(VarInt::from_u32(1))
        .max_concurrent_uni_streams(VarInt::from_u32(0))
        .receive_window(VarInt::from_u32(RECEIVE_WINDOW))
        .send_window(u64::from(RECEIVE_WINDOW))
        .datagram_receive_buffer_size(Some(DATAGRAM_BUFFER))
        .datagram_send_buffer_size(DATAGRAM_BUFFER)
        .build()
}

/// One small stream and nothing else. More is allowed only after somebody was let in,
/// see [`MemberLink`](crate::MemberLink).
pub(crate) fn for_strangers() -> QuicTransportConfig {
    quic_config(Traffic::General, None)
        .max_concurrent_bidi_streams(VarInt::from_u32(1))
        .max_concurrent_uni_streams(VarInt::from_u32(0))
        .receive_window(VarInt::from_u32(STRANGER_WINDOW))
        // What this device sends is its own decision.
        .send_window(u64::from(RECEIVE_WINDOW))
        .datagram_receive_buffer_size(None)
        .build()
}

/// One stream that may use the whole connection.
pub(crate) fn for_a_move() -> QuicTransportConfig {
    quic_config(Traffic::General, None)
        .max_concurrent_bidi_streams(VarInt::from_u32(1))
        .max_concurrent_uni_streams(VarInt::from_u32(0))
        .stream_receive_window(VarInt::from_u32(MOVE_WINDOW))
        .receive_window(VarInt::from_u32(MOVE_WINDOW))
        .send_window(u64::from(MOVE_WINDOW))
        .datagram_receive_buffer_size(None)
        .build()
}
