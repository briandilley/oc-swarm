//! Runs the computer's own programs: by their full path, with an empty environment and no shell.

use std::process::{Command, Output, Stdio};
#[cfg(target_os = "macos")]
use std::{
    os::unix::process::CommandExt,
    process::ExitStatus,
    thread::sleep,
    time::{Duration, Instant},
};

pub fn run(program: &str, arguments: &[&str]) -> Result<(), String> {
    let done = output(program, arguments)?;
    if done.status.success() {
        Ok(())
    } else {
        Err(explain(program, &done))
    }
}

pub fn output(program: &str, arguments: &[&str]) -> Result<Output, String> {
    let done = command(program, arguments).stdin(Stdio::null()).output();
    done.map_err(|error| format!("Can't run {program}: {error}."))
}

/// Runs one that may take long, and doesn't care what it says. Returns nothing if it took too long, and has
/// ended it then.
#[cfg(target_os = "macos")]
pub fn run_within(
    program: &str,
    arguments: &[&str],
    longest: Duration,
) -> Result<Option<ExitStatus>, String> {
    let problem = |error| format!("Can't run {program}: {error}.");
    let mut command = command(program, arguments);
    let quiet = command.stdin(Stdio::null()).stdout(Stdio::null());
    let mut runs = quiet.stderr(Stdio::null()).spawn().map_err(problem)?;
    let late = Instant::now() + longest;
    loop {
        if let Some(status) = runs.try_wait().map_err(problem)? {
            return Ok(Some(status));
        }
        if Instant::now() >= late {
            let ended = runs.kill().and_then(|()| runs.wait());
            return ended.map(|_| None).map_err(problem);
        }
        sleep(Duration::from_millis(5));
    }
}

/// This program itself, for something that it does with fewer rights. That process is still root, but without
/// root's other groups, and gives up the rest with `become_account`.
///
/// Rust could change to an account by itself, but not on macOS: it takes away the groups last, and that makes
/// root's group the first one again (`setgroups_internal` in XNU).
#[cfg(target_os = "macos")]
pub fn ourselves(arguments: &[&str]) -> Result<Command, String> {
    let program = std::env::current_exe();
    let program = program.map_err(|error| format!("Can't find this program: {error}."))?;
    let program = program.to_str().ok_or("This program's name isn't text.")?;
    let mut command = command(program, arguments);
    command.uid(0);
    Ok(command)
}

pub fn command(program: &str, arguments: &[&str]) -> Command {
    let mut command = Command::new(program);
    command.args(arguments).env_clear().env("LC_ALL", "C");
    command.current_dir("/");
    command
}

pub fn explain(program: &str, done: &Output) -> String {
    let said = String::from_utf8_lossy(&done.stderr);
    format!("{program} failed ({}): {}", done.status, said.trim())
}
