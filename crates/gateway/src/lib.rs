//! The push gateway of Connect: wakes a phone through FCM or APNs.
//!
//! A contact sends the [`Permission`](connect_push::Permission) that the owner of
//! the phone gave them. The gateway opens it, checks it and passes a push without
//! any content to Google or Apple. It has no accounts and keeps nothing about
//! phones or contacts. On disk it has only its keys and the random names of
//! revoked permissions.
//!
//! Neither tokens nor network addresses are written to the log.
//!
//! TLS is the work of a reverse proxy in front of it, see `docs/gateway.md`.

mod apns;
mod client;
mod config;
mod fcm;
mod gateway;
mod jwt;
mod limits;
mod revocations;
mod server;

use std::{path::PathBuf, sync::Arc, time::SystemTime};

pub use config::{ApnsConfig, ApnsEnvironment, Config, ENV_PREFIX, FcmConfig};
pub use limits::{Limits, Rate};
pub use server::Server;

/// The gateway cannot start.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum StartError {
    /// The settings are incomplete or contradict each other.
    #[error("configuration: {0}")]
    Config(String),
    /// A file cannot be read or written.
    #[error("{path}: {source}")]
    File {
        /// Which file.
        path: PathBuf,
        /// Why.
        source: std::io::Error,
    },
    /// A file does not hold what it should. Its contents are not repeated here.
    #[error("{path}: {problem}")]
    Contents {
        /// Which file.
        path: PathBuf,
        /// What is wrong.
        problem: &'static str,
    },
    /// The address to listen on is not available.
    #[error("cannot listen: {0}")]
    Listen(std::io::Error),
}

/// Where the gateway takes the time from. Tests set their own.
#[derive(Clone)]
pub struct Clock(Arc<dyn Fn() -> SystemTime + Send + Sync>);

impl Clock {
    /// A clock that calls `now` for the time.
    pub fn new(now: impl Fn() -> SystemTime + Send + Sync + 'static) -> Self {
        Self(Arc::new(now))
    }

    /// Whole seconds since the Unix epoch.
    fn now(&self) -> u64 {
        (self.0)()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_or(0, |time| time.as_secs())
    }
}

/// The clock of the system.
impl Default for Clock {
    fn default() -> Self {
        Self::new(SystemTime::now)
    }
}

impl std::fmt::Debug for Clock {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Clock(..)")
    }
}
