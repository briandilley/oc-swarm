//! The AI services people can connect to, and how to check a key with each.

use std::{net::IpAddr, sync::Arc, time::Duration};

use anyhow::{Context, anyhow};
use reqwest::{Client, StatusCode, redirect};
use rustls::{ClientConfig, RootCertStore};
use swarm_protocol::address::is_public;
use tokio::{net::lookup_host, sync::Semaphore, time::timeout};
use url::Url;

use crate::vault::Secret;

const LONGEST_KEY: usize = 4096;
const LONGEST_ADDRESS: usize = 500;
const TIMEOUT: Duration = Duration::from_secs(15);
const MOST_CHECKS: usize = 8;
/// Some have hundreds of models and much to say about each.
const LONGEST_LIST: usize = 16 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(try_from = "String", into = "&'static str")]
pub enum Provider {
    Anthropic,
    OpenAi,
    OpenRouter,
    /// Another service that works like OpenAI's.
    Compatible,
}

impl Provider {
    pub fn key(self) -> &'static str {
        match self {
            Self::Anthropic => "anthropic",
            Self::OpenAi => "openai",
            Self::OpenRouter => "openrouter",
            Self::Compatible => "compatible",
        }
    }
}

impl From<Provider> for &'static str {
    fn from(provider: Provider) -> Self {
        provider.key()
    }
}

impl TryFrom<String> for Provider {
    type Error = String;

    fn try_from(key: String) -> Result<Self, String> {
        let all = [
            Self::Anthropic,
            Self::OpenAi,
            Self::OpenRouter,
            Self::Compatible,
        ];
        let found = all.into_iter().find(|provider| provider.key() == key);
        found.ok_or_else(|| format!("unknown provider {key}"))
    }
}

pub struct Service {
    pub provider: Provider,
    /// Only for compatible services.
    pub address: Option<Url>,
}

impl Service {
    /// Otherwise says what is wrong, in words to show the person who entered it.
    pub fn parse(provider: Provider, address: &str) -> Result<Self, &'static str> {
        let address = match provider {
            Provider::Compatible => Some(parse_address(address.trim())?),
            _ => None,
        };
        Ok(Self { provider, address })
    }

    pub fn saved(provider: String, address: Option<String>) -> anyhow::Result<Self> {
        let provider = Provider::try_from(provider).map_err(|error| anyhow!(error))?;
        let address = address.map(|address| Url::parse(&address)).transpose()?;
        Ok(Self { provider, address })
    }

    /// The only place that an agent using this service may connect to.
    pub fn destination(&self) -> anyhow::Result<String> {
        let url = self.question()?;
        let host = url.host_str().context("missing host")?;
        Ok(match url.port() {
            Some(port) => format!("{host}:{port}"),
            None => host.into(),
        })
    }

    fn list_of_models(&self) -> anyhow::Result<Url> {
        Ok(match self.provider {
            Provider::OpenRouter => Url::parse("https://openrouter.ai/api/v1/models")?,
            // It otherwise only lists the first few.
            Provider::Anthropic => Url::parse("https://api.anthropic.com/v1/models?limit=1000")?,
            _ => self.question()?,
        })
    }

    /// A free request that only succeeds with a good key.
    fn question(&self) -> anyhow::Result<Url> {
        let known = match (self.provider, &self.address) {
            (Provider::Anthropic, _) => "https://api.anthropic.com/v1/models",
            (Provider::OpenAi, _) => "https://api.openai.com/v1/models",
            // Anyone may list its models.
            (Provider::OpenRouter, _) => "https://openrouter.ai/api/v1/key",
            (Provider::Compatible, address) => {
                let address = address.as_ref().context("missing address")?;
                let address = address.as_str().trim_end_matches('/');
                return Ok(Url::parse(&format!("{address}/models"))?);
            }
        };
        Ok(Url::parse(known)?)
    }
}

/// One that an agent could use.
#[derive(Debug, PartialEq, serde::Deserialize, serde::Serialize)]
pub struct Model {
    pub id: String,
    pub name: String,
}

/// Finds the models in a service's answer. They all copied the form from OpenAI, and
/// added more to it.
fn read_models(provider: Provider, answer: &[u8]) -> Option<Vec<Model>> {
    #[derive(serde::Deserialize)]
    struct Answer {
        data: Vec<Listed>,
    }
    #[derive(serde::Deserialize)]
    struct Listed {
        id: String,
        name: Option<String>,
        display_name: Option<String>,
        supported_parameters: Option<Vec<String>>,
    }
    /// OpenAI doesn't say what its models are for.
    const OTHER_USES: [&str; 14] = [
        "audio",
        "babbage",
        "dall-e",
        "davinci",
        "embedding",
        "image",
        "instruct",
        "live",
        "moderation",
        "realtime",
        "search",
        "sora",
        "transcribe",
        "tts",
    ];
    let answer: Answer = serde_json::from_slice(answer).ok()?;
    let suits = |model: &Listed| {
        let other = provider == Provider::OpenAi
            && (model.id.starts_with("whisper")
                || OTHER_USES.iter().any(|use_| model.id.contains(use_)));
        let tools = model.supported_parameters.as_ref();
        !other && tools.is_none_or(|all| all.iter().any(|one| one == "tools"))
    };
    let models = answer.data.into_iter().filter(suits).map(|model| Model {
        name: model
            .display_name
            .or(model.name)
            .unwrap_or_else(|| model.id.clone()),
        id: model.id,
    });
    let mut models: Vec<_> = models.collect();
    models.sort_by_key(|model| model.name.to_lowercase());
    Some(models)
}

fn parse_address(text: &str) -> Result<Url, &'static str> {
    const EXAMPLE: &str = "Enter the service's full address, such as https://api.example.com/v1.";
    if text.len() > LONGEST_ADDRESS {
        return Err("That address is too long.");
    }
    let url = Url::parse(text).map_err(|_| EXAMPLE)?;
    if url.scheme() != "https" {
        return Err("The address must start with https://, to keep the key private on its way.");
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("Leave the username and password out of the address.");
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err("Leave out everything from the ? or # in the address.");
    }
    Ok(url)
}

/// Returns what is wrong with a new key.
pub fn key_problem(key: &str) -> Option<&'static str> {
    if key.is_empty() {
        Some("Enter the key.")
    } else if key.len() > LONGEST_KEY {
        Some("That key is too long.")
    } else if !key.bytes().all(|byte| byte.is_ascii_graphic()) {
        Some("A key has no spaces or special characters. Copy it again.")
    } else {
        None
    }
}

/// What a service said about a key, in words to show its owner.
#[derive(Debug, PartialEq, serde::Serialize)]
pub struct Checked {
    pub works: bool,
    pub message: String,
}

impl Checked {
    fn good(message: &str) -> Self {
        Self {
            works: true,
            message: message.into(),
        }
    }

    fn bad(message: impl Into<String>) -> Self {
        Self {
            works: false,
            message: message.into(),
        }
    }
}

/// Never connects to private addresses. People choose where compatible services
/// are, and must not reach the server's own network that way.
pub struct Checker {
    tls: ClientConfig,
    may_reach: fn(IpAddr) -> bool,
    places: Semaphore,
}

impl Checker {
    pub fn new() -> anyhow::Result<Self> {
        Self::with(public_authorities(), is_public)
    }

    /// Tests have their own authority, and nothing public to connect to.
    fn with(roots: RootCertStore, may_reach: fn(IpAddr) -> bool) -> anyhow::Result<Self> {
        Ok(Self {
            tls: trust(roots)?,
            may_reach,
            places: Semaphore::new(MOST_CHECKS),
        })
    }

    /// Without a key if the service needs none.
    pub async fn check(&self, service: &Service, key: Option<&Secret>) -> anyhow::Result<Checked> {
        let url = service.question()?;
        let Ok(_place) = self.places.try_acquire() else {
            return Ok(Checked::bad(BUSY));
        };
        let client = match self.connect(&url).await? {
            Ok(client) => client,
            Err(problem) => return Ok(Checked::bad(problem)),
        };
        let host = url.host_str().unwrap_or_default();
        let ask = async |key: Option<&Secret>| {
            let answer = ask(&client, &url, service.provider, key).await;
            answer.map(|answer| answer.status())
        };
        let Ok(status) = ask(key).await else {
            return Ok(Checked::bad(unreachable(host)));
        };
        if key.is_none() {
            return Ok(explain_without_key(status, host));
        }
        if service.provider == Provider::Compatible
            && status.is_success()
            && ask(None).await.is_ok_and(|status| status.is_success())
        {
            return Ok(Checked::good(
                "The service answers, but it does so without a key too. The key may still be wrong. \
                 If the service needs none, choose \"It needs no key\" in this connection's menu.",
            ));
        }
        Ok(explain(status, host))
    }

    /// The models that suit agents. Otherwise says why there is no list.
    pub async fn models(
        &self,
        service: &Service,
        key: Option<&Secret>,
    ) -> anyhow::Result<Result<Vec<Model>, String>> {
        let url = service.list_of_models()?;
        let Ok(_place) = self.places.try_acquire() else {
            return Ok(Err(BUSY.into()));
        };
        let client = match self.connect(&url).await? {
            Ok(client) => client,
            Err(problem) => return Ok(Err(problem)),
        };
        let host = url.host_str().unwrap_or_default();
        let Ok(mut answer) = ask(&client, &url, service.provider, key).await else {
            return Ok(Err(unreachable(host)));
        };
        if !answer.status().is_success() {
            let explained = match key {
                Some(_) => explain(answer.status(), host),
                None => explain_without_key(answer.status(), host),
            };
            return Ok(Err(explained.message));
        }
        let mut list = Vec::new();
        while let Ok(Some(part)) = answer.chunk().await {
            list.extend(part);
            if list.len() > LONGEST_LIST {
                break;
            }
        }
        let models = read_models(service.provider, &list);
        Ok(models.ok_or_else(|| format!("{host} doesn't list its models.")))
    }

    /// Prepares requests to a service, unless it is somewhere they must not go.
    async fn connect(&self, url: &Url) -> anyhow::Result<Result<Client, String>> {
        let host = url.host_str().context("missing host")?;
        // A literal IPv6 address has brackets that a lookup doesn't expect.
        let name = host.trim_matches(['[', ']']);
        let lookup = lookup_host((name, url.port_or_known_default().unwrap_or(443)));
        let Ok(Ok(found)) = timeout(TIMEOUT, lookup).await else {
            return Ok(Err(unreachable(host)));
        };
        let found: Vec<_> = found.collect();
        if found.is_empty() || !found.iter().all(|address| (self.may_reach)(address.ip())) {
            let reason = "That service is on a private network, which isn't supported yet.";
            return Ok(Err(reason.into()));
        }
        let client = Client::builder()
            .tls_backend_preconfigured(self.tls.clone())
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

pub fn public_authorities() -> RootCertStore {
    RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned())
}

fn trust(roots: RootCertStore) -> anyhow::Result<ClientConfig> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    Ok(ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_root_certificates(roots)
        .with_no_client_auth())
}

/// For services that everyone knows.
pub fn public_tls() -> anyhow::Result<ClientConfig> {
    trust(public_authorities())
}

const BUSY: &str = "The server is busy. Try again shortly.";

fn unreachable(host: &str) -> String {
    format!("The server can't reach {host}. Try again later.")
}

async fn ask(
    client: &Client,
    url: &Url,
    provider: Provider,
    key: Option<&Secret>,
) -> reqwest::Result<reqwest::Response> {
    let request = client.get(url.clone());
    let request = match (key, provider) {
        (Some(key), Provider::Anthropic) => request
            .header("x-api-key", key.reveal())
            .header("anthropic-version", "2023-06-01"),
        (Some(key), _) => request.bearer_auth(key.reveal()),
        (None, _) => request,
    };
    request.send().await
}

/// The same for a service that should need none. The rest has nothing to do with keys.
fn explain_without_key(status: StatusCode, host: &str) -> Checked {
    match status {
        status if status.is_success() => Checked::good("The service answers without a key."),
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => Checked::bad(format!(
            "{host} doesn't answer without a key. Add a new connection with one, and disconnect this one."
        )),
        StatusCode::PAYMENT_REQUIRED => Checked::bad(format!(
            "{host} wants to be paid first. See what it says there."
        )),
        StatusCode::TOO_MANY_REQUESTS => {
            Checked::bad(format!("{host} has reached a limit. Try again later."))
        }
        status => explain(status, host),
    }
}

fn explain(status: StatusCode, host: &str) -> Checked {
    match status {
        status if status.is_success() => Checked::good("The key works."),
        StatusCode::UNAUTHORIZED => Checked::bad(format!("{host} doesn't accept this key.")),
        StatusCode::FORBIDDEN => Checked::bad(format!(
            "{host} knows this key but refused the check. See what the key is allowed to do there."
        )),
        StatusCode::PAYMENT_REQUIRED => {
            Checked::bad(format!("This key has no credit left at {host}."))
        }
        StatusCode::TOO_MANY_REQUESTS => Checked::bad(format!(
            "This key reached a limit at {host}. Try again later."
        )),
        StatusCode::NOT_FOUND => Checked::bad(format!(
            "{host} answers, but not like OpenAI's service does. Check the address. It often ends in /v1."
        )),
        status if status.is_redirection() => Checked::bad(format!(
            "{host} points to another address. Enter that one instead."
        )),
        status => Checked::bad(format!(
            "{host} answered with error {}. Try again later.",
            status.as_u16()
        )),
    }
}

#[cfg(test)]
mod tests {
    use axum::{Router, http::HeaderMap, routing::get};
    use axum_server::tls_rustls::RustlsConfig;
    use rustls::pki_types::CertificateDer;

    use super::*;

    #[test]
    fn addresses_must_be_private_on_the_way_and_plain() {
        let problem = |address| Service::parse(Provider::Compatible, address).err();
        assert_eq!(problem(" https://api.example.com/v1 "), None);
        for (address, reason) in [
            ("", "full address"),
            ("api.example.com", "full address"),
            ("http://api.example.com/v1", "https://"),
            ("https://me:secret@example.com", "password"),
            ("https://example.com/v1?key=1", "?"),
        ] {
            assert!(problem(address).unwrap().contains(reason), "{address}");
        }
        // Ignored where we know the address ourselves.
        assert!(
            Service::parse(Provider::OpenAi, "http://evil.test")
                .unwrap()
                .address
                .is_none()
        );
    }

    #[test]
    fn lists_only_models_that_suit_agents() {
        let names = |provider, answer: &str| {
            let models = read_models(provider, answer.as_bytes())?;
            Some(
                models
                    .into_iter()
                    .map(|model| model.name)
                    .collect::<Vec<_>>(),
            )
        };
        let openai = r#"{"data": [{"id": "gpt-6"}, {"id": "gpt-6-realtime"}, {"id": "whisper-1"},
            {"id": "text-embedding-3"}, {"id": "gpt-5"}]}"#;
        assert_eq!(names(Provider::OpenAi, openai).unwrap(), ["gpt-5", "gpt-6"]);
        let router = r#"{"data": [
            {"id": "a/one", "name": "One", "supported_parameters": ["tools"]},
            {"id": "a/two", "name": "Two", "supported_parameters": ["seed"]}]}"#;
        assert_eq!(names(Provider::OpenRouter, router).unwrap(), ["One"]);
        let anthropic = r#"{"data": [{"id": "claude-x", "display_name": "Claude X"}]}"#;
        assert_eq!(names(Provider::Anthropic, anthropic).unwrap(), ["Claude X"]);
        assert_eq!(names(Provider::Compatible, "<html>"), None);
    }

    #[tokio::test]
    async fn checks_a_key_with_the_service() {
        let pair = rcgen::generate_simple_self_signed(["localhost".to_owned()]).unwrap();
        let certificate: CertificateDer = pair.cert.der().clone();
        let tls =
            RustlsConfig::from_der(vec![certificate.to_vec()], pair.signing_key.serialize_der());
        let models = async |headers: HeaderMap| match headers.get("authorization") {
            Some(key) if key == "Bearer good" => StatusCode::OK,
            Some(key) if key == "Bearer poor" => StatusCode::PAYMENT_REQUIRED,
            _ => StatusCode::UNAUTHORIZED,
        };
        let moved = async || {
            (
                StatusCode::FOUND,
                [("location", "https://localhost/v1/models")],
            )
        };
        let app = Router::new()
            .route("/v1/models", get(models))
            .route("/open/models", get(StatusCode::OK))
            .route("/moved/models", get(moved));
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = axum_server::from_tcp_rustls(listener, tls.await.unwrap()).unwrap();
        tokio::spawn(server.serve(app.into_make_service()));

        let mut roots = RootCertStore::empty();
        roots.add(certificate).unwrap();
        let checker = Checker::with(roots.clone(), |_| true).unwrap();
        let check = async |checker: &Checker, path: &str, key: &str| {
            let address = format!("https://localhost:{port}/{path}");
            let service = Service::parse(Provider::Compatible, &address).unwrap();
            let key = (!key.is_empty()).then(|| Secret::new(key));
            checker.check(&service, key.as_ref()).await.unwrap()
        };
        for (path, key, works, message) in [
            ("v1", "good", true, "The key works"),
            ("v1/", "good", true, "The key works"),
            ("v1", "bad", false, "doesn't accept"),
            ("v1", "poor", false, "no credit"),
            ("open", "bad", true, "choose \"It needs no key\""),
            ("open", "", true, "answers without a key"),
            ("v1", "", false, "Add a new connection with one"),
            ("moved", "", false, "another address"),
            ("moved", "good", false, "another address"),
            ("wrong", "good", false, "/v1"),
        ] {
            let checked = check(&checker, path, key).await;
            assert_eq!(checked.works, works, "{path} {key}: {checked:?}");
            assert!(
                checked.message.contains(message),
                "{path} {key}: {checked:?}"
            );
        }
        // Doesn't trust just any certificate, or connect to this computer.
        let strict = Checker::with(RootCertStore::empty(), |_| true).unwrap();
        assert!(
            check(&strict, "v1", "good")
                .await
                .message
                .contains("can't reach")
        );
        let real = Checker::with(roots, is_public).unwrap();
        assert!(
            check(&real, "v1", "good")
                .await
                .message
                .contains("private network")
        );
        for literal in ["127.0.0.1", "[::1]", "169.254.169.254", "2130706433"] {
            let service =
                Service::parse(Provider::Compatible, &format!("https://{literal}")).unwrap();
            let checked = real
                .check(&service, Some(&Secret::new("good")))
                .await
                .unwrap();
            assert!(
                checked.message.contains("private network"),
                "{literal}: {checked:?}"
            );
        }
    }
}
