//! macOS also sends a signal to every program that the sender may reach, but in two steps: it makes a list,
//! and then goes through that (`killpg1` in `bsd/kern/kern_sig.c` of XNU). It leaves out programs that are
//! just starting. So something can escape one signal, and this sends more of them, until twice in a row
//! nothing was left.
//!
//! **The account can hinder it, but only for itself.** The process that sends the signal has the account's
//! number for a moment before, so a program there could end or halt it first. Then root starts another one.
//! If that goes on for too long, the answer says that not everything has ended, and never that it has.
//!
//! The signal also reaches its sender. So whether it was sent shows in what still runs.

use std::time::Duration;

use nix::unistd::{Gid, Uid, getegid, geteuid, getgid, getuid, setegid, seteuid, setgid, setuid};

use crate::{
    records::NUMBERS,
    tools::{explain, output, run_within},
};

pub const LAUNCHCTL: &str = "/bin/launchctl";
const PS: &str = "/bin/ps";
pub const ROUNDS: u32 = 2;
pub const SPARES_SENDER: bool = false;
/// launchd waits a moment for programs that don't end by themselves.
const LONGEST_END: Duration = Duration::from_secs(10);

/// An account can have launchd start programs for it, and again whenever they end. That stops with the
/// account's part of launchd. Most accounts have none, and then this fails. Whether it worked shows in what
/// still runs.
pub fn end_services(number: u32) {
    let _ = run_within(
        LAUNCHCTL,
        &["bootout", &format!("user/{number}")],
        LONGEST_END,
    );
}

/// Gives up root's rights for good. A signal of this process then only reaches the account. Root's other
/// groups have to be gone already: whoever starts this process takes them away.
///
/// Programs of the account can't get into this process, although it has their number: it was root, and for
/// macOS that counts until it turns into another program (`P_SUGID` in `task_for_pid_posix_check` and
/// `cantrace` of XNU).
pub fn become_account(number: u32) -> Result<(), String> {
    if !NUMBERS.contains(&number) {
        return Err(format!("{number} isn't the number of a sandbox."));
    }
    let become_it = || {
        setgid(Gid::from_raw(number))?;
        // As root, this changes all three of its numbers.
        setuid(Uid::from_raw(number))
    };
    become_it().map_err(|error| format!("Can't become the sandbox's account: {error}."))?;
    let is_account = [getuid(), geteuid()]
        .iter()
        .all(|one| one.as_raw() == number)
        && [getgid(), getegid()]
            .iter()
            .all(|one| one.as_raw() == number);
    // With root in any of the three, the signal could reach the whole computer.
    let is_root_again = seteuid(Uid::from_raw(0)).is_ok() || setegid(Gid::from_raw(0)).is_ok();
    if !is_account || is_root_again || geteuid().is_root() {
        return Err(format!("This still has rights of root in {number}."));
    }
    Ok(())
}

/// Whether any program has this number, also as one that it could go back to.
pub fn is_running(number: u32) -> Result<bool, String> {
    let done = output(PS, &["-axo", "ruid=,uid=,svuid=,stat="])?;
    if !done.status.success() || done.stdout.is_empty() {
        return Err(explain(PS, &done));
    }
    runs_as(&String::from_utf8_lossy(&done.stdout), number)
}

fn runs_as(all: &str, number: u32) -> Result<bool, String> {
    let number = number.to_string();
    for line in all.lines() {
        let words: Vec<_> = line.split_whitespace().collect();
        let [users @ .., state] = &words[..] else {
            continue;
        };
        if users.len() != 3 {
            return Err(format!("Can't understand what {PS} says: {line:?}."));
        }
        // One that has ended stays in the list until whoever started it takes note.
        if !state.starts_with('Z') && users.contains(&number.as_str()) {
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use nix::unistd::getuid;

    use super::*;

    #[test]
    fn reads_what_macos_says() {
        let all = "    0     0     0 Ss  \n   -2    -2    -2 S   \n  501 70001     0 R+  \n70003 70003 70003 Z   \n";
        for (number, runs) in [
            (0, true),
            (501, true),
            (70001, true),
            (70002, false),
            (7000, false),
            (70003, false),
        ] {
            assert_eq!(runs_as(all, number), Ok(runs), "{number}");
        }
        assert!(runs_as("  501 70001 R+\n", 70002).is_err());
        assert_eq!(is_running(getuid().as_raw()), Ok(true));
        assert_eq!(is_running(99999), Ok(false));
    }

    /// Without root, it can't become anybody, and says so instead of going on.
    #[test]
    fn only_goes_on_as_the_account() {
        for number in [0, 501, 69999, 99999, u32::MAX] {
            let problem = become_account(number).unwrap_err();
            assert!(
                problem.contains("isn't the number of a sandbox"),
                "{problem}"
            );
        }
        if !getuid().is_root() {
            let problem = become_account(70001).unwrap_err();
            assert!(problem.contains("Can't become"), "{problem}");
        }
    }
}
