//! The real program with root rights, in a container of its own. A small script stands in for
//! systemd: it listens, and starts the program for each connection.
#![cfg(target_os = "linux")]

use std::{
    env::consts::ARCH,
    hash::{DefaultHasher, Hash, Hasher},
    io::Write,
    path::Path,
    process::{Command, Stdio, id},
    sync::atomic::{AtomicU32, Ordering},
    time::{Duration, Instant},
};

const DOCKERFILE: &str = include_str!("computer.Dockerfile");
const WORKER: u32 = 1500;
/// Of an ordinary person on the computer.
const RILEY: u32 = 1501;
const SETTINGS: &str = "worker = 1500\nfolder = /var/lib/swarm-sandboxes\nmost-accounts = 5\n";

/// Ends when dropped.
struct Computer(String);

impl Computer {
    fn new(options: &[&str]) -> Self {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let count = COUNT.fetch_add(1, Ordering::Relaxed);
        let computer = Self(format!("swarm-test-accounts-{}-{count}", id()));
        let image = image();
        let start = ["run", "-d", "--rm", "--init", "--network=none", "--name"];
        let program = [
            "sh",
            "-c",
            "echo /accounts > /program; exec timeout 900 perl /listen",
        ];
        docker(&[&start[..], &[&computer.0], options, &[&image], &program].concat());
        let built = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(format!("../../target/sandbox/swarm-accounts-{ARCH}"));
        let into = format!("{}:/accounts", computer.0);
        docker(&["cp", built.to_str().expect("a plain path"), &into]);
        computer.write("/etc/swarm-accounts.conf", SETTINGS);
        computer.root("until [ -S /run/swarm ]; do sleep 0.05; done");
        computer
    }

    /// Returns what it printed, also if it failed.
    fn run(&self, user: u32, script: &str) -> String {
        let user = format!("--user={user}:{user}");
        let mut command = Command::new("docker");
        let command = command.args(["exec", &user, &self.0, "timeout", "300", "sh", "-c", script]);
        let done = command.output().unwrap();
        String::from_utf8(done.stdout).unwrap() + &String::from_utf8_lossy(&done.stderr)
    }

    fn root(&self, script: &str) -> String {
        self.run(0, script)
    }

    fn write(&self, path: &str, text: &str) {
        assert_eq!(self.root(&format!("cat > {path} <<'END'\n{text}\nEND")), "");
    }

    fn ask_as(&self, user: u32, request: &str) -> String {
        self.run(user, &format!("perl /ask '{request}'"))
    }

    fn ask(&self, request: &str) -> String {
        self.ask_as(WORKER, request)
    }

    #[track_caller]
    fn refuses(&self, request: &str, reason: &str) {
        let answer = self.ask(request);
        let expected = answer.starts_with("1 problem ") && answer.contains(reason);
        assert!(expected, "{request}: {answer}");
        assert_eq!(answer.lines().count(), 1, "{answer}");
    }
}

impl Drop for Computer {
    fn drop(&mut self) {
        let _ = Command::new("docker").args(["rm", "-fv", &self.0]).output();
    }
}

fn docker(arguments: &[&str]) {
    let done = Command::new("docker").args(arguments).output().unwrap();
    assert!(done.status.success(), "{arguments:?}: {done:?}");
}

/// Its name says what it was made from, because another version of this project may make its own at
/// the same time.
fn image() -> String {
    let mut version = DefaultHasher::new();
    DOCKERFILE.hash(&mut version);
    let name = format!("swarm-test-accounts:{:016x}", version.finish());
    let mut build = Command::new("docker")
        .args(["build", "-q", "-t", &name, "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let mut file = build.stdin.take().unwrap();
    file.write_all(DOCKERFILE.as_bytes()).unwrap();
    drop(file);
    assert!(build.wait().unwrap().success());
    name
}

#[test]
fn only_the_worker_may_ask() {
    let computer = Computer::new(&[]);
    assert_eq!(computer.ask("1 list"), "1 ok\n");
    for other in [0, RILEY] {
        let answer = computer.ask_as(other, "1 list");
        assert_eq!(answer, "1 problem Only the worker may ask.\n");
    }
    // Nor does it work for somebody who starts it, without a connection or without root rights.
    let answer = computer.root("echo '1 list' | /accounts 2>&1");
    assert!(answer.contains("Can't tell who asks"), "{answer}");
    let answer = computer.run(WORKER, "/accounts 2>&1 < /dev/null");
    assert!(answer.contains("needs root rights"), "{answer}");
}

#[test]
fn requests_have_limits() {
    let computer = Computer::new(&[]);
    computer.refuses("1 shell id", "doesn't know this request");
    computer.refuses("2 list", "speaks version 1");
    computer.refuses(&"x".repeat(100_000), "too long");
    let start = Instant::now();
    let answer = computer.run(WORKER, "perl /ask '1 list' open");
    assert_eq!(answer, "1 problem The request took too long.\n");
    assert!(start.elapsed() < Duration::from_secs(15));
}

#[test]
fn only_root_changes_the_settings() {
    let computer = Computer::new(&[]);
    let file = "/etc/swarm-accounts.conf";
    computer.root(&format!("chown {WORKER} {file}"));
    computer.refuses("1 list", "only root can change");
    computer.root(&format!("chown 0 {file}; chmod 666 {file}"));
    computer.refuses("1 list", "only root can change");
    computer.root(&format!("mv {file} /x; chmod 644 /x; ln -s /x {file}"));
    computer.refuses("1 list", "Can't read");
    computer.root(&format!(
        "mv /x {file}; mkdir -m 777 /var/lib/swarm-accounts"
    ));
    computer.refuses("1 list", "only root can open");
}
