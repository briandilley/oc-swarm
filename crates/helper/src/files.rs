//! Reads and changes files. The helper runs as the same user as commands do, so
//! this can't reach anything they couldn't.

use std::{
    collections::{HashSet, VecDeque},
    ffi::OsString,
    fs::{Metadata, Permissions},
    io::{self, ErrorKind, Read},
    os::{
        fd::AsFd,
        unix::{
            ffi::OsStrExt,
            fs::{MetadataExt, PermissionsExt},
        },
    },
    path::{Component, Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

use ignore::WalkBuilder;
use rustix::fs::{Gid, Uid, fchown};
use sha2::{Digest, Sha256};
use swarm_protocol::{
    streams::{self, Stream},
    v1::{self, FilePart, Remove, Resolved, entry::Kind, helper_reply::Body},
};
use tokio::{
    fs::{self, File, OpenOptions},
    io::{AsyncWriteExt, ReadHalf},
    sync::mpsc,
    task::spawn_blocking,
};

use crate::{DONE, Replies, Stop, workspace};

/// As many as Linux follows.
const MOST_LINKS: usize = 40;
const PART: usize = 64 * 1024;
const MOST_FILES: usize = 100_000;
/// Has to fit in one message.
const LARGEST_CONTENTS: u32 = 512 * 1024;
/// Larger files are compared by their size and time, because reading them takes long.
const LARGEST_READ: u64 = 32 * 1024 * 1024;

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

    let (unfinished, mut file) = Unfinished::new(folder).await.map_err(failed)?;
    loop {
        let part: FilePart = streams::read(from).await.map_err(|_| Stop::Canceled)?;
        file.write_all(&part.contents).await.map_err(failed)?;
        if part.last {
            break;
        }
    }
    file.flush().await.map_err(failed)?;
    if let Some(existing) = existing {
        keep_owner(&file, &existing);
        let permissions = existing.permissions();
        file.set_permissions(permissions).await.map_err(failed)?;
    }
    fs::rename(&unfinished.0, &full).await.map_err(failed)?;
    Ok(DONE)
}

/// Gives a file to whoever has the one that it replaces. Only root can do that for others, and a
/// service couldn't read its own settings any more otherwise. Comes before the permissions, because
/// it takes some of those away.
pub fn keep_owner(file: &impl AsFd, existing: &Metadata) {
    // Fails for the ordinary user of a sandbox, who gets the file then, as always.
    let _ = fchown(
        file,
        Some(Uid::from_raw(existing.uid())),
        Some(Gid::from_raw(existing.gid())),
    );
}

/// A file that is removed unless it gets its final name.
pub struct Unfinished(pub PathBuf);

static NUMBER: AtomicU64 = AtomicU64::new(0);

impl Unfinished {
    pub async fn new(folder: &Path) -> io::Result<(Self, File)> {
        let number = NUMBER.fetch_add(1, Ordering::Relaxed);
        let name = format!(".swarm-{}-{number}", std::process::id());
        let unfinished = Self(folder.join(name));
        // Only there if the sandbox stopped halfway, when another helper had this number.
        let _ = fs::remove_file(&unfinished.0).await;
        let mut open = OpenOptions::new();
        let open = open.write(true).create_new(true).open(&unfinished.0);
        let file = open.await?.into_std().await;
        // As long as it is open. That tells others that someone still writes it.
        let _ = file.try_lock();
        Ok((unfinished, File::from_std(file)))
    }
}

impl Unfinished {
    /// The process that writes a file with this name, and the number it gave it.
    fn parse(name: &[u8]) -> Option<(u32, u64)> {
        let name = std::str::from_utf8(name).ok()?;
        let (process, number) = name.strip_prefix(".swarm-")?.split_once('-')?;
        Some((process.parse().ok()?, number.parse().ok()?))
    }

    pub fn is_one(name: &[u8]) -> bool {
        Self::parse(name).is_some()
    }

    /// Removes one that a sandbox left when it stopped halfway.
    pub fn clean_up(path: &Path) {
        let name = path.file_name().unwrap_or_default();
        let Some((process, number)) = Self::parse(name.as_bytes()) else {
            return;
        };
        // This helper knows its own. For others, the number of the process says nothing, because
        // another one may have it after a restart.
        let own = process == std::process::id() && number < NUMBER.load(Ordering::Relaxed);
        if own || !std::fs::symlink_metadata(path).is_ok_and(|found| found.is_file()) {
            return;
        }
        if std::fs::File::open(path).is_ok_and(|file| file.try_lock().is_ok()) {
            let _ = std::fs::remove_file(path);
        }
    }
}

impl Drop for Unfinished {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

pub async fn list_all(path: &str, with_contents: u32, replies: &mut Replies) -> Result<Body, Stop> {
    let folder = absolute(path);
    let found = fs::metadata(&folder).await;
    if !found.map_err(|error| explain(&error, path))?.is_dir() {
        return Err(Stop::Problem(format!("{path} isn't a folder.")));
    }
    let largest = with_contents.min(LARGEST_CONTENTS).into();
    let (to, mut files) = mpsc::channel(1);
    // Elsewhere, because other requests shouldn't wait for it.
    let walk = spawn_blocking(move || walk(&folder, largest, &to));
    while let Some(file) = files.recv().await {
        replies.send(Body::File(file)).await?;
    }
    match walk.await {
        Ok(true) => Ok(DONE),
        _ => Err(Stop::Problem(format!(
            "There are more than {MOST_FILES} files, which are too many to compare."
        ))),
    }
}

/// Returns whether that was all. Also stops if nobody listens any more.
fn walk(folder: &Path, largest: u64, to: &mpsc::Sender<v1::File>) -> bool {
    let files = |git_ignore| {
        WalkBuilder::new(folder)
            .standard_filters(false)
            .git_ignore(git_ignore)
            .require_git(false)
            .filter_entry(|entry| entry.file_name() != ".git")
            // What tells agents how to work comes early, even if there are too many files.
            .sort_by_file_name(|one, other| one.cmp(other))
            .build()
            .flatten()
            .filter_map(|entry| {
                let found = entry.path().symlink_metadata().ok()?;
                let kind = if found.is_file() {
                    Kind::File
                } else if found.is_symlink() {
                    Kind::Link
                } else {
                    return None;
                };
                Some((entry.into_path(), found, kind))
            })
    };
    let describe = |path: &Path, bytes, kind: Kind| v1::File {
        path: path
            .strip_prefix(folder)
            .unwrap_or(path)
            .to_string_lossy()
            .into_owned(),
        kind: kind.into(),
        bytes,
        ..Default::default()
    };
    let mut listed = HashSet::new();
    for (path, found, kind) in files(true) {
        let mut file = describe(&path, found.len(), kind);
        let contents = match kind {
            Kind::Link => std::fs::read_link(&path)
                .ok()
                .map(|to| to.as_os_str().as_bytes().to_vec()),
            // It may have grown since.
            _ if found.len() <= LARGEST_READ => std::fs::File::open(&path).ok().and_then(|file| {
                let mut contents = Vec::new();
                file.take(LARGEST_READ).read_to_end(&mut contents).ok()?;
                Some(contents)
            }),
            _ => None,
        };
        file.version = match &contents {
            Some(contents) => Sha256::digest(contents),
            None => {
                let (seconds, nanos) = (found.mtime(), found.mtime_nsec());
                Sha256::digest(format!("{} {seconds} {nanos}", found.len()))
            }
        }
        .to_vec();
        let limit = if kind == Kind::Link {
            PART as u64
        } else {
            largest
        };
        file.contents = contents.filter(|contents| contents.len() as u64 <= limit);
        listed.insert(path);
        if listed.len() > MOST_FILES || to.blocking_send(file).is_err() {
            return false;
        }
    }
    let mut count = listed.len();
    for (path, found, kind) in files(false) {
        if listed.contains(&path) {
            continue;
        }
        count += 1;
        let file = describe(&path, found.len(), kind);
        if count > MOST_FILES || to.blocking_send(file).is_err() {
            return false;
        }
    }
    true
}

pub async fn resolve(path: &str) -> Result<Body, Stop> {
    let full = follow(&absolute(path)).await;
    let full = full.map_err(|error| explain(&error, path))?;
    let found = fs::symlink_metadata(&full).await;
    Ok(Body::Resolved(Resolved {
        path: full.to_string_lossy().into_owned(),
        folder: found.is_ok_and(|found| found.is_dir()),
    }))
}

/// Follows links as the system does, but goes on where something is missing. Writing to a link
/// that leads to nothing creates a file there.
async fn follow(path: &Path) -> io::Result<PathBuf> {
    let parts = |path: &Path| {
        let parts = path.components();
        parts
            .map(|part| part.as_os_str().to_owned())
            .collect::<Vec<OsString>>()
    };
    let mut left = VecDeque::from(parts(path));
    let mut full = PathBuf::from("/");
    let mut links = 0;
    while let Some(part) = left.pop_front() {
        match Path::new(&part).components().next() {
            Some(Component::RootDir) => full = "/".into(),
            Some(Component::ParentDir) => drop(full.pop()),
            Some(Component::Normal(name)) => {
                full.push(name);
                // What is in there depends on who asks.
                if full == Path::new("/proc") {
                    full.extend(left);
                    return Ok(full);
                }
                let Ok(target) = fs::read_link(&full).await else {
                    continue;
                };
                links += 1;
                if links > MOST_LINKS {
                    return Err(io::Error::other("too many links"));
                }
                full.pop();
                for part in parts(&target).into_iter().rev() {
                    left.push_front(part);
                }
            }
            _ => {}
        }
    }
    Ok(full)
}

pub async fn remove(request: &Remove) -> Result<Body, Stop> {
    let failed = |error: io::Error| explain(&error, &request.path);
    let full = absolute(&request.path);
    // Removes a link itself, not what it points to.
    let found = match fs::symlink_metadata(&full).await {
        Err(error) if request.may_be_missing && error.kind() == ErrorKind::NotFound => {
            return Ok(DONE);
        }
        found => found.map_err(failed)?,
    };
    if !found.is_dir() {
        fs::remove_file(full).await
    } else if request.recursive {
        remove_all(full).await
    } else {
        fs::remove_dir(full).await
    }
    .map_err(failed)?;
    Ok(DONE)
}

async fn remove_all(folder: PathBuf) -> io::Result<()> {
    match fs::remove_dir_all(&folder).await {
        // Some tools protect what they download, such as Go. That only stops mistakes, because
        // everything here belongs to the same user.
        Err(error) if error.kind() == ErrorKind::PermissionDenied => {
            let start = folder.clone();
            let _ = spawn_blocking(move || unprotect(start)).await;
            fs::remove_dir_all(folder).await
        }
        result => result,
    }
}

/// Makes it possible to change every folder in this one. Leaves out what links lead to.
fn unprotect(folder: PathBuf) {
    let mut left = vec![folder];
    while let Some(folder) = left.pop() {
        let _ = std::fs::set_permissions(&folder, Permissions::from_mode(0o700));
        let entries = std::fs::read_dir(&folder).into_iter().flatten().flatten();
        let folders = entries.filter(|one| one.file_type().is_ok_and(|kind| kind.is_dir()));
        left.extend(folders.map(|one| one.path()));
    }
}

fn absolute(path: &str) -> PathBuf {
    workspace().join(path)
}

pub fn not_a_file(path: &str, folder: bool) -> Stop {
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

/// For the worker, which compares it with what should be there. Not every system has a program for
/// this, and they have different names.
pub fn print_sum(path: &Path) -> io::Result<()> {
    let (mut file, mut sum) = (std::fs::File::open(path)?, Sha256::new());
    let mut part = vec![0; 1 << 20];
    loop {
        match file.read(&mut part)? {
            0 => break,
            length => sum.update(&part[..length]),
        }
    }
    let sum = sum.finalize();
    let sum: String = sum.iter().map(|byte| format!("{byte:02x}")).collect();
    println!("{sum}");
    Ok(())
}
