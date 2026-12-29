//! The helper as it runs directly on a computer that others share: started here, as this user, with a
//! workspace and a home folder of its own. Needs neither Docker nor root, so it runs on Linux and macOS.
#![allow(dead_code, reason = "each test program uses only a part")]

use std::{
    env::{current_exe, var},
    fs::OpenOptions,
    io::Write,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use rustix::process::{Pid, getpid, setsid, test_kill_process};
use swarm_protocol::{
    AGENT_DAEMON, SANDBOX_CONNECTIONS, SANDBOX_REQUESTS, SHARES_COMPUTER, WORKSPACE,
    streams::{self, End, Opener, Stream},
    v1::{HelperReply, HelperRequest, Run, helper_reply::Body, helper_request::Body as Request},
};
use tempfile::TempDir;
use tokio::{
    process::{Child, Command},
    task::JoinSet,
    time::{sleep, timeout},
};

pub const HELPER: &str = env!("CARGO_BIN_EXE_swarm-helper");
/// Longer than anything here takes, also on a busy computer.
pub const PATIENCE: Duration = Duration::from_secs(20);

pub struct Sandbox {
    opener: Opener,
    folder: TempDir,
    _work: JoinSet<()>,
    helper: Child,
}

impl Sandbox {
    pub fn new() -> Self {
        Self::with(streams::refuse)
    }

    /// `answer` gets what the sandbox asks the worker.
    pub fn with<F>(answer: impl Fn(Stream) -> F + Send + 'static) -> Self
    where
        F: Future<Output = ()> + Send + 'static,
    {
        Self::begin(&[], true, answer)
    }

    /// For an agent daemon. `answer` also gets what connects through its proxy.
    pub fn daemon<F>(answer: impl Fn(Stream) -> F + Send + 'static) -> Self
    where
        F: Future<Output = ()> + Send + 'static,
    {
        Self::begin(&[AGENT_DAEMON], true, answer)
    }

    /// The same, but its home folder is missing.
    pub fn daemon_without_home() -> Self {
        Self::begin(&[AGENT_DAEMON], false, streams::refuse)
    }

    fn begin<F>(
        more: &[&str],
        has_home: bool,
        answer: impl Fn(Stream) -> F + Send + 'static,
    ) -> Self
    where
        F: Future<Output = ()> + Send + 'static,
    {
        // A short path, because the one of a socket may not be long.
        let folder = tempfile::Builder::new().prefix("swarm-").tempdir_in("/tmp");
        let folder = folder.unwrap();
        for name in ["home", "workspace"] {
            if has_home || name != "home" {
                std::fs::create_dir(folder.path().join(name)).unwrap();
            }
        }
        let mut helper = Command::new(HELPER)
            .args(["serve", SHARES_COMPUTER])
            .args(more)
            .env("HOME", folder.path().join("home"))
            .env(WORKSPACE.0, folder.path().join("workspace"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let (stdin, stdout) = (helper.stdin.take().unwrap(), helper.stdout.take().unwrap());
        let end = End::Near(SANDBOX_REQUESTS, SANDBOX_CONNECTIONS);
        let (opener, connection) = streams::connect(tokio::io::join(stdout, stdin), end, answer);
        let mut work = JoinSet::new();
        work.spawn(connection);
        Self {
            opener,
            folder,
            _work: work,
            helper,
        }
    }

    /// Ends the helper by force. Returns its folders, which are deleted with that.
    pub async fn end_at_once(mut self) -> TempDir {
        self.helper.kill().await.unwrap();
        self.folder
    }

    pub fn number(&self) -> u32 {
        self.helper.id().unwrap()
    }

    pub fn home(&self) -> PathBuf {
        self.folder.path().join("home")
    }

    pub fn workspace(&self) -> PathBuf {
        self.folder.path().join("workspace")
    }

    pub async fn ask(&self, request: Request) -> Stream {
        let mut stream = self.opener.open().await.unwrap();
        let request = HelperRequest {
            body: Some(request),
        };
        streams::write(&mut stream, &request).await.unwrap();
        stream
    }

    pub async fn answer(&self, request: Request) -> Option<Body> {
        reply(&mut self.ask(request).await).await
    }

    /// Starts a shell with this script, in this group of commands.
    pub async fn start(&self, group: &str, script: &str) -> Stream {
        self.ask(Self::script(group, script)).await
    }

    pub fn script(group: &str, script: &str) -> Request {
        Request::Run(Run {
            command: ["sh", "-c", script].map(String::from).into(),
            group: group.into(),
            ..Default::default()
        })
    }

    /// Runs a script to its end. Returns everything that it printed, and its exit code.
    pub async fn shell(&self, script: &str) -> (String, i32) {
        rest(self.start("", script).await).await
    }
}

/// Everything that a command still prints, and its exit code.
pub async fn rest(mut stream: Stream) -> (String, i32) {
    let mut all = Vec::new();
    loop {
        match reply(&mut stream).await {
            Some(Body::Stdout(bytes) | Body::Stderr(bytes)) => all.extend(bytes),
            Some(Body::Exit(code)) => return (String::from_utf8(all).unwrap(), code),
            other => panic!("{other:?}"),
        }
    }
}

/// Returns nothing if the stream was cut off.
pub async fn reply(stream: &mut Stream) -> Option<Body> {
    let reply: HelperReply = timeout(PATIENCE, streams::read(stream))
        .await
        .unwrap()
        .ok()?;
    reply.body
}

/// Waits until that many processes have written their numbers there.
pub async fn numbers_in(file: &Path, count: usize) -> Vec<Pid> {
    let read = async {
        loop {
            let all = std::fs::read_to_string(file).unwrap_or_default();
            let whole = all.lines().filter(|line| line.ends_with('.'));
            let numbers = whole.filter_map(|line| line.trim_end_matches('.').parse().ok());
            let numbers: Vec<_> = numbers.filter_map(Pid::from_raw).collect();
            if numbers.len() >= count {
                return numbers;
            }
            sleep(Duration::from_millis(20)).await;
        }
    };
    let read = timeout(PATIENCE, read).await;
    read.unwrap_or_else(|_| panic!("only {:?}", std::fs::read_to_string(file)))
}

pub fn runs(process: Pid) -> bool {
    test_kill_process(process).is_ok()
}

/// Says which of them still run after a while, so that a test can expect none.
pub async fn left_of(processes: &[Pid]) -> Vec<Pid> {
    let mut left = processes.to_vec();
    for _ in 0..100 {
        left.retain(|process| runs(*process));
        if left.is_empty() {
            break;
        }
        sleep(Duration::from_millis(50)).await;
    }
    left
}

/// Where the program below says which number it has.
const NUMBERS: &str = "SWARM_TEST_NUMBERS";

/// A part of other tests. It does what services do to outlive whoever started them: it starts a
/// session of its own, and then its parent ends. Nothing that comes with macOS can stand for it,
/// because macOS hides the environment of those.
#[test]
#[ignore = "only runs in other tests"]
fn stays_behind() {
    let numbers = var(NUMBERS).unwrap();
    let note = |number: Pid| {
        let file = OpenOptions::new().append(true).create(true).open(&numbers);
        // In one piece, because several write there at once.
        let line = format!("{}.\n", number.as_raw_nonzero());
        file.unwrap().write_all(line.as_bytes()).unwrap();
    };
    match var("SWARM_TEST_STEP").as_deref() {
        Ok("second") => {
            setsid().unwrap();
            next("third");
        }
        Ok("third") => {
            note(getpid());
            // Of its own session, where the first one has ended already.
            let mut nap = std::process::Command::new("sleep")
                .arg("600")
                .spawn()
                .unwrap();
            note(Pid::from_child(&nap));
            nap.wait().unwrap();
        }
        _ => next("second"),
    }
}

/// Goes on in another process.
#[expect(clippy::zombie_processes, reason = "it has to lose its parent")]
fn next(step: &str) {
    let mut next = std::process::Command::new(current_exe().unwrap());
    next.args(["--exact", "support::stays_behind", "--ignored"])
        .env("SWARM_TEST_STEP", step);
    next.spawn().unwrap();
}

/// A script that leaves four processes behind, and then goes on for long.
pub fn leave_behind(numbers: &Path) -> String {
    let (numbers, program) = (numbers.display(), current_exe().unwrap());
    format!(
        "export {NUMBERS}={numbers}
        sleep 600 & echo $!. >> {numbers}
        sh -c 'nohup sleep 600 > /dev/null 2>&1 & echo $!. >> {numbers}'
        {} --exact support::stays_behind --ignored > /dev/null",
        program.display()
    )
}
