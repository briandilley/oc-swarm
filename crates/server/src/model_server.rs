//! Speaks to self-hosted model servers. People choose where those are, also in the private
//! network, so this decides which addresses the server connects to at all.

use std::{
    net::{IpAddr, SocketAddr, UdpSocket},
    time::Duration,
};

use axum::body::Bytes;
use futures_util::{StreamExt, stream};
use reqwest::{Client, RequestBuilder, Response, StatusCode, header::CONTENT_TYPE, redirect};
use rustls::ClientConfig;
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use sqlx::PgPool;
use swarm_protocol::address::{is_public, may_have_model_server};
use tokio::{net::lookup_host, sync::Semaphore, time::timeout};
use url::Url;

use crate::{providers::public_tls, redact::Keys, vault::Secret};

/// Every request to a model server has this. The swarm's own server refuses it, whichever name
/// or proxy it came through, so nobody can send it to itself.
pub const MARK: &str = "x-swarm-to-model-server";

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
    tls: ClientConfig,
    places: Semaphore,
}

type Told<T> = Result<T, String>;

/// Where a model server is, and what it wants to hear.
pub struct At {
    pub address: Url,
    pub key: Option<Secret>,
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
        keys.add(self.key.iter().map(|key| Secret::new(key.reveal())));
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
    pub fn new(pool: PgPool) -> anyhow::Result<Self> {
        Ok(Self {
            pool,
            tls: public_tls()?,
            places: Semaphore::new(MOST_AT_ONCE),
        })
    }

    /// The models that a server has. Otherwise says why there is no list, to whoever manages it.
    pub async fn list(&self, at: &At) -> anyhow::Result<Told<Listing>> {
        let Ok(_place) = self.places.try_acquire() else {
            return Ok(Err("The server is busy. Try again shortly.".into()));
        };
        let client = match self.connect(&at.address).await? {
            Ok(client) => client,
            Err(problem) => return Ok(Err(problem)),
        };
        Ok(Asked { client, at }.list().await)
    }

    /// Sends a request that was checked before to a model. Returns nothing if the server can't be
    /// reached. Whoever manages it sees why on its page.
    pub async fn pass(
        &self,
        at: &At,
        protocol: Protocol,
        body: Bytes,
    ) -> anyhow::Result<Option<Response>> {
        let Ok(client) = self.connect(&at.address).await? else {
            return Ok(None);
        };
        let request = client.post(at.path(protocol.path()));
        let mut request = request.header(CONTENT_TYPE, "application/json").body(body);
        if protocol == Protocol::Messages {
            // Some gateways insist on it, and no newer one exists.
            request = request.header("anthropic-version", "2023-06-01");
        }
        Ok(marked(request, at).send().await.ok())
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
        let database = self.database().await;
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

    async fn database(&self) -> Vec<SocketAddr> {
        let options = self.pool.connect_options();
        let place = (options.get_host(), options.get_port());
        let found = timeout(TIMEOUT, lookup_host(place)).await;
        let found = found.ok().and_then(Result::ok);
        found.into_iter().flatten().collect()
    }
}

/// Why nobody may point the server at this address, if so.
fn refused(at: SocketAddr, database: &[SocketAddr], unencrypted: bool) -> Option<&'static str> {
    const ITSELF: &str = "That address is the swarm server itself. If the model server runs on \
        the same computer, enter that computer's address in your network.";
    let ip = at.ip().to_canonical();
    if stand_ins().contains(&at) {
        None
    } else if ip.is_loopback() || ip.is_unspecified() {
        Some(ITSELF)
    } else if !may_have_model_server(ip) || database.contains(&at) {
        Some("Model servers can't be at that address.")
    } else if is_own(ip) {
        Some(ITSELF)
    } else if unencrypted && is_public(ip) {
        Some(
            "That address is on the internet, so it must start with https://. Prompts and the \
             key could be read on their way otherwise.",
        )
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
    let certificate = if address.scheme() == "https" {
        " Its certificate has to be one that browsers accept."
    } else {
        ""
    };
    let host = address.host_str().unwrap_or_default();
    format!("The swarm server can't reach {host}. Check that it runs, and its port.{certificate}")
}

/// With what every request to a model server has.
fn marked(request: RequestBuilder, at: &At) -> RequestBuilder {
    let request = request.header(MARK, "1");
    match &at.key {
        Some(key) => request.bearer_auth(key.reveal()),
        None => request,
    }
}

struct Asked<'a> {
    client: Client,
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
        let version = self.send(self.get("/api/version")).await?;
        if version.status().is_success() && read::<Version>(version).await.is_some() {
            return self.list_ollama().await;
        }
        let answer = self.send(self.get("/v1/models")).await?;
        let answer = self.accepted(answer)?;
        let listed: Models = read(answer).await.ok_or(NO_LIST)?;
        Ok(Listing {
            protocol: Protocol::ChatCompletions,
            models: usable(listed.data.into_iter().map(Listed::found)),
        })
    }

    async fn list_ollama(&self) -> Told<Listing> {
        let answer = self.send(self.get("/api/tags")).await?;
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
        let request = self.client.post(self.at.path("/api/show"));
        let request = request.header(CONTENT_TYPE, "application/json").body(body);
        let Ok(answer) = self.send(request).await else {
            return model;
        };
        let about: Option<Shown> = read(answer).await;
        about.unwrap_or_default().add_to(model)
    }

    fn get(&self, path: &str) -> RequestBuilder {
        self.client.get(self.at.path(path))
    }

    async fn send(&self, request: RequestBuilder) -> Told<Response> {
        let sent = marked(request, self.at).timeout(TIMEOUT).send().await;
        sent.map_err(|_| unreachable(&self.at.address))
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
