//! A container that builds one version after the other, as a test wants it. Each step of it is in
//! `builder.rs`.

use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use flate2::{Compression, write::GzEncoder};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use swarm_protocol::PROTOCOL_VERSION;
use tempfile::TempDir;
use tokio::{net::UnixStream, task::JoinSet, time::sleep};

use super::{
    builder::{PARTS, StandIn},
    registry,
};

/// Where the server listens for it.
pub const SETTING: &str = "SWARM_BUILDER";
const SOON: Duration = Duration::from_millis(20);

pub struct Building {
    folder: TempDir,
    wanted: Arc<Mutex<Wanted>>,
    _running: JoinSet<()>,
}

#[derive(Default)]
struct Wanted {
    /// Such as `{ "failed": ["claude"], "hold": "sandbox" }`.
    does: Value,
    /// Whether it doesn't start again.
    is_gone: bool,
    /// Of the program that came with the server.
    source: String,
}

impl Building {
    pub fn start() -> Self {
        let folder = TempDir::new().unwrap();
        let wanted = Arc::<Mutex<Wanted>>::default();
        let (at, does) = (folder.path().to_owned(), wanted.clone());
        let mut running = JoinSet::new();
        running.spawn(async move {
            loop {
                let is_gone = does.lock().unwrap().is_gone;
                if !is_gone && UnixStream::connect(at.join("socket")).await.is_ok() {
                    // The server can end at any moment, and then this one only starts again.
                    let _ = tokio::spawn(live(at.clone(), does.clone())).await;
                }
                sleep(SOON).await;
            }
        });
        Self {
            folder,
            wanted,
            _running: running,
        }
    }

    pub fn setting(&self) -> String {
        let socket = self.folder.path().join("socket");
        socket.to_str().unwrap().into()
    }

    /// Which parts fail, and in which one it waits. Also counts for a version that it builds already.
    pub fn does(&self, what: Value) {
        self.wanted.lock().unwrap().does = what;
    }

    /// Doesn't start again after the version that it builds now.
    pub fn stays_away(&self) {
        self.wanted.lock().unwrap().is_gone = true;
    }

    /// Belongs to the server that came with a program with this label.
    pub fn fits(&self, label: &str) {
        let label: Value = serde_json::from_str(label).unwrap();
        self.wanted.lock().unwrap().source = label["source"].as_str().unwrap().into();
    }

    /// Hands in a program with this version from now on. Returns its checksum.
    pub fn hands_in(&self, version: &str, goes_back_to: &str) -> String {
        let source = Sha256::digest(format!("{version} {goes_back_to}"));
        self.hands_in_with(&label(version, &[goes_back_to], &hex(&source)))
    }

    /// The same with any label.
    pub fn hands_in_with(&self, label: &str) -> String {
        write_program(&self.folder.path().join("program.gz"), label)
    }
}

/// From its start until it has built one version.
async fn live(folder: PathBuf, wanted: Arc<Mutex<Wanted>>) {
    let source = wanted.lock().unwrap().source.clone();
    let connected = StandIn::connect(folder.join("socket"), &source).await;
    let Ok(mut container) = connected else {
        return;
    };
    let Some(version) = container.job().await else {
        return;
    };
    let does = |what: &str| wanted.lock().unwrap().does[what].clone();
    for part in PARTS {
        assert_eq!(container.part(part, "running").await, 204);
        while does("hold") == part {
            tokio::select! {
                // Someone stopped it, or the server has ended.
                _ = container.job() => return,
                () = sleep(SOON) => {}
            }
        }
        let failed = does("failed")
            .as_array()
            .is_some_and(|all| all.contains(&json!(part)));
        if !failed && part == "packages" {
            assert_eq!(container.choose(&registry::lock(&version)).await, 204);
        }
        if !failed && part == "fits" {
            let program = fs::read(folder.join("program.gz")).unwrap();
            assert_eq!(container.post("program", program).await.0, 204);
        }
        let state = if failed { "failed" } else { "passed" };
        assert_eq!(container.part(part, state).await, 204);
        if failed && !["claude", "chatgpt"].contains(&part) {
            return;
        }
    }
}

/// What a program says about itself.
pub fn label(version: &str, goes_back_to: &[&str], source: &str) -> String {
    json!({ "openCode": version, "protocol": PROTOCOL_VERSION, "oldestWorker": 42,
        "goesBackTo": goes_back_to, "source": source })
    .to_string()
}

/// Writes a program that has nothing but its label. Returns its checksum.
pub fn write_program(file: &Path, label: &str) -> String {
    let contents = format!("// swarm-agent {label}\n");
    let mut packed = GzEncoder::new(Vec::new(), Compression::fast());
    packed.write_all(contents.as_bytes()).unwrap();
    fs::write(file, packed.finish().unwrap()).unwrap();
    hex(&Sha256::digest(&contents))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
