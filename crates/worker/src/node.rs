//! Gets Node for agent daemons in accounts directly on a Mac. Those in containers have it in their image.
//! It comes straight from Node's makers, once the first daemon here needs it.

use std::{fs, path::PathBuf};

use anyhow::Context;
use tokio::{sync::Mutex, task::spawn_blocking};

use crate::claude::{Checked, get, unpack};

/// Of the same major version as `agents::IMAGE`. Change the checksums with it. They are from
/// <https://nodejs.org/dist/v24.24.0/SHASUMS256.txt>.
const VERSION: &str = "24.24.0";
const SOURCE: &str = "https://nodejs.org/dist";
/// What its archive is for, and the checksum.
const ARCHIVE: (&str, &str) = if cfg!(target_arch = "x86_64") {
    (
        "darwin-x64",
        "584e8ea7a28ae61bd74d550c23883026b6febf7c0def35588a0ff62128875272",
    )
} else {
    (
        "darwin-arm64",
        "a729e07b7a04780eaf657544ab0a6d6c25a64a06f835cbc4caf50d9fe4126e14",
    )
};

pub struct Node {
    folder: PathBuf,
    /// Locked while it is on its way, so that it only comes once.
    file: Mutex<Option<Checked>>,
}

impl Node {
    pub fn new(folder: PathBuf) -> Self {
        Self {
            folder,
            file: Mutex::default(),
        }
    }

    /// One that is here already, for tests.
    pub fn at(file: Checked) -> Self {
        Self {
            folder: PathBuf::new(),
            file: Mutex::new(Some(file)),
        }
    }

    /// Whoever asks waits until it is here.
    pub async fn get(&self) -> anyhow::Result<Checked> {
        let mut file = self.file.lock().await;
        if let Some(file) = &*file {
            return Ok(file.clone());
        }
        let new = self.fetch().await?;
        Ok(file.insert(new).clone())
    }

    async fn fetch(&self) -> anyhow::Result<Checked> {
        let folder = self.folder.join(VERSION);
        for entry in fs::read_dir(&self.folder).into_iter().flatten().flatten() {
            if entry.path() != folder {
                fs::remove_dir_all(entry.path())?;
            }
        }
        fs::create_dir_all(&folder)?;
        let (system, sum) = ARCHIVE;
        let name = format!("node-v{VERSION}-{system}");
        let archive = Checked {
            path: folder.join("node.tar.gz"),
            sum: sum.into(),
        };
        let address = format!("{SOURCE}/v{VERSION}/{name}.tar.gz");
        get(&address, &archive, |_| {}).await?;
        let (part, to) = (format!("{name}/bin/node"), folder.join("node"));
        let unpacked = spawn_blocking(move || unpack(&archive.path, &part, &to)).await?;
        unpacked.context("the archive with Node is damaged")
    }
}
