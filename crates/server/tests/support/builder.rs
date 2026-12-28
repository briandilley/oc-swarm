//! Stands in for `agent/builder.mjs`, the container beside the server, for tests about the server.
//! It says whatever a test wants, at the real socket.

use std::{io::Write, path::PathBuf};

use flate2::{Compression, write::GzEncoder};
use http_body_util::{BodyExt, Full};
use hyper::{
    Method, Request, Response, StatusCode,
    body::{Bytes, Incoming},
    client::conn::http1,
};
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use tokio::net::UnixStream;

/// All parts in their order.
pub const PARTS: [&str; 7] = [
    "packages", "fits", "basics", "sandbox", "claude", "chatgpt", "back",
];
const RELEASE: &str =
    "https://github.com/anomalyco/opencode/.github/workflows/release.yml@refs/heads/dev";

/// Ends its connection when it is dropped, like a container that ends.
pub struct StandIn {
    socket: PathBuf,
    answer: Response<Incoming>,
    pub token: String,
}

impl StandIn {
    /// `source` is that of the program in its image. Nothing if the server doesn't want it.
    pub async fn connect(socket: PathBuf, source: &str) -> Result<Self, StatusCode> {
        let hello = json!({ "version": 1, "source": source }).to_string();
        let answer = ask(&socket, Method::POST, "/-/job", "", hello.into()).await;
        if answer.status() != StatusCode::OK {
            return Err(answer.status());
        }
        Ok(Self {
            socket,
            answer,
            token: String::new(),
        })
    }

    /// Waits for a version to build. Nothing once the server has ended the connection.
    pub async fn job(&mut self) -> Option<String> {
        let line = self.answer.body_mut().frame().await?.ok()?;
        let job: Value = serde_json::from_slice(line.data_ref()?).unwrap();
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
