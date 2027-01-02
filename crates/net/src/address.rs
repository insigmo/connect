use std::{fmt, net::SocketAddr, str::FromStr};

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use connect_core::identity::NodeId;
use knocknock::iroh::{EndpointAddr, RelayUrl};
use serde::{Deserialize, Serialize};

use crate::key;

/// Longest text accepted by [`PeerAddress::from_str`], in bytes.
pub const MAX_ADDRESS_TEXT_LEN: usize = 2048;

const VERSION: u8 = 1;

/// Where a device can be reached: its id, relays and IP addresses.
///
/// Its text form (`Display` and `FromStr`) may contain the IP addresses in a
/// readable encoding, so show it only to those who may know them. `Debug` output
/// gives just their number.
#[derive(Clone, PartialEq, Eq)]
pub struct PeerAddress {
    node: NodeId,
    relays: Vec<RelayUrl>,
    direct: Vec<SocketAddr>,
}

/// The text is not an address written by this version of the crate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("not a valid peer address")]
pub struct InvalidAddress;

#[derive(Serialize, Deserialize)]
struct Wire {
    version: u8,
    node: NodeId,
    relays: Vec<String>,
    direct: Vec<SocketAddr>,
}

impl PeerAddress {
    /// Builds an address from its parts.
    #[must_use]
    pub fn new(node: NodeId, relays: Vec<RelayUrl>, direct: Vec<SocketAddr>) -> Self {
        Self {
            node,
            relays,
            direct,
        }
    }

    /// The device this address belongs to.
    #[must_use]
    pub fn node(&self) -> NodeId {
        self.node
    }

    /// Relays through which the device can be reached.
    #[must_use]
    pub fn relays(&self) -> &[RelayUrl] {
        &self.relays
    }

    /// IP addresses at which the device may be reached directly.
    #[must_use]
    pub fn direct(&self) -> &[SocketAddr] {
        &self.direct
    }

    /// The same address without IP addresses.
    #[must_use]
    pub fn without_direct(mut self) -> Self {
        self.direct.clear();
        self
    }

    pub(crate) fn from_iroh(node: NodeId, addr: &EndpointAddr) -> Self {
        Self {
            node,
            relays: addr.relay_urls().cloned().collect(),
            direct: addr.ip_addrs().copied().collect(),
        }
    }

    pub(crate) fn to_iroh(&self) -> EndpointAddr {
        let addr = EndpointAddr::new(key::endpoint_id(self.node));
        let addr = self
            .relays
            .iter()
            .cloned()
            .fold(addr, EndpointAddr::with_relay_url);
        self.direct
            .iter()
            .copied()
            .fold(addr, EndpointAddr::with_ip_addr)
    }
}

impl fmt::Display for PeerAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let wire = Wire {
            version: VERSION,
            node: self.node,
            relays: self.relays.iter().map(ToString::to_string).collect(),
            direct: self.direct.clone(),
        };
        let bytes = postcard::to_stdvec(&wire).map_err(|_| fmt::Error)?;
        f.write_str(&URL_SAFE_NO_PAD.encode(bytes))
    }
}

impl FromStr for PeerAddress {
    type Err = InvalidAddress;

    fn from_str(text: &str) -> Result<Self, InvalidAddress> {
        if text.len() > MAX_ADDRESS_TEXT_LEN {
            return Err(InvalidAddress);
        }
        let bytes = URL_SAFE_NO_PAD.decode(text).map_err(|_| InvalidAddress)?;
        let (wire, rest): (Wire, _) =
            postcard::take_from_bytes(&bytes).map_err(|_| InvalidAddress)?;
        if wire.version != VERSION || !rest.is_empty() {
            return Err(InvalidAddress);
        }
        let relays = wire
            .relays
            .iter()
            .map(|url| url.parse().map_err(|_| InvalidAddress))
            .collect::<Result<_, _>>()?;
        Ok(Self::new(wire.node, relays, wire.direct))
    }
}

impl fmt::Debug for PeerAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PeerAddress")
            .field("node", &self.node)
            .field("relays", &self.relays)
            .field("direct", &format_args!("[{} hidden]", self.direct.len()))
            .finish()
    }
}
