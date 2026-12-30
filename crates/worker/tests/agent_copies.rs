//! Trying another program on a copy of what an agent daemon has. The daemon itself doesn't run here.

mod support;

use std::{collections::HashMap, fs, sync::Arc, time::Duration};

use support::{PROXY, TestDocker, helpers, spec};
use swarm_worker::{
    agents::{self, copy},
    backend::{Backend, Spec},
    docker::Docker,
    links::{Authors, Links, Running},
    network::Network,
};
use tempfile::NamedTempFile;
use tokio::{
    sync::watch,
    time::{sleep, timeout},
};
use tracing::subscriber::DefaultGuard;

const PATIENCE: Duration = Duration::from_secs(60);
/// What a daemon leaves behind, with a login in each place that could have one.
const FILES: &str = "
    mkdir -p .swarm-daemon/chatgpt .swarm-daemon/starts .local/share/opencode/storage \
        .local/share/opencode/tool-output .swarm-claude
    printf one > .swarm-daemon/opencode.db; printf two > .swarm-daemon/opencode.db-wal
    printf kept > .local/share/opencode/storage/kept
    for place in .swarm-daemon/chatgpt/plan.json .swarm-daemon/starts/start.json \
        .local/share/opencode/tool-output/long .local/share/opencode/auth.json .swarm-claude/login
    do echo login > $place; done";
const LIST: &str = "find . -type f -exec sha256sum {} + | sort";

/// Works if it got what it needs, and nothing else. Changes all of it, like another OpenCode.
const WORKS: &str = r#"
import { appendFileSync, readdirSync, statSync } from "node:fs"
import { join } from "node:path"
const [, , action, home] = process.argv
const files = readdirSync(home, { recursive: true }).filter((one) => statSync(join(home, one)).isFile()).sort()
const expected = [".local/share/opencode/storage/kept", ".swarm-daemon/opencode.db", ".swarm-daemon/opencode.db-wal"]
console.error("Riley's conversation")
if (action !== "check" || String(files) !== String(expected)) {
  console.log(`failed: found ${action} ${files}`)
  process.exit(1)
}
for (const file of files) appendFileSync(join(home, file), "changed")
console.log("works")
"#;
/// Leaves something running that goes on changing the copy.
const HANGS: &str = r#"
import { spawn } from "node:child_process"
spawn("sh", ["-c", "while true; do date >> .swarm-copy/left; sleep 0.1; done"], { detached: true, stdio: "ignore" })
setInterval(() => {}, 1000)
"#;

struct Daemon {
    docker: TestDocker,
    id: String,
    links: Arc<Links>,
    _running: watch::Sender<HashMap<String, Running>>,
}

impl Daemon {
    async fn new() -> Self {
        let docker = TestDocker::new();
        let daemon = Spec {
            daemon: true,
            // The least that a daemon can have.
            cpu_millis: 1000,
            memory_mb: 1024,
            ..spec(agents::IMAGE)
        };
        docker.backend.create(&daemon).await.unwrap();
        let running = Running {
            owner: daemon.owner,
            backend: Arc::new(Docker::new(&docker.host, helpers())),
            agent: true,
            authors: Authors::default(),
            network: PROXY,
            ending: false,
        };
        let (sender, running) = watch::channel(HashMap::from([(daemon.id.clone(), running)]));
        Self {
            docker,
            id: daemon.id,
            links: Arc::new(Links::new(Arc::new(Network::new(100)), running)),
            _running: sender,
        }
    }

    async fn inside(&self, script: &str) -> String {
        let script = format!("cd /home/agent; {script}");
        self.docker.inside(&self.id, &script).await
    }

    async fn fits(&self, program: &str, longest: Duration) -> Result<(), String> {
        let fits = copy::fits(&self.links, &self.id, program.as_bytes(), longest);
        timeout(PATIENCE, fits).await.unwrap().unwrap()
    }
}

#[tokio::test]
async fn a_program_only_gets_a_copy_without_logins() {
    let daemon = Daemon::new().await;
    // Nothing is there yet, so nothing has to be tried.
    assert_eq!(daemon.fits("process.exit(1)", copy::LONGEST).await, Ok(()));
    assert_eq!(daemon.inside(LIST).await, "");

    assert_eq!(daemon.inside(FILES).await, "");
    let before = daemon.inside(LIST).await;
    assert_eq!(before.lines().count(), 8, "{before}");
    assert_eq!(daemon.fits(WORKS, copy::LONGEST).await, Ok(()));
    assert_eq!(daemon.inside(LIST).await, before);
}

#[tokio::test]
async fn a_program_that_cant_go_on_says_at_which_step_and_nothing_else() {
    const SILENT: &str = "Its check ended without saying why.";
    let (log, _logging) = log();
    let daemon = Daemon::new().await;
    daemon.inside(FILES).await;
    let before = daemon.inside(LIST).await;
    for (program, problem) in [
        (
            "console.log('start\\nfailed: go on with an\\u202e older session'); process.exit(1)",
            "go on with an older session",
        ),
        (
            "console.log('Buy a present for Alex'); console.error('For Alex: a present'); process.exit(7)",
            SILENT,
        ),
        ("process.kill(process.pid, 'SIGKILL')", SILENT),
    ] {
        let tried = daemon.fits(program, copy::LONGEST).await;
        assert_eq!(tried, Err(problem.into()));
        assert_eq!(daemon.inside(LIST).await, before);
    }
    let log = fs::read_to_string(log.path()).unwrap();
    assert!(
        log.contains("go on with an older session") && log.contains("code=7"),
        "{log}"
    );
    assert!(!log.contains("present"), "{log}");
}

/// Returns the file with all that this thread logs, for as long as the other one is there.
fn log() -> (NamedTempFile, DefaultGuard) {
    let file = NamedTempFile::new().unwrap();
    let log = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_writer(Arc::new(file.reopen().unwrap()));
    (file, tracing::subscriber::set_default(log.finish()))
}

#[tokio::test]
async fn a_copy_that_fails_leaves_nothing_behind() {
    let (log, _logging) = log();
    let daemon = Daemon::new().await;
    daemon.inside(FILES).await;
    let before = daemon.inside(LIST).await;
    let unreadable = ".local/share/opencode/storage/Alex";
    let make = format!("touch {unreadable}; chmod 0 {unreadable}");
    assert_eq!(daemon.inside(&make).await, "");
    let problem = daemon.fits(WORKS, copy::LONGEST).await.unwrap_err();
    assert!(problem.contains("couldn't make a copy"), "{problem}");
    daemon.inside(&format!("rm -f {unreadable}")).await;
    assert_eq!(daemon.inside(LIST).await, before);
    let log = fs::read_to_string(log.path()).unwrap();
    assert!(
        log.contains("Permission denied") && !log.contains("Alex"),
        "{log}"
    );
}

#[tokio::test]
async fn a_check_that_takes_too_long_leaves_nothing_behind() {
    let daemon = Daemon::new().await;
    daemon.inside(FILES).await;
    let before = daemon.inside(LIST).await;
    let tried = daemon.fits(HANGS, Duration::from_secs(5)).await;
    assert_eq!(tried, Err("The check took too long.".into()));
    assert_eq!(daemon.inside(LIST).await, before);
    assert_eq!(daemon.inside("pgrep -fl 'swarm-(next|copy)'").await, "");

    // Whoever waits for it can also go away in the middle, such as when the host locks.
    let (links, id) = (daemon.links.clone(), daemon.id.clone());
    let check = async move { copy::fits(&links, &id, HANGS.as_bytes(), copy::LONGEST).await };
    let check = tokio::spawn(check);
    let runs = async {
        while daemon.inside("ls .swarm-copy/left").await != ".swarm-copy/left" {
            sleep(Duration::from_millis(100)).await;
        }
    };
    timeout(PATIENCE, runs).await.unwrap();
    check.abort();
    copy::remove(&daemon.links, &daemon.id).await.unwrap();
    assert_eq!(daemon.inside(LIST).await, before);
}

#[tokio::test]
async fn without_room_for_a_copy_nothing_is_copied() {
    let daemon = Daemon::new().await;
    daemon.inside(FILES).await;
    // Takes no room itself, but a copy of it could.
    let grow = "truncate -s 8192G .swarm-daemon/opencode.db";
    assert_eq!(daemon.inside(grow).await, "");
    let size = "stat -c %s .swarm-daemon/opencode.db; ls -A";
    let before = daemon.inside(size).await;
    assert!(before.starts_with(&(8_u64 << 40).to_string()), "{before}");
    let problem = daemon.fits(WORKS, copy::LONGEST).await.unwrap_err();
    assert!(problem.contains("enough free disk space"), "{problem}");
    assert_eq!(daemon.inside(size).await, before);
}

/// With what the daemon's own OpenCode wrote, and a database that it can't use any more.
#[tokio::test]
async fn our_own_program_goes_on_with_a_copy_or_notices_that_it_cant() {
    let daemon = Daemon::new().await;
    let own = fs::read(helpers()[0].join("agent-daemon.mjs")).unwrap();
    let fits = async || {
        let fits = copy::fits(&daemon.links, &daemon.id, &own, copy::LONGEST);
        fits.await.unwrap()
    };
    // Its check leaves a whole database.
    agents::write(&daemon.links, &daemon.id, "/home/agent/own.mjs", &*own)
        .await
        .unwrap();
    let made = "node --single-threaded own.mjs check first 2>&1 | tail -1
        mv first/.swarm-daemon .";
    assert_eq!(daemon.inside(made).await, "works");
    let before = daemon.inside(LIST).await;
    assert_eq!(fits().await, Ok(()));
    assert_eq!(daemon.inside(LIST).await, before);

    let rename = r#"node -e 'const { DatabaseSync } = require("node:sqlite")
        const data = new DatabaseSync(".swarm-daemon/opencode.db")
        data.exec("ALTER TABLE session_message RENAME COLUMN data TO contents")' 2>/dev/null"#;
    assert_eq!(daemon.inside(rename).await, "");
    let problem = fits().await.unwrap_err();
    assert!(!problem.ends_with('.'), "it names no step: {problem}");
}
