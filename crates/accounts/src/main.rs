//! See `README.md` for what this may do.

use std::{env, process::ExitCode};

#[cfg(target_os = "linux")]
fn main() -> ExitCode {
    let arguments: Vec<_> = env::args().skip(1).collect();
    let done = match &arguments[..] {
        [] => swarm_accounts::answer_worker(),
        [word, id] if word == swarm_accounts::END => swarm_accounts::end_programs(id),
        [word] if word == swarm_accounts::CHECK => swarm_accounts::check_limits(),
        _ => Err("systemd starts this program when the worker asks for something.".into()),
    };
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(problem) => {
            eprintln!("{problem}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(not(target_os = "linux"))]
fn main() -> ExitCode {
    eprintln!("This only works on Linux.");
    ExitCode::FAILURE
}
