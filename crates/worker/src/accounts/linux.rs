//! What only Linux with systemd has.

use std::{
    fs, io,
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::Context;
pub use swarm_protocol::GIT_SETTINGS;

use crate::backend::{Activity, System};

/// Fixed, and only root can put something there.
pub const SOCKET: &str = "/run/swarm-accounts.sock";
/// Nothing here keeps an agent daemon to its allowed destinations.
pub const AGENTS: Option<System> = None;
/// Where Linux says what each running sandbox uses.
const GROUPS: &str = "/sys/fs/cgroup/swarm.slice/swarm-sandboxes.slice";

const NO_SYSTEMD: &str = "Sandboxes directly on the host need systemd, which this host doesn't use. \
     Choose containers or virtual machines instead.";
const NOT_INSTALLED: &str = "The program that makes accounts for sandboxes isn't installed on this \
     host. The guide \"Sandboxes directly on a host\" says how to install it.";
pub const TURNED_OFF: &str = "The program that makes accounts for sandboxes is turned off on this host. \
     Run this there: sudo systemctl enable --now swarm-accounts.socket";
pub const NOT_ALLOWED: &str = "The user that runs this host's worker may not ask the program that makes \
     accounts. Change SocketUser in /etc/systemd/system/swarm-accounts.socket to that user. Then run \
     this there: sudo systemctl daemon-reload && sudo systemctl restart swarm-accounts.socket";
pub const NO_ANSWER: &str = "The program that makes accounts for sandboxes ended without an answer. If \
     that doesn't change in a minute, the host's logs say more: journalctl -u 'swarm-accounts@*'";

/// Why there is no socket.
pub fn nobody_there() -> &'static str {
    // As systemd itself says to find out.
    if Path::new("/run/systemd/system").exists() {
        NOT_INSTALLED
    } else {
        NO_SYSTEMD
    }
}

pub fn why_it_ended(number: u32) -> String {
    format!("An administrator can find the reason on the host with: journalctl -u swarm-{number}")
}

/// Each sandbox has a group of its own, so there is nothing to remember.
#[derive(Default)]
pub struct Uses {}

impl Uses {
    pub async fn look(&self) -> anyhow::Result<Self> {
        Ok(Self {})
    }

    /// Whether anything runs in the account.
    pub fn any(&self, number: u32) -> bool {
        group(number).exists()
    }

    /// Nothing if it has just ended.
    pub fn of(&self, number: u32) -> anyhow::Result<Option<Activity>> {
        activity(&group(number))
    }
}

/// Exists for as long as anything runs in the sandbox.
fn group(number: u32) -> PathBuf {
    Path::new(GROUPS).join(format!("swarm-{number}.service"))
}

/// Nothing if it has just ended.
fn activity(group: &Path) -> anyhow::Result<Option<Activity>> {
    let read = |name: &str| match fs::read_to_string(group.join(name)) {
        Ok(text) => Ok(Some(text)),
        // The second one is what Linux says while it removes the group.
        Err(error)
            if error.kind() == io::ErrorKind::NotFound
                || error.raw_os_error() == Some(rustix::io::Errno::NODEV.raw_os_error()) =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
    };
    let (Some(cpu), Some(memory), Some(details)) = (
        read("cpu.stat")?,
        read("memory.current")?,
        read("memory.stat")?,
    ) else {
        return Ok(None);
    };
    let used = memory.trim().parse::<u64>()?;
    Ok(Some(Activity {
        cpu_time: Duration::from_micros(value(&cpu, "usage_usec")?),
        memory_bytes: used.saturating_sub(value(&details, "inactive_file")?),
    }))
}

/// Finds a line such as `usage_usec 1234`.
fn value(text: &str, name: &str) -> anyhow::Result<u64> {
    let mut lines = text.lines().filter_map(|line| line.split_once(' '));
    let found = lines.find(|(key, _)| *key == name);
    let (_, value) = found.with_context(|| format!("Linux doesn't say {name}"))?;
    Ok(value.parse()?)
}

/// The program only knows the ranges of numbers for containers that are in files.
pub fn warning() -> Option<String> {
    let sources = fs::read_to_string("/etc/nsswitch.conf").ok()?;
    names_subid(&sources).then(|| {
        "This host gets numbers for people's containers from a directory service (subid in \
         /etc/nsswitch.conf). Make sure that it gives out none from 70000 to 99999. Otherwise those \
         people could open files of sandboxes."
            .into()
    })
}

fn names_subid(sources: &str) -> bool {
    let mut lines = sources.lines().map(|line| line.split('#').next());
    lines.any(|line| {
        let (key, from) = line
            .and_then(|line| line.split_once(':'))
            .unwrap_or_default();
        key.trim() == "subid" && from.split_whitespace().any(|from| from != "files")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn warns_about_numbers_that_the_program_does_not_see() {
        assert!(names_subid("passwd: files\nsubid: sss\n"));
        assert!(names_subid(" subid:\tfiles sss # both"));
        for fine in [
            "",
            "passwd: files sss",
            "# subid: sss",
            "subid: files",
            "subid",
        ] {
            assert!(!names_subid(fine), "{fine}");
        }
    }

    #[test]
    fn reads_what_a_sandbox_uses() {
        let folder = tempfile::tempdir().unwrap();
        let write = |name: &str, text: &str| fs::write(folder.path().join(name), text).unwrap();
        assert!(activity(folder.path()).unwrap().is_none());
        write("cpu.stat", "usage_usec 2500000\nuser_usec 1\n");
        write("memory.current", "5000\n");
        write("memory.stat", "anon 1\nfile 3000\ninactive_file 2000\n");
        let used = activity(folder.path()).unwrap().unwrap();
        assert_eq!(used.cpu_time, Duration::from_millis(2500));
        assert_eq!(used.memory_bytes, 3000);
        write("memory.stat", "anon 1\n");
        assert!(activity(folder.path()).is_err());
    }
}
