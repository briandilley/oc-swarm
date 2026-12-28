//! Speaks to the sign-in provider. Administrators choose where that is, also in the private
//! network, and it names further addresses itself. So this decides which ones the server connects
//! to at all.

use std::{
    error::Error,
    io,
    net::SocketAddr,
    sync::{Mutex, PoisonError},
    time::{Duration, Instant},
};

use base64::{Engine, prelude::BASE64_STANDARD};
use reqwest::{
    Method, Request, StatusCode,
    header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, HeaderValue},
    redirect,
};
use rustls::{CertificateError, ClientConfig};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use sqlx::PgPool;
use swarm_protocol::address::{is_this_computer, may_have_model_server};
use tokio::{
    net::lookup_host,
    sync::{self, Semaphore, SemaphorePermit},
    time::timeout,
};
use url::{Url, form_urlencoded};
use uuid::Uuid;

use super::{certificates::Certificates, id_token::SIGNATURES};
use crate::{model_server::database_addresses, vault::Secret};

const LONGEST_ADDRESS: usize = 500;
/// For one request, from looking up the name to the end of the answer.
const TIMEOUT: Duration = Duration::from_secs(10);
const MOST_AT_ONCE: usize = 4;
/// How long a stranger can keep a place, for everything that they cause. A provider that works
/// needs much less, and others wait for it.
const STRANGERS_TIMEOUT: Duration = Duration::from_secs(5);
/// How long someone waits for a place. Longer than that, so they get one after others had theirs.
const PATIENCE: Duration = Duration::from_secs(8);
/// How long strangers get what the provider said about itself, and how long that it didn't.
const KEEP: Duration = Duration::from_secs(5 * 60);
const KEEP_PROBLEM: Duration = Duration::from_secs(10);
const LONGEST_ANSWER: usize = 256 * 1024;
/// Where a provider describes itself, below its address.
const DESCRIPTION: &str = "/.well-known/openid-configuration";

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
    /// Strangers have places of their own, so that people who are signed in or have a sign-in link
    /// never wait for them.
    signed_in: Semaphore,
    strangers: Semaphore,
    /// One stranger asks, and the others wait for the same answer.
    asking: sync::Mutex<()>,
    described: Mutex<Option<Described>>,
}

/// Who causes a request.
#[derive(Clone, Copy, PartialEq)]
pub enum Asker {
    /// Someone who is signed in, or has a sign-in link.
    SignedIn,
    /// Anyone who reaches the server.
    Stranger,
}

struct Described {
    provider: Uuid,
    until: Instant,
    places: Told<Places>,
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
    #[serde(default)]
    authorization_response_iss_parameter_supported: bool,
}

/// Where a provider answers what.
#[derive(Clone, Serialize, Deserialize)]
pub struct Places {
    /// Its address, exactly as it says it.
    pub issuer: String,
    /// Where people sign in.
    pub authorize: String,
    token: Url,
    keys: Url,
    /// Whether the client secret goes into the header, and otherwise into the form.
    secret_in_header: bool,
    /// Whether it says who it is whenever it sends someone back.
    pub names_itself: bool,
}

/// How the swarm proves to the provider who it is.
pub struct Client<'a> {
    pub id: &'a str,
    pub secret: &'a Secret,
}

/// What the provider answers to a code.
#[derive(Deserialize)]
struct Answer {
    id_token: Option<String>,
    error: Option<String>,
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
            signed_in: Semaphore::new(MOST_AT_ONCE),
            strangers: Semaphore::new(MOST_AT_ONCE),
            asking: sync::Mutex::default(),
            described: Mutex::default(),
        }
    }

    async fn place(&self, asker: Asker) -> Option<SemaphorePermit<'_>> {
        let places = match asker {
            Asker::SignedIn => &self.signed_in,
            Asker::Stranger => &self.strangers,
        };
        timeout(PATIENCE, places.acquire()).await.ok()?.ok()
    }

    /// Finds out whether people could sign in through the provider at this address, as far as
    /// that shows without someone who does. Returns where it answers, or what is wrong.
    pub async fn look_at(
        &self,
        address: &Url,
        certificates: &Certificates,
    ) -> anyhow::Result<Told<Places>> {
        let asker = Asker::SignedIn;
        let places = match self.describe(asker, address, certificates).await? {
            Ok(places) => places,
            Err(problem) => return Ok(Err(problem)),
        };
        let Some(_place) = self.place(asker).await else {
            return Ok(Err(BUSY.into()));
        };
        let tls = certificates.trust()?;
        // Nothing to ask there yet, but it must be somewhere that the server may go.
        if let Err(problem) = self.connect(&places.token, &tls).await? {
            return Ok(Err(problem));
        }
        let keys = self.keys(&places, &tls).await?;
        Ok(keys.map(|_| places))
    }

    /// Where the provider answers what, for strangers. They can press the button as often as they
    /// want, so this asks only now and then.
    pub async fn described(
        &self,
        provider: Uuid,
        address: &Url,
        certificates: &Certificates,
    ) -> anyhow::Result<Told<Places>> {
        if let Some(places) = self.kept(provider) {
            return Ok(places);
        }
        let _turn = self.asking.lock().await;
        if let Some(places) = self.kept(provider) {
            return Ok(places);
        }
        let asker = Asker::Stranger;
        let places = self.describe(asker, address, certificates).await?;
        let keep = if places.is_ok() { KEEP } else { KEEP_PROBLEM };
        *self.keeping() = Some(Described {
            provider,
            until: Instant::now() + keep,
            places: places.clone(),
        });
        Ok(places)
    }

    fn kept(&self, provider: Uuid) -> Option<Told<Places>> {
        let kept = self.keeping();
        let kept = kept.as_ref()?;
        (kept.provider == provider && kept.until > Instant::now()).then(|| kept.places.clone())
    }

    fn keeping(&self) -> std::sync::MutexGuard<'_, Option<Described>> {
        self.described
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Has the next stranger ask again, because an administrator changed something.
    pub fn forget(&self) {
        *self.keeping() = None;
    }

    /// Asks the provider only for where it answers what.
    pub async fn describe(
        &self,
        asker: Asker,
        address: &Url,
        certificates: &Certificates,
    ) -> anyhow::Result<Told<Places>> {
        let Some(_place) = self.place(asker).await else {
            return Ok(Err(BUSY.into()));
        };
        let tls = certificates.trust()?;
        let mut place = address.clone();
        let path = address.path().trim_end_matches('/');
        place.set_path(&format!("{path}{DESCRIPTION}"));
        let asked = self.get(&place, &tls);
        let description: Told<Description> = in_time(asker, &place, asked).await?;
        Ok(description.and_then(|description| description.check(address)))
    }

    /// Exchanges a code for what the provider signed about someone. Also returns the keys that it
    /// has right now, so that a key which it changed or took back never matters.
    pub async fn id_token(
        &self,
        asker: Asker,
        places: &Places,
        certificates: &Certificates,
        client: &Client<'_>,
        form: &[(&str, &str)],
    ) -> anyhow::Result<Told<(String, Vec<Value>)>> {
        let Some(_place) = self.place(asker).await else {
            return Ok(Err(BUSY.into()));
        };
        let tls = certificates.trust()?;
        let asked = self.exchange(places, &tls, exchange(places, client, form)?);
        in_time(asker, &places.token, asked).await
    }

    async fn exchange(
        &self,
        places: &Places,
        tls: &ClientConfig,
        request: Request,
    ) -> anyhow::Result<Told<(String, Vec<Value>)>> {
        let (status, body) = match self.ask(request, tls).await? {
            Ok(answer) => answer,
            Err(problem) => return Ok(Err(problem)),
        };
        let answer: Option<Answer> = serde_json::from_slice(&body).ok();
        let signed = match (status, answer) {
            (StatusCode::OK, Some(answer)) => answer.id_token.ok_or(NOT_SIGNED.into()),
            (
                status,
                Some(Answer {
                    error: Some(error), ..
                }),
            ) if status.is_client_error() => Err(refusal(&error).into()),
            (status, _) => Err(checked(status, &places.token)
                .err()
                .unwrap_or(NOT_ONE.into())),
        };
        let signed = match signed {
            Ok(signed) => signed,
            Err(problem) => return Ok(Err(problem)),
        };
        let keys = self.keys(places, tls).await?;
        Ok(keys.map(|keys| (signed, keys)))
    }

    async fn keys(&self, places: &Places, tls: &ClientConfig) -> anyhow::Result<Told<Vec<Value>>> {
        let keys: Told<Keys> = self.get(&places.keys, tls).await?;
        Ok(keys.and_then(|Keys { keys }| {
            if keys.is_empty() {
                Err(NO_KEYS.into())
            } else {
                Ok(keys)
            }
        }))
    }

    async fn get<T: DeserializeOwned>(
        &self,
        url: &Url,
        tls: &ClientConfig,
    ) -> anyhow::Result<Told<T>> {
        let request = Request::new(Method::GET, url.clone());
        Ok(self.ask(request, tls).await?.and_then(|(status, body)| {
            checked(status, url)?;
            serde_json::from_slice(&body).map_err(|_| NOT_ONE.into())
        }))
    }

    async fn ask(
        &self,
        mut request: Request,
        tls: &ClientConfig,
    ) -> anyhow::Result<Told<(StatusCode, Vec<u8>)>> {
        let url = request.url().clone();
        let json = HeaderValue::from_static("application/json");
        request.headers_mut().insert(ACCEPT, json);
        let asked = async {
            let client = match self.connect(&url, tls).await? {
                Ok(client) => client,
                Err(problem) => return Ok(Err(problem)),
            };
            Ok(match client.execute(request).await {
                Ok(answer) => read(answer, &url).await,
                Err(error) => Err(why_not(&error, &url)),
            })
        };
        let asked = timeout(TIMEOUT, asked).await;
        asked.unwrap_or_else(|_| Ok(Err(unreachable(&url))))
    }

    /// Prepares requests to the provider, unless it is somewhere they must not go.
    async fn connect(
        &self,
        url: &Url,
        tls: &ClientConfig,
    ) -> anyhow::Result<Told<reqwest::Client>> {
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
        let client = reqwest::Client::builder()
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

/// Gives up earlier on what a stranger causes.
async fn in_time<T>(
    asker: Asker,
    url: &Url,
    asked: impl Future<Output = anyhow::Result<Told<T>>>,
) -> anyhow::Result<Told<T>> {
    match asker {
        Asker::SignedIn => asked.await,
        Asker::Stranger => {
            let asked = timeout(STRANGERS_TIMEOUT, asked).await;
            asked.unwrap_or_else(|_| Ok(Err(unreachable(url))))
        }
    }
}

/// Asks for what the provider signed, and proves who asks.
fn exchange(
    places: &Places,
    client: &Client<'_>,
    form: &[(&str, &str)],
) -> anyhow::Result<Request> {
    let (id, secret) = (client.id, client.secret.reveal());
    let mut body = form_urlencoded::Serializer::new(String::new());
    body.extend_pairs(form);
    let mut request = Request::new(Method::POST, places.token.clone());
    if places.secret_in_header {
        let encode =
            |text: &str| -> String { form_urlencoded::byte_serialize(text.as_bytes()).collect() };
        let both = BASE64_STANDARD.encode(format!("{}:{}", encode(id), encode(secret)));
        let mut both = HeaderValue::from_str(&format!("Basic {both}"))?;
        both.set_sensitive(true);
        request.headers_mut().insert(AUTHORIZATION, both);
    } else {
        body.extend_pairs([("client_id", id), ("client_secret", secret)]);
    }
    let kind = HeaderValue::from_static("application/x-www-form-urlencoded");
    request.headers_mut().insert(CONTENT_TYPE, kind);
    *request.body_mut() = Some(body.finish().into());
    Ok(request)
}

/// It may be where a model server may, and often runs next to the swarm, so this computer counts
/// too. Nothing that answers without being a provider is ever shown.
fn may_be_at(at: SocketAddr, database: &[SocketAddr]) -> bool {
    let ip = at.ip().to_canonical();
    let is_database = database.contains(&SocketAddr::new(ip, at.port()));
    (ip.is_loopback() || may_have_model_server(ip)) && !is_database
}

const BUSY: &str = "The server is busy. Try again shortly.";
pub const NO_KEYS: &str = "That provider doesn't sign with a key of its own, so anyone who learns the \
    client secret could sign in as everyone. Choose a signing key for the swarm there, and try \
    again. In Authentik, that is \"Signing Key\" in the provider's settings.";
const NOT_ONE: &str = "Something answers at that address, but it isn't a provider for signing in \
    with OpenID Connect. Check the address.";
const NOT_SIGNED: &str = "The provider didn't sign who it is. Allow the scope \"openid\" for the \
    swarm there.";

/// Why the provider doesn't accept a code. Its own words are left out, because they could be
/// anyone's.
fn refusal(error: &str) -> &'static str {
    match error {
        "invalid_client" | "unauthorized_client" => {
            "The provider doesn't accept the client ID and secret. Copy both again."
        }
        "invalid_grant" => {
            "The provider doesn't accept its own code any more. Check the redirect address there, \
             and the clocks of both computers."
        }
        "invalid_scope" => NOT_SIGNED,
        _ => "The provider refused to say who it is. Look at its log.",
    }
}

impl Description {
    fn check(self, address: &Url) -> Told<Places> {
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
        let signatures = SIGNATURES.map(|(name, ..)| name);
        if !has(&self.id_token_signing_alg_values_supported, &signatures) {
            return Err(NO_KEYS.into());
        }
        let ways = &self.token_endpoint_auth_methods_supported;
        let secret_in_header = has(ways, &["client_secret_basic"]);
        if !secret_in_header && !has(ways, &["client_secret_post"]) {
            return Err("That provider doesn't accept a client secret. Allow it there.".into());
        }
        let place = |text: &str| {
            let url = Url::parse(text).ok().filter(|url| url.scheme() == "https");
            url.ok_or(
                "That provider names an address without https://. Correct its own \
                address in its settings.",
            )
        };
        Ok(Places {
            authorize: place(&self.authorization_endpoint)?.into(),
            token: place(&self.token_endpoint)?,
            keys: place(&self.jwks_uri)?,
            secret_in_header,
            names_itself: self.authorization_response_iss_parameter_supported,
            issuer: self.issuer,
        })
    }
}

/// Whether an answer is what was asked for.
fn checked(status: StatusCode, url: &Url) -> Told<()> {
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
    Ok(())
}

async fn read(mut answer: reqwest::Response, url: &Url) -> Told<(StatusCode, Vec<u8>)> {
    let status = answer.status();
    let mut body = Vec::new();
    while let Some(part) = answer.chunk().await.map_err(|_| unreachable(url))? {
        body.extend(part);
        if body.len() > LONGEST_ANSWER {
            return Err(NOT_ONE.into());
        }
    }
    Ok((status, body))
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
