//! Programs for agent daemons on their way from the real server to a real host, while people's
//! agents go on with what came with the worker.

use std::{
    fs,
    io::Write,
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
};

use flate2::{Compression, write::GzEncoder};
use sha2::{Digest, Sha256};
use tempfile::NamedTempFile;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, copy},
    net::TcpStream,
};

use super::*;
use support::{
    browser::{set_up_with, sign_in_device},
    worker::{TestHost, add_host, running_host},
};

pub(super) const SETTING: &str = "SWARM_AGENT_PROGRAM";
/// Seconds. Fetching takes few of them, but Docker may have a lot to do before the check starts.
const ARRIVES: u64 = 120;

/// A program as the server's image has it.
pub(super) struct Program {
    contents: Vec<u8>,
    packed: NamedTempFile,
}

impl Program {
    fn new(contents: Vec<u8>) -> Self {
        let mut packed = GzEncoder::new(NamedTempFile::new().unwrap(), Compression::fast());
        packed.write_all(&contents).unwrap();
        let packed = packed.finish().unwrap();
        Self { contents, packed }
    }

    /// The one that this project builds, which is also the worker's own.
    pub(super) fn own() -> Self {
        let server = PathBuf::from(env!("CARGO_BIN_EXE_swarm-server"));
        let built = server.with_file_name("../sandbox/agent-daemon.mjs");
        Self::new(fs::read(built).unwrap())
    }

    /// The same one, but it says that it was built from something else.
    fn newer() -> Self {
        let own = Self::own().contents;
        let end = own.iter().position(|&byte| byte == b'\n').unwrap();
        let line = str::from_utf8(&own[..end]).unwrap();
        let label = line.strip_prefix("// swarm-agent ").unwrap();
        let mut label: Value = serde_json::from_str(label).unwrap();
        label["source"] = "b".repeat(64).into();
        let line = format!("// swarm-agent {label}");
        Self::new([line.as_bytes(), &own[end..]].concat())
    }

    /// Has the label of a newer one, and nothing in it that works.
    fn broken() -> Self {
        let newer = Self::newer().contents;
        let end = newer.iter().position(|&byte| byte == b'\n').unwrap();
        let fails = b"\nconsole.log('failed: answer a prompt')\nprocess.exitCode = 1\n";
        Self::new([&newer[..end], fails].concat())
    }

    pub(super) fn file(&self) -> &str {
        self.packed.path().to_str().unwrap()
    }

    fn sum(&self) -> String {
        let sum = Sha256::digest(&self.contents);
        sum.iter().map(|byte| format!("{byte:02x}")).collect()
    }
}

/// What a host has of the server's programs.
fn stored(host: &TestHost) -> Vec<PathBuf> {
    let folder = host.state.path().join("worker/agent-programs");
    let files = fs::read_dir(folder).into_iter().flatten();
    files.map(|file| file.unwrap().path()).collect()
}

/// Waits until administrators see a host like this.
async fn shows(alex: &Browser, host: &str, state: &str) -> Value {
    let find = |all: &Value| {
        let mut hosts = all["hosts"].as_array().unwrap().iter();
        hosts.find(|one| one["id"] == id(host)).cloned().unwrap()
    };
    let is = |all: &Value| find(all)["state"] == state;
    find(&alex.wait_within(ARRIVES, "/programs", is).await)
}

/// Riley's agent does something, with the program that came with the worker.
async fn works_with_the_workers_own(place: &Place, session: &str, after: i64) -> i64 {
    let entries = turn(place, session, after).await;
    assert_eq!(of(&entries, "text")[0]["text"], "Done");
    let sums = ["sha256sum", "/home/agent/.swarm-daemon.mjs"];
    let sum = docker(&[&["exec", &place.daemon().await], &sums[..]].concat()).await;
    let own = Program::own().sum();
    assert!(sum.starts_with(&own), "it runs {sum}, and not {own}");
    let known = "SELECT string_agg(encode(program, 'hex'), ' ') FROM agents";
    let told = async {
        while place.home.database.text(known).await != own {
            sleep(Duration::from_millis(100)).await;
        }
    };
    let told = timeout(Duration::from_secs(20), told).await;
    assert!(told.is_ok(), "the server never heard what it runs");
    last_number(&entries)
}

#[tokio::test]
async fn a_host_gets_the_servers_program_and_agents_go_on_with_theirs() {
    let program = Program::newer();
    let place = Place::with_both("", &[], &[(SETTING, program.file())]).await;
    let (alex, riley) = (&place.home.alex, &place.home.riley);
    let session = place.start("say: Done").await;
    shows(alex, &place.home.host, "ready").await;
    let [stored] = stored(&place.home.worker_files).try_into().unwrap();
    assert_eq!(
        stored.file_name().unwrap(),
        &*format!("{}.mjs", program.sum())
    );
    assert!(fs::read(&stored).unwrap() == program.contents);
    assert_eq!(
        stored.metadata().unwrap().permissions().mode() & 0o777,
        0o600
    );
    // Nothing is left of its check.
    let host = format!("label=swarm.host={}", id(&place.home.host));
    let checks = ["--filter", &host, "--filter", "label=swarm.check"];
    let checks = docker(&[&["ps", "-aq"], &checks[..]].concat()).await;
    assert_eq!(checks, "");

    // It changes nothing for Riley, not even for a daemon that starts after that.
    let after = works_with_the_workers_own(&place, &session, 0).await;
    place.puts_daemon_to_sleep().await;
    place.prompt(&session, "say: Done").await;
    works_with_the_workers_own(&place, &session, after).await;

    // Riley can't even see it, and no device can, whoever it belongs to.
    refused(riley.get("/programs").await, StatusCode::FORBIDDEN).await;
    for owner in [alex, riley] {
        let token = sign_in_device(owner, "Laptop").await;
        for path in ["/api/programs", "/api/device/programs"] {
            let request = reqwest::Client::new().get(format!("{}{path}", place.home.server.url));
            let answer = request.bearer_auth(&token).send().await.unwrap();
            assert!(answer.status().is_client_error(), "{path}: {answer:?}");
        }
    }
}

#[tokio::test]
async fn a_host_that_refuses_programs_gets_none_while_another_does() {
    let program = Program::newer();
    let refuses = [("SWARM_ONLY_OWN_AGENT", "1")];
    let place = Place::with_both("", &refuses, &[(SETTING, program.file())]).await;
    let alex = &place.home.alex;
    let session = place.start("say: Done").await;
    let (attic, files, _worker) = running_host(&place.home.server, alex, "Attic", &[]).await;
    shows(alex, &attic, "ready").await;
    assert_eq!(stored(&files).len(), 1);

    shows(alex, &place.home.host, "refuses").await;
    works_with_the_workers_own(&place, &session, 0).await;
    assert_eq!(stored(&place.home.worker_files), [] as [PathBuf; 0]);
    let log = place.home.worker_files.log.text();
    assert!(!log.contains("getting a program"), "{log}");
}

#[tokio::test]
async fn a_program_that_fails_its_check_changes_nothing_for_agents() {
    let program = Program::broken();
    let place = Place::with_both("", &[], &[(SETTING, program.file())]).await;
    let shown = shows(&place.home.alex, &place.home.host, "failed").await;
    assert_eq!(shown["problem"], "answer a prompt");
    let session = place.start("say: Done").await;
    works_with_the_workers_own(&place, &session, 0).await;
}

#[tokio::test]
async fn a_host_whose_worker_came_with_the_same_fetches_nothing() {
    let program = Program::own();
    let place = Place::with_both("", &[], &[(SETTING, program.file())]).await;
    shows(&place.home.alex, &place.home.host, "current").await;
    let session = place.start("say: Done").await;
    works_with_the_workers_own(&place, &session, 0).await;
    assert_eq!(stored(&place.home.worker_files), [] as [PathBuf; 0]);
}

/// Between a worker and its server. Ends the first connection that brings this many bytes.
async fn cuts_after(server: &str, bytes: usize) -> (String, Arc<AtomicUsize>, JoinSet<()>) {
    let server = server.replace("http://", "");
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let cuts = Arc::new(AtomicUsize::new(0));
    let done = cuts.clone();
    let mut proxy = JoinSet::new();
    proxy.spawn(async move {
        let mut connections = JoinSet::new();
        loop {
            let (worker, _) = listener.accept().await.unwrap();
            let server = TcpStream::connect(&server).await.unwrap();
            let done = done.clone();
            connections.spawn(async move {
                let (mut from_worker, mut to_worker) = worker.into_split();
                let (mut from_server, mut to_server) = server.into_split();
                let down = async {
                    let mut left = bytes;
                    let mut part = vec![0; 16 * 1024];
                    loop {
                        let read = from_server.read(&mut part).await.unwrap_or(0);
                        if read == 0 || to_worker.write_all(&part[..read]).await.is_err() {
                            return;
                        }
                        left = left.saturating_sub(read);
                        if left == 0 && done.fetch_max(1, Ordering::Relaxed) == 0 {
                            return;
                        }
                    }
                };
                tokio::select! {
                    () = down => {}
                    _ = copy(&mut from_worker, &mut to_server) => {}
                }
            });
        }
    });
    (url, cuts, proxy)
}

#[tokio::test]
async fn a_connection_that_ends_in_the_middle_only_delays_a_program() {
    let program = Program::newer();
    let (_database, server, alex) = set_up_with(&[(SETTING, program.file())]).await;
    let packed = program.packed.path().metadata().unwrap().len();
    let half = usize::try_from(packed / 2).unwrap();
    let (url, cuts, _proxy) = cuts_after(&server.url, half).await;
    let host = add_host(&alex, "Tower").await;
    let mut files = TestHost::new();
    let code = create_code(&alex, &host).await;
    let joined = files.join(&url, &code, &[]).await;
    assert!(joined.status.success(), "{joined:?}");
    let (_worker, log) = files.run_logged();
    files.log = log;

    let has_problem = |all: &Value| all["hosts"][0]["problem"] != "";
    let shown = alex.wait_for("/programs", has_problem).await["hosts"][0].clone();
    assert_eq!(shown["state"], "fetching");
    let problem = shown["problem"].as_str().unwrap();
    assert!(
        problem.starts_with("The connection to the server ended"),
        "{problem}"
    );
    assert_eq!(cuts.load(Ordering::Relaxed), 1);

    // By itself, and with nothing left of the first try.
    let shown = shows(&alex, &host, "ready").await;
    assert_eq!(shown["problem"], "");
    let [stored] = stored(&files).try_into().unwrap();
    assert!(fs::read(stored).unwrap() == program.contents);
}
