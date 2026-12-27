//! Reads and changes files. The helper runs as the same user as commands do, so
//! this can't reach anything they couldn't.

use std::{
    io::{self, ErrorKind},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

use swarm_protocol::{
    streams::{self, Stream},
    v1::{Entries, Entry, FilePart, entry::Kind, helper_reply::Body},
};
use tokio::{
    fs::{self, File, OpenOptions},
    io::{AsyncReadExt, AsyncWriteExt, ReadHalf},
};

use crate::{DONE, Replies, Stop, WORKSPACE};

const PART: usize = 64 * 1024;
const ENTRIES_AT_ONCE: usize = 200;

pub async fn read(path: &str, replies: &mut Replies) -> Result<Body, Stop> {
    let failed = |error: io::Error| explain(&error, path);
    let full = absolute(path);
    let found = fs::metadata(&full).await.map_err(failed)?;
    // Others, such as pipes and devices, may never end.
    if !found.is_file() {
        return Err(not_a_file(path, found.is_dir()));
    }
    let mut file = File::open(full).await.map_err(failed)?;
    let mut buffer = vec![0; PART];
    loop {
        let length = file.read(&mut buffer).await.map_err(failed)?;
        if length == 0 {
            return Ok(DONE);
        }
        let contents = Body::Contents(buffer[..length].into());
        replies.send(contents).await?;
    }
}

pub async fn write(path: &str, from: &mut ReadHalf<Stream>) -> Result<Body, Stop> {
    let failed = |error: io::Error| explain(&error, path);
    let mut full = absolute(path);
    // Change what a link points to, and keep the link.
    if let Ok(target) = fs::canonicalize(&full).await {
        full = target;
    }
    let existing = fs::metadata(&full).await.ok();
    if let Some(existing) = &existing
        && !existing.is_file()
    {
        return Err(not_a_file(path, existing.is_dir()));
    }
    let folder = full.parent().unwrap_or(Path::new("/"));
    fs::create_dir_all(folder).await.map_err(failed)?;

    static NUMBER: AtomicU64 = AtomicU64::new(0);
    let number = NUMBER.fetch_add(1, Ordering::Relaxed);
    let name = format!(".swarm-{}-{number}", std::process::id());
    let unfinished = Unfinished(folder.join(name));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&unfinished.0)
        .await
        .map_err(failed)?;
    loop {
        let part: FilePart = streams::read(from).await.map_err(|_| Stop::Canceled)?;
        file.write_all(&part.contents).await.map_err(failed)?;
        if part.last {
            break;
        }
    }
    file.flush().await.map_err(failed)?;
    if let Some(existing) = existing {
        let permissions = existing.permissions();
        file.set_permissions(permissions).await.map_err(failed)?;
    }
    fs::rename(&unfinished.0, &full).await.map_err(failed)?;
    Ok(DONE)
}

/// A file that is removed unless it gets its final name.
struct Unfinished(PathBuf);

impl Drop for Unfinished {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

pub async fn list(path: &str, replies: &mut Replies) -> Result<Body, Stop> {
    let failed = |error: io::Error| explain(&error, path);
    let mut folder = fs::read_dir(absolute(path)).await.map_err(failed)?;
    let mut entries = Vec::new();
    while let Some(entry) = folder.next_entry().await.map_err(failed)? {
        // It may have been removed just now.
        let Ok(found) = entry.metadata().await else {
            continue;
        };
        let kind = found.file_type();
        let kind = if kind.is_file() {
            Kind::File
        } else if kind.is_dir() {
            Kind::Folder
        } else if kind.is_symlink() {
            Kind::Link
        } else {
            Kind::Other
        };
        entries.push(Entry {
            name: entry.file_name().to_string_lossy().into_owned(),
            kind: kind.into(),
            bytes: found.len(),
        });
    }
    entries.sort_by(|a, b| a.name.cmp(&b.name));
    for entries in entries.chunks(ENTRIES_AT_ONCE) {
        let entries = entries.into();
        replies.send(Body::Entries(Entries { entries })).await?;
    }
    Ok(DONE)
}

pub async fn remove(path: &str, recursive: bool) -> Result<Body, Stop> {
    let failed = |error: io::Error| explain(&error, path);
    let full = absolute(path);
    // Removes a link itself, not what it points to.
    let found = fs::symlink_metadata(&full).await.map_err(failed)?;
    if !found.is_dir() {
        fs::remove_file(full).await
    } else if recursive {
        fs::remove_dir_all(full).await
    } else {
        fs::remove_dir(full).await
    }
    .map_err(failed)?;
    Ok(DONE)
}

fn absolute(path: &str) -> PathBuf {
    Path::new(WORKSPACE).join(path)
}

fn not_a_file(path: &str, folder: bool) -> Stop {
    Stop::Problem(if folder {
        format!("{path} is a folder.")
    } else {
        format!("{path} isn't an ordinary file.")
    })
}

pub fn explain(error: &io::Error, path: &str) -> Stop {
    Stop::Problem(match error.kind() {
        ErrorKind::NotFound => format!("{path} doesn't exist."),
        ErrorKind::PermissionDenied => format!("You don't have permission to use {path}."),
        ErrorKind::ReadOnlyFilesystem => format!("{path} can't be changed."),
        // The second is about creating the folders that it should be in.
        ErrorKind::NotADirectory | ErrorKind::AlreadyExists => {
            format!("{path} isn't a folder, or is inside a file.")
        }
        ErrorKind::DirectoryNotEmpty => format!("{path} isn't empty."),
        ErrorKind::StorageFull | ErrorKind::QuotaExceeded => "The disk is full.".into(),
        _ => format!("{path} can't be used: {error}."),
    })
}
