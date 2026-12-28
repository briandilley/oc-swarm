use std::{io, os::fd::OwnedFd};

use rustix::{
    fs::{Mode, OFlags, open as open_file},
    io::{FdFlags, fcntl_setfd},
    pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt},
};

/// The first one is what macOS gives new accounts.
pub const SHELLS: &[&str] = &["zsh", "bash", "sh"];

/// Opens both ends of a new terminal: ours, and the one for programs.
pub fn open() -> io::Result<(OwnedFd, OwnedFd)> {
    let screen = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY)?;
    // macOS can't do both at once. Nothing gets started in between, because the helper only does
    // that from the thread that runs this.
    fcntl_setfd(&screen, FdFlags::CLOEXEC)?;
    // Makes the other end belong to this account.
    grantpt(&screen)?;
    unlockpt(&screen)?;
    // The name stays with it for as long as our end is open.
    let name = ptsname(&screen, Vec::new())?;
    let flags = OFlags::RDWR | OFlags::NOCTTY | OFlags::CLOEXEC;
    let inside = open_file(name.as_c_str(), flags, Mode::empty())?;
    Ok((screen, inside))
}
