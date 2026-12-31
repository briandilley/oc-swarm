//! The port that phones use if the swarm has no domain, and the certificate there.
//!
//! OpenCode Mobile can't accept a certificate that nobody vouches for. So the server makes an
//! authority that people install on their phone once. It only vouches for the addresses of this
//! server, and its key is thrown away as soon as it has signed what is needed for ten years.
//!
//! It has a port of its own, because a phone that opens an address doesn't say who it is. What
//! browsers, hosts and devices get at the usual port stays as it is.

use std::{
    collections::{HashMap, HashSet},
    io,
    net::{IpAddr, Ipv4Addr},
    pin::Pin,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use anyhow::{Context, anyhow};
use axum::{Extension, Router};
use axum_server::accept::Accept;
use p256::pkcs8::EncodePrivateKey;
use rcgen::{
    BasicConstraints, CertificateParams, CidrSubnet, DistinguishedName, DnType,
    ExtendedKeyUsagePurpose, GeneralSubtree, IsCa, Issuer, KeyIdMethod, KeyUsagePurpose,
    NameConstraints, PublicKeyData, SanType, SerialNumber,
};
use rustls::{
    ServerConfig,
    crypto::aws_lc_rs,
    pki_types::PrivatePkcs8KeyDer,
    server::{ClientHello, ResolvesServerCert},
    sign::CertifiedKey,
};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use swarm_protocol::fingerprint;
use time::{Duration as Days, OffsetDateTime};
use tokio::{
    net::TcpStream,
    sync::SetOnce,
    time::{Instant, sleep, timeout},
};
use tokio_rustls::{TlsAcceptor, server::TlsStream};
use tokio_util::either::Either;
use url::Url;

use crate::{
    certificate::{EARLIER_DAYS, Key, LONGER_DAYS, PERIOD_DAYS},
    listen::{HANDSHAKE, PATIENCE},
    vault::Vault,
};

/// How many certificates follow each other. Phones refuse one that works for more than 825 days, and
/// people shouldn't have to install anything again only because time passed.
const PERIODS: usize = 5;
/// What the vault knows the key by.
const KEY: &str = "certificate for phones";
const TRY_AGAIN_AFTER: Duration = Duration::from_secs(1);
/// How long a page that needs the certificate waits for it after a start.
const READY_WITHIN: Duration = Duration::from_secs(5);
/// Of how many addresses to remember whether a phone there got through.
const MOST_ADDRESSES: usize = 1000;

#[derive(Clone)]
pub struct OwnPort(Arc<Inner>);

struct Inner {
    port: u16,
    /// Where phones can find the server, the usual one first. The certificate is for all of them.
    names: Vec<String>,
    /// Those of them that a phone gets with its code.
    offered: Vec<String>,
    /// Missing until the database is there.
    made: SetOnce<Made>,
    arrivals: Mutex<Arrivals>,
}

/// Phones that don't trust the certificate break off while they connect. So do those that do trust it,
/// for example when they change networks, and nothing tells the two apart. So this only says something
/// about addresses where nobody ever got through.
#[derive(Default)]
struct Arrivals {
    through: HashSet<IpAddr>,
    broken: HashMap<IpAddr, Instant>,
}

/// What people install, for the page that explains it.
#[derive(Clone)]
pub struct Authority {
    pub certificate: Vec<u8>,
    /// What the phone calls it.
    pub name: String,
    pub made_at: OffsetDateTime,
}

struct Made {
    authority: Authority,
    /// What phones get, as long as it vouches for that. It may be from when the server had others.
    names: Vec<String>,
    certificates: Vec<Arc<CertifiedKey>>,
}

/// As in the database, but with a readable key.
struct Parts {
    authority: Vec<u8>,
    certificates: Vec<Vec<u8>>,
    key: Vec<u8>,
    names: Vec<String>,
    made_at: OffsetDateTime,
}

impl OwnPort {
    /// `names` are all that this server has, and `url` is the one that people usually open. Of the names
    /// that are addresses, phones only get that one and `addresses`, or all if there are none.
    pub fn new(
        port: u16,
        names: &[String],
        addresses: &[String],
        url: &Url,
    ) -> anyhow::Result<Self> {
        let usual = url.host_str().unwrap_or_default();
        let names = for_phones(names, usual);
        if names.is_empty() {
            return Err(anyhow!(
                "SWARM_PHONES_PORT needs an address of this server in SWARM_CERTIFICATE_NAMES"
            ));
        }
        let addresses = addresses.iter().map(|one| one.trim());
        // An empty setting has one empty name.
        let addresses: Vec<_> = addresses.filter(|one| !one.is_empty()).collect();
        let offers = |name: &&String| {
            addresses.is_empty()
                || name.as_str() == usual
                || !is_address(name)
                || addresses.contains(&name.as_str())
        };
        let offered = names.iter().filter(offers).cloned().collect();
        Ok(Self(Arc::new(Inner {
            port,
            names,
            offered,
            made: SetOnce::new(),
            arrivals: Mutex::default(),
        })))
    }

    /// Tries until it has a certificate. Until then, phones can't connect.
    pub async fn prepare(self, pool: PgPool, vault: Arc<Vault>) {
        loop {
            match self.load(&pool, &vault).await {
                Ok(made) => {
                    _ = self.0.made.set(made);
                    return;
                }
                Err(error) => tracing::warn!(
                    error = format!("{error:#}"),
                    "can't prepare the certificate for phones, trying again"
                ),
            }
            sleep(TRY_AGAIN_AFTER).await;
        }
    }

    async fn load(&self, pool: &PgPool, vault: &Vault) -> anyhow::Result<Made> {
        let now = OffsetDateTime::now_utc();
        let mut change = pool.begin().await?;
        sqlx::query("SELECT 1 FROM installation FOR UPDATE")
            .execute(&mut *change)
            .await?;
        type Row = (Vec<u8>, Vec<Vec<u8>>, Vec<u8>, Vec<String>, OffsetDateTime);
        let saved: Option<Row> = sqlx::query_as(
            "SELECT authority, certificates, key, names, made_at FROM phone_certificate",
        )
        .fetch_optional(&mut *change)
        .await?;
        let saved = saved.and_then(|(authority, certificates, key, names, made_at)| {
            Some(Parts {
                authority,
                certificates,
                key: vault.decrypt_bytes(&key, KEY).ok()?,
                names,
                made_at,
            })
        });
        // Another address besides the usual one isn't worth it, because everyone would have to install
        // the new one.
        let usual = &self.0.names[0];
        let saved = saved.filter(|one| one.names.contains(usual) && one.works(now));
        let parts = match saved {
            Some(saved) => saved,
            None => {
                let new = Parts::make(&self.0.names, now)?;
                sqlx::query("DELETE FROM phone_certificate")
                    .execute(&mut *change)
                    .await?;
                sqlx::query(
                    "INSERT INTO phone_certificate (authority, certificates, key, names, made_at)
                     VALUES ($1, $2, $3, $4, $5)",
                )
                .bind(&new.authority)
                .bind(&new.certificates)
                .bind(vault.encrypt_bytes(&new.key, KEY)?)
                .bind(&new.names)
                .bind(new.made_at)
                .execute(&mut *change)
                .await?;
                tracing::info!(names = ?new.names, "made a certificate for phones, which people install");
                new
            }
        };
        change.commit().await?;
        parts.ready(&self.0.offered)
    }

    /// What people install. Nothing while the server still starts.
    pub fn authority(&self) -> Option<&Authority> {
        Some(&self.0.made.get()?.authority)
    }

    /// The same, but waits a moment for a server that just started.
    pub async fn ready(&self) -> Option<&Authority> {
        let made = timeout(READY_WITHIN, self.0.made.wait()).await.ok()?;
        Some(&made.authority)
    }

    /// Where the app finds the server, the usual address first.
    pub fn urls(&self) -> Option<Vec<String>> {
        let names = self.0.made.get()?.names.iter();
        let port = self.0.port;
        Some(names.map(|name| format!("https://{name}:{port}")).collect())
    }

    /// The same for phones without encryption. Only addresses of private networks, and no names, because
    /// those can lead anywhere.
    pub fn unencrypted_urls(&self) -> Vec<String> {
        let names = self.0.offered.iter();
        let private =
            names.filter(|name| name.parse().is_ok_and(|one| is_private(IpAddr::V4(one))));
        let port = self.0.port;
        private
            .map(|name| format!("http://{name}:{port}"))
            .collect()
    }

    /// Where a phone gets the certificate. Without encryption, because it doesn't trust any yet.
    pub fn page(&self) -> String {
        format!("http://{}:{}/", self.0.names[0], self.0.port)
    }

    /// Whether a phone broke off since then, at an address where none ever got through.
    pub fn was_refused(&self, since: Instant) -> bool {
        let arrivals = self.arrivals();
        arrivals.broken.values().any(|at| *at >= since)
    }

    fn arrivals(&self) -> MutexGuard<'_, Arrivals> {
        let arrivals = self.0.arrivals.lock();
        arrivals.unwrap_or_else(PoisonError::into_inner)
    }

    fn note(&self, from: IpAddr, got_through: bool) {
        let mut arrivals = self.arrivals();
        let Arrivals { through, broken } = &mut *arrivals;
        // Someone in the network could fill them up. Then the page says nothing for a while.
        if through.len() + broken.len() >= MOST_ADDRESSES {
            broken.clear();
            through.clear();
        }
        if got_through {
            broken.remove(&from);
            through.insert(from);
        } else if !through.contains(&from) {
            broken.insert(from, Instant::now());
        }
    }

    /// Takes HTTPS for phones, and plain HTTP only for `plain`.
    pub fn listener(&self, plain: Router) -> anyhow::Result<Listener> {
        let provider = Arc::new(aws_lc_rs::default_provider());
        let mut config = ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()?
            .with_no_client_auth()
            .with_cert_resolver(Arc::new(Current(self.clone())));
        config.alpn_protocols = vec![b"h2".into(), b"http/1.1".into()];
        Ok(Listener {
            port: self.clone(),
            tls: TlsAcceptor::from(Arc::new(config)),
            plain,
        })
    }
}

/// Whether an address is only one in someone's own network or VPN. `is_private` in `deploy/start` has the
/// same.
pub fn is_private(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(one) => {
            let [first, second, ..] = one.octets();
            one.is_private() || one.is_loopback() || (first == 100 && second & 0xc0 == 64)
        }
        IpAddr::V6(one) => one.is_loopback() || one.is_unique_local(),
    }
}

/// On each request that came without encryption, with the address that it came from.
#[derive(Clone, Copy)]
pub struct Unencrypted(pub IpAddr);

/// The names that a phone can use, the usual one first. Not `localhost` and not names without a dot,
/// which mean something else on a phone.
fn for_phones(names: &[String], usual: &str) -> Vec<String> {
    let mut all: Vec<String> = Vec::new();
    for name in names {
        let name = name.trim().to_ascii_lowercase();
        if name.contains('.') && !all.contains(&name) {
            all.push(name);
        }
    }
    let only_here = |name: &String| name.parse().is_ok_and(|one: Ipv4Addr| one.is_loopback());
    // Only tests have no other.
    if all.iter().any(|name| is_address(name) && !only_here(name)) {
        all.retain(|name| !only_here(name));
    }
    // Addresses work on every phone. Names such as `home-server.local` don't on all of them.
    all.sort_by_key(|name| (name != usual, !is_address(name)));
    all
}

fn is_address(name: &str) -> bool {
    name.parse::<Ipv4Addr>().is_ok()
}

impl Parts {
    fn make(names: &[String], now: OffsetDateTime) -> anyhow::Result<Self> {
        let (authority_key, key) = (Key::random()?, Key::random()?);
        let day = now.replace_time(time::Time::MIDNIGHT);
        let at = |days: i64| day + Days::days(days);
        let last = PERIODS as i64 * PERIOD_DAYS + LONGER_DAYS;

        let mut authority = CertificateParams::default();
        authority.not_before = at(-EARLIER_DAYS);
        authority.not_after = at(last);
        authority.serial_number = Some(number()?);
        authority.key_identifier_method = id_of(&authority_key);
        // The phone lists it under this name, next to those of other servers.
        let mark = fingerprint::of(&authority_key.subject_public_key_info());
        authority.distinguished_name = named(&format!("{NAME} {}", &mark[..8]));
        authority.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
        authority.key_usages = vec![KeyUsagePurpose::KeyCertSign];
        let mut only: Vec<GeneralSubtree> = names
            .iter()
            .map(|name| match name.parse::<Ipv4Addr>() {
                Ok(one) => GeneralSubtree::IpAddress(CidrSubnet::from_v4_prefix(one.octets(), 32)),
                Err(_) => GeneralSubtree::DnsName(name.clone()),
            })
            .collect();
        // A limit only counts for its own kind of name. Nothing has these, so the other kind is limited
        // too if the server has none of it.
        if !only
            .iter()
            .any(|one| matches!(one, GeneralSubtree::DnsName(_)))
        {
            only.push(GeneralSubtree::DnsName("invalid".into()));
        }
        if !only
            .iter()
            .any(|one| matches!(one, GeneralSubtree::IpAddress(_)))
        {
            only.push(GeneralSubtree::IpAddress(CidrSubnet::from_v4_prefix(
                [0; 4], 32,
            )));
        }
        authority.name_constraints = Some(NameConstraints {
            permitted_subtrees: only,
            excluded_subtrees: Vec::new(),
        });
        let made = authority.self_signed(&authority_key)?;
        let issuer = Issuer::new(authority, authority_key);

        let mut certificates = Vec::new();
        for n in 0..PERIODS as i64 {
            let mut one = CertificateParams::default();
            one.not_before = at(n * PERIOD_DAYS - EARLIER_DAYS);
            one.not_after = at((n + 1) * PERIOD_DAYS + LONGER_DAYS);
            one.serial_number = Some(number()?);
            one.distinguished_name = named("OpenCode Swarm");
            for name in names {
                one.subject_alt_names.push(match name.parse::<IpAddr>() {
                    Ok(address) => SanType::IpAddress(address),
                    Err(_) => SanType::DnsName(name.as_str().try_into()?),
                });
            }
            one.is_ca = IsCa::ExplicitNoCa;
            one.key_usages = vec![KeyUsagePurpose::DigitalSignature];
            one.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
            one.use_authority_key_identifier_extension = true;
            one.key_identifier_method = id_of(&key);
            certificates.push(one.signed_by(&key, &issuer)?.der().to_vec());
        }
        // The authority's key ends here, with `issuer`.
        Ok(Self {
            authority: made.der().to_vec(),
            certificates,
            key: key.secret.to_bytes().to_vec(),
            names: names.to_vec(),
            made_at: now,
        })
    }

    /// Not if this computer's clock was wrong when it was made, or if the last one ends.
    fn works(&self, now: OffsetDateTime) -> bool {
        let days = (now - self.made_at).whole_days();
        (-EARLIER_DAYS..self.certificates.len() as i64 * PERIOD_DAYS).contains(&days)
    }

    /// Of `offered`, phones only get what this certificate is for.
    fn ready(self, offered: &[String]) -> anyhow::Result<Made> {
        let key = Key::from_bytes(&self.key).context("the certificate for phones has no key")?;
        let key = key.secret.to_pkcs8_der();
        let key = key.map_err(|_| anyhow!("can't use the key of the certificate for phones"))?;
        let key = PrivatePkcs8KeyDer::from(key.as_bytes().to_vec());
        let key = aws_lc_rs::sign::any_ecdsa_type(&key.into())?;
        let certificates = self.certificates.into_iter();
        let certificates =
            certificates.map(|one| Arc::new(CertifiedKey::new(vec![one.into()], key.clone())));
        let names = offered.iter().filter(|name| self.names.contains(name));
        Ok(Made {
            certificates: certificates.collect(),
            names: names.cloned().collect(),
            authority: Authority {
                name: name_of(&self.authority).context("the authority for phones has no name")?,
                certificate: self.authority,
                made_at: self.made_at,
            },
        })
    }
}

/// What phones call it, followed by a mark.
const NAME: &str = "OpenCode Swarm for phones";

fn name_of(authority: &[u8]) -> Option<String> {
    let start = authority
        .windows(NAME.len())
        .position(|part| part == NAME.as_bytes())?;
    let name = authority.get(start..start + NAME.len() + 1 + 8)?;
    String::from_utf8(name.to_vec()).ok()
}

fn named(name: &str) -> DistinguishedName {
    let mut all = DistinguishedName::new();
    all.push(DnType::CommonName, name);
    all
}

fn id_of(key: &Key) -> KeyIdMethod {
    KeyIdMethod::PreSpecified(Sha256::digest(&key.public)[..20].to_vec())
}

fn number() -> anyhow::Result<SerialNumber> {
    let mut number = [0; 16];
    getrandom::fill(&mut number).map_err(|_| anyhow!("the system has no random numbers"))?;
    number[0] = number[0] & 0x7f | 0x40;
    Ok(SerialNumber::from(number.to_vec()))
}

/// The certificate of this time. All were signed at once, so the next one needs nothing but the date.
struct Current(OwnPort);

impl std::fmt::Debug for Current {
    fn fmt(&self, to: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        to.write_str("the certificate for phones")
    }
}

impl ResolvesServerCert for Current {
    fn resolve(&self, _: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        let made = self.0.0.made.get()?;
        let days = (OffsetDateTime::now_utc() - made.authority.made_at).whole_days();
        let n = usize::try_from(days / PERIOD_DAYS).unwrap_or(0);
        made.certificates.get(n).cloned()
    }
}

#[derive(Clone)]
pub struct Listener {
    port: OwnPort,
    tls: TlsAcceptor,
    plain: Router,
}

type Accepted = io::Result<(Either<TlsStream<TcpStream>, TcpStream>, Router)>;

impl Accept<TcpStream, Router> for Listener {
    type Stream = Either<TlsStream<TcpStream>, TcpStream>;
    type Service = Router;
    type Future = Pin<Box<dyn Future<Output = Accepted> + Send>>;

    fn accept(&self, stream: TcpStream, phones: Router) -> Self::Future {
        let this = self.clone();
        Box::pin(async move {
            stream.set_nodelay(true)?;
            let from = stream.peer_addr()?.ip().to_canonical();
            let mut first = [0];
            timeout(PATIENCE, stream.peek(&mut first)).await??;
            if first[0] != HANDSHAKE {
                let plain = this.plain.layer(Extension(Unencrypted(from)));
                return Ok((Either::Right(stream), plain));
            }
            let accepted = timeout(PATIENCE, this.tls.accept(stream)).await?;
            if this.port.0.made.get().is_some() {
                this.port.note(from, accepted.is_ok());
            }
            Ok((Either::Left(accepted?), phones))
        })
    }
}

#[cfg(test)]
mod tests {
    use time::macros::datetime;

    use super::*;

    fn port(names: &[&str]) -> OwnPort {
        let names: Vec<_> = names.iter().map(|name| name.to_string()).collect();
        let url = Url::parse("https://192.168.1.20:8080").unwrap();
        OwnPort::new(28088, &names, &[], &url).unwrap()
    }

    /// Like one that `deploy/start` tells what phones get.
    fn port_offering(names: &[&str], addresses: &[&str]) -> OwnPort {
        let all = |some: &[&str]| -> Vec<_> { some.iter().map(|one| one.to_string()).collect() };
        let url = Url::parse("https://192.168.1.20:8080").unwrap();
        OwnPort::new(28088, &all(names), &all(addresses), &url).unwrap()
    }

    #[test]
    fn a_code_only_has_the_addresses_that_phones_should_try() {
        let network = [
            "192.168.1.20",
            "192.168.1.21",
            "10.0.0.5",
            "home-server.local",
        ];
        let port = port_offering(&network, &["192.168.1.20", "10.0.0.5"]);
        assert_eq!(port.0.names.len(), 4, "the certificate is for all");
        let expected = ["192.168.1.20", "10.0.0.5", "home-server.local"];
        assert_eq!(port.0.offered, expected);
        assert_eq!(
            port.unencrypted_urls(),
            ["http://192.168.1.20:28088", "http://10.0.0.5:28088"]
        );
        // Someone chose one. The usual one is always there.
        let port = port_offering(&network, &["192.168.1.20"]);
        assert_eq!(port.0.offered, ["192.168.1.20", "home-server.local"]);
        let port = port_offering(&network, &["172.20.0.1"]);
        assert_eq!(port.0.offered, ["192.168.1.20", "home-server.local"]);
        // Someone chose a name, so `start` lists the usual ones. One without a dot leads phones nowhere.
        for (chosen, first) in [
            ("tower.example", "tower.example"),
            ("tower", "192.168.1.20"),
        ] {
            let names = [&[chosen][..], &network].concat();
            let names: Vec<_> = names.into_iter().map(str::to_owned).collect();
            let url = Url::parse(&format!("https://{chosen}:8080")).unwrap();
            let addresses = ["192.168.1.20".to_owned(), "10.0.0.5".to_owned()];
            let port = OwnPort::new(28088, &names, &addresses, &url).unwrap();
            assert_eq!(port.0.offered[0], first);
            assert_eq!(port.unencrypted_urls().len(), 2, "{chosen}");
        }
        // An older `start` says nothing about it.
        assert_eq!(port_offering(&network, &[""]).0.offered.len(), 4);
    }

    /// Earlier ones also had the addresses of sandboxes. Nobody has to install another one for that.
    #[test]
    fn a_certificate_from_before_brings_no_old_address_back() {
        let old = ["192.168.1.20", "172.20.0.1", "home-server.local"].map(str::to_owned);
        let parts = Parts::make(&old, OffsetDateTime::now_utc()).unwrap();
        let installed = parts.authority.clone();
        let port = port(&["192.168.1.20", "10.0.0.5", "home-server.local"]);
        assert!(parts.names.contains(&port.0.names[0]), "it still counts");
        let made = parts.ready(&port.0.offered).unwrap();
        assert_eq!(made.names, ["192.168.1.20", "home-server.local"]);
        assert_eq!(made.authority.certificate, installed);
    }

    #[test]
    fn phones_get_the_addresses_that_mean_this_server_to_them() {
        let all = ["localhost", "home-server", "home-server.local", "127.0.0.1"];
        let network = ["100.101.102.103", "192.168.1.20"];
        let here = port(&[&all[..], &network].concat());
        let expected = ["192.168.1.20", "100.101.102.103", "home-server.local"];
        assert_eq!(here.0.names, expected);
        assert_eq!(here.page(), "http://192.168.1.20:28088/");
        assert_eq!(port(&all).0.names, ["127.0.0.1", "home-server.local"]);
        let url = Url::parse("https://192.168.1.20").unwrap();
        assert!(OwnPort::new(1, &["localhost".into()], &[], &url).is_err());
    }

    #[test]
    fn only_private_networks_go_without_encryption() {
        for private in [
            "10.0.0.1",
            "172.31.255.1",
            "192.168.1.2",
            "100.64.0.1",
            "fd00::1",
        ] {
            assert!(is_private(private.parse().unwrap()), "{private}");
        }
        for public in [
            "203.0.113.7",
            "172.32.0.1",
            "100.128.0.1",
            "2001:db8::1",
            "0.0.0.0",
        ] {
            assert!(!is_private(public.parse().unwrap()), "{public}");
        }
        let all = ["192.168.1.20", "203.0.113.7", "home-server.local"];
        assert_eq!(port(&all).unencrypted_urls(), ["http://192.168.1.20:28088"]);
    }

    #[test]
    fn certificates_follow_each_other_for_ten_years() {
        let made_at = datetime!(2026-12-28 13:05 UTC);
        let parts = Parts::make(&["192.168.1.20".into()], made_at).unwrap();
        assert_eq!(parts.certificates.len(), PERIODS);
        for (at, works) in [
            (made_at - Days::days(4), false),
            (made_at - Days::days(1), true),
            (made_at, true),
            (made_at + Days::days(9 * 365), true),
            (made_at + Days::days(11 * 365), false),
        ] {
            assert_eq!(parts.works(at), works, "{at}");
        }
        const { assert!(PERIOD_DAYS + EARLIER_DAYS + LONGER_DAYS <= 825) };
        let name = name_of(&parts.authority).unwrap();
        let mark = name.strip_prefix("OpenCode Swarm for phones ").unwrap();
        assert!(mark.len() == 8 && mark.bytes().all(|c| c.is_ascii_hexdigit()));
    }

    /// Otherwise a page that is opened right after a start says nothing about a certificate.
    #[tokio::test(start_paused = true)]
    async fn who_needs_the_certificate_waits_for_it_after_a_start() {
        let port = port(&["192.168.1.20"]);
        assert!(port.ready().await.is_none(), "but not for long");
        let names = port.0.names.clone();
        let starts = port.clone();
        tokio::spawn(async move {
            sleep(Duration::from_secs(1)).await;
            let parts = Parts::make(&names, OffsetDateTime::now_utc()).unwrap();
            _ = starts.0.made.set(parts.ready(&names).unwrap());
        });
        assert!(port.authority().is_none());
        assert!(port.ready().await.is_some());
    }

    #[tokio::test(start_paused = true)]
    async fn only_phones_that_never_got_through_are_told_about_the_switch() {
        let port = port(&["192.168.1.20"]);
        let phone = |n: u8| IpAddr::from([192, 168, 1, n]);
        let start = Instant::now();
        port.note(phone(1), true);
        port.note(phone(1), false);
        assert!(!port.was_refused(start), "this phone trusts it");
        port.note(phone(2), false);
        assert!(port.was_refused(start));
        // An earlier code of the same person says nothing about this one.
        tokio::time::advance(Duration::from_secs(1)).await;
        assert!(!port.was_refused(Instant::now()));
        port.note(phone(2), true);
        assert!(!port.was_refused(start));
        for n in 0..3000_u32 {
            port.note(IpAddr::from(n.to_be_bytes()), false);
        }
        assert!(port.arrivals().broken.len() <= MOST_ADDRESSES);
    }
}
