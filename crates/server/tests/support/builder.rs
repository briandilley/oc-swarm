//! Stands in for `agent/builder.mjs`, the container beside the server, for tests about the server.
//! It says whatever a test wants, at the real socket.

use std::{
    future::pending,
    io::Write,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
};

use flate2::{Compression, write::GzEncoder};
use http_body_util::{BodyExt, Full};
use hyper::{
    Method, Request, Response, StatusCode,
    body::{Bytes, Incoming},
    client::conn::http1,
};
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use tokio::{net::UnixStream, sync::mpsc, task::JoinHandle};

/// All parts in their order.
pub const PARTS: [&str; 7] = [
    "packages", "fits", "basics", "sandbox", "claude", "chatgpt", "back",
];
const RELEASE: &str =
    "https://github.com/anomalyco/opencode/.github/workflows/release.yml@refs/heads/dev";

/// Ends its connection when it is dropped, like a container that ends. It also does that once the
/// server says that its job is over.
pub struct StandIn {
    socket: PathBuf,
    jobs: mpsc::UnboundedReceiver<Value>,
    stays: Arc<AtomicBool>,
    /// Has the connection.
    listening: JoinHandle<()>,
    pub token: String,
}

impl Drop for StandIn {
    fn drop(&mut self) {
        self.listening.abort();
    }
}

impl StandIn {
    /// `source` is that of the program in its image. Nothing if the server doesn't want it.
    pub async fn connect(socket: PathBuf, source: &str) -> Result<Self, StatusCode> {
        let hello = json!({ "version": 1, "source": source }).to_string();
        let mut answer = ask(&socket, Method::POST, "/-/job", "", hello.into()).await;
        if answer.status() != StatusCode::OK {
            return Err(answer.status());
        }
        let (job, jobs) = mpsc::unbounded_channel();
        let stays = Arc::<AtomicBool>::default();
        let is_staying = stays.clone();
        let listening = tokio::spawn(async move {
            while let Some(Ok(line)) = answer.body_mut().frame().await {
                let line: Value = serde_json::from_slice(line.data_ref().unwrap()).unwrap();
                if line["over"] == json!(true) {
                    break;
                }
                let _ = job.send(line);
            }
            drop(job);
            if is_staying.load(Relaxed) {
                pending::<()>().await;
            }
            drop(answer);
        });
        Ok(Self {
            socket,
            jobs,
            stays,
            listening,
            token: String::new(),
        })
    }

    /// Keeps its connection when its job is over, until it is dropped.
    pub fn stay(&self) {
        self.stays.store(true, Relaxed);
    }

    /// Waits for a version to build. Nothing once the job is over, or the server is gone.
    pub async fn job(&mut self) -> Option<String> {
        let job = self.jobs.recv().await?;
        self.token = job["token"].as_str().unwrap().into();
        Some(job["openCode"].as_str().unwrap().into())
    }

    pub async fn post(&self, path: &str, body: impl Into<Bytes>) -> (StatusCode, Bytes) {
        let path = format!("/-/job/{path}");
        read(ask(&self.socket, Method::POST, &path, &self.token, body.into()).await).await
    }

    /// As npm does.
    pub async fn get(&self, path: &str) -> (StatusCode, Bytes) {
        read(ask(&self.socket, Method::GET, path, "", Bytes::new()).await).await
    }

    pub async fn part(&self, part: &str, state: &str) -> StatusCode {
        let now = json!({ "part": part, "state": state });
        self.post("parts", now.to_string()).await.0
    }

    /// Brings the lock file, and says of each package that it is from OpenCode.
    pub async fn choose(&self, lock: &Value) -> StatusCode {
        let (status, to_prove) = self.post("lock", lock.to_string()).await;
        if status != StatusCode::OK {
            return status;
        }
        self.post("origins", origins(&to_prove, Some(RELEASE)))
            .await
            .0
    }

    /// Everything until the program is handed in, which has this label.
    pub async fn build(&self, lock: &Value, label: &Value) {
        assert_eq!(self.part("packages", "running").await, 204);
        assert_eq!(self.choose(lock).await, 204);
        assert_eq!(self.part("packages", "passed").await, 204);
        assert_eq!(self.part("fits", "running").await, 204);
        assert_eq!(self.post("program", program(label)).await.0, 204);
        assert_eq!(self.part("fits", "passed").await, 204);
    }

    /// Goes through these parts, and says that some of them failed.
    pub async fn go_through(&self, parts: &[&str], failing: &[&str]) {
        for part in parts {
            assert_eq!(self.part(part, "running").await, 204, "{part}");
            let state = if failing.contains(part) {
                "failed"
            } else {
                "passed"
            };
            assert_eq!(self.part(part, state).await, 204, "{part}");
        }
    }
}

/// For what the server wants to have proved.
pub fn origins(to_prove: &[u8], from: Option<&str>) -> String {
    let to_prove: Vec<Value> = serde_json::from_slice(to_prove).unwrap();
    let all = to_prove
        .iter()
        .map(|one| json!({ "name": one["name"], "number": one["number"], "from": from }));
    Value::Array(all.collect()).to_string()
}

pub fn program(label: &Value) -> Vec<u8> {
    let mut packed = GzEncoder::new(Vec::new(), Compression::fast());
    write!(packed, "// swarm-agent {label}\nconsole.log('works')\n").unwrap();
    packed.finish().unwrap()
}

async fn ask(
    socket: &PathBuf,
    method: Method,
    path: &str,
    token: &str,
    body: Bytes,
) -> Response<Incoming> {
    let stream = UnixStream::connect(socket).await.unwrap();
    let (mut sender, connection) = http1::handshake(TokioIo::new(stream)).await.unwrap();
    tokio::spawn(connection);
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .header("host", "x");
    if !token.is_empty() {
        request = request.header("swarm-job", token);
    }
    sender
        .send_request(request.body(Full::new(body)).unwrap())
        .await
        .unwrap()
}

async fn read(answer: Response<Incoming>) -> (StatusCode, Bytes) {
    let status = answer.status();
    (
        status,
        answer.into_body().collect().await.unwrap().to_bytes(),
    )
}
