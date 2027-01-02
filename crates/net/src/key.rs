use std::fmt;

use connect_core::identity::{InviteAddress, NodeId};
use knocknock::iroh::{EndpointId, SecretKey};
use zeroize::Zeroizing;

macro_rules! secret_key_type {
    ($(#[$doc:meta])* $name:ident, $public:ident, $public_fn:ident) => {
        $(#[$doc])*
        pub struct $name(SecretKey);

        impl $name {
            /// Creates a new key from the system's secure random source.
            #[must_use]
            pub fn generate() -> Self {
                Self(SecretKey::generate())
            }

            /// Restores a key from [`secret_bytes`](Self::secret_bytes).
            ///
            /// Any 32 bytes are a valid key, so damaged bytes give a different
            /// one.
            #[must_use]
            pub fn from_secret_bytes(bytes: &[u8; 32]) -> Self {
                Self(SecretKey::from_bytes(bytes))
            }

            /// The secret itself, for the system's key storage. The returned
            /// buffer is wiped when dropped; copies made from it are not.
            #[must_use]
            pub fn secret_bytes(&self) -> Zeroizing<[u8; 32]> {
                Zeroizing::new(self.0.to_bytes())
            }

            /// The public half, safe to share with those who may contact it.
            #[must_use]
            pub fn $public_fn(&self) -> $public {
                // The public half of an Ed25519 secret key is never one of the
                // weak points, which are the only curve points refused here.
                $public::from_bytes(*self.0.public().as_bytes())
                    .expect("a derived public key is not weak")
            }

            pub(crate) fn into_inner(self) -> SecretKey {
                self.0
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.debug_struct(stringify!($name))
                    .field(stringify!($public_fn), &self.$public_fn())
                    .finish_non_exhaustive()
            }
        }
    };
}

secret_key_type! {
    /// The secret key of one device.
    ///
    /// It is created at installation and must not leave the device, not even in
    /// a backup. It is wiped from memory when dropped and does not appear in
    /// `Debug` output.
    DeviceKey, NodeId, node_id
}

secret_key_type! {
    /// The secret key of an [`InviteAddress`], at which strangers are received.
    ///
    /// It must be generated on its own and never be the [`DeviceKey`]. It is
    /// wiped from memory when dropped and does not appear in `Debug` output.
    InviteKey, InviteAddress, address
}

/// `None` for a weak key, which a hostile peer may present.
pub(crate) fn node_id(id: EndpointId) -> Option<NodeId> {
    NodeId::from_bytes(*id.as_bytes()).ok()
}

pub(crate) fn endpoint_id(node: NodeId) -> EndpointId {
    // iroh requires a valid curve point, and `NodeId` holds nothing else.
    EndpointId::from_bytes(node.as_bytes()).expect("a NodeId is a valid curve point")
}

pub(crate) fn invite_endpoint_id(address: InviteAddress) -> EndpointId {
    // As above: an `InviteAddress` holds nothing but valid curve points.
    EndpointId::from_bytes(address.as_bytes()).expect("an InviteAddress is a valid curve point")
}
