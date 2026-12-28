//! What people see, download and upload. Like everything in the helper, it can't reach more than
//! commands can. It never trusts what it finds: files change while they are read, and
//! names can be anything that Linux allows.

use std::{
    collections::BinaryHeap,
    ffi::{CString, OsStr},
    fs::{self, File, Metadata},
    io::{self, ErrorKind, Read},
    os::{
        fd::OwnedFd,
        unix::{
            ffi::{OsStrExt, OsStringExt},
            fs::MetadataExt,
        },
    },
    path::{Path, PathBuf},
};

use rustix::{
    fs::{
        AtFlags, CWD, Dir, FileType, Mode, OFlags, RenameFlags, ResolveFlags, openat2, readlinkat,
        renameat_with, statat,
    },
    io::Errno,
};
use swarm_protocol::{
    streams::{self, Stream},
    v1::{
        Entries, Entry, FilePart, LeftOut, ListFolder, Listed, PackFolder, Packed, PromptFile,
        Upload, entry::Kind, helper_reply::Body, left_out::Reason,
    },
};
use tokio::{
    fs as later,
    io::{AsyncReadExt, AsyncWriteExt, ReadHalf},
    sync::mpsc,
    task::spawn_blocking,
};

use crate::{
    DONE, Replies, Stop,
    files::{Unfinished, explain, not_a_file},
    workspace,
};

const PART: usize = 64 * 1024;
const MOST_LISTED: usize = 500;
/// Names and what links point to can be long, and have to fit in one message.
const ENTRIES_AT_ONCE: usize = 100;
/// Files and folders together.
const MOST_PACKED: usize = 100_000;
/// Nobody needs to know the exact number above this.
const MOST_HIDDEN: usize = 10_000;
/// All paths of a folder together. Whoever packs them has to remember each.
const LONGEST_PATHS: usize = 16 << 20;
const MOST_COPIES: u32 = 1000;
/// Where the files of prompts are, in the folder of their session.
const PROMPT_FILES: &str = ".swarm-files";
const IGNORE_ALL: &[u8] = b"*\n";

pub async fn list(request: ListFolder, replies: &mut Replies) -> Result<Body, Stop> {
    let path = shown(&request.path);
    // Elsewhere, because a folder can be large and other requests shouldn't wait for it.
    let looked = spawn_blocking(move || look(&request)).await;
    let looked = looked.unwrap_or_else(|error| Err(error.into()));
    let (entries, listed) = match looked.map_err(|error| explain(&error, &path))? {
        Looked::Folder(entries, listed) => (entries, listed),
        Looked::Other(entry) => return Ok(Body::Found(entry)),
    };
    for entries in entries.chunks(ENTRIES_AT_ONCE) {
        let entries = entries.into();
        replies.send(Body::Entries(Entries { entries })).await?;
    }
    Ok(Body::Listed(listed))
}

enum Looked {
    Folder(Vec<Entry>, Listed),
    Other(Entry),
}

fn look(request: &ListFolder) -> io::Result<Looked> {
    let folder = absolute(&request.path);
    if !fs::metadata(&folder)?.is_dir() {
        return Ok(Looked::Other(describe(&folder)?));
    }
    let search = request.search.to_lowercase();
    let after = request.after.as_ref();
    let after = after.map(|after| (after.kind() != Kind::Folder, after.name.clone()));
    // Only the first ones, because a folder can have more names than fit in memory.
    let mut first = BinaryHeap::new();
    let mut listed = Listed::default();
    for entry in fs::read_dir(&folder)? {
        let entry = entry?;
        let name = entry.file_name().into_vec();
        if Unfinished::is_one(&name) {
            Unfinished::clean_up(&entry.path());
            continue;
        }
        if !String::from_utf8_lossy(&name)
            .to_lowercase()
            .contains(&search)
        {
            continue;
        }
        if name.starts_with(b".") {
            listed.hidden += 1;
            if !request.with_hidden {
                continue;
            }
        }
        listed.total += 1;
        // Folders come first.
        let place = (!entry.file_type().is_ok_and(|kind| kind.is_dir()), name);
        if after.as_ref().is_some_and(|after| place <= *after) {
            continue;
        }
        first.push(place);
        if first.len() > MOST_LISTED {
            first.pop();
            listed.more = true;
        }
    }
    let first = first.into_sorted_vec().into_iter();
    // Leaves out what was removed just now.
    let entries =
        first.filter_map(|(_, name)| describe(&folder.join(OsStr::from_bytes(&name))).ok());
    Ok(Looked::Folder(entries.collect(), listed))
}

/// For a link, everything but its kind is about what it leads to.
fn describe(path: &Path) -> io::Result<Entry> {
    let name = path.file_name().unwrap_or_default().as_bytes().into();
    let found = fs::symlink_metadata(path)?;
    if !found.is_symlink() {
        return Ok(entry(name, &found));
    }
    let end = fs::metadata(path).ok();
    let end = end.map(|end| entry(Vec::new(), &end)).unwrap_or_default();
    Ok(Entry {
        name,
        kind: Kind::Link.into(),
        target: fs::read_link(path)?.into_os_string().into_vec(),
        target_kind: end.kind,
        ..end
    })
}

fn entry(name: Vec<u8>, found: &Metadata) -> Entry {
    let kind = if found.is_file() {
        Kind::File
    } else if found.is_dir() {
        Kind::Folder
    } else if found.is_symlink() {
        Kind::Link
    } else {
        Kind::Other
    };
    Entry {
        name,
        kind: kind.into(),
        bytes: if found.is_dir() { 0 } else { found.len() },
        changed: found.mtime(),
        version: version(found),
        executable: found.is_file() && found.mode() & 0o100 != 0,
        ..Default::default()
    }
}

/// Differs once a file has other contents, and stays when it is only renamed.
fn version(found: &Metadata) -> String {
    let (seconds, nanos) = (found.mtime(), found.mtime_nsec());
    format!("{}-{seconds}-{nanos}", found.len())
}

/// Starts with what it found, and then sends exactly as many bytes as that says.
pub async fn read(path: &[u8], replies: &mut Replies) -> Result<Body, Stop> {
    let shown = shown(path);
    let failed = |error: io::Error| explain(&error, &shown);
    let full = absolute(path);
    let found = later::metadata(&full).await.map_err(failed)?;
    // Others, such as pipes and devices, may never end.
    if !found.is_file() {
        return Err(not_a_file(&shown, found.is_dir()));
    }
    let mut open = later::OpenOptions::new();
    // It may be a pipe by now, which shouldn't wait for someone to write to it.
    open.read(true).custom_flags(OFlags::NONBLOCK.bits() as i32);
    let file = open.open(&full).await.map_err(failed)?;
    let found = file.metadata().await.map_err(failed)?;
    if !found.is_file() {
        return Err(not_a_file(&shown, found.is_dir()));
    }
    let name = full.file_name().unwrap_or_default().as_bytes().into();
    replies.send(Body::Found(entry(name, &found))).await?;

    let mut left = found.len();
    let mut file = file.take(left);
    let mut buffer = vec![0; PART];
    while left > 0 {
        let length = file.read(&mut buffer).await.map_err(failed)?;
        if length == 0 {
            let problem = format!("{shown} became shorter while it was read.");
            return Err(Stop::Problem(problem));
        }
        left -= length as u64;
        replies
            .send(Body::Contents(buffer[..length].into()))
            .await?;
    }
    Ok(DONE)
}

pub async fn pack(request: PackFolder, replies: &mut Replies) -> Result<Body, Stop> {
    let (to, mut parts) = mpsc::channel(4);
    let work = spawn_blocking(move || {
        let path = shown(&request.path);
        let start = open_folder(&absolute(&request.path)).map_err(|error| {
            if error.raw_os_error() == Some(Errno::XDEV.raw_os_error()) {
                let problem =
                    "isn't on the sandbox's own disk, so only its files can be downloaded.";
                return Stop::Problem(format!("{path} {problem}"));
            }
            explain(&error, &path)
        })?;
        let walk = Walk {
            start,
            contents: request.contents,
            with_hidden: request.with_hidden,
            to,
            packed: Packed::default(),
            seen: 0,
            length: 0,
        };
        walk.all()
    });
    while let Some(part) = parts.recv().await {
        replies.send(part).await?;
    }
    let ended = work.await;
    ended.unwrap_or_else(|_| Err(Stop::Problem("The folder can't be read.".into())))
}

/// Fails for a folder that isn't on the sandbox's own disk, such as `/proc`. The one with its
/// workspace is that disk, also where Linux shows a part of it at more than one place.
fn open_folder(path: &Path) -> io::Result<OwnedFd> {
    let path = fs::canonicalize(path)?;
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
    let links = ResolveFlags::NO_SYMLINKS;
    let folder = File::from(openat2(CWD, &path, flags, Mode::empty(), links)?);
    if folder.metadata()?.dev() != fs::metadata(workspace())?.dev() {
        return Err(Errno::XDEV.into());
    }
    Ok(folder.into())
}

/// Doesn't follow links, not even if one takes the place of a folder on the way just now. Paths
/// also can't lead to another disk, or to what only looks like one.
const OWN_DISK: ResolveFlags = ResolveFlags::NO_SYMLINKS.union(ResolveFlags::NO_XDEV);

struct Walk {
    start: OwnedFd,
    contents: bool,
    with_hidden: bool,
    to: mpsc::Sender<Body>,
    packed: Packed,
    /// Also counts what is left out.
    seen: usize,
    /// How long their paths are together.
    length: usize,
}

impl Walk {
    /// Sends everything in the folder, or only what is left out of it.
    fn all(mut self) -> Result<Body, Stop> {
        let mut folders = vec![PathBuf::new()];
        let mut hidden = Vec::new();
        while let Some(folder) = folders.pop() {
            let names = match self.open(&folder, OFlags::DIRECTORY) {
                Ok(open) => {
                    self.folder(&folder, &open)?;
                    self.names(&folder, open)?
                }
                Err(error) => {
                    self.leave_out(folder, error)?;
                    continue;
                }
            };
            let before = folders.len();
            for (path, kind) in names {
                self.seen += 1;
                self.length += path.as_os_str().len();
                if self.seen > MOST_PACKED || self.length > LONGEST_PATHS {
                    return Err(too_many());
                }
                if is_hidden(&path) && !self.with_hidden {
                    hidden.push((path, kind));
                    continue;
                }
                match kind {
                    FileType::Directory => folders.push(path),
                    FileType::RegularFile => self.file(path)?,
                    FileType::Symlink => self.leave_out(path, Errno::LOOP)?,
                    _ => self.send_left_out(path, Reason::Special)?,
                }
            }
            // The last one is next.
            folders[before..].reverse();
        }
        if !self.contents {
            self.count_hidden(hidden);
        }
        Ok(Body::Packed(self.packed))
    }

    fn open(&self, path: &Path, more: OFlags) -> rustix::io::Result<OwnedFd> {
        let path = if path == "" { Path::new(".") } else { path };
        // Without waiting, in case it is a pipe by now.
        let flags = OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC | more;
        openat2(&self.start, path, flags, Mode::empty(), OWN_DISK)
    }

    fn folder(&self, path: &Path, open: &OwnedFd) -> Result<(), Stop> {
        // The one that all others are in has no name here.
        if !self.contents || path == "" {
            return Ok(());
        }
        let found = open
            .try_clone()
            .and_then(|open| File::from(open).metadata());
        match found {
            Ok(found) => self.send(Body::Found(entry(
                path.as_os_str().as_bytes().into(),
                &found,
            ))),
            Err(_) => Ok(()),
        }
    }

    /// The paths of everything in a folder, in order.
    fn names(&self, folder: &Path, open: OwnedFd) -> Result<Vec<(PathBuf, FileType)>, Stop> {
        let mut names = Vec::new();
        let mut length = 0;
        for entry in Dir::new(open).into_iter().flatten() {
            let Ok(entry) = entry else {
                self.send_left_out(folder.into(), Reason::Unreadable)?;
                break;
            };
            let name = entry.file_name().to_bytes();
            if name == b"." || name == b".." || Unfinished::is_one(name) {
                continue;
            }
            let path = folder.join(OsStr::from_bytes(name));
            length += path.as_os_str().len();
            if names.len() == MOST_PACKED || length > LONGEST_PATHS {
                return Err(too_many());
            }
            let kind = match entry.file_type() {
                // Not every disk says it.
                FileType::Unknown => statat(&self.start, &path, AtFlags::SYMLINK_NOFOLLOW)
                    .map_or(FileType::Unknown, |found| {
                        FileType::from_raw_mode(found.st_mode)
                    }),
                kind => kind,
            };
            names.push((path, kind));
        }
        names.sort_unstable_by(|(one, _), (other, _)| one.cmp(other));
        Ok(names)
    }

    fn file(&mut self, path: PathBuf) -> Result<(), Stop> {
        let mut file = match self.open(&path, OFlags::empty()) {
            Ok(open) => File::from(open),
            Err(error) => return self.leave_out(path, error),
        };
        let found = match file.metadata() {
            Ok(found) if found.is_file() => found,
            Ok(_) => return self.send_left_out(path, Reason::Special),
            Err(_) => return self.send_left_out(path, Reason::Unreadable),
        };
        self.packed.files += 1;
        self.packed.bytes += found.len();
        self.packed.hidden += u32::from(path.iter().any(|name| is_hidden(name.as_ref())));
        if !self.contents {
            return Ok(());
        }
        self.send(Body::Found(entry(
            path.as_os_str().as_bytes().into(),
            &found,
        )))?;
        let mut left = found.len();
        while left > 0 {
            let mut part = vec![0; left.min(PART as u64) as usize];
            match file.read(&mut part) {
                Ok(0) => return self.send_left_out(path, Reason::CutShort),
                Ok(length) => {
                    part.truncate(length);
                    left -= length as u64;
                    self.send(Body::Contents(part))?;
                }
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(_) => return self.send_left_out(path, Reason::CutShort),
            }
        }
        Ok(())
    }

    fn leave_out(&self, path: PathBuf, why: Errno) -> Result<(), Stop> {
        let reason = match why {
            // It was removed just now.
            Errno::NOENT => return Ok(()),
            Errno::LOOP => Reason::Link,
            Errno::XDEV => Reason::OtherDisk,
            _ => Reason::Unreadable,
        };
        self.send_left_out(path, reason)
    }

    fn send_left_out(&self, path: PathBuf, reason: Reason) -> Result<(), Stop> {
        let target = if reason == Reason::Link {
            readlinkat(&self.start, &path, Vec::new()).map(CString::into_bytes)
        } else {
            Ok(Vec::new())
        };
        self.send(Body::LeftOut(LeftOut {
            path: path.into_os_string().into_vec(),
            reason: reason.into(),
            target: target.unwrap_or_default(),
        }))
    }

    /// Counts files in what is hidden. Says if there may be more, because it doesn't look at
    /// everything in a large folder.
    fn count_hidden(&mut self, mut found: Vec<(PathBuf, FileType)>) {
        let mut looked = 0;
        let mut folders = Vec::new();
        loop {
            looked += found.len();
            for (path, kind) in found {
                self.length += path.as_os_str().len();
                if kind == FileType::Directory {
                    folders.push(path);
                } else {
                    self.packed.hidden += 1;
                }
            }
            if looked >= MOST_HIDDEN || self.length > LONGEST_PATHS {
                self.packed.more_hidden = true;
                return;
            }
            let Some(folder) = folders.pop() else {
                return;
            };
            found = Vec::new();
            if let Ok(open) = self.open(&folder, OFlags::DIRECTORY) {
                match self.names(&folder, open) {
                    Ok(names) => found = names,
                    Err(_) => {
                        self.packed.more_hidden = true;
                        return;
                    }
                }
            }
        }
    }

    fn send(&self, body: Body) -> Result<(), Stop> {
        self.to.blocking_send(body).map_err(|_| Stop::Canceled)
    }
}

fn is_hidden(path: &Path) -> bool {
    let name = path.file_name().unwrap_or_default();
    name.as_bytes().starts_with(b".")
}

fn too_many() -> Stop {
    Stop::Problem(
        "This folder has too many files for one download. Download the folders in it one by one."
            .into(),
    )
}

/// Only replaces the version that whoever asked has seen. Otherwise it answers with what is
/// there, and leaves that as it is.
pub async fn upload(request: Upload, from: &mut ReadHalf<Stream>) -> Result<Body, Stop> {
    let shown = shown(&request.path);
    let failed = |error: io::Error| explain(&error, &shown);
    let mut full = absolute(&request.path);
    let seen = request.replace.as_deref();
    // Change what a link points to, and keep the link.
    if seen.is_some()
        && let Ok(target) = later::canonicalize(&full).await
    {
        full = target;
    }
    let existing = later::symlink_metadata(&full).await.ok();
    if let Some(existing) = &existing
        && !request.keep_both
        && !(existing.is_file() && seen == Some(&version(existing)))
    {
        return describe(&full).map(Body::Exists).map_err(failed);
    }
    let folder = full.parent().unwrap_or(Path::new("/"));
    let (unfinished, mut file) = Unfinished::new(folder).await.map_err(failed)?;
    fill(&mut file, from, failed).await?;
    if let Some(existing) = &existing
        && !request.keep_both
    {
        let permissions = existing.permissions();
        file.set_permissions(permissions).await.map_err(failed)?;
    }
    // Until it has its name, `file` stays open and locked.
    finish(unfinished, full, &request).map_err(failed)
}

async fn fill(
    file: &mut later::File,
    from: &mut ReadHalf<Stream>,
    failed: impl Fn(io::Error) -> Stop,
) -> Result<(), Stop> {
    loop {
        let part: FilePart = streams::read(from).await.map_err(|_| Stop::Canceled)?;
        file.write_all(&part.contents).await.map_err(&failed)?;
        if part.last {
            return file.flush().await.map_err(failed);
        }
    }
}

/// Puts a file of a prompt in a folder of its own. Only the server chooses these names.
pub async fn prompt_file(request: PromptFile, from: &mut ReadHalf<Stream>) -> Result<Body, Stop> {
    let failed = |error: io::Error| explain(&error, &request.name);
    let top = workspace().join(&request.folder);
    let folder = prompt_folder(&top, &request.prompt).map_err(failed)?;
    let (unfinished, mut file) = Unfinished::new(&folder).await.map_err(failed)?;
    fill(&mut file, from, failed).await?;
    let full = folder.join(&request.name);
    // The agent doesn't know about this one yet, so whatever is there is from an attempt that
    // was cut off.
    fs::rename(&unfinished.0, &full).map_err(failed)?;
    let mut found = describe(&full).map_err(failed)?;
    let path = full.strip_prefix(&top).unwrap_or(&full);
    found.name = path.as_os_str().as_bytes().into();
    Ok(Body::Found(found))
}

/// Finds or makes the folder for the files of a prompt. Git doesn't see what is in there, and
/// nothing of the person's own changes for that.
fn prompt_folder(top: &Path, prompt: &str) -> io::Result<PathBuf> {
    for number in 1..=MOST_COPIES {
        let all = top.join(match number {
            1 => PROMPT_FILES.to_owned(),
            _ => format!("{PROMPT_FILES}-{number}"),
        });
        make_folder(&all)?;
        // A repository may have something with this name, even a link that leads elsewhere.
        if !fs::symlink_metadata(&all)?.is_dir() {
            continue;
        }
        let ignore = all.join(".gitignore");
        if fs::read_dir(&all)?.next().is_none() {
            fs::write(&ignore, IGNORE_ALL)?;
        }
        let is_ours = fs::symlink_metadata(&ignore).is_ok_and(|found| found.is_file())
            && fs::read(&ignore)? == IGNORE_ALL;
        if !is_ours {
            continue;
        }
        let folder = all.join(prompt);
        make_folder(&folder)?;
        if fs::symlink_metadata(&folder)?.is_dir() {
            return Ok(folder);
        }
    }
    Err(ErrorKind::AlreadyExists.into())
}

/// Does nothing if there is something with this name already.
fn make_folder(path: &Path) -> io::Result<()> {
    match fs::create_dir(path) {
        Err(error) if error.kind() == ErrorKind::AlreadyExists => Ok(()),
        made => made,
    }
}

/// Gives a file its name, without ever replacing what someone else put there since.
fn finish(unfinished: Unfinished, full: PathBuf, request: &Upload) -> io::Result<Body> {
    let rename = |to: &Path, how| renameat_with(CWD, &unfinished.0, CWD, to, how);
    if let Some(seen) = &request.replace {
        match rename(&full, RenameFlags::EXCHANGE) {
            Ok(()) => {
                // What was there now has the other name, and goes unless nobody saw it.
                let old = fs::symlink_metadata(&unfinished.0);
                if old.is_ok_and(|old| old.is_file() && version(&old) == *seen) {
                    return describe(&full).map(Body::Found);
                }
                rename(&full, RenameFlags::EXCHANGE)?;
                return describe(&full).map(Body::Exists);
            }
            Err(Errno::NOENT) => {}
            Err(error) => return Err(error.into()),
        }
    }
    let copies = if request.keep_both { MOST_COPIES } else { 0 };
    for number in 0..=copies {
        let name = numbered(&full, number);
        match rename(&name, RenameFlags::NOREPLACE) {
            Ok(()) => return describe(&name).map(Body::Found),
            Err(Errno::EXIST) => {}
            Err(error) => return Err(error.into()),
        }
    }
    describe(&full).map(Body::Exists)
}

/// `report.pdf`, `report (1).pdf` and so on.
fn numbered(path: &Path, number: u32) -> PathBuf {
    if number == 0 {
        return path.into();
    }
    let mut name = path.file_stem().unwrap_or_default().to_owned();
    name.push(format!(" ({number})"));
    if let Some(ending) = path.extension() {
        name.push(".");
        name.push(ending);
    }
    path.with_file_name(name)
}

fn absolute(path: &[u8]) -> PathBuf {
    workspace().join(OsStr::from_bytes(path))
}

fn shown(path: &[u8]) -> String {
    String::from_utf8_lossy(path).into_owned()
}
