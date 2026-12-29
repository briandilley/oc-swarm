//! Agent daemons in accounts of their own on a Mac, without Docker. A stand-in makes the accounts, so all of
//! them are this user. The rest is real: the worker's keeper, the helper with macOS's own confinement, Node
//! and the daemon's program. `crates/helper/tests/confined.rs` tries each way out.
#![cfg(target_os = "macos")]

mod support;

use std::{
    collections::HashMap,
    fs,
    io::{Read, Write},
    net::{SocketAddr, TcpListener},
    path::PathBuf,
    process::Command,
    sync::Arc,
    time::Duration,
};

use sha2::{Digest, Sha256};
use support::{
    Helper, NORMAL, PROXY, helpers, no_claude, no_programs, reply, spec,
    stand_in::{OWNER, StandIn},
};
use swarm_protocol::{
    ACCOUNTS, streams,
    v1::{
        Agent, ClaudeAccount, ClaudeSignIn, Machine, Network, Sandbox, Sandboxes, ShowTerminal,
        StartClaudeSignIn, TerminalInput, TerminalSize, claude_sign_in::Body as Asked,
        helper_reply::Body, sandbox::Wanted, sandbox_report::Status,
    },
};
use swarm_worker::{
    accounts::Accounts,
    agents::Program,
    backend::{Backend, Condition, Failure, Spec},
    claude::{Checked, Claude, Source},
    keeper::Keeper,
    network,
    node::Node,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::{Mutex, watch},
    time::{sleep, timeout},
};

/// Includes the time that a daemon takes to start on a busy computer.
const PATIENCE: Duration = Duration::from_secs(120);
/// All daemons here have the account of whoever runs the tests, and ending one also ends the others in its
/// account.
static ALONE: Mutex<()> = Mutex::const_new(());
/// Any ID, for an AI connection, a session and a plan.
const CONNECTION: &str = "33333333-3333-4333-8333-333333333333";
const KEY: &str = "key-that-nobody-else-sees";
const PROMPT: &str = "Write down that we need bread";
/// Stands in for an AI service. Its agent writes a file, and then says that it is done.
const SERVICE: &str = r#"
const server = require("node:http").createServer(async (request, response) => {
  let text = ""
  for await (const part of request) text += part
  const { messages, tools } = JSON.parse(text)
  const input = JSON.stringify({ path: "note.txt", content: "Bread" })
  const call = { index: 0, id: "one", type: "function", function: { name: "write", arguments: input } }
  const uses = tools && messages.at(-1).role === "user"
  const say = (delta, finish_reason = null) =>
    response.write(`data: ${JSON.stringify({ id: "x", created: 1, model: "small", object: "chat.completion.chunk", choices: [{ index: 0, delta, finish_reason }] })}\n\n`)
  response.writeHead(200, { "content-type": "text/event-stream" })
  say(uses ? { tool_calls: [call] } : { content: "Done" })
  say({}, uses ? "tool_calls" : "stop")
  response.end("data: [DONE]\n\n")
}).listen(0, "127.0.0.1", () => console.log(server.address().port))
"#;

fn sum(contents: &[u8]) -> String {
    let sum = Sha256::digest(contents);
    sum.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// This computer's own, so that no test downloads one.
fn node() -> Checked {
    let path = Command::new("node")
        .args(["-p", "process.execPath"])
        .output();
    let path = String::from_utf8(path.expect("this needs Node").stdout).unwrap();
    let path = PathBuf::from(path.trim());
    let sum = sum(&fs::read(&path).unwrap());
    Checked { path, sum }
}

/// Offers the stand-in for Claude Code. It starts with this computer's Node, which no daemon has in its path.
fn offer_claude() -> Source {
    let program = concat!(env!("CARGO_MANIFEST_DIR"), "/../../agent/tests/claude.mjs");
    let program = fs::read_to_string(program).unwrap();
    let (_, program) = program.split_once('\n').unwrap();
    let program = format!("#!{}\n{program}", node().path.display());
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}/claude", listener.local_addr().unwrap());
    let source = format!("{address} {}", sum(program.as_bytes()));
    std::thread::spawn(move || {
        for client in listener.incoming() {
            let mut client = client.unwrap();
            let _ = client.read(&mut [0; 4096]);
            let length = program.len();
            let head =
                format!("HTTP/1.1 200 OK\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n");
            let _ = client.write_all(&[head.as_bytes(), program.as_bytes()].concat());
        }
    });
    Source::default().or_stand_in(Some(source))
}

/// The service, until this is dropped.
struct Service {
    program: std::process::Child,
    address: SocketAddr,
}

impl Service {
    fn new() -> Self {
        let mut program = Command::new("node")
            .args(["-e", SERVICE])
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut port = String::new();
        let mut said = std::io::BufReader::new(program.stdout.as_mut().unwrap());
        std::io::BufRead::read_line(&mut said, &mut port).unwrap();
        let address = format!("127.0.0.1:{}", port.trim()).parse().unwrap();
        Self { program, address }
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        let _ = self.program.kill();
        let _ = self.program.wait();
    }
}

fn accounts(program: &StandIn) -> Accounts {
    program.backend("one").with_node(Node::at(node()))
}

fn daemon(id: &str, destinations: &[&str]) -> Sandbox {
    Sandbox {
        id: id.into(),
        owner_id: OWNER.into(),
        wanted: Wanted::Running.into(),
        backend: ACCOUNTS.into(),
        cpu_millis: 1000,
        memory_mb: 1024,
        agent: Some(Agent {
            destinations: destinations.iter().copied().map(Into::into).collect(),
            claude: true,
            ..Default::default()
        }),
        ..Default::default()
    }
}

/// Asks a daemon in the way that the server does.
async fn ask(keeper: &Keeper, id: &str, path: &str, body: &str) -> String {
    let asked = async {
        let mut stream = loop {
            match keeper.open_agent(id, OWNER).await {
                Ok(stream) => break stream,
                Err(_) => sleep(Duration::from_millis(200)).await,
            }
        };
        let length = body.len();
        let request = format!(
            "POST /{path} HTTP/1.1\r\nHost: agent\r\nContent-Length: {length}\r\n\
             Connection: close\r\n\r\n{body}"
        );
        stream.write_all(request.as_bytes()).await.unwrap();
        stream.flush().await.unwrap();
        let mut answer = String::new();
        stream.read_to_string(&mut answer).await.unwrap();
        answer
    };
    timeout(PATIENCE, asked).await.expect("the agent answers")
}

/// Everybody on a Mac can read these, for programs of every account.
fn command_lines() -> String {
    let all = Command::new("ps")
        .args(["-axww", "-o", "command="])
        .output();
    String::from_utf8_lossy(&all.unwrap().stdout).into_owned()
}

fn nothing_to_see(lines: &str) {
    for secret in [KEY, PROMPT, "auth.json", ".credentials.json", "opencode.db"] {
        let shown = lines.lines().find(|line| line.contains(secret));
        assert_eq!(shown, None, "{secret}");
    }
}

#[tokio::test]
async fn an_agent_works_without_docker_and_signs_in_to_claude() {
    let _alone = ALONE.lock().await;
    let program = StandIn::new();
    let service = Service::new();
    let folder = tempfile::tempdir().unwrap();
    let backends = HashMap::from([(ACCOUNTS, Arc::new(accounts(&program)) as Arc<dyn Backend>)]);
    let (_lock, unlocked) = watch::channel(false);
    let mut network = network::Network::new(100);
    network.stand_ins = HashMap::from([("ai.test".into(), service.address)]);
    let claude = Claude::new(folder.path().into(), offer_claude());
    let runs = Program {
        folders: helpers(),
        claude,
        sent: no_programs(),
    };
    let keeper = Keeper::start(backends, network, unlocked, runs);
    let (agent, own) = (spec("").id, spec("").id);
    let sandbox = Sandbox {
        id: own.clone(),
        owner_id: OWNER.into(),
        machine_id: "mac".into(),
        wanted: Wanted::Running.into(),
        backend: ACCOUNTS.into(),
        cpu_millis: 1000,
        memory_mb: 512,
        ..Default::default()
    };
    keeper.want(Sandboxes {
        sandboxes: vec![daemon(&agent, &["ai.test"]), sandbox],
        machines: vec![Machine {
            id: "mac".into(),
            network: Some(Network {
                kind: NORMAL.into(),
                ..Default::default()
            }),
            ..Default::default()
        }],
        ..Default::default()
    });
    let answer = ask(&keeper, &agent, "sessions", "null").await;
    assert!(answer.contains(r#"{"sessions":[]}"#), "{answer}");
    assert_eq!(program.count(&format!("make {agent} {OWNER} agent")), 1);
    let limited = "--max-old-space-size=512";
    assert!(command_lines().contains(limited), "nothing limits Node");

    // It asks its service through the worker, and works in its owner's sandbox.
    let connections = format!(
        r#"{{"services":[{{"id":"{CONNECTION}","provider":"compatible","address":"http://ai.test/v1",
        "key":"{KEY}","models":["small"]}}],"plan":false}}"#
    );
    let answer = ask(&keeper, &agent, "connections", &connections).await;
    assert!(answer.starts_with("HTTP/1.1 204 "), "{answer}");
    let prompt = format!(
        r#"{{"id":"msg_{CONNECTION}","text":"{PROMPT}","message":null,"files":[],"sandbox":"{own}",
        "folder":"one","connection":"{CONNECTION}","model":"small","plan":false,"first":true}}"#
    );
    let number = program.state().accounts[&own].1;
    let workspace = program.folder.path().join(format!("{number}/workspace"));
    fs::create_dir_all(workspace.join("one")).unwrap();
    let worked = async {
        let path = format!("sessions/{CONNECTION}/prompts");
        while !ask(&keeper, &agent, &path, &prompt)
            .await
            .starts_with("HTTP/1.1 204 ")
        {
            sleep(Duration::from_millis(200)).await;
        }
        loop {
            nothing_to_see(&command_lines());
            match fs::read_to_string(workspace.join("one/note.txt")) {
                Ok(note) if note == "Bread" => return,
                _ => sleep(Duration::from_millis(20)).await,
            }
        }
    };
    timeout(PATIENCE, worked).await.expect("the agent works");

    // Claude Code gets a terminal and its own folder there.
    let start = Asked::Start(StartClaudeSignIn {
        id: CONNECTION.into(),
        account: ClaudeAccount::Plan.into(),
        size: Some(TerminalSize {
            columns: 80,
            rows: 24,
        }),
        sign_in: "one".into(),
        own_folder: true,
    });
    let signs_in = async {
        while !keeper.claude().borrow().ready {
            sleep(Duration::from_millis(100)).await;
        }
        let home = program
            .folder
            .path()
            .join(format!("{}/home", program.state().accounts[&agent].1));
        while !home.join(".swarm-claude/claude").exists() {
            sleep(Duration::from_millis(100)).await;
        }
        let asked = async |asked| {
            let asked = ClaudeSignIn { body: Some(asked) };
            keeper
                .sign_in_to_claude(&agent, OWNER, asked)
                .await
                .unwrap()
        };
        let started = reply(&mut asked(start.clone()).await).await;
        assert!(matches!(started, Some(Body::Done(_))), "{started:?}");
        let show = Asked::Show(ShowTerminal {
            id: CONNECTION.into(),
            sign_in: "one".into(),
            ..Default::default()
        });
        let mut page = asked(show).await;
        let (mut said, mut typed) = (String::new(), false);
        while !said.contains("Signed in.") {
            nothing_to_see(&command_lines());
            match reply(&mut page).await {
                Some(Body::Stdout(shown)) => said.push_str(&String::from_utf8_lossy(&shown)),
                Some(Body::Exit(code)) => panic!("{code}: {said}"),
                Some(_) => {}
                None => panic!("{said}"),
            }
            if !typed && said.contains("Paste code") {
                typed = true;
                let input = TerminalInput {
                    typed: b"right\r".into(),
                    ..Default::default()
                };
                streams::write(&mut page, &input).await.unwrap();
            }
        }
        let login = home.join(format!(".swarm-daemon/claude-plans/{CONNECTION}"));
        while !login.exists() {
            sleep(Duration::from_millis(50)).await;
        }
    };
    timeout(PATIENCE, signs_in).await.expect("signing in works");
}

/// Everything in its home folder belongs to the daemon, also what the worker puts there.
#[tokio::test]
async fn what_an_agent_changes_only_runs_with_the_profile() {
    let _alone = ALONE.lock().await;
    let program = StandIn::new();
    let backends = HashMap::from([(ACCOUNTS, Arc::new(accounts(&program)) as Arc<dyn Backend>)]);
    let (_lock, unlocked) = watch::channel(false);
    let runs = Program {
        folders: helpers(),
        claude: no_claude(),
        sent: no_programs(),
    };
    let keeper = Keeper::start(backends, network::Network::new(100), unlocked, runs);
    let agent = daemon(&spec("").id, &[]);
    let want = |wanted: Wanted| {
        keeper.want(Sandboxes {
            sandboxes: vec![Sandbox {
                wanted: wanted.into(),
                ..agent.clone()
            }],
            ..Default::default()
        });
    };
    want(Wanted::Running);
    let ready = r#"{"sessions":[]}"#;
    assert!(
        ask(&keeper, &agent.id, "sessions", "null")
            .await
            .contains(ready)
    );

    let outside = TcpListener::bind("127.0.0.1:0").unwrap();
    outside.set_nonblocking(true).unwrap();
    let port = outside.local_addr().unwrap().port();
    let number = program.state().accounts[&agent.id].1;
    let home = program.folder.path().join(format!("{number}/home"));
    let gets_out = format!(
        "#!/bin/sh\ntouch {0}/$(basename $0).ran; echo x | nc -w 2 127.0.0.1 {port}\n",
        home.display()
    );
    let own = [".swarm-node/node", ".swarm-daemon.mjs"].map(|name| home.join(name));
    let theirs = own.clone().map(|file| fs::read(file).unwrap());
    for file in &own {
        fs::write(file, &gets_out).unwrap();
    }
    // This would do something, so the test isn't empty.
    let done = Command::new("sh").arg(&own[0]).status().unwrap();
    assert!(done.success() && outside.accept().is_ok());
    for name in [".zshenv", ".profile"] {
        fs::write(home.join(name), &gets_out).unwrap();
    }
    want(Wanted::Stopped);
    // Otherwise it may go on as if nobody had asked for that.
    let mut reports = keeper.reports();
    let stopped = reports.wait_for(|all| {
        let mut all = all.reports.iter();
        all.any(|one| one.id == agent.id && one.status() == Status::Stopped)
    });
    timeout(PATIENCE, stopped).await.unwrap().unwrap();
    want(Wanted::Running);
    assert!(
        ask(&keeper, &agent.id, "sessions", "null")
            .await
            .contains(ready)
    );
    // The worker has put its own files there again.
    for (file, theirs) in own.iter().zip(theirs) {
        let now = fs::read(file).unwrap();
        assert!(now == theirs, "{}: {} bytes", file.display(), now.len());
    }
    let error = outside.accept().unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::WouldBlock);
}

/// Its status says why. No program of the agent has run by then.
#[tokio::test]
async fn an_agent_that_cannot_be_confined_says_why() {
    let _alone = ALONE.lock().await;
    let program = StandIn::new();
    let backend = accounts(&program);
    // A helper that finds no profile answers like this to everything.
    program.state().no_home = true;
    let agent = Spec {
        owner: OWNER.into(),
        network: PROXY,
        daemon: true,
        ..spec("")
    };
    match backend.create(&agent).await {
        Err(Failure::Explained(problem)) => {
            let expected = "This agent doesn't start, because macOS can't keep it to its allowed";
            assert!(problem.starts_with(expected), "{problem}");
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(
        backend.list().await.unwrap()[0].condition,
        Condition::Incomplete
    );
}

#[tokio::test]
async fn an_agent_only_ever_has_the_proxy_and_a_sandbox_never() {
    let _alone = ALONE.lock().await;
    let program = StandIn::new();
    let backend = accounts(&program);
    let agent = Spec {
        owner: OWNER.into(),
        network: PROXY,
        daemon: true,
        ..spec("")
    };
    for wrong in [
        Spec {
            network: NORMAL,
            ..agent.clone()
        },
        Spec {
            daemon: false,
            ..agent.clone()
        },
    ] {
        assert!(backend.create(&wrong).await.is_err());
    }
    assert_eq!(program.count("make"), 0);
    backend.create(&agent).await.unwrap();
    let found = backend.list().await.unwrap();
    assert_eq!(
        (found[0].condition, found[0].network),
        (Condition::Running, PROXY)
    );
    backend.stop(&agent.id).await.unwrap();
    assert!(backend.start(&agent.id, NORMAL).await.is_err());

    // Another worker still knows what it is, and Node gets its new size.
    let backend = accounts(&program);
    backend.resize(&agent.id, 500, 4096).await.unwrap();
    let node = backend.node(&agent.id).await.unwrap().unwrap();
    assert_eq!(node.memory_mb, 2048);
    assert!(backend.start(&agent.id, NORMAL).await.is_err());
    backend.start(&agent.id, PROXY).await.unwrap();
    let helper = Helper::connect(&backend, &agent.id).await;
    let said = helper
        .shell("curl -s -m 3 http://192.0.2.1; echo $?; echo $HTTP_PROXY")
        .await
        .0;
    assert!(said.contains("http://127.0.0.1:"), "{said}");
}
