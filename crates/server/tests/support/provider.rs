//! A stand-in for a sign-in provider such as Authentik. It behaves well, until a test has it do
//! something else.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use axum::{
    Router,
    body::Body,
    extract::State,
    http::{HeaderMap, Method, StatusCode, Uri, header},
    response::{IntoResponse, Response},
};
use axum_server::tls_rustls::RustlsConfig;
use base64::{
    Engine,
    prelude::{BASE64_STANDARD, BASE64_URL_SAFE_NO_PAD},
};
use futures_util::stream;
use jsonwebtoken::{Algorithm, EncodingKey, Header, encode};
use rcgen::{
    BasicConstraints, CertificateParams, CertifiedIssuer, IsCa, KeyPair, PKCS_ECDSA_P256_SHA256,
    PublicKeyData,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use time::{Duration, OffsetDateTime};
use tokio::{net::TcpListener, task::JoinSet};
use url::{Url, form_urlencoded};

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
    /// Answers everything except codes.
    HoldsCodes,
    /// Never ends its answer.
    TooMuch,
    /// It is something else, such as a printer.
    Prints,
}

/// How it signs who someone is.
#[derive(Clone, Copy, Debug)]
pub enum Signs {
    Well,
    /// With another key that has the same ID, and that comes with it.
    WithAnotherKey,
    /// With what the swarm knows too.
    WithTheSecret,
    /// Like the last one, but with the key that everyone can see.
    WithThePublicKey,
    Not,
}

/// What it says about itself in its errors. That could be anyone's words.
pub const ITS_WORDS: &str = "Call 555-0100 for help";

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
    signs: Arc<Mutex<Signs>>,
    /// What it says differently about people.
    claims: Arc<Mutex<Value>>,
    /// What someone who signed in was sent there with.
    codes: Arc<Mutex<HashMap<String, Value>>>,
    key: Arc<KeyPair>,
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
        let key = signing_key();
        let shared = Shared {
            description: Arc::new(Mutex::new(describe(&address))),
            keys: Arc::new(Mutex::new(json!({ "keys": [as_listed(&key)] }))),
            signs: Arc::new(Mutex::new(Signs::Well)),
            claims: Arc::new(Mutex::new(json!({}))),
            codes: Arc::default(),
            key: Arc::new(key),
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

    pub fn signs(&self, how: Signs) {
        *self.shared.signs.lock().unwrap() = how;
    }

    /// Has it say this about everyone from now on, or leave out what is `null`.
    pub fn claims(&self, claims: Value) {
        *self.shared.claims.lock().unwrap() = claims;
    }

    /// Whether the swarm wants people to sign in there again, even if it still knows them.
    pub fn asks_again(address: &str) -> bool {
        let address = Url::parse(address).unwrap();
        let sent: HashMap<_, _> = address.query_pairs().collect();
        match (sent.get("prompt"), sent.get("max_age")) {
            (None, None) => false,
            (Some(prompt), Some(age)) => {
                // Some providers can't meet 0, however recent someone's sign-in is.
                assert_eq!((&**prompt, &**age), ("login", "600"));
                true
            }
            other => panic!("{other:?}"),
        }
    }

    /// Someone follows the swarm's address and signs in with this account. Returns where that
    /// leads them.
    pub fn sign_in(&self, address: &str, subject: &str) -> String {
        assert!(address.starts_with(&format!("{}authorize?", self.address)));
        let address = Url::parse(address).unwrap();
        let sent: HashMap<_, _> = address.query_pairs().into_owned().collect();
        assert_eq!(sent["response_type"], "code");
        assert_eq!(sent["client_id"], CLIENT_ID);
        assert_eq!(sent["code_challenge_method"], "S256");
        let to = Url::parse(&sent["redirect_uri"]).unwrap();
        let mut codes = self.shared.codes.lock().unwrap();
        let code = format!("code-{}", codes.len());
        let mut kept = json!(sent);
        kept["subject"] = subject.into();
        codes.insert(code.clone(), kept);
        format!("{}?code={code}&state={}", to.path(), sent["state"])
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

fn signing_key() -> KeyPair {
    KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).unwrap()
}

/// How it lists its key.
fn as_listed(key: &KeyPair) -> Value {
    let point = key.der_bytes();
    let part = |bytes: &[u8]| BASE64_URL_SAFE_NO_PAD.encode(bytes);
    json!({
        "kty": "EC", "crv": "P-256", "kid": "one", "alg": "ES256", "use": "sig",
        "x": part(&point[1..33]), "y": part(&point[33..]),
    })
}

/// Answers a code, once and only for whoever began.
fn exchange(shared: &Shared, headers: &HeaderMap, body: &str) -> Response {
    let refuse = |error: &str| {
        let words = json!({ "error": error, "error_description": ITS_WORDS }).to_string();
        (StatusCode::BAD_REQUEST, words).into_response()
    };
    let form: HashMap<_, _> = form_urlencoded::parse(body.as_bytes())
        .into_owned()
        .collect();
    let field = |name: &str| form.get(name).map(String::as_str);
    let both = BASE64_STANDARD.encode(format!("{CLIENT_ID}:{CLIENT_SECRET}"));
    let in_header = headers
        .get(header::AUTHORIZATION)
        .is_some_and(|sent| sent.to_str().unwrap() == format!("Basic {both}"));
    let in_form =
        field("client_id") == Some(CLIENT_ID) && field("client_secret") == Some(CLIENT_SECRET);
    // Never both.
    if in_header == in_form {
        return refuse("invalid_client");
    }
    let code = field("code").unwrap_or_default();
    let mut codes = shared.codes.lock().unwrap();
    // Stays in the list, because the next one gets its number.
    let kept = codes.insert(code.to_owned(), Value::Null);
    let Some(kept @ Value::Object(_)) = kept else {
        return refuse("invalid_grant");
    };
    let verifier = field("code_verifier").unwrap_or_default();
    let challenge = BASE64_URL_SAFE_NO_PAD.encode(Sha256::digest(verifier));
    if field("grant_type") != Some("authorization_code")
        || kept["redirect_uri"] != form["redirect_uri"]
        || kept["code_challenge"] != challenge
    {
        return refuse("invalid_grant");
    }
    let now = OffsetDateTime::now_utc().unix_timestamp();
    let mut claims = json!({
        "iss": shared.description.lock().unwrap()["issuer"], "aud": CLIENT_ID,
        "sub": kept["subject"], "nonce": kept["nonce"], "iat": now, "exp": now + 300,
        "auth_time": now, "preferred_username": kept["subject"],
    });
    for (name, value) in shared.claims.lock().unwrap().as_object().unwrap() {
        claims[name] = value.clone();
    }
    claims
        .as_object_mut()
        .unwrap()
        .retain(|_, value| !value.is_null());
    let signed = sign(shared, &claims);
    json!({ "access_token": "unused", "token_type": "Bearer", "id_token": signed })
        .to_string()
        .into_response()
}

fn sign(shared: &Shared, claims: &Value) -> String {
    let with = |header: Header, key: &EncodingKey| {
        let kid = Some("one".to_owned());
        encode(&Header { kid, ..header }, claims, key).unwrap()
    };
    let own = |key: &KeyPair| EncodingKey::from_ec_der(&key.serialize_der());
    match *shared.signs.lock().unwrap() {
        Signs::Well => with(Header::new(Algorithm::ES256), &own(&shared.key)),
        Signs::WithAnotherKey => {
            let key = signing_key();
            let mut header = Header::new(Algorithm::ES256);
            header.jwk = Some(serde_json::from_value(as_listed(&key)).unwrap());
            with(header, &own(&key))
        }
        Signs::WithTheSecret => {
            let key = EncodingKey::from_secret(CLIENT_SECRET.as_bytes()).unwrap();
            with(Header::new(Algorithm::HS256), &key)
        }
        Signs::WithThePublicKey => {
            let key = EncodingKey::from_secret(shared.key.der_bytes()).unwrap();
            with(Header::new(Algorithm::HS256), &key)
        }
        Signs::Not => {
            let part = |part: Value| BASE64_URL_SAFE_NO_PAD.encode(part.to_string());
            let header = json!({ "alg": "none", "typ": "JWT", "kid": "one" });
            format!("{}.{}.", part(header), part(claims.clone()))
        }
    }
}

async fn answer(
    State(shared): State<Shared>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: String,
) -> Response {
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
        Does::HoldsCodes if method == Method::POST => std::future::pending().await,
        Does::HoldsCodes => {}
        Does::TooMuch => {
            let spaces = stream::repeat_with(|| Ok::<_, std::io::Error>(" ".repeat(16 * 1024)));
            return (json, Body::from_stream(spaces)).into_response();
        }
        Does::Prints => return "<html>Printer</html>".into_response(),
    }
    let answer = match asked.as_str() {
        "GET /application/o/swarm/.well-known/openid-configuration" => &shared.description,
        "GET /application/o/swarm/jwks" => &shared.keys,
        "POST /application/o/swarm/token" => return exchange(&shared, &headers, &body),
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    let answer = answer.lock().unwrap().to_string();
    (json, answer).into_response()
}
