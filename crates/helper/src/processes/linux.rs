//! Linux says everything about processes in `/proc`.

use std::{
    collections::HashMap,
    fs, io,
    path::{Path, PathBuf},
    process::Command,
};

use rustix::process::{Pid, geteuid, getpid, set_child_subreaper};

/// This program itself, also after a newer file replaced its own.
pub fn own_file() -> io::Result<PathBuf> {
    Ok("/proc/self/exe".into())
}

pub fn all() -> impl Iterator<Item = Pid> {
    let all = fs::read_dir("/proc").into_iter().flatten().flatten();
    all.filter_map(|process| Pid::from_raw(process.file_name().to_str()?.parse().ok()?))
}

/// Whether it runs as the same user. Others on the computer can call theirs whatever they like.
pub fn is_ours(process: Pid) -> bool {
    let status = fs::read(format!("/proc/{}/status", number(process))).unwrap_or_default();
    let status = String::from_utf8_lossy(&status);
    let mut users = status.lines().filter_map(|line| line.strip_prefix("Uid:"));
    // The second one is what counts for its rights.
    let user = users.next().and_then(|all| all.split_whitespace().nth(1));
    user.is_some_and(|user| user.parse() == Ok(geteuid().as_raw()))
}

/// What it was started with. The name of the program comes first. Empty if it has ended.
pub fn arguments(process: Pid) -> Vec<Vec<u8>> {
    let line = fs::read(format!("/proc/{}/cmdline", number(process))).unwrap_or_default();
    line.split(|byte| *byte == 0).map(<[u8]>::to_vec).collect()
}

/// The file of its program. Nothing for what belongs to Linux itself, and for what has just ended.
pub fn file(process: Pid) -> Option<PathBuf> {
    let file = fs::read_link(format!("/proc/{}/exe", number(process))).ok()?;
    // Also of one that was replaced or deleted since, such as by an update.
    let name = file.file_name()?.to_string_lossy();
    match name.strip_suffix(" (deleted)") {
        Some(name) => Some(file.with_file_name(name)),
        None => Some(file),
    }
}

/// Whether it only runs because the system does, and nobody here started it.
pub fn is_system(_: &Path) -> bool {
    // The files of those can't be seen from here.
    false
}

/// What it calls itself.
pub fn name(process: Pid) -> Option<String> {
    let name = fs::read_to_string(format!("/proc/{}/comm", number(process))).ok()?;
    Some(name.trim().to_owned())
}

/// A process and everything that it started, however that was started.
pub struct Family {
    first: Pid,
    /// Those in this process group belong to it too.
    group: Option<Pid>,
}

impl Family {
    /// Everything that descends from this process.
    pub fn own() -> Self {
        Self {
            first: getpid(),
            group: None,
        }
    }

    /// The same, and makes Linux keep it together: processes whose own parents have ended become
    /// children of this one. Has to come before it starts any.
    pub fn adopt() -> io::Result<Self> {
        set_child_subreaper(Some(getpid()))?;
        Ok(Self::own())
    }

    /// What is left of a command whose supervisor was ended. Nothing adopts what it starts any
    /// more, so this finds only its descendants and its own group.
    pub fn without_supervisor(_: Option<Pid>, command: Pid) -> Self {
        Self {
            first: command,
            group: Some(command),
        }
    }

    /// Has to be done to each command that a supervisor starts. Linux needs no mark.
    pub fn mark(&self, _: &mut Command) {}

    /// Has to hear of each process that starts a session of its own. Linux finds it anyway.
    pub fn add_session_of(&mut self, _: Pid) {}

    pub fn running(&mut self) -> Vec<Pid> {
        let mut found = descendants(self.first);
        if let Some(group) = self.group {
            let is_in = |process: &Pid| {
                parent_and_group(*process).is_some_and(|(_, one)| one == number(group))
            };
            found.extend(all().filter(is_in));
        }
        found
    }

    /// Asked once a supervisor has no children left. Then nothing is left, because Linux makes
    /// all others its children too.
    pub fn is_gone(&mut self) -> bool {
        true
    }

    /// Returns when something may have ended without a signal to its supervisor. Linux always
    /// sends one.
    pub async fn may_have_changed(&self) {
        std::future::pending().await
    }
}

fn number(process: Pid) -> i32 {
    process.as_raw_nonzero().get()
}

fn descendants(of: Pid) -> Vec<Pid> {
    let mut children: HashMap<i32, Vec<Pid>> = HashMap::new();
    for process in all() {
        if let Some((parent, _)) = parent_and_group(process) {
            children.entry(parent).or_default().push(process);
        }
    }
    let mut found = Vec::new();
    let mut next = vec![of];
    while let Some(parent) = next.pop() {
        let children = children.remove(&number(parent)).unwrap_or_default();
        found.extend(&children);
        next.extend(children);
    }
    found
}

/// Who started it, unless that has ended.
pub fn parent(process: Pid) -> Option<Pid> {
    Pid::from_raw(parent_and_group(process)?.0)
}

fn parent_and_group(process: Pid) -> Option<(i32, i32)> {
    // The name comes first, in parentheses, and may itself contain anything.
    let status = fs::read(format!("/proc/{}/stat", number(process))).ok()?;
    let status = String::from_utf8_lossy(&status);
    let (_, fields) = status.rsplit_once(')')?;
    let mut fields = fields.split_whitespace().skip(1);
    Some((fields.next()?.parse().ok()?, fields.next()?.parse().ok()?))
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::MetadataExt;

    use super::*;

    #[test]
    fn a_program_keeps_its_name_after_its_file_is_deleted() {
        let folder = std::env::temp_dir().join(format!("swarm-{}", std::process::id()));
        fs::create_dir(&folder).unwrap();
        let program = folder.join("nap");
        // The program itself, because `sleep` may be one file with many others.
        fs::copy("/proc/self/exe", &program).unwrap();
        let mut nap = std::process::Command::new(&program);
        nap.args(["--exact", "processes::system::tests::naps"])
            .arg("--ignored")
            .stdout(std::process::Stdio::null());
        let mut nap = nap.spawn().unwrap();
        fs::remove_dir_all(&folder).unwrap();
        let found = file(Pid::from_child(&nap));
        nap.kill().unwrap();
        nap.wait().unwrap();
        assert_eq!(found, Some(program));
    }

    #[test]
    fn knows_whose_a_process_is() {
        assert!(is_ours(getpid()));
        // Usually root's, but tests may run as root too.
        let first = Pid::from_raw(1).unwrap();
        let owner = fs::metadata("/proc/1").unwrap().uid();
        assert_eq!(is_ours(first), owner == geteuid().as_raw());
        assert!(!is_ours(Pid::from_raw(i32::MAX).unwrap()));
    }

    #[test]
    #[ignore = "only runs in the test above"]
    fn naps() {
        std::thread::sleep(std::time::Duration::from_secs(60));
    }
}
