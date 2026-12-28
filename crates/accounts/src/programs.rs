//! Ends everything that runs in an account, however it was started.
//!
//! Linux can send a signal to every program that the sender may reach. For an ordinary user, those
//! are its own. For root, that is the whole computer. So this happens in a process of its own, which
//! gives up root's rights for good, and then looks at itself before it sends anything.

use std::{
    fs,
    os::unix::ffi::OsStrExt,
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
    records::{NUMBERS, Records},
    request::Id,
};

/// The word that starts this program as the process that sends the signal.
pub const END: &str = "end";
const LONGEST_STOP: Duration = Duration::from_secs(30);

/// Returns once nothing is left. Repeats the signal, because programs may start others meanwhile.
pub fn stop(id: &Id, number: u32) -> Result<(), String> {
    let late = Instant::now() + LONGEST_STOP;
    while is_running(number)? {
        if Instant::now() >= late {
            return Err(
                "Something in this sandbox still runs, although it was ended. The \
                        computer may be waiting for a disk. Try again later."
                    .into(),
            );
        }
        let done = Command::new("/proc/self/exe")
            .args([END, &id.to_string()])
            .env_clear()
            .current_dir("/")
            .stdin(Stdio::null())
            .output()
            .map_err(|error| format!("Can't end the sandbox's programs: {error}."))?;
        if !done.status.success() {
            let said = String::from_utf8_lossy(&done.stderr);
            return Err(format!("Can't end the sandbox's programs: {}", said.trim()));
        }
        sleep(Duration::from_millis(20));
    }
    Ok(())
}

/// What the process of its own does.
pub fn end(records: &Records, id: &Id) -> Result<(), String> {
    let record = records
        .get(id)?
        .ok_or("There is no record of this sandbox.")?;
    let number = record.number;
    let give_up = || {
        setgroups(&[])?;
        let group = Gid::from_raw(number);
        setresgid(group, group, group)?;
        let user = Uid::from_raw(number);
        setresuid(user, user, user)
    };
    give_up().map_err(|error| format!("Can't become the sandbox's account: {error}."))?;

    Myself::look()?.may_end(number)?;
    match kill(Pid::from_raw(-1), Signal::SIGKILL) {
        // Nothing is left.
        Ok(()) | Err(Errno::ESRCH) => Ok(()),
        Err(error) => Err(format!("Can't send the signal: {error}.")),
    }
}

/// Who this process is by now.
struct Myself {
    /// The real, the effective and the saved number.
    users: [u32; 3],
    /// Special rights that it has, could take, or would pass on.
    capabilities: Vec<u64>,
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

    /// The last thing before the signal. If anything is wrong, it could reach other programs.
    fn may_end(&self, number: u32) -> Result<(), String> {
        if !NUMBERS.contains(&number) {
            return Err(format!("{number} isn't the number of a sandbox."));
        }
        if self.users != [number; 3] {
            return Err(format!(
                "This runs as {:?} instead of {number}.",
                self.users
            ));
        }
        if self.capabilities.iter().any(|&rights| rights != 0) {
            return Err("This still has capabilities of root.".into());
        }
        Ok(())
    }
}

fn capabilities_of(status: &str) -> Option<Vec<u64>> {
    let read = |kind: &str| {
        let value = status.lines().find_map(|line| line.strip_prefix(kind))?;
        u64::from_str_radix(value.trim(), 16).ok()
    };
    ["CapInh:", "CapPrm:", "CapEff:", "CapAmb:"]
        .map(read)
        .into_iter()
        .collect()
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
    fn only_the_account_itself_may_send_the_signal() {
        let myself = |users, capabilities: &[u64]| Myself {
            users,
            capabilities: capabilities.into(),
        };
        let us = [70001; 3];
        assert_eq!(myself(us, &[0; 4]).may_end(70001), Ok(()));
        for users in [
            [0, 70001, 70001],
            [70001, 0, 70001],
            [70001, 70001, 0],
            [70002; 3],
            [0; 3],
        ] {
            assert!(myself(users, &[0; 4]).may_end(70001).is_err(), "{users:?}");
        }
        for number in [0, 1000, 69999, 100_000, u32::MAX] {
            assert!(
                myself([number; 3], &[0; 4]).may_end(number).is_err(),
                "{number}"
            );
        }
        for at in 0..4 {
            let mut capabilities = [0; 4];
            capabilities[at] = 1 << 5;
            assert!(myself(us, &capabilities).may_end(70001).is_err(), "{at}");
        }
    }

    #[test]
    fn reads_what_linux_says() {
        let status = "State:\tS (sleeping)\nUid:\t1500\t70001\t0\t70002\nCapInh:\t0000000000000001\n\
             CapPrm:\t00000000a80425fb\nCapEff:\t0000000000000020\nCapBnd:\tffffffffffffffff\n\
             CapAmb:\t0000000000000000\n";
        assert_eq!(capabilities_of(status), Some(vec![1, 0xa804_25fb, 0x20, 0]));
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
