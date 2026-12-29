//! What a host keeps between runs. Its private key never leaves this folder.

use std::{
    fs::{self, DirBuilder, File, OpenOptions, TryLockError},
    io::{ErrorKind, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
};

use anyhow::{Context, bail};
use ed25519_dalek::SigningKey;
use serde::{Deserialize, Serialize};
use url::Url;

const KEY: &str = "key";
const SETTINGS: &str = "settings.json";
/// Holds a new identity until the server accepts it.
const JOINING: &str = "joining";
/// For `oc-swarm update`, which brings a host to the version of its server.
const SERVER_VERSION: &str = "server-version";

pub struct State {
    pub key: SigningKey,
    pub settings: Settings,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Settings {
    pub server: Url,
    /// Certificates to trust besides the public authorities, as PEM text.
    pub trusted: Option<String>,
    /// Recognizes a server that made its certificate itself. No other one is accepted then.
    #[serde(default)]
    pub fingerprint: Option<String>,
    /// The server's ID for this host. Missing until it has joined.
    pub host_id: Option<String>,
    /// What it was before it joined again, as long as something may be left of that.
    #[serde(default)]
    pub earlier_host_ids: Vec<String>,
}

impl State {
    pub fn load(folder: &Path) -> anyhow::Result<Self> {
        if !folder.join(KEY).exists() {
            bail!("this host hasn't joined a swarm yet. Run: swarm-worker join <server address>");
        }
        let settings = read_private(&folder.join(SETTINGS))?;
        let settings = serde_json::from_slice(&settings).context("settings.json is damaged")?;
        let key = read_private(&folder.join(KEY))?;
        let key: [u8; 32] = key.try_into().ok().context("the key file is damaged")?;
        Ok(Self {
            key: SigningKey::from_bytes(&key),
            settings,
        })
    }

    fn save(&self, folder: &Path) -> anyhow::Result<()> {
        write_private(&folder.join(SETTINGS), &serde_json::to_vec(&self.settings)?)?;
        write_private(&folder.join(KEY), &self.key.to_bytes())
    }
}

/// The same server is somewhere else now.
pub fn move_server(folder: &Path, server: &Url, fingerprint: Option<String>) -> anyhow::Result<()> {
    let mut state = State::load(folder)?;
    state.settings.server = server.clone();
    state.settings.fingerprint = fingerprint;
    state.save(folder)
}

/// Keeps which version the server has. Whoever reads it has to check it, because the server said so.
pub fn note_server_version(folder: &Path, version: &str) -> anyhow::Result<()> {
    let path = folder.join(SERVER_VERSION);
    if fs::read(&path).unwrap_or_default() == version.as_bytes() {
        return Ok(());
    }
    if version.is_empty() {
        return Ok(fs::remove_file(path)?);
    }
    write_private(&path, version.as_bytes())
}

/// Nothing is left of an earlier host any more.
pub fn forget_earlier(folder: &Path, host_id: &str) -> anyhow::Result<()> {
    let mut state = State::load(folder)?;
    let earlier = &mut state.settings.earlier_host_ids;
    earlier.retain(|id| id != host_id);
    state.save(folder)
}

impl Settings {
    /// Of a server that this computer hasn't joined.
    pub fn new(
        server: Url,
        ca_file: Option<&Path>,
        fingerprint: Option<String>,
    ) -> anyhow::Result<Self> {
        let trusted = ca_file
            .map(|path| {
                fs::read_to_string(path).with_context(|| format!("can't read {}", path.display()))
            })
            .transpose()?;
        Ok(Self {
            server,
            trusted,
            fingerprint,
            host_id: None,
            earlier_host_ids: Vec::new(),
        })
    }
}

impl State {
    /// With a new key.
    pub fn new(settings: Settings) -> anyhow::Result<Self> {
        let mut secret = [0; 32];
        getrandom::fill(&mut secret)?;
        let key = SigningKey::from_bytes(&secret);
        Ok(Self { key, settings })
    }
}

/// A new identity that the server hasn't accepted yet. It's saved first, so that
/// losing the connection at the wrong moment can't strand the host.
pub struct Joining {
    state: State,
    folder: PathBuf,
}

impl Joining {
    pub fn start(
        folder: &Path,
        server: Url,
        ca_file: Option<&Path>,
        fingerprint: Option<String>,
    ) -> anyhow::Result<Self> {
        let settings = Settings::new(server, ca_file, fingerprint)?;
        create_private(folder)?;
        let pending = folder.join(JOINING);
        create_private(&pending)?;
        // The server may have accepted an earlier attempt without us hearing so.
        let state = match State::load(&pending) {
            Ok(earlier) if earlier.settings == settings => earlier,
            _ => {
                let state = State::new(settings)?;
                state.save(&pending)?;
                state
            }
        };
        Ok(Self {
            state,
            folder: folder.to_owned(),
        })
    }

    pub fn state(&self) -> &State {
        &self.state
    }

    pub fn finish(mut self, host_id: String) -> anyhow::Result<()> {
        if let Ok(old) = State::load(&self.folder) {
            let mut earlier = old.settings.earlier_host_ids;
            earlier.extend(old.settings.host_id);
            earlier.retain(|id| *id != host_id);
            self.state.settings.earlier_host_ids = earlier;
        }
        self.state.settings.host_id = Some(host_id);
        self.state.save(&self.folder)?;
        self.abandon()
    }

    pub fn abandon(self) -> anyhow::Result<()> {
        Ok(fs::remove_dir_all(self.folder.join(JOINING))?)
    }
}

/// Keeps a second worker from running with the same identity, because the two
/// would keep replacing each other's connection. Lasts until the file closes.
pub fn claim(folder: &Path) -> anyhow::Result<File> {
    let file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(folder.join("lock"))?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(TryLockError::WouldBlock) => bail!("the worker is already running on this host"),
        Err(TryLockError::Error(error)) => Err(error.into()),
    }
}

fn create_private(folder: &Path) -> anyhow::Result<()> {
    match DirBuilder::new().mode(0o700).create(folder) {
        Err(error) if error.kind() == ErrorKind::AlreadyExists => Ok(()),
        result => result.with_context(|| format!("can't create {}", folder.display())),
    }
}

/// Different each time this computer starts.
pub fn boot_id() -> Option<String> {
    #[cfg(target_os = "linux")]
    let id = fs::read_to_string("/proc/sys/kernel/random/boot_id").ok()?;
    #[cfg(not(target_os = "linux"))]
    let id = {
        let mut ask = std::process::Command::new("/usr/sbin/sysctl");
        let answer = ask.args(["-n", "kern.bootsessionuuid"]).output().ok()?;
        String::from_utf8(answer.stdout).ok()?
    };
    let id = id.trim();
    (!id.is_empty()).then(|| id.to_owned())
}

/// For something that is worthless after a power cut, so it needn't reach the disk.
pub fn replace(path: &Path, contents: &impl Serialize) -> anyhow::Result<()> {
    write(path, &serde_json::to_vec(contents)?, false)
}

pub fn remove(path: &Path) -> anyhow::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != ErrorKind::NotFound => {
            Err(error).with_context(|| format!("can't remove {}", path.display()))
        }
        _ => Ok(()),
    }
}

fn write_private(path: &Path, contents: &[u8]) -> anyhow::Result<()> {
    write(path, contents, true)
}

/// Replaces the file in one step, so a crash can't leave half of it.
fn write(path: &Path, contents: &[u8], keep: bool) -> anyhow::Result<()> {
    let new = path.with_extension("new");
    let write = || {
        if new.exists() {
            fs::remove_file(&new)?;
        }
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&new)?;
        file.write_all(contents)?;
        if keep {
            file.sync_all()?;
        }
        fs::rename(&new, path)
    };
    write().with_context(|| format!("can't write {}", path.display()))
}

fn read_private(path: &Path) -> anyhow::Result<Vec<u8>> {
    let read = || -> std::io::Result<_> {
        Ok((fs::metadata(path)?.permissions().mode(), fs::read(path)?))
    };
    let (mode, contents) = read().with_context(|| format!("can't read {}", path.display()))?;
    if mode & 0o077 != 0 {
        bail!(
            "other users can read {}. Run: chmod 600 {0}",
            path.display()
        );
    }
    Ok(contents)
}
