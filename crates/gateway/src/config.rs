//! Settings from a TOML file and from the environment.

use std::{
    ffi::OsString,
    fs,
    net::{Ipv4Addr, SocketAddr},
    path::{Path, PathBuf},
};

use serde::Deserialize;
use toml::{Table, Value};

use crate::{Clock, Limits, StartError};

/// Start of the names of all environment variables that the gateway reads.
///
/// The rest is the name of the setting in capitals, with its section first:
/// `CONNECT_GATEWAY_LISTEN`, `CONNECT_GATEWAY_APNS_KEY_ID`.
pub const ENV_PREFIX: &str = "CONNECT_GATEWAY_";

/// All settings. Secrets are given only as paths of files.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// Where to accept requests, without TLS.
    #[serde(default = "loopback")]
    pub listen: SocketAddr,
    /// File with the secret key for permissions.
    pub key_file: PathBuf,
    /// Files with earlier keys, whose permissions are still in use.
    #[serde(default)]
    pub old_key_files: Vec<PathBuf>,
    /// File for the names of revoked permissions. Made when it is missing.
    pub revocations_file: PathBuf,
    /// Header in which the reverse proxy writes the address of the client. Its
    /// last entry counts, because the ones before it come from the client.
    pub client_address_header: Option<String>,
    /// File with the only certificate authorities to trust, instead of the usual
    /// ones. For tests with imitated services.
    pub ca_file: Option<PathBuf>,
    /// Access to Firebase. Without it no Android phone can be woken.
    pub fcm: Option<FcmConfig>,
    /// Access to Apple. Without it no iPhone can be woken.
    pub apns: Option<ApnsConfig>,
    /// How often a phone can be woken. Not a setting of the file.
    #[serde(skip)]
    pub limits: Limits,
    /// Not a setting of the file.
    #[serde(skip)]
    pub clock: Clock,
}

/// Access to Firebase Cloud Messaging.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FcmConfig {
    /// The JSON file with the key of a service account.
    pub service_account_file: PathBuf,
    /// Another address of the service, for tests.
    #[serde(default = "fcm_url")]
    pub url: String,
}

/// Access to the Apple Push Notification service.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApnsConfig {
    /// The `.p8` file with the signing key.
    pub key_file: PathBuf,
    /// Identifier of that key.
    pub key_id: String,
    /// Identifier of the team in the developer account.
    pub team_id: String,
    /// Bundle identifier of the app.
    pub topic: String,
    /// Which of the two services of Apple to use.
    #[serde(default)]
    pub environment: ApnsEnvironment,
    /// Another address of the service, for tests.
    pub url: Option<String>,
}

/// The two services of Apple. A device token is valid only in one of them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ApnsEnvironment {
    /// For apps from the App Store and `TestFlight`.
    #[default]
    Production,
    /// For apps started from Xcode.
    Sandbox,
}

impl ApnsConfig {
    pub(crate) fn url(&self) -> &str {
        self.url.as_deref().unwrap_or(match self.environment {
            ApnsEnvironment::Production => "https://api.push.apple.com",
            ApnsEnvironment::Sandbox => "https://api.sandbox.push.apple.com",
        })
    }
}

fn loopback() -> SocketAddr {
    (Ipv4Addr::LOCALHOST, 8080).into()
}

fn fcm_url() -> String {
    "https://fcm.googleapis.com".into()
}

impl Config {
    /// Reads the settings from `file`, if there is one, and from those variables
    /// of `environment` that start with [`ENV_PREFIX`]. A variable wins over the
    /// file.
    ///
    /// # Errors
    ///
    /// Returns [`StartError`] if the file cannot be read or a setting is missing,
    /// unknown or has a wrong value.
    pub fn load(
        file: Option<&Path>,
        environment: impl IntoIterator<Item = (OsString, OsString)>,
    ) -> Result<Self, StartError> {
        let mut settings = match file {
            Some(path) => fs::read_to_string(path)
                .map_err(|source| StartError::File {
                    path: path.into(),
                    source,
                })?
                .parse::<Table>()
                .map_err(|error| StartError::Config(error.to_string()))?,
            None => Table::new(),
        };
        for (name, value) in environment {
            let Some(name) = name.to_str().and_then(|name| name.strip_prefix(ENV_PREFIX)) else {
                continue;
            };
            set(&mut settings, &name.to_ascii_lowercase(), value)?;
        }
        let config: Self = settings
            .try_into()
            .map_err(|error: toml::de::Error| StartError::Config(error.to_string()))?;
        if config.fcm.is_none() && config.apns.is_none() {
            return Err(StartError::Config(
                "neither fcm nor apns is configured, so no phone can be woken".into(),
            ));
        }
        Ok(config)
    }
}

fn set(settings: &mut Table, name: &str, value: OsString) -> Result<(), StartError> {
    let not_text = || StartError::Config(format!("the variable for {name} is not valid Unicode"));
    let value = if name == "old_key_files" {
        // As in PATH.
        std::env::split_paths(&value)
            .filter(|path| !path.as_os_str().is_empty())
            .map(|path| path.to_str().map(Value::from).ok_or_else(not_text))
            .collect::<Result<Vec<_>, _>>()?
            .into()
    } else {
        Value::from(value.into_string().map_err(|_| not_text())?)
    };
    let section = ["fcm", "apns"].into_iter().find_map(|section| {
        let key = name.strip_prefix(section)?.strip_prefix('_')?;
        Some((section, key))
    });
    match section {
        None => settings.insert(name.into(), value),
        Some((section, key)) => settings
            .entry(section)
            .or_insert_with(|| Table::new().into())
            .as_table_mut()
            .ok_or_else(|| StartError::Config(format!("{section} is not a section")))?
            .insert(key.into(), value),
    };
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILE: &str = r#"
        key_file = "gateway.key"
        revocations_file = "revoked"
        [apns]
        key_file = "apple.p8"
        key_id = "FROMFILE00"
        team_id = "TEAM000000"
        topic = "example.connect"
    "#;

    fn load(file: &str, environment: &[(&str, &str)]) -> Result<Config, StartError> {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("gateway.toml");
        fs::write(&path, file).unwrap();
        let environment = environment
            .iter()
            .map(|(name, value)| (name.into(), value.into()));
        Config::load(Some(&path), environment)
    }

    #[test]
    fn the_environment_wins_over_the_file() {
        let old = std::env::join_paths(["a.key", "b.key"]).unwrap();
        let config = load(
            FILE,
            &[
                ("CONNECT_GATEWAY_LISTEN", "[::1]:9000"),
                ("CONNECT_GATEWAY_APNS_KEY_ID", "FROMENV000"),
                ("CONNECT_GATEWAY_OLD_KEY_FILES", old.to_str().unwrap()),
                ("PATH", "ignored"),
            ],
        )
        .unwrap();
        assert_eq!(config.listen, "[::1]:9000".parse().unwrap());
        assert_eq!(config.old_key_files, ["a.key", "b.key"].map(PathBuf::from));
        let apns = config.apns.unwrap();
        assert_eq!(apns.key_id, "FROMENV000");
        assert_eq!(apns.url(), "https://api.push.apple.com");
    }

    #[test]
    fn the_environment_alone_is_enough() {
        let environment = [
            ("KEY_FILE", "gateway.key"),
            ("REVOCATIONS_FILE", "revoked"),
            ("FCM_SERVICE_ACCOUNT_FILE", "account.json"),
        ]
        .map(|(name, value)| (format!("{ENV_PREFIX}{name}").into(), value.into()));
        let config = Config::load(None, environment).unwrap();
        assert_eq!(config.listen, "127.0.0.1:8080".parse().unwrap());
        assert_eq!(config.fcm.unwrap().url, "https://fcm.googleapis.com");
        assert!(config.apns.is_none());
    }

    #[test]
    fn misspelt_settings_are_not_ignored() {
        assert!(load(FILE, &[("CONNECT_GATEWAY_LISTEM", "127.0.0.1:1")]).is_err());
        assert!(load(&format!("listem = 1\n{FILE}"), &[]).is_err());
    }

    #[test]
    fn a_gateway_that_can_wake_nobody_does_not_start() {
        let error = load("key_file = 'a'\nrevocations_file = 'b'", &[]).unwrap_err();
        assert!(error.to_string().contains("neither"), "{error}");
    }
}
