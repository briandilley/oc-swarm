//! See `README.md` for what this may do.

use std::{env, process::ExitCode};

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn main() -> ExitCode {
    let arguments: Vec<_> = env::args().skip(1).collect();
    let done = match &arguments[..] {
        [] => swarm_accounts::answer_worker(),
        [word, id] if word == swarm_accounts::END => swarm_accounts::end_programs(id),
        [word, helper, arguments @ ..] if word == swarm_accounts::RUN => {
            Err(swarm_accounts::become_helper(helper, arguments))
        }
        #[cfg(target_os = "macos")]
        [word, number, place] if word == swarm_accounts::UNMOUNT => {
            Err(swarm_accounts::become_unmounting(number, place))
        }
        [word, id] if word == swarm_accounts::WAIT => swarm_accounts::wait_for_end(id),
        #[cfg(target_os = "linux")]
        [word] if word == swarm_accounts::CHECK => swarm_accounts::check_limits(),
        _ => Err("The system starts this program when the worker asks for something.".into()),
    };
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(problem) => {
            eprintln!("{problem}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn main() -> ExitCode {
    eprintln!("This only works on Linux and macOS.");
    ExitCode::FAILURE
}
