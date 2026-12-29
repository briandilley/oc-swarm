//! Agent daemons, with a stand-in for the daemon's program.

mod support;

use std::{
    collections::HashMap,
    fs,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use sha2::{Digest, Sha256};
use support::{PROXY, TestDocker, reply, spec};
use swarm_protocol::{
    streams::{self, Stream},
    v1::{
        Agent, ClaudeAccount, ClaudeSignIn, EndTerminals, HelperRequest, ListTerminals, Machine,
        Network, Run, Sandbox, Sandboxes, ShowTerminal, StartClaudeSignIn,
        claude_sign_in::Body as Asked, end_terminals::Which, helper_reply::Body, helper_request,
        sandbox::Wanted,
    },
};
use swarm_worker::{
    agents::{self, Program},
    backend::{Backend, Condition, Spec, System},
    claude::{Claude, Source},
    docker::Docker,
    keeper::Keeper,
    network,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    process::Command,
    sync::watch,
    time::{Instant, sleep, timeout},
};
use uuid::Uuid;

/// Tells what the proxy answers to a request for the destination in the path.
const PROGRAM: &str = r#"
import { execFile, spawn } from "node:child_process"
import { existsSync, statSync } from "node:fs"
import http from "node:http"
if (process.argv[2]?.startsWith("claude")) {
  console.log(`${[...process.execArgv, ...process.argv.slice(2)].join(" ")}, a terminal: ${process.stdin.isTTY}`)
  process.stdin.resume()
  await new Promise(() => {})
}
const started = Date.now()
http.createServer((request, response) => {
  if (request.url === "/started") return response.end(String(started))
  if (request.url === "/crash") process.exit(3)
  if (request.url === "/signal") process.kill(process.pid, "SIGTERM")
  // Like Claude Code would be if the daemon ended without ending it.
  if (request.url === "/leave")
    spawn("sleep", ["4321"], { detached: true, stdio: "ignore" }).on("spawn", () => response.end("left"))
  if (request.url === "/claude")
    return execFile("/home/agent/.swarm-claude/claude", (error, text) => {
      const size = existsSync("/home/agent/.swarm-claude/sdk.mjs") && statSync("/home/agent/.swarm-claude/sdk.mjs").size
      response.end(error ? "missing" : `${text}${size > 1e6}`)
    })
  if (["/leave", "/claude"].includes(request.url)) return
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
    let backend = Docker::new(&docker.host, support::helpers());
    let backends = HashMap::from([("docker", Arc::new(backend) as Arc<dyn Backend>)]);
    let (_lock, unlocked) = watch::channel(false);
    let program = Program {
        folders: vec![folder.path().into()],
        claude: support::no_claude(),
        sent: support::no_programs(),
    };
    let keeper = Keeper::start(backends, network::Network::new(100), unlocked, program);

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
            ..Default::default()
        }
    };
    let service = Agent {
        destinations: vec!["127.0.0.1".into()],
        ..Default::default()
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
            network: Some(Network {
                kind: PROXY.into(),
                ..Default::default()
            }),
            ..Default::default()
        }],
        ..Default::default()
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

    // It starts again by itself, however it ended.
    for end in ["crash", "signal"] {
        let before = get("started").await;
        assert_eq!(get(end).await, "");
        let after = get("started").await;
        assert_ne!(before, after, "{end}");
        assert!(!after.contains("Error"), "{after}");
    }
}

/// Takes a while to save something once it hears that it has to end, or crashes then.
const SAVES: &str = r#"
import { appendFileSync, existsSync, readFileSync } from "node:fs"
import http from "node:http"
const file = "/home/agent/saved"
if (process.argv[2] === "claude") {
  console.log("Paste code here")
  process.stdin.resume()
  await new Promise(() => {})
}
let crashes = false
http.createServer((request, response) => {
  if (request.url === "/end") {
    if (crashes) process.exit(3)
    return setTimeout(() => {
      appendFileSync(file, "saved ")
      response.writeHead(204).end()
    }, 4000)
  }
  if (request.url === "/crash-later") crashes = true
  response.end(existsSync(file) ? readFileSync(file) : "nothing")
}).listen(Number(process.env.PORT), "127.0.0.1")
"#;

#[tokio::test]
async fn an_agent_daemon_saves_its_logins_before_it_stops() {
    let docker = TestDocker::new();
    let folder = tempfile::tempdir().unwrap();
    fs::write(folder.path().join("agent-daemon.mjs"), SAVES).unwrap();
    let backend = Arc::new(Docker::new(&docker.host, support::helpers()));
    let backends = HashMap::from([("docker", backend.clone() as Arc<dyn Backend>)]);
    let (_lock, unlocked) = watch::channel(false);
    let program = Program {
        folders: vec![folder.path().into()],
        claude: support::no_claude(),
        sent: support::no_programs(),
    };
    let keeper = Keeper::start(backends, network::Network::new(100), unlocked, program);
    let id = spec(support::IMAGE).id;
    let want = |wanted: Wanted| {
        keeper.want(Sandboxes {
            sandboxes: vec![Sandbox {
                id: id.clone(),
                owner_id: "riley".into(),
                wanted: wanted.into(),
                backend: "docker".into(),
                cpu_millis: 500,
                memory_mb: 256,
                agent: Some(Agent::default()),
                ..Default::default()
            }],
            ..Default::default()
        });
    };
    let get = async |path: &str| {
        let ask = async {
            loop {
                let Ok(mut stream) = keeper.open_agent(&id, "riley").await else {
                    sleep(Duration::from_millis(200)).await;
                    continue;
                };
                let request =
                    format!("GET /{path} HTTP/1.1\r\nHost: agent\r\nConnection: close\r\n\r\n");
                let mut answer = String::new();
                let asked = async {
                    stream.write_all(request.as_bytes()).await?;
                    stream.flush().await?;
                    stream.read_to_string(&mut answer).await
                };
                // One that is about to stop may end before it has heard this or answered.
                if asked.await.is_ok()
                    && let Some((_, body)) = answer.split_once("\r\n\r\n")
                {
                    return body.to_owned();
                }
                sleep(Duration::from_millis(200)).await;
            }
        };
        timeout(Duration::from_secs(60), ask).await.unwrap()
    };
    let stops = async || {
        let is_stopped = async || {
            let found = backend.list().await.unwrap();
            found.iter().any(|one| one.condition == Condition::Stopped)
        };
        let stops = async {
            while !is_stopped().await {
                sleep(Duration::from_millis(100)).await;
            }
        };
        timeout(Duration::from_secs(30), stops).await.unwrap();
    };

    want(Wanted::Running);
    assert_eq!(get("").await, "nothing");
    // Nobody uses it any more.
    want(Wanted::Stopped);
    assert!(keeper.open_agent(&id, "riley").await.is_err());
    stops().await;
    want(Wanted::Running);
    assert_eq!(get("").await, "saved ");

    // The next prompt can come before it has stopped.
    want(Wanted::Stopped);
    sleep(Duration::from_secs(1)).await;
    want(Wanted::Running);
    let both = async {
        while get("").await != "saved saved " {
            sleep(Duration::from_millis(200)).await;
        }
    };
    timeout(Duration::from_secs(60), both).await.unwrap();

    // Nor can signing in to Claude start next to the one that ends, because it would end too.
    want(Wanted::Stopped);
    sleep(Duration::from_secs(1)).await;
    want(Wanted::Running);
    let mut started = sign_in(&keeper, &id, start(ClaudeAccount::Plan)).await;
    let answer = reply(&mut started).await.unwrap();
    assert!(matches!(answer, Body::Done(_)), "{answer:?}");
    assert_eq!(get("").await, "saved saved saved ");
    let show = Asked::Show(ShowTerminal {
        id: "plan".into(),
        ..Default::default()
    });
    let mut shown = sign_in(&keeper, &id, show).await;
    shows(&mut shown, "Paste code here").await;

    // One that can't save anything still stops.
    get("crash-later").await;
    want(Wanted::Stopped);
    stops().await;

    // The worker is about to end, and the daemon with it.
    want(Wanted::Running);
    assert_eq!(get("").await, "saved saved saved ");
    keeper.end_agents().await;
    assert_eq!(get("").await, "saved saved saved saved ");
}

#[tokio::test]
async fn users_of_the_host_cant_read_a_daemon() {
    let docker = TestDocker::new();
    let daemon = Spec {
        daemon: true,
        ..spec(agents::IMAGE)
    };
    docker.backend.create(&daemon).await.unwrap();
    let inside = async |script: &str| docker.inside(&daemon.id, script).await;
    let name = "node -p 'os.userInfo().username + os.userInfo().uid'";
    assert_eq!(inside(name).await, "agent61000");
    // Another run of this test may be looking for its own.
    let time = 100_000 + Uuid::new_v4().as_u128() % 1_000_000;
    let start = format!(
        "echo mine > ~/login; echo mine > /workspace/file
        LOGIN=mine sleep {time} > /dev/null 2>&1 &"
    );
    assert_eq!(inside(&start).await, "");

    // Containers that see the host's processes stand in for its users.
    let as_user = async |user: &str| {
        let script = format!(
            "p=$(pgrep -f '^sleep {time}$'); [ -n \"$p\" ] || echo missing
            grep -c LOGIN=mine /proc/$p/environ; cat /proc/$p/root/home/agent/login
            head -c 1 /proc/$p/mem 2>&1 | grep -c denied; kill -0 $p && echo can end it"
        );
        let user = format!("--user={user}");
        let run = [
            "run",
            "--rm",
            "--pid=host",
            "--network=none",
            "--security-opt=apparmor=unconfined",
            &user,
            support::IMAGE,
            "sh",
            "-c",
            &script,
        ];
        let output = Command::new("docker").args(run).output().await.unwrap();
        String::from_utf8(output.stdout).unwrap()
    };
    assert_eq!(as_user("1000:1000").await, "1\n");
    // This would notice if they could.
    let same = as_user("61000:61000").await;
    assert!(same.starts_with("1\nmine\n"), "{same}");
    assert!(same.ends_with("can end it\n"), "{same}");
}

#[tokio::test]
async fn a_daemon_from_before_moves_and_keeps_its_files() {
    let docker = TestDocker::new();
    let folder = tempfile::tempdir().unwrap();
    fs::write(folder.path().join("agent-daemon.mjs"), PROGRAM).unwrap();
    // They were made like sandboxes.
    let before = Spec {
        machine: String::new(),
        ..spec(agents::IMAGE)
    };
    docker.backend.create(&before).await.unwrap();
    let inside = async |script: &str| docker.inside(&before.id, script).await;
    inside("umask 077; mkdir ~/.swarm-daemon; echo kept > ~/.swarm-daemon/login").await;
    // A worker that was ended in the middle of a check leaves this.
    inside("mkdir ~/.swarm-copy; touch ~/.swarm-copy/opencode.db ~/.swarm-next.mjs").await;
    docker.backend.stop(&before.id).await.unwrap();

    let backend = Docker::new(&docker.host, support::helpers());
    let backends = HashMap::from([("docker", Arc::new(backend) as Arc<dyn Backend>)]);
    let (_lock, unlocked) = watch::channel(false);
    let program = Program {
        folders: vec![folder.path().into()],
        claude: support::no_claude(),
        sent: support::no_programs(),
    };
    let keeper = Keeper::start(backends, network::Network::new(100), unlocked, program);
    keeper.want(Sandboxes {
        sandboxes: vec![Sandbox {
            id: before.id.clone(),
            owner_id: before.owner.clone(),
            wanted: Wanted::Running.into(),
            has_run: true,
            backend: "docker".into(),
            cpu_millis: 500,
            memory_mb: 256,
            agent: Some(Agent::default()),
            ..Default::default()
        }],
        ..Default::default()
    });
    let answers = async || {
        while keeper.open_agent(&before.id, &before.owner).await.is_err() {
            sleep(Duration::from_millis(200)).await;
        }
    };
    timeout(Duration::from_secs(60), answers()).await.unwrap();
    let state = "id -u; cat ~/.swarm-daemon/login";
    assert_eq!(inside(state).await, "61000\nkept");
    let left = "ls -A ~ | grep -E 'swarm-(copy|next)'";
    assert_eq!(inside(left).await, "");
}

/// Asks for something about signing in to Claude next to Riley's daemon.
async fn sign_in(keeper: &Keeper, id: &str, asked: Asked) -> Stream {
    let asked = ClaudeSignIn { body: Some(asked) };
    let asked = keeper.sign_in_to_claude(id, "riley", asked);
    asked.await.unwrap()
}

fn start(account: ClaudeAccount) -> Asked {
    Asked::Start(StartClaudeSignIn {
        id: "plan".into(),
        account: account.into(),
        ..Default::default()
    })
}

/// Everything that signing in shows, until it says this.
async fn shows(stream: &mut Stream, text: &str) -> String {
    let mut shown = String::new();
    let read = async {
        while !shown.contains(text) {
            match reply(stream).await.unwrap() {
                Body::Stdout(bytes) => shown += &String::from_utf8_lossy(&bytes),
                Body::TerminalShown(_) => {}
                other => panic!("{other:?} after {shown}"),
            }
        }
    };
    timeout(Duration::from_secs(20), read).await.unwrap();
    shown
}

#[tokio::test]
async fn only_signing_in_to_claude_runs_next_to_a_daemon() {
    let docker = TestDocker::new();
    let folder = tempfile::tempdir().unwrap();
    fs::write(folder.path().join("agent-daemon.mjs"), PROGRAM).unwrap();
    let backend = Docker::new(&docker.host, support::helpers());
    let backends = HashMap::from([("docker", Arc::new(backend) as Arc<dyn Backend>)]);
    let (_lock, unlocked) = watch::channel(false);
    let program = Program {
        folders: vec![folder.path().into()],
        claude: support::no_claude(),
        sent: support::no_programs(),
    };
    let keeper = Keeper::start(backends, network::Network::new(100), unlocked, program);
    let of = |agent: Option<Agent>| {
        let spec = spec(support::IMAGE);
        Sandbox {
            id: spec.id,
            owner_id: "riley".into(),
            machine_id: agent.as_ref().map_or(spec.machine, |_| String::new()),
            wanted: Wanted::Running.into(),
            backend: "docker".into(),
            image: agent.as_ref().map_or(spec.image, |_| String::new()),
            cpu_millis: 500,
            memory_mb: 256,
            agent,
            ..Default::default()
        }
    };
    let (agent, own) = (of(Some(Agent::default())), of(None));
    keeper.want(Sandboxes {
        sandboxes: vec![agent.clone(), own.clone()],
        machines: vec![Machine {
            id: "linux".into(),
            network: Some(Network {
                kind: PROXY.into(),
                ..Default::default()
            }),
            ..Default::default()
        }],
        ..Default::default()
    });
    let running = async {
        while keeper.open_agent(&agent.id, "riley").await.is_err()
            || keeper.open(&own.id, "riley").await.is_err()
        {
            sleep(Duration::from_millis(200)).await;
        }
    };
    timeout(Duration::from_secs(60), running).await.unwrap();

    let list = async || {
        let asked = Asked::List(ListTerminals::default());
        match reply(&mut sign_in(&keeper, &agent.id, asked).await).await {
            Some(Body::Terminals(all)) => all.terminals.len(),
            other => panic!("{other:?}"),
        }
    };
    let end = async || {
        let which = Some(Which::Id("plan".into()));
        let asked = Asked::End(EndTerminals {
            which,
            unless_busy: false,
        });
        let ended = reply(&mut sign_in(&keeper, &agent.id, asked).await).await;
        assert!(matches!(ended, Some(Body::Done(_))), "{ended:?}");
    };
    let show = async || {
        let show = ShowTerminal {
            id: "plan".into(),
            ..Default::default()
        };
        sign_in(&keeper, &agent.id, Asked::Show(show)).await
    };
    for (account, expected) in [
        (
            ClaudeAccount::Plan,
            "--single-threaded claude auth login, a terminal: true",
        ),
        (
            ClaudeAccount::Sso,
            "--single-threaded claude auth login --sso, a terminal: true",
        ),
        (
            ClaudeAccount::Console,
            "--single-threaded claude auth login --console, a terminal: true",
        ),
    ] {
        let mut stream = sign_in(&keeper, &agent.id, start(account)).await;
        // A stream takes one request. What a server writes after it does nothing.
        let run = Run {
            command: ["touch", "/tmp/broken-out"].map(String::from).into(),
            ..Default::default()
        };
        let body = Some(helper_request::Body::Run(run));
        let _ = streams::write(&mut stream, &HelperRequest { body }).await;
        let started = reply(&mut stream).await;
        assert!(matches!(started, Some(Body::Done(_))), "{started:?}");
        assert!(shows(&mut show().await, "\r\n").await.starts_with(expected));
        assert_eq!(list().await, 1);
        end().await;
        assert_eq!(list().await, 0);
    }
    // A plan with a folder of its own. Only the daemon's program decides which IDs it takes.
    let id = "plan; touch /tmp/broken-out";
    let further = StartClaudeSignIn {
        id: id.into(),
        own_folder: true,
        account: ClaudeAccount::Plan.into(),
        ..Default::default()
    };
    sign_in(&keeper, &agent.id, Asked::Start(further)).await;
    let further = ShowTerminal {
        id: id.into(),
        ..Default::default()
    };
    let mut further = sign_in(&keeper, &agent.id, Asked::Show(further)).await;
    let expected = format!("--single-threaded claude-plan {id} auth login, a terminal: true");
    let shown = shows(&mut further, "\r\n").await;
    assert!(shown.starts_with(&expected), "{shown}");
    let broken_out = "ls /tmp/broken-out 2>/dev/null | wc -l";
    assert_eq!(docker.inside(&agent.id, broken_out).await.trim(), "0");

    // Nothing else, not even for an account of a newer server.
    let newer = StartClaudeSignIn {
        account: 9,
        ..Default::default()
    };
    for asked in [
        Some(start(ClaudeAccount::Unspecified)),
        Some(Asked::Start(newer)),
        None,
    ] {
        let asked = ClaudeSignIn { body: asked };
        let refused = keeper.sign_in_to_claude(&agent.id, "riley", asked).await;
        assert_eq!(refused.err().unwrap(), "This machine is too old for that.");
    }
    // Nor for anyone else, or in a sandbox.
    for (id, owner) in [(&agent.id, "alex"), (&own.id, "riley")] {
        for asked in [
            Asked::List(ListTerminals::default()),
            start(ClaudeAccount::Plan),
        ] {
            let asked = ClaudeSignIn { body: Some(asked) };
            let refused = keeper.sign_in_to_claude(id, owner, asked).await;
            assert_eq!(refused.err().unwrap(), "This sandbox isn't running.");
        }
    }

    // It ends with the daemon, which starts again without it.
    sign_in(&keeper, &agent.id, start(ClaudeAccount::Plan)).await;
    let mut page = show().await;
    shows(&mut page, "\r\n").await;
    let mut stream = keeper.open_agent(&agent.id, "riley").await.unwrap();
    let crash = b"GET /crash HTTP/1.1\r\nHost: agent\r\n\r\n";
    stream.write_all(crash).await.unwrap();
    stream.flush().await.unwrap();
    let last = timeout(Duration::from_secs(20), reply(&mut page)).await;
    assert!(matches!(last, Ok(Some(Body::Exit(_)))), "{last:?}");
    // The other plan's ends too, but not at exactly the same moment.
    let ended = async {
        while list().await > 0 {
            sleep(Duration::from_millis(50)).await;
        }
    };
    timeout(Duration::from_secs(20), ended).await.unwrap();
}

const CLAUDE: &str = "#!/bin/sh\necho stand-in\n";

/// Offers the program, and counts how often it was fetched. It only answers while the last
/// one is false.
async fn offer_claude() -> (String, Arc<AtomicUsize>, watch::Sender<bool>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}/claude", listener.local_addr().unwrap());
    let fetched = Arc::new(AtomicUsize::new(0));
    let count = fetched.clone();
    let (hold, mut held) = watch::channel(false);
    tokio::spawn(async move {
        loop {
            let (mut client, _) = listener.accept().await.unwrap();
            count.fetch_add(1, Ordering::Relaxed);
            let _ = held.wait_for(|held| !held).await;
            let _ = client.read(&mut [0; 4096]).await;
            let length = CLAUDE.len();
            let answer = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n{CLAUDE}"
            );
            let _ = client.write_all(answer.as_bytes()).await;
        }
    });
    (address, fetched, hold)
}

#[tokio::test]
async fn claude_code_comes_once_someone_needs_it_and_nothing_of_it_stays_behind() {
    let docker = TestDocker::new();
    let folder = tempfile::tempdir().unwrap();
    fs::write(folder.path().join("agent-daemon.mjs"), PROGRAM).unwrap();
    let (address, fetched, _hold) = offer_claude().await;
    let sum = Sha256::digest(CLAUDE);
    let sum: String = sum.iter().map(|byte| format!("{byte:02x}")).collect();

    // A file that isn't the expected one is never used.
    let source = |sum: &str| Source::default().or_stand_in(Some(format!("{address} {sum}")));
    let files = folder.path().join("claude-code");
    let wrong = Claude::new(files.clone(), source(&"0".repeat(64)));
    let id = spec(support::IMAGE).id;
    let list = |claude: bool| Sandboxes {
        sandboxes: vec![Sandbox {
            id: id.clone(),
            owner_id: "riley".into(),
            wanted: Wanted::Running.into(),
            backend: "docker".into(),
            cpu_millis: 500,
            memory_mb: 256,
            agent: Some(Agent {
                claude,
                ..Default::default()
            }),
            ..Default::default()
        }],
        ..Default::default()
    };
    wrong.want(&list(true), |_| Some(System::Linux));
    let mut state = wrong.state();
    let keeping = tokio::spawn(wrong.keep());
    let failed = state.wait_for(|state| !state.problem.is_empty());
    let told = timeout(Duration::from_secs(60), failed).await;
    let state = told.unwrap().unwrap().clone();
    assert!(!state.ready);
    assert!(
        state.problem.contains("isn't the expected file"),
        "{state:?}"
    );
    keeping.abort();
    let fetched_before = fetched.load(Ordering::Relaxed);

    let helpers = concat!(env!("CARGO_MANIFEST_DIR"), "/../../target/sandbox");
    let backend = Docker::new(&docker.host, vec![helpers.into()]);
    let backends = HashMap::from([("docker", Arc::new(backend) as Arc<dyn Backend>)]);
    let (_lock, unlocked) = watch::channel(false);
    let program = Program {
        folders: vec![folder.path().into()],
        claude: Claude::new(files, source(&sum)),
        sent: support::no_programs(),
    };
    let keeper = Keeper::start(backends, network::Network::new(100), unlocked, program);
    keeper.want(list(false));
    let get = async |path: &str| {
        let deadline = Instant::now() + Duration::from_secs(60);
        let mut stream = loop {
            match keeper.open_agent(&id, "riley").await {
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
    // The daemon runs without it.
    assert_eq!(get("claude").await, "missing");
    assert_eq!(fetched.load(Ordering::Relaxed), fetched_before);

    keeper.want(list(true));
    let arrives = async || {
        while get("claude").await != "stand-in\ntrue" {
            sleep(Duration::from_millis(200)).await;
        }
    };
    timeout(Duration::from_secs(60), arrives()).await.unwrap();
    assert!(keeper.claude().borrow().ready);
    assert_eq!(fetched.load(Ordering::Relaxed), fetched_before + 1);

    let left = async || docker.inside(&id, "ps | grep '[s]leep 4321' | wc -l").await;
    assert_eq!(get("leave").await, "left");
    assert_ne!(left().await.trim(), "0");
    let before = get("started").await;
    get("crash").await;
    assert_ne!(before, get("started").await);
    assert_eq!(left().await.trim(), "0");
}

#[tokio::test]
async fn a_download_that_keeps_failing_waits_longer_each_time() {
    let folder = tempfile::tempdir().unwrap();
    let (address, fetched, hold) = offer_claude().await;
    let wrong = format!("{address} {}", "0".repeat(64));
    let source = Source::default().or_stand_in(Some(wrong));
    let pauses = (Duration::from_secs(1), Duration::from_secs(4));
    let claude = Claude::with_pauses(folder.path().into(), source, pauses);
    let want = |asked: i64| {
        let list = Sandboxes {
            sandboxes: vec![Sandbox {
                id: "agent".into(),
                agent: Some(Agent {
                    claude: true,
                    claude_asked: asked,
                    ..Default::default()
                }),
                ..Default::default()
            }],
            ..Default::default()
        };
        claude.want(&list, |_| Some(System::Linux));
    };
    let keeping = tokio::spawn(claude.clone().keep());
    let reaches = async |count: usize| {
        let arrives = async {
            while fetched.load(Ordering::Relaxed) < count {
                sleep(Duration::from_millis(20)).await;
            }
        };
        timeout(Duration::from_secs(60), arrives).await.unwrap();
        Instant::now()
    };

    let fails = async || {
        let mut state = claude.state();
        let failed = state.wait_for(|state| !state.problem.is_empty());
        timeout(Duration::from_secs(60), failed)
            .await
            .unwrap()
            .unwrap();
    };

    // Someone signed in before, and nobody asks. After 1, 2, 4 and again 4 seconds.
    want(0);
    let first = reaches(1).await;
    let took = reaches(5).await - first;
    assert!(took > Duration::from_secs(10), "{took:?}");
    assert!(took < Duration::from_secs(15), "{took:?}");

    // Once they ask, after 1 second, and then 1 again.
    fails().await;
    want(7);
    let asked = Instant::now();
    let took = reaches(7).await - asked;
    assert!(took < Duration::from_secs(5), "{took:?}");
    // The same question doesn't count twice, so the next pause is 2 seconds.
    fails().await;
    want(0);
    want(7);
    let took = reaches(8).await - asked;
    assert!(took > Duration::from_secs(4), "{took:?}");

    // Also if they ask during a try, which would be followed by 4 seconds.
    fails().await;
    hold.send_replace(true);
    reaches(9).await;
    want(8);
    hold.send_replace(false);
    let asked = Instant::now();
    let took = reaches(10).await - asked;
    assert!(took < Duration::from_secs(4), "{took:?}");
    keeping.abort();
}
