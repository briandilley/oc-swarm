//! The real host worker program, and a stand-in that can misbehave.

use std::{future::pending, path::PathBuf, process::Stdio, time::Duration};

use ed25519_dalek::{Signer, SigningKey};
use futures_util::{SinkExt, StreamExt};
use prost::Message;
use serde_json::{Value, json};
use swarm_protocol::{
    HOST_QUESTIONS, HOST_REQUESTS, PROTOCOL_VERSION, WORKER_PATH, proof,
    streams::{self, End, Opener, Stream, Tunnel},
    v1::{
        FilePart, FromSandbox, Heartbeat, Login, LoginRequest, NetworkKind, ProgramStart, Sandbox,
        SandboxReport, SandboxReports, Sandboxes, ServerMessage, WantedPrograms, WorkerHello,
        WorkerMessage, rejected::Reason, sandbox::Wanted, sandbox_report::Status, server_message,
        worker_message,
    },
};
use tempfile::TempDir;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    process::{Child, Command},
    time::{interval, timeout},
};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async, tungstenite};

use super::{Output, PATIENCE, Server, backend::state_folder, browser::Browser};

/// A host's folder and the programs that use it.
pub struct TestHost {
    pub state: TempDir,
    pub settings: Vec<(String, String)>,
    pub log: Output,
}

impl TestHost {
    pub fn new() -> Self {
        Self {
            state: state_folder(),
            settings: Vec::new(),
            log: Output::default(),
        }
    }

    pub fn command(&self) -> Command {
        // `./check` builds it next to the server.
        let program =
            PathBuf::from(env!("CARGO_BIN_EXE_swarm-server")).with_file_name("swarm-worker");
        let mut command = Command::new(program);
        command
            .env_clear()
            .env("SWARM_STATE_DIR", self.state.path().join("worker"))
            // Docker only has room for some networks. Tests that need one turn this on.
            .env("SWARM_TEST_NETWORK_CHECK", "off")
            .kill_on_drop(true);
        // Where to find Docker.
        for name in ["HOME", "DOCKER_HOST"] {
            if let Some(value) = std::env::var_os(name) {
                command.env(name, value);
            }
        }
        command.envs(self.settings.iter().cloned());
        command
    }

    pub async fn join(&self, server: &str, code: &str, more: &[&str]) -> std::process::Output {
        let mut join = self
            .command()
            .args(["join", server])
            .args(more)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut input = join.stdin.take().unwrap();
        // It may refuse its arguments without reading this.
        let _ = input.write_all(format!("{code}\n").as_bytes()).await;
        drop(input);
        timeout(PATIENCE, join.wait_with_output())
            .await
            .unwrap()
            .unwrap()
    }

    /// Runs the worker and also returns its log.
    pub fn run_logged(&self) -> (Child, Output) {
        let mut worker = self
            .command()
            .arg("run")
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let log = Output::follow(worker.stderr.take().unwrap());
        (worker, log)
    }

    pub fn run(&self) -> Child {
        self.command().arg("run").spawn().unwrap()
    }
}

pub async fn signal(process: &Child, name: &str) {
    let pid = process.id().unwrap().to_string();
    let sent = Command::new("kill").args([name, &pid]).status().await;
    assert!(sent.unwrap().success());
}

/// Adds a host and returns its path.
pub async fn add_host(browser: &Browser, name: &str) -> String {
    super::browser::add(browser, "/hosts", json!({ "name": name })).await
}

pub async fn create_code(browser: &Browser, host: &str) -> String {
    let response = browser.post(&format!("{host}/code"), Value::Null).await;
    let answer = super::browser::done(response).await;
    answer["code"].as_str().unwrap().to_owned()
}

/// Adds a host, joins it and starts its worker.
pub async fn running_host(
    server: &Server,
    browser: &Browser,
    name: &str,
    settings: &[(&str, &str)],
) -> (String, TestHost, Child) {
    let path = add_host(browser, name).await;
    let code = create_code(browser, &path).await;
    let mut host = TestHost::new();
    let settings = settings.iter();
    host.settings = settings
        .map(|(name, value)| (name.to_string(), value.to_string()))
        .collect();
    let joined = host.join(&server.url, &code, &[]).await;
    assert!(joined.status.success(), "{joined:?}");
    // Joining connects for a moment too, and says nothing yet about what the host can do.
    browser.wait_until_online(&path, false).await;
    let (worker, log) = host.run_logged();
    host.log = log;
    browser.wait_until_online(&path, true).await;
    (path, host, worker)
}

/// Speaks the worker's protocol without following its rules.
pub struct FakeWorker {
    socket: WebSocketStream<MaybeTlsStream<TcpStream>>,
    pub nonce: Vec<u8>,
}

impl FakeWorker {
    pub async fn connect(server: &Server) -> Self {
        let url = server.url.replace("http://", "ws://") + WORKER_PATH;
        let (socket, _) = connect_async(url).await.unwrap();
        let mut worker = Self {
            socket,
            nonce: Vec::new(),
        };
        let Some(server_message::Body::Challenge(challenge)) = worker.receive().await else {
            panic!("no challenge");
        };
        worker.nonce = challenge.nonce;
        worker
    }

    pub fn hello(&self, key: &SigningKey, code: &str) -> WorkerHello {
        let public_key = key.verifying_key().to_bytes();
        WorkerHello {
            protocol_version: PROTOCOL_VERSION,
            worker_version: "test".into(),
            platform: "test".into(),
            public_key: public_key.into(),
            signature: key.sign(&proof(&self.nonce, &public_key)).to_bytes().into(),
            code: code.into(),
            ..Default::default()
        }
    }

    pub async fn send(&mut self, body: worker_message::Body) {
        let message = WorkerMessage { body: Some(body) };
        let frame = tungstenite::Message::Binary(message.encode_to_vec().into());
        self.socket.send(frame).await.unwrap();
    }

    /// Skips lists of sandboxes and requests to them, which can arrive at any time. Returns nothing once
    /// the server disconnects.
    pub async fn receive(&mut self) -> Option<server_message::Body> {
        loop {
            match self.next().await? {
                server_message::Body::Sandboxes(_) | server_message::Body::Tunnel(_) => {}
                body => return Some(body),
            }
        }
    }

    /// Waits until this sandbox should be like this, and then reports what became of it.
    pub async fn follow(&mut self, sandbox: &str, wanted: Wanted, status: Status) {
        let unspecified = NetworkKind::Unspecified;
        self.follow_with(sandbox, wanted, status, unspecified).await;
    }

    /// The same, and says what network it has.
    pub async fn follow_with(
        &mut self,
        sandbox: &str,
        wanted: Wanted,
        status: Status,
        network: NetworkKind,
    ) {
        let asked = async {
            loop {
                if let Some(server_message::Body::Sandboxes(list)) = self.next().await {
                    let mut all = list.sandboxes.iter();
                    if all.any(|one| one.id == sandbox && one.wanted() == wanted) {
                        return;
                    }
                }
            }
        };
        timeout(PATIENCE, asked).await.unwrap();
        let report = SandboxReport {
            id: sandbox.into(),
            status: status.into(),
            network: network.into(),
            ..Default::default()
        };
        let reports = SandboxReports {
            reports: vec![report],
            ..Default::default()
        };
        self.send(worker_message::Body::SandboxReports(reports))
            .await;
    }

    async fn next(&mut self) -> Option<server_message::Body> {
        let frame = timeout(PATIENCE, self.socket.next()).await.unwrap()?;
        let tungstenite::Message::Binary(bytes) = frame.ok()? else {
            return None;
        };
        ServerMessage::decode(bytes).unwrap().body
    }

    /// What the server says about its version when it refuses this worker.
    pub async fn version_in_refusal(&mut self, hello: WorkerHello) -> String {
        self.send(worker_message::Body::Hello(hello)).await;
        match self.receive().await.unwrap() {
            server_message::Body::Rejected(rejected) => rejected.server_version,
            other => panic!("unexpected {other:?}"),
        }
    }

    /// Says hello and returns why the server refused, if it did.
    pub async fn introduce(&mut self, hello: WorkerHello) -> Result<(), Reason> {
        self.send(worker_message::Body::Hello(hello)).await;
        match self.receive().await.unwrap() {
            server_message::Body::Welcome(_) => Ok(()),
            server_message::Body::Rejected(rejected) => Err(rejected.reason()),
            other => panic!("unexpected {other:?}"),
        }
    }

    /// Says that every sandbox is as the server wants it, and lets `handle` answer all requests
    /// to them. Goes on until it is dropped or the server disconnects.
    pub async fn serve<F>(self, handle: impl FnMut(Stream) -> F)
    where
        F: Future<Output = ()> + Send + 'static,
    {
        self.serve_while(handle, async |_| pending::<()>().await)
            .await;
    }

    /// Sends the server's models a request, and claims that it comes from this sandbox.
    pub async fn ask_models(self, sandbox: &str, request: &str) -> String {
        self.ask_models_as(sandbox, false, request).await
    }

    /// The same, or from this agent daemon.
    pub async fn ask_models_as(self, sandbox: &str, agent: bool, request: &str) -> String {
        let ask = async |opener: Opener| {
            let mut stream = opener.open().await.unwrap();
            let from = FromSandbox {
                sandbox_id: sandbox.into(),
                models: !agent,
                agent,
                program: Vec::new(),
            };
            streams::write(&mut stream, &from).await.unwrap();
            stream.write_all(request.as_bytes()).await.unwrap();
            let mut said = String::new();
            let read = timeout(PATIENCE, stream.read_to_string(&mut said));
            read.await.unwrap().unwrap();
            said
        };
        let said = self.serve_while(streams::refuse, ask).await;
        said.expect("the server disconnected")
    }

    /// The programs in the next list from the server, if it says anything about them.
    pub async fn wanted_programs(&mut self) -> Option<WantedPrograms> {
        self.list().await.programs
    }

    /// The next list from the server.
    pub async fn list(&mut self) -> Sandboxes {
        loop {
            if let server_message::Body::Sandboxes(list) = self.next().await.unwrap() {
                return list;
            }
        }
    }

    /// Asks for programs until `work` is done.
    pub async fn fetch<T>(self, work: impl AsyncFnOnce(Fetching) -> T) -> T {
        let work = async |opener: Opener| work(Fetching(opener)).await;
        let done = self.serve_while(streams::refuse, work).await;
        done.expect("the server disconnected")
    }

    /// Asks for a login, and claims that it comes from this sandbox.
    pub async fn ask_login(self, sandbox: &str, request: LoginRequest) -> Login {
        let ask = async |opener: Opener| {
            let mut stream = opener.open().await.unwrap();
            let from = FromSandbox {
                sandbox_id: sandbox.into(),
                models: false,
                agent: false,
                program: Vec::new(),
            };
            streams::write(&mut stream, &from).await.unwrap();
            streams::write(&mut stream, &request).await.unwrap();
            let answer = timeout(PATIENCE, streams::read(&mut stream));
            answer.await.unwrap().unwrap()
        };
        let login = self.serve_while(streams::refuse, ask).await;
        login.expect("the server disconnected")
    }

    async fn serve_while<F, T>(
        mut self,
        handle: impl FnMut(Stream) -> F,
        work: impl AsyncFnOnce(Opener) -> T,
    ) -> Option<T>
    where
        F: Future<Output = ()> + Send + 'static,
    {
        let (mut tunnel, io) = Tunnel::new();
        let (opener, requests) =
            streams::connect(io, End::Far(HOST_REQUESTS, HOST_QUESTIONS), handle);
        let connection = async {
            let mut heartbeat = interval(Duration::from_secs(5));
            loop {
                let answer = tokio::select! {
                    _ = heartbeat.tick() => worker_message::Body::Heartbeat(Heartbeat::default()),
                    Some(bytes) = tunnel.leaving.recv() => worker_message::Body::Tunnel(bytes.into()),
                    frame = self.socket.next() => {
                        let Some(Ok(tungstenite::Message::Binary(bytes))) = frame else {
                            return;
                        };
                        match ServerMessage::decode(bytes).unwrap().body {
                            Some(server_message::Body::Tunnel(bytes)) => {
                                let _ = tunnel.arrived.send(bytes.into());
                                continue;
                            }
                            Some(server_message::Body::Sandboxes(all)) => reports(&all.sandboxes),
                            _ => continue,
                        }
                    }
                };
                self.send(answer).await;
            }
        };
        tokio::select! {
            () = connection => None,
            () = requests => None,
            done = work(opener) => Some(done),
        }
    }
}

/// Asks the server for programs of agent daemons, as a worker does.
pub struct Fetching(Opener);

impl Fetching {
    /// Doesn't wait for the answer.
    pub async fn ask(&self, sha256: &[u8]) -> Stream {
        let mut stream = self.0.open().await.unwrap();
        let from = FromSandbox {
            program: sha256.into(),
            ..Default::default()
        };
        streams::write(&mut stream, &from).await.unwrap();
        stream
    }

    /// Returns the packed file, or why there is none.
    pub async fn read(stream: &mut Stream) -> Result<Vec<u8>, String> {
        let read = async {
            let start: ProgramStart = streams::read(stream).await.unwrap();
            if !start.problem.is_empty() {
                return Err(start.problem);
            }
            let mut all = Vec::new();
            loop {
                let part: FilePart = streams::read(stream).await.unwrap();
                assert!(part.contents.len() <= 256 * 1024);
                all.extend(part.contents);
                if part.last {
                    return Ok(all);
                }
            }
        };
        timeout(PATIENCE, read).await.unwrap()
    }
}

fn reports(all: &[Sandbox]) -> worker_message::Body {
    let report = |one: &Sandbox| SandboxReport {
        id: one.id.clone(),
        status: match one.wanted() {
            Wanted::Running => Status::Running,
            Wanted::Deleted => Status::Gone,
            _ => Status::Stopped,
        }
        .into(),
        ..Default::default()
    };
    worker_message::Body::SandboxReports(SandboxReports {
        reports: all.iter().map(report).collect(),
        ..Default::default()
    })
}
