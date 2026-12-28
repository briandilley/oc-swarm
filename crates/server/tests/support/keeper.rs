//! Stands in for the container for phones: speaks its socket, and starts a stock OpenCode for each
//! person, or only writes down what would reach one.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, Mutex},
    time::Duration,
};

use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use serde_json::{Value, json};
use swarm_phones::{Answer, Ask, Password, Why, answer, asked};
use tempfile::TempDir;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, copy_bidirectional},
    net::{TcpListener, TcpStream, UnixListener, UnixStream},
    process::{Child, Command},
    sync::mpsc,
    time::{sleep, timeout},
};
use uuid::Uuid;

use super::PATIENCE;

pub const VERSION: &str = "2.6.7";
pub const PASSWORD: &str = "only the server knows this";

#[derive(Clone)]
pub struct Keeper {
    folder: Arc<TempDir>,
    inner: Arc<Mutex<Inner>>,
    serving: Arc<tokio::sync::Mutex<mpsc::UnboundedReceiver<UnixStream>>>,
}

#[derive(Default)]
struct Inner {
    /// The ports of real ones. Everyone else has one that only writes down.
    open_codes: HashMap<Uuid, u16>,
    refuses: Option<Why>,
    /// It can't delete anything.
    keeps_all: bool,
    /// What it was told to delete or to keep.
    cleared: Vec<Ask>,
    /// Says this instead of any answer.
    odd: Option<String>,
    /// Whose it was, and the whole request.
    heard: Vec<(Uuid, String)>,
    /// What the ones that only write down answer, by path.
    answers: HashMap<String, Value>,
    /// They never answer this path, and how many wait for that.
    holds: Option<String>,
    held: usize,
}

impl Keeper {
    pub fn start() -> Self {
        let folder = TempDir::new().unwrap();
        let listener = UnixListener::bind(folder.path().join("keeper.sock")).unwrap();
        let (sender, serving) = mpsc::unbounded_channel();
        let keeper = Self {
            folder: Arc::new(folder),
            inner: Arc::default(),
            serving: Arc::new(tokio::sync::Mutex::new(serving)),
        };
        let own = keeper.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let (own, sender) = (own.clone(), sender.clone());
                tokio::spawn(async move { own.hear(stream, sender).await });
            }
        });
        keeper
    }

    pub fn socket(&self) -> String {
        let socket = self.folder.path().join("keeper.sock");
        socket.to_str().unwrap().to_owned()
    }

    /// Where a person's machines have folders.
    pub fn machines(&self, person: Uuid) -> PathBuf {
        let folder = self.folder.path().canonicalize().unwrap();
        folder.join(person.to_string()).join("machines")
    }

    pub fn folder(&self, person: Uuid, machine: &str) -> String {
        let folder = self.machines(person).join(machine);
        folder.to_str().unwrap().to_owned()
    }

    async fn hear(self, mut stream: UnixStream, serving: mpsc::UnboundedSender<UnixStream>) {
        let Ok(Some(ask)) = asked(&mut stream).await else {
            return;
        };
        let odd = self.inner.lock().unwrap().odd.clone();
        if let Some(odd) = odd {
            let _ = stream.write_all(odd.as_bytes()).await;
            // As if there was more to come.
            let _ = stream.read(&mut [0]).await;
            return;
        }
        match ask {
            Ask::About => {
                let about = Answer::About {
                    open_code: VERSION.into(),
                    most: 6,
                    running: Vec::new(),
                };
                answer(&mut stream, &about).await.unwrap();
            }
            Ask::Serve => drop(serving.send(stream)),
            Ask::Open { person } => self.open(stream, person).await,
            Ask::Forget { .. } | Ask::Keep { .. } => {
                let done = {
                    let mut inner = self.inner.lock().unwrap();
                    inner.cleared.push(ask);
                    if inner.keeps_all {
                        Answer::Refused { why: Why::Broken }
                    } else {
                        Answer::Done
                    }
                };
                // The server may be stopped right now.
                let _ = answer(&mut stream, &done).await;
            }
        }
    }

    async fn open(self, mut stream: UnixStream, person: Uuid) {
        let refuses = self.inner.lock().unwrap().refuses;
        if let Some(why) = refuses {
            answer(&mut stream, &Answer::Refused { why }).await.unwrap();
            return;
        }
        let opened = Answer::Opened {
            password: Password::new(PASSWORD.into()),
            machines: self.machines(person).to_str().unwrap().to_owned(),
        };
        answer(&mut stream, &opened).await.unwrap();
        let real = self.inner.lock().unwrap().open_codes.get(&person).copied();
        if let Some(port) = real {
            let mut open_code = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
            let _ = copy_bidirectional(&mut stream, &mut open_code).await;
            return;
        }
        let Some(request) = read(&mut stream).await else {
            return;
        };
        let path = request.split([' ', '?']).nth(1).unwrap().to_owned();
        let (said, holds) = {
            let mut inner = self.inner.lock().unwrap();
            inner.heard.push((person, request));
            let holds = inner.holds.as_ref() == Some(&path);
            inner.held += usize::from(holds);
            (inner.answers.get(&path).cloned(), holds)
        };
        if holds {
            let _ = stream.read(&mut [0]).await;
            return;
        }
        if path == "/api/event" {
            let head = "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n\r\ndata: {}\n\n";
            stream.write_all(head.as_bytes()).await.unwrap();
            // Goes on until the server ends it.
            let _ = stream.read(&mut [0]).await;
            return;
        }
        let said = said.unwrap_or(json!({ "data": [] })).to_string();
        let answer = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\nset-cookie: a=b\r\n\
             access-control-allow-origin: *\r\ncontent-length: {}\r\n\r\n{said}",
            said.len()
        );
        let _ = stream.write_all(answer.as_bytes()).await;
    }

    pub fn refuse(&self, why: Option<Why>) {
        self.inner.lock().unwrap().refuses = why;
    }

    pub fn delete_nothing(&self, so: bool) {
        self.inner.lock().unwrap().keeps_all = so;
    }

    /// The next thing that it is told to delete or to keep.
    pub async fn cleared(&self) -> Ask {
        let next = async {
            loop {
                let next = {
                    let all = &mut self.inner.lock().unwrap().cleared;
                    (!all.is_empty()).then(|| all.remove(0))
                };
                match next {
                    Some(next) => return next,
                    None => sleep(Duration::from_millis(20)).await,
                }
            }
        };
        timeout(PATIENCE, next)
            .await
            .expect("it isn't told anything")
    }

    /// Whether it was told something that nobody has looked at.
    pub fn is_told_more(&self) -> bool {
        !self.inner.lock().unwrap().cleared.is_empty()
    }

    pub fn be_odd(&self, says: &str) {
        self.inner.lock().unwrap().odd = Some(says.into());
    }

    pub fn answer(&self, path: &str, answer: Value) {
        self.inner
            .lock()
            .unwrap()
            .answers
            .insert(path.into(), answer);
    }

    pub fn hold(&self, path: &str) {
        self.inner.lock().unwrap().holds = Some(path.into());
    }

    pub async fn wait_until_held(&self) {
        let held = async {
            while self.inner.lock().unwrap().held == 0 {
                sleep(Duration::from_millis(20)).await;
            }
        };
        timeout(PATIENCE, held).await.expect("nobody asked for it");
    }

    /// What has reached an OpenCode since this was asked last.
    pub fn heard(&self) -> Vec<(Uuid, String)> {
        std::mem::take(&mut self.inner.lock().unwrap().heard)
    }

    /// Connects to the server like the plugin of this person.
    pub async fn plugin(&self, person: Uuid) -> UnixStream {
        let next = async { self.serving.lock().await.recv().await.unwrap() };
        let mut stream = timeout(PATIENCE, next).await.unwrap();
        answer(&mut stream, &Answer::Asked { person })
            .await
            .unwrap();
        stream
    }

    /// Sends one request like that plugin, and returns the status and the answer. The status is 0 if
    /// the server ended the connection instead.
    pub async fn ask_server(&self, person: Uuid, method: &str, path: &str) -> (u16, String) {
        self.send_server(person, method, path, &json!({})).await
    }

    pub async fn send_server(
        &self,
        person: Uuid,
        method: &str,
        path: &str,
        body: &Value,
    ) -> (u16, String) {
        let mut stream = self.begin(person, method, path, body).await;
        let mut answer = String::new();
        let _ = timeout(PATIENCE, stream.read_to_string(&mut answer)).await;
        let status = answer
            .split(' ')
            .nth(1)
            .and_then(|status| status.parse().ok());
        (status.unwrap_or(0), answer)
    }

    /// Sends one request like that plugin, and leaves the answer to the caller.
    pub async fn begin(&self, person: Uuid, method: &str, path: &str, body: &Value) -> UnixStream {
        let mut stream = self.plugin(person).await;
        let body = body.to_string();
        let request = format!(
            "{method} /api/device{path} HTTP/1.1\r\nhost: swarm\r\nconnection: close\r\n\
             content-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
            body.len()
        );
        // The server may have ended this already.
        let _ = stream.write_all(request.as_bytes()).await;
        stream
    }

    /// Starts a stock OpenCode for a person, with a folder for each machine.
    pub async fn start_open_code(&self, person: Uuid, machines: &[&str]) -> OpenCode {
        for machine in machines {
            std::fs::create_dir_all(self.machines(person).join(machine)).unwrap();
        }
        let home = self.machines(person);
        let open_code = OpenCode::start(home.parent().unwrap(), &home.join(machines[0])).await;
        let mut inner = self.inner.lock().unwrap();
        inner.open_codes.insert(person, open_code.port);
        open_code
    }
}

/// One whole request.
async fn read(stream: &mut UnixStream) -> Option<String> {
    let mut request = String::new();
    let mut part = vec![0; 64 * 1024];
    loop {
        let read = stream.read(&mut part).await.ok().filter(|read| *read > 0)?;
        request.push_str(&String::from_utf8_lossy(&part[..read]));
        let Some((head, body)) = request.split_once("\r\n\r\n") else {
            continue;
        };
        let length = head.lines().find_map(|line| {
            line.to_lowercase()
                .strip_prefix("content-length:")?
                .trim()
                .parse()
                .ok()
        });
        if body.len() >= length.unwrap_or(0) {
            return Some(request);
        }
    }
}

/// The stock OpenCode that the plugin's tests use too, with an empty home.
pub struct OpenCode {
    _process: Child,
    port: u16,
}

impl OpenCode {
    pub async fn start(home: &Path, folder: &Path) -> Self {
        let plugin = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugin");
        let program = plugin.join("node_modules/.bin/opencode");
        let program = program
            .canonicalize()
            .expect("run npm ci in plugin first, which has a stock OpenCode");
        let free = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = free.local_addr().unwrap().port();
        drop(free);
        let process = Command::new(program)
            .args(["serve", "--hostname", "127.0.0.1", "--port"])
            .arg(port.to_string())
            .current_dir(folder)
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("HOME", home)
            .env("TMPDIR", home)
            .env("OPENCODE_PASSWORD", PASSWORD)
            // Nothing here may reach anyone.
            .env("OPENCODE_DISABLE_MODELS_FETCH", "1")
            .env("OPENCODE_DISABLE_FREE_MODELS", "1")
            .env("OPENCODE_DISABLE_AUTOUPDATE", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let open_code = Self {
            _process: process,
            port,
        };
        let ready = async {
            while open_code.get("/api/session").await.is_none() {
                sleep(Duration::from_millis(50)).await;
            }
        };
        timeout(PATIENCE, ready)
            .await
            .expect("OpenCode doesn't start");
        open_code
    }

    /// Asks it directly, as the server does.
    pub async fn get(&self, path: &str) -> Option<Value> {
        let url = format!("http://127.0.0.1:{}{path}", self.port);
        let request = reqwest::Client::new().get(url);
        let answer = request.basic_auth("opencode", Some(PASSWORD)).send().await;
        let answer = answer.ok().filter(|answer| answer.status().is_success())?;
        answer.json().await.ok()
    }

    /// Changes something there directly, which no phone may.
    pub async fn post(&self, path: &str, body: &Value) -> Value {
        let url = format!("http://127.0.0.1:{}{path}", self.port);
        let request = reqwest::Client::new().post(url).json(body);
        let request = request.basic_auth("opencode", Some(PASSWORD));
        let answer = request.send().await.unwrap();
        let (status, text) = (answer.status(), answer.text().await.unwrap());
        assert!(status.is_success(), "{path}: {status} {text}");
        serde_json::from_str(&text).unwrap()
    }

    /// Puts a session there, as the plugin does with a remote one.
    pub async fn import(&self, id: &str, folder: &str, title: &str, remote: Option<Uuid>) {
        let time = json!({ "created": 1000, "updated": 1000 });
        let zero = json!({ "read": 0, "write": 0 });
        let info = json!({
            "id": id, "projectID": "x", "title": title, "cost": 0, "time": time,
            "tokens": { "input": 0, "output": 0, "reasoning": 0, "cache": zero },
            "location": { "directory": folder },
            "metadata": { "swarm": { "remote": remote } },
        });
        let message = json!({
            "id": id.replace("ses_", "msg_"), "type": "user", "time": { "created": 1000 },
            "text": format!("{title}, please."),
        });
        let url = format!(
            "http://127.0.0.1:{}/api/experimental/session/import{}",
            self.port,
            about(folder)
        );
        let request = reqwest::Client::new()
            .post(url)
            .basic_auth("opencode", Some(PASSWORD))
            .json(&json!({ "info": info, "messages": [message] }));
        let answer = request.send().await.unwrap();
        let status = answer.status();
        assert!(
            status.is_success(),
            "{status}: {}",
            answer.text().await.unwrap()
        );
    }
}

/// Says in the address of a request which folder it is about.
pub fn about(folder: &str) -> String {
    let folder = utf8_percent_encode(folder, NON_ALPHANUMERIC);
    format!("?location%5Bdirectory%5D={folder}")
}
