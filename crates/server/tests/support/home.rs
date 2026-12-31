//! Everything that sandboxes need: people, a host and a machine.

use std::{fs, path::PathBuf, process::Stdio, time::Duration};

use reqwest::StatusCode;
use serde_json::{Value, json};
use tokio::{
    process::{Child, Command},
    time::{sleep, timeout},
};

use super::{
    Server, TestDatabase,
    backend::{on_qemu, sandboxes, virtual_machines, watchers},
    browser::{Browser, PASSWORD, add_machine, done, invite, set_access, set_up_with},
    commands::Running,
    left,
    worker::{TestHost, running_host},
};

/// How many sandboxes each person may have on a machine, and run at once.
pub fn shares(sandboxes: u32, running: u32) -> Value {
    json!({
        "maxSandboxes": null, "personSandboxes": sandboxes, "personRunning": running,
        "sandboxAgents": null
    })
}

/// These limits and no others. Without the rest, those would stay as they are.
pub fn only(limits: Value) -> Value {
    let names = ["maxRunning", "maxCpuMillis", "maxMemoryMb", "maxStorageMb"];
    names
        .into_iter()
        .map(|name| (name.to_owned(), limits[name].clone()))
        .collect()
}

/// Seconds. A worker gives its check of Docker's network 60 of them, and it needs many while Docker
/// has a lot to do.
pub const NETWORK_CHECK: u64 = 90;

/// Alex's host with a machine that Riley may use.
pub struct Home {
    pub database: TestDatabase,
    pub server: Server,
    pub alex: Browser,
    pub riley: Browser,
    pub host: String,
    pub worker_files: TestHost,
    pub worker: Child,
    /// Its settings, and how its users see it.
    pub settings: String,
    pub machine: String,
    server_settings: Vec<(String, String)>,
}

/// As if the server had been older until now, which couldn't let machines have a network. The rule for bots
/// needs that, and there is none here.
pub const BEFORE_NETWORKS: &str = "
    CREATE OR REPLACE VIEW runners AS
    SELECT machine_id, user_id FROM runner_grants WHERE user_id IS NOT NULL
    UNION
    SELECT g.machine_id, m.user_id FROM runner_grants g JOIN group_members m USING (group_id);
    ALTER TABLE sandboxes DROP COLUMN network, DROP COLUMN network_unknown;
    ALTER TABLE machines DROP COLUMN network;
    ALTER TABLE hosts DROP COLUMN tells_networks;
    DELETE FROM _sqlx_migrations WHERE version = 29";

/// Has the server look every second which agents work. Each look counts for so many seconds.
pub const COUNTS: &str = "SWARM_TEST_LONG_WORK";

impl Home {
    pub async fn new() -> Self {
        Self::with(&[]).await
    }

    /// With more settings for the worker.
    pub async fn with(settings: &[(&str, &str)]) -> Self {
        Self::with_both(settings, &[]).await
    }

    /// With more settings for the worker, and for the server.
    pub async fn with_both(settings: &[(&str, &str)], server: &[(&str, &str)]) -> Self {
        let own = |(name, value): &(&str, &str)| ((*name).into(), (*value).into());
        let mut home = Self::on(set_up_with(server).await, settings).await;
        home.server_settings = server.iter().map(own).collect();
        home
    }

    /// How long the agent of a session has worked, in seconds.
    pub async fn worked(&self, session: &str) -> i64 {
        let query = format!(
            "SELECT seconds::text FROM session_work WHERE session_id = '{}'",
            id(session)
        );
        self.database.text(&query).await.parse().unwrap()
    }

    pub async fn counts(&self, session: &str, why: &str) {
        let before = self.worked(session).await;
        let more = async {
            while self.worked(session).await < before + 2 {
                sleep(Duration::from_millis(200)).await;
            }
        };
        let more = timeout(Duration::from_secs(15), more).await;
        assert!(more.is_ok(), "it doesn't count {why}");
    }

    pub async fn rests(&self, session: &str, why: &str) {
        // One look may have begun before.
        sleep(Duration::from_millis(1500)).await;
        let before = self.worked(session).await;
        sleep(Duration::from_secs(4)).await;
        assert_eq!(self.worked(session).await, before, "it counts {why}");
    }

    /// On a server that Alex has set up.
    pub async fn on(
        (database, server, alex): (TestDatabase, Server, Browser),
        settings: &[(&str, &str)],
    ) -> Self {
        let (riley_path, riley) = invite(&server, &alex, "riley").await;
        let (host, worker_files, worker) = running_host(&server, &alex, "Tower", settings).await;
        let settings = add_machine(&alex, &host, "Linux containers", "linux").await;
        set_access(&alex, &settings, &riley_path, true).await;
        // By itself, that depends on how new the Docker here is.
        database.run("UPDATE machines SET root = 'on'").await;
        let machine = format!("/machines/{}", id(&settings));
        Self {
            database,
            server,
            alex,
            riley,
            host,
            worker_files,
            worker,
            settings,
            server_settings: Vec::new(),
            machine,
        }
    }

    pub async fn restart_server(&mut self) {
        self.server.process.kill().await.unwrap();
        self.start_server_again().await;
        self.alex.wait_until_online(&self.host, true).await;
    }

    pub async fn start_server_again(&mut self) {
        let settings = &self.server_settings;
        self.server.start_again(&self.database, settings).await;
    }

    /// Has everyone back on the server, which was restored and is closed.
    pub async fn open(&self) {
        done(self.alex.sign_in("alex", PASSWORD).await).await;
        done(self.alex.post("/open", Value::Null).await).await;
        done(self.riley.sign_in("riley", PASSWORD).await).await;
        self.alex.wait_until_online(&self.host, true).await;
    }

    pub async fn kill_worker(&mut self) {
        self.worker.kill().await.unwrap();
        self.alex.wait_until_online(&self.host, false).await;
    }

    pub async fn start_worker_again(&mut self) {
        (self.worker, self.worker_files.log) = self.worker_files.run_logged();
        self.alex.wait_until_online(&self.host, true).await;
    }

    pub async fn use_image(&self, image: &str) {
        self.use_image_for(&self.settings, image).await;
    }

    pub async fn use_image_for(&self, settings: &str, image: &str) {
        let sandboxes = sandboxes(image).await;
        let has_image = |host: &Value| {
            let mut backends = host["backends"].as_array().unwrap().iter();
            let backend = backends.find(|one| one["name"] == sandboxes["backend"]);
            let images = backend.unwrap()["images"].as_array().unwrap();
            // Containers can have any image.
            !on_qemu() || images.contains(&sandboxes["image"])
        };
        self.alex.wait_for(&self.host, has_image).await;
        // What everyone starts with is too little for most tests.
        let mut change = json!({ "sandboxes": sandboxes, "shares": shares(100, 100) });
        // Unless a test has chosen another one.
        if self.alex.json(settings).await["network"].is_null() {
            change["network"] = json!({ "network": "proxy" });
        }
        done(self.alex.patch(settings, change).await).await;
    }

    /// Once the host has found out whether it can. For one with SWARM_TEST_NETWORK_CHECK=on.
    pub async fn choose_normal_network(&self) {
        let name = if on_qemu() { "qemu" } else { "docker" };
        let can = |host: &Value| {
            let mut backends = host["backends"].as_array().unwrap().iter();
            let backend = backends.find(|one| one["name"] == name).unwrap();
            backend["networks"] == json!(["proxy", "normal"])
        };
        self.alex.wait_within(NETWORK_CHECK, &self.host, can).await;
        let change = json!({ "network": { "network": "normal" } });
        done(self.alex.patch(&self.settings, change).await).await;
    }

    pub async fn create(&self, name: &str) -> String {
        let sandboxes = format!("{}/sandboxes", self.machine);
        let body = json!({ "name": name });
        let added = done(self.riley.post(&sandboxes, body).await).await;
        format!("/sandboxes/{}", added["id"].as_str().unwrap())
    }

    pub async fn wait_until(&self, sandbox: &str, state: &str) -> Value {
        let is = |sandbox: &Value| sandbox["state"] == state;
        self.riley.wait_for(sandbox, is).await
    }

    pub async fn wait_until_gone(&self, sandbox: &str) {
        let list = format!("{}/sandboxes", self.machine);
        let gone = |list: &Value| !list.to_string().contains(id(sandbox));
        self.riley.wait_for(&list, gone).await;
    }

    /// The containers on this host, by any label.
    pub async fn containers(&self, label: &str) -> String {
        docker(&["ps", "-aq", "--filter", &format!("label={label}")]).await
    }

    pub async fn container(&self, sandbox: &str) -> String {
        let label = format!("swarm.sandbox={}", id(sandbox));
        self.containers(&label).await
    }

    /// Runs a script in Riley's sandbox and returns what it prints, whatever runs the
    /// sandbox. Waits for one that is only just back. The script has to end well.
    pub async fn inside(&self, sandbox: &str, script: &str) -> String {
        let path = format!("{sandbox}/commands");
        let answers = async {
            let body = json!({ "command": "true" });
            while self.riley.post(&path, body.clone()).await.status() != StatusCode::OK {
                sleep(Duration::from_millis(100)).await;
            }
        };
        timeout(Duration::from_secs(20), answers).await.unwrap();
        let command = Running::start(&self.riley, sandbox, script).await;
        let (output, errors, code) = command.ended().await;
        assert_eq!(code, 0, "{script} printed {output:?} and {errors:?}");
        if output.is_empty() {
            // Shows if the test fails, because it may have expected something.
            eprintln!("{script} ended with {code} and printed only {errors:?}");
        }
        output.trim().to_owned()
    }

    /// Waits until a program in a sandbox, the newest with this name, gets no further, because nobody takes
    /// what it says.
    pub async fn wait_until_stuck(&self, sandbox: &str, program: &str) {
        // How much it wrote, three times.
        let looks = format!(
            "wrote() {{ sed -n 's/^wchar: //p' /proc/$(pgrep -n -x {program})/io; }}; \
             first=$(wrote); sleep 1; second=$(wrote); sleep 1; echo \"$first $second $(wrote)\""
        );
        let is_stuck = async {
            loop {
                let wrote = self.inside(sandbox, &looks).await;
                let all: Vec<u64> = wrote
                    .split(' ')
                    .filter_map(|one| one.parse().ok())
                    .collect();
                if all.len() == 3 && all[0] > 0 && all.iter().all(|one| *one == all[0]) {
                    return;
                }
            }
        };
        let stuck = timeout(Duration::from_secs(60), is_stuck).await;
        stuck.expect("it goes on");
    }

    /// Whether anything of a sandbox is on the host.
    pub async fn exists(&self, sandbox: &str) -> bool {
        if on_qemu() {
            self.files(sandbox).exists()
        } else {
            !self.container(sandbox).await.is_empty()
        }
    }

    /// Asks the host itself, whatever the worker says.
    pub async fn is_running(&self, sandbox: &str) -> bool {
        if on_qemu() {
            !self.virtual_machines(sandbox).is_empty()
        } else {
            let label = format!("label=swarm.sandbox={}", id(sandbox));
            !docker(&["ps", "-q", "--filter", &label]).await.is_empty()
        }
    }

    pub async fn wait_until_ended(&self, sandbox: &str) {
        let ended = async {
            while self.is_running(sandbox).await {
                sleep(Duration::from_millis(100)).await;
            }
        };
        let ended = timeout(Duration::from_secs(20), ended).await;
        assert!(ended.is_ok(), "{sandbox} is still running");
    }

    /// Waits until nothing of a sandbox is left on the host.
    pub async fn wait_until_removed(&self, sandbox: &str) {
        let removed = async {
            while self.exists(sandbox).await {
                sleep(Duration::from_millis(50)).await;
            }
        };
        let removed = timeout(Duration::from_secs(20), removed).await;
        assert!(removed.is_ok(), "{sandbox} is still there");
    }

    /// Ends a sandbox while its worker is away, for example by restarting Docker.
    /// Virtual machines do that by themselves.
    pub async fn stop_without_worker(&self, sandbox: &str) {
        if !on_qemu() {
            docker(&["stop", "-t", "1", &self.container(sandbox).await]).await;
        }
        self.wait_until_ended(sandbox).await;
    }

    /// Deletes a running sandbox without asking its worker.
    pub async fn lose_sandbox(&self, sandbox: &str) {
        if on_qemu() {
            self.kill_sandbox(sandbox).await;
            fs::remove_dir_all(self.files(sandbox)).unwrap();
        } else {
            docker(&["rm", "-f", &self.container(sandbox).await]).await;
        }
    }

    /// Has the server forget something, as if it was newer than a backup that was restored.
    pub async fn forget(&self, table: &str, which: &str) {
        let tables = ["sandboxes", "agents", "hosts"];
        let triggers = |what: &str| {
            tables
                .map(|table| format!("ALTER TABLE {table} {what} TRIGGER USER;"))
                .concat()
        };
        let (off, on) = (triggers("DISABLE"), triggers("ENABLE"));
        let forget = format!("{off} DELETE FROM {table} WHERE {which}; {on}");
        self.database.run(&forget).await;
    }

    /// Leaves a sandbox on the host that never ran and that the server doesn't know. Returns
    /// its path.
    pub async fn add_unknown_sandbox(&self) -> String {
        let unknown = "/sandboxes/00000000-0000-4000-8000-000000000001";
        if on_qemu() {
            let folder = self.files(unknown);
            fs::create_dir(&folder).unwrap();
            let about =
                json!({ "owner": "x", "machine": "x", "cpu_millis": 500, "memory_mb": 192 });
            fs::write(folder.join("about.json"), about.to_string()).unwrap();
        } else {
            let label = |name: &str, value: &str| format!("--label=swarm.{name}={value}");
            let (host, sandbox) = (label("host", id(&self.host)), label("sandbox", id(unknown)));
            let (owner, machine) = (label("owner", "x"), label("machine", "x"));
            docker(&["create", &host, &sandbox, &owner, &machine, "alpine:3.20"]).await;
        }
        assert!(self.exists(unknown).await);
        unknown.into()
    }

    /// Ends every helper that serves a sandbox, but nothing else.
    pub async fn crash_helpers(&self, sandbox: &str) {
        let crash = "kill -9 $(pgrep -f '[h]elper serve')";
        if on_qemu() {
            // Nothing else leads there, so this ends too.
            let mut command = Running::start(&self.riley, sandbox, crash).await;
            assert_eq!(command.next().await.unwrap().0, "problem");
        } else {
            let container = self.container(sandbox).await;
            docker(&["exec", &container, "sh", "-c", crash]).await;
        }
    }

    /// Ends a sandbox the way a power cut does.
    pub async fn kill_sandbox(&self, sandbox: &str) {
        if on_qemu() {
            let machines = self.virtual_machines(sandbox);
            assert!(!machines.is_empty(), "{sandbox} has no virtual machine");
            for qemu in machines {
                let watcher = watcher_of(&qemu).expect("nothing watches over QEMU");
                let killed = Command::new("kill").args(["-9", &qemu, &watcher]).status();
                assert!(killed.await.unwrap().success());
            }
        } else {
            docker(&["kill", &self.container(sandbox).await]).await;
        }
    }

    /// Nothing in a paused sandbox goes on, and nothing in there answers.
    pub async fn pause_sandbox(&self, sandbox: &str, paused: bool) {
        if on_qemu() {
            let machines = self.virtual_machines(sandbox);
            assert!(!machines.is_empty(), "{sandbox} has no virtual machine");
            for qemu in machines {
                // This also pauses QEMU and lets it go on, for the limit on its processors.
                // So it has to be quiet first, or it could wake QEMU again.
                let watcher = watcher_of(&qemu).expect("nothing watches over QEMU");
                if paused {
                    pause(&watcher).await;
                    pause(&qemu).await;
                } else {
                    resume(&qemu);
                    resume(&watcher);
                }
            }
        } else {
            let action = if paused { "pause" } else { "unpause" };
            docker(&[action, &self.container(sandbox).await]).await;
        }
    }

    /// The virtual machines that run a sandbox, or all of them.
    pub fn virtual_machines(&self, sandbox: &str) -> Vec<String> {
        virtual_machines(&self.files(sandbox))
    }

    pub fn all_virtual_machines(&self) -> Vec<String> {
        virtual_machines(&self.all_files())
    }

    /// Where a virtual machine's files are.
    fn files(&self, sandbox: &str) -> PathBuf {
        self.all_files().join(id(sandbox))
    }

    pub fn all_files(&self) -> PathBuf {
        let all = self.worker_files.state.path().join("worker/qemu/sandboxes");
        all.join(id(&self.host))
    }

    /// Waits until this host has no sandbox or agent daemon that runs.
    pub async fn wait_until_nothing_runs(&self) {
        let running = format!("label=swarm.host={}", id(&self.host));
        let none = async {
            while !docker(&["ps", "-q", "--filter", &running]).await.is_empty()
                || !self.all_virtual_machines().is_empty()
                || !watchers(&self.all_files()).is_empty()
            {
                sleep(Duration::from_millis(100)).await;
            }
        };
        timeout(Duration::from_secs(20), none).await.unwrap();
    }
}

/// The worker's process that started this QEMU and enforces its limits.
fn watcher_of(qemu: &str) -> Option<String> {
    let (_, parent) = state_of(qemu)?;
    let command = fs::read_to_string(format!("/proc/{parent}/cmdline")).ok()?;
    (command.split('\0').nth(1) == Some("run-vm")).then_some(parent)
}

/// What a process does right now, as a letter, and its parent.
fn state_of(process: &str) -> Option<(char, String)> {
    let stat = fs::read_to_string(format!("/proc/{process}/stat")).ok()?;
    // The name comes first, in parentheses, and may itself contain anything.
    let (_, rest) = stat.rsplit_once(')')?;
    let mut fields = rest.split_whitespace();
    Some((fields.next()?.chars().next()?, fields.next()?.to_owned()))
}

/// Returns once the process does nothing any more, which can be after `kill` has ended.
async fn pause(process: &str) {
    assert!(send(process, "-STOP"), "can't pause {process}");
    let paused = async {
        while state_of(process).expect("it ended").0 != 'T' {
            sleep(Duration::from_millis(5)).await;
        }
    };
    timeout(Duration::from_secs(10), paused).await.unwrap();
}

/// Does nothing if the process has ended.
fn resume(process: &str) {
    send(process, "-CONT");
}

fn send(process: &str, signal: &str) -> bool {
    let mut kill = std::process::Command::new("kill");
    let sent = kill.args([signal, process]).stderr(Stdio::null()).status();
    sent.unwrap().success()
}

impl Drop for Home {
    fn drop(&mut self) {
        // A failed test says what its worker and its server were doing.
        if std::thread::panicking() {
            let log = without_secrets(&self.worker_files.log.text());
            eprintln!("The worker's log:\n{log}");
            let log = without_secrets(&self.server.log());
            eprintln!("The server's log:\n{log}");
        }
        // Stopped first, or it would make them again.
        let _ = self.worker.start_kill();
        // Paused ones would never notice, and stay after the test.
        for qemu in self.all_virtual_machines() {
            resume(&qemu);
            if let Some(watcher) = watcher_of(&qemu) {
                resume(&watcher);
            }
        }
        // Docker may still be making one that the worker asked for.
        std::thread::sleep(Duration::from_millis(200));
        left::remove_all(id(&self.host));
    }
}

/// A log to print where others may read it. The server prints links that let someone in, and a test
/// can fail because a key is in the log. The keys and logins here all look like one of these.
pub fn without_secrets(log: &str) -> String {
    let is_part = |one: char| one.is_ascii_alphanumeric() || "_-./".contains(one);
    let is_secret = |word: &str| {
        let starts = [
            "sk-",
            "ghu_",
            "ghr_",
            "gho_",
            "ghp_",
            "ghs_",
            "github_pat_",
            "eyJ",
        ];
        let has = ["setup/", "SECRET", "planted", "stand-in-"];
        starts.iter().any(|start| word.starts_with(start))
            || has.iter().any(|part| word.contains(part))
    };
    let log = log.replace(PASSWORD, "[removed]");
    let words = log.split_inclusive(|one| !is_part(one)).map(|word| {
        let (word, end) = match word.char_indices().next_back() {
            Some((at, last)) if !is_part(last) => word.split_at(at),
            _ => (word, ""),
        };
        if is_secret(word) {
            format!("[removed]{end}")
        } else {
            format!("{word}{end}")
        }
    });
    words.collect()
}

pub fn id(path: &str) -> &str {
    path.rsplit('/').next().unwrap()
}

pub async fn docker(args: &[&str]) -> String {
    let output = Command::new("docker").args(args).output().await.unwrap();
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}
