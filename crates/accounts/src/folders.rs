//! Folders of the sandboxes. Whoever used one may have put anything into it, so everything here
//! goes from one open folder to the next, and never follows a link. How to open and delete them is in a
//! file for each system.

#[cfg(target_os = "linux")]
#[path = "folders/linux.rs"]
mod system;
#[cfg(target_os = "macos")]
#[path = "folders/macos.rs"]
mod system;

use std::{
    ffi::{CString, OsStr},
    fs::File,
    io::{self, Read},
    os::{
        fd::{AsFd, OwnedFd},
        unix::ffi::OsStrExt,
    },
    path::Path,
    time::Instant,
};

use nix::{
    NixPath,
    dir::Dir,
    errno::Errno,
    fcntl::{AtFlags, OFlag, openat},
    libc::{S_IWGRP, S_IWOTH, mode_t},
    sys::stat::{Mode, SFlag, fchmod, fstat, fstatat, mkdirat},
    unistd::{Gid, Uid, UnlinkatFlags, fchown, fsync, symlinkat, unlinkat},
};

use crate::{
    ACCOUNTS_STAY,
    leftovers::{Kind, Known},
};
pub use system::open_within;
#[cfg(target_os = "macos")]
pub use system::{clear, clear_of};
#[cfg(target_os = "linux")]
pub use system::{mounted_below, remove, remove_files_of};

/// How many folders in each other `measure` keeps open, two files for each. Linux allows 1024, and launchd
/// on a Mac 256.
const DEEPEST: usize = if cfg!(target_os = "macos") { 100 } else { 400 };

/// Opens a folder that has root's folders all the way up, so that nobody can put another one in its
/// place. Makes the last one if asked to.
pub fn open_parent(path: &Path, make: bool) -> Result<OwnedFd, String> {
    let name = path.display();
    let problem = |error| format!("Can't open {name}: {error}.");
    let mut folder = open(None::<OwnedFd>, c"/").map_err(problem)?;
    let mut names = path.iter().skip(1).peekable();
    while let Some(next) = names.next() {
        let mut opened = open(Some(&folder), next);
        if make && names.peek().is_none() && matches!(opened, Err(Errno::ENOENT)) {
            // With its rights from the start, so that it's never there without them. A request for
            // another sandbox may have made it just now.
            match mkdirat(&folder, next, Mode::from_bits_truncate(0o711)) {
                Ok(()) | Err(Errno::EEXIST) => {}
                Err(error) => return Err(problem(error)),
            }
            opened = open(Some(&folder), next).and_then(|new| {
                fsync(&new)?;
                fsync(&folder)?;
                Ok(new)
            });
        }
        folder = opened.map_err(problem)?;
        let about = fstat(&folder).map_err(problem)?;
        if about.st_uid != 0 || about.st_mode & (S_IWGRP | S_IWOTH) != 0 {
            return Err(format!(
                "Somebody else than root can change {name} or a folder above it."
            ));
        }
    }
    Ok(folder)
}

fn open<P: ?Sized + NixPath>(within: Option<impl AsFd>, name: &P) -> nix::Result<OwnedFd> {
    let flags = OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC;
    match within {
        Some(folder) => openat(folder, name, flags, Mode::empty()),
        None => nix::fcntl::open(name, flags, Mode::empty()),
    }
}

/// Makes a folder that is on disk with its owner and rights when this returns. Where accounts stay, it may
/// be there already.
pub fn make_folder(
    within: &OwnedFd,
    name: &str,
    user: u32,
    group: u32,
    mode: mode_t,
) -> nix::Result<OwnedFd> {
    match mkdirat(within, name, Mode::S_IRWXU) {
        Err(Errno::EEXIST) if ACCOUNTS_STAY => {}
        made => made?,
    }
    let folder = open(Some(within), name)?;
    fchown(
        &folder,
        Some(Uid::from_raw(user)),
        Some(Gid::from_raw(group)),
    )?;
    fchmod(&folder, Mode::from_bits_truncate(mode))?;
    fsync(&folder)?;
    fsync(within)?;
    Ok(folder)
}

/// Lets the account go through its folder, but not change or list it.
pub fn open_for(folder: &OwnedFd, group: u32) -> nix::Result<()> {
    fchown(folder, None, Some(Gid::from_raw(group)))?;
    fchmod(folder, Mode::from_bits_truncate(0o710))?;
    fsync(folder)
}

/// Puts these files into the sandbox's folder for programs, where its account can only read and run
/// them. Nothing may run in there.
pub fn fill(
    parent: &OwnedFd,
    number: u32,
    from: &mut impl Read,
    files: impl Iterator<Item = ((&'static str, mode_t), u64)>,
) -> Result<(), String> {
    let problem = |error: Errno| format!("Can't write the sandbox's programs: {error}.");
    let own = open(Some(parent), number.to_string().as_str()).map_err(problem)?;
    let programs = open(Some(&own), c"programs").map_err(problem)?;
    let group = Some(Gid::from_raw(number));
    for ((name, mode), length) in files {
        delete_file(&programs, name).map_err(problem)?;
        let flags = OFlag::O_CREAT | OFlag::O_EXCL | OFlag::O_WRONLY | OFlag::O_CLOEXEC;
        let file =
            openat(&programs, name, flags, Mode::S_IRUSR | Mode::S_IWUSR).map_err(problem)?;
        let mut file = File::from(file);
        let written = io::copy(&mut from.take(length), &mut file);
        let written =
            written.map_err(|error| format!("Can't write the program {name}: {error}."))?;
        if written != length {
            return Err("The worker left before it had sent the sandbox's programs.".into());
        }
        fchown(&file, Some(Uid::from_raw(0)), group).map_err(problem)?;
        fchmod(&file, Mode::from_bits_truncate(mode)).map_err(problem)?;
    }
    // `gh` in the sandbox is the helper too.
    let bin = match open(Some(&programs), c"bin") {
        Err(Errno::ENOENT) => make_folder(&programs, "bin", 0, number, 0o750),
        opened => opened,
    };
    let bin = bin.map_err(problem)?;
    delete_file(&bin, "gh").map_err(problem)?;
    symlinkat("../helper", &bin, "gh").map_err(problem)
}

fn delete_file(within: &OwnedFd, name: &str) -> nix::Result<()> {
    match unlinkat(within, name, UnlinkatFlags::NoRemoveDir) {
        Err(Errno::ENOENT) => Ok(()),
        result => result,
    }
}

pub fn exists(within: &OwnedFd, name: &str) -> Result<bool, String> {
    match fstatat(within, name, AtFlags::AT_SYMLINK_NOFOLLOW) {
        Ok(_) => Ok(true),
        Err(Errno::ENOENT) => Ok(false),
        Err(error) => Err(format!("Can't look for the folder {name}: {error}.")),
    }
}

/// What a folder takes on disk.
#[derive(Debug, PartialEq)]
pub struct Used {
    pub bytes: u64,
    /// Otherwise there was no time for the rest, or some of it is nested too deep.
    pub is_all: bool,
}

impl Used {
    pub fn and(&self, other: &Self) -> Self {
        Self {
            bytes: self.bytes + other.bytes,
            is_all: self.is_all && other.is_all,
        }
    }
}

/// Counts everything in a folder, without following a link or going into what is mounted there. Returns
/// nothing if there is no such folder. The sandbox can go on and change everything meanwhile.
pub fn measure(within: &OwnedFd, name: &OsStr, late: Instant) -> nix::Result<Option<Used>> {
    let look = |folder: OwnedFd| Ok((names(&folder)?, folder));
    let name = CString::new(name.as_bytes()).map_err(|_| Errno::EINVAL)?;
    let top = match open_within(within, &name).and_then(look) {
        Ok(top) => top,
        Err(Errno::ENOENT) => return Ok(None),
        Err(error) => return Err(error),
    };
    let (mut open, mut used) = (vec![top], 0);
    let mut is_all = true;
    while let Some((names, folder)) = open.last_mut() {
        if Instant::now() >= late {
            is_all = false;
            break;
        }
        let Some(name) = names.next() else {
            open.pop();
            continue;
        };
        let name = match name {
            // Of macOS itself. Root may open these, but not list them. They are small, see `leftovers`.
            Err(Errno::EPERM) if cfg!(target_os = "macos") => {
                open.pop();
                continue;
            }
            name => name?,
        };
        let about = match fstatat(&*folder, &*name, AtFlags::AT_SYMLINK_NOFOLLOW) {
            Ok(about) => about,
            Err(Errno::ENOENT) => continue,
            // Or list them, but not look at what is in there.
            Err(Errno::EPERM) if cfg!(target_os = "macos") => continue,
            Err(error) => return Err(error),
        };
        // Both systems always count in blocks of this size.
        let bytes = about.st_blocks.unsigned_abs() * 512;
        if SFlag::from_bits_truncate(about.st_mode) & SFlag::S_IFMT != SFlag::S_IFDIR {
            // One that has several names comes up once for each.
            used += bytes / (about.st_nlink as u64).max(1);
            continue;
        }
        match open_within(folder, &name).and_then(look) {
            Ok(_) if open.len() == DEEPEST => is_all = false,
            Ok(inner) => {
                used += bytes;
                open.push(inner);
            }
            // Something else is there by now, or something is mounted there.
            Err(Errno::ENOENT | Errno::ENOTDIR | Errno::ELOOP | Errno::EXDEV) => {}
            // Or not even open them.
            Err(Errno::EPERM) if cfg!(target_os = "macos") => {}
            Err(error) => return Err(error),
        }
    }
    let bytes = used;
    Ok(Some(Used { bytes, is_all }))
}

/// The path of the first thing in a folder that isn't one of these folders. It only goes into those, so
/// nothing in there can make this take long. Returns nothing if there is only what is known, or no
/// such folder.
pub fn find_unknown(within: &OwnedFd, name: &str, known: &[Known]) -> nix::Result<Option<String>> {
    let name = CString::new(name).map_err(|_| Errno::EINVAL)?;
    match open_within(within, &name) {
        Ok(folder) => find_unknown_in(&folder, "", known),
        Err(Errno::ENOENT) => Ok(None),
        Err(error) => Err(error),
    }
}

fn find_unknown_in(folder: &OwnedFd, at: &str, known: &[Known]) -> nix::Result<Option<String>> {
    for name in names(folder)? {
        let name = name?;
        let path = format!("{at}{}", name.to_string_lossy());
        let Some(one) = known.iter().find(|one| one.path == path) else {
            return Ok(Some(path));
        };
        if one.kind == Kind::File {
            let about = fstatat(folder, &*name, AtFlags::AT_SYMLINK_NOFOLLOW)?;
            if SFlag::from_bits_truncate(about.st_mode) & SFlag::S_IFMT == SFlag::S_IFREG {
                continue;
            }
            return Ok(Some(path));
        }
        let below = format!("{path}/");
        let inner = open_within(folder, &name);
        match inner.and_then(|inner| find_unknown_in(&inner, &below, known)) {
            Ok(None) => {}
            Ok(found) => return Ok(found),
            Err(Errno::EACCES | Errno::EPERM) if one.kind == Kind::Closed => {}
            // It isn't a folder, or it's one that we could look into so far.
            Err(Errno::ENOTDIR | Errno::ELOOP | Errno::EXDEV | Errno::EACCES | Errno::EPERM) => {
                return Ok(Some(path));
            }
            Err(error) => return Err(error),
        }
    }
    Ok(None)
}

fn names(folder: &OwnedFd) -> nix::Result<impl Iterator<Item = nix::Result<CString>> + use<>> {
    let entries = Dir::from_fd(open(Some(folder), c".")?)?.into_iter();
    let names = entries.map(|entry| entry.map(|entry| entry.file_name().to_owned()));
    Ok(names.filter(|name| !matches!(name, Ok(name) if **name == *c"." || **name == *c"..")))
}

#[cfg(test)]
mod tests {
    use std::{
        fs,
        os::unix::fs::{PermissionsExt, symlink},
        time::Duration,
    };

    use nix::unistd::geteuid;

    use super::*;

    #[test]
    fn measuring_ends_in_time() {
        let parent = tempfile::tempdir().unwrap();
        fs::create_dir_all(parent.path().join("own/folder")).unwrap();
        fs::write(parent.path().join("own/folder/file"), [1; 100_000]).unwrap();
        let parent = OwnedFd::from(File::open(parent.path()).unwrap());
        let measure = |name: &str, longest| {
            measure(&parent, name.as_ref(), Instant::now() + longest).unwrap()
        };
        let used = measure("own", Duration::from_secs(60)).unwrap();
        assert!(used.bytes >= 100_000 && used.is_all, "{used:?}");
        let used = measure("own", Duration::ZERO).unwrap();
        assert!(used.bytes < 100_000 && !used.is_all, "{used:?}");
        assert_eq!(measure("other", Duration::ZERO), None);
    }

    #[test]
    fn finds_whatever_may_not_stay() {
        let known = |path, kind| Known { path, kind };
        let all = [
            known("home", Kind::Open),
            known("home/Library", Kind::Open),
            known("home/Library/Caches", Kind::Open),
            known("home/Library/Containers", Kind::Closed),
            known("home/Library/list", Kind::File),
        ];
        let folder = tempfile::tempdir().unwrap();
        let at = |path: &str| folder.path().join("own").join(path);
        let parent = OwnedFd::from(File::open(folder.path()).unwrap());
        let find = || find_unknown(&parent, "own", &all).unwrap();
        assert_eq!(find(), None);
        for known in ["home/Library/Caches", "home/Library/Containers"] {
            fs::create_dir_all(at(known)).unwrap();
        }
        assert_eq!(find(), None);

        // Also where only root could put something, and in folders that may stay.
        for path in [
            "note",
            "home/.zshrc",
            "home/Library/Caches/x",
            "home/Library/Containers/x",
        ] {
            fs::write(at(path), "").unwrap();
            assert_eq!(find().as_deref(), Some(path));
            fs::remove_file(at(path)).unwrap();
            fs::create_dir(at(path)).unwrap();
            assert_eq!(find().as_deref(), Some(path));
            fs::remove_dir(at(path)).unwrap();
        }
        // Something else with the name of a file or a folder that may stay.
        let list = at("home/Library/list");
        fs::write(&list, "").unwrap();
        assert_eq!(find(), None);
        fs::remove_file(&list).unwrap();
        symlink(at("home"), &list).unwrap();
        assert_eq!(find().as_deref(), Some("home/Library/list"));
        fs::remove_file(&list).unwrap();
        fs::create_dir(&list).unwrap();
        assert_eq!(find().as_deref(), Some("home/Library/list"));
        fs::remove_dir(&list).unwrap();
        let caches = at("home/Library/Caches");
        fs::remove_dir(&caches).unwrap();
        fs::write(&caches, "").unwrap();
        assert_eq!(find().as_deref(), Some("home/Library/Caches"));
        fs::remove_file(&caches).unwrap();
        symlink(folder.path(), &caches).unwrap();
        assert_eq!(find().as_deref(), Some("home/Library/Caches"));
        fs::remove_file(&caches).unwrap();
        fs::create_dir(&caches).unwrap();

        // Root can look into these.
        if geteuid().is_root() {
            return;
        }
        let close = |path: &str, mode| {
            fs::set_permissions(at(path), fs::Permissions::from_mode(mode)).unwrap();
        };
        close("home/Library/Containers", 0o000);
        assert_eq!(find(), None);
        close("home/Library/Caches", 0o000);
        assert_eq!(find().as_deref(), Some("home/Library/Caches"));
        close("home/Library/Caches", 0o700);
        close("home/Library/Containers", 0o700);
    }
}
