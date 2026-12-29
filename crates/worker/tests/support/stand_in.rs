//! Stands in for the program with root rights that makes accounts. It runs the real helper as this user, so
//! scripts in there only do harmless things.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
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

use swarm_worker::accounts::Accounts;
use tempfile::TempDir;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{UnixListener, UnixStream},
    task::JoinSet,
    time::sleep,
};

use super::helpers;

/// Riley's ID.
pub const OWNER: &str = "5b1c2d3e-4f50-4a6b-8c7d-9e8f70615243";

/// A program with root rights that has none.
pub struct StandIn {
    pub folder: TempDir,
    state: Arc<Mutex<State>>,
    pub listening: JoinSet<()>,
}

#[derive(Default)]
pub struct State {
    /// The stage and number of each sandbox.
    pub accounts: BTreeMap<String, (&'static str, u32)>,
    /// Those that are for agent daemons.
    pub agents: HashSet<String>,
    pub running: HashMap<String, Child>,
    pub asked: Vec<String>,
    /// What it says to a request that starts with this word, instead of doing it.
    pub says: HashMap<&'static str, String>,
    /// How long it takes to check the computer.
    pub slow: Duration,
    /// Leaves an agent daemon without its home folder.
    pub no_home: bool,
    /// A script that runs instead of the helper.
    pub helper: Option<&'static str>,
}

impl State {
    pub fn end(&mut self, id: &str) {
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
    pub fn new() -> Self {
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

    pub fn socket(&self) -> PathBuf {
        self.folder.path().join("socket")
    }

    pub fn listen(&mut self) {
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

    pub fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    pub fn count(&self, request: &str) -> usize {
        let asked = &self.state().asked;
        asked.iter().filter(|one| one.starts_with(request)).count()
    }

    pub fn backend(&self, host: &str) -> Accounts {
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
            // A Mac wants an answer for each kind.
            ["check"] | ["check", "each"] => {
                let limits =
                    "most-accounts 20\nall-memory 4096\nall-processes 4000\nall-processors 200";
                let each = match words.len() {
                    1 => "",
                    _ => "sandboxes ok\nagents ok\n",
                };
                format!("1 ok\n{limits}\n{each}end\n")
            }
            ["measure"] => {
                let lines = state.accounts.keys().map(|id| format!("{id} 4096\n"));
                format!("1 ok\n{}end\n", lines.collect::<String>())
            }
            // A Mac also says whose it is.
            ["make", id] | ["make", id, OWNER] | ["make", id, OWNER, "agent"] => {
                if words.len() == 4 {
                    state.agents.insert(id.into());
                }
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
                let agent = state.agents.contains(id);
                if agent && state.no_home {
                    fs::remove_dir_all(own.join("home")).unwrap();
                }
                let child = run(&own, worker, &files, state.helper, agent);
                state.running.insert(id.into(), child);
                return;
            }
            _ => panic!("{request}"),
        }
    };
    worker.write_all(said.as_bytes()).await.unwrap();
}

fn run(
    own: &Path,
    worker: UnixStream,
    files: &[Vec<u8>],
    instead: Option<&str>,
    agent: bool,
) -> Child {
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
        .args(agent.then_some("agent-daemon"))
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
