//! A stand-in for a sign-in provider such as Authentik. It behaves well, until a test has it do
//! something else.

use std::sync::{Arc, Mutex};

use axum::{
    Router,
    body::Body,
    extract::State,
    http::{Method, StatusCode, Uri, header},
    response::{IntoResponse, Response},
};
use axum_server::tls_rustls::RustlsConfig;
use futures_util::stream;
use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, IsCa, KeyPair};
use serde_json::{Value, json};
use time::{Duration, OffsetDateTime};
use tokio::{net::TcpListener, task::JoinSet};

pub const CLIENT_ID: &str = "swarm-client";
pub const CLIENT_SECRET: &str = "provider-SECRET-0123456789";

#[derive(Clone, Copy)]
pub enum Certificate {
    /// From an authority that only this network knows.
    ByAuthority,
    /// Vouches for itself, like many programs make one, and has another name.
    Own,
    /// The same, but only until yesterday.
    Ended,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Does {
    Well,
    /// Sends everyone to another address.
    Moves,
    /// Never answers.
    Nothing,
    /// Never ends its answer.
    TooMuch,
    /// It is something else, such as a printer.
    Prints,
}

pub struct Provider {
    /// Exactly as it calls itself.
    pub address: String,
    /// What Alex pastes to trust it.
    pub certificate: String,
    shared: Shared,
    _service: JoinSet<()>,
}

#[derive(Clone)]
struct Shared {
    description: Arc<Mutex<Value>>,
    keys: Arc<Mutex<Value>>,
    does: Arc<Mutex<Does>>,
    asked: Arc<Mutex<Vec<String>>>,
}

impl Provider {
    pub async fn start() -> Self {
        Self::with(Certificate::ByAuthority).await
    }

    pub async fn with(certificate: Certificate) -> Self {
        let (shown, key, certificate) = make(certificate);
        let tls = RustlsConfig::from_pem(shown.into(), key.into());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = listener.local_addr().unwrap();
        let address = format!("https://{at}/application/o/swarm/");
        let shared = Shared {
            description: Arc::new(Mutex::new(describe(&address))),
            keys: Arc::new(Mutex::new(json!({ "keys": [
                { "kty": "EC", "crv": "P-256", "kid": "one", "alg": "ES256", "use": "sig" },
            ]}))),
            does: Arc::new(Mutex::new(Does::Well)),
            asked: Arc::default(),
        };
        let app = Router::new().fallback(answer).with_state(shared.clone());
        let listener = listener.into_std().unwrap();
        let server = axum_server::from_tcp_rustls(listener, tls.await.unwrap()).unwrap();
        let mut service = JoinSet::new();
        service.spawn(async { server.serve(app.into_make_service()).await.unwrap() });
        Self {
            address,
            certificate,
            shared,
            _service: service,
        }
    }

    pub fn does(&self, what: Does) {
        *self.shared.does.lock().unwrap() = what;
    }

    /// Has it say something else about itself. Without a value, it leaves that out.
    pub fn says(&self, field: &str, value: Value) {
        let mut description = self.shared.description.lock().unwrap();
        description[field] = value;
    }

    /// Everything as it was in the beginning.
    pub fn says_the_usual(&self) {
        *self.shared.description.lock().unwrap() = describe(&self.address);
    }

    pub fn has_keys(&self, keys: Value) {
        *self.shared.keys.lock().unwrap() = json!({ "keys": keys });
    }

    /// What it was asked since the last time.
    pub fn asked(&self) -> Vec<String> {
        std::mem::take(&mut self.shared.asked.lock().unwrap())
    }

    /// What Alex enters to connect it.
    pub fn settings(&self) -> Value {
        json!({
            "name": "Authentik", "address": self.address, "clientId": CLIENT_ID,
            "clientSecret": CLIENT_SECRET, "certificate": self.certificate,
        })
    }
}

fn describe(address: &str) -> Value {
    json!({
        "issuer": address,
        "authorization_endpoint": format!("{address}authorize"),
        "token_endpoint": format!("{address}token"),
        "jwks_uri": format!("{address}jwks"),
        "response_types_supported": ["code", "id_token"],
        "id_token_signing_alg_values_supported": ["ES256"],
        "token_endpoint_auth_methods_supported": ["client_secret_basic", "client_secret_post"],
    })
}

/// What the provider shows, its key, and what people trust it by.
fn make(kind: Certificate) -> (String, String, String) {
    let params = |name: &str| CertificateParams::new([name.to_owned()]).unwrap();
    let key = KeyPair::generate().unwrap();
    let mut own = params("authentik.internal");
    own.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    if let Certificate::ByAuthority = kind {
        let authority = CertifiedIssuer::self_signed(own, KeyPair::generate().unwrap()).unwrap();
        let shown = params("127.0.0.1").signed_by(&key, &authority).unwrap();
        return (shown.pem(), key.serialize_pem(), authority.pem());
    }
    let now = OffsetDateTime::now_utc();
    own.not_before = now - Duration::days(30);
    own.not_after = match kind {
        Certificate::Ended => now - Duration::days(1),
        _ => now + Duration::days(20),
    };
    let shown = own.self_signed(&key).unwrap().pem();
    (shown.clone(), key.serialize_pem(), shown)
}

async fn answer(State(shared): State<Shared>, method: Method, uri: Uri) -> Response {
    let asked = format!("{method} {}", uri.path());
    shared.asked.lock().unwrap().push(asked.clone());
    let does = *shared.does.lock().unwrap();
    let json = [(header::CONTENT_TYPE, "application/json")];
    match does {
        Does::Well => {}
        Does::Moves => {
            let to = [(header::LOCATION, "https://169.254.169.254/latest")];
            return (StatusCode::FOUND, to).into_response();
        }
        Does::Nothing => std::future::pending().await,
        Does::TooMuch => {
            let spaces = stream::repeat_with(|| Ok::<_, std::io::Error>(" ".repeat(16 * 1024)));
            return (json, Body::from_stream(spaces)).into_response();
        }
        Does::Prints => return "<html>Printer</html>".into_response(),
    }
    let answer = match asked.as_str() {
        "GET /application/o/swarm/.well-known/openid-configuration" => &shared.description,
        "GET /application/o/swarm/jwks" => &shared.keys,
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    let answer = answer.lock().unwrap().to_string();
    (json, answer).into_response()
}
