//! Moves agent daemons from before into containers whose user number nobody on the host has.
//! Docker can't change that number, so each gets a new container with a copy of its home folder.
//!
//! Anything may end this at any moment, also a power cut, and then even an older worker may go on.
//! So for a short time there are two containers of one daemon, and this is the rule for which one
//! counts, see `find_all`: the new one as soon as it was ever started, and the old one before that.
//! The new one only starts once all of its files are on the disk. The daemon doesn't run meanwhile.
//! Older workers take the latest container. If that one never started, they delete only that one.

use std::io;

use anyhow::{Context, ensure};
use bollard::{
    Docker as Api, body_try_stream,
    exec::{CreateExecOptions, StartExecResults},
    query_parameters::{
        CreateContainerOptions, DownloadFromContainerOptions, InspectContainerOptions,
        UploadToContainerOptions,
    },
};
use futures_util::{TryStreamExt, stream};
use swarm_protocol::v1::NetworkKind;
use tokio::time::Duration;

use super::{DAEMON, Docker, MACHINE, OWNER, USER, body, explain};
use crate::backend::{Failure, HOME, MadeFrom, Spec};

/// A tar archive consists of these.
const BLOCK: usize = 512;

impl Docker {
    /// Moves a daemon that has just started in an old container, and runs nothing yet. Does nothing
    /// for all others.
    pub(super) async fn move_daemon(&self, id: &str, old: &str) -> Result<(), Failure> {
        let api = self.api().await?;
        let found = api.inspect_container(old, None::<InspectContainerOptions>);
        let found = found.await.map_err(explain)?;
        let config = found.config.unwrap_or_default();
        let labels = config.labels.unwrap_or_default();
        // Only daemons belong to no machine.
        let is_daemon = labels.get(MACHINE).is_some_and(String::is_empty);
        if !is_daemon || config.user != Some(format!("{USER}:{USER}")) {
            return Ok(());
        }
        tracing::info!(agent = id, "moving an agent daemon to a new container");
        let limits = found.host_config.unwrap_or_default();
        let spec = Spec {
            id: id.into(),
            owner: labels.get(OWNER).cloned().unwrap_or_default(),
            machine: String::new(),
            // Exactly the same, which surely is still here.
            image: found.image.context("a container without an image")?,
            cpu_millis: u32::try_from(limits.nano_cpus.unwrap_or_default() / 1_000_000)?,
            memory_mb: u32::try_from(limits.memory.unwrap_or_default() / (1024 * 1024))?,
            network: NetworkKind::Proxy,
            daemon: true,
            root: false,
            root_anyway: false,
            made_from: MadeFrom::Image,
        };
        let options = CreateContainerOptions {
            name: Some(format!("swarm-{id}-new")),
            ..Default::default()
        };
        let new = api.create_container(Some(options), body(&self.host, &spec));
        let new = new.await.map_err(explain)?.id;
        self.fill_new(&new, &spec).await?;
        copy_home(api, old, &new).await?;
        save(api, old).await?;

        // So that no worker lets the daemon go on in there while Docker still starts the new one.
        self.stop_container(old).await?;
        let started = api.start_container(&new, None);
        started.await.map_err(explain)?;
        // From here on it has moved, whatever happens.
        let clean_up = async {
            // Docker has to know that it was started before the old one goes.
            save(api, &new).await?;
            self.only(id).await
        };
        if let Err(failure) = clean_up.await {
            tracing::warn!(
                agent = id,
                ?failure,
                "the old container of an agent daemon stays until its next start"
            );
        }
        Ok(())
    }
}

/// Writes everything to the disk that isn't there yet, of all containers and usually of Docker too,
/// because they share a file system. Others don't matter, and could be stuck, such as a network drive.
/// Nothing limits this, because a slow disk with much to write can take minutes.
async fn save(api: &Api, container: &str) -> anyhow::Result<()> {
    let options = CreateExecOptions {
        cmd: Some(vec!["sync", "-f", HOME.1]),
        attach_stdout: Some(true),
        attach_stderr: Some(true),
        ..Default::default()
    };
    let sync = api.create_exec(container, options).await?.id;
    if let StartExecResults::Attached { mut output, .. } = api.start_exec(&sync, None).await? {
        while output.try_next().await?.is_some() {}
    }
    let code = api.inspect_exec(&sync).await?.exit_code;
    ensure!(code == Some(0), "sync ended with {code:?}");
    Ok(())
}

/// Fails unless everything has arrived.
async fn copy_home(api: &Api, old: &str, new: &str) -> anyhow::Result<()> {
    // It can take long, and Docker would go on with it anyway.
    let api = api.clone().with_timeout(Duration::MAX);
    let from = DownloadFromContainerOptions {
        path: HOME.1.into(),
    };
    let download = Box::pin(api.download_from_container(old, Some(from)));
    let copy = stream::try_unfold(
        (download, NewOwner::default()),
        |(mut download, mut archive)| async move {
            let part = download.try_next().await.map_err(io::Error::other)?;
            let Some(part) = part else {
                archive.finish()?;
                return Ok::<_, io::Error>(None);
            };
            let part = archive.pass(&part)?;
            Ok(Some((part.into(), (download, archive))))
        },
    );
    // The archive has the folder itself too.
    let (into, _) = HOME.1.rsplit_once('/').context("no folder around it")?;
    let into = UploadToContainerOptions {
        path: into.into(),
        ..Default::default()
    };
    let copied = api.upload_to_container(new, Some(into), body_try_stream(copy));
    copied.await.context("can't copy the home folder")
}

/// Gives everything in a tar archive to the user of new daemons, and changes nothing else. Takes it
/// in parts of any size, because it can be large.
#[derive(Default)]
struct NewOwner {
    /// The start of the next header.
    header: Vec<u8>,
    /// How many bytes come before that.
    left: u64,
    /// What has arrived of details that don't fit into the header.
    details: Option<Vec<u8>>,
    /// After the last file, there are only zeros.
    ended: bool,
}

impl NewOwner {
    fn pass(&mut self, mut part: &[u8]) -> io::Result<Vec<u8>> {
        let mut passed = Vec::with_capacity(part.len() + BLOCK);
        while !part.is_empty() {
            if self.ended {
                passed.extend(part);
                break;
            }
            if self.left > 0 {
                let left = usize::try_from(self.left).unwrap_or(usize::MAX);
                let (contents, rest) = part.split_at(left.min(part.len()));
                if let Some(details) = &mut self.details {
                    details.extend(contents);
                }
                passed.extend(contents);
                self.left -= contents.len() as u64;
                part = rest;
                continue;
            }
            let missing = BLOCK - self.header.len();
            let (start, rest) = part.split_at(missing.min(part.len()));
            self.header.extend(start);
            part = rest;
            if self.header.len() == BLOCK {
                passed.extend(self.next_file()?);
                self.header.clear();
            }
        }
        Ok(passed)
    }

    /// Returns the header that is complete now, with the new owner.
    fn next_file(&mut self) -> io::Result<[u8; BLOCK]> {
        // They come before what they are about, and could say another size or owner. That is only
        // so for files of more than 8 GB, and for higher numbers than any of ours.
        let details = self.details.take().unwrap_or_default();
        // A name with a new line in it can't be read, but isn't any of these either.
        for detail in tar::PaxExtensions::new(&details).flatten() {
            if ["size", "uid", "gid"].contains(&detail.key().unwrap_or_default()) {
                return Err(io::Error::other("a file is too large to be copied"));
            }
        }
        let mut header = tar::Header::new_old();
        header.as_mut_bytes().copy_from_slice(&self.header);
        if self.header.iter().all(|byte| *byte == 0) {
            self.ended = true;
            return Ok(*header.as_bytes());
        }
        let size = header.entry_size()?;
        self.left = size.next_multiple_of(BLOCK as u64);
        self.details = header.entry_type().is_pax_local_extensions().then(Vec::new);
        header.set_uid(DAEMON);
        header.set_gid(DAEMON);
        header.set_cksum();
        Ok(*header.as_bytes())
    }

    fn finish(&self) -> io::Result<()> {
        if self.ended {
            return Ok(());
        }
        Err(io::ErrorKind::UnexpectedEof.into())
    }
}

#[cfg(test)]
mod tests {
    use std::io::Read;

    use super::*;

    fn archive() -> Vec<u8> {
        let mut archive = tar::Builder::new(Vec::new());
        // Longer names than a header has room for come in an entry of their own.
        let long = format!("agent/{}/file", "folder/".repeat(30));
        for (path, mode, contents) in [
            ("agent/empty", 0o600, vec![]),
            ("agent/one", 0o755, vec![7; BLOCK]),
            (&long, 0o644, vec![9; 3 * BLOCK + 1]),
        ] {
            let mut header = tar::Header::new_gnu();
            header.set_mode(mode);
            header.set_uid(USER);
            header.set_gid(USER);
            header.set_mtime(1000);
            header.set_size(contents.len() as u64);
            let added = archive.append_data(&mut header, path, contents.as_slice());
            added.unwrap();
        }
        archive.into_inner().unwrap()
    }

    fn files(archive: &[u8]) -> Vec<(Vec<u8>, u32, u64, Vec<u8>)> {
        let mut archive = tar::Archive::new(archive);
        let read = |file: io::Result<tar::Entry<'_, &[u8]>>| {
            let mut file = file.unwrap();
            let mut contents = Vec::new();
            file.read_to_end(&mut contents).unwrap();
            let header = file.header();
            assert_eq!(header.uid().unwrap(), header.gid().unwrap());
            let (mode, owner) = (header.mode().unwrap(), header.uid().unwrap());
            (file.path_bytes().into_owned(), mode, owner, contents)
        };
        archive.entries().unwrap().map(read).collect()
    }

    #[test]
    fn everything_gets_the_new_owner_however_it_arrives() {
        let before = archive();
        let mut expected = files(&before);
        for (_, _, owner, _) in &mut expected {
            assert_eq!(*owner, USER);
            *owner = DAEMON;
        }
        for size in [1, 100, BLOCK, BLOCK + 1, before.len()] {
            let mut new = NewOwner::default();
            let parts = before.chunks(size).map(|part| new.pass(part).unwrap());
            let after = parts.collect::<Vec<_>>().concat();
            new.finish().unwrap();
            assert_eq!(after.len(), before.len());
            assert_eq!(files(&after), expected, "in parts of {size}");
        }
    }

    #[test]
    fn an_archive_that_was_cut_off_is_refused() {
        let archive = archive();
        for length in [0, 10, BLOCK, 2 * BLOCK, archive.len() / 2] {
            let mut new = NewOwner::default();
            new.pass(&archive[..length]).unwrap();
            assert!(new.finish().is_err(), "after {length}");
        }
    }

    #[test]
    fn a_file_whose_size_is_told_elsewhere_is_refused() {
        let pass = |name: &str, value: &[u8]| {
            let mut archive = tar::Builder::new(Vec::new());
            archive.append_pax_extensions([(name, value)]).unwrap();
            let mut header = tar::Header::new_ustar();
            header.set_size(0);
            let added = archive.append_data(&mut header, "agent/file", io::empty());
            added.unwrap();
            NewOwner::default().pass(&archive.into_inner().unwrap())
        };
        assert!(pass("size", b"9000000000").is_err());
        assert!(pass("path", b"agent/a size=9000000000").is_ok());
    }
}
