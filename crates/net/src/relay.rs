//! Finds out why no relay can be used.
//!
//! iroh reports only that no relay answered. But some networks answer in the
//! name of the relay: a filter, an antivirus program or a sign-in page of a
//! hotel. They cannot show the certificate of the relay, so the connection is
//! refused, as it should be. The person at the device has to know the
//! difference, because only they can do something about the filter.
//!
//! [`Watch`] stands between iroh and the usual check of certificates. It changes
//! no decision and only remembers why a certificate was refused.
//!
//! iroh does not always get as far as a certificate, for example when the names
//! of relays are resolved too slowly for it. [`knock`] then makes one connection
//! of its own, only to see who answers. It is closed before any data is sent and
//! never used for anything else.

use std::{
    io,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use iroh::{RelayUrl, tls::CaTlsConfig};
use rustls::{
    CertificateError, ClientConfig, DigitallySignedStruct, Error, SignatureScheme,
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    pki_types::{CertificateDer, ServerName, UnixTime},
};
use tokio::{net::TcpStream, time::timeout};
use tokio_rustls::TlsConnector;

/// Time for one [`knock`], from the name of the relay to its certificate.
const KNOCK_LIMIT: Duration = Duration::from_secs(5);

/// What is known about the relays of an [`Endpoint`](crate::Endpoint).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum RelayState {
    /// None is configured.
    NotConfigured,
    /// The device can be reached through a relay.
    Connected,
    /// None has answered so far.
    NoAnswer,
    /// Something answered at the address of a relay but could not prove to be
    /// that relay. Probably a filter or a sign-in page in this network.
    NotGenuine,
    /// A relay answered with a certificate that is not valid at this time. More
    /// often the clock of this device is wrong.
    WrongTime,
}

/// Reasons for refused certificates since the start.
#[derive(Debug, Default)]
pub(crate) struct Refusals {
    not_genuine: AtomicBool,
    wrong_time: AtomicBool,
}

impl Refusals {
    fn note(&self, error: &Error) {
        let Error::InvalidCertificate(reason) = error else {
            return;
        };
        let wrong_time = matches!(
            reason,
            CertificateError::Expired
                | CertificateError::ExpiredContext { .. }
                | CertificateError::NotValidYet
                | CertificateError::NotValidYetContext { .. }
        );
        let flag = if wrong_time {
            &self.wrong_time
        } else {
            &self.not_genuine
        };
        flag.store(true, Ordering::Relaxed);
    }

    /// The state of relays that are configured but not connected.
    pub fn state(&self) -> RelayState {
        if self.not_genuine.load(Ordering::Relaxed) {
            RelayState::NotGenuine
        } else if self.wrong_time.load(Ordering::Relaxed) {
            RelayState::WrongTime
        } else {
            RelayState::NoAnswer
        }
    }
}

/// The usual check against the certificate authorities that Mozilla trusts.
pub(crate) fn watched_check(refusals: &Arc<Refusals>) -> CaTlsConfig {
    let refusals = refusals.clone();
    CaTlsConfig::custom_server_cert_verifier(Arc::new(move |provider| {
        let usual = CaTlsConfig::embedded().server_cert_verifier(provider)?;
        Ok(Arc::new(Watch {
            usual,
            refusals: refusals.clone(),
        }))
    }))
}

/// Connects to a relay to have its certificate checked by `config`, and hangs up.
/// The verdict is with whoever made the check of `config`: nothing that happens
/// here says that the relay can be used.
pub(crate) async fn knock(relay: &RelayUrl, config: ClientConfig) {
    let handshake = async {
        let Some((host, port)) = relay.host_str().zip(relay.port_or_known_default()) else {
            return Ok(());
        };
        // A certificate names neither the dot of a complete name nor the brackets
        // of an address.
        let host = host.trim_matches(['[', ']']).trim_end_matches('.');
        let name = ServerName::try_from(host.to_owned()).map_err(io::Error::other)?;
        let stream = TcpStream::connect((host, port)).await?;
        TlsConnector::from(Arc::new(config))
            .connect(name, stream)
            .await
            .map(drop)
    };
    if relay.scheme() == "https" {
        // Who does not answer in time or not at all is not known.
        let _ = timeout(KNOCK_LIMIT, handshake).await;
    }
}

#[derive(Debug)]
struct Watch {
    usual: Arc<dyn ServerCertVerifier>,
    refusals: Arc<Refusals>,
}

impl ServerCertVerifier for Watch {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        self.usual
            .verify_server_cert(end_entity, intermediates, server_name, ocsp_response, now)
            .inspect_err(|error| self.refusals.note(error))
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        self.usual.verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        self.usual.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.usual.supported_verify_schemes()
    }
}

#[cfg(test)]
mod tests {
    use iroh::tls::default_provider;
    use rcgen::{CertificateParams, KeyPair, date_time_ymd};
    use rustls::{
        ServerConfig, SupportedProtocolVersion,
        pki_types::PrivatePkcs8KeyDer,
        version::{TLS12, TLS13},
    };
    use tokio::{io::AsyncReadExt, net::TcpListener, task::JoinHandle};
    use tokio_rustls::TlsAcceptor;

    use super::*;

    /// Serves one connection with a certificate for `localhost`. Returns the
    /// certificate and what the visitor sent after a complete handshake.
    async fn impostor(
        version: &'static SupportedProtocolVersion,
        end_of_life: i32,
    ) -> (
        RelayUrl,
        CertificateDer<'static>,
        JoinHandle<Option<Vec<u8>>>,
    ) {
        let key = KeyPair::generate().unwrap();
        let mut params = CertificateParams::new(vec!["localhost".into()]).unwrap();
        params.not_after = date_time_ymd(end_of_life, 1, 1);
        let certificate = params.self_signed(&key).unwrap().der().clone();
        let key = PrivatePkcs8KeyDer::from(key.serialize_der());
        let config = ServerConfig::builder_with_provider(default_provider())
            .with_protocol_versions(&[version])
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![certificate.clone()], key.into())
            .unwrap();
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let visit = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let acceptor = TlsAcceptor::from(Arc::new(config));
            let mut stream = acceptor.accept(stream).await.ok()?;
            let mut sent = Vec::new();
            // The visitor hangs up without a goodbye, which is an error here.
            let _ = stream.read_to_end(&mut sent).await;
            Some(sent)
        });
        // Complete names of relays end in a dot.
        let url = format!("https://localhost.:{port}").parse().unwrap();
        (url, certificate, visit)
    }

    /// The configuration that iroh gets, with the authorities of `usual`.
    fn watched(usual: CaTlsConfig) -> (ClientConfig, Arc<Refusals>) {
        let refusals = Arc::<Refusals>::default();
        let noted = refusals.clone();
        let check = CaTlsConfig::custom_server_cert_verifier(Arc::new(move |provider| {
            Ok(Arc::new(Watch {
                usual: usual.server_cert_verifier(provider)?,
                refusals: noted.clone(),
            }))
        }));
        (check.client_config(default_provider()).unwrap(), refusals)
    }

    #[tokio::test]
    async fn a_filter_is_recognised_with_either_version_of_tls() {
        for version in [&TLS12, &TLS13] {
            let (url, _, visit) = impostor(version, 4000).await;
            let refusals = Arc::<Refusals>::default();
            let config = watched_check(&refusals).client_config(default_provider());
            knock(&url, config.unwrap()).await;
            assert_eq!(refusals.state(), RelayState::NotGenuine, "{version:?}");
            assert_eq!(visit.await.unwrap(), None, "the handshake was completed");
        }
    }

    #[tokio::test]
    async fn an_expired_certificate_points_to_the_clock() {
        let (url, certificate, _visit) = impostor(&TLS12, 2020).await;
        let (config, refusals) = watched(CaTlsConfig::custom_roots([certificate]));
        knock(&url, config).await;
        assert_eq!(refusals.state(), RelayState::WrongTime);
    }

    #[tokio::test]
    async fn a_genuine_relay_gets_no_data_and_is_not_called_usable() {
        let (url, certificate, visit) = impostor(&TLS12, 4000).await;
        let (config, refusals) = watched(CaTlsConfig::custom_roots([certificate]));
        knock(&url, config).await;
        assert_eq!(visit.await.unwrap(), Some(Vec::new()));
        assert_eq!(refusals.state(), RelayState::NoAnswer);
    }

    #[tokio::test]
    async fn a_server_without_tls_and_one_without_encryption_say_nothing() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let refusals = Arc::<Refusals>::default();
        let config = watched_check(&refusals).client_config(default_provider());
        let config = config.unwrap();
        // Nobody is asked where there is no certificate to see.
        let plain = format!("http://127.0.0.1:{port}").parse().unwrap();
        knock(&plain, config.clone()).await;
        let accepted = timeout(Duration::from_millis(50), listener.accept()).await;
        assert!(accepted.is_err());

        let hang_up = tokio::spawn(async move { drop(listener.accept().await) });
        let url = format!("https://127.0.0.1:{port}").parse().unwrap();
        knock(&url, config).await;
        hang_up.await.unwrap();
        assert_eq!(refusals.state(), RelayState::NoAnswer);
    }

    #[test]
    fn the_reason_for_a_refusal_is_remembered() {
        let refusals = Refusals::default();
        refusals.note(&Error::DecryptError);
        assert_eq!(refusals.state(), RelayState::NoAnswer);
        refusals.note(&CertificateError::Expired.into());
        assert_eq!(refusals.state(), RelayState::WrongTime);
        refusals.note(&CertificateError::UnknownIssuer.into());
        assert_eq!(refusals.state(), RelayState::NotGenuine);
    }
}
