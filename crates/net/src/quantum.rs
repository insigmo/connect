//! Only keys that a quantum computer cannot recover later.
//!
//! iroh offers the hybrid key exchange X25519MLKEM768, and two of these apps agree on it. But
//! nothing would stop a peer from asking for the classical one, and traffic that somebody records
//! today could then be read once X25519 falls. Every endpoint of this crate therefore closes a
//! connection whose keys were not agreed with the hybrid, before anything is said on it.
//!
//! The connection to a relay is not checked. What goes through a relay is encrypted between the
//! two devices once more, and that encryption is the one checked here.

use iroh::endpoint::{AfterHandshakeOutcome, Connection, EndpointHooks};
use noq_proto::crypto::rustls::HandshakeData;
use rustls::NamedGroup;

use crate::connection::CLOSE_REFUSED;

/// Installed on every endpoint.
#[derive(Debug)]
pub(crate) struct PostQuantumOnly;

impl EndpointHooks for PostQuantumOnly {
    async fn after_handshake<'a>(&'a self, conn: &'a Connection) -> AfterHandshakeOutcome {
        let group = conn
            .handshake_data()
            .and_then(|data| data.downcast::<HandshakeData>().ok())
            .and_then(|data| data.negotiated_key_exchange_group);
        if group == Some(NamedGroup::X25519MLKEM768) {
            AfterHandshakeOutcome::accept()
        } else {
            AfterHandshakeOutcome::Reject {
                error_code: CLOSE_REFUSED,
                reason: Vec::new(),
            }
        }
    }
}
