//! What a backend writes down about its sandboxes, if nothing else remembers that for it. Each has a
//! folder of its own, which is listed as soon as it is complete.

use std::{
    ffi::OsString,
    fs::{self, DirBuilder, File},
    io::{ErrorKind, Write},
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
};

use anyhow::{Context, bail};
use serde::{Deserialize, Serialize};

use crate::backend::Spec;

pub const ABOUT: &str = "about.json";
/// Exists from just before the sandbox first runs. Without it, nobody can have used it.
const READY: &str = "ready";

pub struct Notes {
    folder: PathBuf,
    host: String,
}

/// What a sandbox was made with.
#[derive(Serialize, Deserialize)]
pub struct Made {
    pub owner: String,
    pub machine: String,
    pub cpu_millis: u32,
    pub memory_mb: u32,
    /// Whether it is for an agent daemon. Older notes are all about sandboxes.
    #[serde(default)]
    pub daemon: bool,
}

impl Notes {
    /// The folder can have the sandboxes of every host that this computer has been.
    pub fn new(folder: PathBuf, host: &str) -> Self {
        let host = host.into();
        Self { folder, host }
    }

    /// An earlier worker may have been interrupted.
    pub fn finish_removing(&self) -> anyhow::Result<()> {
        let folder = self.all()?;
        if !folder.exists() {
            return Ok(());
        }
        for entry in fs::read_dir(folder)? {
            let entry = entry?;
            // The Finder leaves a file with such a name.
            if entry.file_type()?.is_dir() && entry.file_name().as_encoded_bytes().starts_with(b".")
            {
                fs::remove_dir_all(entry.path())?;
            }
        }
        Ok(())
    }

    fn all(&self) -> anyhow::Result<PathBuf> {
        if !is_name(&self.host) {
            bail!("this host has an unusable ID");
        }
        Ok(self.folder.join("sandboxes").join(&self.host))
    }

    pub fn of(&self, id: &str) -> anyhow::Result<PathBuf> {
        if !is_name(id) {
            bail!("a sandbox has an unusable ID");
        }
        Ok(self.all()?.join(id))
    }

    pub fn existing(&self, id: &str) -> anyhow::Result<PathBuf> {
        let folder = self.of(id)?;
        if !folder.exists() {
            bail!("sandbox {id} doesn't exist");
        }
        Ok(folder)
    }

    pub fn ids(&self) -> anyhow::Result<Vec<String>> {
        let entries = match fs::read_dir(self.all()?) {
            Ok(entries) => entries,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error.into()),
        };
        let mut all = Vec::new();
        for entry in entries {
            // Others are only just being made or removed.
            if let Ok(id) = entry?.file_name().into_string()
                && is_name(&id)
            {
                all.push(id);
            }
        }
        Ok(all)
    }

    /// Returns the folder of a new sandbox, which is listed from now on.
    pub fn add(&self, sandbox: &Spec) -> anyhow::Result<PathBuf> {
        let folder = self.of(&sandbox.id)?;
        let new = unlisted(&folder);
        create_private(&new)?;
        let made = Made {
            owner: sandbox.owner.clone(),
            machine: sandbox.machine.clone(),
            cpu_millis: sandbox.cpu_millis,
            memory_mb: sandbox.memory_mb,
            daemon: sandbox.daemon,
        };
        write(&made, &new.join(ABOUT))?;
        fs::rename(new, &folder)?;
        Ok(folder)
    }

    /// Counts from its next start.
    pub fn resize(&self, id: &str, cpu_millis: u32, memory_mb: u32) -> anyhow::Result<()> {
        let folder = self.existing(id)?;
        let made = Made {
            cpu_millis,
            memory_mb,
            ..made(&folder)?
        };
        let new = unlisted(&folder.join(ABOUT));
        write(&made, &new)?;
        Ok(fs::rename(new, folder.join(ABOUT))?)
    }
}

fn write(made: &Made, to: &Path) -> anyhow::Result<()> {
    let mut about = File::create(to)?;
    about.write_all(&serde_json::to_vec(made)?)?;
    Ok(about.sync_all()?)
}

pub fn made(folder: &Path) -> anyhow::Result<Made> {
    let made = fs::read(folder.join(ABOUT)).context("can't read about a sandbox")?;
    serde_json::from_slice(&made).context("a sandbox's description is damaged")
}

pub fn may_have_run(folder: &Path) -> bool {
    folder.join(READY).exists()
}

/// Notes that a sandbox may have run, also after a power cut. So everything that it needs to start
/// again has to be on the disk already.
pub fn first_start(folder: &Path) -> anyhow::Result<FirstStart> {
    let first = FirstStart(Some(folder.join(READY)));
    File::create(folder.join(READY))?;
    for changed in [Some(folder), folder.parent()] {
        File::open(changed.context("no folder")?)?.sync_all()?;
    }
    Ok(first)
}

/// Forgets that a sandbox may have run, if its first start fails or is canceled.
pub struct FirstStart(Option<PathBuf>);

impl FirstStart {
    pub fn succeeded(mut self) {
        self.0 = None;
    }
}

impl Drop for FirstStart {
    fn drop(&mut self) {
        if let Some(ready) = &self.0 {
            let _ = fs::remove_file(ready);
        }
    }
}

/// Removes a sandbox's folder. At once, because half of it couldn't be listed any more.
pub fn remove(folder: &Path) -> anyhow::Result<()> {
    let old = unlisted(folder);
    fs::rename(folder, &old)?;
    Ok(fs::remove_dir_all(old)?)
}

/// Where a sandbox is while it is being made or removed.
fn unlisted(folder: &Path) -> PathBuf {
    let mut name = OsString::from(".");
    name.push(folder.file_name().unwrap_or_default());
    folder.with_file_name(name)
}

/// Whether something can be the name of a folder here.
pub fn is_name(name: &str) -> bool {
    let allowed = |c: char| c.is_ascii_alphanumeric() || "._-".contains(c);
    let starts_well = name.starts_with(|c: char| c.is_ascii_alphanumeric());
    starts_well && name.len() <= 60 && name.chars().all(allowed)
}

pub fn create_private(folder: &Path) -> anyhow::Result<()> {
    let created = DirBuilder::new().recursive(true).mode(0o700).create(folder);
    created.with_context(|| format!("can't create {}", folder.display()))
}
