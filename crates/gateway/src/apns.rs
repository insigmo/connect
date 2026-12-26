//! Apple Push Notification service, HTTP/2 with a provider token.

use std::{
    fmt::Write,
    fs,
    sync::{Mutex, PoisonError},
    time::Duration,
};

use connect_push::WakeKind;
use reqwest::{
    Client,
    header::{AUTHORIZATION, HeaderValue},
};
use rustls::RootCertStore;
use serde_json::{Value, json};
use zeroize::Zeroizing;

use crate::{
    ApnsConfig, Clock, StartError,
    client::{Answer, Delivery, client, send},
    gateway::{CALL_TTL, MESSAGE_TTL},
    jwt::SigningKey,
};

/// Apple refuses tokens older than an hour.
const TOKEN_AGE: u64 = 40 * 60;

/// Apple refuses tokens that change more often.
const MIN_TOKEN_AGE: u64 = 20 * 60;

const DEVICE_WAIT: Duration = Duration::from_mins(1);
const CONNECTION_WAIT: Duration = Duration::from_secs(10);
/// Apple asks for this much after an error of its own.
const OUTAGE_WAIT: Duration = Duration::from_mins(15);
/// Someone has to repair the settings first.
const SETTINGS_WAIT: Duration = Duration::from_mins(5);

pub(crate) struct Apns {
    client: Client,
    clock: Clock,
    url: String,
    topic: String,
    key: SigningKey,
    key_id: String,
    team_id: String,
    token: Mutex<Option<ProviderToken>>,
}

#[derive(Clone)]
struct ProviderToken {
    header: HeaderValue,
    issued: u64,
}

impl Apns {
    pub(crate) fn new(
        config: &ApnsConfig,
        roots: RootCertStore,
        clock: Clock,
    ) -> Result<Self, StartError> {
        let path = &config.key_file;
        let pem = fs::read_to_string(path)
            .map(Zeroizing::new)
            .map_err(|source| StartError::File {
                path: path.into(),
                source,
            })?;
        let key = SigningKey::p256(&pem).ok_or_else(|| StartError::Contents {
            path: path.into(),
            problem: "not a signing key of Apple",
        })?;
        if HeaderValue::from_str(&config.topic).is_err() {
            return Err(StartError::Config("apns.topic is not valid".into()));
        }
        Ok(Self {
            client: client(roots, true)?,
            clock,
            url: config.url().trim_end_matches('/').into(),
            topic: config.topic.clone(),
            key,
            key_id: config.key_id.clone(),
            team_id: config.team_id.clone(),
            token: Mutex::default(),
        })
    }

    pub(crate) async fn wake(&self, device: &[u8], kind: WakeKind) -> Delivery {
        let Some(mut token) = self.token(None) else {
            return settings_problem("signing failed");
        };
        for attempt in 0.. {
            let answer = match self.post(device, kind, &token).await {
                Ok(answer) => answer,
                Err(error) => {
                    tracing::warn!("APNs cannot be reached: {error}");
                    return Delivery::Unavailable {
                        after: CONNECTION_WAIT,
                    };
                }
            };
            let body: Value = serde_json::from_slice(&answer.body).unwrap_or_default();
            let reason = body["reason"].as_str().unwrap_or("");
            if reason == "ExpiredProviderToken" && attempt == 0 {
                let Some(newer) = self.token(Some(&token)) else {
                    return settings_problem("a new token has expired, is the clock right?");
                };
                token = newer;
                continue;
            }
            return judge(&answer, reason);
        }
        unreachable!("the second attempt always returns")
    }

    async fn post(
        &self,
        device: &[u8],
        kind: WakeKind,
        token: &ProviderToken,
    ) -> Result<Answer, String> {
        let mut path = String::new();
        for byte in device {
            // Writing to a String cannot fail.
            let _ = write!(path, "{byte:02x}");
        }
        let request = self
            .client
            .post(format!("{}/3/device/{path}", self.url))
            .header(AUTHORIZATION, &token.header)
            // Both kinds have to be shown at once.
            .header("apns-priority", "10");
        let expires = |ttl: Duration| self.clock.now() + ttl.as_secs();
        let request = match kind {
            // The text is in the app, in the language of the phone. The app gets
            // time to fetch the message, both in the background and before the
            // notification is shown.
            WakeKind::Message => request
                .header("apns-push-type", "alert")
                .header("apns-topic", &self.topic)
                .header("apns-expiration", expires(MESSAGE_TTL))
                .header("apns-collapse-id", "message")
                .body(
                    json!({
                        "aps": {
                            "alert": { "loc-key": "PUSH_MESSAGE" },
                            "sound": "default",
                            "mutable-content": 1,
                            "content-available": 1,
                        },
                        "kind": "message",
                    })
                    .to_string(),
                ),
            WakeKind::Call => request
                .header("apns-push-type", "voip")
                .header("apns-topic", format!("{}.voip", self.topic))
                .header("apns-expiration", expires(CALL_TTL))
                .body(json!({ "aps": {}, "kind": "call" }).to_string()),
        };
        let request = request
            .build()
            .map_err(|_| "the address of the service is not valid".to_owned())?;
        send(&self.client, request).await
    }

    /// The token for a request. Returns `None` if one that was `refused` is too
    /// new to be replaced.
    fn token(&self, refused: Option<&ProviderToken>) -> Option<ProviderToken> {
        let mut current = self.token.lock().unwrap_or_else(PoisonError::into_inner);
        let now = self.clock.now();
        if let Some(token) = &*current {
            // Negative if the clock was set back: then Apple would refuse it.
            let age = now.checked_sub(token.issued);
            let is_refused = refused.is_some_and(|refused| refused.header == token.header);
            if is_refused && age.is_some_and(|age| age < MIN_TOKEN_AGE) {
                return None;
            }
            if !is_refused && age.is_some_and(|age| age < TOKEN_AGE) {
                return Some(token.clone());
            }
        }
        let claims = json!({ "iss": self.team_id, "iat": now });
        let token = self.key.token(&self.key_id, &claims)?;
        let mut header = HeaderValue::from_str(&format!("bearer {token}")).ok()?;
        header.set_sensitive(true);
        let token = ProviderToken {
            header,
            issued: now,
        };
        *current = Some(token.clone());
        Some(token)
    }
}

fn settings_problem(problem: &str) -> Delivery {
    tracing::error!("APNs does not accept the gateway: {problem}");
    Delivery::Unavailable {
        after: SETTINGS_WAIT,
    }
}

fn judge(answer: &Answer, reason: &str) -> Delivery {
    let wait = |usual| Delivery::Unavailable {
        after: answer.retry_after.unwrap_or(usual),
    };
    match (answer.status.as_u16(), reason) {
        (200, _) => Delivery::Accepted,
        (410, _) => Delivery::NoSuchPhone,
        (_, "BadDeviceToken" | "DeviceTokenNotForTopic") => {
            // Also what happens when all phones use the other environment.
            tracing::warn!("APNs refused a token: {reason}");
            Delivery::NoSuchPhone
        }
        (429, "TooManyRequests") => {
            tracing::warn!("APNs: too many pushes to one phone");
            wait(DEVICE_WAIT)
        }
        (status @ 500.., _) => {
            tracing::warn!("APNs is not available: {status} {reason:.64}");
            wait(OUTAGE_WAIT)
        }
        (status, _) => settings_problem(&format!("{status} {reason:.64}")),
    }
}
