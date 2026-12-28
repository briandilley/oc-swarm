//! Speaks to self-hosted model servers. People choose where those are, also in the private
//! network, so this decides which addresses the server connects to at all.

use std::{
    net::{IpAddr, SocketAddr, UdpSocket},
    time::Duration,
};

use axum::{
    body::Bytes,
    http::{
        HeaderValue, Method, Request,
        header::{AUTHORIZATION, CONTENT_TYPE, HOST},
    },
};
use futures_util::{StreamExt, stream};
use http_body_util::Full;
use hyper::client::conn::http1;
use hyper_util::rt::TokioIo;
use reqwest::{Body, Client, Response, StatusCode, redirect};
use rustls::ClientConfig;
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use sqlx::PgPool;
pub use swarm_protocol::TO_MODEL_SERVER as MARK;
use swarm_protocol::{
    NO_MODEL_SERVER,
    address::{is_public, may_have_model_server},
};
use tokio::{net::lookup_host, sync::Semaphore, time::timeout};
use url::{Host, Url};
use uuid::Uuid;

use crate::{hosts::Hosts, providers::public_tls, redact::Keys, vault::Secret};

const LONGEST_ADDRESS: usize = 500;
const TIMEOUT: Duration = Duration::from_secs(15);
const MOST_AT_ONCE: usize = 8;
const LONGEST_ANSWER: usize = 16 * 1024 * 1024;
const MOST_MODELS: usize = 500;
pub const LONGEST_MODEL: usize = 200;

/// What a model server speaks. Requests and answers pass through as they are, so whoever uses
/// a model has to speak the same.
#[derive(Clone, Copy, Debug, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(try_from = "String", into = "&'static str")]
pub enum Protocol {
    ChatCompletions,
    Messages,
    Responses,
    Ollama,
}

impl Protocol {
    pub const ALL: [Self; 4] = [
        Self::ChatCompletions,
        Self::Messages,
        Self::Responses,
        Self::Ollama,
    ];

    pub fn key(self) -> &'static str {
        match self {
            Self::ChatCompletions => "chat-completions",
            Self::Messages => "messages",
            Self::Responses => "responses",
            Self::Ollama => "ollama",
        }
    }

    /// Where requests to a model go.
    pub fn path(self) -> &'static str {
        match self {
            Self::ChatCompletions => "/v1/chat/completions",
            Self::Messages => "/v1/messages",
            Self::Responses => "/v1/responses",
            Self::Ollama => "/api/chat",
        }
    }
}

impl From<Protocol> for &'static str {
    fn from(protocol: Protocol) -> Self {
        protocol.key()
    }
}

impl TryFrom<String> for Protocol {
    type Error = String;

    fn try_from(key: String) -> Result<Self, String> {
        let found = Self::ALL.into_iter().find(|protocol| protocol.key() == key);
        found.ok_or_else(|| format!("unknown protocol {key}"))
    }
}

/// Otherwise says what is wrong, in words to show the person who entered it. Leaves out the part
/// that belongs to a protocol, because many copy it along.
pub fn parse_address(text: &str) -> Result<Url, &'static str> {
    const EXAMPLE: &str =
        "Enter the model server's full address, such as http://192.168.1.20:11434.";
    let text = text.trim();
    if text.len() > LONGEST_ADDRESS {
        return Err("That address is too long.");
    }
    let mut url = Url::parse(text).map_err(|_| EXAMPLE)?;
    if !["http", "https"].contains(&url.scheme()) || !url.has_host() {
        return Err(EXAMPLE);
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("Leave the username and password out of the address.");
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err("Leave out everything from the ? or # in the address.");
    }
    let path = url.path().trim_end_matches('/');
    let path = path.strip_suffix("/v1").or(path.strip_suffix("/api"));
    let path = path.unwrap_or(url.path()).trim_end_matches('/').to_owned();
    url.set_path(&path);
    Ok(url)
}

/// Reads an address that a host may reach. There, a port alone counts, and never a range. Names
/// can't have wildcards.
pub fn parse_host_address(text: &str) -> Result<Url, &'static str> {
    const EXAMPLE: &str = "Enter one address with its port, such as 127.0.0.1:11434.";
    let text = text.trim().trim_end_matches('/');
    let (_, place) = text.split_once("://").unwrap_or(("", text));
    let (_, port) = place.rsplit_once(':').ok_or(EXAMPLE)?;
    if port.parse::<u16>().is_err() {
        return Err(EXAMPLE);
    }
    let full = if text.contains("://") {
        text.to_owned()
    } else {
        format!("http://{text}")
    };
    let url = parse_address(&full).map_err(|_| EXAMPLE)?;
    let is_name = |name: &str| {
        let known = |one: char| one.is_ascii_alphanumeric() || "-_.".contains(one);
        name.chars().all(known)
    };
    let (ip, named) = match url.host() {
        Some(Host::Domain(name)) => (None, is_name(name)),
        Some(Host::Ipv4(ip)) => (Some(IpAddr::V4(ip)), true),
        Some(Host::Ipv6(ip)) => (Some(IpAddr::V6(ip)), true),
        None => (None, false),
    };
    if url.path() != "/" || !named || url.port() == Some(0) {
        return Err(EXAMPLE);
    }
    match ip {
        Some(ip) if !ip.is_loopback() && !may_have_model_server(ip) => Err(NOT_THERE),
        Some(ip) if url.scheme() == "http" && is_public(ip) => Err(UNENCRYPTED),
        _ => Ok(url),
    }
}

/// A model that a server has, and what the server says about it.
#[derive(Debug, Default, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Found {
    pub model: String,
    /// In tokens, for one request. Many don't say.
    context: Option<u32>,
    /// What it could have at most, if the server uses less.
    most_context: Option<u32>,
    tools: Option<bool>,
    pictures: Option<bool>,
    /// Another service that really runs it, so prompts would leave the network.
    runs_at: Option<String>,
}

#[derive(Debug, serde::Serialize)]
pub struct Listing {
    /// The one that suits its models best.
    protocol: Protocol,
    models: Vec<Found>,
}

pub struct ModelServers {
    pool: PgPool,
    hosts: Hosts,
    tls: ClientConfig,
    places: Semaphore,
}

type Told<T> = Result<T, String>;

/// Where a model server is, and what it wants to hear.
pub struct At {
    pub address: Url,
    pub key: Option<Secret>,
    /// Which one reaches it. Otherwise this server does.
    pub host: Option<OnHost>,
}

pub struct OnHost {
    pub id: Uuid,
    pub name: String,
    /// Whether an administrator still lets it.
    pub allowed: bool,
    /// Whether its worker can't do that yet.
    pub too_old: bool,
}

/// Why a request got no answer.
enum Problem {
    /// In words for whoever manages the model server.
    Known(String),
    /// It doesn't answer.
    Silent,
}

/// Sends requests to one model server.
enum Way<'a> {
    Direct(Client),
    Through(&'a Hosts, &'a OnHost),
}

impl Way<'_> {
    /// Sends JSON, or asks for something without it.
    async fn send(
        &self,
        at: &At,
        path: &str,
        body: Option<Bytes>,
        anthropic: bool,
    ) -> Result<Response, Problem> {
        let mut request = Request::builder().uri(match self {
            Self::Direct(_) => at.path(path),
            Self::Through(..) => path.to_owned(),
        });
        request = request.header(MARK, "1");
        if body.is_some() {
            request = request.method(Method::POST);
            request = request.header(CONTENT_TYPE, "application/json");
        }
        if anthropic {
            // Some gateways insist on it, and no newer one exists.
            request = request.header("anthropic-version", "2023-06-01");
        }
        if let Some(key) = &at.key {
            let mut key = HeaderValue::from_str(&format!("Bearer {}", key.reveal()))
                .map_err(|_| Problem::Silent)?;
            key.set_sensitive(true);
            request = request.header(AUTHORIZATION, key);
        }
        match self {
            Self::Direct(client) => {
                let request = request.body(Body::from(body.unwrap_or_default()));
                let request = request.ok().and_then(|request| request.try_into().ok());
                let request = request.ok_or(Problem::Silent)?;
                client.execute(request).await.map_err(|_| Problem::Silent)
            }
            Self::Through(hosts, host) => {
                let address = at.address.as_str();
                let opened = hosts.open_model_server(host.id, address).await;
                let stream = opened.map_err(Problem::Known)?;
                let request = request.header(HOST, "model-server");
                let request = request.body(Full::new(body.unwrap_or_default()));
                let request = request.map_err(|_| Problem::Silent)?;
                let connected = http1::handshake(TokioIo::new(stream)).await;
                let (mut sender, connection) = connected.map_err(|_| Problem::Silent)?;
                // Ends along with the answer.
                tokio::spawn(connection);
                let answer = sender.send_request(request).await;
                let answer = answer.map_err(|_| Problem::Silent)?;
                if answer.headers().contains_key(NO_MODEL_SERVER) {
                    return Err(Problem::Silent);
                }
                Ok(answer.map(Body::wrap).into())
            }
        }
    }
}

impl At {
    fn path(&self, path: &str) -> String {
        format!("{}{path}", self.address.as_str().trim_end_matches('/'))
    }

    /// Takes both out of a text of the model server, for people who only use its models.
    pub fn hide(&self, text: &str) -> String {
        const HIDDEN: &str = "[address removed]";
        let host = self.address.host_str().unwrap_or_default();
        let whole = self.address.as_str().trim_end_matches('/');
        let mut text = replace_name(text, whole, HIDDEN);
        if let Some(port) = self.address.port() {
            text = replace_name(&text, &format!("{host}:{port}"), HIDDEN);
        }
        let host = host.trim_matches(['[', ']']);
        let mut keys = Keys::default();
        let key = self.key.iter();
        keys.add(key.map(|key| (Uuid::nil(), Secret::new(key.reveal()))));
        keys.remove(&replace_name(&text, host, HIDDEN))
    }
}

/// Leaves everything that only looks like this name. A short one such as `model` is also a word,
/// which OpenCode has to find in some errors. So it only counts where an address would be.
fn replace_name(text: &str, name: &str, with: &str) -> String {
    let in_name = |one: char| one.is_alphanumeric() || "-_.".contains(one);
    let is_word = !name.contains(['.', ':']);
    let mut new = String::with_capacity(text.len());
    let mut done = 0;
    for (start, _) in text.match_indices(name) {
        let end = start + name.len();
        let (before, after) = (&text[..start], &text[end..]);
        // It may be at the end of a sentence.
        let next = after.strip_prefix('.').unwrap_or(after);
        let port = after.strip_prefix(':').unwrap_or_default();
        let is_address = before.ends_with(['/', '@', '=', '\''])
            || port.starts_with(|one: char| one.is_ascii_digit());
        if before.ends_with(in_name) || next.starts_with(in_name) || is_word && !is_address {
            continue;
        }
        new.push_str(&text[done..start]);
        new.push_str(with);
        done = end;
    }
    new.push_str(&text[done..]);
    new
}

impl ModelServers {
    pub fn new(pool: PgPool, hosts: Hosts) -> anyhow::Result<Self> {
        Ok(Self {
            pool,
            hosts,
            tls: public_tls()?,
            places: Semaphore::new(MOST_AT_ONCE),
        })
    }

    /// The models that a server has. Otherwise says why there is no list, to whoever manages it.
    pub async fn list(&self, at: &At) -> anyhow::Result<Told<Listing>> {
        let Ok(_place) = self.places.try_acquire() else {
            return Ok(Err("The server is busy. Try again shortly.".into()));
        };
        let way = match self.way(at).await? {
            Ok(way) => way,
            Err(problem) => return Ok(Err(problem)),
        };
        Ok(Asked { way, at }.list().await)
    }

    /// Sends a request that was checked before to a model. Returns nothing if the server can't be
    /// reached. Whoever manages it sees why on its page.
    pub async fn pass(
        &self,
        at: &At,
        protocol: Protocol,
        body: Bytes,
    ) -> anyhow::Result<Option<Response>> {
        let Ok(way) = self.way(at).await? else {
            return Ok(None);
        };
        let anthropic = protocol == Protocol::Messages;
        let sent = way.send(at, protocol.path(), Some(body), anthropic).await;
        Ok(sent.ok())
    }

    async fn way<'a>(&'a self, at: &'a At) -> anyhow::Result<Told<Way<'a>>> {
        let Some(host) = &at.host else {
            let client = self.connect(&at.address).await?;
            return Ok(client.map(Way::Direct));
        };
        let name = &host.name;
        Ok(if !host.allowed {
            Err(format!(
                "An administrator took this address off the list of what {name} reaches."
            ))
        } else if !self.hosts.is_online(host.id) {
            Err(format!("{name} is offline."))
        } else if host.too_old {
            Err(OLD_WORKER.into())
        } else {
            Ok(Way::Through(&self.hosts, host))
        })
    }

    /// Prepares requests to a model server, unless it is somewhere they must not go.
    async fn connect(&self, url: &Url) -> anyhow::Result<Told<Client>> {
        let host = url.host_str().unwrap_or_default();
        // A literal IPv6 address has brackets that a lookup doesn't expect.
        let name = host.trim_matches(['[', ']']);
        let port = url.port_or_known_default().unwrap_or(80);
        let Ok(Ok(found)) = timeout(TIMEOUT, lookup_host((name, port))).await else {
            return Ok(Err(unreachable(url)));
        };
        let found: Vec<_> = found.collect();
        if found.is_empty() {
            return Ok(Err(unreachable(url)));
        }
        let database = database_addresses(&self.pool).await;
        for address in &found {
            if let Some(problem) = refused(*address, &database, url.scheme() == "http") {
                return Ok(Err(problem.into()));
            }
        }
        let client = Client::builder()
            .tls_backend_preconfigured(self.tls.clone())
            .no_proxy()
            .redirect(redirect::Policy::none())
            // Only what was checked above, whatever a second lookup would say.
            .resolve_to_addrs(host, &found)
            .connect_timeout(TIMEOUT)
            .build()?;
        Ok(Ok(client))
    }
}

/// Where nobody may have the server send anything.
pub async fn database_addresses(pool: &PgPool) -> Vec<SocketAddr> {
    let options = pool.connect_options();
    let place = (options.get_host(), options.get_port());
    let found = timeout(TIMEOUT, lookup_host(place)).await;
    let found = found.ok().and_then(Result::ok);
    found.into_iter().flatten().collect()
}

pub const OLD_WORKER: &str =
    "This host needs an update first. Its worker is too old for model servers.";
const NOT_THERE: &str = "Model servers can't be at that address.";
const UNENCRYPTED: &str = "That address is on the internet, so it must start with https://. \
    Prompts and the key could be read on their way otherwise.";

/// Why nobody may point the server at this address, if so.
fn refused(at: SocketAddr, database: &[SocketAddr], unencrypted: bool) -> Option<&'static str> {
    const ITSELF: &str = "That address is the swarm server itself. If the model server runs on \
        the same computer, enter that computer's address in your network. If that computer is \
        also a host, you can reach it from there instead.";
    let ip = at.ip().to_canonical();
    if stand_ins().contains(&at) {
        None
    } else if ip.is_loopback() || ip.is_unspecified() {
        Some(ITSELF)
    } else if !may_have_model_server(ip) || database.contains(&at) {
        Some(NOT_THERE)
    } else if is_own(ip) {
        Some(ITSELF)
    } else if unencrypted && is_public(ip) {
        Some(UNENCRYPTED)
    } else {
        None
    }
}

/// Whether it belongs to this computer, or to the container that the server runs in. Only those
/// can be listened on, apart from broadcast addresses.
fn is_own(address: IpAddr) -> bool {
    UdpSocket::bind((address, 0)).is_ok()
}

/// Tests have their model servers on this computer.
#[cfg(debug_assertions)]
fn stand_ins() -> Vec<SocketAddr> {
    let listed = std::env::var("SWARM_TEST_MODEL_SERVERS").unwrap_or_default();
    listed.split(',').flat_map(str::parse).collect()
}

#[cfg(not(debug_assertions))]
fn stand_ins() -> Vec<SocketAddr> {
    Vec::new()
}

fn unreachable(address: &Url) -> String {
    not_reached("The swarm server", address)
}

fn not_reached(from: &str, address: &Url) -> String {
    let certificate = if address.scheme() == "https" {
        " Its certificate has to be one that browsers accept."
    } else {
        ""
    };
    let host = address.host_str().unwrap_or_default();
    format!("{from} can't reach {host}. Check that it runs, and its port.{certificate}")
}

struct Asked<'a> {
    way: Way<'a>,
    at: &'a At,
}

impl Asked<'_> {
    async fn list(&self) -> Told<Listing> {
        #[derive(Deserialize)]
        struct Version {
            #[serde(rename = "version")]
            _version: String,
        }
        // Others copied more of Ollama's own API, but not this.
        let version = self.ask("/api/version", None).await?;
        if version.status().is_success() && read::<Version>(version).await.is_some() {
            return self.list_ollama().await;
        }
        let answer = self.ask("/v1/models", None).await?;
        let answer = self.accepted(answer)?;
        let listed: Models = read(answer).await.ok_or(NO_LIST)?;
        Ok(Listing {
            protocol: Protocol::ChatCompletions,
            models: usable(listed.data.into_iter().map(Listed::found)),
        })
    }

    async fn list_ollama(&self) -> Told<Listing> {
        let answer = self.ask("/api/tags", None).await?;
        let answer = self.accepted(answer)?;
        let tags: Tags = read(answer).await.ok_or(NO_LIST)?;
        let found = tags.models.into_iter().map(|tag| Found {
            model: tag.name,
            runs_at: tag.remote_host.map(|host| short(&host)),
            ..Found::default()
        });
        let found = usable(found);
        let models = stream::iter(found).map(async |model| self.ask_about(model).await);
        Ok(Listing {
            protocol: Protocol::Ollama,
            models: models.buffered(MOST_AT_ONCE).collect().await,
        })
    }

    /// Only the list matters. What Ollama doesn't say here, people enter themselves.
    async fn ask_about(&self, model: Found) -> Found {
        let body = json!({ "model": model.model }).to_string();
        let Ok(answer) = self.ask("/api/show", Some(body.into())).await else {
            return model;
        };
        let about: Option<Shown> = read(answer).await;
        about.unwrap_or_default().add_to(model)
    }

    async fn ask(&self, path: &str, body: Option<Bytes>) -> Told<Response> {
        let sent = timeout(TIMEOUT, self.way.send(self.at, path, body, false)).await;
        sent.unwrap_or(Err(Problem::Silent)).map_err(|problem| {
            let from = self.at.host.as_ref().map(|host| &*host.name);
            match problem {
                Problem::Known(text) => text,
                Problem::Silent => {
                    not_reached(from.unwrap_or("The swarm server"), &self.at.address)
                }
            }
        })
    }

    fn accepted(&self, answer: Response) -> Told<Response> {
        let host = self.at.address.host_str().unwrap_or_default();
        match answer.status() {
            status if status.is_success() => Ok(answer),
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN if self.at.key.is_some() => {
                Err(format!("{host} doesn't accept this key."))
            }
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => Err(format!("{host} needs a key.")),
            StatusCode::NOT_FOUND => Err(NO_LIST.into()),
            StatusCode::LOOP_DETECTED => {
                Err("That address leads back to the swarm, and not to a model server.".into())
            }
            status if status.is_redirection() => Err(format!(
                "{host} points to another address. Enter that one instead."
            )),
            status => Err(format!(
                "{host} answered with error {}. Look at its log.",
                status.as_u16()
            )),
        }
    }
}

const NO_LIST: &str = "Something answers at that address, but it doesn't list its models. Check \
    the address, or enter a model by hand.";

async fn read<T: DeserializeOwned>(mut answer: Response) -> Option<T> {
    let mut body = Vec::new();
    while let Some(part) = answer.chunk().await.ok()? {
        body.extend(part);
        if body.len() > LONGEST_ANSWER {
            return None;
        }
    }
    serde_json::from_slice(&body).ok()
}

/// Only names that can be shown and sent back.
pub fn is_model_name(name: &str) -> bool {
    !name.trim().is_empty() && name.len() <= LONGEST_MODEL && !name.chars().any(char::is_control)
}

fn usable(found: impl Iterator<Item = Found>) -> Vec<Found> {
    let found = found.filter(|one| is_model_name(&one.model));
    let mut found: Vec<_> = found.take(MOST_MODELS).collect();
    found.sort_by_key(|one| one.model.to_lowercase());
    found.dedup_by(|a, b| a.model == b.model);
    found
}

fn short(text: &str) -> String {
    let shown = text.chars().filter(|one| !one.is_control());
    shown.take(100).collect()
}

/// What nearly everyone copied from OpenAI, with what vLLM and llama.cpp added.
#[derive(Deserialize)]
struct Models {
    data: Vec<Listed>,
}

#[derive(Deserialize)]
struct Listed {
    id: String,
    /// vLLM.
    #[serde(default)]
    max_model_len: Value,
    /// llama.cpp.
    #[serde(default)]
    meta: Value,
    #[serde(default)]
    architecture: Value,
}

impl Listed {
    fn found(self) -> Found {
        let kinds = self.architecture["input_modalities"].as_array();
        Found {
            context: tokens(&self.max_model_len).or_else(|| tokens(&self.meta["n_ctx"])),
            pictures: kinds.map(|kinds| kinds.iter().any(|kind| kind == "image")),
            model: self.id,
            ..Found::default()
        }
    }
}

#[derive(Deserialize)]
struct Tags {
    models: Vec<Tag>,
}

#[derive(Deserialize)]
struct Tag {
    name: String,
    remote_host: Option<String>,
}

#[derive(Default, Deserialize)]
struct Shown {
    capabilities: Option<Vec<String>>,
    #[serde(default)]
    model_info: Value,
    /// Only if whoever runs it chose one for all models.
    #[serde(default)]
    serving_context_length: Value,
}

impl Shown {
    fn add_to(self, found: Found) -> Found {
        let can = |what| {
            let all = self.capabilities.as_ref();
            all.map(|all| all.iter().any(|one| one == what))
        };
        let family = self.model_info["general.architecture"].as_str();
        let most = family.map(|family| &self.model_info[format!("{family}.context_length")]);
        Found {
            context: tokens(&self.serving_context_length),
            most_context: most.and_then(tokens),
            tools: can("tools"),
            pictures: can("vision"),
            ..found
        }
    }
}

fn tokens(value: &Value) -> Option<u32> {
    let tokens = u32::try_from(value.as_u64()?).ok()?;
    (tokens > 0).then_some(tokens)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_lose_what_belongs_to_a_protocol() {
        let parsed = |text| parse_address(text).map(String::from);
        for (entered, address) in [
            (" http://192.168.1.20:11434 ", "http://192.168.1.20:11434/"),
            ("http://tower:8000/v1", "http://tower:8000/"),
            ("http://tower:8000/v1/", "http://tower:8000/"),
            ("http://tower:11434/api", "http://tower:11434/"),
            ("https://ai.example/ollama/", "https://ai.example/ollama"),
            ("https://ai.example/a/v1", "https://ai.example/a"),
        ] {
            assert_eq!(parsed(entered).as_deref(), Ok(address), "{entered}");
        }
        for (entered, reason) in [
            ("", "full address"),
            ("192.168.1.20:11434", "full address"),
            ("tower", "full address"),
            ("ftp://tower", "full address"),
            ("file:///etc/passwd", "full address"),
            ("http://me:secret@tower", "password"),
            ("http://tower/?key=1", "?"),
        ] {
            assert!(parsed(entered).unwrap_err().contains(reason), "{entered}");
        }
    }

    #[test]
    fn only_whole_names_are_hidden() {
        let hide = |text: &str, name: &str| replace_name(text, name, "-");
        // OpenCode has to find these words, to shorten a conversation.
        let too_long = "This model's maximum context length is 8192 tokens. Please chain less.";
        for name in ["ai", "model", "tokens", "context"] {
            assert_eq!(hide(too_long, name), too_long, "{name}");
        }
        for (text, name, hidden) in [
            ("can't reach http://ai/v1", "ai", "can't reach http://-/v1"),
            ("host='ai', port=80", "ai", "host='-', port=80"),
            ("ai:8000 is away", "ai:8000", "- is away"),
            ("at 10.0.0.1.", "10.0.0.1", "at -."),
            ("at 10.0.0.11", "10.0.0.1", "at 10.0.0.11"),
            ("ai.home and my.ai.home", "ai.home", "- and my.ai.home"),
        ] {
            assert_eq!(hide(text, name), hidden);
        }
    }

    #[test]
    fn a_host_only_reaches_single_addresses() {
        let parsed = |text| parse_host_address(text).map(String::from);
        for (entered, address) in [
            (" 127.0.0.1:11434 ", "http://127.0.0.1:11434/"),
            ("http://localhost:8000/", "http://localhost:8000/"),
            ("[::1]:8080", "http://[::1]:8080/"),
            ("Tower.home:80", "http://tower.home/"),
            ("https://ai.example:443", "https://ai.example/"),
            ("192.168.1.20:8000", "http://192.168.1.20:8000/"),
        ] {
            assert_eq!(parsed(entered).as_deref(), Ok(address), "{entered}");
        }
        for (entered, reason) in [
            ("", "one address"),
            ("127.0.0.1", "one address"),
            ("[::1]", "one address"),
            ("https://ai.example", "one address"),
            ("127.0.0.1:8000-8010", "one address"),
            ("192.168.1.0/24", "one address"),
            ("192.168.1.0/24:80", "one address"),
            ("*.home:8000", "one address"),
            ("127.0.0.1:0", "one address"),
            ("tower:8000/v1", "one address"),
            ("me:secret@tower:8000", "one address"),
            ("ftp://tower:21", "one address"),
            ("169.254.169.254:80", "can't be at"),
            ("0.0.0.0:80", "can't be at"),
            ("1.1.1.1:80", "https://"),
        ] {
            assert!(parsed(entered).unwrap_err().contains(reason), "{entered}");
        }
    }

    #[test]
    fn some_addresses_are_never_used() {
        let database: Vec<SocketAddr> = vec!["10.9.8.7:5432".parse().unwrap()];
        let why = |at: &str, unencrypted| refused(at.parse().unwrap(), &database, unencrypted);
        for at in [
            "127.0.0.1:80",
            "[::1]:80",
            "0.0.0.0:80",
            "[::ffff:127.0.0.1]:80",
        ] {
            assert!(
                why(at, false).unwrap().contains("swarm server itself"),
                "{at}"
            );
        }
        // Also what isn't loopback but still this computer's.
        let socket = UdpSocket::bind("0.0.0.0:0").unwrap();
        // Sends nothing, and only finds out which of our addresses would.
        if socket.connect("192.0.2.1:9").is_ok() {
            let own = SocketAddr::new(socket.local_addr().unwrap().ip(), 80);
            let reason = refused(own, &database, false).unwrap();
            assert!(reason.contains("swarm server itself"), "{own}");
        }
        for at in ["169.254.169.254:80", "10.9.8.7:5432", "[fd00:ec2::254]:80"] {
            assert!(why(at, false).unwrap().contains("can't be at"), "{at}");
        }
        assert_eq!(why("10.9.8.7:8000", true), None);
        assert_eq!(why("1.1.1.1:443", false), None);
        assert!(why("1.1.1.1:80", true).unwrap().contains("https://"));
    }
}
