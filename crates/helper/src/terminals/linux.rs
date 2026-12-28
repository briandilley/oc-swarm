use std::{io, os::fd::OwnedFd};

use rustix::pty::{OpenptFlags, ioctl_tiocgptpeer, openpt, unlockpt};

/// The one that most people expect, or what every small image has.
pub const SHELLS: &[&str] = &["bash", "sh"];

/// Opens both ends of a new terminal: ours, and the one for programs.
pub fn open() -> io::Result<(OwnedFd, OwnedFd)> {
    let flags = OpenptFlags::RDWR | OpenptFlags::NOCTTY | OpenptFlags::CLOEXEC;
    let screen = openpt(flags)?;
    unlockpt(&screen)?;
    // From the file itself. A name or number could belong to something else by then.
    let inside = ioctl_tiocgptpeer(&screen, flags)?;
    Ok((screen, inside))
}
