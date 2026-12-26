//! Requests to the services of Google and Apple.

use std::{error::Error, fs, path::Path, sync::Arc, time::Duration};

use reqwest::{Client, Request, StatusCode, header::RETRY_AFTER, redirect::Policy};
use rustls::{
    ClientConfig, RootCertStore,
    pki_types::{CertificateDer, pem::PemObject},
};

use crate::StartError;

/// Longest wait that is passed on from a service.
const MAX_RETRY_AFTER: Duration = Duration::from_hours(1);

/// Their answers are much shorter. The rest is not read.
const MAX_ANSWER_LEN: usize = 16 * 1024;

/// What became of a push.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Delivery {
    /// The service took it.
    Accepted,
    /// The service knows no such phone, or not for this app.
    NoSuchPhone,
    /// Not now, and it is not the fault of the phone.
    Unavailable {
        /// The least time to wait.
        after: Duration,
    },
}

/// The certificate authorities to trust: those in `file` or those of Mozilla.
pub(crate) fn roots(file: Option<&Path>) -> Result<RootCertStore, StartError> {
    let Some(path) = file else {
        return Ok(webpki_roots::TLS_SERVER_ROOTS.iter().cloned().collect());
    };
    let pem = fs::read(path).map_err(|source| StartError::File {
        path: path.into(),
        source,
    })?;
    let mut roots = RootCertStore::empty();
    for certificate in CertificateDer::pem_slice_iter(&pem) {
        let added = certificate.is_ok_and(|certificate| roots.add(certificate).is_ok());
        if !added {
            break;
        }
    }
    if roots.is_empty() {
        return Err(StartError::Contents {
            path: path.into(),
            problem: "no usable certificate",
        });
    }
    Ok(roots)
}

/// A client that keeps its connections. Apple accepts nothing but HTTP/2.
pub(crate) fn client(roots: RootCertStore, only_http2: bool) -> Result<Client, StartError> {
    #[expect(deprecated, reason = "post-quantum exchange is for longer secrets")]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut tls = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|error| StartError::Config(error.to_string()))?
        .with_root_certificates(roots)
        .with_no_client_auth();
    tls.alpn_protocols.push(b"h2".to_vec());
    let mut builder = Client::builder()
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(8))
        .redirect(Policy::none())
        // Finds out that a silent connection is dead before a call needs it.
        .http2_keep_alive_interval(Duration::from_mins(1))
        .http2_keep_alive_timeout(Duration::from_secs(10))
        .http2_keep_alive_while_idle(true)
        .pool_idle_timeout(None);
    if only_http2 {
        builder = builder.http2_prior_knowledge();
    } else {
        tls.alpn_protocols.push(b"http/1.1".to_vec());
    }
    builder
        .tls_backend_preconfigured(tls)
        .build()
        .map_err(|error| StartError::Config(describe(error)))
}

/// The answer of a service.
pub(crate) struct Answer {
    pub(crate) status: StatusCode,
    pub(crate) retry_after: Option<Duration>,
    pub(crate) body: Vec<u8>,
}

/// Sends a request, a second time if the connection broke: a kept connection may
/// have been closed by the other side just now. Sending a push twice does no harm,
/// because the phone shows only the last one of a kind.
///
/// An error is a description without the address of the request, which contains
/// the token of the phone.
pub(crate) async fn send(client: &Client, request: Request) -> Result<Answer, String> {
    let again = request.try_clone();
    match (send_once(client, request).await, again) {
        (Err(error), Some(again)) if !error.is_timeout() => send_once(client, again).await,
        (result, _) => result,
    }
    .map_err(describe)
}

async fn send_once(client: &Client, request: Request) -> Result<Answer, reqwest::Error> {
    let mut response = client.execute(request).await?;
    let retry_after = response
        .headers()
        .get(RETRY_AFTER)
        .and_then(|value| value.to_str().ok()?.parse().ok())
        .map(|seconds| Duration::from_secs(seconds).min(MAX_RETRY_AFTER));
    let mut body = Vec::new();
    while body.len() < MAX_ANSWER_LEN
        && let Some(part) = response.chunk().await?
    {
        body.extend_from_slice(&part);
    }
    Ok(Answer {
        status: response.status(),
        retry_after,
        body,
    })
}

fn describe(error: reqwest::Error) -> String {
    let error = error.without_url();
    let mut text = error.to_string();
    let mut source = error.source();
    while let Some(error) = source {
        text = format!("{text}: {error}");
        source = error.source();
    }
    text
}
