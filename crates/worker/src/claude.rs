//! Gets Claude Code for the agent daemons of people who use their own Claude plan. It comes
//! straight from Anthropic, unchanged, and only once the first person here wants to sign in.
//! Neither Claude Code nor the package that talks to it is part of this project,
//! because their licenses don't let anyone else pass them on.

use std::{
    collections::HashMap,
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use anyhow::{Context, bail};
use flate2::read::GzDecoder;
use sha2::{Digest, Sha256};
use swarm_protocol::v1::{ClaudeCode, Sandbox, Sandboxes};
use tokio::{
    fs::File,
    io::AsyncWriteExt,
    sync::watch,
    time::{sleep, timeout},
};

use crate::backend::System;

/// The one that the version of OpenCode in `agent/package.json` expects. Change both together.
const VERSION: &str = "2.1.301";
const SOURCE: &str = "https://downloads.claude.ai/claude-code-releases";

/// Its name for a system, and the checksum. From the release's own `manifest.json`.
const fn program(system: System) -> (&'static str, &'static str) {
    match (system, cfg!(target_arch = "x86_64")) {
        // For Alpine Linux, like the daemon's image.
        (System::Linux, true) => (
            "linux-x64-musl",
            "081a7219cf075e5c5d2a39796517ae2fa06610d99f3498e7ee5c577f0da687fa",
        ),
        (System::Linux, false) => (
            "linux-arm64-musl",
            "d0a6b24d157d061cd5c406eb4b8f3d4016b646c8802b47babd3625c636e4433d",
        ),
        (System::MacOs, true) => (
            "darwin-x64",
            "3439427bfce962fddcf557c5a058ca914fa63e06fee894f8e12a3f10e04d1871",
        ),
        (System::MacOs, false) => (
            "darwin-arm64",
            "1f04c69e1c24e4d0a716a863af0aad8fc64d49a499334c29701f073700276b99",
        ),
    }
}

/// Anthropic's package for programs that use Claude Code. Needs exactly that version of it.
const PACKAGE: &str =
    "https://registry.npmjs.org/@anthropic-ai/claude-agent-sdk/-/claude-agent-sdk-0.3.301.tgz";
const PACKAGE_SUM: &str = "1cf0f6a61294cb7edd3ef2682828139ba999f7dd263e46d75d4135ddd3a55b05";
/// The only file of it that the daemon needs.
const PART: &str = "package/sdk.mjs";

const LARGEST: u64 = 512 << 20;
/// Without any progress.
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(60);
/// Whatever people do, so that they can't keep the host busy with this.
const SHORTEST_PAUSE: Duration = Duration::from_secs(30);
/// Each pause is twice as long as the last, up to this, while nobody new asks.
const LONGEST_PAUSE: Duration = Duration::from_secs(60 * 60);
/// In percent, between what people hear of it.
const STEP: u32 = 5;

/// A file for the daemon, and its checksum.
#[derive(Clone)]
pub struct Checked {
    pub path: PathBuf,
    pub sum: String,
}

/// Both files for one system.
#[derive(Clone)]
pub struct Files {
    pub package: Checked,
    pub program: Checked,
}

/// Those that are here. A Mac can have daemons in containers and in accounts, which need another program.
type Here = HashMap<System, Files>;

/// Where the program comes from.
#[derive(Default)]
pub struct Source {
    /// The address and checksum of another one, for every system.
    stand_in: Option<(String, String)>,
}

impl Source {
    /// Goes by where the daemons run, which isn't always what the worker runs on.
    fn of(&self, system: System) -> (String, String) {
        self.stand_in.clone().unwrap_or_else(|| {
            let (system, sum) = program(system);
            let address = format!("{SOURCE}/{VERSION}/{system}/claude");
            (address, sum.into())
        })
    }

    /// Lets tests of the whole swarm use a program of their own. Takes its address and
    /// checksum. Never part of a release.
    #[cfg(debug_assertions)]
    pub fn or_stand_in(self, setting: Option<String>) -> Self {
        let setting = setting.unwrap_or_default();
        match setting.split_once(' ') {
            Some((address, sum)) => Self {
                stand_in: Some((address.into(), sum.into())),
            },
            None => self,
        }
    }
}

/// The sandboxes of daemons that need it, and what they run on. Each number changes when their owner asks
/// for it, and is 0 while they don't.
type Wanted = HashMap<String, (System, i64)>;

/// Whether anyone asked who didn't before.
fn has_new(now: &Wanted, before: &Wanted) -> bool {
    now.iter()
        .any(|(agent, asked)| asked.1 != 0 && before.get(agent) != Some(asked))
}

/// The systems that need files which aren't here yet.
fn missing(wanted: &Wanted, here: &Here) -> Vec<System> {
    let systems = [System::Linux, System::MacOs].into_iter();
    let wanted = |system: &System| wanted.values().any(|(one, _)| one == system);
    systems
        .filter(|one| wanted(one) && !here.contains_key(one))
        .collect()
}

pub struct Claude {
    folder: PathBuf,
    source: Source,
    /// Between two tries, the shortest and the longest.
    pauses: (Duration, Duration),
    wanted: watch::Sender<Wanted>,
    files: watch::Sender<Here>,
    state: watch::Sender<ClaudeCode>,
}

impl Claude {
    pub fn new(folder: PathBuf, source: Source) -> Arc<Self> {
        Self::with_pauses(folder, source, (SHORTEST_PAUSE, LONGEST_PAUSE))
    }

    /// For tests, which can't wait that long.
    pub fn with_pauses(folder: PathBuf, source: Source, pauses: (Duration, Duration)) -> Arc<Self> {
        Arc::new(Self {
            folder,
            source,
            pauses,
            wanted: watch::Sender::default(),
            files: watch::Sender::default(),
            state: watch::Sender::default(),
        })
    }

    /// `runs_on` says which system a daemon runs on, if it can run here.
    pub fn want(&self, list: &Sandboxes, runs_on: impl Fn(&Sandbox) -> Option<System>) {
        let agents = list.sandboxes.iter().filter_map(|sandbox| {
            let agent = sandbox.agent.as_ref().filter(|agent| agent.claude)?;
            Some((sandbox.id.clone(), (runs_on(sandbox)?, agent.claude_asked)))
        });
        let new = agents.collect();
        self.wanted.send_if_modified(|old| {
            let changed = *old != new;
            *old = new;
            changed
        });
    }

    /// What people who want to sign in see of it.
    pub fn state(&self) -> watch::Receiver<ClaudeCode> {
        self.state.subscribe()
    }

    /// Returns once this daemon needs the files and they are here.
    pub async fn files_for(&self, agent: &str) -> Files {
        let mut wanted = self.wanted.subscribe();
        let mut files = self.files.subscribe();
        // Neither ever closes, because this has the other end.
        let _ = wanted.wait_for(|wanted| wanted.contains_key(agent)).await;
        loop {
            let system = wanted.borrow().get(agent).map(|(system, _)| *system);
            if let Some(files) =
                system.and_then(|system| files.borrow_and_update().get(&system).cloned())
            {
                return files;
            }
            tokio::select! {
                _ = files.changed() => {}
                _ = wanted.changed() => {}
            }
        }
    }

    /// Downloads both once they are wanted. Has to run in the background.
    pub async fn keep(self: Arc<Self>) {
        let mut wanted = self.wanted.subscribe();
        let (shortest, longest) = self.pauses;
        let mut pause = shortest;
        let mut before = Wanted::new();
        loop {
            let here = self.files.borrow().clone();
            let missing = match wanted.wait_for(|now| !missing(now, &here).is_empty()).await {
                Ok(now) => missing(&now, &here),
                Err(_) => return,
            };
            self.state.send_replace(ClaudeCode::default());
            match self.prepare(&missing).await {
                Ok(files) => {
                    self.files.send_modify(|here| here.extend(files));
                    self.state.send_replace(ClaudeCode {
                        ready: true,
                        ..Default::default()
                    });
                }
                Err(error) => {
                    let problem = format!("{error:#}");
                    tracing::warn!(problem, "can't get Claude Code");
                    self.state.send_replace(ClaudeCode {
                        problem,
                        ..Default::default()
                    });
                    // Those who asked until now, also during this try, hear that it failed.
                    let now = wanted.borrow().clone();
                    if has_new(&now, &before) {
                        pause = shortest;
                    }
                    before = now;
                    sleep(shortest).await;
                    let new = wanted.wait_for(|now| has_new(now, &before));
                    let _ = timeout(pause - shortest, new).await;
                    pause = (pause * 2).min(longest);
                }
            }
        }
    }

    async fn prepare(&self, systems: &[System]) -> anyhow::Result<Here> {
        let folder = self.folder.join(VERSION);
        remove_others(&folder)?;
        fs::create_dir_all(&folder)?;
        let archive = Checked {
            path: folder.join("package.tgz"),
            sum: PACKAGE_SUM.into(),
        };
        get(PACKAGE, &archive, |_| {}).await?;
        // Almost all of it.
        let arrived = |percent: u32| {
            self.state.send_if_modified(|state| {
                let tell = percent >= state.percent + STEP;
                if tell {
                    state.percent = percent;
                }
                tell
            });
        };
        let path = folder.join("sdk.mjs");
        let package =
            unpack(&archive.path, PART, &path).context("Anthropic's package is damaged")?;
        let mut all = Here::new();
        for &system in systems {
            let (address, sum) = self.source.of(system);
            let name = match system {
                System::Linux => "claude",
                System::MacOs => "claude-macos",
            };
            let path = folder.join(name);
            let program = Checked { path, sum };
            get(&address, &program, arrived).await?;
            let package = package.clone();
            all.insert(system, Files { package, program });
        }
        Ok(all)
    }
}

/// Writes one file of an archive, which was checked as a whole.
pub fn unpack(archive: &Path, part: &str, to: &Path) -> anyhow::Result<Checked> {
    let mut archive = tar::Archive::new(GzDecoder::new(fs::File::open(archive)?));
    for entry in archive.entries()? {
        let mut entry = entry?;
        if entry.path()?.as_ref() == Path::new(part) {
            let mut contents = Vec::new();
            entry.read_to_end(&mut contents)?;
            fs::write(to, &contents)?;
            return Ok(Checked {
                path: to.into(),
                sum: hex(&Sha256::digest(&contents)),
            });
        }
    }
    bail!("{part} is missing");
}

/// Removes the folders of older versions next to this one, because each is large. Files stay: the Finder leaves
/// one in each folder that somebody opens.
pub fn remove_others(folder: &Path) -> io::Result<()> {
    let around = folder.parent().map(fs::read_dir);
    for entry in around.into_iter().flatten().flatten().flatten() {
        if entry.path() != folder && entry.file_type()?.is_dir() {
            fs::remove_dir_all(entry.path())?;
        }
    }
    Ok(())
}

/// Downloads a file, unless it is already here.
pub async fn get(
    address: &str,
    file: &Checked,
    arrived: impl Fn(u32) + Send,
) -> anyhow::Result<()> {
    if is_here(file).await? {
        return Ok(());
    }
    tracing::info!(address, "downloading for agents");
    let client = reqwest::Client::builder()
        // Only a stand-in comes from elsewhere.
        .https_only(!cfg!(debug_assertions))
        .read_timeout(DOWNLOAD_TIMEOUT)
        .build()?;
    let part = file.path.with_extension("part");
    let fetch = async {
        let mut answer = client.get(address).send().await?.error_for_status()?;
        let whole = answer.content_length().unwrap_or(u64::MAX).max(1);
        let mut to = File::create(&part).await?;
        let (mut sum, mut size) = (Sha256::new(), 0);
        while let Some(bytes) = answer.chunk().await? {
            size += bytes.len() as u64;
            if size > LARGEST {
                bail!("it is too large");
            }
            sum.update(&bytes);
            to.write_all(&bytes).await?;
            arrived((size * 100 / whole).min(100) as u32);
        }
        to.sync_all().await?;
        let (found, expected) = (hex(&sum.finalize()), &file.sum);
        if found != *expected {
            bail!("it isn't the expected file. Its SHA-256 is {found} instead of {expected}");
        }
        Ok(fs::rename(&part, &file.path)?)
    };
    let result = fetch.await;
    if result.is_err() {
        let _ = fs::remove_file(&part);
    }
    result.with_context(|| format!("can't download {address}"))
}

/// Checked again each time the worker starts, since other programs may have changed it.
async fn is_here(file: &Checked) -> anyhow::Result<bool> {
    let Checked { path, sum } = file.clone();
    let check = move || {
        let Ok(mut file) = fs::File::open(path) else {
            return false;
        };
        let (mut found, mut part) = (Sha256::new(), vec![0; 1 << 20]);
        while let Ok(length @ 1..) = file.read(&mut part) {
            found.update(&part[..length]);
        }
        hex(&found.finalize()) == sum
    };
    Ok(tokio::task::spawn_blocking(check).await?)
}

fn hex(sum: &[u8]) -> String {
    sum.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_system_gets_its_own_program() {
        let source = Source::default();
        let [linux, macos] = [System::Linux, System::MacOs].map(|system| source.of(system));
        assert!(linux.0.contains("/linux-") && linux.0.ends_with("-musl/claude"));
        assert!(macos.0.contains("/darwin-"));
        assert_ne!(linux.1, macos.1);
    }

    #[test]
    fn only_folders_of_older_versions_go() {
        let around = tempfile::tempdir().unwrap();
        let folder = around.path().join("2");
        // On a new host, nothing is there yet.
        remove_others(&around.path().join("none/2")).unwrap();
        for name in ["1/bin", "2/bin"] {
            fs::create_dir_all(around.path().join(name)).unwrap();
        }
        for name in [".DS_Store", "1/.DS_Store"] {
            fs::write(around.path().join(name), "").unwrap();
        }
        remove_others(&folder).unwrap();
        assert!(folder.join("bin").exists());
        assert!(around.path().join(".DS_Store").exists());
        assert!(!around.path().join("1").exists());
    }

    #[test]
    fn a_program_comes_for_each_system_that_has_daemons() {
        let file = |name: &str| Checked {
            path: name.into(),
            sum: String::new(),
        };
        let files = Files {
            package: file("sdk.mjs"),
            program: file("claude"),
        };
        let mut wanted = Wanted::from([("one".into(), (System::Linux, 0))]);
        assert_eq!(missing(&wanted, &Here::new()), [System::Linux]);
        let here = Here::from([(System::Linux, files)]);
        assert_eq!(missing(&wanted, &here), []);
        wanted.insert("two".into(), (System::MacOs, 0));
        assert_eq!(missing(&wanted, &here), [System::MacOs]);
    }
}
