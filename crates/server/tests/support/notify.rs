//! Stands in for the service of the app's maker, which passes notifications on to phones, and for
//! the part of the app that opens them. Both are written from the source of the real ones.

use std::sync::{Arc, Mutex};

use aws_lc_rs::{
    aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey},
    agreement::{ECDH_P256, PrivateKey, UnparsedPublicKey, agree},
    hkdf::{HKDF_SHA256, Salt},
};
use base64::{Engine, prelude::BASE64_STANDARD};
use reqwest::{Method, Response, StatusCode};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    task::JoinSet,
    time::{Duration, Instant, sleep},
};
use uuid::Uuid;

use super::{browser::done, phone::Phone};

/// The setting that has a build for tests send notifications here.
pub const SETTING: &str = "SWARM_TEST_NOTIFY";
/// What phones name. Nothing here ever connects to it.
pub const REAL: &str = "https://opencode-notify-relay.anomalyco.workers.dev/v2/notify/";
const CONTEXT: &str = "OpenCode mobile notifications v2";

pub struct Service {
    pub address: String,
    heard: Arc<Mutex<Vec<String>>>,
    says: Arc<Mutex<Says>>,
    _tasks: JoinSet<()>,
}

#[derive(Clone, Copy)]
pub enum Says {
    Status(u16),
    /// To another place on this same stand-in.
    Elsewhere,
    /// That it worked, and then more without an end.
    NoEnd,
}

impl Service {
    pub async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let heard = Arc::new(Mutex::new(Vec::new()));
        let says = Arc::new(Mutex::new(Says::Status(202)));
        let mut tasks = JoinSet::new();
        let (all, now) = (heard.clone(), says.clone());
        tasks.spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                tokio::spawn(hear(stream, all.clone(), now.clone()));
            }
        });
        Self {
            address,
            heard,
            says,
            _tasks: tasks,
        }
    }

    pub fn say(&self, says: Says) {
        *self.says.lock().unwrap() = says;
    }

    /// Every byte of each request since this was asked last.
    pub fn heard(&self) -> Vec<String> {
        std::mem::take(&mut self.heard.lock().unwrap())
    }

    /// Waits for this many requests, and returns them.
    pub async fn wait_for(&self, count: usize) -> Vec<String> {
        let late = Instant::now() + Duration::from_secs(30);
        while self.heard.lock().unwrap().len() < count {
            assert!(Instant::now() < late, "only {:?} came", self.heard());
            sleep(Duration::from_millis(50)).await;
        }
        let heard = self.heard();
        assert_eq!(heard.len(), count, "{heard:?}");
        heard
    }

    pub async fn stays_quiet(&self, seconds: u64) {
        sleep(Duration::from_secs(seconds)).await;
        assert_eq!(self.heard(), [""; 0]);
    }
}

async fn hear(mut stream: TcpStream, all: Arc<Mutex<Vec<String>>>, says: Arc<Mutex<Says>>) {
    // A connection can bring several.
    loop {
        let mut request = String::new();
        let mut part = vec![0; 1 << 14];
        loop {
            let Some(read) = stream.read(&mut part).await.ok().filter(|read| *read > 0) else {
                return;
            };
            request.push_str(std::str::from_utf8(&part[..read]).unwrap());
            let Some((head, body)) = request.split_once("\r\n\r\n") else {
                continue;
            };
            let length = head
                .lines()
                .find_map(|line| line.strip_prefix("content-length: "));
            if body.len() >= length.unwrap().parse().unwrap() {
                break;
            }
        }
        all.lock().unwrap().push(request);
        let says = *says.lock().unwrap();
        let head = match says {
            Says::Status(status) => format!("HTTP/1.1 {status} X\r\ncontent-length: 0\r\n\r\n"),
            Says::Elsewhere => {
                "HTTP/1.1 307 X\r\nlocation: /elsewhere\r\ncontent-length: 0\r\n\r\n".to_owned()
            }
            Says::NoEnd => "HTTP/1.1 202 X\r\ncontent-type: text/plain\r\n\r\n".to_owned(),
        };
        let mut sent = stream.write_all(head.as_bytes()).await;
        while matches!(says, Says::NoEnd) && sent.is_ok() {
            sent = stream.write_all(&[b'x'; 1 << 14]).await;
        }
        if sent.is_err() {
            return;
        }
    }
}

/// What the app keeps to open notifications of one computer.
pub struct Pair {
    pub id: String,
    /// What the service gave the phone for its address. Only the service could read a real one.
    pub sealed: String,
    own: Arc<PrivateKey>,
    key: Option<LessSafeKey>,
}

impl Pair {
    pub fn new() -> Self {
        Self {
            id: Uuid::new_v4().to_string(),
            sealed: format!("sealed-{}", Uuid::new_v4()),
            own: Arc::new(PrivateKey::generate(&ECDH_P256).unwrap()),
            key: None,
        }
    }

    /// With the server, as the app does it.
    pub async fn with(phone: &Phone) -> Self {
        let mut pair = Self::new();
        let answer = done(pair.ask(phone, &pair.wanted()).await).await;
        pair.finish(&answer);
        pair
    }

    /// The same phone, once someone else uses the swarm on it. The app keeps all but the server's key.
    pub async fn taken_over(&self, phone: &Phone) -> Self {
        let answer = done(self.ask(phone, &self.wanted()).await).await;
        let mut pair = Self {
            id: self.id.clone(),
            sealed: self.sealed.clone(),
            own: self.own.clone(),
            key: None,
        };
        pair.finish(&answer);
        pair
    }

    /// The same on an Android phone, which wants to hear of all sessions or only of questions.
    pub async fn on_android(phone: &Phone, level: &str) -> Self {
        let mut pair = Self::new();
        pair.register(phone, level).await;
        pair
    }

    /// Android also does this again every day, and when its person chooses another level.
    pub async fn register(&mut self, phone: &Phone, level: &str) {
        let wanted = self.wanted_on_android(level);
        let answer = done(self.ask_on_android(phone, &wanted).await).await;
        self.finish(&json!({ "output": answer["data"] }));
    }

    pub fn wanted_on_android(&self, level: &str) -> Value {
        json!({ "callbackURL": self.address(), "expiresAt": 4_000_000_000_000_u64,
            "publicKey": self.wanted()["publicKey"], "platform": "android", "name": "Pixel 12",
            "settings": { "default": level } })
    }

    pub async fn ask_on_android(&self, phone: &Phone, wanted: &Value) -> Response {
        phone.send(Method::PUT, &self.registered(), wanted).await
    }

    fn registered(&self) -> String {
        format!("/api/experimental/push/device/{}", self.id)
    }

    /// Someone turned notifications off in the app, or removed the swarm there.
    pub async fn unregister(&self, phone: &Phone) {
        let request = phone.request(Method::DELETE, &self.registered());
        let answer = request.send().await.unwrap();
        assert_eq!(answer.status(), StatusCode::NO_CONTENT);
    }

    pub async fn mute(&self, phone: &Phone, session: &str) -> StatusCode {
        let path = format!("{}/session/{session}", self.registered());
        let muted = json!({ "level": "none" });
        phone.send(Method::PUT, &path, &muted).await.status()
    }

    pub async fn unmute(&self, phone: &Phone, session: &str) {
        let path = format!("{}/session/{session}", self.registered());
        let answer = phone.request(Method::DELETE, &path).send().await.unwrap();
        assert_eq!(answer.status(), StatusCode::NO_CONTENT);
    }

    pub fn address(&self) -> String {
        format!("{REAL}{}", self.sealed)
    }

    pub fn wanted(&self) -> Value {
        let public = BASE64_STANDARD.encode(self.own.compute_public_key().unwrap());
        json!({ "callbackURL": self.address(), "ref": self.id, "publicKey": public })
    }

    pub async fn ask(&self, phone: &Phone, wanted: &Value) -> Response {
        let path = "/api/rpc/mobile-notifications/pair";
        let body = json!({ "input": wanted });
        phone.send(Method::POST, path, &body).await
    }

    pub fn finish(&mut self, answer: &Value) {
        let theirs = answer["output"]["publicKey"].as_str().unwrap();
        let theirs = BASE64_STANDARD.decode(theirs).unwrap();
        assert_eq!((theirs.len(), theirs[0]), (65, 4));
        let mut key = [0; 32];
        let theirs = UnparsedPublicKey::new(&ECDH_P256, theirs);
        agree(&self.own, theirs, (), |shared| {
            let salt = Salt::new(HKDF_SHA256, self.id.as_bytes());
            let made = salt.extract(shared);
            let context = [CONTEXT.as_bytes()];
            let made = made.expand(&context, HKDF_SHA256);
            made.and_then(|made| made.fill(&mut key)).map_err(drop)
        })
        .unwrap();
        self.key = Some(LessSafeKey::new(
            UnboundKey::new(&AES_256_GCM, &key).unwrap(),
        ));
    }

    /// Whether the service would pass this on to this phone.
    pub fn is_for(&self, request: &str) -> bool {
        request.starts_with(&format!("POST /v2/notify/{} HTTP/1.1\r\n", self.sealed))
    }

    /// What the app would show, or nothing if it can't open the box.
    pub fn open(&self, request: &str) -> Option<Value> {
        let (_, body) = request.split_once("\r\n\r\n").unwrap();
        let body: Value = serde_json::from_str(body).unwrap();
        assert_eq!(body.as_object().unwrap().len(), 1, "{body}");
        let mut sealed = BASE64_STANDARD
            .decode(body["box"].as_str().unwrap())
            .unwrap();
        // The app looks at no others.
        assert!((29..=2700).contains(&sealed.len()));
        let (nonce, text) = sealed.split_at_mut(12);
        let nonce = Nonce::try_assume_unique_for_key(nonce).unwrap();
        let about = Aad::from(format!("{CONTEXT}:{}", self.id));
        let text = self
            .key
            .as_ref()
            .unwrap()
            .open_in_place(nonce, about, text)
            .ok()?;
        Some(serde_json::from_slice(text).unwrap())
    }

    /// Sends a prompt as the app does if this phone should hear how it goes on.
    pub async fn prompt(&self, phone: &Phone, session: &str) {
        let notes = json!({ "notification": { "callbackURL": self.address() } });
        let body = json!({ "text": "Go on", "metadata": notes });
        let path = format!("/api/session/{session}/prompt");
        let answer = phone.send(Method::POST, &path, &body).await;
        assert_eq!(answer.status(), StatusCode::OK);
    }

    /// "Always Notify" in the app.
    pub async fn always(&self, phone: &Phone, session: &str, on: bool) {
        let mut notes = json!({ "swarm": { "remote": "x" } });
        if on {
            notes["notification"] = json!({ "always": true, "callbackURL": self.address() });
        }
        let path = format!("/api/session/{session}");
        let body = json!({ "metadata": notes });
        let answer = phone.send(Method::PATCH, &path, &body).await;
        assert_eq!(answer.status(), StatusCode::NO_CONTENT);
    }
}
