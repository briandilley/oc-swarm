//! Programs in a real sandbox using the proxy, through everything between them and
//! the destination. The destinations are on this computer, so the rule that
//! normally protects it is replaced.

mod support;

use std::{net::IpAddr, time::Duration};

use support::{Helper, TestSandboxes, no_agents, on_qemu};
use swarm_protocol::v1::{
    Machine, Network as Policy, NetworkKind, Refused, Sandbox, Sandboxes, sandbox::Wanted,
};
use swarm_worker::{backend::Spec, keeper::Keeper, network::Network};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    sync::watch,
    task::JoinSet,
};

/// Answers every request with what it was sent.
async fn mirror() -> (u16, JoinSet<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let mut tasks = JoinSet::new();
    tasks.spawn(async move {
        loop {
            let (mut client, _) = listener.accept().await.unwrap();
            tokio::spawn(async move {
                let mut request = vec![0; 4096];
                let length = client.read(&mut request).await.unwrap_or_default();
                let request = &request[..length];
                let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {length}\r\n\r\n");
                let _ = client.write_all(&[head.as_bytes(), request].concat()).await;
            });
        }
    });
    (port, tasks)
}

struct Home {
    sandboxes: TestSandboxes,
    keeper: Keeper,
    /// Never locked.
    _lock: watch::Sender<bool>,
    sandbox: Spec,
}

impl Home {
    async fn new(may_reach: fn(IpAddr) -> bool) -> Self {
        let sandboxes = TestSandboxes::new();
        let (lock, unlocked) = watch::channel(false);
        let keeper = Keeper::start(
            sandboxes.all(),
            Network::with_rule(100, may_reach),
            unlocked,
            no_agents(),
        );
        let sandbox = sandboxes.spec();
        Self {
            sandboxes,
            keeper,
            _lock: lock,
            sandbox,
        }
    }

    fn allow(&self, public: bool, destinations: &[&str]) {
        let sandbox = Sandbox {
            id: self.sandbox.id.clone(),
            owner_id: self.sandbox.owner.clone(),
            machine_id: self.sandbox.machine.clone(),
            wanted: Wanted::Running.into(),
            has_run: false,
            backend: self.sandboxes.name.into(),
            image: self.sandbox.image.clone(),
            cpu_millis: self.sandbox.cpu_millis,
            memory_mb: self.sandbox.memory_mb,
            ..Default::default()
        };
        let policy = Policy {
            public,
            destinations: destinations.iter().map(|&one| one.into()).collect(),
            kind: NetworkKind::Proxy.into(),
        };
        self.keeper.want(Sandboxes {
            sandboxes: vec![sandbox],
            machines: vec![Machine {
                id: self.sandbox.machine.clone(),
                network: Some(policy),
                ..Default::default()
            }],
            ..Default::default()
        });
    }

    /// Runs a script the way a person would.
    async fn run(&self, script: &str) -> String {
        for _ in 0..200 {
            let opened = self
                .keeper
                .open(&self.sandbox.id, &self.sandbox.owner)
                .await;
            if let Ok(stream) = opened {
                let (stdout, stderr, _) = Helper::finish(stream, script).await;
                return stdout + &stderr;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("the sandbox didn't start");
    }

    async fn refused(&self) -> Vec<Refused> {
        let mut reports = self.keeper.reports();
        // The current look may have started before.
        for _ in 0..2 {
            reports.changed().await.unwrap();
        }
        reports.borrow().reports[0].refused.clone()
    }
}

/// Opens a tunnel and sends a request through it.
fn tunnel(to: &str) -> String {
    format!(
        "(printf 'CONNECT {to} HTTP/1.1\\r\\n\\r\\n'; sleep 0.5; printf 'GET /inside HTTP/1.1\\r\\n\\r\\n'; sleep 0.5) \
         | nc 127.0.0.1 3128"
    )
}

#[tokio::test]
async fn sandboxes_reach_only_what_is_approved() {
    let home = Home::new(|_| true).await;
    let (port, _mirror) = mirror().await;
    let (site, other) = (format!("localhost:{port}"), format!("127.0.0.1:{port}"));
    home.allow(false, &[&site]);

    let seen = home.run(&format!("https_proxy= http_proxy=http://127.0.0.1:3128 no_proxy= wget -qO- http://{site}/page?a=b")).await;
    assert!(seen.starts_with("GET /page?a=b HTTP/1.1"), "{seen}");
    let seen = home.run(&tunnel(&site)).await;
    assert!(
        seen.starts_with("HTTP/1.1 200") && seen.contains("GET /inside"),
        "{seen}"
    );

    // The same place by another name isn't approved, however it is written.
    for destination in [&other, &format!("0x7f000001:{port}"), "example.com:443"] {
        let seen = home.run(&tunnel(destination)).await;
        assert!(seen.starts_with("HTTP/1.1 403"), "{seen}");
        assert!(seen.contains("isn't an approved destination"), "{seen}");
        assert!(!seen.contains("GET /inside"), "{seen}");
    }
    // There is no way around the proxy.
    let around = home
        .run(&format!(
            "nc -w 2 -z 127.0.0.1 {port} || echo failed; nc -w 2 1.1.1.1 80 2>&1 || echo failed"
        ))
        .await;
    assert_eq!(around.matches("failed").count(), 2, "{around}");

    let refused = home.refused().await;
    let refused: Vec<_> = refused
        .iter()
        .map(|one| (one.destination.as_str(), one.count))
        .collect();
    let mut expected = vec![("example.com", 1), (other.as_str(), 2)];
    if on_qemu() {
        // Programs there can try without the proxy, and the same rules count for them.
        expected.insert(0, ("1.1.1.1", 1));
    }
    assert_eq!(refused, expected);

    // Changes apply to a running sandbox at once.
    home.allow(false, &[]);
    assert!(home.run(&tunnel(&site)).await.starts_with("HTTP/1.1 403"));
    home.allow(true, &[]);
    assert!(home.run(&tunnel(&other)).await.starts_with("HTTP/1.1 200"));
    assert!(
        home.run("printf 'hello\\r\\n\\r\\n' | nc 127.0.0.1 3128")
            .await
            .starts_with("HTTP/1.1 400")
    );

    // It works again after the helper crashes.
    home.sandboxes.crash_helpers(&home.sandbox.id).await;
    // Until the worker notices, whatever starts there ends along with the helper.
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(
        home.run(&format!("sleep 2; {}", tunnel(&site)))
            .await
            .starts_with("HTTP/1.1 200")
    );
}

#[tokio::test]
async fn private_addresses_are_never_reached() {
    // Even when a public name leads there.
    let home = Home::new(|address| !address.is_loopback()).await;
    let (port, _mirror) = mirror().await;
    for (public, destinations) in [(true, vec![]), (false, vec![format!("localhost:{port}")])] {
        let destinations: Vec<_> = destinations.iter().map(String::as_str).collect();
        home.allow(public, &destinations);
        let seen = home.run(&tunnel(&format!("localhost:{port}"))).await;
        assert!(seen.starts_with("HTTP/1.1 403"), "{seen}");
        assert!(seen.contains("private networks"), "{seen}");
    }
}
