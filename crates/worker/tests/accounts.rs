//! The backend for sandboxes directly on a host, with a stand-in for the program that has root
//! rights. It runs the real helper as this user, so scripts in here only do harmless things.

mod support;

use std::{
    collections::{BTreeMap, HashMap},
    fs::{self, Permissions},
    io::ErrorKind,
    os::{
        fd::OwnedFd,
        unix::fs::{PermissionsExt, symlink},
    },
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};

use support::{Helper, helpers, spec};
use swarm_protocol::v1::{Limits, NetworkKind};
use swarm_worker::{
    accounts::Accounts,
    backend::{Backend, Condition, Folders, Found, Spec},
};
use tempfile::TempDir;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{UnixListener, UnixStream},
    task::JoinSet,
    time::{sleep, timeout},
};

const NORMAL: NetworkKind = NetworkKind::Normal;
/// Riley's ID.
const OWNER: &str = "5b1c2d3e-4f50-4a6b-8c7d-9e8f70615243";

struct StandIn {
    folder: TempDir,
    state: Arc<Mutex<State>>,
    listening: JoinSet<()>,
}

#[derive(Default)]
struct State {
    /// The stage and number of each sandbox.
    accounts: BTreeMap<String, (&'static str, u32)>,
    running: HashMap<String, Child>,
    asked: Vec<String>,
    /// What it says to a request that starts with this word, instead of doing it.
    says: HashMap<&'static str, String>,
    /// How long it takes to check the computer.
    slow: Duration,
    /// A script that runs instead of the helper.
    helper: Option<&'static str>,
}

impl State {
    fn end(&mut self, id: &str) {
        if let Some(mut child) = self.running.remove(id) {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for State {
    fn drop(&mut self) {
        for id in self.accounts.clone().into_keys() {
            self.end(&id);
        }
    }
}

impl StandIn {
    fn new() -> Self {
        // The worker takes no paths with a dot in front.
        let folder = tempfile::Builder::new().prefix("swarm-").tempdir();
        let mut new = Self {
            folder: folder.unwrap(),
            state: Arc::default(),
            listening: JoinSet::new(),
        };
        new.listen();
        new
    }

    fn socket(&self) -> PathBuf {
        self.folder.path().join("socket")
    }

    fn listen(&mut self) {
        let _ = fs::remove_file(self.socket());
        let listener = UnixListener::bind(self.socket()).unwrap();
        let (state, folder) = (self.state.clone(), self.folder.path().to_owned());
        self.listening.spawn(async move {
            let mut answering = JoinSet::new();
            loop {
                let (worker, _) = listener.accept().await.unwrap();
                answering.spawn(answer(worker, state.clone(), folder.clone()));
            }
        });
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    fn count(&self, request: &str) -> usize {
        let asked = &self.state().asked;
        asked.iter().filter(|one| one.starts_with(request)).count()
    }

    fn backend(&self, host: &str) -> Accounts {
        let notes = self.folder.path().join("worker");
        Accounts::new(notes, host, &self.socket(), helpers())
    }
}

async fn answer(mut worker: UnixStream, state: Arc<Mutex<State>>, folder: PathBuf) {
    let mut line = Vec::new();
    loop {
        match worker.read_u8().await.unwrap() {
            b'\n' => break,
            byte => line.push(byte),
        }
    }
    let line = String::from_utf8(line).unwrap();
    let request = line.strip_prefix("1 ").unwrap().to_owned();
    let words: Vec<_> = request.split(' ').collect();
    let said = {
        let mut state = state.lock().unwrap();
        state.asked.push(request.clone());
        state.says.get(words[0]).cloned()
    };
    if let Some(said) = said {
        worker.write_all(said.as_bytes()).await.unwrap();
        return;
    }
    if words[0] == "check" {
        let slow = state.lock().unwrap().slow;
        sleep(slow).await;
    }
    let mut files = Vec::new();
    if words[0] == "start" {
        for length in &words[5..] {
            let mut file = vec![0; length.parse().unwrap()];
            worker.read_exact(&mut file).await.unwrap();
            files.push(file);
        }
        worker.write_all(b"1 ok\n").await.unwrap();
    }
    let said = {
        let mut state = state.lock().unwrap();
        match words[..] {
            ["list"] => {
                let line = |(id, (stage, number)): (&String, &(&str, u32))| {
                    format!("{id} {stage} folder={}/{number}\n", folder.display())
                };
                let lines: String = state.accounts.iter().map(line).collect();
                format!("1 ok\n{lines}end\n")
            }
            ["check"] => {
                let limits =
                    "most-accounts 20\nall-memory 4096\nall-processes 4000\nall-processors 200";
                format!("1 ok\n{limits}\nend\n")
            }
            ["measure"] => {
                let lines = state.accounts.keys().map(|id| format!("{id} 4096\n"));
                format!("1 ok\n{}end\n", lines.collect::<String>())
            }
            // A Mac also says whose it is.
            ["make", id] | ["make", id, OWNER] => {
                let number = 70_000 + u32::try_from(state.accounts.len()).unwrap();
                for name in ["home", "workspace", "programs/bin"] {
                    fs::create_dir_all(folder.join(format!("{number}/{name}"))).unwrap();
                }
                state.accounts.insert(id.into(), ("ready", number));
                "1 ok\n".into()
            }
            ["stop", id] => {
                state.end(id);
                "1 ok\n".into()
            }
            ["delete", id] => {
                state.end(id);
                if let Some((_, number)) = state.accounts.remove(id) {
                    fs::remove_dir_all(folder.join(number.to_string())).unwrap();
                }
                "1 ok\n".into()
            }
            ["start", id, ..] => {
                let own = folder.join(state.accounts[id].1.to_string());
                let child = run(&own, worker, &files, state.helper);
                state.running.insert(id.into(), child);
                return;
            }
            _ => panic!("{request}"),
        }
    };
    worker.write_all(said.as_bytes()).await.unwrap();
}

fn run(own: &Path, worker: UnixStream, files: &[Vec<u8>], instead: Option<&str>) -> Child {
    let programs = own.join("programs");
    for (name, file) in ["helper", "rg", "gitconfig"].iter().zip(files) {
        // The last one may still run.
        let _ = fs::remove_file(programs.join(name));
        let instead = instead.filter(|_| *name == "helper").map(str::as_bytes);
        fs::write(programs.join(name), instead.unwrap_or(file)).unwrap();
        fs::set_permissions(programs.join(name), Permissions::from_mode(0o755)).unwrap();
    }
    let _ = symlink("../helper", programs.join("bin/gh"));
    let worker = worker.into_std().unwrap();
    worker.set_nonblocking(false).unwrap();
    let connection = || Stdio::from(OwnedFd::from(worker.try_clone().unwrap()));
    let mut command = Command::new(programs.join("helper"));
    command
        .args(["serve", "shares-computer"])
        .env_clear()
        .env("PATH", "/usr/local/bin:/usr/bin:/bin")
        .env("HOME", own.join("home"))
        .env("SWARM_WORKSPACE", own.join("workspace"))
        .current_dir(own.join("workspace"))
        .stdin(connection())
        .stdout(connection());
    loop {
        match command.spawn() {
            // Another test started a program just while this one was being written, so that has it
            // open for a moment.
            Err(error) if error.kind() == ErrorKind::ExecutableFileBusy => {
                std::thread::sleep(Duration::from_millis(5));
            }
            child => return child.unwrap(),
        }
    }
}

fn sandbox() -> Spec {
    Spec {
        network: NORMAL,
        owner: OWNER.into(),
        ..spec("")
    }
}

fn found(id: &str, condition: Condition, problem: Option<&'static str>) -> Found {
    let network = match condition {
        Condition::Running => NORMAL,
        _ => NetworkKind::Unspecified,
    };
    Found {
        id: id.into(),
        owner: OWNER.into(),
        machine: "linux".into(),
        condition,
        network,
        problem,
    }
}

#[tokio::test]
async fn lives_as_long_as_its_connection_and_keeps_its_files() {
    let program = StandIn::new();
    let (backend, other) = (program.backend("one"), program.backend("other"));
    // Nothing to ask about.
    assert_eq!(backend.list().await.unwrap(), []);
    assert_eq!(program.count("list"), 0);

    let sandbox = sandbox();
    let id = &*sandbox.id;
    backend.create(&sandbox).await.unwrap();
    assert_eq!(program.count(&format!("start {id} 128 2048 50 ")), 1);
    let running = found(id, Condition::Running, None);
    assert_eq!(backend.list().await.unwrap(), [running]);
    let own = |name: &str| format!("{}/70000/{name}", program.folder.path().display());
    let expected = Folders {
        workspace: own("workspace"),
        home: own("home"),
        programs: own("programs"),
    };
    assert_eq!(backend.folders(id), expected);

    let first = Helper::connect(&backend, id).await;
    let second = Helper::connect(&backend, id).await;
    let told = first.shell("pwd; echo ~; echo kept > file").await.0;
    assert_eq!(told, format!("{}\n{}\n", own("workspace"), own("home")));
    assert_eq!(second.shell("cat file").await.0, "kept\n");
    drop(second);
    assert_eq!(first.shell("cat file").await.0, "kept\n");
    backend.start(id, NORMAL).await.unwrap();
    assert_eq!(program.count("start"), 1);

    // Other hosts on this computer have nothing to do with it.
    assert_eq!(other.list().await.unwrap(), []);
    assert!(other.stop(id).await.is_err());
    assert!(other.connect(id).await.is_err());
    other.delete(id).await.unwrap();
    assert_eq!((program.count("stop"), program.count("delete")), (0, 0));

    backend.stop(id).await.unwrap();
    assert!(first.has_ended().await);
    let stopped = [found(id, Condition::Stopped, None)];
    assert_eq!(backend.list().await.unwrap(), stopped);
    assert!(backend.connect(id).await.is_err());
    assert_eq!(backend.disk_use().await.unwrap()[id], 4096);
    assert!(backend.activity().await.unwrap()[id].is_none());

    // Another worker for the same host goes on with it.
    let backend = program.backend("one");
    assert_eq!(backend.list().await.unwrap(), stopped);
    backend.start(id, NORMAL).await.unwrap();
    let helper = Helper::connect(&backend, id).await;
    assert_eq!(helper.shell("cat file").await.0, "kept\n");
    drop(backend);
    assert!(helper.has_ended().await);

    let backend = program.backend("one");
    for _ in 0..2 {
        backend.delete(id).await.unwrap();
        assert_eq!(backend.list().await.unwrap(), []);
    }
    assert!(program.state().accounts.is_empty());
    assert!(backend.start(id, NORMAL).await.is_err());
}

#[tokio::test]
async fn a_sandbox_that_ends_by_itself_is_stopped() {
    let program = StandIn::new();
    let backend = program.backend("one");
    let sandbox = sandbox();
    let id = &*sandbox.id;
    backend.create(&sandbox).await.unwrap();
    let helper = Helper::connect(&backend, id).await;
    program.state().end(id);
    assert!(helper.has_ended().await);
    let stopped = [found(id, Condition::Stopped, None)];
    assert_eq!(backend.list().await.unwrap(), stopped);

    // One that ends before it has said anything never counts as running.
    program.state().helper = Some("#!/bin/sh\n");
    let problem = backend.start(id, NORMAL).await.unwrap_err().describe();
    let place = if cfg!(target_os = "macos") {
        "/Library/Logs/swarm-accounts.log"
    } else {
        "journalctl -u swarm-70000"
    };
    assert!(problem.contains(place), "{problem}");
    assert_eq!(backend.list().await.unwrap(), stopped);
    program.state().helper = None;
    backend.start(id, NORMAL).await.unwrap();
}

#[tokio::test]
async fn whatever_failed_before_it_ran_is_incomplete() {
    let program = StandIn::new();
    let backend = program.backend("one");
    let wrong_image = spec("alpine:3.20");
    let problem = backend.create(&wrong_image).await.unwrap_err().describe();
    assert!(problem.contains("alpine:3.20"), "{problem}");
    let proxy = spec("");
    let problem = backend.create(&proxy).await.unwrap_err().describe();
    assert!(problem.contains("normal network"), "{problem}");
    let daemon = Spec {
        daemon: true,
        ..sandbox()
    };
    assert!(backend.create(&daemon).await.is_err());
    assert_eq!(backend.list().await.unwrap(), []);
    assert_eq!(program.state().asked.len(), 0);

    for request in ["make", "list", "start"] {
        let sandbox = sandbox();
        let says = "1 problem This host is full.\n".to_owned();
        program.state().says.insert(request, says);
        let problem = backend.create(&sandbox).await.unwrap_err().describe();
        assert_eq!(problem, "This host is full.");
        program.state().says.clear();
        let incomplete = [found(&sandbox.id, Condition::Incomplete, None)];
        assert_eq!(backend.list().await.unwrap(), incomplete, "{request}");
        backend.delete(&sandbox.id).await.unwrap();
        assert!(program.state().accounts.is_empty());
        backend.create(&sandbox).await.unwrap();
        backend.delete(&sandbox.id).await.unwrap();
    }
}

#[tokio::test]
async fn sandboxes_stay_usable_while_the_program_does_not_answer() {
    let mut program = StandIn::new();
    let backend = program.backend("one");
    let sandbox = sandbox();
    let id = &*sandbox.id;
    backend.create(&sandbox).await.unwrap();
    assert_eq!(backend.readiness().await.problem, None);
    // Each of these starts a program with root rights.
    let before = program.count("list");
    for _ in 0..50 {
        backend.list().await.unwrap();
        backend.readiness().await;
    }
    assert_eq!(program.count("list"), before);
    assert_eq!(program.count("check"), 1);

    program.listening.shutdown().await;
    backend.stop(id).await.unwrap_err();
    let running = program.backend("one");
    // Without knowing anything, it doesn't say that there is nothing.
    let problem = running.list().await.unwrap_err().describe();
    assert!(problem.contains("is turned off on this"), "{problem}");
    assert_eq!(running.readiness().await.problem, Some(problem));
    // This one knows it from before.
    assert_eq!(backend.list().await.unwrap().len(), 1);

    program.listen();
    assert_eq!(running.readiness().await.problem, None);
    let stopped = [found(id, Condition::Stopped, None)];
    assert_eq!(running.list().await.unwrap(), stopped);
}

#[tokio::test]
async fn says_what_all_sandboxes_may_use_and_what_is_wrong_with_that() {
    let program = StandIn::new();
    let first = program.backend("one");
    let limits = Limits {
        sandboxes: Some(20),
        cpu_millis: Some(2000),
        memory_mb: Some(4096),
        ..Default::default()
    };
    assert_eq!(first.readiness().await.most, Some(limits));

    let says = "1 problem Write TasksMax=4000 into it.\n";
    program.state().says.insert("check", says.into());
    let sandbox = sandbox();
    let backend = program.backend("one");
    for _ in 0..2 {
        let readiness = backend.readiness().await;
        let problem = Some("Write TasksMax=4000 into it.".into());
        assert_eq!((readiness.problem, readiness.most), (problem, None));
    }
    // It knows best whether that matters for one that starts.
    backend.create(&sandbox).await.unwrap();
    program.state().says.clear();
    // An administrator sees right away that it's fine now.
    assert_eq!(backend.readiness().await.problem, None);
}

#[tokio::test]
async fn a_busy_host_gets_time_to_check_itself() {
    let program = StandIn::new();
    program.state().slow = Duration::from_secs(6);
    let backend = program.backend("one");
    // What the worker gives each backend.
    let ready = async || {
        let ready = timeout(Duration::from_secs(5), backend.readiness()).await;
        ready.unwrap()
    };
    let first = ready().await;
    let problem = first.problem.unwrap();
    assert!(problem.contains("takes too long"), "{problem}");
    // The same check goes on, and its answer counts.
    let second = ready().await;
    assert_eq!(second.problem, None);
    assert!(second.most.is_some());
    assert_eq!(program.count("check"), 1);
}

#[tokio::test]
async fn answers_that_are_cut_off_or_strange_change_nothing() {
    let program = StandIn::new();
    let sandbox = sandbox();
    let id = &*sandbox.id;
    program.backend("one").create(&sandbox).await.unwrap();
    for lines in [
        String::new(),
        format!("{id} ready folder=/home/70000\n"),
        format!("{id} ready folder=/etc\nend\n"),
        format!("{id} ready folder=/srv/../etc/70000\nend\n"),
        "../../etc ready folder=/srv/70000\nend\n".into(),
    ] {
        let said = format!("1 ok\n{lines}");
        program.state().says.insert("list", said.clone());
        let backend = program.backend("one");
        assert!(backend.list().await.is_err(), "{said}");
        assert!(backend.readiness().await.problem.is_some(), "{said}");
        assert!(backend.start(id, NORMAL).await.is_err(), "{said}");
    }
    assert_eq!(program.count("start"), 1);
    program.state().says.clear();

    // Its files are gone, or only a part of them. Then it can only be deleted.
    let (stage, number) = program.state().accounts[id];
    for (now, says) in [(Some("deleting"), "interrupted"), (None, "is gone")] {
        let mut accounts = BTreeMap::new();
        if let Some(now) = now {
            accounts.insert(id.to_owned(), (now, number));
        }
        program.state().accounts = accounts;
        let backend = program.backend("one");
        let [one] = &*backend.list().await.unwrap() else {
            panic!("it isn't listed");
        };
        assert_eq!(one.condition, Condition::Stopped);
        assert!(one.problem.unwrap().contains(says), "{one:?}");
        let refused = backend.start(id, NORMAL).await.unwrap_err().describe();
        assert_eq!(refused, one.problem.unwrap());
    }
    program.state().accounts.insert(id.into(), (stage, number));
    let backend = program.backend("one");
    backend.delete(id).await.unwrap();
    assert_eq!(backend.list().await.unwrap(), []);
}

/// Dropping the future is how the worker cancels it.
#[tokio::test]
async fn a_start_that_is_canceled_leaves_nothing_running() {
    let program = StandIn::new();
    let backend = program.backend("one");
    let sandbox = sandbox();
    program.state().helper = Some("#!/bin/sh\nexec cat > /dev/null\n");
    tokio::select! {
        _ = backend.create(&sandbox) => panic!("that one never answers"),
        () = sleep(Duration::from_secs(2)) => {}
    }
    assert_eq!(program.count("start"), 1);
    let mut child = program.state().running.remove(&sandbox.id).unwrap();
    sleep(Duration::from_millis(300)).await;
    assert!(child.try_wait().unwrap().is_some());
    let incomplete = [found(&sandbox.id, Condition::Incomplete, None)];
    assert_eq!(backend.list().await.unwrap(), incomplete);
}
