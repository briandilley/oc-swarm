//! What the tests of backends and of the helper have in common.
#![allow(dead_code, reason = "each test program uses only a part")]

use std::{process::Stdio, time::Duration};

use swarm_protocol::{
    SANDBOX_CONNECTIONS, SANDBOX_REQUESTS,
    streams::{self, End, Opener, Stream},
    v1::{HelperReply, HelperRequest, Run, helper_reply::Body, helper_request},
};
use swarm_worker::{
    agents::Program,
    backend::{Backend, Spec},
    docker::Docker,
};
use tokio::{process::Command, task::JoinSet, time::timeout};
use uuid::Uuid;

pub const IMAGE: &str = "alpine:3.20";

pub fn spec(image: &str) -> Spec {
    Spec {
        id: Uuid::new_v4().to_string(),
        owner: "riley".into(),
        machine: "linux".into(),
        image: image.into(),
        cpu_millis: 500,
        memory_mb: 128,
    }
}

/// For tests without agent daemons.
pub fn no_agents() -> Program {
    Program {
        folders: Vec::new(),
    }
}

/// Docker on behalf of a host that only this test uses.
pub struct TestDocker {
    pub host: String,
    pub backend: Docker,
}

impl TestDocker {
    pub fn new() -> Self {
        let host = format!("test-{}", Uuid::new_v4());
        let helpers = concat!(env!("CARGO_MANIFEST_DIR"), "/../../target/sandbox");
        let backend = Docker::new(&host, vec![helpers.into()]);
        Self { host, backend }
    }

    /// Runs a command in a sandbox, the way an attacker inside it could.
    pub async fn inside(&self, id: &str, script: &str) -> String {
        let output = Command::new("docker")
            .args(["exec", &format!("swarm-{id}"), "sh", "-c", script])
            .output()
            .await
            .unwrap();
        String::from_utf8([output.stdout, output.stderr].concat())
            .unwrap()
            .trim()
            .to_owned()
    }
}

impl Drop for TestDocker {
    fn drop(&mut self) {
        let list = format!("docker ps -aq --filter label=swarm.host={}", self.host);
        std::process::Command::new("sh")
            .args(["-c", &format!("{list} | xargs docker rm -f")])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap();
    }
}

/// A connection to the helper in a sandbox.
pub struct Helper(Opener, JoinSet<()>);

impl Helper {
    pub async fn connect(backend: &dyn Backend, id: &str) -> Self {
        let io = backend.connect(id).await.unwrap();
        let end = End::Near(SANDBOX_REQUESTS, SANDBOX_CONNECTIONS);
        let (opener, work) = streams::connect(io, end, streams::refuse);
        let mut tasks = JoinSet::new();
        tasks.spawn(work);
        Self(opener, tasks)
    }

    pub async fn ask(&self, request: helper_request::Body) -> Stream {
        let mut stream = self.0.open().await.unwrap();
        send(&mut stream, request).await;
        stream
    }

    pub async fn start(&self, script: &str) -> Stream {
        self.ask(shell(script)).await
    }

    /// Runs a script to its end. Returns what it printed and its exit code.
    pub async fn shell(&self, script: &str) -> (String, String, i32) {
        Self::finish(self.0.open().await.unwrap(), script).await
    }

    pub async fn finish(mut stream: Stream, script: &str) -> (String, String, i32) {
        send(&mut stream, shell(script)).await;
        Self::rest(stream).await
    }

    /// Everything a command still prints, and its exit code.
    pub async fn rest(mut stream: Stream) -> (String, String, i32) {
        let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
        let text = |bytes| String::from_utf8(bytes).unwrap();
        loop {
            match reply(&mut stream).await {
                Some(Body::Stdout(bytes)) => stdout.extend(bytes),
                Some(Body::Stderr(bytes)) => stderr.extend(bytes),
                Some(Body::Exit(code)) => return (text(stdout), text(stderr), code),
                other => panic!("{other:?}"),
            }
        }
    }

    pub async fn has_ended(&self) -> bool {
        for _ in 0..100 {
            if self.0.is_closed() {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        false
    }
}

async fn send(stream: &mut Stream, request: helper_request::Body) {
    let request = HelperRequest {
        body: Some(request),
    };
    streams::write(stream, &request).await.unwrap();
}

fn shell(script: &str) -> helper_request::Body {
    helper_request::Body::Run(Run {
        command: ["sh", "-c", script].map(String::from).into(),
        ..Default::default()
    })
}

/// Returns nothing if the stream was cut off.
pub async fn reply(stream: &mut Stream) -> Option<Body> {
    let reply = timeout(Duration::from_secs(20), streams::read(stream));
    let reply: HelperReply = reply.await.unwrap().ok()?;
    reply.body
}
