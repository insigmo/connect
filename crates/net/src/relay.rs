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

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use iroh::tls::CaTlsConfig;
use rustls::{
    CertificateError, DigitallySignedStruct, Error, SignatureScheme,
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    pki_types::{CertificateDer, ServerName, UnixTime},
};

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
    use super::*;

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
