//! Which certificates of the sign-in provider count: those that browsers accept, and what an
//! administrator pasted. At home, it often made its own.

use std::sync::Arc;

use rustls::{
    CertificateError, ClientConfig, DigitallySignedStruct, Error, RootCertStore, SignatureScheme,
    client::{
        WebPkiServerVerifier,
        danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    },
    crypto::aws_lc_rs,
    pki_types::{CertificateDer, ServerName, UnixTime, pem::PemObject},
};
use time::OffsetDateTime;
use x509_cert::{Certificate, der::Decode};

use crate::providers::public_authorities;

/// One and everyone who vouches for it.
const MOST: usize = 8;

#[derive(Clone, Default)]
pub struct Certificates(Vec<CertificateDer<'static>>);

impl Certificates {
    /// Otherwise says what is wrong, in words to show the person who pasted them.
    pub fn parse(text: &str) -> Result<Self, &'static str> {
        const EXAMPLE: &str = "Paste the whole certificate, from -----BEGIN CERTIFICATE----- to \
            -----END CERTIFICATE-----.";
        if text.contains("PRIVATE KEY") {
            return Err(
                "There is a private key in that text, which nobody else may have. Paste \
                only the certificate.",
            );
        }
        let found = CertificateDer::pem_slice_iter(text.as_bytes());
        let found: Vec<_> = found.collect::<Result<_, _>>().map_err(|_| EXAMPLE)?;
        if found.is_empty() {
            return Err(EXAMPLE);
        }
        if found.len() > MOST {
            return Err("Those are too many certificates. Paste only the provider's.");
        }
        let is_usable = |one: &CertificateDer<'static>| {
            valid(one).is_some() && RootCertStore::empty().add(one.clone()).is_ok()
        };
        if !found.iter().all(is_usable) {
            return Err("The server can't read that certificate. Copy it again.");
        }
        Ok(Self(found))
    }

    pub fn saved(certificates: Vec<Vec<u8>>) -> Self {
        Self(certificates.into_iter().map(CertificateDer::from).collect())
    }

    pub fn to_save(&self) -> Vec<Vec<u8>> {
        self.0.iter().map(|one| one.to_vec()).collect()
    }

    /// When the first of them ends.
    pub fn end(&self) -> Option<OffsetDateTime> {
        let ends = self.0.iter().filter_map(valid).map(|(_, until)| until);
        OffsetDateTime::from_unix_timestamp(ends.min()?.try_into().ok()?).ok()
    }

    /// For connections to the provider, and nothing else.
    pub fn trust(&self) -> anyhow::Result<ClientConfig> {
        let mut roots = public_authorities();
        for one in &self.0 {
            roots.add(one.clone())?;
        }
        let provider = Arc::new(aws_lc_rs::default_provider());
        let usual = WebPkiServerVerifier::builder_with_provider(roots.into(), provider.clone());
        let trusted = Trusted {
            usual: usual.build()?,
            exactly: self.0.clone(),
        };
        Ok(ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()?
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(trusted))
            .with_no_client_auth())
    }
}

/// From when until when, in seconds since 1970.
fn valid(certificate: &CertificateDer<'_>) -> Option<(u64, u64)> {
    let certificate = Certificate::from_der(certificate).ok()?;
    let valid = certificate.tbs_certificate().validity();
    let from = valid.not_before.to_unix_duration().as_secs();
    Some((from, valid.not_after.to_unix_duration().as_secs()))
}

/// Also accepts exactly what was pasted, if the usual checks don't. Many programs make a
/// certificate that vouches for itself like an authority, which those refuse from a server. Its
/// name may be wrong too: only the provider has its key, whatever it is called.
#[derive(Debug)]
struct Trusted {
    usual: Arc<WebPkiServerVerifier>,
    exactly: Vec<CertificateDer<'static>>,
}

impl ServerCertVerifier for Trusted {
    fn verify_server_cert(
        &self,
        certificate: &CertificateDer<'_>,
        others: &[CertificateDer<'_>],
        name: &ServerName<'_>,
        ocsp: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        let usual = self
            .usual
            .verify_server_cert(certificate, others, name, ocsp, now);
        if usual.is_ok() || !self.exactly.contains(certificate) {
            return usual;
        }
        let (from, until) = valid(certificate).ok_or(CertificateError::BadEncoding)?;
        if now.as_secs() < from {
            Err(CertificateError::NotValidYet.into())
        } else if now.as_secs() > until {
            Err(CertificateError::Expired.into())
        } else {
            Ok(ServerCertVerified::assertion())
        }
    }

    // These prove that the provider has the key.
    fn verify_tls12_signature(
        &self,
        message: &[u8],
        certificate: &CertificateDer<'_>,
        signed: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        self.usual
            .verify_tls12_signature(message, certificate, signed)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        certificate: &CertificateDer<'_>,
        signed: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        self.usual
            .verify_tls13_signature(message, certificate, signed)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.usual.supported_verify_schemes()
    }
}
