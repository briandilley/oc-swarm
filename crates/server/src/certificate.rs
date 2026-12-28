//! The certificate that the server makes itself, for networks where nobody gives out one that
//! browsers know. It follows from the key, the names and the date alone. So it needs no other
//! file, and is exactly the same after a restart, or people's browsers would warn them again.

use std::{
    fs,
    net::{IpAddr, Ipv4Addr},
    path::Path,
    sync::Arc,
};

use anyhow::{Context, anyhow};
use p256::{
    ecdsa::{DerSignature, SigningKey, signature::Signer},
    pkcs8::EncodePrivateKey,
};
use rcgen::{
    CertificateParams, DistinguishedName, DnType, ExtendedKeyUsagePurpose, IsCa, KeyUsagePurpose,
    PublicKeyData, SanType, SerialNumber, SignatureAlgorithm,
};
use rustls::{
    ServerConfig,
    client::verify_server_name,
    crypto::aws_lc_rs,
    pki_types::{CertificateDer, PrivatePkcs8KeyDer, ServerName, pem::PemObject},
    server::{ClientHello, ParsedCertificate, ResolvesServerCert},
    sign::CertifiedKey,
};
use sha2::{Digest, Sha256};
use swarm_protocol::fingerprint;
use time::{Duration, OffsetDateTime};

use crate::vault::from_hex;

/// Another certificate replaces it this often, always on the same days.
pub const PERIOD_DAYS: i64 = 730;
/// For computers whose clock is wrong, and while a new one takes over. Apple's systems refuse
/// certificates that work for more than 825 days in all.
pub const EARLIER_DAYS: i64 = 2;
pub const LONGER_DAYS: i64 = 30;

const HOW_TO_MAKE: &str = "Make one with: openssl rand -hex 32";

pub struct OwnCertificate {
    key: Key,
    names: Vec<ServerName<'static>>,
}

impl OwnCertificate {
    pub fn open(key: &Path, names: &[String]) -> anyhow::Result<Self> {
        let path = key.display();
        let text = fs::read_to_string(key)
            .with_context(|| format!("can't read SWARM_CERTIFICATE_KEY_FILE {path}"))?;
        let bytes = from_hex(text.trim());
        let key = bytes.and_then(|bytes| SigningKey::from_slice(&bytes).ok());
        let key = key.with_context(|| {
            format!(
                "SWARM_CERTIFICATE_KEY_FILE {path} must contain 64 hexadecimal digits. {HOW_TO_MAKE}"
            )
        })?;
        let mut all = Vec::new();
        for name in names {
            let name = name.trim().to_ascii_lowercase();
            let read = ServerName::try_from(name.clone());
            all.push(read.map_err(|_| {
                anyhow!("SWARM_CERTIFICATE_NAMES has {name:?}, which isn't a name or an address")
            })?);
        }
        Ok(Self {
            key: Key::new(key),
            names: all,
        })
    }

    /// For the addresses of previews. Its key follows from this one, so there is no other file. It
    /// changes when the server gets another address, and this one stays as it is.
    pub fn for_previews(&self) -> anyhow::Result<Self> {
        let mut secret = Sha256::new();
        secret.update(b"OpenCode Swarm previews");
        secret.update(self.key.secret.to_bytes());
        let key = SigningKey::from_slice(&secret.finalize());
        let key = key.map_err(|_| anyhow!("can't make a key for the certificate of previews"))?;
        let addresses = self.names.iter().filter_map(|name| {
            let address: Ipv4Addr = name.to_str().parse().ok()?;
            Some(ServerName::from(if address.is_loopback() {
                IpAddr::from(address)
            } else {
                address.to_ipv6_mapped().into()
            }))
        });
        Ok(Self {
            key: Key::new(key),
            names: addresses.collect(),
        })
    }

    /// What hosts and devices recognize this server by.
    pub fn fingerprint(&self) -> String {
        fingerprint::of(&self.key.subject_public_key_info())
    }

    pub fn config(&self, now: OffsetDateTime) -> anyhow::Result<ServerConfig> {
        let is_name = |name: &&ServerName| matches!(name, ServerName::DnsName(_));
        let provider = Arc::new(aws_lc_rs::default_provider());
        let mut config = ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()?
            .with_no_client_auth()
            .with_cert_resolver(Arc::new(Certificates {
                for_names: self.make(now, self.names.iter().filter(is_name))?,
                for_all: self.make(now, self.names.iter())?,
            }));
        config.alpn_protocols = vec![b"h2".into(), b"http/1.1".into()];
        Ok(config)
    }

    fn make<'a>(
        &self,
        now: OffsetDateTime,
        names: impl Iterator<Item = &'a ServerName<'static>>,
    ) -> anyhow::Result<Arc<CertifiedKey>> {
        let (from, until) = valid(now);
        let mut names: Vec<_> = names.map(ServerName::to_str).collect();
        names.sort();
        names.dedup();
        // Firefox refuses two different certificates with one number and lets nobody go on.
        let about = format!("{},{},{}", self.fingerprint(), from.date(), names.join(","));
        let mut number = Sha256::digest(about)[..16].to_vec();
        number[0] = number[0] & 0x7f | 0x40;

        let mut params = CertificateParams::default();
        params.not_before = from;
        params.not_after = until;
        params.serial_number = Some(SerialNumber::from(number));
        params.distinguished_name = DistinguishedName::new();
        let title = format!("OpenCode Swarm {}", &self.fingerprint()[..8]);
        params.distinguished_name.push(DnType::CommonName, title);
        for name in &names {
            params.subject_alt_names.push(match name.parse::<IpAddr>() {
                Ok(address) => SanType::IpAddress(address),
                Err(_) => SanType::DnsName(name.as_ref().try_into()?),
            });
        }
        // Trusting it must not let its key vouch for other sites.
        params.is_ca = IsCa::ExplicitNoCa;
        params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
        let made = params.self_signed(&self.key)?;

        let key = self.key.secret.to_pkcs8_der();
        let key = key.map_err(|_| anyhow!("can't use the certificate's key"))?;
        let key = PrivatePkcs8KeyDer::from(key.as_bytes().to_vec());
        let key = aws_lc_rs::sign::any_ecdsa_type(&key.into())?;
        Ok(Arc::new(CertifiedKey::new(vec![made.into()], key)))
    }
}

/// Whether browsers accept a certificate from someone else for this name.
pub fn is_for(certificate: &Path, name: &str) -> anyhow::Result<bool> {
    let first = CertificateDer::from_pem_file(certificate);
    let first = first.map_err(|error| anyhow!("can't read {}: {error}", certificate.display()))?;
    let first = ParsedCertificate::try_from(&first)?;
    Ok(verify_server_name(&first, &ServerName::try_from(name)?).is_ok())
}

/// From when until when the certificate of this time works.
fn valid(now: OffsetDateTime) -> (OffsetDateTime, OffsetDateTime) {
    let day = now.unix_timestamp().div_euclid(24 * 60 * 60);
    let first = day - day.rem_euclid(PERIOD_DAYS);
    let at = |day: i64| OffsetDateTime::UNIX_EPOCH + Duration::days(day);
    let last = first + PERIOD_DAYS + LONGER_DAYS;
    (at(first - EARLIER_DAYS), at(last))
}

/// Clients only say which name they look for, not which address. The certificate for names
/// leaves the addresses out, so it stays the same when the network gives the computer another
/// one, and browsers that trust it don't warn again.
#[derive(Debug)]
struct Certificates {
    for_names: Arc<CertifiedKey>,
    for_all: Arc<CertifiedKey>,
}

impl ResolvesServerCert for Certificates {
    fn resolve(&self, hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        let name = hello.server_name();
        Some(name.map_or(&self.for_all, |_| &self.for_names).clone())
    }
}

/// What signs certificates, or belongs to one.
pub struct Key {
    pub secret: SigningKey,
    pub public: Vec<u8>,
}

impl Key {
    fn new(secret: SigningKey) -> Self {
        let public = secret.verifying_key().to_sec1_point(false);
        Self {
            public: public.as_bytes().to_vec(),
            secret,
        }
    }

    pub fn random() -> anyhow::Result<Self> {
        let mut bytes = [0; 32];
        loop {
            getrandom::fill(&mut bytes)
                .map_err(|_| anyhow!("the system can't supply random numbers"))?;
            // Nearly every number is a key.
            if let Some(key) = Self::from_bytes(&bytes) {
                return Ok(key);
            }
        }
    }

    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        SigningKey::from_slice(bytes).ok().map(Self::new)
    }
}

impl PublicKeyData for Key {
    fn der_bytes(&self) -> &[u8] {
        &self.public
    }

    fn algorithm(&self) -> &'static SignatureAlgorithm {
        &rcgen::PKCS_ECDSA_P256_SHA256
    }
}

/// Signs the same thing in the same way each time, as in RFC 6979. Most libraries use chance.
impl rcgen::SigningKey for Key {
    fn sign(&self, message: &[u8]) -> Result<Vec<u8>, rcgen::Error> {
        let signature: DerSignature = self.secret.sign(message);
        Ok(signature.as_bytes().to_vec())
    }
}

#[cfg(test)]
mod tests {
    use time::macros::datetime;

    use super::*;

    #[test]
    fn a_new_certificate_takes_over_before_the_old_one_ends() {
        let own = OwnCertificate {
            key: Key::new(SigningKey::from_slice(&[7; 32]).unwrap()),
            names: vec!["localhost".try_into().unwrap()],
        };
        let at = |now| own.make(now, own.names.iter()).unwrap().cert.clone();
        // 730 days, twice.
        let last = datetime!(2027-12-17 23:59 UTC);
        let next = datetime!(2027-12-18 00:00 UTC);
        assert_eq!(at(datetime!(2025-12-18 00:00 UTC)), at(last));
        assert_ne!(at(last), at(next));
        for now in [last, next] {
            let (from, until) = valid(now);
            assert!(now - from >= Duration::days(2) && until - now >= Duration::days(30));
            assert!(until - from <= Duration::days(825));
        }
    }
}
