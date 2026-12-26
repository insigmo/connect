//! Firebase Cloud Messaging, HTTP v1, with OAuth of a service account.

use std::{fs, time::Duration};

use connect_push::WakeKind;
use reqwest::{
    Client, StatusCode,
    header::{AUTHORIZATION, CONTENT_TYPE, HeaderValue},
};
use rustls::RootCertStore;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::{sync::Mutex, time::Instant};
use zeroize::Zeroizing;

use crate::{
    Clock, FcmConfig, StartError,
    client::{Answer, Delivery, client, send},
    gateway::{CALL_TTL, MESSAGE_TTL},
    jwt::SigningKey,
};

const SCOPE: &str = "https://www.googleapis.com/auth/firebase.messaging";

/// Google allows no more.
const ASSERTION_TTL: u64 = 60 * 60;

/// An access token is replaced this long before it runs out.
const TOKEN_MARGIN: Duration = Duration::from_mins(5);

/// Between two attempts to get an access token.
const TOKEN_RETRY: Duration = Duration::from_secs(5);

/// The wait when Google does not tell one. For quotas it asks for a minute.
const QUOTA_WAIT: Duration = Duration::from_mins(1);
const OUTAGE_WAIT: Duration = Duration::from_secs(10);
/// Someone has to repair the settings first.
const SETTINGS_WAIT: Duration = Duration::from_mins(5);

/// The parts of the JSON file that are needed.
#[derive(Deserialize)]
struct ServiceAccount {
    project_id: String,
    private_key_id: String,
    private_key: Zeroizing<String>,
    client_email: String,
    token_uri: String,
}

pub(crate) struct Fcm {
    client: Client,
    clock: Clock,
    url: String,
    account: ServiceAccount,
    key: SigningKey,
    access: Mutex<Access>,
}

#[derive(Default)]
struct Access {
    /// The header with the token, and when to get another.
    token: Option<(HeaderValue, Instant)>,
    /// No attempt before that time.
    retry_at: Option<Instant>,
}

impl Fcm {
    pub(crate) fn new(
        config: &FcmConfig,
        roots: RootCertStore,
        clock: Clock,
    ) -> Result<Self, StartError> {
        let path = &config.service_account_file;
        let text = fs::read_to_string(path)
            .map(Zeroizing::new)
            .map_err(|source| StartError::File {
                path: path.into(),
                source,
            })?;
        let wrong = |problem| StartError::Contents {
            path: path.into(),
            problem,
        };
        let account: ServiceAccount = serde_json::from_str(&text)
            .map_err(|_| wrong("not the key file of a service account"))?;
        let key = SigningKey::rsa(&account.private_key)
            .ok_or_else(|| wrong("the private key cannot be used"))?;
        Ok(Self {
            client: client(roots, false)?,
            clock,
            url: format!(
                "{}/v1/projects/{}/messages:send",
                config.url.trim_end_matches('/'),
                account.project_id
            ),
            account,
            key,
            access: Mutex::default(),
        })
    }

    pub(crate) async fn wake(&self, token: &str, kind: WakeKind) -> Delivery {
        let (name, ttl) = match kind {
            WakeKind::Message => ("message", MESSAGE_TTL),
            WakeKind::Call => ("call", CALL_TTL),
        };
        // Without `notification` the app itself is started and decides what to
        // show. Only high priority gets through to a sleeping phone.
        let body = json!({
            "message": {
                // Takes both registration tokens and installation IDs.
                "token": token,
                "data": { "kind": name },
                "android": {
                    "priority": "high",
                    "ttl": format!("{}s", ttl.as_secs()),
                    "collapse_key": name,
                },
            },
        })
        .to_string();

        let mut access = match self.access_token(None).await {
            Ok(access) => access,
            Err(after) => return Delivery::Unavailable { after },
        };
        for attempt in 0.. {
            let answer = match self.post(&body, &access).await {
                Ok(answer) => answer,
                Err(error) => {
                    tracing::warn!("FCM cannot be reached: {error}");
                    return Delivery::Unavailable { after: OUTAGE_WAIT };
                }
            };
            // Google may take a token back before its time.
            if answer.status == StatusCode::UNAUTHORIZED && attempt == 0 {
                access = match self.access_token(Some(&access)).await {
                    Ok(access) => access,
                    Err(after) => return Delivery::Unavailable { after },
                };
                continue;
            }
            return judge(&answer);
        }
        unreachable!("the second attempt always returns")
    }

    async fn post(&self, body: &str, access: &HeaderValue) -> Result<Answer, String> {
        let request = self
            .client
            .post(&self.url)
            .header(AUTHORIZATION, access)
            .header(CONTENT_TYPE, "application/json")
            .body(body.to_owned())
            .build()
            .map_err(|_| "the address of the service is not valid".to_owned())?;
        send(&self.client, request).await
    }

    /// The header for a request. A token that was `refused` is not used again. An
    /// error is the time to wait.
    async fn access_token(&self, refused: Option<&HeaderValue>) -> Result<HeaderValue, Duration> {
        // Held during the request, so that many pushes ask Google only once.
        let mut access = self.access.lock().await;
        let now = Instant::now();
        if let Some((token, renew_at)) = &access.token
            && *renew_at > now
            && Some(token) != refused
        {
            return Ok(token.clone());
        }
        if let Some(retry_at) = access.retry_at
            && retry_at > now
        {
            return Err(retry_at - now);
        }
        access.token = None;
        match self.fetch_token().await {
            Ok((token, valid_for)) => {
                let renew_at = Instant::now() + valid_for.saturating_sub(TOKEN_MARGIN);
                access.token = Some((token.clone(), renew_at));
                Ok(token)
            }
            Err(problem) => {
                tracing::error!("no access token from Google: {problem}");
                access.retry_at = Some(Instant::now() + TOKEN_RETRY);
                Err(OUTAGE_WAIT)
            }
        }
    }

    async fn fetch_token(&self) -> Result<(HeaderValue, Duration), String> {
        #[derive(Deserialize)]
        struct Granted {
            access_token: Zeroizing<String>,
            expires_in: u64,
        }

        let now = self.clock.now();
        let claims = json!({
            "iss": self.account.client_email,
            "scope": SCOPE,
            "aud": self.account.token_uri,
            "iat": now,
            "exp": now + ASSERTION_TTL,
        });
        let assertion = self
            .key
            .token(&self.account.private_key_id, &claims)
            .ok_or("signing failed")?;
        let request = self
            .client
            .post(&self.account.token_uri)
            .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
            // No other character of a token needs an escape.
            .body(format!(
                "grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Ajwt-bearer&assertion={assertion}"
            ))
            .build()
            .map_err(|_| "token_uri is not a valid address")?;
        let answer = send(&self.client, request).await?;
        if answer.status != StatusCode::OK {
            let body: Value = serde_json::from_slice(&answer.body).unwrap_or_default();
            let reason = body["error"].as_str().unwrap_or("no reason");
            return Err(format!("{} {reason:.64}", answer.status));
        }
        let granted: Granted =
            serde_json::from_slice(&answer.body).map_err(|_| "unexpected answer")?;
        let header = format!("Bearer {}", *granted.access_token);
        let mut header = HeaderValue::from_str(&header).map_err(|_| "unexpected answer")?;
        header.set_sensitive(true);
        Ok((header, Duration::from_secs(granted.expires_in)))
    }
}

fn judge(answer: &Answer) -> Delivery {
    if answer.status.is_success() {
        return Delivery::Accepted;
    }
    let body: Value = serde_json::from_slice(&answer.body).unwrap_or_default();
    let code = body["error"]["details"]
        .as_array()
        .into_iter()
        .flatten()
        .find_map(|detail| detail["errorCode"].as_str())
        .unwrap_or("");
    let wait = |usual| Delivery::Unavailable {
        after: answer.retry_after.unwrap_or(usual),
    };
    match (answer.status.as_u16(), code) {
        // The second one belongs to another app.
        (_, "UNREGISTERED" | "SENDER_ID_MISMATCH") => Delivery::NoSuchPhone,
        // The message has always the same form, so only the token can be wrong.
        (400, "INVALID_ARGUMENT") => {
            tracing::warn!("FCM refused a token as invalid");
            Delivery::NoSuchPhone
        }
        (429, _) => {
            tracing::warn!("FCM: too many pushes");
            wait(QUOTA_WAIT)
        }
        (status @ 500.., _) => {
            tracing::warn!("FCM is not available: {status} {code:.64}");
            wait(OUTAGE_WAIT)
        }
        (status, _) => {
            tracing::error!("FCM does not accept the gateway: {status} {code:.64}");
            wait(SETTINGS_WAIT)
        }
    }
}
