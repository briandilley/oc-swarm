use std::{
    os::fd::OwnedFd,
    path::{Component, Path},
};

use rustix::{
    fs::{CWD, Mode, OFlags, fstat, openat},
    io::{Errno, Result},
};

/// Opens something by a whole path, which has no links in it.
pub fn open(path: &Path, flags: OFlags) -> Result<OwnedFd> {
    openat(CWD, path, flags | OFlags::NOFOLLOW_ANY, Mode::empty())
}

/// Opens something in this folder, and nothing outside of it or on another disk. Fails with `LOOP` for
/// links, and with `XDEV` for other disks.
///
/// macOS also has `O_RESOLVE_BENEATH`, but only since 15.4. Older ones ignore it and don't say so.
/// Without links, only a path itself can lead out, so that is checked here instead.
pub fn open_within(folder: &OwnedFd, path: &Path, flags: OFlags) -> Result<OwnedFd> {
    let stays = |part| matches!(part, Component::Normal(_) | Component::CurDir);
    if !path.components().all(stays) {
        return Err(Errno::XDEV);
    }
    let found = openat(folder, path, flags | OFlags::NOFOLLOW_ANY, Mode::empty())?;
    // It is open by now, but nothing was read.
    if fstat(&found)?.st_dev != fstat(folder)?.st_dev {
        return Err(Errno::XDEV);
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use std::{fs, os::unix::fs::symlink};

    use super::*;

    #[test]
    fn nothing_leads_out_of_a_folder() {
        let all = tempfile::tempdir().unwrap();
        let top = all.path().canonicalize().unwrap();
        fs::create_dir_all(top.join("in/deep")).unwrap();
        fs::write(top.join("in/deep/file"), "").unwrap();
        fs::write(top.join("secret"), "").unwrap();
        symlink("deep", top.join("in/link")).unwrap();
        symlink("../secret", top.join("in/out")).unwrap();
        symlink("/", top.join("in/all")).unwrap();
        let read = OFlags::RDONLY | OFlags::CLOEXEC;
        let folder = open(&top.join("in"), read).unwrap();
        let within = |path: &Path| open_within(&folder, path, read).err();
        for fine in [".", "deep", "deep/file"] {
            assert_eq!(within(Path::new(fine)), None);
        }
        // Not even links that stay in there.
        for link in ["link", "link/file", "out", "all", "all/etc/hosts"] {
            assert_eq!(within(Path::new(link)), Some(Errno::LOOP), "{link}");
        }
        for out in ["..", "../secret", "deep/../../secret"] {
            assert_eq!(within(Path::new(out)), Some(Errno::XDEV), "{out}");
        }
        assert_eq!(within(&top.join("secret")), Some(Errno::XDEV));
        assert_eq!(
            open(&top.join("in/link/file"), read).err(),
            Some(Errno::LOOP)
        );

        // macOS always has this disk, and everybody may look at it.
        let root = open(Path::new("/"), read).unwrap();
        let other = open_within(&root, Path::new("dev"), read);
        assert_eq!(other.err(), Some(Errno::XDEV));
    }
}
