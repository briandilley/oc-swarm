use std::{
    ffi::{CStr, CString},
    fs,
    os::fd::OwnedFd,
    path::Path,
};

use nix::{
    errno::Errno,
    fcntl::{AtFlags, OFlag, OpenHow, ResolveFlag, openat2, renameat},
    sys::stat::fstatat,
    unistd::{UnlinkatFlags, fsync, unlinkat},
};

use super::{names, open};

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

/// Opens a folder that is really in there: no link, and no other file system, not even another part
/// of the same one that is mounted there.
pub fn open_within(folder: &OwnedFd, name: &CStr) -> nix::Result<OwnedFd> {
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
