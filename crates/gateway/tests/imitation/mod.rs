//! Local imitations of Google and Apple. They check what the real services are
//! documented to check, and a test can plan other answers.

use std::{
    collections::VecDeque,
    net::Ipv4Addr,
    path::Path,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
    time::Duration,
};

use aws_lc_rs::{
    encoding::AsDer,
    rsa::{KeyPair as RsaKeyPair, KeySize},
    signature::{
        ECDSA_P256_SHA256_FIXED, ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair as _,
        RSA_PKCS1_2048_8192_SHA256, UnparsedPublicKey, VerificationAlgorithm,
    },
};
use base64::{
    Engine,
    prelude::{BASE64_STANDARD, BASE64_URL_SAFE_NO_PAD},
};
use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::{HeaderMap, Request, Response, Version, body::Incoming, service::service_fn};
use hyper_util::rt::{TokioExecutor, TokioIo};
use rustls::{
    ServerConfig,
    pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer},
};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;

pub const TEAM: &str = "TEAM000000";
pub const KEY_ID: &str = "KEY0000000";
pub const TOPIC: &str = "example.connect";
pub const PROJECT: &str = "synthetic-project";

/// A request that an imitation received.
#[derive(Debug, Clone)]
pub struct Seen {
    pub version: Version,
    pub path: String,
    pub headers: HeaderMap,
    pub body: String,
}

impl Seen {
    pub fn header(&self, name: &str) -> &str {
        self.headers
            .get(name)
            .map_or("", |value| value.to_str().unwrap())
    }

    pub fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap()
    }
}

/// An answer instead of the usual one.
#[derive(Debug, Clone)]
pub struct Planned {
    pub status: u16,
    pub retry_after: Option<&'static str>,
    pub body: Value,
    pub delay: Duration,
}

pub fn answer(status: u16, body: Value) -> Planned {
    Planned {
        status,
        retry_after: None,
        body,
        delay: Duration::ZERO,
    }
}

/// An error in the form of FCM.
pub fn fcm_error(status: u16, code: &str) -> Planned {
    let details = json!([{
        "@type": "type.googleapis.com/google.firebase.fcm.v1.FcmError",
        "errorCode": code,
    }]);
    let body = json!({ "error": { "code": status, "status": code, "details": details } });
    answer(status, body)
}

/// An error in the form of APNs.
pub fn apns_error(status: u16, reason: &str) -> Planned {
    answer(status, json!({ "reason": reason }))
}

type Rules = dyn Fn(&Seen) -> Planned + Send + Sync;

/// What both imitations have in common.
pub struct Service {
    pub url: String,
    pub connections: AtomicUsize,
    /// How many of the next pushes break off without an answer.
    pub broken: AtomicUsize,
    seen: Mutex<Vec<Seen>>,
    planned: Mutex<VecDeque<Planned>>,
}

impl Service {
    /// Everything received so far, except requests for an access token.
    pub fn pushes(&self) -> Vec<Seen> {
        let mut seen = self.seen.lock().unwrap().clone();
        seen.retain(|seen| seen.path != "/token");
        seen
    }

    pub fn token_requests(&self) -> usize {
        let all = self.seen.lock().unwrap().len();
        all - self.pushes().len()
    }

    /// Sets the answer to the next push that is not planned yet.
    pub fn plan(&self, planned: Planned) {
        self.planned.lock().unwrap().push_back(planned);
    }

    async fn start(tls: &Tls, protocols: &[&[u8]], rules: Box<Rules>) -> Arc<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let service = Arc::new(Self {
            url: format!("https://{}", listener.local_addr().unwrap()),
            connections: AtomicUsize::new(0),
            broken: AtomicUsize::new(0),
            seen: Mutex::default(),
            planned: Mutex::default(),
        });
        #[expect(deprecated, reason = "as in the gateway")]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let mut config = ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![tls.certificate.clone()], tls.key.clone_key())
            .unwrap();
        config.alpn_protocols = protocols.iter().map(|&name| name.into()).collect();
        let acceptor = TlsAcceptor::from(Arc::new(config));
        let rules: Arc<Rules> = rules.into();
        let shared = service.clone();
        tokio::spawn(async move {
            loop {
                let (stream, _) = listener.accept().await.unwrap();
                shared.connections.fetch_add(1, Ordering::Relaxed);
                let (acceptor, shared, rules) = (acceptor.clone(), shared.clone(), rules.clone());
                tokio::spawn(async move {
                    let Ok(stream) = acceptor.accept(stream).await else {
                        return;
                    };
                    let http2 = stream.get_ref().1.alpn_protocol() == Some(b"h2");
                    let service = service_fn(move |request| {
                        let (shared, rules) = (shared.clone(), rules.clone());
                        async move { shared.handle(request, &*rules).await }
                    });
                    let stream = TokioIo::new(stream);
                    // Errors belong to the client.
                    if http2 {
                        let _ = hyper::server::conn::http2::Builder::new(TokioExecutor::new())
                            .serve_connection(stream, service)
                            .await;
                    } else {
                        let _ = hyper::server::conn::http1::Builder::new()
                            .serve_connection(stream, service)
                            .await;
                    }
                });
            }
        });
        service
    }

    async fn handle(
        &self,
        request: Request<Incoming>,
        rules: &Rules,
    ) -> Result<Response<Full<Bytes>>, &'static str> {
        let (head, body) = request.into_parts();
        let body = body.collect().await.map_err(|_| "no body")?.to_bytes();
        let seen = Seen {
            version: head.version,
            path: head.uri.path().into(),
            headers: head.headers,
            body: String::from_utf8(body.into()).unwrap(),
        };
        self.seen.lock().unwrap().push(seen.clone());
        let is_push = seen.path != "/token";
        let one_less = |left: usize| left.checked_sub(1);
        if is_push
            && self
                .broken
                .fetch_update(Ordering::Relaxed, Ordering::Relaxed, one_less)
                .is_ok()
        {
            return Err("the connection breaks");
        }
        let planned = is_push
            .then(|| self.planned.lock().unwrap().pop_front())
            .flatten();
        // Who breaks the rules does not get a planned answer.
        let usual = rules(&seen);
        let answer = match planned {
            Some(planned) if usual.status == 200 => planned,
            _ => usual,
        };
        tokio::time::sleep(answer.delay).await;
        let mut response = Response::builder().status(answer.status);
        if let Some(seconds) = answer.retry_after {
            response = response.header("retry-after", seconds);
        }
        let body = if answer.body.is_null() {
            String::new()
        } else {
            answer.body.to_string()
        };
        Ok(response.body(Full::from(body)).unwrap())
    }
}

/// A certificate for the imitations.
pub struct Tls {
    certificate: CertificateDer<'static>,
    key: PrivateKeyDer<'static>,
    pub pem: String,
}

impl Tls {
    pub fn new() -> Self {
        let made = rcgen::generate_simple_self_signed(["127.0.0.1".to_owned()]).unwrap();
        Self {
            certificate: made.cert.der().clone(),
            key: PrivatePkcs8KeyDer::from(made.signing_key.serialize_der()).into(),
            pem: made.cert.pem(),
        }
    }
}

fn pem(der: &[u8]) -> String {
    let body = BASE64_STANDARD.encode(der);
    format!("-----BEGIN PRIVATE KEY-----\n{body}\n-----END PRIVATE KEY-----\n")
}

/// Checks the signature and returns the header and the claims.
fn read_jwt(
    token: &str,
    algorithm: &'static dyn VerificationAlgorithm,
    public: &[u8],
) -> Option<(Value, Value)> {
    let decode = |part: &str| BASE64_URL_SAFE_NO_PAD.decode(part).ok();
    let (signed, signature) = token.rsplit_once('.')?;
    UnparsedPublicKey::new(algorithm, public)
        .verify(signed.as_bytes(), &decode(signature)?)
        .ok()?;
    let (header, claims) = signed.split_once('.')?;
    let read = |part| serde_json::from_slice(&decode(part)?).ok();
    Some((read(header)?, read(claims)?))
}

/// Imitates FCM and the OAuth service in front of it.
pub struct Google {
    pub service: Arc<Service>,
    /// Number of the oldest access token that is still accepted.
    pub oldest_token: Arc<AtomicUsize>,
    /// Whether the OAuth service refuses the account.
    pub account_blocked: Arc<Mutex<bool>>,
}

impl Google {
    /// Starts the imitation and writes the file of the service account.
    pub async fn start(tls: &Tls, now: Arc<AtomicU64>, account: &Path) -> Self {
        // It takes a moment to make one.
        static KEY: OnceLock<RsaKeyPair> = OnceLock::new();
        let key = KEY.get_or_init(|| RsaKeyPair::generate(KeySize::Rsa2048).unwrap());

        let oldest_token = Arc::new(AtomicUsize::new(1));
        let account_blocked = Arc::new(Mutex::new(false));
        let (oldest, blocked) = (oldest_token.clone(), account_blocked.clone());
        let given = AtomicUsize::new(0);
        let audience = Arc::new(OnceLock::<String>::new());
        let expected_audience = audience.clone();
        let rules = move |seen: &Seen| {
            if seen.path == "/token" {
                let refuse = |reason| answer(400, json!({ "error": reason }));
                if *blocked.lock().unwrap() {
                    return refuse("invalid_grant");
                }
                let prefix =
                    "grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Ajwt-bearer&assertion=";
                let Some((header, claims)) = seen.body.strip_prefix(prefix).and_then(|token| {
                    let public = key.public_key().as_ref();
                    read_jwt(token, &RSA_PKCS1_2048_8192_SHA256, public)
                }) else {
                    return refuse("invalid_request");
                };
                let now = now.load(Ordering::Relaxed);
                let right = header["alg"] == "RS256"
                    && claims["iss"] == "gateway@synthetic.example"
                    && claims["scope"] == "https://www.googleapis.com/auth/firebase.messaging"
                    && claims["aud"].as_str() == expected_audience.get().map(String::as_str)
                    && claims["iat"].as_u64().unwrap().abs_diff(now) < 60
                    && claims["exp"].as_u64().unwrap() - claims["iat"].as_u64().unwrap() <= 3600;
                if !right {
                    return refuse("invalid_grant");
                }
                let number = given.fetch_add(1, Ordering::Relaxed) + 1;
                let token = format!("access-{number}");
                return answer(
                    200,
                    json!({ "access_token": token, "token_type": "Bearer", "expires_in": 3599 }),
                );
            }
            assert_eq!(
                seen.path,
                format!("/v1/projects/{PROJECT}/messages:send"),
                "wrong path"
            );
            let number = seen
                .header("authorization")
                .strip_prefix("Bearer access-")
                .and_then(|number| number.parse::<usize>().ok());
            if number.is_none_or(|number| number < oldest.load(Ordering::Relaxed)) {
                let error = json!({ "code": 401, "status": "UNAUTHENTICATED" });
                return answer(401, json!({ "error": error }));
            }
            answer(200, json!({ "name": "projects/x/messages/1" }))
        };
        let service = Service::start(tls, &[b"h2", b"http/1.1"], Box::new(rules)).await;
        let token_uri = format!("{}/token", service.url);
        audience.set(token_uri.clone()).unwrap();
        let der: aws_lc_rs::encoding::Pkcs8V1Der = key.as_der().unwrap();
        let file = json!({
            "type": "service_account",
            "project_id": PROJECT,
            "private_key_id": "synthetic",
            "private_key": pem(der.as_ref()),
            "client_email": "gateway@synthetic.example",
            "token_uri": token_uri,
        });
        std::fs::write(account, file.to_string()).unwrap();
        Self {
            service,
            oldest_token,
            account_blocked,
        }
    }
}

/// Imitates APNs.
pub struct Apple {
    pub service: Arc<Service>,
}

impl Apple {
    /// Starts the imitation, whose clock is `now`, and writes the signing key.
    pub async fn start(tls: &Tls, now: Arc<AtomicU64>, key_file: &Path) -> Self {
        let key = EcdsaKeyPair::generate(&ECDSA_P256_SHA256_FIXED_SIGNING).unwrap();
        std::fs::write(key_file, pem(key.to_pkcs8v1().unwrap().as_ref())).unwrap();
        let rules = move |seen: &Seen| {
            assert_eq!(seen.version, Version::HTTP_2);
            let device = seen.path.strip_prefix("/3/device/").expect("wrong path");
            if device.is_empty() || !device.bytes().all(|digit| digit.is_ascii_hexdigit()) {
                return apns_error(400, "BadDeviceToken");
            }
            let Some((header, claims)) = seen
                .header("authorization")
                .strip_prefix("bearer ")
                .and_then(|token| {
                    read_jwt(token, &ECDSA_P256_SHA256_FIXED, key.public_key().as_ref())
                })
            else {
                return apns_error(403, "InvalidProviderToken");
            };
            if header["alg"] != "ES256" || header["kid"] != KEY_ID || claims["iss"] != TEAM {
                return apns_error(403, "InvalidProviderToken");
            }
            let now = now.load(Ordering::Relaxed);
            if claims["iat"].as_u64().unwrap().abs_diff(now) > 3600 {
                return apns_error(403, "ExpiredProviderToken");
            }
            let topic = match seen.header("apns-push-type") {
                "alert" => TOPIC.to_owned(),
                "voip" => format!("{TOPIC}.voip"),
                _ => return apns_error(400, "InvalidPushType"),
            };
            if seen.header("apns-topic") != topic {
                return apns_error(400, "DeviceTokenNotForTopic");
            }
            answer(200, Value::Null)
        };
        // Like the real one, it speaks nothing but HTTP/2.
        let service = Service::start(tls, &[b"h2"], Box::new(rules)).await;
        Self { service }
    }
}
