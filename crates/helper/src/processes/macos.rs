//! macOS says what belongs to this account through `libproc`. Processes of others are left out.
//!
//! It has nothing like Linux's "subreaper": a process whose parent has ended becomes a child of
//! launchd, and macOS doesn't say any more who started it. So a supervisor recognizes its own by
//! three things that processes pass on to those they start: their parent, their session, and a mark in
//! their environment.
//!
//! **Some can escape from the end of a command.** One has to start a session of its own and lose its
//! parent before the supervisor has looked, which is once per second. If its environment also has no
//! mark, nothing leads to it any more. Whoever wants that can remove the mark, and macOS doesn't show
//! the environment of programs that come with it, such as `screen`. These still end with their
//! sandbox, because that goes by account.

use std::{
    collections::HashSet,
    ffi::OsString,
    io,
    os::unix::ffi::OsStringExt,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

use rustix::process::{Pid, getpid, getsid, getuid, setsid};
use tokio::time::sleep;

use crate::libproc;

/// Tells a supervisor which processes are its own. Its number is what comes after that.
const MARK: &str = "SWARM_SUPERVISOR";
/// How often a supervisor looks whether something has ended that isn't its child.
const PAUSE: Duration = Duration::from_secs(1);

/// This program itself. If a newer file replaced it, that is the newer one, because macOS can't start
/// a file that has no name any more.
pub fn own_file() -> io::Result<PathBuf> {
    std::env::current_exe()
}

/// All processes of this account.
pub fn all() -> impl Iterator<Item = Pid> {
    let all = libproc::processes_of(getuid().as_raw());
    all.unwrap_or_default().into_iter()
}

/// Always, because `all` leaves out those of others.
pub fn is_ours(_: Pid) -> bool {
    true
}

/// What it was started with. The name of the program comes first. Empty if it has ended.
pub fn arguments(process: Pid) -> Vec<Vec<u8>> {
    let started = libproc::started_with(process);
    let started = started.and_then(|all| Started::parse(&all));
    started.map_or_else(Vec::new, |started| started.arguments)
}

/// The file of its program. Nothing for what has just ended.
pub fn file(process: Pid) -> Option<PathBuf> {
    match libproc::path_of(process) {
        Some(path) => Some(OsString::from_vec(path).into()),
        // It was replaced or deleted since. Unlike on Linux, a process can't change its name.
        None => name(process).map(PathBuf::from),
    }
}

/// Whether it only runs because the system does, and nobody here started it. macOS runs some of its own
/// services in each account.
pub fn is_system(file: &Path) -> bool {
    let folders = ["/System/Library", "/usr/libexec", "/usr/sbin"];
    folders.iter().any(|folder| file.starts_with(folder))
}

/// Who started it, unless that has ended.
pub fn parent(process: Pid) -> Option<Pid> {
    Pid::from_raw(About::read(process)?.parent)
}

/// The first letters of its file's name.
pub fn name(process: Pid) -> Option<String> {
    let about = About::read(process)?;
    let name = about.name.split(|byte| *byte == 0).next()?;
    (!name.is_empty()).then(|| String::from_utf8_lossy(name).into_owned())
}

/// Part of what `KERN_PROCARGS2` says. How it is laid out is in `exec_copyout_strings` and
/// `sysctl_procargsx` of macOS's kernel, and `ps` reads it in the same way.
struct Started {
    arguments: Vec<Vec<u8>>,
    /// Empty for programs that come with macOS, unless its protection of the system is off.
    environment: Vec<Vec<u8>>,
}

impl Started {
    fn parse(all: &[u8]) -> Option<Self> {
        let count = libproc::number(all, 0)? as usize;
        let rest = &all[4..];
        // The path of its file, then zeros up to the next full word.
        let rest = &rest[rest.iter().position(|byte| *byte == 0)?..];
        let rest = &rest[rest.iter().position(|byte| *byte != 0)?..];
        let mut words = rest.split(|byte| *byte == 0).map(<[u8]>::to_vec);
        let arguments = words.by_ref().take(count).collect();
        Some(Self {
            arguments,
            environment: words.collect(),
        })
    }
}

/// `proc_bsdshortinfo` from `sys/proc_info.h`. macOS doesn't say it about a process that has ended.
struct About {
    parent: i32,
    group: i32,
    name: [u8; 16],
}

impl About {
    fn read(process: Pid) -> Option<Self> {
        let all: [u8; 64] = libproc::about(process, libc::PROC_PIDT_SHORTBSDINFO)?;
        let number = |at| libproc::number(&all, at);
        Some(Self {
            parent: number(4)?.cast_signed(),
            group: number(8)?.cast_signed(),
            name: all[16..32].try_into().ok()?,
        })
    }
}

/// A process with all that it passes on.
struct Member {
    process: Pid,
    parent: i32,
    group: i32,
    session: Pid,
}

impl Member {
    fn read(process: Pid) -> Option<Self> {
        let about = About::read(process)?;
        Some(Self {
            process,
            parent: about.parent,
            group: about.group,
            session: getsid(Some(process)).ok()?,
        })
    }
}

/// A supervisor and everything that it started, as far as macOS lets us know.
pub struct Family {
    supervisor: Option<Pid>,
    /// Those in this process group belong to it too.
    group: Option<Pid>,
    /// The sessions that it starts with.
    own: Vec<Pid>,
    /// Others that something of it was in when this last looked. As long as anything is left in
    /// there, macOS gives that number to nobody else.
    others: HashSet<Pid>,
}

impl Family {
    /// Makes this process a supervisor. Has to come before it starts any.
    pub fn adopt() -> io::Result<Self> {
        Ok(Self::of(Some(getpid()), None, setsid()?))
    }

    /// What is left of a command whose supervisor was ended. It is found in the same way as before.
    pub fn without_supervisor(supervisor: Option<Pid>, command: Pid) -> Self {
        // Without the supervisor's number, the command's own stands for a session that is empty.
        let session = supervisor.unwrap_or(command);
        Self::of(supervisor, Some(command), session)
    }

    fn of(supervisor: Option<Pid>, group: Option<Pid>, session: Pid) -> Self {
        Self {
            supervisor,
            group,
            own: vec![session],
            others: HashSet::new(),
        }
    }

    /// Has to be done to each command that a supervisor starts.
    pub fn mark(&self, command: &mut Command) {
        command.env(MARK, number(getpid()).to_string());
    }

    /// Has to hear of each process that starts a session of its own.
    pub fn add_session_of(&mut self, process: Pid) {
        self.own.push(process);
    }

    /// Everything but the supervisor itself.
    pub fn running(&mut self) -> Vec<Pid> {
        let all = all().filter(|process| *process != getpid());
        let mut left: Vec<_> = all.filter_map(Member::read).collect();
        let mut sessions: HashSet<_> = self.own.iter().copied().collect();
        sessions.extend(self.others.drain());
        let mark = self.supervisor.map(|one| format!("{MARK}={}", number(one)));
        // Once for each, and not for those in our sessions, because it takes longer than the rest.
        let marked = left
            .iter()
            .filter(|one| !sessions.contains(&one.session))
            .filter(|one| mark.as_ref().is_some_and(|mark| has(one.process, mark)));
        let marked: HashSet<_> = marked.map(|one| one.process).collect();
        let mut found = Vec::new();
        let mut parents: HashSet<i32> = self.supervisor.into_iter().map(number).collect();
        loop {
            let before = found.len();
            left.retain(|one| {
                let is_ours = parents.contains(&one.parent)
                    || sessions.contains(&one.session)
                    || self.group.is_some_and(|group| number(group) == one.group)
                    || marked.contains(&one.process);
                if is_ours {
                    parents.insert(number(one.process));
                    sessions.insert(one.session);
                    self.others.insert(one.session);
                    found.push(one.process);
                }
                !is_ours
            });
            if found.len() == before {
                return found;
            }
        }
    }

    /// Asked once a supervisor has no children left. Others may still run, as children of launchd.
    /// Looks twice, because one can start another and end while this looks.
    pub fn is_gone(&mut self) -> bool {
        // It always finds at least this process, unless it can't tell.
        all().next().is_some() && self.running().is_empty() && self.running().is_empty()
    }

    /// Returns when something may have ended without a signal to its supervisor.
    pub async fn may_have_changed(&self) {
        sleep(PAUSE).await;
    }
}

/// Whether a process got this in its environment.
fn has(process: Pid, mark: &str) -> bool {
    let started = libproc::started_with(process);
    let started = started.and_then(|all| Started::parse(&all));
    started.is_some_and(|started| {
        let mut environment = started.environment.iter();
        environment.any(|one| one == mark.as_bytes())
    })
}

fn number(process: Pid) -> i32 {
    process.as_raw_nonzero().get()
}

#[cfg(test)]
mod tests {
    use std::process::Stdio;

    use super::*;

    #[test]
    fn reads_arguments_and_environment() {
        let mut all = 3_i32.to_ne_bytes().to_vec();
        all.extend(b"/opt/bin/node\0\0\0\0node\0\0a b\0HOME=/alex\0SWARM_SUPERVISOR=70\0\0");
        let started = Started::parse(&all).unwrap();
        assert_eq!(started.arguments, [&b"node"[..], b"", b"a b"]);
        assert_eq!(started.environment[0], b"HOME=/alex");
        assert!(started.environment.contains(&b"SWARM_SUPERVISOR=70".into()));

        // A process can write there what it wants.
        for broken in [
            &b""[..],
            b"\x01\0",
            b"\xff\xff\xff\xffnode",
            b"\0\0\0\0\0\0\0",
        ] {
            assert!(Started::parse(broken).is_none());
        }
        let endless = [&[0xff; 4][..], b"node\0\0node\0"].concat();
        assert_eq!(Started::parse(&endless).unwrap().environment.len(), 0);
    }

    #[test]
    fn knows_what_a_program_is() {
        let mut nap = Command::new("/bin/sleep");
        let mut nap = nap.arg("60").stdin(Stdio::null()).spawn().unwrap();
        let process = Pid::from_child(&nap);
        let found = (file(process), name(process), arguments(process));
        let is_there = all().any(|one| one == process);
        nap.kill().unwrap();
        nap.wait().unwrap();
        assert_eq!(found.0, Some("/bin/sleep".into()));
        assert_eq!(found.1.as_deref(), Some("sleep"));
        assert_eq!(found.2, [&b"/bin/sleep"[..], b"60"]);
        assert!(is_there);
        assert!(all().all(|one| one != process));
        // launchd belongs to somebody else, whose arguments are none of our business.
        let first = Pid::from_raw(1).unwrap();
        assert!(all().all(|one| one != first) && arguments(first).is_empty());
    }
}
