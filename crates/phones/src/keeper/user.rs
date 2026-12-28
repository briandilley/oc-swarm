//! What happens as somebody's Linux user. The keeper starts this program again for each of these, and it
//! gives up root's rights before it touches anything of theirs.

use std::{
    fs::{self, Permissions},
    io,
    os::unix::{fs::PermissionsExt, process::CommandExt},
    path::{Path, PathBuf},
    process::Command,
};

use landlock::{
    ABI, Access, AccessFs, BitFlags, Ruleset, RulesetAttr, RulesetCreatedAttr, RulesetStatus,
    Scope, path_beneath_rules,
};
use nix::{
    errno::Errno,
    sys::{
        resource::{Resource, setrlimit},
        signal::{Signal, kill},
    },
    unistd::{Gid, Pid, Uid, setgroups, setresgid, setresuid},
};
use rustix::fs::{Mode, OFlags};

use super::{OPENCODE, addresses::address_of, people::home_of, running::socket_of};

/// Belongs to nobody, so nobody can hinder what has it.
const NOBODYS_NUMBER: u32 = 20_000;
/// Threads count too. OpenCode has about 30.
const MOST_THREADS: u64 = 256;
const MOST_OPEN_FILES: u64 = 4096;
/// In bytes. Also ends a log that never stops growing.
const LARGEST_FILE: u64 = 512 * 1024 * 1024;
/// If the container has no memory left, Linux ends whatever has the most of it, but never the keeper.
const ENDS_BEFORE_THE_KEEPER: &str = "500";

/// OpenCode and what it needs to run. Nothing else in the container can be run by people.
const PROGRAMS: [&str; 4] = [OPENCODE, "/lib", "/lib64", "/usr/lib"];
const READABLE: [&str; 6] = [
    "/swarm",
    "/etc",
    // How much memory and how many processors there are.
    "/proc/meminfo",
    "/proc/cpuinfo",
    "/proc/stat",
    "/sys/fs/cgroup",
];
const DEVICES: [&str; 4] = ["/dev/null", "/dev/zero", "/dev/random", "/dev/urandom"];

/// Becomes this user's OpenCode. Returns only if that failed.
pub fn become_opencode(number: u32) -> io::Error {
    let limit = || {
        setrlimit(Resource::RLIMIT_NPROC, MOST_THREADS, MOST_THREADS)?;
        setrlimit(Resource::RLIMIT_NOFILE, MOST_OPEN_FILES, MOST_OPEN_FILES)?;
        setrlimit(Resource::RLIMIT_FSIZE, LARGEST_FILE, LARGEST_FILE)?;
        // It would have the password and the sessions in it.
        setrlimit(Resource::RLIMIT_CORE, 0, 0)?;
        setrlimit(Resource::RLIMIT_MSGQUEUE, 0, 0)?;
        fs::write("/proc/self/oom_score_adj", ENDS_BEFORE_THE_KEEPER)?;
        see_only_own(number)
    };
    if let Err(error) = limit() {
        return error;
    }
    Command::new(OPENCODE)
        .args(["serve", "--stdio", "--port", "0", "--hostname"])
        .arg(address_of(number).to_string())
        // This also gives up all other groups, and with the user every right of root.
        .uid(number)
        .gid(number)
        .current_dir(home_of(number).join("start"))
        .exec()
}

/// Files of others are closed to this user anyway. This also hides which programs run, who has them
/// and what they are connected to.
fn see_only_own(number: u32) -> io::Result<()> {
    let newest = ABI::V10;
    let everything = AccessFs::from_all(newest);
    let read = AccessFs::from_read(newest);
    let look = read & !BitFlags::from(AccessFs::Execute);
    let home = home_of(number);
    let rules = || {
        let status = Ruleset::default()
            .handle_access(everything)?
            .scope(Scope::from_all(newest))?
            .create()?
            .add_rules(path_beneath_rules(PROGRAMS, read))?
            .add_rules(path_beneath_rules(READABLE, look))?
            .add_rules(path_beneath_rules(["/proc/self"], look))?
            .add_rules(path_beneath_rules(DEVICES, everything))?
            .add_rules(path_beneath_rules([socket_of(number)], everything))?
            .add_rules(path_beneath_rules(
                [home],
                everything & !BitFlags::from(AccessFs::Execute),
            ))?
            .restrict_self()?;
        Ok::<_, landlock::RulesetError>(status.ruleset)
    };
    let status = rules().map_err(io::Error::other)?;
    if status == RulesetStatus::NotEnforced {
        eprintln!(
            "This Linux can't hide from people that others use their phones at the same time."
        );
    }
    Ok(())
}

/// Ends everything that this user runs. How it does that, and why nothing gets away, is at the top of
/// `programs.rs` of the program for accounts.
pub fn end_all(number: u32) -> io::Result<()> {
    let (user, group) = (Uid::from_raw(number), Gid::from_raw(number));
    let nobody = Uid::from_raw(NOBODYS_NUMBER);
    setgroups(&[])?;
    setresgid(group, group, group)?;
    setresuid(nobody, user, nobody)?;
    match kill(Pid::from_raw(-1), Signal::SIGKILL) {
        Ok(()) | Err(Errno::ESRCH) => Ok(()),
        Err(error) => Err(error.into()),
    }
}

/// Deletes all files of this user. Nothing of theirs runs any more.
pub fn empty_home(number: u32) -> io::Result<()> {
    let (user, group) = (Uid::from_raw(number), Gid::from_raw(number));
    setgroups(&[])?;
    setresgid(group, group, group)?;
    setresuid(user, user, user)?;
    empty(&home_of(number))
}

/// Folders can be inside each other too deeply for any path. So what is in one moves up first.
fn empty(home: &Path) -> io::Result<()> {
    let open = |folder: &Path| fs::set_permissions(folder, Permissions::from_mode(0o700));
    open(home)?;
    let inside = |folder: &Path| -> io::Result<Vec<(PathBuf, bool)>> {
        fs::read_dir(folder)?
            .map(|one| one.and_then(|one| Ok((one.path(), one.file_type()?.is_dir()))))
            .collect()
    };
    let mut left = inside(home)?;
    let mut moved = 0_u64;
    while let Some((path, is_folder)) = left.pop() {
        if !is_folder {
            fs::remove_file(path)?;
            continue;
        }
        open(&path)?;
        for (child, is_folder) in inside(&path)? {
            if !is_folder {
                fs::remove_file(child)?;
                continue;
            }
            open(&child)?;
            let up = loop {
                let up = home.join(format!("moved-{moved}"));
                moved += 1;
                if fs::symlink_metadata(&up).is_err() {
                    break up;
                }
            };
            fs::rename(child, &up)?;
            left.push((up, true));
        }
        fs::remove_dir(path)?;
    }
    Ok(())
}

/// Keeps what Linux knows about this process in place. Otherwise, it could forget which one the rules
/// allow, and OpenCode couldn't look at itself any more.
pub fn hold_own_place() -> io::Result<()> {
    use std::os::fd::IntoRawFd;
    let flags = OFlags::PATH | OFlags::DIRECTORY;
    let place = rustix::fs::open("/proc/self", flags, Mode::empty())?;
    // OpenCode gets it, and never knows.
    let _ = place.into_raw_fd();
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use super::*;

    #[test]
    fn everything_in_a_folder_goes_and_nothing_else() {
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("stays"), "").unwrap();
        let home = tempfile::tempdir().unwrap();
        symlink(outside.path(), home.path().join("link")).unwrap();
        fs::write(home.path().join("moved-1"), "").unwrap();
        // Deeper than any path can be, and closed on the way.
        let mut deep = home.path().join("a");
        fs::create_dir(&deep).unwrap();
        for _ in 0..40 {
            let next = home.path().join("next");
            fs::create_dir(&next).unwrap();
            let long = "b".repeat(200);
            fs::rename(&deep, next.join(long)).unwrap();
            fs::rename(&next, home.path().join("a")).unwrap();
            deep = home.path().join("a");
            fs::write(deep.join("file"), "").unwrap();
        }
        fs::set_permissions(&deep, Permissions::from_mode(0o0)).unwrap();
        empty(home.path()).unwrap();
        assert_eq!(fs::read_dir(home.path()).unwrap().count(), 0);
        assert!(outside.path().join("stays").exists());
    }
}
