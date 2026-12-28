//! Ends everything that runs in an account, however it was started.
//!
//! Linux can send a signal to every program that the sender may reach. For an ordinary user, those
//! are its own. For root, that is the whole computer. So this happens in a process of its own, which
//! gives up root's rights for good, and then looks at itself before it sends anything.
//!
//! **Nothing escapes a signal that was sent.** Linux keeps its list of processes locked while it goes
//! through all of them (`kill_something_info` in `kernel/signal.c`). A new process needs the same lock
//! to get into the list. If its parent has a deadly signal by then, it isn't made (`copy_process` in
//! `kernel/fork.c`). So each one was in the list in time, or never exists. That is the same from Linux
//! 5.10 to 6.18.
//!
//! **Nothing in the account can hinder it.** Linux compares the effective number of the sender with the
//! real and the saved one of the target (`kill_ok_by_cred` in `kernel/signal.c`). So only the effective
//! number of this process becomes the account's. Its signal reaches the account, but the account can't
//! end it, halt it, look into it or change it. It can only make it slower.
//!
//! Its real and saved number is one that nobody has, because the signal reaches that one too. If two
//! sandboxes stop at the same time, one of these processes can end the other. Then root starts that one
//! again. That can't go on forever, because whichever ended the other is done.

use std::{
    fmt::Display,
    fs,
    io::Read,
    os::unix::{ffi::OsStrExt, process::ExitStatusExt},
    process::{Command, Stdio},
    thread::sleep,
    time::{Duration, Instant},
};

use nix::{
    errno::Errno,
    sys::signal::{Signal, kill},
    unistd::{Gid, Pid, Uid, getresuid, setgroups, setresgid, setresuid},
};

use crate::{
    records::{NOBODYS_NUMBER, NUMBERS, Records},
    request::Id,
};

/// The word that starts this program as the process that sends the signal.
pub const END: &str = "end";
/// In bytes, of what that process says if it fails.
const MOST_SAID: u64 = 1000;
const LONGEST_STOP: Duration = Duration::from_secs(30);
/// How long that process may take. Usually it's a few milliseconds.
const LONGEST_TRY: Duration = Duration::from_secs(5);
/// How long programs may take to end after the signal, until it's sent again. Nothing new can come from
/// them, but somebody else could start something in the account.
const SEND_AGAIN: Duration = Duration::from_secs(1);

/// Returns once nothing is left. It always sends the signal, because a list of processes can't say that
/// there are none: a program that always replaces itself can be missing from it.
pub fn stop(id: &Id, number: u32) -> Result<(), String> {
    let late = Instant::now() + LONGEST_STOP;
    while Instant::now() < late {
        if !send_signal(id)? {
            continue;
        }
        let again = Instant::now() + SEND_AGAIN;
        while Instant::now() < again {
            if !is_running(number)? {
                return Ok(());
            }
            sleep(Duration::from_millis(20));
        }
    }
    let problem = "Can't end everything in this sandbox. The computer may be very busy, or waiting \
                   for a disk. Try again later.";
    Err(problem.into())
}

/// Starts the process that sends the signal. Says no if that was ended before it was done.
fn send_signal(id: &Id) -> Result<bool, String> {
    let problem = |error: &dyn Display| format!("Can't end the sandbox's programs: {error}");
    let mut process = Command::new("/proc/self/exe")
        .args([END, &id.to_string()])
        .env_clear()
        .current_dir("/")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| problem(&error))?;
    let late = Instant::now() + LONGEST_TRY;
    let done = loop {
        if let Some(done) = process.try_wait().map_err(|error| problem(&error))? {
            break done;
        }
        if Instant::now() >= late {
            // This still has root's rights, so it always works.
            let ended = process.kill().and_then(|()| process.wait());
            break ended.map_err(|error| problem(&error))?;
        }
        sleep(Duration::from_millis(1));
    };
    if done.success() || done.signal().is_some() {
        return Ok(done.success());
    }
    let mut said = String::new();
    let from = process.stderr.take();
    let _ = from.map(|from| from.take(MOST_SAID).read_to_string(&mut said));
    Err(problem(&said.trim()))
}

/// What the process of its own does.
pub fn end(records: &Records, id: &Id) -> Result<(), String> {
    let record = records
        .get(id)?
        .ok_or("There is no record of this sandbox.")?;
    let number = record.number;
    let (user, group) = (Uid::from_raw(number), Gid::from_raw(number));
    let nobody = Uid::from_raw(NOBODYS_NUMBER);
    let become_it = || {
        setgroups(&[])?;
        setresgid(group, group, group)?;
        setresuid(nobody, user, nobody)
    };
    become_it().map_err(|error| format!("Can't become the sandbox's account: {error}."))?;

    Myself::look()?.may_end(number)?;
    match kill(Pid::from_raw(-1), Signal::SIGKILL) {
        // Nothing is left.
        Ok(()) | Err(Errno::ESRCH) => Ok(()),
        Err(error) => Err(format!("Can't send the signal: {error}.")),
    }
}

/// Who this process is by now.
struct Myself {
    /// Real, effective and saved.
    users: [u32; 3],
    capabilities: [u64; 4],
}

impl Myself {
    fn look() -> Result<Self, String> {
        let users = getresuid().map_err(|error| format!("Can't tell who this is: {error}."))?;
        let status = fs::read_to_string("/proc/self/status");
        let status = status.map_err(|error| format!("Can't tell its rights: {error}."))?;
        Ok(Self {
            users: [users.real, users.effective, users.saved].map(Uid::as_raw),
            capabilities: capabilities_of(&status).ok_or("Can't read its rights.")?,
        })
    }

    /// The signal reaches whatever has the real or the effective number of this process, and with
    /// capabilities the whole computer. Without root in any of its numbers, it can't get them back.
    fn may_end(&self, number: u32) -> Result<(), String> {
        if !NUMBERS.contains(&number) {
            return Err(format!("{number} isn't the number of a sandbox."));
        }
        if self.users != [NOBODYS_NUMBER, number, NOBODYS_NUMBER] {
            return Err(format!("This runs as {:?} to end {number}.", self.users));
        }
        if self.capabilities != [0; 4] {
            return Err("This still has capabilities of root.".into());
        }
        Ok(())
    }
}

/// What this process has, could take, or would pass on.
fn capabilities_of(status: &str) -> Option<[u64; 4]> {
    let read = |kind: &str| {
        let value = status.lines().find_map(|line| line.strip_prefix(kind))?;
        u64::from_str_radix(value.trim(), 16).ok()
    };
    Some([
        read("CapInh:")?,
        read("CapPrm:")?,
        read("CapEff:")?,
        read("CapAmb:")?,
    ])
}

/// Whether any program has this number, also as one that it could go back to.
fn is_running(number: u32) -> Result<bool, String> {
    let all =
        fs::read_dir("/proc").map_err(|error| format!("Can't look for programs: {error}."))?;
    Ok(all.flatten().any(|process| {
        let is_process = process
            .file_name()
            .as_bytes()
            .iter()
            .all(u8::is_ascii_digit);
        // It may have ended by now.
        let status = is_process.then(|| fs::read(process.path().join("status")));
        let status = status.and_then(Result::ok).unwrap_or_default();
        runs_as(&String::from_utf8_lossy(&status), number)
    }))
}

fn runs_as(status: &str, number: u32) -> bool {
    let find = |kind: &str| status.lines().find_map(|line| line.strip_prefix(kind));
    // One that has ended stays in the list until whoever started it takes note.
    let has_ended = find("State:").is_some_and(|state| state.trim().starts_with(['Z', 'X']));
    let number = number.to_string();
    let mut users = find("Uid:").unwrap_or_default().split_whitespace().take(3);
    !has_ended && users.any(|user| user == number)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Without any of these checks, the signal could reach the whole computer.
    #[test]
    fn only_sends_the_signal_to_the_account() {
        let (us, nobody) = (70001, NOBODYS_NUMBER);
        let right = [nobody, us, nobody];
        let may_end = |number, users, capabilities| {
            let myself = Myself {
                users,
                capabilities,
            };
            myself.may_end(number).is_ok()
        };
        assert!(may_end(us, right, [0; 4]));
        for at in 0..3 {
            for other in [0, 1000, 70002] {
                let mut users = right;
                users[at] = other;
                assert!(!may_end(us, users, [0; 4]), "{users:?}");
            }
        }
        // With these, programs in the account could end it first.
        for users in [[us; 3], [us, us, nobody], [nobody, us, us]] {
            assert!(!may_end(us, users, [0; 4]), "{users:?}");
        }
        for number in [0, 1000, 69999, NOBODYS_NUMBER, 100_000, u32::MAX] {
            assert!(!may_end(number, [nobody, number, nobody], [0; 4]));
        }
        for at in 0..4 {
            let mut capabilities = [0; 4];
            capabilities[at] = 1 << 5;
            assert!(!may_end(us, right, capabilities), "{at}");
        }
    }

    #[test]
    fn reads_what_linux_says() {
        let status = "State:\tS (sleeping)\nUid:\t1500\t70001\t0\t70002\nCapInh:\t0000000000000001\n\
             CapPrm:\t00000000a80425fb\nCapEff:\t0000000000000020\nCapBnd:\tffffffffffffffff\n\
             CapAmb:\t0000000000000000\n";
        assert_eq!(capabilities_of(status), Some([1, 0xa804_25fb, 0x20, 0]));
        for missing in ["CapInh", "CapPrm", "CapEff", "CapAmb"] {
            assert_eq!(capabilities_of(&status.replace(missing, "x")), None);
        }
        assert_eq!(capabilities_of(&status.replace("a80425fb", "all")), None);

        for (number, runs) in [
            (1500, true),
            (70001, true),
            (0, true),
            (70002, false),
            (7000, false),
        ] {
            assert_eq!(runs_as(status, number), runs, "{number}");
        }
        assert!(!runs_as(
            &status.replace("S (sleeping)", "Z (zombie)"),
            70001
        ));
        assert!(!runs_as("", 0));
    }
}
