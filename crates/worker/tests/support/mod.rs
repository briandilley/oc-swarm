//! What the tests of backends and of the helper have in common.
#![allow(dead_code, reason = "each test program uses only a part")]

use std::{process::Stdio, time::Duration};

use swarm_protocol::{
    SANDBOX_REQUESTS,
    streams::{self, CantOpen, Opener, Stream},
    v1::{HelperReply, HelperRequest, Run, helper_reply::Body, helper_request},
};
use swarm_worker::{
    backend::{Backend, Spec},
    docker::Docker,
};
use tokio::{process::Command, time::timeout};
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
pub struct Helper(Opener);

impl Helper {
    pub async fn connect(backend: &dyn Backend, id: &str) -> Self {
        let io = backend.connect(id).await.unwrap();
        let (opener, work) = Opener::new(io, SANDBOX_REQUESTS);
        tokio::spawn(work);
        Self(opener)
    }

    pub async fn ask(&self, request: helper_request::Body) -> Stream {
        let mut stream = self.0.open().await.unwrap();
        let request = HelperRequest {
            body: Some(request),
        };
        streams::write(&mut stream, &request).await.unwrap();
        stream
    }

    pub async fn start(&self, script: &str) -> Stream {
        let command = ["sh", "-c", script].map(String::from).into();
        let run = Run {
            command,
            ..Default::default()
        };
        self.ask(helper_request::Body::Run(run)).await
    }

    /// Runs a script to its end. Returns what it printed and its exit code.
    pub async fn shell(&self, script: &str) -> (String, String, i32) {
        let mut stream = self.start(script).await;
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
            if self.0.open().await.err() == Some(CantOpen::Closed) {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        false
    }
}

/// Returns nothing if the stream was cut off.
pub async fn reply(stream: &mut Stream) -> Option<Body> {
    let reply = timeout(Duration::from_secs(20), streams::read(stream));
    let reply: HelperReply = reply.await.unwrap().ok()?;
    reply.body
}
