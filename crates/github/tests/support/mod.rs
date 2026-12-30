//! The real container, with the settings of `deploy/compose.yaml`, and a stand-in for the server. That
//! brings `gh` to a made-up GitHub instead of the real one.

pub mod github;

use std::{
    fs::{self, Permissions},
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::PathBuf,
    time::Duration,
};

use swarm_github::{Answer, Ask, Held, Login, Secret, ask, next};
use tempfile::TempDir;
use tokio::{
    net::UnixStream,
    process::Command,
    task::{JoinHandle, JoinSet},
    time::{Instant, sleep, timeout},
};
use uuid::Uuid;

use github::GitHub;

const IMAGE: &str = "swarm-github:test";
const SETTINGS: &str = include_str!("../../../../deploy/compose.yaml");
const PATIENCE: Duration = Duration::from_secs(40);
/// How many connections wait for `gh`.
const SERVING: usize = 4;

pub struct Container {
    pub name: String,
    folder: TempDir,
    pub github: GitHub,
    serving: Vec<JoinHandle<()>>,
}

impl Container {
    pub async fn start() -> Self {
        let mut container = Self::alone().await;
        container.serve();
        container
    }

    /// Nobody brings `gh` to any GitHub.
    pub async fn alone() -> Self {
        let github = GitHub::new();
        let folder = tempfile::tempdir().unwrap();
        let run = folder.path().join("run");
        fs::create_dir(&run).unwrap();
        let certificate = folder.path().join("ca.pem");
        fs::write(&certificate, &github.certificate).unwrap();
        fs::set_permissions(&certificate, Permissions::from_mode(0o644)).unwrap();
        // Only this test may connect, in place of the server.
        let owner = fs::metadata(&run).unwrap();
        let user = format!("{}:{}", owner.uid(), owner.gid());
        let name = format!("swarm-github-test-{}", Uuid::new_v4().simple());
        let mut arguments: Vec<String> = ["run", "-d", "--label", "swarm.host=github-test"]
            .map(String::from)
            .into();
        arguments.extend(["--name".into(), name.clone(), "--user".into(), user]);
        arguments.extend(flags());
        arguments.extend(["-v".into(), format!("{}:/run/github", run.display())]);
        let certificate = format!("{}:/github/ca.pem:ro", certificate.display());
        arguments.extend(["-v".into(), certificate, IMAGE.into()]);
        docker(&arguments.iter().map(String::as_str).collect::<Vec<_>>()).await;
        let container = Self {
            name,
            folder,
            github,
            serving: Vec::new(),
        };
        let late = Instant::now() + PATIENCE;
        while container.try_ask(&Ask::Held).await.is_none() {
            if Instant::now() > late {
                panic!("it never started: {}", container.logs().await);
            }
            sleep(Duration::from_millis(50)).await;
        }
        container
    }

    /// Brings `gh` to the made-up GitHub from now on.
    pub fn serve(&mut self) {
        for _ in 0..SERVING {
            let serving = serve(self.socket(), self.github.clone());
            self.serving.push(tokio::spawn(serving));
        }
    }

    /// Also ends the connections that there are, like a server that ends.
    pub fn stop_serving(&mut self) {
        for one in self.serving.drain(..) {
            one.abort();
        }
    }

    pub fn socket(&self) -> PathBuf {
        self.folder.path().join("run/keeper.sock")
    }

    async fn try_ask(&self, what: &Ask) -> Option<Answer> {
        let mut stream = UnixStream::connect(self.socket()).await.ok()?;
        let answer = timeout(PATIENCE, ask(&mut stream, what)).await;
        answer.expect("the keeper takes too long").ok()
    }

    pub async fn ask(&self, what: Ask) -> Answer {
        match self.try_ask(&what).await {
            Some(answer) => answer,
            None => panic!("no answer to {what:?}: {}", self.logs().await),
        }
    }

    /// Begins to sign someone in, until the person has the code.
    pub async fn begin(&self, connection: Uuid) -> SignIn {
        let mut stream = UnixStream::connect(self.socket()).await.unwrap();
        let what = Ask::SignIn { connection };
        let answer = timeout(PATIENCE, ask(&mut stream, &what)).await;
        match answer.unwrap().unwrap() {
            Answer::Code { code } => assert_eq!(code, "ABCD-1234"),
            other => panic!("{other:?}: {}", self.logs().await),
        }
        SignIn(stream)
    }

    /// Signs someone in, and says that this is saved.
    pub async fn sign_in(&self, connection: Uuid) -> Login {
        self.github.now().approved = true;
        let login = login(self.begin(connection).await.end().await);
        self.saved(connection).await;
        login
    }

    pub async fn renew(&self, connection: Uuid, file: &Secret) -> Answer {
        let file = file.clone();
        self.ask(Ask::Renew { connection, file }).await
    }

    pub async fn end(&self, connection: Uuid, file: &Secret) -> Answer {
        let file = file.clone();
        self.ask(Ask::End { connection, file }).await
    }

    pub async fn saved(&self, connection: Uuid) {
        assert_eq!(self.ask(Ask::Saved { connection }).await, Answer::Done);
    }

    pub async fn held(&self) -> Vec<Held> {
        match self.ask(Ask::Held).await {
            Answer::Held { all } => all,
            other => panic!("{other:?}"),
        }
    }

    pub async fn logs(&self) -> String {
        docker(&["logs", &self.name]).await
    }

    /// Every program that runs there.
    pub async fn programs(&self) -> Vec<String> {
        let all = docker(&["top", &self.name, "-eo", "pid,args"]).await;
        let programs = all.lines().skip(1).map(|line| {
            let (_, program) = line.trim().split_once(' ').unwrap();
            program.trim().into()
        });
        programs.collect()
    }

    /// All folders and files that jobs have left.
    pub async fn left(&self) -> String {
        // There is no program in it that could list a folder, and Docker doesn't copy what is only in
        // memory. So another container looks at its processes.
        let processes = format!("container:{}", self.name);
        docker(&[
            "run",
            "--rm",
            "--cap-add",
            "SYS_PTRACE",
            "--pid",
            &processes,
            "alpine:3.20",
            "ls",
            "-A",
            "/proc/1/root/work",
        ])
        .await
    }

    /// What Docker does when the container has to go. Returns how long it took.
    pub async fn stop(&self) -> Duration {
        let began = Instant::now();
        docker(&["stop", &self.name]).await;
        began.elapsed()
    }

    pub async fn exit_code(&self) -> String {
        let code = docker(&["inspect", "-f", "{{.State.ExitCode}}", &self.name]).await;
        code.trim().into()
    }

    /// In megabytes.
    pub async fn memory(&self) -> f64 {
        let format = "{{.MemUsage}}";
        let used = docker(&["stats", "--no-stream", "--format", format, &self.name]).await;
        let used = used.split("MiB").next().unwrap().trim();
        used.parse().unwrap()
    }
}

impl Drop for Container {
    fn drop(&mut self) {
        self.stop_serving();
        let mut remove = std::process::Command::new("docker");
        let _ = remove.args(["rm", "-fv", &self.name]).output();
    }
}

/// Someone who has a code. It stops when this is dropped.
pub struct SignIn(UnixStream);

impl SignIn {
    pub async fn end(mut self) -> Answer {
        let answer = timeout(PATIENCE, next(&mut self.0)).await;
        answer.expect("signing in takes too long").unwrap()
    }
}

/// The login in an answer that has to have one.
pub fn login(answer: Answer) -> Login {
    match answer {
        Answer::SignedIn { login } | Answer::Renewed { login } => login,
        other => panic!("{other:?}"),
    }
}

async fn serve(socket: PathBuf, github: GitHub) {
    // They end together with this.
    let mut connections = JoinSet::new();
    loop {
        while connections.try_join_next().is_some() {}
        if let Ok(mut stream) = UnixStream::connect(&socket).await
            && let Ok(Answer::Wants { host }) = ask(&mut stream, &Ask::Serve).await
        {
            let github = github.clone();
            connections.spawn(async move {
                if let Some(reached) = github.answer(stream).await {
                    assert_eq!(reached, host.name());
                }
            });
        } else {
            sleep(Duration::from_millis(50)).await;
        }
    }
}

async fn docker(arguments: &[&str]) -> String {
    let output = Command::new("docker").args(arguments).output().await;
    let output = output.unwrap();
    let said = [output.stdout, output.stderr].concat();
    let said = String::from_utf8_lossy(&said).into_owned();
    assert!(output.status.success(), "docker {arguments:?}: {said}");
    said
}

/// The settings of an installation as options for Docker.
fn flags() -> Vec<String> {
    let (_, github) = SETTINGS.split_once("\n  github:\n").unwrap();
    let (github, _) = github.split_once("\nnetworks:").unwrap();
    let mut flags = Vec::new();
    for line in github.lines() {
        let setting = line.strip_prefix("    ").unwrap_or_default();
        if setting.is_empty() || setting.starts_with('#') {
            continue;
        }
        let (name, value) = setting.split_once(':').unwrap();
        let value = value.trim();
        let flag = match name {
            // The tests have their own.
            "image" | "entrypoint" | "depends_on" | "restart" | "volumes" => continue,
            "read_only" => {
                assert_eq!(value, "true");
                flags.push("--read-only".into());
                continue;
            }
            "stop_grace_period" => "--stop-timeout",
            "network_mode" => "--network",
            "ipc" => "--ipc",
            "cap_drop" => "--cap-drop",
            "security_opt" => "--security-opt",
            "tmpfs" => "--tmpfs",
            "mem_limit" => "--memory",
            "memswap_limit" => "--memory-swap",
            "pids_limit" => "--pids-limit",
            other => panic!("the tests don't know {other}"),
        };
        let value = value.trim_matches(['[', ']', '"']);
        let value = if name == "stop_grace_period" {
            value.trim_end_matches('s')
        } else {
            value
        };
        flags.extend([flag.to_string(), value.to_string()]);
    }
    flags
}
