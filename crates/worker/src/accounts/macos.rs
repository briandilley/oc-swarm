//! What macOS has instead of systemd and groups of processes. It has no numbers for an account as a whole,
//! so this adds up its programs. `ps` may look at those of every account.

use std::{
    collections::HashMap,
    path::Path,
    process::Stdio,
    sync::{Mutex, PoisonError},
    time::Duration,
};

use anyhow::{Context, bail, ensure};
use tokio::{process::Command, time::timeout};

use crate::backend::{Activity, System};

/// Fixed, and only root can put something there.
pub const SOCKET: &str = "/var/run/swarm-accounts.sock";
/// The helper has macOS keep an agent daemon to its allowed destinations.
pub const AGENTS: Option<System> = Some(System::MacOs);
/// What launchd knows about the program.
const SERVICE: &str = "/Library/LaunchDaemons/swarm-accounts.plist";
const PS: &str = "/bin/ps";
/// The same as elsewhere, but first it forgets that Xcode's Git keeps logins in a keychain. Git reads
/// Xcode's settings before these, and those of the sandbox's person after them.
pub const GIT_SETTINGS: &str =
    "[credential]\n\thelper =\n[include]\n\tpath = /etc/gitconfig\n\tpath = ~/.swarm-git\n";
const LONGEST_LOOK: Duration = Duration::from_secs(3);

const NOT_INSTALLED: &str = "This Mac doesn't have the program yet that makes accounts for sandboxes, such as \
     for work with Xcode. To install it, run this there, as the user who runs Docker: \
     oc-swarm host --macos-sandboxes";
pub const TURNED_OFF: &str = "The program that makes accounts for sandboxes is turned off on this Mac. \
     Run this there: sudo launchctl bootstrap system /Library/LaunchDaemons/swarm-accounts.plist";
pub const NOT_ALLOWED: &str = "The user that runs this Mac's worker may not ask the program that makes \
     accounts. Change SockPathOwner in /Library/LaunchDaemons/swarm-accounts.plist to that user's number. \
     Then run this there: sudo launchctl bootout system/swarm-accounts; sudo launchctl bootstrap system \
     /Library/LaunchDaemons/swarm-accounts.plist";
pub const NO_ANSWER: &str = "The program that makes accounts for sandboxes ended without an answer. If \
     that doesn't change in a minute, this file on the Mac says more: /Library/Logs/swarm-accounts.log";

/// Why there is no socket.
pub fn nobody_there() -> &'static str {
    if Path::new(SERVICE).exists() {
        TURNED_OFF
    } else {
        NOT_INSTALLED
    }
}

pub fn why_it_ended(_number: u32) -> String {
    "If that happens again, an administrator can look into this file on the Mac: \
     /Library/Logs/swarm-accounts.log"
        .into()
}

/// Nobody else gives out numbers for containers on a Mac.
pub fn warning() -> Option<String> {
    None
}

/// Remembers what each program has used, because macOS forgets that once the program has ended.
#[derive(Default)]
pub struct Uses(Mutex<Seen>);

#[derive(Default)]
struct Seen {
    /// The account and the processor time of each program, by its number.
    programs: HashMap<u32, (u32, Duration)>,
    /// Of each account, also of programs that have ended.
    cpu_time: HashMap<u32, Duration>,
}

/// At one moment. Only has accounts in which something runs.
#[derive(Default)]
pub struct Look(HashMap<u32, Activity>);

impl Look {
    /// Whether anything runs in the account.
    pub fn any(&self, number: u32) -> bool {
        self.0.contains_key(&number)
    }

    /// Nothing if it has just ended.
    pub fn of(&self, number: u32) -> anyhow::Result<Option<Activity>> {
        Ok(self.0.get(&number).copied())
    }
}

impl Uses {
    pub async fn look(&self) -> anyhow::Result<Look> {
        let mut ps = Command::new(PS);
        ps.args(["-axo", "pid=,uid=,rss=,time=,stat="]);
        // Otherwise the time may have a comma in it.
        ps.env_clear().env("LC_ALL", "C").stdin(Stdio::null());
        let done = timeout(LONGEST_LOOK, ps.kill_on_drop(true).output()).await;
        let done = done.context("macOS doesn't say in time what runs")??;
        ensure!(done.status.success(), "ps ended with {}", done.status);
        let mut seen = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        seen.add_up(&String::from_utf8_lossy(&done.stdout))
    }
}

impl Seen {
    /// A program that started and ended between two looks is missing. Memory that several programs share
    /// counts for each of them, so this is rather too much than too little.
    fn add_up(&mut self, all: &str) -> anyhow::Result<Look> {
        let (mut now, mut look) = (HashMap::new(), Look::default());
        for line in all.lines() {
            let words: Vec<_> = line.split_whitespace().collect();
            let [program, account, memory, cpu_time, state] = words[..] else {
                bail!("an unusual line about a program: {line:?}");
            };
            // It has ended, but whoever started it hasn't taken note yet. Numbers below 0 are of macOS.
            let Some(account) = account.parse().ok().filter(|_| !state.starts_with('Z')) else {
                continue;
            };
            let program = program.parse()?;
            let kilobytes: u64 = memory.parse()?;
            let cpu_time = duration(cpu_time).with_context(|| format!("unusual: {line:?}"))?;
            now.insert(program, (account, cpu_time));
            let before = self.programs.get(&program);
            // Another program can have the same number by now.
            let before = before.filter(|one| one.0 == account && one.1 <= cpu_time);
            let total = self.cpu_time.entry(account).or_default();
            *total += cpu_time - before.map(|one| one.1).unwrap_or_default();
            let used = look.0.entry(account).or_insert(Activity {
                cpu_time: Duration::ZERO,
                memory_bytes: 0,
            });
            used.cpu_time = *total;
            used.memory_bytes += kilobytes * 1024;
        }
        ensure!(!now.is_empty(), "macOS says that nothing runs");
        self.programs = now;
        self.cpu_time.retain(|account, _| look.any(*account));
        Ok(look)
    }
}

/// From `61:41.79`, which are minutes and seconds. `ps` has no hours.
fn duration(text: &str) -> Option<Duration> {
    let (minutes, seconds) = text.split_once(':')?;
    let (seconds, hundredths) = seconds.split_once('.')?;
    let number = |text: &str| text.parse::<u64>().ok();
    let seconds = number(minutes)? * 60 + number(seconds)?;
    Some(Duration::from_millis(
        seconds * 1000 + number(hundredths)? * 10,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adds_up_the_programs_of_an_account() {
        let mut seen = Seen::default();
        let mut look = |all: &str| seen.add_up(all).unwrap();
        let of = |look: &Look, number| {
            let used = look.of(number).unwrap()?;
            Some((used.cpu_time.as_millis(), used.memory_bytes / 1024))
        };
        let first = look(
            "    1     0  100  61:41.79 Ss\n   20 70001 2000   0:10.50 S\n   21 70001 3000   1:00.00 R+\n   \
             22    -2    5   0:00.01 S\n   23 70002    0   0:00.00 Z\n",
        );
        assert_eq!(of(&first, 0), Some((3_701_790, 100)));
        assert_eq!(of(&first, 70001), Some((70_500, 5000)));
        assert!(first.any(70001) && !first.any(70002) && !first.any(70003));

        // What a program has used still counts after its end.
        let second = look("20 70001 2000 0:12.00 S\n24 70001 10 0:01.00 S\n");
        assert_eq!(of(&second, 70001), Some((73_000, 2010)));
        // Another one has the number of the old one.
        let third = look("20 70001 1 0:00.25 S\n");
        assert_eq!(of(&third, 70001), Some((73_250, 1)));
        // It starts from nothing after a stop.
        assert!(!look("1 0 1 0:00.00 S\n").any(70001));
        assert_eq!(of(&look("30 70001 1 0:01.00 S\n"), 70001), Some((1000, 1)));

        for bad in ["", "1 0 1 S\n", "1 0 x 0:00.00 S\n", "1 0 1 1-00:00 S\n"] {
            assert!(seen.add_up(bad).is_err(), "{bad}");
        }
    }

    /// With the Git of this Mac, which may be the one of Xcode.
    #[test]
    fn logins_never_get_into_a_keychain() {
        assert!(GIT_SETTINGS.ends_with(swarm_protocol::GIT_SETTINGS));
        let folder = tempfile::tempdir().unwrap();
        let helpers = |settings: &str| {
            let file = folder.path().join("gitconfig");
            std::fs::write(&file, settings).unwrap();
            let mut git = std::process::Command::new("/usr/bin/git");
            git.args(["config", "--get-all", "credential.helper"]);
            git.current_dir(&folder).env_clear();
            git.env("HOME", folder.path())
                .env("GIT_CONFIG_SYSTEM", file);
            String::from_utf8(git.output().unwrap().stdout).unwrap()
        };
        // What comes after an empty one is all that counts.
        let last = helpers(GIT_SETTINGS);
        assert_eq!(last.lines().last(), Some(""), "{last:?}");
        std::fs::write(
            folder.path().join(".gitconfig"),
            "[credential]\n\thelper = own\n",
        )
        .unwrap();
        assert!(helpers(GIT_SETTINGS).ends_with("\nown\n"));
    }

    #[tokio::test]
    async fn sees_what_runs_here() {
        let look = Uses::default().look().await.unwrap();
        let ours = look.of(rustix::process::getuid().as_raw()).unwrap();
        assert!(ours.unwrap().memory_bytes > 1024 * 1024);
        assert!(look.any(0) && !look.any(99_999));
    }
}
