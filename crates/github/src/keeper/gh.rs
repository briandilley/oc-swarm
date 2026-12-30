//! Runs GitHub's `gh`. Each run has a folder of its own in memory with at most one login in it, which
//! is gone afterwards.

use std::{
    fs::{self, DirBuilder, OpenOptions},
    io::{self, ErrorKind, Write},
    net::Ipv4Addr,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
    pin::pin,
    process::Stdio,
    time::Duration,
};

use rustix::process::{Pid, Signal, kill_process};
use swarm_github::Login;
use tokio::{
    io::{AsyncReadExt, copy, sink},
    process::{Child, Command},
    time::sleep,
};
use uuid::Uuid;

use super::{
    GITHUB,
    file::{self, Unclear},
    network::PORT,
};

const PROGRAM: &str = "/github/gh";
/// Of the authorities that vouch for GitHub.
const CERTIFICATES: &str = "/github/ca.pem";
/// Only in memory, and never in swap.
const WORK: &str = "/work";

/// It takes two minutes at most to get a new login.
const LONGEST: Duration = Duration::from_secs(150);
/// Of what it says. It never says more than some lines.
const MOST_SAID: u64 = 64 * 1024;

pub struct Folder(PathBuf);

/// How a run ended.
pub struct Ended {
    pub worked: bool,
    /// Never for a log, because nobody knows what it can quote.
    pub said: String,
}

impl Folder {
    pub fn new(connection: Uuid) -> io::Result<Self> {
        let folder = Self(Path::new(WORK).join(connection.to_string()));
        DirBuilder::new().mode(0o700).create(&folder.0)?;
        Ok(folder)
    }

    pub fn with(connection: Uuid, file: &str) -> io::Result<Self> {
        let folder = Self::new(connection)?;
        let mut new = OpenOptions::new();
        new.write(true).create_new(true).mode(0o600);
        new.open(folder.file())?.write_all(file.as_bytes())?;
        Ok(folder)
    }

    fn file(&self) -> PathBuf {
        self.0.join("hosts.yml")
    }

    /// The login that is there now.
    pub fn login(&self) -> Result<Option<Login>, Unclear> {
        match fs::read_to_string(self.file()) {
            Ok(text) => file::read(&text),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(_) => Err(Unclear),
        }
    }

    /// Whether nothing has changed since [`Self::with`].
    pub fn still_has(&self, file: &str) -> bool {
        fs::read_to_string(self.file()).is_ok_and(|now| now == file)
    }

    /// It reaches GitHub through this port.
    pub fn start(&self, words: &[&str], port: u16) -> io::Result<Child> {
        let proxy = format!("http://{}:{port}", Ipv4Addr::LOCALHOST);
        Command::new(PROGRAM)
            .args(words)
            .args(["--hostname", GITHUB])
            .env_clear()
            .env("HOME", &self.0)
            .env("TMPDIR", &self.0)
            .env("GH_CONFIG_DIR", &self.0)
            // It has its lock for new logins here.
            .env("XDG_STATE_HOME", self.0.join("state"))
            .env("XDG_CACHE_HOME", self.0.join("cache"))
            .env("HTTPS_PROXY", proxy)
            .env("SSL_CERT_FILE", CERTIFICATES)
            .env("GH_TELEMETRY", "false")
            .env("GH_NO_UPDATE_NOTIFIER", "1")
            .env("GH_PROMPT_DISABLED", "1")
            .current_dir(&self.0)
            .stdin(Stdio::null())
            // Some commands print a login there.
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
    }

    /// Runs it until it ends.
    pub async fn run(&self, words: &[&str]) -> io::Result<Ended> {
        let mut gh = self.start(words, PORT)?;
        let mut from = gh.stderr.take().expect("it has one");
        let mut reading = pin!(async move {
            let mut said = Vec::new();
            (&mut from).take(MOST_SAID).read_to_end(&mut said).await?;
            copy(&mut from, &mut sink()).await?;
            io::Result::Ok(said)
        });
        let mut late = pin!(sleep(LONGEST));
        let mut was_told = false;
        let said = loop {
            tokio::select! {
                said = &mut reading => break said?,
                () = &mut late, if !was_told => {
                    was_told = true;
                    tell_to_end(&gh);
                }
            }
        };
        let worked = gh.wait().await?.success();
        let said = String::from_utf8_lossy(&said).into_owned();
        Ok(Ended { worked, said })
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_dir_all(&self.0) {
            eprintln!("A folder can't be deleted: {error}");
        }
    }
}

/// While it gets a new login for an old one, it finishes that first. **Never kill it,** because the old
/// one is worth nothing by then and the new one would be lost. While it signs someone in, it ends at
/// once, so don't call this once it may have a login.
pub fn tell_to_end(gh: &Child) {
    let number = gh.id().and_then(|id| id.try_into().ok());
    if let Some(process) = number.and_then(Pid::from_raw) {
        let _ = kill_process(process, Signal::TERM);
    }
}
