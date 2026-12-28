//! Programs for agent daemons, and what administrators do with them.

use std::{fs, io::Write, path::PathBuf, time::Duration};

use flate2::{Compression, write::GzEncoder};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tempfile::NamedTempFile;
use tokio::{
    process::Command,
    time::{sleep, timeout},
};

use super::{
    TestDatabase,
    browser::{Browser, done},
    home::id,
};

/// Where the server finds the program that it came with.
pub const SETTING: &str = "SWARM_AGENT_PROGRAM";
/// Seconds. A host fetches and checks a program first, or a daemon checks a copy of its files, and
/// Docker may have a lot to do meanwhile.
const CHANGES: u64 = 240;
/// While this file is there, the check of a copy fails with [`Program::stumbling`].
pub const STUMBLES: &str = "/home/agent/stumbles";
pub const STUMBLED: &str = "go on with an older session";

/// A program as the server's image has it.
pub struct Program {
    packed: NamedTempFile,
    /// Its checksum.
    pub sum: String,
    /// The version of OpenCode in it.
    pub open_code: String,
}

/// What a program says about itself in its first line, and the rest of it.
fn label(program: &[u8]) -> (Value, &[u8]) {
    let end = program.iter().position(|&byte| byte == b'\n').unwrap();
    let line = str::from_utf8(&program[..end]).unwrap();
    let label = line.strip_prefix("// swarm-agent ").unwrap();
    (serde_json::from_str(label).unwrap(), &program[end..])
}

impl Program {
    fn new(contents: &[u8]) -> Self {
        let mut packed = GzEncoder::new(NamedTempFile::new().unwrap(), Compression::fast());
        packed.write_all(contents).unwrap();
        let sum = Sha256::digest(contents);
        Self {
            packed: packed.finish().unwrap(),
            sum: sum.iter().map(|byte| format!("{byte:02x}")).collect(),
            open_code: label(contents).0["openCode"].as_str().unwrap().into(),
        }
    }

    /// The one that this project builds, which every worker comes with.
    fn built() -> Vec<u8> {
        let server = PathBuf::from(env!("CARGO_BIN_EXE_swarm-server"));
        fs::read(server.with_file_name("../sandbox/agent-daemon.mjs")).unwrap()
    }

    pub fn own() -> Self {
        Self::new(&Self::built())
    }

    /// The one with the older OpenCode, which `./check-update` builds, and what is in it.
    pub fn older() -> (Self, String) {
        let file = std::env::var("SWARM_OLDER_PROGRAM").expect("run this with ./check-update");
        let program = fs::read_to_string(file).unwrap();
        (Self::new(program.as_bytes()), program)
    }

    /// The same one, but it says that it was built from something else.
    pub fn newer() -> Self {
        Self::beginning_with("")
    }

    /// Works, except with the files of someone who has [`STUMBLES`].
    pub fn stumbling() -> Self {
        Self::beginning_with(&format!(
            "\nif (process.argv[2] === 'check'
                 && process.getBuiltinModule('node:fs').existsSync('{STUMBLES}')) {{
                 console.log('failed: {STUMBLED}')
                 process.exit(1)
             }}"
        ))
    }

    fn beginning_with(code: &str) -> Self {
        let own = Self::built();
        let (mut label, rest) = label(&own);
        label["source"] = "b".repeat(64).into();
        let line = format!("// swarm-agent {label}");
        Self::new(&[line.as_bytes(), code.as_bytes(), rest].concat())
    }

    /// Its value for [`SETTING`].
    pub fn file(&self) -> &str {
        self.packed.path().to_str().unwrap()
    }
}

/// Waits until administrators see this about a host.
pub async fn shows(alex: &Browser, host: &str, is: impl Fn(&Value) -> bool) -> Value {
    let find = |all: &Value| {
        let mut hosts = all["hosts"].as_array().unwrap().iter();
        hosts.find(|one| one["id"] == id(host)).cloned().unwrap()
    };
    let is = |all: &Value| is(&find(all));
    find(&alex.wait_within(CHANGES, "/programs", is).await)
}

pub async fn is_ready(alex: &Browser, host: &str) {
    shows(alex, host, |host| host["state"] == "ready").await;
}

/// Has all hosts use the program that the server came with.
pub async fn update(alex: &Browser) {
    let shown = alex.json("/programs").await;
    let choice = json!({ "program": shown["program"], "mark": shown["mark"] });
    done(alex.post("/programs/use", choice).await).await;
}

/// Waits until no daemon on a host has to change any more.
pub async fn is_updated(alex: &Browser, host: &str) {
    shows(alex, host, |host| host["state"] == "current").await;
}

pub async fn go_back(alex: &Browser) {
    let mark = alex.json("/programs").await["mark"].take();
    done(alex.post("/programs/back", json!({ "mark": mark })).await).await;
}

pub async fn is_back(alex: &Browser, host: &str) {
    let is = |host: &Value| host["chosen"] == false && host["change"].is_null();
    shows(alex, host, is).await;
}

/// Waits until every daemon on a host really has this program, and says so. They have to run.
pub async fn all_run(database: &TestDatabase, host: &str, program: &Program) {
    let known = format!(
        "SELECT coalesce(string_agg(DISTINCT encode(program, 'hex'), ' '), '') FROM agents
         WHERE host_id = '{}'",
        id(host)
    );
    // Not with `docker` of `home.rs`, because a container can be gone by then.
    let script = format!(
        "for one in $(docker ps -q --filter label=swarm.host={} --filter ancestor=node:24-alpine)
         do docker exec $one sha256sum /home/agent/.swarm-daemon.mjs; done | cut -c1-64 | sort -u",
        id(host)
    );
    let mut last = (String::new(), String::new());
    let run = async {
        loop {
            let found = Command::new("sh").args(["-c", &script]).output().await;
            let found = String::from_utf8(found.unwrap().stdout).unwrap();
            last = (database.text(&known).await, found.trim().into());
            if last == (program.sum.clone(), program.sum.clone()) {
                return;
            }
            sleep(Duration::from_millis(200)).await;
        }
    };
    let run = timeout(Duration::from_secs(20), run).await;
    assert!(run.is_ok(), "told and found: {last:?}, not {}", program.sum);
}
