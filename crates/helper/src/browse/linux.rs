use std::{os::fd::OwnedFd, path::Path};

use rustix::{
    fs::{CWD, Mode, OFlags, ResolveFlags, openat2},
    io::Result,
};

/// Opens something by a whole path, which has no links in it.
pub fn open(path: &Path, flags: OFlags) -> Result<OwnedFd> {
    openat2(CWD, path, flags, Mode::empty(), ResolveFlags::NO_SYMLINKS)
}

/// Doesn't follow links, not even if one takes the place of a folder on the way just now. Paths
/// also can't lead to another disk, or to what only looks like one.
const OWN_DISK: ResolveFlags = ResolveFlags::NO_SYMLINKS.union(ResolveFlags::NO_XDEV);

/// Opens something in this folder, and nothing outside of it or on another disk. Fails with `LOOP` for
/// links, and with `XDEV` for other disks.
pub fn open_within(folder: &OwnedFd, path: &Path, flags: OFlags) -> Result<OwnedFd> {
    openat2(folder, path, flags, Mode::empty(), OWN_DISK)
}
