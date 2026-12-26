//! HTTP of the gateway.

use std::{
    convert::Infallible,
    net::{IpAddr, SocketAddr},
    sync::Arc,
    time::Duration,
};

use bytes::Bytes;
use connect_push::{MAX_REQUEST_LEN, REVOKE_PATH, WAKE_PATH};
use http_body_util::{BodyExt, Full, LengthLimitError, Limited};
use hyper::{
    HeaderMap, Method, Request, Response, StatusCode,
    body::Incoming,
    header::{ALLOW, HeaderName, RETRY_AFTER},
    server::conn::http1,
    service::service_fn,
};
use hyper_util::rt::{TokioIo, TokioTimer};
use tokio::{
    net::{TcpListener, TcpStream},
    sync::Semaphore,
    task::JoinSet,
    time::{sleep, timeout},
};

use crate::{
    Config, StartError,
    gateway::{Gateway, Verdict},
};

/// Says that the process answers. Says nothing about Google and Apple.
const HEALTH_PATH: &str = "/health";

const MAX_CONNECTIONS: usize = 1024;
/// For the head of a request and then for its body.
const READ_LIMIT: Duration = Duration::from_secs(10);
/// Longer than a push may take after the slowest request.
const CONNECTION_LIMIT: Duration = Duration::from_secs(40);
/// For the requests that are running when the gateway is told to stop.
const DRAIN_LIMIT: Duration = Duration::from_secs(15);

/// A gateway that is ready to accept requests.
pub struct Server {
    listener: TcpListener,
    state: Arc<State>,
}

struct State {
    gateway: Gateway,
    address_header: Option<HeaderName>,
}

impl Server {
    /// Reads all files named in `config` and starts to listen.
    ///
    /// # Errors
    ///
    /// Returns [`StartError`] if a file is missing or wrong, or the address is
    /// not available.
    pub async fn bind(config: &Config) -> Result<Self, StartError> {
        let address_header = config
            .client_address_header
            .as_ref()
            .map(|name| name.parse())
            .transpose()
            .map_err(|_| {
                StartError::Config("client_address_header is not the name of a header".into())
            })?;
        let gateway = Gateway::new(config)?;
        let listener = TcpListener::bind(config.listen)
            .await
            .map_err(StartError::Listen)?;
        Ok(Self {
            listener,
            state: Arc::new(State {
                gateway,
                address_header,
            }),
        })
    }

    /// The address in use.
    ///
    /// # Errors
    ///
    /// Returns an error if the operating system does not tell it.
    pub fn local_addr(&self) -> std::io::Result<SocketAddr> {
        self.listener.local_addr()
    }

    /// Answers requests until `stop` is ready. Then accepts no more and gives the
    /// running ones a short time to finish.
    pub async fn run(self, stop: impl Future<Output = ()>) {
        let places = Arc::new(Semaphore::new(MAX_CONNECTIONS));
        let mut connections = JoinSet::new();
        let mut stop = std::pin::pin!(stop);
        loop {
            let accepted = tokio::select! {
                () = &mut stop => break,
                accepted = accept(&self.listener, &places) => accepted,
            };
            let (stream, peer, place) = accepted;
            let state = self.state.clone();
            connections.spawn(async move {
                // Too slow or broken: there is nobody to tell.
                let _ = timeout(CONNECTION_LIMIT, connection(stream, peer.ip(), state)).await;
                drop(place);
            });
            while connections.try_join_next().is_some() {}
        }
        drop(self.listener);
        tracing::info!("stopping, {} requests are running", connections.len());
        if timeout(DRAIN_LIMIT, async {
            while connections.join_next().await.is_some() {}
        })
        .await
        .is_err()
        {
            tracing::warn!("{} requests were cut off", connections.len());
        }
    }
}

/// Waits for a free place and then for a client.
async fn accept(
    listener: &TcpListener,
    places: &Arc<Semaphore>,
) -> (TcpStream, SocketAddr, tokio::sync::OwnedSemaphorePermit) {
    let place = places
        .clone()
        .acquire_owned()
        .await
        .expect("the semaphore is never closed");
    loop {
        match listener.accept().await {
            Ok((stream, peer)) => return (stream, peer, place),
            Err(error) => {
                // Often there are too many open files, which passes.
                tracing::warn!("cannot accept a connection: {error}");
                sleep(Duration::from_millis(200)).await;
            }
        }
    }
}

/// One request per connection. So one time limit covers everything a slow client
/// can do.
async fn connection(stream: TcpStream, peer: IpAddr, state: Arc<State>) -> hyper::Result<()> {
    let service = service_fn(|request| {
        let state = state.clone();
        async move { Ok::<_, Infallible>(state.answer(peer, request).await) }
    });
    http1::Builder::new()
        .timer(TokioTimer::new())
        .header_read_timeout(READ_LIMIT)
        .max_buf_size(16 * 1024)
        .keep_alive(false)
        .serve_connection(TokioIo::new(stream), service)
        .await
}

type Reply = Response<Full<Bytes>>;

impl State {
    async fn answer(&self, peer: IpAddr, request: Request<Incoming>) -> Reply {
        let path = request.uri().path();
        let is_wake = path == WAKE_PATH;
        let allowed = match path {
            WAKE_PATH | REVOKE_PATH => Method::POST,
            HEALTH_PATH => Method::GET,
            _ => return status(StatusCode::NOT_FOUND),
        };
        if request.method() != allowed {
            let mut reply = status(StatusCode::METHOD_NOT_ALLOWED);
            let allowed = allowed.as_str().parse().expect("a method is a valid value");
            reply.headers_mut().insert(ALLOW, allowed);
            return reply;
        }
        if allowed == Method::GET {
            return Response::new(Full::from("ok\n"));
        }

        let from = self.client_address(peer, request.headers());
        if let Err(verdict) = self.gateway.admit(from) {
            return reply(verdict);
        }
        let body = Limited::new(request.into_body(), MAX_REQUEST_LEN).collect();
        let body = match timeout(READ_LIMIT, body).await {
            Ok(Ok(body)) => body.to_bytes(),
            Ok(Err(error)) if error.is::<LengthLimitError>() => {
                return status(StatusCode::PAYLOAD_TOO_LARGE);
            }
            Ok(Err(_)) => return status(StatusCode::BAD_REQUEST),
            Err(_) => return status(StatusCode::REQUEST_TIMEOUT),
        };
        reply(if is_wake {
            self.gateway.wake(from, &body).await
        } else {
            self.gateway.revoke(&body).await
        })
    }

    fn client_address(&self, peer: IpAddr, headers: &HeaderMap) -> IpAddr {
        self.address_header
            .as_ref()
            .and_then(|name| headers.get_all(name).iter().next_back())
            .and_then(|value| value.to_str().ok()?.rsplit(',').next()?.trim().parse().ok())
            .unwrap_or(peer)
    }
}

fn status(status: StatusCode) -> Reply {
    let mut reply = Response::new(Full::default());
    *reply.status_mut() = status;
    reply
}

/// The counterpart of [`connect_push::Reply::from_http`].
fn reply(verdict: Verdict) -> Reply {
    let (code, after) = match verdict {
        Verdict::Done => (StatusCode::NO_CONTENT, None),
        Verdict::Refused => (StatusCode::FORBIDDEN, None),
        Verdict::Malformed => (StatusCode::BAD_REQUEST, None),
        Verdict::TooMany(after) => (StatusCode::TOO_MANY_REQUESTS, Some(after)),
        Verdict::Unavailable(after) => (StatusCode::SERVICE_UNAVAILABLE, Some(after)),
    };
    let mut reply = status(code);
    if let Some(after) = after {
        // Rounded up: a request right after the wait must not be too early.
        let seconds = after.as_millis().div_ceil(1000).max(1);
        let seconds = u64::try_from(seconds).unwrap_or(u64::MAX);
        reply.headers_mut().insert(RETRY_AFTER, seconds.into());
    }
    reply
}
