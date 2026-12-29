use std::{
    env::set_current_dir,
    ffi::{CStr, OsStr},
    os::{fd::OwnedFd, unix::ffi::OsStrExt},
    path::Path,
    time::Instant,
};

use nix::{
    errno::Errno,
    fcntl::{AtFlags, OFlag, openat, renameat},
    libc::{UF_APPEND, UF_IMMUTABLE},
    sys::stat::{FileStat, Mode, SFlag, fstat, fstatat},
    unistd::{UnlinkatFlags, fchdir, unlinkat},
};

use super::names;
use crate::tools::command;

/// Anybody can set these for their own files.
const LOCKED: u32 = UF_IMMUTABLE | UF_APPEND;
pub const CHFLAGS: &str = "/usr/bin/chflags";
/// How many folders in each other `clear` goes into, with two files open for each. launchd allows 256. What
/// macOS keeps is nested less deep.
const DEEPEST: usize = 60;
/// How many names one command gets.
const MOST_NAMES: usize = 500;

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

/// Deletes everything in a folder that macOS lets anybody delete, whoever it belongs to. Leaves the rest,
/// so somebody has to look afterwards. Fails with `EXDEV` if something is mounted in there, and with
/// `ETIMEDOUT` if it takes too long.
///
/// Other accounts may be able to write in there, and change it meanwhile. So this never uses a path, and
/// not `rm` either: on macOS, that follows a link that somebody puts in the place of a folder
/// (`fts_safe_changedir` in Apple's Libc).
pub fn clear(top: &OwnedFd, number: u32, late: Instant) -> nix::Result<()> {
    clear_folder(top, number, false, late)
}

fn clear_folder(top: &OwnedFd, number: u32, only_own: bool, late: Instant) -> nix::Result<()> {
    let mut clearing = Clearing {
        top,
        number,
        only_own,
        late,
        moved: 0,
    };
    if clearing.is_locked(&fstat(top)?) {
        unlock(top, &[c"."]);
    }
    // What was nested too deep is at the top after a round.
    while clearing.round(top, 0)? {}
    Ok(())
}

/// Deletes what is right in a folder for everybody and belongs to this number, with everything in it that does
/// too. What somebody else has put in there stays, and so does the folder around it.
pub fn clear_of(shared: &Path, number: u32, late: Instant) -> nix::Result<()> {
    let shared = super::open(None::<OwnedFd>, shared)?;
    for name in names(&shared)? {
        let name = name?;
        let Some(about) = look(&shared, &name)?.filter(|about| about.st_uid == number) else {
            continue;
        };
        if about.st_flags & LOCKED != 0 {
            unlock(&shared, &[&name]);
        }
        if !is_folder(&about) {
            is_done(unlinkat(&shared, &*name, UnlinkatFlags::NoRemoveDir))?;
            continue;
        }
        match open_within(&shared, &name) {
            Ok(folder) if fstat(&folder)?.st_uid == number => {
                clear_folder(&folder, number, true, late)?
            }
            Ok(_) => continue,
            Err(Errno::EXDEV) => return Err(Errno::EXDEV),
            Err(error) => {
                is_done(Err(error))?;
            }
        }
        is_done(unlinkat(&shared, &*name, UnlinkatFlags::RemoveDir))?;
    }
    Ok(())
}

struct Clearing<'a> {
    top: &'a OwnedFd,
    number: u32,
    /// Leaves what belongs to anybody else.
    only_own: bool,
    late: Instant,
    moved: u64,
}

impl Clearing<'_> {
    /// Says whether it could delete or move anything.
    fn round(&mut self, folder: &OwnedFd, depth: usize) -> nix::Result<bool> {
        let mut has_changed = false;
        let mut names = match names(folder) {
            Ok(names) => names.peekable(),
            Err(error) => return is_done(Err(error)),
        };
        while names.peek().is_some() {
            let mut some = Vec::new();
            for name in names.by_ref().take(MOST_NAMES) {
                let name = match name {
                    Ok(name) => name,
                    // macOS lets root open some of its folders, but not list them.
                    Err(Errno::EPERM | Errno::EACCES) => return Ok(has_changed),
                    Err(error) => return Err(error),
                };
                match look(folder, &name)? {
                    Some(about) if !self.only_own || about.st_uid == self.number => {
                        some.push((name, about));
                    }
                    _ => {}
                }
            }
            let locked = some.iter().filter(|(_, about)| self.is_locked(about));
            unlock(folder, &locked.map(|(name, _)| &**name).collect::<Vec<_>>());
            for (name, about) in some {
                self.check_time()?;
                has_changed |= if is_folder(&about) {
                    self.remove_folder(folder, &name, depth)?
                } else {
                    is_done(unlinkat(folder, &*name, UnlinkatFlags::NoRemoveDir))?
                };
            }
        }
        Ok(has_changed)
    }

    fn remove_folder(&mut self, within: &OwnedFd, name: &CStr, depth: usize) -> nix::Result<bool> {
        if depth == DEEPEST {
            return self.move_up(within, name);
        }
        let inner = match open_within(within, name) {
            Ok(inner) => inner,
            Err(Errno::EXDEV) => return Err(Errno::EXDEV),
            Err(error) => return is_done(Err(error)),
        };
        // Somebody may have put another one there since.
        if self.only_own && fstat(&inner)?.st_uid != self.number {
            return Ok(false);
        }
        let has_changed = self.round(&inner, depth + 1)?;
        Ok(is_done(unlinkat(within, name, UnlinkatFlags::RemoveDir))? || has_changed)
    }

    fn move_up(&mut self, within: &OwnedFd, name: &CStr) -> nix::Result<bool> {
        loop {
            self.check_time()?;
            self.moved += 1;
            let new = format!("moved-{}", self.moved);
            match renameat(within, name, self.top, new.as_str()) {
                // The sandbox had that name too.
                Err(Errno::EEXIST | Errno::ENOTEMPTY | Errno::ENOTDIR) => {}
                result => return is_done(result),
            }
        }
    }

    fn check_time(&self) -> nix::Result<()> {
        if Instant::now() >= self.late {
            return Err(Errno::ETIMEDOUT);
        }
        Ok(())
    }

    /// Only the account's own files. Others may have locked theirs for a reason.
    fn is_locked(&self, about: &FileStat) -> bool {
        about.st_uid == self.number && about.st_flags & LOCKED != 0
    }
}

/// What macOS keeps, and what somebody else has just changed, isn't a problem here.
fn is_done(result: nix::Result<()>) -> nix::Result<bool> {
    match result {
        Ok(()) => Ok(true),
        Err(
            Errno::EPERM
            | Errno::EACCES
            | Errno::ENOENT
            | Errno::EEXIST
            | Errno::ENOTEMPTY
            | Errno::ENOTDIR
            | Errno::EISDIR
            | Errno::ELOOP
            | Errno::EBUSY,
        ) => Ok(false),
        Err(error) => Err(error),
    }
}

fn look(folder: &OwnedFd, name: &CStr) -> nix::Result<Option<FileStat>> {
    match fstatat(folder, name, AtFlags::AT_SYMLINK_NOFOLLOW) {
        Ok(about) => Ok(Some(about)),
        Err(Errno::ENOENT | Errno::EPERM | Errno::EACCES) => Ok(None),
        Err(error) => Err(error),
    }
}

fn is_folder(about: &FileStat) -> bool {
    SFlag::from_bits_truncate(about.st_mode) & SFlag::S_IFMT == SFlag::S_IFDIR
}

/// Anybody can lock their own files, and then not even root can delete them. Only `chflags` can do this
/// without `unsafe` code here. It starts in this very folder, wherever that is by now, and with `-h` it
/// changes a link itself. Whether it worked shows when they are deleted.
fn unlock(folder: &OwnedFd, names: &[&CStr]) {
    if names.is_empty() || fchdir(folder).is_err() {
        return;
    }
    let mut chflags = command(CHFLAGS, &["-h", "nouchg,nouappnd"]);
    for name in names {
        chflags.arg(OsStr::from_bytes(&[b"./", name.to_bytes()].concat()));
    }
    let _ = chflags.current_dir(".").output();
    let _ = set_current_dir("/");
}

#[cfg(test)]
mod tests {
    use std::{
        fs::{self, File},
        os::unix::fs::{MetadataExt, symlink},
        sync::atomic::{AtomicBool, Ordering},
        thread::scope,
        time::Duration,
    };

    use super::*;

    fn soon() -> Instant {
        Instant::now() + Duration::from_secs(60)
    }

    fn count(folder: &Path) -> usize {
        fs::read_dir(folder).unwrap().count()
    }

    #[test]
    fn clears_a_folder_and_nothing_else() {
        let all = tempfile::tempdir().unwrap();
        let at = |path: &str| all.path().join(path);
        let us = fs::metadata(all.path()).unwrap().uid();
        for folder in ["own/locked", "own/moved-1/x", "others"] {
            fs::create_dir_all(at(folder)).unwrap();
        }
        for file in [
            "own/-rf",
            "own/locked/a b\nc",
            "own/locked/two",
            "others/note",
        ] {
            fs::write(at(file), "").unwrap();
        }
        symlink(at("others"), at("own/link")).unwrap();
        let mut deep = at("own/deep");
        fs::create_dir(&deep).unwrap();
        for _ in 0..200 {
            deep.push("in");
            fs::create_dir(&deep).unwrap();
        }
        let lock = |path: &str| {
            let mut chflags = command(CHFLAGS, &["-h", "uchg"]);
            assert!(chflags.arg(at(path)).status().unwrap().success());
        };
        for path in [
            "own/-rf",
            "own/link",
            "own/locked/two",
            "own/locked",
            "own",
            "others/note",
        ] {
            lock(path);
        }

        let own = OwnedFd::from(File::open(at("own")).unwrap());
        assert_eq!(clear(&own, us, Instant::now()), Err(Errno::ETIMEDOUT));
        clear(&own, us, soon()).unwrap();
        assert_eq!(count(&at("own")), 0);
        assert!(at("others/note").exists());

        // Of somebody else, it only opens what they left open.
        fs::write(at("own/file"), "").unwrap();
        lock("own/file");
        clear(&own, us + 1, soon()).unwrap();
        assert_eq!(count(&at("own")), 1);
        clear_of(&at("own"), us + 1, soon()).unwrap();
        assert_eq!(count(&at("own")), 1);
        fs::create_dir_all(at("own/folder/in")).unwrap();
        symlink(at("others"), at("own/link")).unwrap();
        // Everything in there seems to be of somebody else.
        let folder = OwnedFd::from(File::open(at("own/folder")).unwrap());
        clear_folder(&folder, us + 1, true, soon()).unwrap();
        assert_eq!(count(&at("own/folder")), 1);
        clear_of(&at("own"), us, soon()).unwrap();
        assert_eq!(count(&at("own")), 0);
        assert!(at("others/note").exists());
        unlock(
            &OwnedFd::from(File::open(at("others")).unwrap()),
            &[c"note"],
        );
    }

    /// As another account could, in a folder that the sandbox had opened for everybody.
    #[test]
    fn never_follows_a_link_that_replaces_a_folder() {
        let all = tempfile::tempdir().unwrap();
        let at = |path: &str| all.path().join(path);
        fs::create_dir_all(at("others/in")).unwrap();
        for number in 0..50 {
            fs::write(at(&format!("others/{number}")), "").unwrap();
            fs::write(at(&format!("others/in/{number}")), "").unwrap();
        }
        fs::create_dir(at("own")).unwrap();
        symlink(at("others"), at("link")).unwrap();
        let us = fs::metadata(all.path()).unwrap().uid();
        let (own, has_ended) = (
            File::open(at("own")).unwrap().into(),
            AtomicBool::new(false),
        );
        scope(|scope| {
            scope.spawn(|| {
                while !has_ended.load(Ordering::Relaxed) {
                    let _ = fs::create_dir_all(at("own/swapped/in"));
                    let _ = fs::write(at("own/swapped/in/file"), "");
                    let _ = fs::rename(at("own/swapped"), at("away"));
                    let _ = fs::rename(at("link"), at("own/swapped"));
                    let _ = fs::rename(at("own/swapped"), at("link"));
                    let _ = fs::remove_dir_all(at("away"));
                    if !at("link").is_symlink() {
                        let _ = fs::remove_dir_all(at("link"));
                        let _ = symlink(at("others"), at("link"));
                    }
                }
            });
            for _ in 0..3000 {
                clear(&own, us, soon()).unwrap();
            }
            has_ended.store(true, Ordering::Relaxed);
        });
        assert_eq!((count(&at("others")), count(&at("others/in"))), (51, 50));
    }
}
