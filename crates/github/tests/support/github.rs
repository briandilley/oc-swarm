//! A made-up GitHub that signs people in like the real one. It has GitHub's own names, and a
//! certificate that only the tests' container accepts. Whoever uses it has to bring the connections, so
//! nothing here can ever reach the real one.

use std::{
    collections::HashMap,
    convert::Infallible,
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};

use http_body_util::{BodyExt, Full};
use hyper::{
    Method, Request, Response, StatusCode,
    body::{Bytes, Incoming},
    header::{AUTHORIZATION, CONTENT_TYPE, HOST},
    server::conn::http1,
    service::service_fn,
};
use hyper_util::rt::TokioIo;
use rcgen::{CertifiedKey, generate_simple_self_signed};
use rustls::{ServerConfig, crypto::aws_lc_rs, pki_types::PrivatePkcs8KeyDer};
use serde_json::json;
use tokio::{
    io::{AsyncRead, AsyncWrite},
    time::sleep,
};
use tokio_rustls::TlsAcceptor;

#[derive(Clone)]
pub struct GitHub {
    now: Arc<Mutex<Now>>,
    tls: TlsAcceptor,
    pub certificate: String,
}

/// What it does and has. Tests change the first part.
#[derive(Default)]
pub struct Now {
    /// Whether the person has entered the code, and said yes or no.
    pub approved: bool,
    pub denied: bool,
    /// Gives logins that never end.
    pub never_ends: bool,
    /// Answers nothing that makes sense.
    pub trouble: bool,
    /// For how many seconds a code works. Usually 900.
    pub code_lasts: Option<u32>,
    /// Who signs in next. Usually alex.
    pub who: Option<String>,
    /// How long it takes from ending the old login until the new one is on its way.
    pub slow: Duration,
    /// How long it takes to say whose login it is.
    pub slow_name: Duration,

    /// Whom each token is from that works.
    pub works: HashMap<String, String>,
    /// What renews a login, and which token that ends.
    renews: HashMap<String, String>,
    /// How many logins it has given out.
    pub given: usize,
    /// Every request, such as `POST github.com/login/device/code`.
    pub asked: Vec<String>,
    /// The rights that someone wanted.
    pub scopes: String,
}

impl GitHub {
    pub fn new() -> Self {
        let names = ["github.com", "api.github.com"].map(String::from);
        let CertifiedKey { cert, signing_key } = generate_simple_self_signed(names).unwrap();
        let key = PrivatePkcs8KeyDer::from(signing_key.serialize_der());
        let config = ServerConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![cert.der().clone()], key.into())
            .unwrap();
        Self {
            now: Arc::default(),
            tls: Arc::new(config).into(),
            certificate: cert.pem(),
        }
    }

    pub fn now(&self) -> MutexGuard<'_, Now> {
        self.now.lock().unwrap()
    }

    /// Whether GitHub accepts this token.
    pub fn accepts(&self, token: &str) -> bool {
        self.now().works.contains_key(token)
    }

    /// Answers everything on this connection. Returns which host it was for.
    pub async fn answer(&self, stream: impl AsyncRead + AsyncWrite + Unpin) -> Option<String> {
        let stream = self.tls.accept(stream).await.ok()?;
        let host = stream.get_ref().1.server_name().unwrap().to_owned();
        let service =
            service_fn(async |request| Ok::<_, Infallible>(self.give(request, &host).await));
        let _ = http1::Builder::new()
            .serve_connection(TokioIo::new(stream), service)
            .await;
        Some(host)
    }

    async fn give(&self, request: Request<Incoming>, host: &str) -> Response<Full<Bytes>> {
        assert_eq!(request.headers()[HOST], host);
        let (path, method) = (request.uri().path().to_owned(), request.method().clone());
        let by = request.headers().get(AUTHORIZATION);
        let by = by.map(|by| by.to_str().unwrap().to_owned());
        let body = request.into_body().collect().await.unwrap().to_bytes();
        let body = String::from_utf8(body.into()).unwrap();
        self.now().asked.push(format!("{method} {host}{path}"));
        if self.now().trouble {
            return text(
                StatusCode::BAD_GATEWAY,
                "text/html",
                "<h1>Unicorn!</h1>".into(),
            );
        }
        match (host, method, &*path) {
            ("github.com", Method::POST, "/login/device/code") => {
                let mut now = self.now();
                now.scopes = field(&body, "scope").unwrap();
                let lasts = now.code_lasts.unwrap_or(900);
                form(&format!(
                    "device_code=device&user_code=ABCD-1234&expires_in={lasts}&interval=1&\
                     verification_uri=https%3A%2F%2Fgithub.com%2Flogin%2Fdevice"
                ))
            }
            ("github.com", Method::POST, "/login/oauth/access_token") => self.login(&body).await,
            ("api.github.com", Method::DELETE, path) if path.ends_with("/token") => {
                // Only the app itself may do that, with its own secret.
                assert!(by.unwrap().starts_with("Basic "));
                let body: serde_json::Value = serde_json::from_str(&body).unwrap();
                let mut now = self.now();
                let token = body["access_token"].as_str().unwrap();
                if now.works.remove(token).is_none() {
                    return no(StatusCode::NOT_FOUND);
                }
                now.renews.retain(|_, of| of != token);
                text(StatusCode::NO_CONTENT, "application/json", String::new())
            }
            ("api.github.com", _, _) => {
                let slow = self.now().slow_name;
                sleep(slow).await;
                let by = by.unwrap_or_default();
                let token = by.split_once(' ').map_or("", |(_, token)| token);
                let Some(who) = self.now().works.get(token).cloned() else {
                    return no(StatusCode::UNAUTHORIZED);
                };
                let who = json!({ "data": { "viewer": { "login": who } }, "login": who, "id": 7 });
                text(StatusCode::OK, "application/json", who.to_string())
            }
            _ => no(StatusCode::NOT_FOUND),
        }
    }

    async fn login(&self, body: &str) -> Response<Full<Bytes>> {
        let (login, slow) = {
            let mut now = self.now();
            if let Some(renews) = field(body, "refresh_token") {
                // The old one is worth nothing from here on, whether the answer arrives or not.
                let Some(token) = now.renews.remove(&renews) else {
                    return form("error=bad_refresh_token");
                };
                // It may have run out before.
                let who = now.works.remove(&token).unwrap_or_else(|| "alex".into());
                (now.give(who, false), now.slow)
            } else if now.denied {
                return form("error=access_denied");
            } else if now.approved {
                let never_ends = now.never_ends;
                let who = now.who.clone().unwrap_or_else(|| "alex".into());
                (now.give(who, never_ends), Duration::ZERO)
            } else {
                return form("error=authorization_pending");
            }
        };
        sleep(slow).await;
        form(&login)
    }
}

impl Now {
    fn give(&mut self, who: String, never_ends: bool) -> String {
        self.given += 1;
        let (token, renews) = (
            format!("gho_fake{}", self.given),
            format!("ghr_fake{}", self.given),
        );
        self.works.insert(token.clone(), who);
        let login = format!(
            "access_token={token}&token_type=bearer&scope=gist%2Cread%3Aorg%2Crepo%2Cworkflow"
        );
        if never_ends {
            return login;
        }
        self.renews.insert(renews.clone(), token);
        format!("{login}&expires_in=28800&refresh_token={renews}&refresh_token_expires_in=15897600")
    }
}

/// None of what tests need has special characters, except for spaces and colons.
fn field(body: &str, name: &str) -> Option<String> {
    let mut all = body.split('&').filter_map(|one| one.split_once('='));
    let (_, value) = all.find(|(key, _)| *key == name)?;
    Some(value.replace('+', " ").replace("%3A", ":"))
}

fn form(body: &str) -> Response<Full<Bytes>> {
    let kind = "application/x-www-form-urlencoded";
    text(StatusCode::OK, kind, body.into())
}

fn no(status: StatusCode) -> Response<Full<Bytes>> {
    text(status, "application/json", r#"{"message":"No"}"#.into())
}

fn text(status: StatusCode, kind: &str, body: String) -> Response<Full<Bytes>> {
    let answer = Response::builder()
        .status(status)
        .header(CONTENT_TYPE, kind);
    answer.body(Full::new(body.into())).unwrap()
}
