//! Speaks to the sign-in provider. Administrators choose where that is, also in the private
//! network, and it names further addresses itself. So this decides which ones the server connects
//! to at all.

use std::{error::Error, io, net::SocketAddr, time::Duration};

use reqwest::{Client, header::ACCEPT, redirect};
use rustls::{CertificateError, ClientConfig};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::Value;
use sqlx::PgPool;
use swarm_protocol::address::{is_this_computer, may_have_model_server};
use tokio::{net::lookup_host, sync::Semaphore, time::timeout};
use url::Url;

use super::certificates::Certificates;
use crate::model_server::database_addresses;

const LONGEST_ADDRESS: usize = 500;
/// For one request, from looking up the name to the end of the answer.
const TIMEOUT: Duration = Duration::from_secs(10);
const MOST_AT_ONCE: usize = 4;
const LONGEST_ANSWER: usize = 256 * 1024;
/// Where a provider describes itself, below its address.
const DESCRIPTION: &str = "/.well-known/openid-configuration";
/// How it may sign who someone is. With all of these, only the provider has the key. With others,
/// such as HS256, whoever knows the client secret could sign too.
const SIGNATURES: [&str; 9] = [
    "RS256", "RS384", "RS512", "PS256", "PS384", "PS512", "ES256", "ES384", "EdDSA",
];

/// Otherwise says what is wrong, in words to show the person who entered it. Leaves out where the
/// description is, because many providers show that whole address to copy.
pub fn parse_address(text: &str) -> Result<Url, &'static str> {
    const EXAMPLE: &str = "Enter the provider's full address, such as https://auth.example.com. \
        Many providers call it the issuer.";
    let text = text.trim();
    if text.len() > LONGEST_ADDRESS {
        return Err("That address is too long.");
    }
    let mut url = Url::parse(text).map_err(|_| EXAMPLE)?;
    if url.scheme() == "http" {
        return Err(
            "The address must start with https://. Otherwise, anyone in the network could \
            pretend to be the provider, and sign in as everyone.",
        );
    }
    if url.scheme() != "https" || !url.has_host() {
        return Err(EXAMPLE);
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("Leave the username and password out of the address.");
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err("Leave out everything from the ? or # in the address.");
    }
    if let Some(path) = url.path().strip_suffix(DESCRIPTION) {
        let path = path.to_owned();
        url.set_path(&path);
    }
    Ok(url)
}

/// Whether both are the same provider. Only some have a slash at the end.
pub fn is_same(one: &str, other: &str) -> bool {
    let read = |text: &str| {
        let url = Url::parse(text).ok()?;
        Some(url.as_str().trim_end_matches('/').to_owned())
    };
    read(one).is_some_and(|one| read(other) == Some(one))
}

type Told<T> = Result<T, String>;

pub struct Requests {
    pool: PgPool,
    places: Semaphore,
}

/// What a provider says about itself, as far as it matters.
#[derive(Deserialize)]
struct Description {
    issuer: String,
    authorization_endpoint: String,
    token_endpoint: String,
    jwks_uri: String,
    response_types_supported: Option<Vec<String>>,
    id_token_signing_alg_values_supported: Option<Vec<String>>,
    token_endpoint_auth_methods_supported: Option<Vec<String>>,
}

/// What its signatures are checked with.
#[derive(Deserialize)]
struct Keys {
    keys: Vec<Value>,
}

impl Requests {
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            places: Semaphore::new(MOST_AT_ONCE),
        }
    }

    /// Finds out whether people could sign in through the provider at this address, as far as
    /// that shows without someone who does. Returns what it calls itself, or what is wrong.
    pub async fn look_at(
        &self,
        address: &Url,
        certificates: &Certificates,
    ) -> anyhow::Result<Told<String>> {
        let Ok(_place) = self.places.try_acquire() else {
            return Ok(Err("The server is busy. Try again shortly.".into()));
        };
        let tls = certificates.trust()?;
        let mut place = address.clone();
        let path = address.path().trim_end_matches('/');
        place.set_path(&format!("{path}{DESCRIPTION}"));
        let description: Description = match self.get(&place, &tls).await? {
            Ok(description) => description,
            Err(problem) => return Ok(Err(problem)),
        };
        let (token, keys) = match description.check(address) {
            Ok(places) => places,
            Err(problem) => return Ok(Err(problem)),
        };
        // Nothing to ask there yet, but it must be somewhere that the server may go.
        if let Err(problem) = self.connect(&token, &tls).await? {
            return Ok(Err(problem));
        }
        let keys: Keys = match self.get(&keys, &tls).await? {
            Ok(keys) => keys,
            Err(problem) => return Ok(Err(problem)),
        };
        if keys.keys.is_empty() {
            return Ok(Err(NO_KEYS.into()));
        }
        Ok(Ok(description.issuer))
    }

    async fn get<T: DeserializeOwned>(
        &self,
        url: &Url,
        tls: &ClientConfig,
    ) -> anyhow::Result<Told<T>> {
        let asked = async {
            let client = match self.connect(url, tls).await? {
                Ok(client) => client,
                Err(problem) => return Ok(Err(problem)),
            };
            let request = client.get(url.clone()).header(ACCEPT, "application/json");
            Ok(match request.send().await {
                Ok(answer) => read(answer, url).await,
                Err(error) => Err(why_not(&error, url)),
            })
        };
        let asked = timeout(TIMEOUT, asked).await;
        asked.unwrap_or_else(|_| Ok(Err(unreachable(url))))
    }

    /// Prepares requests to the provider, unless it is somewhere they must not go.
    async fn connect(&self, url: &Url, tls: &ClientConfig) -> anyhow::Result<Told<Client>> {
        let host = url.host_str().unwrap_or_default();
        // A literal IPv6 address has brackets that a lookup doesn't expect.
        let name = host.trim_matches(['[', ']']);
        let port = url.port_or_known_default().unwrap_or(443);
        let Ok(Ok(found)) = timeout(TIMEOUT, lookup_host((name, port))).await else {
            return Ok(Err(unreachable(url)));
        };
        let found: Vec<_> = found.collect();
        if found.is_empty() {
            return Ok(Err(unreachable(url)));
        }
        let database = database_addresses(&self.pool).await;
        if !found.iter().all(|at| may_be_at(*at, &database)) {
            return Ok(Err(format!("The sign-in provider can't be at {host}.")));
        }
        let client = Client::builder()
            .tls_backend_preconfigured(tls.clone())
            .https_only(true)
            .no_proxy()
            .redirect(redirect::Policy::none())
            // Only what was checked above, whatever a second lookup would say.
            .resolve_to_addrs(host, &found)
            .timeout(TIMEOUT)
            .build()?;
        Ok(Ok(client))
    }
}

/// It may be where a model server may, and often runs next to the swarm, so this computer counts
/// too. Nothing that answers without being a provider is ever shown.
fn may_be_at(at: SocketAddr, database: &[SocketAddr]) -> bool {
    let ip = at.ip().to_canonical();
    let is_database = database.contains(&SocketAddr::new(ip, at.port()));
    (ip.is_loopback() || may_have_model_server(ip)) && !is_database
}

const NO_KEYS: &str = "That provider doesn't sign with a key of its own, so anyone who learns the \
    client secret could sign in as everyone. Choose a signing key for the swarm there, and try \
    again. In Authentik, that is \"Signing Key\" in the provider's settings.";
const NOT_ONE: &str = "Something answers at that address, but it isn't a provider for signing in \
    with OpenID Connect. Check the address.";

impl Description {
    /// Returns where to ask for who someone is, and for the keys that sign it.
    fn check(&self, address: &Url) -> Told<(Url, Url)> {
        // Otherwise one provider could speak for another.
        if !is_same(&self.issuer, address.as_str()) {
            return Err(
                "The provider there says that its address is another one. Look for its \
                issuer in its settings, and enter exactly that."
                    .into(),
            );
        }
        let has = |list: &Option<Vec<String>>, wanted: &[&str]| {
            let list = list.as_ref();
            list.is_none_or(|list| list.iter().any(|one| wanted.contains(&one.as_str())))
        };
        if !has(&self.response_types_supported, &["code"]) {
            return Err(
                "That provider can't sign people in with a code, which the swarm \
                needs. Allow the authorization code flow there."
                    .into(),
            );
        }
        if !has(&self.id_token_signing_alg_values_supported, &SIGNATURES) {
            return Err(NO_KEYS.into());
        }
        let ways = ["client_secret_basic", "client_secret_post"];
        if !has(&self.token_endpoint_auth_methods_supported, &ways) {
            return Err("That provider doesn't accept a client secret. Allow it there.".into());
        }
        let place = |text: &str| {
            let url = Url::parse(text).ok().filter(|url| url.scheme() == "https");
            url.ok_or(
                "That provider names an address without https://. Correct its own \
                address in its settings.",
            )
        };
        place(&self.authorization_endpoint)?;
        Ok((place(&self.token_endpoint)?, place(&self.jwks_uri)?))
    }
}

async fn read<T: DeserializeOwned>(mut answer: reqwest::Response, url: &Url) -> Told<T> {
    let status = answer.status();
    let host = url.host_str().unwrap_or_default();
    if status.is_redirection() {
        return Err(format!(
            "{host} points to another address. Enter that one instead."
        ));
    }
    if status.is_server_error() {
        let status = status.as_u16();
        return Err(format!(
            "{host} answered with error {status}. Look at its log."
        ));
    }
    if !status.is_success() {
        return Err(NOT_ONE.into());
    }
    let mut body = Vec::new();
    while let Some(part) = answer.chunk().await.map_err(|_| unreachable(url))? {
        body.extend(part);
        if body.len() > LONGEST_ANSWER {
            return Err(NOT_ONE.into());
        }
    }
    serde_json::from_slice(&body).map_err(|_| NOT_ONE.into())
}

fn why_not(error: &reqwest::Error, url: &Url) -> String {
    let host = url.host_str().unwrap_or_default();
    match certificate_problem(error) {
        None => unreachable(url),
        Some(
            CertificateError::Expired
            | CertificateError::ExpiredContext { .. }
            | CertificateError::NotValidYet
            | CertificateError::NotValidYetContext { .. },
        ) => format!(
            "The certificate of {host} has ended or doesn't count yet. Renew it there, and check \
             the clocks of both computers."
        ),
        Some(
            CertificateError::NotValidForName | CertificateError::NotValidForNameContext { .. },
        ) => {
            format!(
                "The certificate of {host} is for another name. Enter the address that it is \
                 for, or paste exactly this certificate."
            )
        }
        Some(_) => format!(
            "The server doesn't know who made the certificate of {host}. If it is your own, paste \
             it, or the one of the authority that made it."
        ),
    }
}

/// It is somewhere below what the request says, in errors of other libraries.
fn certificate_problem<'a>(error: &'a (dyn Error + 'static)) -> Option<&'a CertificateError> {
    let mut next = Some(error);
    while let Some(error) = next {
        if let Some(rustls::Error::InvalidCertificate(problem)) = error.downcast_ref() {
            return Some(problem);
        }
        // This one hides what it is about.
        let inner = error
            .downcast_ref::<io::Error>()
            .and_then(io::Error::get_ref);
        next = match inner {
            Some(inner) => Some(inner),
            None => error.source(),
        };
    }
    None
}

fn unreachable(url: &Url) -> String {
    let host = url.host_str().unwrap_or_default();
    let hint = if is_this_computer(url) {
        " If it runs on the same computer as the swarm, enter that computer's address in your \
         network."
    } else if host.ends_with(".local") {
        " The server may not know names that end in .local. Try its address in your network."
    } else {
        ""
    };
    format!("The server can't reach {host}. Check that it runs, and its port.{hint}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_read_as_providers_show_them() {
        for (entered, address) in [
            (" https://auth.example ", "https://auth.example/"),
            (
                "https://auth.example/application/o/swarm/",
                "https://auth.example/application/o/swarm/",
            ),
            (
                "https://auth.example/realms/home/.well-known/openid-configuration",
                "https://auth.example/realms/home",
            ),
        ] {
            let parsed = parse_address(entered).map(String::from);
            assert_eq!(parsed.as_deref(), Ok(address), "{entered}");
        }
        for (entered, reason) in [
            ("", "full address"),
            ("auth.example", "full address"),
            ("ftp://auth.example", "full address"),
            ("http://auth.example", "https://"),
            ("https://me:secret@auth.example", "password"),
            ("https://auth.example/?realm=1", "?"),
        ] {
            assert!(
                parse_address(entered).unwrap_err().contains(reason),
                "{entered}"
            );
        }
    }

    #[test]
    fn only_a_slash_at_the_end_makes_no_difference() {
        let address = "https://auth.example/realms/home";
        assert!(is_same(address, "https://auth.example/realms/home/"));
        assert!(is_same(address, "https://AUTH.example:443/realms/home"));
        for other in [
            "https://auth.example/realms/Home",
            "https://auth.example/realms/home/a",
            "https://auth.example:444/realms/home",
            "https://auth.example/realms/home?a=1",
            "http://auth.example/realms/home",
            "",
        ] {
            assert!(!is_same(address, other), "{other}");
        }
        assert!(!is_same("", ""));
    }

    #[test]
    fn some_addresses_are_never_asked() {
        let database = ["127.0.0.1:5432".parse().unwrap()];
        for at in [
            "1.1.1.1:443",
            "192.168.1.20:9443",
            "100.101.102.103:443",
            "127.0.0.1:9443",
            "[::1]:9443",
            "[fd12:3456::1]:443",
        ] {
            assert!(may_be_at(at.parse().unwrap(), &database), "{at}");
        }
        for at in [
            "127.0.0.1:5432",
            "[::ffff:127.0.0.1]:5432",
            "0.0.0.0:443",
            "169.254.169.254:443",
            "[::ffff:169.254.169.254]:443",
            "100.100.100.200:443",
            "224.0.0.1:443",
            "[fd00:ec2::254]:443",
            "[fe80::1]:443",
        ] {
            assert!(!may_be_at(at.parse().unwrap(), &database), "{at}");
        }
    }
}
