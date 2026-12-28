//! Programs for agent daemons that come from the server, with a stand-in for the server that can
//! send anything. No daemon runs one of them yet.

mod support;

use std::{
    collections::{HashMap, VecDeque},
    fs,
    io::Write,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
    path::Path,
    process::Stdio,
    sync::{Arc, Mutex},
    time::Duration,
};

use flate2::{Compression, write::GzEncoder};
use futures_util::{SinkExt, StreamExt};
use prost::Message;
use sha2::{Digest, Sha256};
use support::{TestDocker, helpers, no_claude, spec};
use swarm_protocol::{
    HOST_AGENT_REQUESTS, HOST_MODEL_REQUESTS, HOST_QUESTIONS, HOST_REQUESTS, PROTOCOL_VERSION,
    streams::{self, End, Stream, Tunnel},
    v1::{
        Agent, AgentProgram, Authorized, Challenge, FilePart, FromSandbox, HostPrograms, Limits,
        ProgramStart, ProgramState, Sandbox, SandboxReports, Sandboxes, ServerMessage,
        WantedPrograms, Welcome, WorkerMessage, program_state::State, sandbox::Wanted,
        server_message, worker_message,
    },
};
use swarm_worker::{
    agents::Program, backend::Backend, docker::Docker, keeper::Keeper, network::Network,
    programs::AgentPrograms,
};
use tempfile::TempDir;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    process::{Child, Command},
    sync::watch,
    task::JoinSet,
    time::{sleep, timeout},
};
use tokio_tungstenite::tungstenite;

const PATIENCE: Duration = Duration::from_secs(60);
const PART: usize = 256 * 1024;
const PAUSES: (Duration, Duration) = (Duration::from_secs(1), Duration::from_secs(4));

/// Says what is wrong if it has more than it should.
const WORKS: &str = r#"
import { existsSync, readdirSync, writeFileSync } from "node:fs"
import { networkInterfaces } from "node:os"
const refuses = (work) => { try { work(); return false } catch { return true } }
const wrong = {
  "a network": Object.keys(networkInterfaces()).some((name) => name !== "lo"),
  "a proxy": Object.keys(process.env).some((name) => /proxy/i.test(name)),
  "a helper": existsSync("/.swarm/helper"),
  "another user": process.getuid() !== 61000,
  "a home that isn't empty": readdirSync("/home/agent").length > 0,
  "a way to change itself": !refuses(() => writeFileSync(process.argv[1], "")),
  "another folder": process.argv[3] !== "/home/agent/check",
}
const found = Object.keys(wrong).find((name) => wrong[name])
console.log(found ? `failed: it has ${found}` : "works")
process.exit(found ? 1 : 0)
"#;
/// The last line tries to change how a page looks.
const FAILS: &str = r#"
console.log("start\nanswer a prompt")
console.error("why goes to the log")
console.log("failed: \u001b[31manswer a\u202e prompt\u0007")
process.exitCode = 1
"#;
const HANGS: &str = "setInterval(() => {}, 1000)";

/// What came with the worker. Answers with its own name, and can't do a check.
const OWN: &str = r#"// swarm-agent {"openCode":"1.0.0"}
import http from "node:http"
if (process.argv[2]) process.exit(9)
http.createServer((_, response) => response.end("the worker's own")).listen(Number(process.env.PORT), "127.0.0.1")
"#;

/// Large enough for several parts, also when it is packed.
fn program(check: &str) -> Vec<u8> {
    let mut padding = String::new();
    let mut last = Sha256::digest(check);
    while padding.len() < 4 * PART {
        last = Sha256::digest(last);
        padding.extend(last.iter().map(|byte| format!("{byte:02x}")));
    }
    format!("// swarm-agent {{\"openCode\":\"9.9.9\"}}\n{check}\n// {padding}\n").into_bytes()
}

fn pack(contents: &[u8]) -> Vec<u8> {
    let mut packed = GzEncoder::new(Vec::new(), Compression::fast());
    packed.write_all(contents).unwrap();
    packed.finish().unwrap()
}

fn sum(contents: &[u8]) -> Vec<u8> {
    Sha256::digest(contents).to_vec()
}

fn hex(sum: &[u8]) -> String {
    sum.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// How the server answers once. Without any of these, it sends what it was asked for.
#[derive(Clone, Copy)]
enum Fault {
    /// One byte of the program is another one, but it was packed like that.
    Changed,
    /// One byte of the packed file is another one.
    Damaged,
    /// There is more in it than the server said.
    Larger,
    /// The stream ends after the first part.
    CutOff,
    /// Nothing follows the first part.
    Stops,
    Refuses,
}

#[derive(Clone, Default)]
struct Server(Arc<Mutex<Serving>>);

#[derive(Default)]
struct Serving {
    programs: HashMap<Vec<u8>, Vec<u8>>,
    faults: VecDeque<Fault>,
    asked: Vec<Vec<u8>>,
}

impl Server {
    /// Returns what the list says about it.
    fn offer(&self, program: &[u8]) -> AgentProgram {
        let sha256 = sum(program);
        let mut serving = self.0.lock().unwrap();
        serving.programs.insert(sha256.clone(), program.into());
        AgentProgram {
            sha256,
            size: program.len() as u64,
            packed_size: pack(program).len() as u64,
            asked: 1,
        }
    }

    fn will(&self, faults: &[Fault]) {
        self.0.lock().unwrap().faults.extend(faults);
    }

    fn asked(&self) -> usize {
        self.0.lock().unwrap().asked.len()
    }

    async fn answer(self, mut stream: Stream) {
        let from: FromSandbox = streams::read(&mut stream).await.unwrap();
        assert!(from.sandbox_id.is_empty() && !from.models && !from.agent);
        let (mut program, fault) = {
            let mut serving = self.0.lock().unwrap();
            serving.asked.push(from.program.clone());
            let program = serving.programs[&from.program].clone();
            (program, serving.faults.pop_front())
        };
        let refuses = matches!(fault, Some(Fault::Refuses));
        let problem = if refuses { "Not\u{7} now." } else { "" };
        let start = ProgramStart {
            problem: problem.into(),
        };
        streams::write(&mut stream, &start).await.unwrap();
        if refuses {
            return;
        }
        let middle = program.len() / 2;
        match fault {
            Some(Fault::Changed) => program[middle] ^= 1,
            Some(Fault::Larger) => program.extend(vec![b' '; 100_000_000]),
            _ => {}
        }
        let mut packed = pack(&program);
        if let Some(Fault::Damaged) = fault {
            let middle = packed.len() / 2;
            packed[middle] ^= 1;
        }
        let parts = packed.chunks(PART);
        let count = parts.len();
        assert!(count > 2);
        for (number, part) in parts.enumerate() {
            let part = FilePart {
                contents: part.into(),
                last: number + 1 == count,
            };
            // The worker leaves as soon as something is wrong.
            if streams::write(&mut stream, &part).await.is_err() {
                return;
            }
            match fault {
                Some(Fault::CutOff) => return,
                Some(Fault::Stops) => std::future::pending().await,
                _ => {}
            }
        }
        let _ = stream.shutdown().await;
    }
}

fn wanted(programs: &[&AgentProgram]) -> Sandboxes {
    let programs = programs.iter().map(|&one| one.clone()).collect();
    Sandboxes {
        programs: Some(WantedPrograms { programs }),
        ..Default::default()
    }
}

/// A host whose worker is part of the test.
struct Host {
    docker: TestDocker,
    server: Server,
    folder: TempDir,
    keeper: Keeper,
    lock: watch::Sender<bool>,
    connection: JoinSet<()>,
}

impl Host {
    fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        fs::write(folder.path().join("agent-daemon.mjs"), OWN).unwrap();
        Self::with(TestDocker::new(), folder, false, |docker| docker)
    }

    fn with(
        docker: TestDocker,
        folder: TempDir,
        only_own: bool,
        change: impl FnOnce(Docker) -> Docker,
    ) -> Self {
        let backend = change(Docker::new(&docker.host, helpers()));
        let backends = HashMap::from([("docker", Arc::new(backend) as Arc<dyn Backend>)]);
        let (lock, unlocked) = watch::channel(false);
        let folders = vec![folder.path().to_owned()];
        let sent = AgentPrograms::with_pauses(folder.path(), &folders, only_own, PAUSES);
        let program = Program {
            sent: sent.unwrap(),
            folders,
            claude: no_claude(),
        };
        let mut host = Self {
            docker,
            server: Server::default(),
            folder,
            keeper: Keeper::start(backends, Network::new(100), unlocked, program),
            lock,
            connection: JoinSet::new(),
        };
        host.connect();
        host
    }

    /// Replaces the connection to the server.
    fn connect(&mut self) {
        let (server, worker) = tokio::io::duplex(64 * 1024);
        let serving = self.server.clone();
        let asked = HOST_QUESTIONS + HOST_MODEL_REQUESTS + HOST_AGENT_REQUESTS;
        let answer = move |stream| serving.clone().answer(stream);
        let (_, answering) = streams::connect(server, End::Near(HOST_REQUESTS, asked), answer);
        let far = End::Far(HOST_REQUESTS, asked);
        let (opener, asking) = streams::connect(worker, far, streams::refuse);
        self.connection = JoinSet::new();
        self.connection.spawn(answering);
        self.connection.spawn(asking);
        self.keeper.reach_server(opener);
    }

    fn state_of(&self, program: &AgentProgram) -> Option<ProgramState> {
        let mut states = self.keeper.programs().report().states.into_iter();
        states.find(|one| one.sha256 == program.sha256)
    }

    /// Waits until this is what the server hears about a program.
    async fn hears(&self, program: &AgentProgram, state: State, problem: &str) {
        let mut changes = self.keeper.programs().changes();
        let wait = async {
            loop {
                let found = self.state_of(program);
                if found.is_some_and(|one| one.state() == state && one.problem == problem) {
                    return;
                }
                changes.changed().await.unwrap();
            }
        };
        let waited = timeout(PATIENCE, wait).await;
        let now = self.state_of(program);
        assert!(waited.is_ok(), "never {state:?} {problem:?}, but {now:?}");
    }

    fn stored(&self) -> Vec<String> {
        files(self.folder.path())
    }

    async fn checks(&self) -> Vec<String> {
        checks(&self.docker.host).await
    }

    async fn no_check_is_left(&self) {
        no_check_is_left(&self.docker.host).await;
    }

    /// Waits for the container of a check, and returns its ID.
    async fn check_runs(&self) -> String {
        check_runs(&self.docker.host, "").await
    }
}

/// What is in the folder for programs of a worker.
fn files(folder: &Path) -> Vec<String> {
    let all = fs::read_dir(folder.join("agent-programs"));
    let all = all.into_iter().flatten().flatten();
    all.map(|one| one.file_name().into_string().unwrap())
        .collect()
}

/// All containers of checks, with whether they run.
async fn containers(host: &str) -> Vec<String> {
    let host = format!("label=swarm.host={host}");
    let filters = ["--filter", &host, "--filter", "label=swarm.check"];
    let format = "{{.ID}} {{.State}} {{.Label \"swarm.check\"}}";
    let found = Command::new("docker")
        .args(["ps", "-a", "--no-trunc", "--format", format])
        .args(filters)
        .output()
        .await
        .unwrap();
    assert!(found.status.success(), "{found:?}");
    let found = String::from_utf8(found.stdout).unwrap();
    found.lines().map(String::from).collect()
}

/// The same without those of the normal network.
async fn checks(host: &str) -> Vec<String> {
    let mut found = containers(host).await;
    found.retain(|line| line.contains(" program "));
    found
}

async fn no_check_is_left(host: &str) {
    let wait = async {
        while !checks(host).await.is_empty() {
            sleep(Duration::from_millis(100)).await;
        }
    };
    let waited = timeout(PATIENCE, wait).await;
    assert!(waited.is_ok(), "{:?}", checks(host).await);
}

async fn check_runs(host: &str, other_than: &str) -> String {
    let wait = async {
        loop {
            for one in checks(host).await {
                let (id, rest) = one.split_once(' ').unwrap();
                if rest.starts_with("running") && id != other_than {
                    return id.to_owned();
                }
            }
            sleep(Duration::from_millis(100)).await;
        }
    };
    timeout(PATIENCE, wait).await.unwrap()
}

#[tokio::test]
async fn a_program_arrives_and_works_while_daemons_keep_their_own() {
    let host = Host::new();
    let first = host.server.offer(&program(WORKS));
    let second = host.server.offer(&program(&format!("{WORKS}//")));
    let agent = Sandbox {
        id: spec("").id,
        owner_id: "riley".into(),
        wanted: Wanted::Running.into(),
        backend: "docker".into(),
        cpu_millis: 500,
        memory_mb: 256,
        agent: Some(Agent::default()),
        ..Default::default()
    };
    let list = Sandboxes {
        sandboxes: vec![agent.clone()],
        ..wanted(&[&first, &second])
    };
    host.keeper.want(list.clone());
    for one in [&first, &second] {
        host.hears(one, State::Ready, "").await;
        assert_eq!(host.state_of(one).unwrap().asked, 1);
    }
    host.no_check_is_left().await;
    let place = host.folder.path().join("agent-programs");
    let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&place), 0o700);
    let mut names = [&first, &second].map(|one| format!("{}.mjs", hex(&one.sha256)));
    for name in &names {
        assert_eq!(mode(&place.join(name)), 0o600);
    }
    let stored = || {
        let mut stored = host.stored();
        stored.sort();
        stored
    };
    names.sort();
    assert_eq!(stored(), names);

    let told = host.keeper.programs().report();
    assert_eq!(told.own_label, r#"{"openCode":"1.0.0"}"#);
    assert_eq!(told.own_sha256, sum(OWN.as_bytes()));
    assert!(!told.only_own);
    let ask = async {
        loop {
            if let Ok(mut stream) = host.keeper.open_agent(&agent.id, "riley").await {
                let request = "GET / HTTP/1.1\r\nHost: agent\r\nConnection: close\r\n\r\n";
                stream.write_all(request.as_bytes()).await.unwrap();
                stream.flush().await.unwrap();
                let mut answer = String::new();
                stream.read_to_string(&mut answer).await.unwrap();
                return answer;
            }
            sleep(Duration::from_millis(200)).await;
        }
    };
    let answer = timeout(PATIENCE, ask).await.unwrap();
    assert!(answer.ends_with("the worker's own"), "{answer}");
    let runs_own = |reports: &SandboxReports| {
        let program = reports.reports.first().and_then(|one| one.program.clone());
        program.is_some_and(|program| program.sha256 == told.own_sha256)
    };
    let mut reports = host.keeper.reports();
    let waited = timeout(PATIENCE, reports.wait_for(runs_own)).await;
    waited.unwrap().unwrap();

    // A server that says nothing about them, such as after a restore, deletes nothing.
    host.keeper.want(Sandboxes {
        programs: None,
        ..list.clone()
    });
    sleep(Duration::from_secs(1)).await;
    assert_eq!(stored(), names);
    let one = wanted(&[&second]);
    host.keeper.want(Sandboxes {
        sandboxes: list.sandboxes,
        ..one
    });
    let gone = async {
        while host.stored() != [format!("{}.mjs", hex(&second.sha256))] {
            sleep(Duration::from_millis(50)).await;
        }
    };
    timeout(PATIENCE, gone).await.unwrap();
    // It was still there, so nobody sent it again.
    host.hears(&second, State::Ready, "").await;
    assert_eq!(host.server.asked(), 2);
}

/// Nobody can start it again without its program.
#[tokio::test]
async fn what_a_daemon_runs_stays_until_that_is_gone() {
    let folder = tempfile::tempdir().unwrap();
    fs::write(folder.path().join("agent-daemon.mjs"), OWN).unwrap();
    let (id, runs) = (spec("").id, sum(b"runs"));
    let record = serde_json::json!({ &id: { "runs": hex(&runs) } });
    let place = folder.path().join("agent-daemons.json");
    fs::write(&place, record.to_string()).unwrap();
    let name = format!("{}.mjs", hex(&runs));
    fs::create_dir(folder.path().join("agent-programs")).unwrap();
    fs::write(folder.path().join("agent-programs").join(&name), "runs").unwrap();

    let host = Host::with(TestDocker::new(), folder, false, |docker| docker);
    let agent = Sandbox {
        id: id.clone(),
        owner_id: "riley".into(),
        wanted: Wanted::Stopped.into(),
        backend: "docker".into(),
        agent: Some(Agent::default()),
        ..Default::default()
    };
    host.keeper.want(Sandboxes {
        sandboxes: vec![agent],
        ..wanted(&[])
    });
    let tells = |reports: &SandboxReports| {
        let program = reports.reports.first().and_then(|one| one.program.as_ref());
        program.is_some_and(|program| program.sha256 == runs)
    };
    let mut reports = host.keeper.reports();
    let told = timeout(PATIENCE, reports.wait_for(tells)).await;
    told.unwrap().unwrap();
    assert_eq!(host.stored(), [name]);

    host.keeper.want(wanted(&[]));
    let gone = async {
        while !host.stored().is_empty() {
            sleep(Duration::from_millis(50)).await;
        }
    };
    timeout(PATIENCE, gone).await.unwrap();
    assert_eq!(fs::read_to_string(place).unwrap(), "{}");
}

#[tokio::test]
async fn what_arrives_damaged_is_never_used_and_fetched_again() {
    const DAMAGED: &str = "It was damaged on its way here.";
    const CUT_OFF: &str = "The connection to the server ended before all of it arrived.";
    let mut host = Host::new();
    let program = host.server.offer(&program(WORKS));
    let faults = [
        (Fault::Changed, DAMAGED),
        (Fault::Damaged, DAMAGED),
        (Fault::Larger, DAMAGED),
        (Fault::CutOff, CUT_OFF),
        (Fault::Refuses, "The server didn't send it."),
    ];
    for (count, (fault, problem)) in faults.into_iter().enumerate() {
        host.server.will(&[fault]);
        // Asks at once, instead of after a pause that gets longer.
        let program = AgentProgram {
            asked: count as i64,
            ..program.clone()
        };
        host.keeper.want(wanted(&[&program]));
        let asked = async {
            while host.server.asked() <= count {
                sleep(Duration::from_millis(20)).await;
            }
        };
        timeout(PATIENCE, asked).await.unwrap();
        host.hears(&program, State::Fetching, problem).await;
        let name = format!("{}.mjs", hex(&program.sha256));
        assert!(!host.stored().contains(&name), "{problem}");
        assert!(host.checks().await.is_empty());
    }

    // The whole connection ends, and the next one brings it.
    host.server.will(&[Fault::Stops]);
    let arrives = |host: &Host| {
        let state = host.state_of(&program).unwrap();
        state.state() == State::Fetching && state.problem.is_empty()
    };
    let begins = async {
        while !arrives(&host) {
            sleep(Duration::from_millis(5)).await;
        }
    };
    timeout(PATIENCE, begins).await.unwrap();
    host.connection = JoinSet::new();
    host.hears(&program, State::Fetching, CUT_OFF).await;
    host.connect();
    host.hears(&program, State::Ready, "").await;
    assert_eq!(host.stored(), [format!("{}.mjs", hex(&program.sha256))]);
    host.no_check_is_left().await;
}

#[tokio::test]
async fn a_program_that_is_too_large_isnt_even_asked_for() {
    let host = Host::new();
    let program = host.server.offer(&program(WORKS));
    let large = AgentProgram {
        size: (64 << 20) + 1,
        ..program.clone()
    };
    // Without a checksum, there is nothing to compare it with.
    let nameless = AgentProgram {
        sha256: vec![1; 31],
        ..program
    };
    host.keeper.want(wanted(&[&nameless, &large]));
    let problem = "It is larger than this host accepts.";
    host.hears(&large, State::Fetching, problem).await;
    assert!(host.state_of(&nameless).is_none());
    assert_eq!((host.server.asked(), host.stored().len()), (0, 0));
}

#[tokio::test]
async fn a_full_host_waits_with_the_check() {
    let host = Host::new();
    let program = host.server.offer(&program(WORKS));
    let list = |memory: u32| Sandboxes {
        limits: Some(Limits {
            memory_mb: Some(memory),
            ..Default::default()
        }),
        ..wanted(&[&program])
    };
    host.keeper.want(list(1023));
    let problem = "There is no room on this host to check it right now.";
    host.hears(&program, State::Waiting, problem).await;
    assert!(host.checks().await.is_empty());
    host.keeper.want(list(1024));
    host.hears(&program, State::Ready, "").await;
    assert_eq!(host.server.asked(), 1);
}

#[tokio::test]
async fn a_program_that_fails_its_check_says_where_and_waits_for_someone() {
    let host = Host::new();
    let fails = host.server.offer(&program(FAILS));
    host.keeper.want(wanted(&[&fails]));
    // Only the text itself is left of it.
    let part = "[31manswer a prompt";
    host.hears(&fails, State::Failed, part).await;
    host.no_check_is_left().await;
    // By itself, nothing changes any more.
    sleep(Duration::from_secs(7)).await;
    assert!(host.checks().await.is_empty());
    host.hears(&fails, State::Failed, part).await;

    let again = AgentProgram { asked: 2, ..fails };
    host.keeper.want(wanted(&[&again]));
    host.hears(&again, State::Checking, "").await;
    host.hears(&again, State::Failed, part).await;
    assert_eq!(host.state_of(&again).unwrap().asked, 2);
    assert_eq!(host.server.asked(), 1);
    host.no_check_is_left().await;
}

/// Such as the first one after a new connection, or while the server is closed after a restore.
#[tokio::test]
async fn a_list_that_says_nothing_about_programs_changes_nothing() {
    let host = Host::new();
    let place = host.folder.path().join("agent-programs");
    fs::create_dir(&place).unwrap();
    let leave_one = || fs::write(place.join("1.mjs"), "left").unwrap();
    let left = || host.stored().iter().any(|name| name == "1.mjs");
    // The worker has just started, so it doesn't know what the server wants.
    leave_one();
    host.keeper.want(Sandboxes::default());
    sleep(Duration::from_secs(1)).await;
    assert!(left());

    let works = host.server.offer(&program(WORKS));
    let fails = host.server.offer(&program(FAILS));
    let waits = host.server.offer(&program(&format!("{WORKS}//")));
    host.keeper.want(wanted(&[&works, &fails]));
    host.hears(&works, State::Ready, "").await;
    host.hears(&fails, State::Failed, "[31manswer a prompt")
        .await;
    assert!(!left());
    host.server.will(&[Fault::Refuses]);
    let list = wanted(&[&works, &fails, &waits]);
    host.keeper.want(list.clone());
    let refused = "The server didn't send it.";
    host.hears(&waits, State::Fetching, refused).await;

    let states = || host.keeper.programs().report().states;
    let before = states();
    leave_one();
    host.keeper.want(Sandboxes::default());
    // Longer than the pause before the next try.
    sleep(2 * PAUSES.0).await;
    assert_eq!(states(), before);
    assert_eq!(host.server.asked(), 3);
    assert!(left());

    host.keeper.want(list);
    // Nothing else had time to run since then.
    assert_eq!(states(), before);
    host.hears(&waits, State::Ready, "").await;
    assert_eq!(states()[..2], before[..2]);
    assert_eq!(host.server.asked(), 4);
    assert!(!left());
}

#[tokio::test]
async fn a_check_that_never_ends_is_ended() {
    let folder = tempfile::tempdir().unwrap();
    let limit = Duration::from_secs(2);
    let host = Host::with(TestDocker::new(), folder, false, |docker| {
        docker.checking_within(limit)
    });
    let hangs = host.server.offer(&program(HANGS));
    host.keeper.want(wanted(&[&hangs]));
    host.hears(&hangs, State::Failed, "It took too long.").await;
    host.no_check_is_left().await;
}

#[tokio::test]
async fn a_locked_host_ends_the_check() {
    let host = Host::new();
    let program = host.server.offer(&program(HANGS));
    host.keeper.want(wanted(&[&program]));
    let first = host.check_runs().await;
    host.lock.send_replace(true);
    host.no_check_is_left().await;
    host.hears(&program, State::Waiting, "").await;
    host.lock.send_replace(false);
    host.keeper.want(wanted(&[&program]));
    assert_ne!(host.check_runs().await, first);
    // Nobody wants it any more.
    host.keeper.want(wanted(&[]));
    host.no_check_is_left().await;
    assert!(host.stored().is_empty());
}

/// It removes what earlier ones left, which looks the same.
#[tokio::test]
async fn a_check_of_the_network_leaves_that_of_a_program_alone() {
    let docker = TestDocker::new();
    let backend = Arc::new(Docker::new(&docker.host, helpers()));
    let trying = backend.clone();
    let check = tokio::spawn(async move { trying.try_program(&program(HANGS)).await });
    let container = check_runs(&docker.host, "").await;
    let checked = async {
        let is_checking = |problem: &str| problem.contains("still checking");
        while (backend.readiness().await.normal_network.problem)
            .is_some_and(|one| is_checking(&one))
        {
            sleep(Duration::from_millis(100)).await;
        }
        // Its own containers go in the background.
        while containers(&docker.host).await.len() > 1 {
            sleep(Duration::from_millis(100)).await;
        }
    };
    timeout(PATIENCE, checked).await.unwrap();
    assert_eq!(check_runs(&docker.host, "").await, container);
    check.abort();
    no_check_is_left(&docker.host).await;
}

#[tokio::test]
async fn a_file_that_changed_on_the_host_is_fetched_again() {
    let host = Host::new();
    let good = program(WORKS);
    let program = host.server.offer(&good);
    let mut changed = good.clone();
    changed[good.len() / 2] ^= 1;
    let place = host.folder.path().join("agent-programs");
    fs::create_dir(&place).unwrap();
    let name = format!("{}.mjs", hex(&program.sha256));
    fs::write(place.join(&name), changed).unwrap();
    for left in ["0.part", "1.mjs"] {
        fs::write(place.join(left), "left").unwrap();
    }
    host.keeper.want(wanted(&[&program]));
    host.hears(&program, State::Ready, "").await;
    assert_eq!(host.server.asked(), 1);
    assert_eq!(host.stored(), std::slice::from_ref(&name));
    assert!(fs::read(place.join(name)).unwrap() == good);
}

/// The real daemon, as `./check` builds it.
#[tokio::test]
async fn our_own_program_passes_its_check() {
    let host = Host::new();
    let own = fs::read(helpers()[0].join("agent-daemon.mjs")).unwrap();
    let program = host.server.offer(&own);
    host.keeper.want(wanted(&[&program]));
    host.hears(&program, State::Ready, "").await;
    host.no_check_is_left().await;
}

/// The real worker, which joined a stand-in for the server.
struct RealWorker {
    docker: TestDocker,
    folder: TempDir,
    server: Server,
    listener: TcpListener,
    list: Sandboxes,
}

impl RealWorker {
    async fn new(program: &[u8]) -> Self {
        let (docker, folder) = (TestDocker::new(), tempfile::tempdir().unwrap());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let settings = serde_json::json!({ "server": address, "host_id": docker.host });
        let state = folder.path().join("state");
        fs::DirBuilder::new().mode(0o700).create(&state).unwrap();
        for (name, contents) in [
            ("settings.json", settings.to_string().into_bytes()),
            ("key", vec![7; 32]),
        ] {
            let mut file = fs::OpenOptions::new();
            let file = file.write(true).create_new(true).mode(0o600);
            let mut file = file.open(state.join(name)).unwrap();
            file.write_all(&contents).unwrap();
        }
        let server = Server::default();
        let list = wanted(&[&server.offer(program)]);
        Self {
            docker,
            folder,
            server,
            listener,
            list,
        }
    }

    fn state(&self) -> std::path::PathBuf {
        self.folder.path().join("state")
    }

    /// Returns it with all that it says about programs, from after its hello on. It is ended with
    /// force once the first one is dropped.
    async fn start(
        &self,
        only_own: Option<&str>,
    ) -> (Child, JoinSet<()>, watch::Receiver<HostPrograms>) {
        let mut command = Command::new(env!("CARGO_BIN_EXE_swarm-worker"));
        command
            .arg("run")
            .env_remove("SWARM_ONLY_OWN_AGENT")
            .env("SWARM_STATE_DIR", self.state())
            .env("SWARM_HELPER_DIR", &helpers()[0])
            .env("SWARM_TEST_NETWORK_CHECK", "off")
            .stdin(Stdio::null())
            .kill_on_drop(true);
        command.envs(only_own.map(|value| ("SWARM_ONLY_OWN_AGENT", value)));
        let worker = command.spawn().unwrap();
        let (sender, programs) = watch::channel(HostPrograms::default());
        let mut work = JoinSet::new();
        let accepted = timeout(PATIENCE, self.listener.accept()).await;
        let (stream, _) = accepted.unwrap().unwrap();
        let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
        let (server, list) = (self.server.clone(), self.list.clone());
        let host_id = self.docker.host.clone();
        work.spawn(async move {
            let frame = |body| {
                let message = ServerMessage { body: Some(body) };
                tungstenite::Message::Binary(message.encode_to_vec().into())
            };
            let authorized = |heartbeat_number| Authorized {
                heartbeat_number,
                outage_limit_seconds: 600,
            };
            let challenge = Challenge {
                protocol_version: PROTOCOL_VERSION,
                nonce: vec![1; 32],
            };
            let first = server_message::Body::Challenge(challenge);
            socket.send(frame(first)).await.unwrap();
            let (tunnel, requests) = Tunnel::new();
            let Tunnel {
                arrived,
                mut leaving,
            } = tunnel;
            let asked = HOST_QUESTIONS + HOST_MODEL_REQUESTS + HOST_AGENT_REQUESTS;
            let near = End::Near(HOST_REQUESTS + HOST_MODEL_REQUESTS, asked);
            let answer = move |stream| server.clone().answer(stream);
            let (_opener, answering) = streams::connect(requests, near, answer);
            let mut answers = JoinSet::new();
            answers.spawn(answering);
            let mut welcomed = false;
            loop {
                let message = tokio::select! {
                    message = socket.next() => message,
                    Some(bytes) = leaving.recv(), if welcomed => {
                        let body = server_message::Body::Tunnel(bytes.into());
                        socket.send(frame(body)).await.unwrap();
                        continue;
                    }
                };
                // The worker was ended.
                let Some(Ok(tungstenite::Message::Binary(message))) = message else {
                    return;
                };
                match WorkerMessage::decode(message).unwrap().body.unwrap() {
                    worker_message::Body::Hello(_) => {
                        let welcome = Welcome {
                            host_name: "attic".into(),
                            authorized: Some(authorized(0)),
                            host_id: host_id.clone(),
                            ..Default::default()
                        };
                        let list = server_message::Body::Sandboxes(list.clone());
                        for body in [server_message::Body::Welcome(welcome), list] {
                            socket.send(frame(body)).await.unwrap();
                        }
                        welcomed = true;
                    }
                    worker_message::Body::Heartbeat(beat) => {
                        let answer = server_message::Body::Authorized(authorized(beat.number));
                        socket.send(frame(answer)).await.unwrap();
                    }
                    worker_message::Body::Tunnel(bytes) => arrived.send(bytes.into()).unwrap(),
                    worker_message::Body::Programs(programs) => {
                        sender.send_replace(programs);
                    }
                    _ => {}
                }
            }
        });
        (worker, work, programs)
    }
}

async fn says(programs: &mut watch::Receiver<HostPrograms>, state: State) {
    let is = |told: &HostPrograms| told.states.iter().any(|one| one.state() == state);
    let waited = timeout(PATIENCE, programs.wait_for(is)).await;
    assert!(matches!(waited, Ok(Ok(_))), "never {state:?}");
}

#[tokio::test]
async fn a_worker_that_was_ended_in_a_check_starts_it_again() {
    let worker = RealWorker::new(&program(HANGS)).await;
    let host = worker.docker.host.clone();
    let (mut first, _work, mut programs) = worker.start(None).await;
    says(&mut programs, State::Checking).await;
    let left = check_runs(&host, "").await;
    first.kill().await.unwrap();
    assert_eq!(checks(&host).await.len(), 1);

    let (_second, _work, mut programs) = worker.start(None).await;
    says(&mut programs, State::Checking).await;
    check_runs(&host, &left).await;
    let old_is_gone = async {
        while checks(&host).await.iter().any(|one| one.starts_with(&left)) {
            sleep(Duration::from_millis(100)).await;
        }
    };
    timeout(PATIENCE, old_is_gone).await.unwrap();
    // It was stored, so nobody had to send it again.
    assert_eq!(worker.server.asked(), 1);
}

#[tokio::test]
async fn a_host_that_wants_only_its_own_takes_nothing_whatever_the_server_sends() {
    let worker = RealWorker::new(&program(WORKS)).await;
    // This one was here before somebody changed the setting.
    let (first, _work, mut programs) = worker.start(Some("0")).await;
    says(&mut programs, State::Ready).await;
    assert!(!programs.borrow().only_own);
    assert_eq!(files(&worker.state()).len(), 1);
    assert_eq!(worker.server.asked(), 1);
    drop(first);
    no_check_is_left(&worker.docker.host).await;

    let (_second, _work, mut programs) = worker.start(Some("1")).await;
    let told = timeout(PATIENCE, programs.wait_for(|told| told.only_own)).await;
    let told = told.unwrap().unwrap().clone();
    assert!(told.states.is_empty() && told.own_sha256.len() == 32);
    // Long enough for a look and for what comes after it.
    for _ in 0..80 {
        assert!(checks(&worker.docker.host).await.is_empty());
        sleep(Duration::from_millis(100)).await;
    }
    assert!(files(&worker.state()).is_empty());
    assert_eq!(worker.server.asked(), 1);
    assert!(programs.borrow().states.is_empty());
}
