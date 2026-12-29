//! Ports inside real sandboxes, the way the server uses them.

mod support;

use std::time::Duration;

use support::{HAS_IPV6, Helper, TestSandboxes, on_the_host, reply};
use swarm_protocol::v1::{
    Connect, ListPorts, Port, Ports, helper_reply::Body, helper_request::Body as Request,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    time::{sleep, timeout},
};

/// Longer than a sandbox takes to start or end a small program.
const PATIENCE: Duration = Duration::from_secs(10);

struct Sandbox {
    helper: Helper,
    _sandboxes: TestSandboxes,
}

impl Sandbox {
    async fn new() -> Self {
        let sandboxes = TestSandboxes::new();
        let sandbox = sandboxes.spec();
        sandboxes.backend.create(&sandbox).await.unwrap();
        let helper = Helper::connect(&*sandboxes.backend, &sandbox.id).await;
        Self {
            helper,
            _sandboxes: sandboxes,
        }
    }

    async fn list(&self) -> Ports {
        let mut stream = self.helper.ask(Request::ListPorts(ListPorts {})).await;
        match reply(&mut stream).await {
            Some(Body::Ports(all)) => all,
            other => panic!("{other:?}"),
        }
    }

    async fn ports(&self) -> Vec<Port> {
        self.list().await.ports
    }

    async fn wait_for(&self, expected: &[u32]) -> Vec<Port> {
        let mut ports = Vec::new();
        let wait = async {
            loop {
                ports = self.ports().await;
                if ports
                    .iter()
                    .map(|port| port.number)
                    .eq(expected.iter().copied())
                {
                    break;
                }
                sleep(Duration::from_millis(50)).await;
            }
        };
        let waited = timeout(PATIENCE, wait).await;
        assert!(waited.is_ok(), "never {expected:?}, but {ports:?}");
        ports
    }

    /// What a program there answers to a line.
    async fn says(&self, port: u32) -> String {
        let mut stream = self.helper.ask(Request::Connect(Connect { port })).await;
        assert!(matches!(reply(&mut stream).await, Some(Body::Done(_))));
        stream.write_all(b"riley\n").await.unwrap();
        stream.flush().await.unwrap();
        let mut answer = String::new();
        stream.read_to_string(&mut answer).await.unwrap();
        answer
    }
}

/// A program that greets everyone who connects to it.
fn greet(address: &str, port: u32) -> String {
    format!("exec nc -lk -s {address} -p {port} -e sh -c 'read line; echo \"hello $line\"'")
}

#[tokio::test]
async fn lists_what_can_be_reached_and_connects_to_it() {
    let sandbox = Sandbox::new().await;
    // Not the helper's own proxy or models, which don't let anyone in from outside either.
    sandbox.wait_for(&[]).await;
    for (port, reason) in [
        (3128, "The sandbox's proxy uses port 3128."),
        (3129, "Shared models use port 3129."),
    ] {
        // On a computer that others share, the helper has neither.
        let reason = if on_the_host() {
            format!("Nothing answers on port {port}.")
        } else {
            reason.into()
        };
        let own = Request::Connect(Connect { port });
        let refused = reply(&mut sandbox.helper.ask(own).await).await;
        let Some(Body::Problem(problem)) = refused else {
            panic!("{refused:?}");
        };
        assert_eq!(problem, reason);
    }

    let own = sandbox.helper.start(&greet("127.0.0.1", 8001)).await;
    let _all = sandbox.helper.start(&greet("0.0.0.0", 8000)).await;
    // Where `localhost` leads some development servers.
    let newer = !sandbox.helper.shell(HAS_IPV6).await.0.is_empty();
    let address = if newer { "::1" } else { "127.0.0.1" };
    let _newer = sandbox.helper.start(&greet(address, 8002)).await;
    // Nothing connects there.
    let _elsewhere = sandbox.helper.start(&greet("127.0.0.2", 8003)).await;
    let ports = sandbox.wait_for(&[8000, 8001, 8002]).await;
    for port in &ports {
        assert!(port.command.starts_with("nc -lk -s "), "{port:?}");
        assert_eq!(sandbox.says(port.number).await, "hello riley\n");
    }

    if !newer {
        eprintln!("This Docker has no IPv6 in containers, so the rest can't be tried");
        return;
    }
    // One that listens in both places is one port.
    let _both = sandbox.helper.start(&greet("::1", 8001)).await;
    sleep(Duration::from_millis(500)).await;
    sandbox.wait_for(&[8000, 8001, 8002]).await;

    // Dropping its stream ends a command.
    drop(own);
    let ends = async {
        while sandbox.ports().await[1].command.contains("127.0.0.1") {
            sleep(Duration::from_millis(50)).await;
        }
    };
    timeout(PATIENCE, ends).await.unwrap();
    assert_eq!(sandbox.says(8001).await, "hello riley\n");
}

#[tokio::test]
async fn hostile_programs_cannot_make_the_list_endless() {
    let sandbox = Sandbox::new().await;
    // A long command with characters that could hide what it is.
    let long =
        "exec nc -lk -p 9000 -e true \"$(printf 'a\\033[2J\\nb')\" $(printf %5000s | tr ' ' x)";
    let _program = sandbox.helper.start(long).await;
    let many = "for port in $(seq 10000 10299); do nc -lk -p $port -e true & done; wait";
    let _many = sandbox.helper.start(many).await;
    let listed = async {
        loop {
            let all = sandbox.list().await;
            if all.more && all.ports[0].number == 9000 {
                return all.ports;
            }
            sleep(Duration::from_millis(100)).await;
        }
    };
    let ports = timeout(PATIENCE * 2, listed).await.unwrap();
    assert_eq!(ports.len(), 200);
    let command = &ports[0].command;
    assert!(
        command.starts_with("nc -lk -p 9000 -e true a [2J b xxx"),
        "{command:?}"
    );
    assert_eq!(command.len(), 200);
}
