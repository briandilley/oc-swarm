//! Agent daemons, with a stand-in for the daemon's program.

mod support;

use std::{collections::HashMap, fs, sync::Arc, time::Duration};

use support::{TestDocker, spec};
use swarm_protocol::v1::{Agent, Machine, Sandbox, Sandboxes, sandbox::Wanted};
use swarm_worker::{
    agents::Program, backend::Backend, docker::Docker, keeper::Keeper, network::Network,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::watch,
    time::{Instant, sleep, timeout},
};

/// Tells what the proxy answers to a request for the destination in the path.
const PROGRAM: &str = r#"
import http from "node:http"
const started = Date.now()
http.createServer((request, response) => {
  if (request.url === "/started") return response.end(String(started))
  if (request.url === "/crash") process.exit(3)
  const proxy = new URL(process.env.http_proxy)
  const path = request.url.slice(1)
  http.request({ host: proxy.hostname, port: proxy.port, method: "CONNECT", path })
    .on("connect", (answer, socket) => {
      socket.destroy()
      response.end(`${answer.statusCode} ${answer.headers["x-swarm-problem"] ?? ""}`)
    })
    .on("error", (error) => response.end(String(error)))
    .end()
}).listen(Number(process.env.PORT), "127.0.0.1")
"#;

#[tokio::test]
async fn an_agent_daemon_reaches_its_services_and_its_owners_sandboxes() {
    let docker = TestDocker::new();
    let folder = tempfile::tempdir().unwrap();
    fs::write(folder.path().join("agent-daemon.mjs"), PROGRAM).unwrap();
    let helpers = concat!(env!("CARGO_MANIFEST_DIR"), "/../../target/sandbox");
    let backend = Docker::new(&docker.host, vec![helpers.into()]);
    let backends = HashMap::from([("docker", Arc::new(backend) as Arc<dyn Backend>)]);
    let (_lock, unlocked) = watch::channel(false);
    let program = Program {
        folders: vec![folder.path().into()],
    };
    let keeper = Keeper::start(backends, Network::new(100), unlocked, program);

    let sandbox = |owner: &str, agent: Option<Agent>| {
        let spec = spec(support::IMAGE);
        Sandbox {
            id: spec.id,
            owner_id: owner.into(),
            machine_id: agent.as_ref().map_or(spec.machine, |_| String::new()),
            wanted: Wanted::Running.into(),
            has_run: false,
            backend: "docker".into(),
            image: agent.as_ref().map_or(spec.image, |_| String::new()),
            cpu_millis: 500,
            memory_mb: 256,
            agent,
        }
    };
    let service = Agent {
        destinations: vec!["127.0.0.1".into()],
    };
    let agent = sandbox("riley", Some(service.clone()));
    let own = sandbox("riley", None);
    let others = sandbox("alex", None);
    let other_agent = sandbox("riley", Some(service));
    let all = [&agent, &own, &others, &other_agent];
    keeper.want(Sandboxes {
        sandboxes: all.into_iter().cloned().collect(),
        machines: vec![Machine {
            id: "linux".into(),
            ..Default::default()
        }],
        limits: None,
    });

    // Starting takes a while.
    let get = async |path: &str| {
        let deadline = Instant::now() + Duration::from_secs(60);
        let mut stream = loop {
            match keeper.open_agent(&agent.id, "riley").await {
                Ok(stream) => break stream,
                Err(problem) if Instant::now() > deadline => panic!("{problem}"),
                Err(_) => sleep(Duration::from_millis(200)).await,
            }
        };
        let request = format!("GET /{path} HTTP/1.1\r\nHost: agent\r\nConnection: close\r\n\r\n");
        stream.write_all(request.as_bytes()).await.unwrap();
        stream.flush().await.unwrap();
        let mut answer = String::new();
        let read = stream.read_to_string(&mut answer);
        let _ = timeout(Duration::from_secs(30), read).await.unwrap();
        let body = answer.split_once("\r\n\r\n").map(|(_, body)| body);
        body.unwrap_or_default().to_owned()
    };
    // Those others start by themselves too.
    for sandbox in [&own, &others] {
        while keeper.open(&sandbox.id, &sandbox.owner_id).await.is_err() {
            sleep(Duration::from_millis(100)).await;
        }
    }
    while keeper.open_agent(&other_agent.id, "riley").await.is_err() {
        sleep(Duration::from_millis(100)).await;
    }

    let inside = |sandbox: &Sandbox| format!("{}.sandbox:80", sandbox.id);
    assert!(get(&inside(&own)).await.contains("200"));
    for refused in [&others, &other_agent, &agent] {
        assert!(
            get(&inside(refused))
                .await
                .contains("502 This sandbox isn't running.")
        );
    }
    // Only the chosen service, and never this computer, even if it is chosen.
    assert!(
        get("example.com:443")
            .await
            .contains("403 example.com is blocked")
    );
    assert!(get("127.0.0.1:80").await.contains("can't reach this host"));

    // Its helper isn't for the owner, and a sandbox isn't a daemon.
    assert!(keeper.open(&agent.id, "riley").await.is_err());
    assert!(keeper.open_agent(&agent.id, "alex").await.is_err());
    assert!(keeper.open_agent(&own.id, "riley").await.is_err());
    // A sandbox can't use the names that agents can.
    let script = format!("wget -T 5 -O- http://{}/ 2>&1", inside(&own));
    let answer = docker.inside(&own.id, &script).await;
    assert!(answer.contains("403"), "{answer}");

    let before = get("started").await;
    assert_eq!(get("crash").await, "");
    // It starts again by itself.
    let after = get("started").await;
    assert_ne!(before, after);
    assert!(!after.contains("Error"), "{after}");
}
