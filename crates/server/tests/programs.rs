//! The programs of agent daemons that hosts get from the server, with a stand-in for the worker.

mod support;

use std::{io::Write, path::PathBuf, time::Duration};

use ed25519_dalek::SigningKey;
use flate2::{Compression, read::MultiGzDecoder, write::GzEncoder};
use futures_util::future::{join, join_all};
use reqwest::StatusCode;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use support::{
    PATIENCE, Server, TestDatabase,
    browser::{Browser, PASSWORD, add_machine, done, invite, refused, set_access, set_up},
    builder::StandIn,
    worker::{FakeWorker, Fetching, add_host, create_code},
};
use swarm_protocol::{
    PROTOCOL_VERSION,
    streams::{self, Stream},
    v1::{
        AgentProgram, DaemonProgram, HostPrograms, ProgramStart, ProgramState, SandboxReport,
        SandboxReports, program_state::State, sandbox_report::Status, worker_message::Body,
    },
};
use tempfile::TempDir;
use tokio::{
    sync::{Notify, mpsc},
    time::{sleep, timeout},
};
use uuid::Uuid;

/// The first one whose workers can fetch programs.
const PROGRAMS_SINCE: u32 = 44;

fn label(version: &str, source: char, protocol: u32, oldest_worker: u32) -> String {
    let source = source.to_string().repeat(64);
    json!({ "openCode": version, "protocol": protocol, "oldestWorker": oldest_worker,
        "goesBackTo": [], "source": source })
    .to_string()
}

/// One that people can go back from.
fn with_way_back(label: &str, versions: &[&str]) -> String {
    let mut label: Value = serde_json::from_str(label).unwrap();
    label["goesBackTo"] = json!(versions);
    label.to_string()
}

/// A server with one administrator, one host, and programs to choose from.
struct Place {
    database: TestDatabase,
    server: Server,
    alex: Browser,
    folder: TempDir,
    key: SigningKey,
}

impl Place {
    async fn new() -> Self {
        let (database, server, alex) = set_up().await;
        let place = Self {
            database,
            server,
            alex,
            folder: TempDir::new().unwrap(),
            key: SigningKey::from_bytes(&[7; 32]),
        };
        let host = add_host(&place.alex, "Tower").await;
        let code = create_code(&place.alex, &host).await;
        let mut worker = FakeWorker::connect(&place.server).await;
        let hello = worker.hello(&place.key, &code);
        assert_eq!(worker.introduce(hello).await, Ok(()));
        place
    }

    /// Saves a program with this label, and starts the server with it. Returns its checksum.
    async fn bring(&mut self, label: &str) -> Vec<u8> {
        // Nothing that gzip makes much smaller, and larger than what fits on its way.
        let random = (0..40_000u32).flat_map(|n| Sha256::digest(n.to_be_bytes()));
        let mut contents = format!("// swarm-agent {label}\n").into_bytes();
        contents.extend(random);
        self.start_with(&contents).await;
        Sha256::digest(&contents).to_vec()
    }

    async fn start_with(&mut self, contents: &[u8]) {
        let mut packed = GzEncoder::new(Vec::new(), Compression::fast());
        packed.write_all(contents).unwrap();
        std::fs::write(self.file(), packed.finish().unwrap()).unwrap();
        self.start_again(true).await;
    }

    fn file(&self) -> PathBuf {
        self.folder.path().join("agent-daemon.mjs.gz")
    }

    async fn start_again(&mut self, with_program: bool) {
        let file = self.file().to_str().unwrap().to_owned();
        let settings = [("SWARM_AGENT_PROGRAM".to_owned(), file)];
        let settings = if with_program { &settings[..] } else { &[] };
        self.server.process.kill().await.unwrap();
        self.server.start_again(&self.database, settings).await;
    }

    async fn connect(&self, version: u32) -> FakeWorker {
        let mut worker = FakeWorker::connect(&self.server).await;
        let mut hello = worker.hello(&self.key, "");
        hello.protocol_version = version;
        assert_eq!(worker.introduce(hello).await, Ok(()));
        worker
    }

    /// A host that has said what came with its worker.
    async fn host_with(&self, own: &str) -> FakeWorker {
        let mut worker = self.connect(PROTOCOL_VERSION).await;
        worker.send(Body::Programs(told(own, Vec::new()))).await;
        worker
    }

    async fn overview(&self) -> Value {
        self.alex.json("/programs").await
    }

    /// Waits until any host is shown like this.
    async fn shows_any(&self, state: &str) {
        let is = |all: &Value| {
            let mut hosts = all["hosts"].as_array().unwrap().iter();
            hosts.any(|host| host["state"] == state)
        };
        self.alex.wait_for("/programs", is).await;
    }

    /// Waits until the only host is shown like this.
    async fn shows(&self, state: Value) -> Value {
        let is = |all: &Value| all["hosts"][0]["state"] == state;
        self.alex.wait_for("/programs", is).await["hosts"][0].clone()
    }
}

fn told(own_label: &str, states: Vec<ProgramState>) -> HostPrograms {
    HostPrograms {
        own_label: own_label.into(),
        own_sha256: vec![9; 32],
        only_own: false,
        states,
    }
}

fn state(sha256: &[u8], state: State, percent: u32, problem: &str) -> ProgramState {
    ProgramState {
        sha256: sha256.into(),
        state: state.into(),
        percent,
        problem: problem.into(),
        asked: 0,
    }
}

/// Reads lists until one has exactly this many programs. `None` is for a list that says nothing.
async fn wanted(worker: &mut FakeWorker, count: Option<usize>) -> Vec<AgentProgram> {
    let wanted = async {
        loop {
            let programs = worker.wanted_programs().await.map(|all| all.programs);
            if programs.as_ref().map(Vec::len) == count {
                return programs.unwrap_or_default();
            }
        }
    };
    timeout(PATIENCE, wanted).await.unwrap()
}

/// The next few lists say nothing about programs, even after the host told what it has.
async fn wants_nothing(worker: &mut FakeWorker) {
    for _ in 0..2 {
        assert_eq!(worker.wanted_programs().await, None);
    }
}

#[tokio::test]
async fn a_host_fetches_the_program_of_its_server() {
    let mut place = Place::new().await;
    let older = label("2.6.4", 'a', PROTOCOL_VERSION, 42);
    let mut worker = place.host_with(&older).await;
    wants_nothing(&mut worker).await;
    let shown = place.shows(Value::Null).await;
    assert_eq!(shown["openCode"], "2.6.4");
    assert_eq!(place.overview().await["openCode"], Value::Null);
    drop(worker);

    let newer = label("2.6.7", 'b', PROTOCOL_VERSION, 42);
    let sum = place.bring(&newer).await;
    let mut worker = place.host_with(&older).await;
    let [program] = wanted(&mut worker, Some(1)).await.try_into().unwrap();
    assert_eq!(program.sha256, sum);
    assert_eq!(program.asked, 0);
    let shown = place.shows(json!("waiting")).await;
    assert_eq!(shown["name"], "Tower");
    assert_eq!(place.overview().await["openCode"], "2.6.7");

    for (step, percent, problem, name) in [
        (State::Fetching, 40, "", "fetching"),
        (State::Waiting, 0, "The disk is full", "waiting"),
        (State::Checking, 0, "", "checking"),
        (State::Failed, 0, "answer a prompt", "failed"),
        (State::Ready, 0, "", "ready"),
    ] {
        let states = vec![state(&sum, step, percent, problem)];
        worker.send(Body::Programs(told(&older, states))).await;
        let has = |all: &Value| all["hosts"][0]["problem"] == problem;
        place.alex.wait_for("/programs", has).await;
        let shown = place.shows(json!(name)).await;
        assert_eq!(
            (&shown["percent"], &shown["problem"]),
            (&json!(percent), &json!(problem))
        );
    }

    let packed = worker
        .fetch(async |asks| Fetching::read(&mut asks.ask(&sum).await).await)
        .await
        .unwrap();
    assert_eq!(packed.len() as u64, program.packed_size);
    let mut contents = Vec::new();
    std::io::copy(&mut MultiGzDecoder::new(packed.as_slice()), &mut contents).unwrap();
    assert_eq!(contents.len() as u64, program.size);
    assert_eq!(Sha256::digest(&contents).to_vec(), sum);
}

#[tokio::test]
async fn only_hosts_that_take_a_program_get_it() {
    let mut place = Place::new().await;
    let newer = label("2.6.7", 'b', PROTOCOL_VERSION, PROGRAMS_SINCE);
    let older = label("2.6.4", 'a', PROTOCOL_VERSION, 42);
    let sum = place.bring(&newer).await;
    let refuses = async |worker: FakeWorker| {
        let read = async |asks: Fetching| Fetching::read(&mut asks.ask(&sum).await).await;
        let problem = worker.fetch(read).await.unwrap_err();
        assert!(problem.contains("for this host"), "{problem}");
    };

    // Its worker came with the same one, however that was built.
    let mut worker = place.host_with(&newer).await;
    wanted(&mut worker, Some(0)).await;
    place.shows(json!("current")).await;
    refuses(worker).await;

    // Its administrator refuses all.
    let mut worker = place.connect(PROTOCOL_VERSION).await;
    let only_own = HostPrograms {
        only_own: true,
        ..told(&older, vec![state(&sum, State::Ready, 0, "")])
    };
    worker.send(Body::Programs(only_own)).await;
    let shown = place.shows(json!("refuses")).await;
    assert_eq!(shown["openCode"], "2.6.4");
    wants_nothing(&mut worker).await;
    refuses(worker).await;

    // It is too old to fetch any.
    let mut worker = place.connect(PROGRAMS_SINCE - 1).await;
    wants_nothing(&mut worker).await;
    refuses(worker).await;

    // Another program than the one that it should have.
    let mut worker = place.host_with(&older).await;
    // Until then, the server still knows what the host told before.
    wanted(&mut worker, Some(1)).await;
    let other = async |asks: Fetching| {
        for sum in [&[0; 32][..], b"x", &[0; 1000]] {
            Fetching::read(&mut asks.ask(sum).await).await.unwrap_err();
        }
        Fetching::read(&mut asks.ask(&sum).await).await.unwrap();
    };
    worker.fetch(other).await;

    // The program needs a newer worker than any that exists.
    let too_new = label("9.0.0", 'c', PROTOCOL_VERSION, PROTOCOL_VERSION + 1);
    place.bring(&too_new).await;
    let mut worker = place.host_with(&older).await;
    place.shows(json!("tooOld")).await;
    wants_nothing(&mut worker).await;
}

#[tokio::test]
async fn after_a_restore_hosts_keep_what_they_have() {
    let mut place = Place::new().await;
    let sum = place
        .bring(&label("2.6.7", 'b', PROTOCOL_VERSION, 42))
        .await;
    place.server.process.kill().await.unwrap();
    place.database.finish_restore().await;
    place.start_again(true).await;
    let alex = &place.alex;
    done(alex.sign_in("alex", PASSWORD).await).await;

    let older = label("2.6.4", 'a', PROTOCOL_VERSION, 42);
    let mut worker = place.host_with(&older).await;
    place.shows(json!("waiting")).await;
    wants_nothing(&mut worker).await;
    let read = async |asks: Fetching| Fetching::read(&mut asks.ask(&sum).await).await;
    worker.fetch(read).await.unwrap_err();

    done(alex.post("/open", Value::Null).await).await;
    let mut worker = place.host_with(&older).await;
    wanted(&mut worker, Some(1)).await;
}

/// The server sends it from now on. It stops soon if nobody reads.
async fn starts(stream: &mut Stream) {
    let start = streams::read::<ProgramStart>(stream);
    let start = timeout(PATIENCE, start).await.unwrap().unwrap();
    assert_eq!(start.problem, "");
}

async fn waits(stream: &mut Stream) {
    let early = timeout(Duration::from_secs(1), Fetching::read(stream));
    assert!(early.await.is_err(), "it didn't wait");
}

#[tokio::test]
async fn four_hosts_fetch_at_once_and_each_only_one() {
    let mut place = Place::new().await;
    let new = label("2.6.7", 'b', PROTOCOL_VERSION, 42);
    let sum = place.bring(&new).await;
    let older = label("2.6.4", 'a', PROTOCOL_VERSION, 42);
    let mut hosts = Vec::new();
    for n in 1..=5 {
        let host = add_host(&place.alex, &format!("Host {n}")).await;
        let code = create_code(&place.alex, &host).await;
        let mut worker = FakeWorker::connect(&place.server).await;
        let hello = worker.hello(&SigningKey::from_bytes(&[n; 32]), &code);
        assert_eq!(worker.introduce(hello).await, Ok(()));
        worker.send(Body::Programs(told(&older, Vec::new()))).await;
        wanted(&mut worker, Some(1)).await;
        hosts.push(worker);
    }
    let last = hosts.pop().unwrap();
    let (started, mut all) = mpsc::unbounded_channel();
    let leave = Notify::new();
    let four = join_all(hosts.into_iter().map(|worker| {
        worker.fetch(async |asks| {
            let mut stream = asks.ask(&sum).await;
            starts(&mut stream).await;
            started.send(()).unwrap();
            leave.notified().await;
        })
    }));
    let fifth = last.fetch(async |asks| {
        for _ in 0..4 {
            all.recv().await.unwrap();
        }
        let mut stream = asks.ask(&sum).await;
        waits(&mut stream).await;
        leave.notify_one();
        starts(&mut stream).await;
        // Now this host has its one.
        let mut second = asks.ask(&sum).await;
        leave.notify_waiters();
        waits(&mut second).await;
        drop(stream);
        Fetching::read(&mut second).await.unwrap();
    });
    timeout(PATIENCE, join(four, fifth)).await.unwrap();
}

/// The one from before, so that people can go back, and whatever an agent daemon runs.
#[tokio::test]
async fn the_server_keeps_what_someone_may_need() {
    let mut place = Place::new().await;
    let versions = "SELECT string_agg(label->>'openCode' || CASE WHEN own THEN ' own' ELSE '' END,
         ', ' ORDER BY label->>'openCode') FROM agent_programs";
    let of = |version: &str, source| label(version, source, PROTOCOL_VERSION, 42);
    let first = place.bring(&of("1.0.0", 'a')).await;
    place.start_again(true).await;
    assert_eq!(place.database.text(versions).await, "1.0.0 own");
    place.bring(&of("2.0.0", 'b')).await;
    assert_eq!(place.database.text(versions).await, "1.0.0, 2.0.0 own");
    place.bring(&of("3.0.0", 'c')).await;
    assert_eq!(place.database.text(versions).await, "2.0.0, 3.0.0 own");

    // Back to an earlier server. The one from before is the newer one then.
    assert_eq!(place.bring(&of("1.0.0", 'a')).await, first);
    assert_eq!(place.database.text(versions).await, "1.0.0 own, 3.0.0");

    // Without a program, or with a damaged one, everything else works.
    for damage in [
        None,
        Some(b"no program".as_slice()),
        Some(b"// swarm-agent {}\n"),
    ] {
        match damage {
            None => place.start_again(false).await,
            Some(contents) => place.start_with(contents).await,
        }
        assert_eq!(place.overview().await["openCode"], Value::Null);
        assert_eq!(place.database.text(versions).await, "1.0.0");
    }
    std::fs::write(place.file(), "not packed").unwrap();
    place.start_again(true).await;
    assert_eq!(place.overview().await["openCode"], Value::Null);
}

#[tokio::test]
async fn nobody_else_sees_programs_and_hosts_cant_make_them_up() {
    let mut place = Place::new().await;
    let sum = place
        .bring(&label("2.6.7", 'b', PROTOCOL_VERSION, 42))
        .await;
    let (_, riley) = invite(&place.server, &place.alex, "riley").await;
    refused(riley.get("/programs").await, StatusCode::FORBIDDEN).await;
    let stranger = Browser::new(&place.server, "Someone");
    refused(stranger.get("/programs").await, StatusCode::UNAUTHORIZED).await;

    let mut worker = place.connect(PROTOCOL_VERSION).await;
    let long = "x".repeat(2000) + "\0";
    let states = vec![
        state(&[5; 32], State::Ready, 0, ""),
        state(b"short", State::Ready, 0, ""),
        state(&sum, State::Failed, 4_000_000_000, &long),
    ];
    let lie = r#"{"openCode":"<b>","protocol":44,"oldestWorker":1,"source":"x"}"#;
    worker.send(Body::Programs(told(lie, states))).await;
    let shown = place.shows(json!("failed")).await;
    assert_eq!(shown["openCode"], Value::Null);
    assert_eq!(shown["percent"], 100);
    assert_eq!(shown["problem"], "x".repeat(500));
    assert_eq!(place.database.count("agent_programs").await, "1");
    assert_eq!(place.database.count("host_programs").await, "1");

    // Only the first eight count, so that a host can't keep the server busy.
    let mut states = vec![state(&[5; 32], State::Ready, 0, ""); 8];
    states.push(state(&sum, State::Ready, 0, ""));
    let other = label("2.6.4", 'a', PROTOCOL_VERSION, 42);
    worker.send(Body::Programs(told(&other, states))).await;
    let has_heard = |all: &Value| all["hosts"][0]["openCode"] == "2.6.4";
    place.alex.wait_for("/programs", has_heard).await;
    place.shows(json!("failed")).await;
}

#[tokio::test]
async fn an_administrator_chooses_what_each_host_runs() {
    let mut place = Place::new().await;
    let version = |version: &str, source| label(version, source, PROTOCOL_VERSION, 42);
    let first = place.bring(&version("2.6.7", 'b')).await;
    let second = add_host(&place.alex, "Attic").await;
    let mut worker = place.host_with(&version("2.6.4", 'a')).await;
    wanted(&mut worker, Some(1)).await;
    let shown = place.overview().await;
    let choice = json!({ "program": shown["program"], "mark": shown["mark"], "hosts": [second.rsplit("/").next()] });
    let (_, riley) = invite(&place.server, &place.alex, "riley").await;
    refused(
        riley.post("/programs/use", choice.clone()).await,
        StatusCode::FORBIDDEN,
    )
    .await;

    // Only the one that Alex chose. The page that they saw is old after that.
    done(place.alex.post("/programs/use", choice.clone()).await).await;
    let chosen = |all: &Value| {
        let hosts = all["hosts"].as_array().unwrap().iter();
        let chosen = hosts.filter(|host| host["chosen"] == true);
        chosen
            .map(|host| host["name"].to_string())
            .collect::<Vec<_>>()
    };
    let shown = place.overview().await;
    assert_eq!(chosen(&shown), ["\"Attic\""]);
    refused(
        place.alex.post("/programs/use", choice.clone()).await,
        StatusCode::CONFLICT,
    )
    .await;

    let with = |hosts: Value| json!({ "program": shown["program"], "mark": shown["mark"], "hosts": hosts });
    let missing = with(json!([Uuid::new_v4()]));
    refused(
        place.alex.post("/programs/use", missing).await,
        StatusCode::NOT_FOUND,
    )
    .await;
    let mut unknown = with(Value::Null);
    unknown["program"] = json!("ab".repeat(32));
    refused(
        place.alex.post("/programs/use", unknown).await,
        StatusCode::CONFLICT,
    )
    .await;
    done(place.alex.post("/programs/use", with(Value::Null)).await).await;
    assert_eq!(chosen(&place.overview().await).len(), 2);
    let events = place.alex.json("/audit").await.to_string();
    assert!(events.contains("From 2.6.4 to 2.6.7"), "{events}");

    // After an update of the server, hosts keep that one until someone chooses again.
    let newer = place.bring(&version("2.6.8", 'c')).await;
    place.bring(&version("2.6.9", 'd')).await;
    let mut worker = place.host_with(&version("2.6.4", 'a')).await;
    let programs = wanted(&mut worker, Some(2)).await;
    assert_eq!(programs[0].sha256, first);
    assert!(programs.iter().all(|one| one.sha256 != newer));
    assert!(chosen(&place.overview().await).is_empty());

    // One that refuses isn't among all, and can't be chosen.
    worker
        .send(Body::Programs(HostPrograms {
            only_own: true,
            ..told("", Vec::new())
        }))
        .await;
    place.shows_any("refuses").await;
    let shown = place.overview().await;
    let tower = shown["hosts"][1]["id"].clone();
    let mut choice =
        json!({ "program": shown["program"], "mark": shown["mark"], "hosts": [tower] });
    refused(
        place.alex.post("/programs/use", choice.clone()).await,
        StatusCode::CONFLICT,
    )
    .await;
    choice["hosts"] = Value::Null;
    done(place.alex.post("/programs/use", choice).await).await;
    assert_eq!(chosen(&place.overview().await), ["\"Attic\""]);
}

/// A daemon can know more or less than its worker.
#[tokio::test]
async fn a_daemon_has_a_protocol_of_its_own() {
    let mut place = Place::new().await;
    let sum = place.bring(&label("2.6.7", 'b', 37, 30)).await;
    let knows =
        "SELECT coalesce(daemon_protocol(h.id, u.id)::text, 'nothing') FROM hosts h, users u";
    let worker = place.connect(PROTOCOL_VERSION).await;
    drop(worker);
    let own = PROTOCOL_VERSION.to_string();
    assert_eq!(place.database.text(knows).await, own);
    let hex: String = sum.iter().map(|byte| format!("{byte:02x}")).collect();
    let agent = format!(
        "INSERT INTO agents (id, host_id, owner_id, backend, cpu_millis, memory_mb, program)
         SELECT gen_random_uuid(), h.id, u.id, 'docker', 1000, 1024, '\\x{hex}'
         FROM hosts h, users u"
    );
    place.database.run(&agent).await;
    assert_eq!(place.database.text(knows).await, "37");

    // One that nobody knows came with the worker.
    let other = "UPDATE agents SET program = sha256('other')";
    place.database.run(other).await;
    assert_eq!(place.database.text(knows).await, own);

    // An older worker can only run its own.
    place
        .database
        .run(&format!("UPDATE agents SET program = '\\x{hex}'"))
        .await;
    drop(place.connect(PROGRAMS_SINCE - 1).await);
    let older = (PROGRAMS_SINCE - 1).to_string();
    let known = async {
        while place.database.text(knows).await != older {
            sleep(Duration::from_millis(50)).await;
        }
    };
    timeout(PATIENCE, known).await.unwrap();
}

/// A machine with one session of Alex, as a real host would leave it, and the server's program ready.
struct Working {
    place: Place,
    worker: FakeWorker,
    sum: Vec<u8>,
}

const SESSION: &str = "11111111-1111-4111-8111-111111111111";
const OTHER: &str = "22222222-2222-4222-8222-222222222222";
/// What came with the worker, see `told`.
const OWN: [u8; 32] = [9; 32];

impl Working {
    async fn new() -> Self {
        let mut place = Place::new().await;
        let program = label("2.6.7", 'b', PROTOCOL_VERSION, 42);
        let sum = place.bring(&with_way_back(&program, &["2.6.4"])).await;
        let shown = place.overview().await;
        let host = format!("/hosts/{}", shown["hosts"][0]["id"].as_str().unwrap());
        let machine = add_machine(&place.alex, &host, "Tests", "linux").await;
        let alex = place.alex.json("/people").await[0]["id"].clone();
        let alex = format!("/people/{}", alex.as_str().unwrap());
        set_access(&place.alex, &machine, &alex, true).await;
        let sql = format!(
            "INSERT INTO agents (host_id, owner_id, backend, cpu_millis, memory_mb, reported)
             SELECT h.id, u.id, 'docker', 1000, 1024, 'running' FROM hosts h, users u;
             INSERT INTO sandboxes (machine_id, owner_id, name, backend, image, cpu_millis, memory_mb,
                 reported)
             SELECT m.id, u.id, 'Tests', 'docker', 'alpine', 500, 128, 'running'
             FROM machines m, users u;
             INSERT INTO sessions (id, owner_id, agent_id, machine_id, machine_name, sandbox_id, model)
             SELECT one::uuid, a.owner_id, a.id, machine_id, 'Tests', b.id, 'small'
             FROM agents a, sandboxes b, unnest(ARRAY['{SESSION}', '{OTHER}']) one"
        );
        place.database.run(&sql).await;
        let worker = place.connect(PROTOCOL_VERSION).await;
        let mut working = Self { place, worker, sum };
        working.says(State::Ready).await;
        working
    }

    async fn says(&mut self, now: State) {
        let own = label("2.6.4", 'a', PROTOCOL_VERSION, 42);
        let states = vec![state(&self.sum, now, 0, "")];
        self.worker.send(Body::Programs(told(&own, states))).await;
    }

    async fn choose(&self) {
        let shown = self.place.overview().await;
        let choice = json!({ "program": shown["program"], "mark": shown["mark"] });
        done(self.place.alex.post("/programs/use", choice).await).await;
    }

    /// What the host says about the daemon.
    async fn runs(&mut self, program: DaemonProgram) {
        let id = self.place.database.text("SELECT id::text FROM agents");
        let id = id.await;
        self.runs_for(&id, program).await;
    }

    async fn runs_for(&mut self, agent: &str, program: DaemonProgram) {
        self.reports(agent, Status::Running, program).await;
    }

    async fn reports(&mut self, agent: &str, status: Status, program: DaemonProgram) {
        // Its container runs, unless it was stopped.
        let workspace = match status {
            Status::Stopped => "",
            _ => "/workspace",
        };
        let report = SandboxReport {
            id: agent.into(),
            status: status.into(),
            workspace: workspace.into(),
            program: Some(program),
            ..Default::default()
        };
        let reports = vec![report];
        let reports = SandboxReports {
            reports,
            ..Default::default()
        };
        self.worker.send(Body::SandboxReports(reports)).await;
    }

    /// Reads lists until the daemon should run this. Empty is for what came with the worker.
    async fn should_run(&mut self, program: &[u8]) {
        let told = async {
            loop {
                let list = self.worker.list().await;
                let mut agents = list.sandboxes.into_iter().filter_map(|one| one.agent);
                if agents.next().unwrap().program == program {
                    return;
                }
            }
        };
        timeout(PATIENCE, told).await.unwrap();
    }

    /// Waits until the database says this about the daemon.
    async fn is(&self, what: &str) {
        let query = format!("SELECT ({what})::text FROM agents");
        let is = async {
            while self.place.database.text(&query).await != "true" {
                sleep(Duration::from_millis(100)).await;
            }
        };
        let is = timeout(PATIENCE, is).await;
        assert!(is.is_ok(), "never {what}");
    }

    async fn goes_back(&self) -> reqwest::Response {
        let mark = self.place.overview().await["mark"].clone();
        let back = json!({ "mark": mark });
        self.place.alex.post("/programs/back", back).await
    }

    async fn tries_again(&self) {
        let host = self.place.overview().await["hosts"][0]["id"].clone();
        let path = format!("/hosts/{}/program/retry", host.as_str().unwrap());
        done(self.place.alex.post(&path, Value::Null).await).await;
    }

    /// Waits until administrators see something about the only host.
    async fn shows(&self, is: impl Fn(&Value) -> bool) -> Value {
        let is = |all: &Value| is(&all["hosts"][0]);
        self.place.alex.wait_for("/programs", is).await["hosts"][0].clone()
    }

    /// Until the server has certainly looked again.
    async fn looks(&self) {
        sleep(Duration::from_secs(6)).await;
    }
}

/// `works` is for what is over soon, and `waits` for what can take a day.
#[tokio::test]
async fn a_daemon_only_changes_when_nobodys_work_is_lost() {
    let working = Working::new().await;
    let database = &working.place.database;
    let ties =
        "SELECT concat_ws(' ', CASE WHEN works THEN 'works' END, CASE WHEN waits THEN 'waits' END)
         FROM agent_ties";
    assert_eq!(database.text(ties).await, "");
    let set = |what: &str| format!("UPDATE sessions SET {what} WHERE id = '{SESSION}'");
    let prompt = |sent: bool| {
        format!(
            "INSERT INTO session_prompts (id, session_id, text, sent)
             VALUES ('msg_1', '{SESSION}', 'Hello', {sent})"
        )
    };
    let question = |since: &str| {
        format!(
            "UPDATE sessions SET working = true WHERE id = '{SESSION}';
             INSERT INTO session_questions (session_id, id, asked_at)
             VALUES ('{SESSION}', 'one', now() - interval '{since}')"
        )
    };
    let command = |on_purpose: bool, since: &str| {
        format!(
            "INSERT INTO session_commands (session_id, id, command, on_purpose, since)
             VALUES ('{SESSION}', 'one', 'sleep', {on_purpose}, now() - interval '{since}')"
        )
    };
    let plan = |what: &str| {
        format!(
            "INSERT INTO ai_connections (id, owner_id, name, provider)
             SELECT gen_random_uuid(), owner_id, 'Plan', 'claude-plan' FROM agents;
             INSERT INTO plan_logins (id, plan_id, agent_id)
             SELECT gen_random_uuid(), c.id, a.id FROM ai_connections c JOIN agents a USING (owner_id)
             WHERE provider = 'claude-plan';
             UPDATE plan_logins SET {what}"
        )
    };
    let unused = "UPDATE sandboxes SET used_at = now() - interval '3 days';
         UPDATE sessions SET active_at = now() - interval '3 days';";
    for (sql, expected) in [
        (set("working = true"), "works"),
        (set("helping = true"), "works"),
        (set("behind = true"), "works"),
        (set("stopping = true"), "works"),
        // Nothing was heard of it for so long that it counts as done.
        (
            set("working = true, active_at = now() - interval '25 hours'"),
            "",
        ),
        (set("working = true, lost = true"), ""),
        (prompt(true), "works"),
        // The next daemon can have it.
        (prompt(false), ""),
        (question("1 minute"), "waits"),
        (question("25 hours"), ""),
        (command(false, "1 minute"), "waits"),
        (command(true, "1 minute"), "waits"),
        (format!("{unused} {}", command(true, "3 days")), ""),
        (
            plan("signing_in_until = now() + interval '5 minutes'"),
            "waits",
        ),
        (plan("signing_out = true"), "waits"),
        (plan("signed_in = true"), ""),
        ("UPDATE agents SET logins_unchecked = true".into(), "works"),
        (
            "UPDATE agents SET after_restore = 'history'".into(),
            "works",
        ),
        (
            "INSERT INTO deleted_sessions (id, agent_id) SELECT gen_random_uuid(), id FROM agents"
                .into(),
            "works",
        ),
    ] {
        // In a change that never happens, so that each starts from the same.
        let mut change = database.hold(&sql).await;
        let found: String = sqlx::query_scalar(sqlx::AssertSqlSafe(ties))
            .fetch_one(&mut change)
            .await
            .unwrap();
        assert_eq!(found, expected, "{sql}");
    }
}

#[tokio::test]
async fn a_daemon_changes_once_its_agents_are_done() {
    let mut working = Working::new().await;
    working.should_run(&[]).await;
    let work =
        |working: bool| format!("UPDATE sessions SET working = {working} WHERE id = '{SESSION}'");
    working.place.database.run(&work(true)).await;
    working.choose().await;
    // Others wait for it for a while.
    working.is("held_since IS NOT NULL").await;
    working.is("wanted_program IS NULL").await;
    working.place.database.run(&work(false)).await;
    let sum = working.sum.clone();
    working.should_run(&sum).await;
    working
        .is("changing_since IS NOT NULL AND held_since IS NULL")
        .await;

    // It still says what it runs until it has changed.
    let runs = |sha256: &[u8]| DaemonProgram {
        sha256: sha256.into(),
        ..Default::default()
    };
    working.runs(runs(&OWN)).await;
    working
        .is("program IS NOT NULL AND changing_since IS NOT NULL")
        .await;
    working.runs(runs(&sum)).await;
    working
        .is("changing_since IS NULL AND program = wanted_program")
        .await;
}

#[tokio::test]
async fn what_can_take_a_day_holds_up_no_prompts() {
    let working = Working::new().await;
    let database = &working.place.database;
    let sql = format!(
        "UPDATE sessions SET working = true;
         INSERT INTO session_questions (session_id, id) VALUES ('{SESSION}', 'one')"
    );
    database.run(&sql).await;
    working.choose().await;
    working.looks().await;
    working
        .is("held_since IS NULL AND wanted_program IS NULL")
        .await;
    // Once it is answered, only the other one is still at work.
    database.run("DELETE FROM session_questions").await;
    working
        .is("held_since IS NOT NULL AND wanted_program IS NULL")
        .await;
}

#[tokio::test]
async fn a_daemon_that_cant_change_keeps_what_it_has() {
    let mut working = Working::new().await;
    // It isn't ready on the host yet.
    working.says(State::Checking).await;
    working.choose().await;
    working.looks().await;
    working
        .is("wanted_program IS NULL AND held_since IS NULL")
        .await;
    working.says(State::Ready).await;
    let sum = working.sum.clone();
    working.should_run(&sum).await;

    let mut failed = DaemonProgram {
        sha256: OWN.into(),
        failed_sha256: sum.clone(),
        problem: "go on with a session\0".into(),
        // About something from before.
        asked: 7,
    };
    working.runs(failed.clone()).await;
    working
        .is("program IS NOT NULL AND changing_since IS NOT NULL")
        .await;
    failed.asked = 0;
    working.runs(failed).await;
    working
        .is("failed_program IS NOT NULL AND changing_since IS NULL")
        .await;
    working.is("program_problem = 'go on with a session'").await;
    working.should_run(&[]).await;
    // Nobody tries it again by itself.
    working.looks().await;
    working
        .is("wanted_program IS NULL AND held_since IS NULL")
        .await;
}

/// Whatever was chosen before.
#[tokio::test]
async fn a_host_that_begins_to_refuse_runs_its_own() {
    let mut working = Working::new().await;
    working.choose().await;
    let sum = working.sum.clone();
    working.should_run(&sum).await;
    let own = label("2.6.4", 'a', PROTOCOL_VERSION, 42);
    let only_own = HostPrograms {
        only_own: true,
        ..told(&own, Vec::new())
    };
    working.worker.send(Body::Programs(only_own)).await;
    working.should_run(&[]).await;

    // Its own can't go on with these files, so nothing runs. The host wasn't asked for this.
    let raise = "UPDATE agents SET program_asked = 3";
    working.place.database.run(raise).await;
    let id = "SELECT id::text FROM agents";
    let stuck = SandboxReport {
        id: working.place.database.text(id).await,
        status: Status::Failed.into(),
        problem: "An administrator has to look at it.".into(),
        program: Some(DaemonProgram {
            sha256: sum.clone(),
            failed_sha256: OWN.into(),
            problem: "go on with a session".into(),
            asked: 0,
        }),
        ..Default::default()
    };
    let reports = SandboxReports {
        reports: vec![stuck],
        ..Default::default()
    };
    working.worker.send(Body::SandboxReports(reports)).await;
    let shown = working.shows(|host| host["problem"] != "").await;
    assert_eq!(shown["state"], "refuses");
    assert_eq!(shown["problem"], "go on with a session");
    // Its owner hears it where they work.
    let works =
        format!("UPDATE sessions SET working = true, active_at = now() WHERE id = '{SESSION}'");
    working.place.database.run(&works).await;
    let session = format!("/sessions/{SESSION}");
    let says = |one: &Value| one["problem"] == "An administrator has to look at it.";
    working.place.alex.wait_for(&session, says).await;

    // A newer one can.
    working.runs(runs(&OWN)).await;
    working.shows(|host| host["problem"] == "").await;
    working
        .is("failed_program IS NULL AND program_problem = ''")
        .await;
}

fn runs(sha256: &[u8]) -> DaemonProgram {
    DaemonProgram {
        sha256: sha256.into(),
        ..Default::default()
    }
}

/// With the same rules as an update.
#[tokio::test]
async fn an_administrator_goes_back_to_the_version_from_before() {
    let mut working = Working::new().await;
    let sum = working.sum.clone();
    assert_eq!(working.shows(|_| true).await["goesBackTo"], Value::Null);
    refused(working.goes_back().await, StatusCode::CONFLICT).await;
    let before = working.place.overview().await;
    working.choose().await;
    working.should_run(&sum).await;
    working.runs(runs(&sum)).await;
    let shown = working.shows(|host| host["state"] == "current").await;
    assert_eq!(shown["goesBackTo"], "2.6.4");
    let old = json!({ "mark": before["mark"] });
    let old = working.place.alex.post("/programs/back", old).await;
    refused(old, StatusCode::CONFLICT).await;

    let work = |working: bool| format!("UPDATE sessions SET working = {working}");
    working.place.database.run(&work(true)).await;
    done(working.goes_back().await).await;
    working.is("held_since IS NOT NULL").await;
    let shown = working.shows(|_| true).await;
    assert_eq!(shown["openCode"], "2.6.4");
    assert_eq!(shown["change"]["state"], "changing");
    assert_eq!(shown["goesBackTo"], Value::Null);
    working.is("wanted_program IS NOT NULL").await;
    working.place.database.run(&work(false)).await;
    working.should_run(&[]).await;
    working.runs(runs(&OWN)).await;
    let shown = working.shows(|host| host["change"] == Value::Null).await;
    assert_eq!(shown["chosen"], false);
    assert_eq!(shown["state"], "ready");
    let events = working.place.alex.json("/audit").await.to_string();
    assert!(events.contains("From 2.6.7 to 2.6.4"), "{events}");

    // And forward again.
    working.choose().await;
    working.should_run(&sum).await;
    assert_eq!(working.shows(|_| true).await["goesBackTo"], "2.6.4");
}

/// Its owner can't do anything about that, whatever the host should run by then.
#[tokio::test]
async fn administrators_see_that_an_agent_cant_start_also_after_going_back() {
    let mut working = Working::new().await;
    working.choose().await;
    let sum = working.sum.clone();
    working.should_run(&sum).await;
    let id = "SELECT id::text FROM agents";
    let id = working.place.database.text(id).await;
    let neither = "It ended before it was ready. Going back didn't work either. The disk is full.";
    let stuck = DaemonProgram {
        sha256: OWN.into(),
        failed_sha256: sum,
        problem: neither.into(),
        asked: 0,
    };
    let seen = |host: &Value| host.to_string().contains(neither);
    working.reports(&id, Status::Failed, stuck.clone()).await;
    working.shows(seen).await;

    // The host still answers the same, but that isn't about what it should run now.
    done(working.goes_back().await).await;
    working.is("program_asked = 1").await;
    working.reports(&id, Status::Failed, stuck.clone()).await;
    let shown = working.shows(seen).await;
    assert_eq!(shown["chosen"], false);
    assert!(!shown.to_string().contains(&id), "{shown}");
    // It stays while nobody uses that agent.
    working.reports(&id, Status::Stopped, stuck.clone()).await;
    working.is("reported = 'stopped'").await;
    assert!(seen(&working.shows(|_| true).await));

    // Another try reaches the host, although nothing that it should run has failed.
    assert_eq!(shown["canRetry"], true);
    working.tries_again().await;
    working.is("program_asked = 2").await;
    working.reports(&id, Status::Failed, stuck).await;
    working.shows(seen).await;
    working.runs(runs(&OWN)).await;
    let shown = working.shows(|host| !seen(host)).await;
    assert_eq!(shown["canRetry"], false);
}

/// Only the program that would be left can say that, and only of one that worked.
#[tokio::test]
async fn nobody_goes_back_to_what_was_never_tried() {
    let mut place = Place::new().await;
    let version = |version: &str, source| label(version, source, PROTOCOL_VERSION, 42);
    let own = version("2.6.4", 'a');
    let choose = async |place: &Place| {
        let shown = place.overview().await;
        let choice = json!({ "program": shown["program"], "mark": shown["mark"] });
        done(place.alex.post("/programs/use", choice).await).await;
        place.overview().await
    };
    place.bring(&version("2.6.7", 'b')).await;
    let _worker = place.host_with(&own).await;
    place.shows(json!("waiting")).await;
    let shown = choose(&place).await;
    assert_eq!(shown["goesBackTo"], json!([]));
    assert_eq!(shown["hosts"][0]["goesBackTo"], Value::Null);
    let back = json!({ "mark": shown["mark"] });
    refused(
        place.alex.post("/programs/back", back).await,
        StatusCode::CONFLICT,
    )
    .await;

    // The one in between never got there.
    let last = with_way_back(&version("2.6.8", 'c'), &["2.6.4", "2.6.7"]);
    place.bring(&last).await;
    let _worker = place.host_with(&own).await;
    place.shows(json!("waiting")).await;
    let shown = choose(&place).await;
    assert_eq!(shown["hosts"][0]["goesBackTo"], "2.6.4");
}

/// As after most updates of the swarm.
#[tokio::test]
async fn a_program_with_the_same_open_code_can_always_go_back() {
    let mut place = Place::new().await;
    let version = |source| label("2.6.7", source, PROTOCOL_VERSION, 42);
    let first = place.bring(&version('b')).await;
    let choose = async |place: &Place| {
        let shown = place.overview().await;
        let choice = json!({ "program": shown["program"], "mark": shown["mark"] });
        done(place.alex.post("/programs/use", choice).await).await;
    };
    let goes_back = async |place: &Place| {
        let back = json!({ "mark": place.overview().await["mark"] });
        place.alex.post("/programs/back", back).await
    };
    let wants = "SELECT coalesce(encode(wanted_program, 'hex'), 'own') FROM hosts";
    let hex = |sum: &[u8]| {
        sum.iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    };
    let mut worker = place.host_with(&version('a')).await;
    let ready = told(&version('a'), vec![state(&first, State::Ready, 0, "")]);
    worker.send(Body::Programs(ready)).await;
    place.shows(json!("ready")).await;
    choose(&place).await;
    assert_eq!(place.overview().await["hosts"][0]["goesBackTo"], "2.6.7");

    // From one of the server's to another, and back again.
    let second = place.bring(&version('c')).await;
    let mut worker = place.host_with(&version('a')).await;
    let ready = [&first, &second].map(|sum| state(sum, State::Ready, 0, ""));
    let ready = told(&version('a'), ready.into());
    worker.send(Body::Programs(ready)).await;
    place.shows(json!("ready")).await;
    choose(&place).await;
    assert_eq!(place.database.text(wants).await, hex(&second));
    assert_eq!(place.overview().await["hosts"][0]["goesBackTo"], "2.6.7");
    done(goes_back(&place).await).await;
    assert_eq!(place.database.text(wants).await, hex(&first));
    let events = place.alex.json("/audit").await.to_string();
    for one in [
        "To another agent program",
        "Back to the agent program from before",
    ] {
        let detail = format!("{one}, with the same OpenCode 2.6.7");
        assert!(events.contains(&detail), "{events}");
    }
    assert!(!events.contains("From 2.6.7 to 2.6.7"), "{events}");

    // One whose worker came with the same program has nothing to go back to.
    let _worker = place.host_with(&version('c')).await;
    place.shows(json!("current")).await;
    choose(&place).await;
    place
        .database
        .run("UPDATE hosts SET program_before = NULL")
        .await;
    refused(goes_back(&place).await, StatusCode::CONFLICT).await;
}

#[tokio::test]
async fn a_failure_stops_the_other_daemons_until_someone_tries_again() {
    let mut working = Working::new().await;
    let sum = working.sum.clone();
    invite(&working.place.server, &working.place.alex, "riley").await;
    let another = "INSERT INTO agents (host_id, owner_id, backend, cpu_millis, memory_mb, reported)
         SELECT host_id, u.id, 'docker', 1000, 1024, 'running'
         FROM agents, users u WHERE username = 'riley'";
    working.place.database.run(another).await;
    let changing = "SELECT coalesce(string_agg(id::text, ' '), '') FROM agents
         WHERE wanted_program IS NOT NULL AND program IS DISTINCT FROM wanted_program";
    let one = async |working: &Working, before: &str| {
        let id = async {
            loop {
                let id = working.place.database.text(changing).await;
                if !id.is_empty() && id != before {
                    return id;
                }
                sleep(Duration::from_millis(100)).await;
            }
        };
        timeout(PATIENCE, id).await.unwrap()
    };

    // One after the other.
    working.choose().await;
    let first = one(&working, "").await;
    working.looks().await;
    assert_eq!(working.place.database.text(changing).await, first);
    assert_eq!(first.len(), 36);
    let failed = DaemonProgram {
        sha256: OWN.into(),
        failed_sha256: sum.clone(),
        problem: "go on with an older session".into(),
        asked: 0,
    };
    working.runs_for(&first, failed.clone()).await;
    let shown = working.shows(|host| host["state"] == "failedForSome").await;
    assert_eq!(shown["canRetry"], true);
    assert_eq!(shown["problem"], "go on with an older session");
    working.looks().await;
    assert_eq!(working.place.database.text(changing).await, "");

    // An answer from before that is about the last try.
    working.tries_again().await;
    let next = one(&working, "").await;
    working.runs_for(&first, failed).await;
    working.looks().await;
    assert_eq!(working.shows(|_| true).await["state"], "changing");
    working.runs_for(&next, runs(&sum)).await;
    // The server needs a moment to read that.
    let second = one(&working, &next).await;
    assert_eq!(second.len(), 36);
    working.runs_for(&second, runs(&sum)).await;
    working.shows(|host| host["state"] == "current").await;
    let asked = "SELECT max(program_asked)::text FROM agents";
    assert_eq!(working.place.database.text(asked).await, "1");
    let events = working.place.alex.json("/audit").await.to_string();
    assert!(events.contains("Tried OpenCode again"), "{events}");
}

#[tokio::test]
async fn a_host_that_was_offline_hears_that_it_should_try_again() {
    let mut working = Working::new().await;
    let sum = working.sum.clone();
    working.says(State::Failed).await;
    working.shows(|host| host["canRetry"] == true).await;
    let Working { place, worker, .. } = &mut working;
    let Place { alex, .. } = place;
    // Its connection ends.
    *worker = FakeWorker::connect(&place.server).await;
    alex.wait_for("/programs", |all| all["hosts"][0]["online"] == false)
        .await;
    working.tries_again().await;
    let own = label("2.6.4", 'a', PROTOCOL_VERSION, 42);
    let mut worker = working.place.connect(PROTOCOL_VERSION).await;
    let failed = || state(&sum, State::Failed, 0, "answer a prompt");
    let told_before = told(&own, vec![failed()]);
    worker.send(Body::Programs(told_before)).await;
    let [program] = wanted(&mut worker, Some(1)).await.try_into().unwrap();
    assert_eq!(program.asked, 1);
    working.shows(|host| host["state"] == "waiting").await;
    let again = ProgramState {
        asked: 1,
        ..failed()
    };
    worker.send(Body::Programs(told(&own, vec![again]))).await;
    working.shows(|host| host["state"] == "failed").await;
}

/// The container beside the server, which builds programs with other versions of OpenCode.
#[tokio::test]
async fn the_server_waits_for_what_builds_programs() {
    let mut place = Place::new().await;
    place.bring(&label("2.6.7", 'a', 44, 42)).await;
    let socket = place.folder.path().join("builder.sock");
    // Left by a server that was ended.
    drop(std::os::unix::net::UnixListener::bind(&socket).unwrap());
    let setting =
        |name: &str, path: &std::path::Path| (name.to_owned(), path.to_str().unwrap().to_owned());
    let settings = [
        setting("SWARM_AGENT_PROGRAM", &place.file()),
        setting("SWARM_BUILDER", &socket),
    ];
    place.server.process.kill().await.unwrap();
    place.server.start_again(&place.database, &settings).await;
    let late = tokio::time::Instant::now() + PATIENCE;
    while tokio::net::UnixStream::connect(&socket).await.is_err() {
        assert!(tokio::time::Instant::now() < late, "it never listens");
        sleep(Duration::from_millis(20)).await;
    }
    let source = "a".repeat(64);
    let container = StandIn::connect(socket.clone(), &source).await;
    let container = container.unwrap_or_else(|status| panic!("refused with {status}"));
    let second = StandIn::connect(socket.clone(), &source).await;
    assert_eq!(second.err().unwrap(), StatusCode::CONFLICT);
    // Nobody wants anything built, so nothing can be had.
    let (status, _) = container.get("/@opencode%2fcore").await;
    assert_eq!(status, StatusCode::GONE);
}
