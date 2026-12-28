//! Runs the computer's own programs: by their full path, with an empty environment and no shell.

use std::process::{Command, Output, Stdio};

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
