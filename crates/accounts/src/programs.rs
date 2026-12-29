//! Ends everything that runs in an account, however it was started.
//!
//! For an ordinary user, a signal to every program that the sender may reach is one to its own. For root,
//! it is one to the whole computer. So this happens in a process of its own, which gives up root's rights
//! for good, and then looks at itself before it sends anything. Why nothing escapes that is in a file for
//! each system.

#[cfg(target_os = "linux")]
#[path = "programs/linux.rs"]
mod system;
#[cfg(target_os = "macos")]
#[path = "programs/macos.rs"]
mod system;

use std::{
    env::current_exe,
    fmt::Display,
    io::Read,
    os::unix::process::ExitStatusExt,
    process::{Command, Stdio},
    thread::sleep,
    time::{Duration, Instant},
};

#[cfg(target_os = "macos")]
use std::os::unix::process::CommandExt;

use nix::{
    errno::Errno,
    sys::signal::{Signal, kill},
    unistd::Pid,
};

use crate::{records::Records, request::Id};

#[cfg(target_os = "macos")]
pub use system::{LAUNCHCTL, become_account};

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
    let (late, mut rounds) = (Instant::now() + LONGEST_STOP, 0);
    while Instant::now() < late {
        system::end_services(number);
        if !send_signal(id)? {
            continue;
        }
        rounds = if ends_within(number, SEND_AGAIN)? {
            rounds + 1
        } else {
            0
        };
        if rounds == system::ROUNDS {
            return Ok(());
        }
    }
    let problem = "Can't end everything in this sandbox. The computer may be very busy, or waiting \
                   for a disk. Try again later.";
    Err(problem.into())
}

/// Whether nothing runs in the account any more by then.
fn ends_within(number: u32, longest: Duration) -> Result<bool, String> {
    let late = Instant::now() + longest;
    while Instant::now() < late {
        if !system::is_running(number)? {
            return Ok(true);
        }
        sleep(Duration::from_millis(20));
    }
    Ok(false)
}

/// Starts the process that sends the signal. Says no if that was ended before it was done.
fn send_signal(id: &Id) -> Result<bool, String> {
    let problem = |error: &dyn Display| format!("Can't end the sandbox's programs: {error}");
    // Linux also finds this program while a new version replaces it.
    let program = if cfg!(target_os = "linux") {
        "/proc/self/exe".into()
    } else {
        current_exe().map_err(|error| problem(&error))?
    };
    let mut process = Command::new(program);
    process
        .args([END, &id.to_string()])
        .env_clear()
        .current_dir("/")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    // Still root, but Rust also takes away root's other groups then. On Linux, `become_account` does.
    #[cfg(target_os = "macos")]
    process.uid(0);
    let mut process = process.spawn().map_err(|error| problem(&error))?;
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
        return Ok(done.success() || !system::SPARES_SENDER);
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
    system::become_account(number)?;
    match kill(Pid::from_raw(-1), Signal::SIGKILL) {
        // Nothing is left.
        Ok(()) | Err(Errno::ESRCH) => Ok(()),
        Err(error) => Err(format!("Can't send the signal: {error}.")),
    }
}
