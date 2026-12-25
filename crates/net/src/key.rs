use std::fmt;

use connect_core::identity::NodeId;
use iroh::{EndpointId, SecretKey};
use zeroize::Zeroizing;

/// The secret key of one device.
///
/// It is created at installation and must not leave the device, not even in a
/// backup. It is wiped from memory when dropped and does not appear in `Debug`
/// output.
pub struct DeviceKey(SecretKey);

impl DeviceKey {
    /// Creates a new device identity from the system's secure random source.
    #[must_use]
    pub fn generate() -> Self {
        Self(SecretKey::generate())
    }

    /// Restores a key from [`secret_bytes`](Self::secret_bytes).
    ///
    /// Any 32 bytes are a valid key, so damaged bytes give a different device.
    #[must_use]
    pub fn from_secret_bytes(bytes: &[u8; 32]) -> Self {
        Self(SecretKey::from_bytes(bytes))
    }

    /// The secret itself, for the system's key storage. The returned buffer is
    /// wiped when dropped; copies made from it are not.
    #[must_use]
    pub fn secret_bytes(&self) -> Zeroizing<[u8; 32]> {
        Zeroizing::new(self.0.to_bytes())
    }

    /// The public half, safe to share.
    #[must_use]
    #[expect(clippy::missing_panics_doc, reason = "no key can reach the panic")]
    pub fn node_id(&self) -> NodeId {
        // The public half of an Ed25519 secret key is never one of the weak
        // points, which are the only curve points `NodeId` rejects.
        node_id(self.0.public()).expect("a derived public key is not weak")
    }

    pub(crate) fn into_inner(self) -> SecretKey {
        self.0
    }
}

impl fmt::Debug for DeviceKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DeviceKey")
            .field("node_id", &self.node_id())
            .finish_non_exhaustive()
    }
}

/// `None` for a weak key, which a hostile peer may present.
pub(crate) fn node_id(id: EndpointId) -> Option<NodeId> {
    NodeId::from_bytes(*id.as_bytes()).ok()
}

pub(crate) fn endpoint_id(node: NodeId) -> EndpointId {
    // iroh requires a valid curve point, and `NodeId` holds nothing else.
    EndpointId::from_bytes(node.as_bytes()).expect("a NodeId is a valid curve point")
}
