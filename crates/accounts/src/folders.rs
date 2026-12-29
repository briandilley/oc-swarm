//! Folders of the sandboxes. Whoever used one may have put anything into it, so everything here
//! goes from one open folder to the next, and never follows a link.

use std::{
    ffi::{CStr, CString},
    fs::{self, File},
    io::{self, Read},
    os::fd::{AsFd, OwnedFd},
    path::Path,
    time::Instant,
};

use nix::{
    NixPath,
    dir::Dir,
    errno::Errno,
    fcntl::{AtFlags, OFlag, OpenHow, ResolveFlag, openat, openat2, renameat},
    libc::{S_IWGRP, S_IWOTH},
    sys::stat::{Mode, SFlag, fchmod, fstat, fstatat, mkdirat},
    unistd::{Gid, Uid, UnlinkatFlags, fchown, fsync, symlinkat, unlinkat},
};

use crate::leftovers::Known;

/// How many folders in each other `measure` keeps open, two files for each. Linux allows 1024.
const DEEPEST: usize = 400;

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

/// Makes a folder that is on disk with its owner and rights when this returns.
pub fn make_folder(
    within: &OwnedFd,
    name: &str,
    user: u32,
    group: u32,
    mode: u32,
) -> nix::Result<OwnedFd> {
    mkdirat(within, name, Mode::S_IRWXU)?;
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
    files: impl Iterator<Item = ((&'static str, u32), u64)>,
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

/// Where another file system is mounted at or below this folder, so that nothing gets deleted
/// before that is known. What really keeps us out of it is `open_within`.
pub fn mounted_below(folder: &Path) -> Result<Option<String>, String> {
    let all = fs::read_to_string("/proc/self/mountinfo");
    let all = all.map_err(|error| format!("Can't tell what is mounted: {error}."))?;
    // Linux writes spaces and the like as numbers. Our own folders have none.
    let mut places = all.lines().filter_map(|line| line.split(' ').nth(4));
    Ok(places
        .find(|place| Path::new(place).starts_with(folder))
        .map(Into::into))
}

/// What a folder takes on disk.
#[derive(Debug, PartialEq)]
pub struct Used {
    pub bytes: u64,
    /// Otherwise there was no time for the rest, or some of it is nested too deep.
    pub is_all: bool,
}

/// Counts everything in a folder, without following a link or going into what is mounted there. Returns
/// nothing if there is no such folder. The sandbox can go on and change everything meanwhile.
pub fn measure(within: &OwnedFd, name: &str, late: Instant) -> nix::Result<Option<Used>> {
    let look = |folder: OwnedFd| Ok((names(&folder)?, folder));
    let name = CString::new(name).map_err(|_| Errno::EINVAL)?;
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
        let name = name?;
        let about = match fstatat(&*folder, &*name, AtFlags::AT_SYMLINK_NOFOLLOW) {
            Ok(about) => about,
            Err(Errno::ENOENT) => continue,
            Err(error) => return Err(error),
        };
        // Linux always counts in blocks of this size.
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
            Err(error) => return Err(error),
        }
    }
    let bytes = used;
    Ok(Some(Used { bytes, is_all }))
}

/// Deletes a folder with everything in it, whoever that belongs to. What has another name somewhere
/// else stays there.
pub fn remove(within: &OwnedFd, name: &str) -> nix::Result<()> {
    let name = CString::new(name).map_err(|_| Errno::EINVAL)?;
    match open_within(within, &name) {
        Ok(folder) => empty(&folder)?,
        Err(Errno::ENOENT) => return Ok(()),
        Err(error) => return Err(error),
    }
    unlinkat(within, &*name, UnlinkatFlags::RemoveDir)?;
    fsync(within)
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
        let below = format!("{path}/");
        let inner = open_within(folder, &name);
        match inner.and_then(|inner| find_unknown_in(&inner, &below, known)) {
            Ok(None) => {}
            Ok(found) => return Ok(found),
            Err(Errno::EACCES | Errno::EPERM) if one.is_closed => {}
            // It isn't a folder, or it's one that we could look into so far.
            Err(Errno::ENOTDIR | Errno::ELOOP | Errno::EXDEV | Errno::EACCES | Errno::EPERM) => {
                return Ok(Some(path));
            }
            Err(error) => return Err(error),
        }
    }
    Ok(None)
}

/// Opens a folder that is really in there: no link, and no other file system, not even another part
/// of the same one that is mounted there.
fn open_within(folder: &OwnedFd, name: &CStr) -> nix::Result<OwnedFd> {
    let how = OpenHow::new()
        .flags(OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC)
        .resolve(
            ResolveFlag::RESOLVE_BENEATH
                | ResolveFlag::RESOLVE_NO_SYMLINKS
                | ResolveFlag::RESOLVE_NO_XDEV,
        );
    openat2(folder, name, how)
}

/// Deletes the files right in this folder that belong to this user. Does nothing if there is no such
/// folder.
pub fn remove_files_of(folder: &Path, user: u32) -> nix::Result<()> {
    let folder = match open(None::<OwnedFd>, folder) {
        Ok(folder) => folder,
        Err(Errno::ENOENT | Errno::ENOTDIR | Errno::ELOOP) => return Ok(()),
        Err(error) => return Err(error),
    };
    for name in names(&folder)? {
        let name = name?;
        match fstatat(&folder, &*name, AtFlags::AT_SYMLINK_NOFOLLOW) {
            Ok(about) if about.st_uid == user => remove_file(&folder, &name).map(drop)?,
            Ok(_) | Err(Errno::ENOENT) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

/// Folders can be nested deeper than any path or stack allows. So this never goes down more than
/// one: it moves the folders that it finds there up to the top.
fn empty(top: &OwnedFd) -> nix::Result<()> {
    let mut moved = 0_u64;
    loop {
        let (mut found, mut removed) = (false, false);
        for name in names(top)? {
            let name = name?;
            found = true;
            if remove_file(top, &name)? {
                removed = true;
                continue;
            }
            let folder = open_within(top, &name)?;
            for inner in names(&folder)? {
                let inner = inner?;
                if !remove_file(&folder, &inner)? {
                    move_up(&folder, &inner, top, &mut moved)?;
                }
            }
            match unlinkat(top, &*name, UnlinkatFlags::RemoveDir) {
                Ok(()) => removed = true,
                // While a folder changes, Linux may leave something out. The next round finds it.
                Err(Errno::ENOTEMPTY) => {}
                Err(error) => return Err(error),
            }
        }
        if !found {
            return Ok(());
        }
        if !removed {
            return Err(Errno::ENOTEMPTY);
        }
    }
}

fn names(folder: &OwnedFd) -> nix::Result<impl Iterator<Item = nix::Result<CString>> + use<>> {
    let entries = Dir::from_fd(open(Some(folder), c".")?)?.into_iter();
    let names = entries.map(|entry| entry.map(|entry| entry.file_name().to_owned()));
    Ok(names.filter(|name| !matches!(name, Ok(name) if **name == *c"." || **name == *c"..")))
}

/// Says no if it's a folder. A link counts as a file, and what it leads to stays.
fn remove_file(folder: &OwnedFd, name: &CStr) -> nix::Result<bool> {
    match unlinkat(folder, name, UnlinkatFlags::NoRemoveDir) {
        Ok(()) => Ok(true),
        Err(Errno::EISDIR) => Ok(false),
        Err(error) => Err(error),
    }
}

fn move_up(folder: &OwnedFd, name: &CStr, top: &OwnedFd, moved: &mut u64) -> nix::Result<()> {
    loop {
        *moved += 1;
        match renameat(folder, name, top, format!("moved-{moved}").as_str()) {
            // The sandbox had that name too.
            Err(Errno::EEXIST | Errno::ENOTEMPTY | Errno::ENOTDIR) => {}
            result => return result,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{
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
        let measure = |name, longest| measure(&parent, name, Instant::now() + longest).unwrap();
        let used = measure("own", Duration::from_secs(60)).unwrap();
        assert!(used.bytes >= 100_000 && used.is_all, "{used:?}");
        let used = measure("own", Duration::ZERO).unwrap();
        assert!(used.bytes < 100_000 && !used.is_all, "{used:?}");
        assert_eq!(measure("other", Duration::ZERO), None);
    }

    #[test]
    fn finds_whatever_may_not_stay() {
        const KNOWN: [Known; 4] = [
            Known {
                path: "home",
                is_closed: false,
            },
            Known {
                path: "home/Library",
                is_closed: false,
            },
            Known {
                path: "home/Library/Caches",
                is_closed: false,
            },
            Known {
                path: "home/Library/Containers",
                is_closed: true,
            },
        ];
        let folder = tempfile::tempdir().unwrap();
        let at = |path: &str| folder.path().join("own").join(path);
        let parent = OwnedFd::from(File::open(folder.path()).unwrap());
        let find = || find_unknown(&parent, "own", &KNOWN).unwrap();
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
        // Something else with the name of a folder that may stay.
        let caches = at("home/Library/Caches");
        fs::remove_dir(&caches).unwrap();
        fs::write(&caches, "").unwrap();
        assert_eq!(find().as_deref(), Some("home/Library/Caches"));
        fs::remove_file(&caches).unwrap();
        symlink(folder.path(), &caches).unwrap();
        assert_eq!(find().as_deref(), Some("home/Library/Caches"));
        fs::remove_file(&caches).unwrap();
        fs::create_dir(&caches).unwrap();

        // Root can look into everything on Linux.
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
