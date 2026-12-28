//! Agent daemons that change to another program and back, with stand-ins for the programs. Each of
//! them writes into the same database what it did there.

mod support;

use std::{collections::HashMap, fs, path::Path, sync::Arc, time::Duration};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use support::{TestDocker, helpers, no_claude, spec};
use swarm_protocol::v1::{
    Agent, AgentProgram, DaemonProgram, Sandbox, Sandboxes, WantedPrograms, program_state::State,
    sandbox::Wanted, sandbox_report::Status,
};
use swarm_worker::{
    agents::Program, backend::Backend, docker::Docker, keeper::Keeper, network::Network,
    programs::AgentPrograms,
};
use tempfile::TempDir;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::watch,
    time::{sleep, timeout},
};

const PATIENCE: Duration = Duration::from_secs(60);
/// Longer than the worker takes to look at everything, and to start a daemon again.
const LOOKS_AGAIN: Duration = Duration::from_secs(12);
const DATABASE: &str = "/home/agent/.swarm-daemon/opencode.db";

/// What is in the database decides what goes wrong with a program: `no two`, `hangs two` (in its
/// check), `crashes two`, `waits two` (forever, before it can be reached), `fades two` (the
/// same, but it ends after 20 seconds) and `ignores two` (all that anyone asks it).
const PROGRAM: &str = r#"
import { appendFileSync, existsSync, mkdirSync, readFileSync } from "node:fs"
import http from "node:http"
const [, , action, home = "/home/agent"] = process.argv
const file = `${home}/.swarm-daemon/opencode.db`
const text = () => (existsSync(file) ? readFileSync(file, "utf8") : "")
if (action === "check") {
  if (text().includes(`no ${NAME}`)) {
    console.log("failed: go on with an older session")
    process.exit(1)
  }
  if (text().includes(`hangs ${NAME}`)) await new Promise(() => setInterval(() => {}, 1000))
  if (text()) appendFileSync(file, `${NAME} checked, `)
  console.log("works")
  process.exit(0)
}
mkdirSync(`${home}/.swarm-daemon`, { recursive: true })
const note = (what) => appendFileSync(file, `${NAME} ${what}, `)
if (text().includes(`crashes ${NAME}`)) {
  note("crashed")
  process.exit(5)
}
note("started")
if (text().includes(`fades ${NAME}`)) setTimeout(() => process.exit(5), 20_000)
if (text().includes(`waits ${NAME}`) || text().includes(`fades ${NAME}`)) await new Promise(() => setInterval(() => {}, 1000))
http.createServer(({ url }, response) => {
  if (text().includes(`ignores ${NAME}`)) return
  if (url !== "/end") return response.end(text())
  const end = () => {
    note("saved")
    response.writeHead(204).end()
  }
  setTimeout(end, text().includes("slowly") ? 3000 : 0)
}).listen(Number(process.env.PORT), "127.0.0.1")
"#;

fn program(name: &str) -> Vec<u8> {
    format!("// swarm-agent {{\"openCode\":\"{name}\"}}\nconst NAME = \"{name}\"\n{PROGRAM}").into()
}

fn sum(contents: &[u8]) -> Vec<u8> {
    Sha256::digest(contents).to_vec()
}

fn hex(sum: &[u8]) -> String {
    sum.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The programs `one`, which came with the worker, and `two` and `three`, which are there already.
struct Host {
    docker: TestDocker,
    folder: TempDir,
    id: String,
    keeper: Option<Keeper>,
    /// Nothing ever locks it.
    lock: watch::Sender<bool>,
    list: Sandboxes,
    /// Everything that the server heard about what the daemon runs, without repeating it.
    told: watch::Sender<Vec<DaemonProgram>>,
}

/// What the owner of a daemon reads in their sessions.
const STUCK: &str = "Your agent can't start on this host. An administrator has to look at it. Your \
    conversations are still there.";
/// What administrators read.
const NEITHER: &str = "It ended before it was ready. Going back didn't work either, because its check \
    failed at this step: go on with an older session.";

impl Host {
    fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        fs::write(folder.path().join("agent-daemon.mjs"), program("one")).unwrap();
        let programs = folder.path().join("agent-programs");
        fs::create_dir(&programs).unwrap();
        let sent = ["two", "three"].map(|name| {
            let contents = program(name);
            let sha256 = sum(&contents);
            let size = contents.len() as u64;
            fs::write(programs.join(format!("{}.mjs", hex(&sha256))), contents).unwrap();
            AgentProgram {
                sha256,
                size,
                packed_size: size,
                asked: 1,
            }
        });
        let id = spec("").id;
        let daemon = Sandbox {
            id: id.clone(),
            owner_id: "riley".into(),
            wanted: Wanted::Running.into(),
            backend: "docker".into(),
            cpu_millis: 1000,
            memory_mb: 1024,
            agent: Some(Agent::default()),
            ..Default::default()
        };
        let list = Sandboxes {
            sandboxes: vec![daemon],
            programs: Some(WantedPrograms {
                programs: sent.into(),
            }),
            ..Default::default()
        };
        Self {
            docker: TestDocker::new(),
            folder,
            id,
            keeper: None,
            lock: watch::Sender::new(false),
            list,
            told: watch::Sender::default(),
        }
    }

    /// Starts a worker, with what the server wants already. Ends the one before in the middle of
    /// whatever it does, as a crash does.
    fn start(&mut self, only_own: bool) {
        self.keeper = None;
        let backend = Docker::new(&self.docker.host, helpers());
        let backends = HashMap::from([("docker", Arc::new(backend) as Arc<dyn Backend>)]);
        let folders = vec![self.folder.path().to_owned()];
        let sent = AgentPrograms::new(self.folder.path(), &folders, only_own).unwrap();
        let program = Program {
            sent,
            folders,
            claude: no_claude(),
        };
        let unlocked = self.lock.subscribe();
        let keeper = Keeper::start(backends, Network::new(100), unlocked, program);
        keeper.want(self.list.clone());
        let (mut reports, told, id) = (keeper.reports(), self.told.clone(), self.id.clone());
        tokio::spawn(async move {
            while reports.changed().await.is_ok() {
                let all = reports.borrow_and_update().reports.clone();
                let own = all.into_iter().find(|one| one.id == id);
                if let Some(now) = own.and_then(|one| one.program) {
                    told.send_if_modified(|all| {
                        let is_new = all.last() != Some(&now);
                        if is_new {
                            all.push(now);
                        }
                        is_new
                    });
                }
            }
        });
        self.keeper = Some(keeper);
    }

    async fn ready(&self) {
        let programs = self.keeper().programs();
        let mut changes = programs.changes();
        let ready = async {
            while !(programs.report().states.iter()).all(|one| one.state() == State::Ready) {
                changes.changed().await.unwrap();
            }
        };
        let ready = timeout(PATIENCE, ready).await;
        assert!(ready.is_ok(), "{:?}", programs.report());
    }

    fn keeper(&self) -> &Keeper {
        self.keeper.as_ref().unwrap()
    }

    fn want(&mut self, program: &str, asked: i64) {
        let agent = self.list.sandboxes[0].agent.as_mut().unwrap();
        agent.program = match program {
            "one" => Vec::new(),
            other => sum(&self::program(other)),
        };
        agent.program_asked = asked;
        self.keeper().want(self.list.clone());
    }

    async fn runs(&mut self, running: bool) {
        let (wanted, status) = match running {
            true => (Wanted::Running, Status::Running),
            false => (Wanted::Stopped, Status::Stopped),
        };
        self.list.sandboxes[0].wanted = wanted.into();
        self.keeper().want(self.list.clone());
        let mut reports = self.keeper().reports();
        let is = reports.wait_for(|all| {
            all.reports
                .first()
                .is_some_and(|one| one.status() == status)
        });
        timeout(PATIENCE, is).await.unwrap().unwrap();
    }

    async fn says(&self) -> Option<String> {
        let stream = self.keeper().open_agent(&self.id, "riley").await;
        let mut stream = stream.ok()?;
        let request = "GET / HTTP/1.1\r\nHost: agent\r\nConnection: close\r\n\r\n";
        stream.write_all(request.as_bytes()).await.ok()?;
        stream.flush().await.ok()?;
        let mut answer = String::new();
        stream.read_to_string(&mut answer).await.ok()?;
        Some(answer.split_once("\r\n\r\n")?.1.to_owned())
    }

    /// Waits until the daemon answers that this is all that ever happened.
    async fn did(&self, expected: &[&str]) {
        let expected: String = expected.iter().map(|one| format!("{one}, ")).collect();
        let mut last = None;
        let did = async {
            while last.as_ref() != Some(&expected) {
                last = self.says().await;
                sleep(Duration::from_millis(100)).await;
            }
        };
        let did = timeout(PATIENCE, did).await;
        assert!(did.is_ok(), "{last:?} instead of {expected}");
        // The program and nothing else is in its place.
        let left = "ls -A ~ | grep -E 'swarm-(copy|next)'";
        assert_eq!(self.docker.inside(&self.id, left).await, "");
    }

    /// Writes into the database, or replaces something there.
    async fn change(&self, script: &str) {
        let said = self.docker.inside(&self.id, script).await;
        assert_eq!(said, "");
    }

    async fn note(&self, what: &str) {
        self.change(&format!("printf '{what}, ' >> {DATABASE}"))
            .await;
    }

    /// Waits until the server hears that this runs, and what failed.
    async fn tells(&self, runs: &str, failed: Option<(&str, &str, i64)>) {
        let (program, problem, asked) = failed.unwrap_or_default();
        let expected = DaemonProgram {
            sha256: sum(&self::program(runs)),
            failed_sha256: match program {
                "" => Vec::new(),
                name => sum(&self::program(name)),
            },
            problem: problem.into(),
            asked,
        };
        let mut told = self.told.subscribe();
        let is = told.wait_for(|all| all.last() == Some(&expected));
        let is = timeout(PATIENCE, is).await.is_ok();
        assert!(is, "{:?} instead of {expected:?}", self.told.borrow());
    }

    /// Waits until the server hears this about the daemon itself.
    async fn is(&self, status: Status, problem: &str) {
        let mut reports = self.keeper().reports();
        let is = reports.wait_for(|all| {
            let own = all.reports.first();
            own.is_some_and(|one| one.status() == status && one.problem == problem)
        });
        let is = timeout(PATIENCE, is).await.is_ok();
        assert!(is, "{:?}", self.keeper().reports().borrow().reports);
    }

    /// What ever happened, also if no daemon answers.
    async fn happened(&self) -> String {
        let read = format!("cat {DATABASE}");
        self.docker.inside(&self.id, &read).await
    }

    /// Whether the server ever heard that this runs.
    fn told_of(&self, name: &str) -> bool {
        let sum = sum(&program(name));
        self.told.borrow().iter().any(|one| one.sha256 == sum)
    }

    fn record(&self) -> Value {
        let saved = fs::read(self.folder.path().join("agent-daemons.json"));
        saved.map_or(json!({}), |saved| serde_json::from_slice(&saved).unwrap())
    }

    fn has(&self, name: &str) -> bool {
        let file = format!("agent-programs/{}.mjs", hex(&sum(&program(name))));
        Path::exists(&self.folder.path().join(file))
    }

    /// Waits until a check runs next to where the daemon was.
    async fn is_checking(&self) {
        let checks = async {
            while self.docker.inside(&self.id, "ls ~/.swarm-next.mjs").await
                != "/home/agent/.swarm-next.mjs"
            {
                sleep(Duration::from_millis(100)).await;
            }
        };
        timeout(PATIENCE, checks).await.unwrap();
    }
}

const NO: &str = "go on with an older session";

#[tokio::test]
async fn a_daemon_changes_at_once_and_goes_back() {
    let mut host = Host::new();
    host.start(false);
    host.did(&["one started"]).await;
    host.tells("one", None).await;
    host.ready().await;
    host.want("two", 0);
    let mut did = vec!["one started", "one saved", "two started"];
    host.did(&did).await;
    host.tells("two", None).await;

    // The server doesn't say anything about programs, such as after a new connection.
    let list = Sandboxes {
        programs: None,
        ..host.list.clone()
    };
    host.keeper().want(list);
    sleep(LOOKS_AGAIN).await;
    host.did(&did).await;

    // To another one of the server's, and then to the worker's own.
    host.want("three", 0);
    did.extend(["two saved", "three started"]);
    host.did(&did).await;
    host.tells("three", None).await;
    host.want("one", 0);
    did.extend(["three saved", "one started"]);
    host.did(&did).await;
    host.tells("one", None).await;
    let saved = async {
        while host.record() != json!({}) {
            sleep(Duration::from_millis(50)).await;
        }
    };
    timeout(PATIENCE, saved).await.unwrap();
}

#[tokio::test]
async fn a_program_that_cant_go_on_is_only_tried_again_if_someone_asks() {
    let mut host = Host::new();
    host.start(false);
    host.did(&["one started"]).await;
    host.ready().await;
    host.note("no two").await;
    host.want("two", 3);
    let failed = Some(("two", NO, 3));
    host.tells("one", failed).await;
    let mut did = vec!["one started", "no two", "one saved", "one started"];
    host.did(&did).await;

    // The server goes back to what it runs, and wants the other one once more by mistake.
    host.want("one", 3);
    host.want("two", 3);
    sleep(LOOKS_AGAIN).await;
    host.did(&did).await;
    // Nor does another worker try it.
    host.start(false);
    did.push("one started");
    host.did(&did).await;
    host.ready().await;
    host.tells("one", failed).await;
    host.runs(false).await;
    host.runs(true).await;
    did.extend(["one saved", "one started"]);
    host.did(&did).await;

    host.change(&format!("sed -i 's/no two, //' {DATABASE}"))
        .await;
    did.retain(|one| *one != "no two");
    host.want("two", 4);
    did.extend(["one saved", "two started"]);
    host.did(&did).await;
    host.tells("two", None).await;
}

/// The check can't notice everything.
#[tokio::test]
async fn a_program_that_never_gets_ready_gives_way_to_the_one_before() {
    let mut host = Host::new();
    host.start(false);
    host.did(&["one started"]).await;
    host.ready().await;
    host.note("crashes two").await;
    host.want("two", 1);
    host.tells("one", Some(("two", "It ended before it was ready.", 1)))
        .await;
    let did = [
        "one started",
        "crashes two",
        "one saved",
        "two crashed",
        "one started",
    ];
    host.did(&did).await;
    sleep(LOOKS_AGAIN).await;
    host.did(&did).await;
    // Until it is ready, nobody hears that a daemon runs it.
    assert!(!host.told_of("two"));

    // One that was ready stays, however often it ends.
    host.change(&format!("sed -i 's/crashes two, //' {DATABASE}"))
        .await;
    host.want("two", 2);
    host.tells("two", None).await;
    host.change("pkill -f [s]warm-daemon.mjs").await;
    let did = [
        "one started",
        "one saved",
        "two crashed",
        "one started",
        "one saved",
        "two started",
        "two started",
    ];
    host.did(&did).await;
    host.tells("two", None).await;
}

#[tokio::test]
async fn a_daemon_that_doesnt_run_changes_at_its_next_start() {
    let mut host = Host::new();
    host.start(false);
    host.did(&["one started"]).await;
    host.ready().await;
    host.runs(false).await;
    host.want("two", 0);
    sleep(LOOKS_AGAIN).await;
    host.tells("one", None).await;
    host.runs(true).await;
    host.did(&["one started", "one saved", "two started"]).await;
    host.tells("two", None).await;

    // Someone's first daemon has nothing to try it with.
    let mut host = Host::new();
    host.list.sandboxes.clear();
    host.start(false);
    host.ready().await;
    host.list = Host::new().list;
    host.list.sandboxes[0].id = host.id.clone();
    host.want("two", 0);
    host.did(&["two started"]).await;
}

#[tokio::test]
async fn a_worker_that_crashes_in_any_step_never_mixes_programs_up() {
    // While the old daemon ends.
    let mut host = Host::new();
    host.start(false);
    host.did(&["one started"]).await;
    host.ready().await;
    host.note("slowly").await;
    host.want("two", 1);
    sleep(Duration::from_secs(1)).await;
    host.start(false);
    // It has to check the program again first, so the old one starts, and stays while it runs.
    let started = async {
        while host
            .says()
            .await
            .is_none_or(|did| did.matches("one started").count() < 2)
        {
            sleep(Duration::from_millis(100)).await;
        }
    };
    timeout(PATIENCE, started).await.unwrap();
    host.ready().await;
    host.tells("one", None).await;
    sleep(LOOKS_AGAIN).await;
    host.tells("one", None).await;
    let did = "one started, slowly, hangs two, ";
    host.change(&format!("printf '{did}' > {DATABASE}")).await;

    // In the check.
    host.want("one", 1);
    host.want("two", 2);
    host.is_checking().await;
    assert_eq!(host.record(), json!({}));
    host.start(false);
    let mut did = vec![
        "one started",
        "slowly",
        "hangs two",
        "one saved",
        "one started",
    ];
    host.did(&did).await;
    host.ready().await;
    host.change(&format!("sed -i 's/hangs two, //' {DATABASE}"))
        .await;
    did.retain(|one| *one != "hangs two");
    host.runs(false).await;
    // Right after the change was saved. The old program is still in its place, and nothing was started.
    host.keeper = None;
    let two = hex(&sum(&program("two")));
    let changed = json!({ &host.id: { "runs": two, "before": { "program": null, "asked": 2 } } });
    let place = host.folder.path().join("agent-daemons.json");
    fs::write(&place, changed.to_string()).unwrap();
    host.list.sandboxes[0].wanted = Wanted::Running.into();
    host.start(false);
    did.extend(["one saved", "two started"]);
    host.did(&did).await;
    host.tells("two", None).await;
    let runs = json!({ &host.id: { "runs": two, "failed": null, "before": null } });
    assert_eq!(host.record(), runs);

    // Before the new one was ready, and it never is.
    host.note("crashes two").await;
    did.push("crashes two");
    host.keeper = None;
    fs::write(&place, changed.to_string()).unwrap();
    host.start(false);
    let failed = Some(("two", "It ended before it was ready.", 2));
    host.tells("one", failed).await;
    did.extend(["two crashed", "one started"]);
    host.did(&did).await;
}

#[tokio::test]
async fn a_host_that_begins_to_refuse_goes_back_to_its_own() {
    let mut host = Host::new();
    host.start(false);
    host.did(&["one started"]).await;
    host.ready().await;
    host.want("two", 0);
    let mut did = vec!["one started", "one saved", "two started"];
    host.did(&did).await;
    host.tells("two", None).await;

    // Its own can't go on with these files. It doesn't touch them, and nothing else runs either.
    host.note("no one").await;
    host.start(true);
    sleep(2 * LOOKS_AGAIN).await;
    let database = format!("cat {DATABASE}; pgrep -f [s]warm-daemon.mjs");
    let said = host.docker.inside(&host.id, &database).await;
    assert_eq!(said, "one started, one saved, two started, no one,");
    host.tells("two", Some(("one", NO, 0))).await;
    host.is(Status::Failed, STUCK).await;
    // So whoever takes the setting back gets the other one again.
    assert!(host.has("two") && !host.has("three"));
    host.start(false);
    did.extend(["no one", "two started"]);
    host.did(&did).await;
    host.is(Status::Running, "").await;

    host.change(&format!("sed -i 's/no one, //' {DATABASE}"))
        .await;
    did.retain(|one| *one != "no one");
    host.start(true);
    did.push("one started");
    host.did(&did).await;
    host.tells("one", None).await;
    host.is(Status::Running, "").await;
    let gone = async {
        while host.has("two") {
            sleep(Duration::from_millis(50)).await;
        }
    };
    timeout(PATIENCE, gone).await.unwrap();
    assert_eq!(host.record(), json!({}));
}

/// The real one keeps the shortest pause of fetching, which is longer than the pause before a daemon
/// starts again.
#[tokio::test]
async fn a_program_that_is_damaged_while_a_daemon_needs_it_is_fetched_again() {
    let mut host = Host::new();
    host.start(false);
    host.did(&["one started"]).await;
    host.ready().await;
    host.want("two", 1);
    host.tells("two", None).await;
    let two = sum(&program("two"));
    let file = format!("agent-programs/{}.mjs", hex(&two));
    let file = host.folder.path().join(file);
    fs::write(&file, "damaged").unwrap();
    host.change("pkill -f [s]warm-daemon.mjs").await;

    // No server is there to send it, but the worker has to ask for it.
    let programs = host.keeper().programs();
    let mut changes = programs.changes();
    let asked = async {
        loop {
            let states = programs.report().states;
            let state = states.into_iter().find(|one| one.sha256 == two).unwrap();
            if state.problem == "The server didn't send it." {
                return;
            }
            changes.changed().await.unwrap();
        }
    };
    let asked = timeout(2 * PATIENCE, asked).await.is_ok();
    assert!(asked, "nobody asked for it: {:?}", programs.report());
    fs::write(&file, program("two")).unwrap();
    let did = ["one started", "one saved", "two started", "two started"];
    host.did(&did).await;
}

/// Its check can't notice everything. One waits for something that isn't there, and the other one
/// can be reached, but says nothing.
#[tokio::test]
async fn a_program_that_never_answers_gives_way_to_the_one_before() {
    // The worker waits for 2.5 minutes.
    const LONGEST: Duration = Duration::from_secs(4 * 60);
    let gives_way = async |silent: &str| {
        let mut host = Host::new();
        host.start(false);
        host.did(&["one started"]).await;
        host.ready().await;
        host.note(silent).await;
        host.want("two", 1);
        let two = sum(&program("two"));
        let mut told = host.told.subscribe();
        let failed = told.wait_for(|all| all.last().is_some_and(|one| one.failed_sha256 == two));
        let failed = timeout(LONGEST, failed).await.is_ok();
        assert!(failed, "{}", host.happened().await);
        host.tells("one", Some(("two", "It started, but never answered.", 1)))
            .await;
        let did = [
            "one started",
            silent,
            "one saved",
            "two started",
            "one started",
        ];
        host.did(&did).await;
        assert!(!host.told_of("two"));
    };
    tokio::join!(gives_way("waits two"), gives_way("ignores two"));
}

/// The new one has changed the files by then. Trying it again and again would only wear out the disk.
#[tokio::test]
async fn a_daemon_that_can_neither_go_on_nor_back_says_so_and_waits_for_someone() {
    let mut host = Host::new();
    host.start(false);
    host.did(&["one started"]).await;
    host.ready().await;
    host.note("crashes two").await;
    host.note("no one").await;
    host.want("two", 1);
    host.tells("one", Some(("two", NEITHER, 1))).await;
    host.is(Status::Failed, STUCK).await;
    // That tells the server that the container is fine, see `updates::report_start`.
    let reports = host.keeper().reports().borrow().reports.clone();
    assert_eq!(reports[0].workspace, "/workspace");
    // What the server does after a failure, which is one more try.
    host.want("one", 1);
    sleep(2 * LOOKS_AGAIN).await;
    let happened = host.happened().await;
    let tries = happened.matches("two crashed").count();
    assert!((2..=3).contains(&tries), "{happened}");
    sleep(2 * LOOKS_AGAIN).await;
    assert_eq!(host.happened().await, happened);

    // An administrator has it try again, at first for nothing. Nobody has to wait for the pause.
    host.want("two", 2);
    host.tells("one", Some(("two", NEITHER, 2))).await;
    host.is(Status::Failed, STUCK).await;
    host.change(&format!("sed -i 's/crashes two, //' {DATABASE}"))
        .await;
    host.want("two", 3);
    host.tells("two", None).await;
    host.is(Status::Running, "").await;

    // Or goes back.
    host.note("crashes three").await;
    host.note("no two").await;
    host.want("three", 3);
    host.tells("two", Some(("three", NEITHER, 3))).await;
    host.change(&format!("sed -i 's/no two, //' {DATABASE}"))
        .await;
    host.want("two", 3);
    host.is(Status::Running, "").await;
    let went_back = "It wasn't ready yet when this host went back.";
    host.tells("two", Some(("three", went_back, 3))).await;
    let answers = async {
        while host.says().await.is_none() {
            sleep(Duration::from_millis(100)).await;
        }
    };
    timeout(PATIENCE, answers).await.unwrap();
    assert!(host.happened().await.ends_with("two started,"));
}

#[tokio::test]
async fn a_daemon_goes_on_if_there_is_no_room_for_a_copy() {
    let mut host = Host::new();
    host.start(false);
    host.did(&["one started"]).await;
    host.ready().await;
    // Takes no room itself, but a copy of it could.
    let large = "~/.local/share/opencode/large";
    host.change(&format!(
        "mkdir -p ~/.local/share/opencode; truncate -s 8192G {large}"
    ))
    .await;
    host.want("two", 1);
    let problem = "This host doesn't have enough free disk space to try it on a copy first.";
    host.tells("one", Some(("two", problem, 1))).await;
    let mut did = vec!["one started", "one saved", "one started"];
    host.did(&did).await;
    host.is(Status::Running, "").await;
    sleep(LOOKS_AGAIN).await;
    host.did(&did).await;

    host.change(&format!("rm {large}")).await;
    host.want("two", 2);
    did.extend(["one saved", "two started"]);
    host.did(&did).await;
    host.tells("two", None).await;
}

/// Such as from a server that was just restored, or hasn't heard yet what the host has.
#[tokio::test]
async fn a_new_worker_goes_on_with_what_ran_if_the_server_says_nothing_about_programs() {
    let mut host = Host::new();
    host.start(false);
    host.did(&["one started"]).await;
    host.ready().await;
    host.want("two", 1);
    let mut did = vec!["one started", "one saved", "two started"];
    host.did(&did).await;
    host.tells("two", None).await;

    let programs = host.list.programs.take();
    host.list.sandboxes[0].agent = Some(Agent::default());
    host.start(false);
    did.push("two started");
    host.did(&did).await;
    sleep(LOOKS_AGAIN).await;
    host.did(&did).await;
    host.tells("two", None).await;
    assert!(host.has("two"));
    // Only a list that does counts.
    host.list.programs = programs;
    host.want("two", 1);
    sleep(LOOKS_AGAIN).await;
    host.did(&did).await;
}

/// Administrators read why it failed while the worker is already trying the new one once more. That
/// takes up to 2.5 minutes, so this is when they ask for another try.
#[tokio::test]
async fn another_try_counts_also_if_the_program_is_just_being_tried() {
    let mut host = Host::new();
    host.start(false);
    host.did(&["one started"]).await;
    host.ready().await;
    host.note("fades two").await;
    host.note("no one").await;
    host.want("two", 1);
    host.tells("one", Some(("two", NEITHER, 1))).await;
    // As the server does after a failure. The worker tries both once more.
    host.want("one", 1);
    let starts = async {
        while host.happened().await.matches("two started").count() < 3 {
            sleep(Duration::from_millis(200)).await;
        }
    };
    timeout(PATIENCE, starts).await.unwrap();
    host.want("two", 2);
    host.tells("one", Some(("two", NEITHER, 2))).await;
}
