//! Decides about requests.

use std::{fs, net::IpAddr, path::Path, sync::Arc, time::Duration};

use connect_push::{
    Grant, MAX_CLOCK_SKEW, Permission, PhoneAddress, RevokeRequest, SecretKey, VALIDITY, WakeKind,
    WakeRequest,
};
use tokio::time::timeout;
use zeroize::Zeroizing;

use crate::{
    Clock, Config, StartError, apns::Apns, client, client::Delivery, fcm::Fcm, limits::Limiter,
    revocations::Revocations,
};

/// How long Google and Apple keep a push for a phone that is not reachable. A
/// call that rings later than this is over soon.
pub(crate) const CALL_TTL: Duration = Duration::from_secs(30);
/// The sender wakes the phone again if the message is still waiting then.
pub(crate) const MESSAGE_TTL: Duration = Duration::from_hours(24);

/// Longest time for one push, with all attempts.
const DELIVERY_LIMIT: Duration = Duration::from_secs(12);

/// The wait when only another configuration would help.
const NOT_CONFIGURED_WAIT: Duration = Duration::from_hours(1);
const INTERNAL_WAIT: Duration = Duration::from_mins(1);

/// The answer to a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Verdict {
    Done,
    Refused,
    Malformed,
    TooMany(Duration),
    Unavailable(Duration),
}

pub(crate) struct Gateway {
    keys: Vec<SecretKey>,
    revocations: Arc<Revocations>,
    limiter: Limiter,
    fcm: Option<Fcm>,
    apns: Option<Apns>,
    clock: Clock,
}

impl Gateway {
    pub(crate) fn new(config: &Config) -> Result<Self, StartError> {
        let clock = config.clock.clone();
        let roots = client::roots(config.ca_file.as_deref())?;
        Ok(Self {
            keys: std::iter::once(&config.key_file)
                .chain(&config.old_key_files)
                .map(|path| read_key(path))
                .collect::<Result<_, _>>()?,
            fcm: config
                .fcm
                .as_ref()
                .map(|fcm| Fcm::new(fcm, roots.clone(), clock.clone()))
                .transpose()?,
            apns: config
                .apns
                .as_ref()
                .map(|apns| Apns::new(apns, roots, clock.clone()))
                .transpose()?,
            limiter: Limiter::new(&config.limits),
            revocations: Arc::new(Revocations::open(&config.revocations_file, clock.now())?),
            clock,
        })
    }

    /// Counts a request, before its body is read.
    pub(crate) fn admit(&self, from: IpAddr) -> Result<(), Verdict> {
        self.limiter.request(from).map_err(Verdict::TooMany)
    }

    pub(crate) async fn wake(&self, from: IpAddr, body: &[u8]) -> Verdict {
        let Ok(WakeRequest { kind, permission }) = WakeRequest::decode(body) else {
            return Verdict::Malformed;
        };
        let Some(grant) = self.accept(&permission, kind) else {
            return Verdict::Refused;
        };
        let phone = phone_id(&grant.address);
        if let Err(after) = self.limiter.wake(kind, grant.revocation, phone) {
            return Verdict::TooMany(after);
        }
        match timeout(DELIVERY_LIMIT, self.deliver(&grant.address, kind)).await {
            Ok(Delivery::Accepted) => Verdict::Done,
            Ok(Delivery::NoSuchPhone) => {
                self.limiter.failure(from);
                Verdict::Refused
            }
            Ok(Delivery::Unavailable { after }) => Verdict::Unavailable(after),
            Err(_) => {
                tracing::warn!("a push took too long");
                Verdict::Unavailable(INTERNAL_WAIT)
            }
        }
    }

    /// Opens a permission. Returns `None` if it is not good for `kind` now.
    fn accept(&self, permission: &Permission, kind: WakeKind) -> Option<Grant> {
        let grant = self.keys.iter().find_map(|key| key.open(permission))?;
        let now = self.clock.now();
        // One that lasts longer would outlive its revocation.
        let latest = now.saturating_add(VALIDITY + MAX_CLOCK_SKEW);
        let in_time = now < grant.expires && grant.expires <= latest;
        let for_this = grant.calls || kind == WakeKind::Message;
        (in_time && for_this && !self.revocations.contains(grant.revocation)).then_some(grant)
    }

    async fn deliver(&self, address: &PhoneAddress, kind: WakeKind) -> Delivery {
        let not_configured = Delivery::Unavailable {
            after: NOT_CONFIGURED_WAIT,
        };
        match address {
            PhoneAddress::Android { token } => match &self.fcm {
                Some(fcm) => fcm.wake(token, kind).await,
                None => not_configured,
            },
            PhoneAddress::Apple { messages, calls } => match &self.apns {
                Some(apns) => {
                    let device = match kind {
                        WakeKind::Message => messages,
                        WakeKind::Call => calls,
                    };
                    apns.wake(device, kind).await
                }
                None => not_configured,
            },
            // A newer version of the shared types knows a system that this
            // gateway does not.
            _ => not_configured,
        }
    }

    pub(crate) async fn revoke(&self, body: &[u8]) -> Verdict {
        let Ok(request) = RevokeRequest::decode(body) else {
            return Verdict::Malformed;
        };
        let revocations = self.revocations.clone();
        let now = self.clock.now();
        let stored =
            tokio::task::spawn_blocking(move || revocations.add(request.key.id(), now)).await;
        match stored {
            Ok(Ok(())) => Verdict::Done,
            Ok(Err(error)) => {
                tracing::error!("{error}");
                Verdict::Unavailable(INTERNAL_WAIT)
            }
            Err(_) => Verdict::Unavailable(INTERNAL_WAIT),
        }
    }
}

fn read_key(path: &Path) -> Result<SecretKey, StartError> {
    let text = fs::read_to_string(path)
        .map(Zeroizing::new)
        .map_err(|source| StartError::File {
            path: path.into(),
            source,
        })?;
    text.trim().parse().map_err(|_| StartError::Contents {
        path: path.into(),
        problem: "not a key of the gateway",
    })
}

/// The two tokens of an iPhone make one phone.
fn phone_id(address: &PhoneAddress) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new();
    match address {
        PhoneAddress::Android { token } => {
            hasher.update(b"android").update(token.as_bytes());
        }
        PhoneAddress::Apple { messages, .. } => {
            hasher.update(b"apple").update(messages);
        }
        _ => {}
    }
    hasher.finalize().into()
}
