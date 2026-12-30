//! A folder of the server where the contents of files wait until they are in a sandbox. They are
//! large, and in the database they would also be in its log and in every backup. Nothing in here
//! is readable without the encryption key, and no name in here was chosen by a person.

use std::{
    fs,
    io::{self, ErrorKind},
    path::{Path, PathBuf},
};

use anyhow::{Context, bail};
use tokio::{
    fs::{File, OpenOptions, read_dir, remove_file},
    io::AsyncWriteExt,
};
use uuid::Uuid;

pub struct Folder(PathBuf);

impl Folder {
    /// Fails if nothing can be written there, so that nobody only finds out with their first file.
    pub fn open(path: Option<&Path>) -> anyhow::Result<Self> {
        let Some(path) = path else {
            bail!(
                "set SWARM_WAITING_FILES to a folder of its own, where files of prompts wait for \
                 their agent"
            );
        };
        let check = path.join("check");
        fs::create_dir_all(path)
            .and_then(|()| fs::write(&check, ""))
            .and_then(|()| fs::remove_file(&check))
            .with_context(|| format!("can't write to SWARM_WAITING_FILES {}", path.display()))?;
        Ok(Self(path.to_owned()))
    }

    fn at(&self, name: Uuid) -> PathBuf {
        self.0.join(name.to_string())
    }

    /// Starts a file, also if there is something left of an earlier attempt.
    pub async fn write(&self, name: Uuid) -> io::Result<File> {
        let mut options = OpenOptions::new();
        options.write(true).create(true).truncate(true).mode(0o600);
        options.open(self.at(name)).await
    }

    /// After this, the file is still there if the power goes.
    pub async fn finish(&self, mut file: File) -> io::Result<()> {
        // Only this says whether the last part could be written.
        file.flush().await?;
        file.sync_data().await?;
        // Its name is in the folder, which is something else.
        File::open(&self.0).await?.sync_all().await
    }

    pub async fn read(&self, name: Uuid) -> io::Result<File> {
        File::open(self.at(name)).await
    }

    pub async fn remove(&self, name: Uuid) -> io::Result<()> {
        match remove_file(self.at(name)).await {
            Err(error) if error.kind() != ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        }
    }

    pub async fn names(&self) -> io::Result<Vec<Uuid>> {
        let mut names = Vec::new();
        let mut files = read_dir(&self.0).await?;
        while let Some(file) = files.next_entry().await? {
            // Some disks have a folder of their own in here.
            names.extend(
                file.file_name()
                    .to_str()
                    .and_then(|name| name.parse::<Uuid>().ok()),
            );
        }
        Ok(names)
    }
}
