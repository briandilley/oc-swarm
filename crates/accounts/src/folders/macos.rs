use std::{ffi::CStr, os::fd::OwnedFd};

use nix::{
    errno::Errno,
    fcntl::{OFlag, openat},
    sys::stat::{Mode, fstat},
};

/// Opens a folder that is really in there: no link, and no other disk that is mounted there. The name is
/// that of something right in this folder, so it can't lead anywhere else.
pub fn open_within(folder: &OwnedFd, name: &CStr) -> nix::Result<OwnedFd> {
    let flags = OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC;
    let found = openat(folder, name, flags, Mode::empty())?;
    // It is open by now, but nothing was read.
    if fstat(&found)?.st_dev != fstat(folder)?.st_dev {
        return Err(Errno::EXDEV);
    }
    Ok(found)
}
