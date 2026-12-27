//! The program the worker puts in every sandbox. It is a static Linux program,
//! so it runs in any image without needing anything else there.

use std::{io, process::ExitCode};

use rustix::process::{WaitOptions, wait};
use tokio::signal::unix::{SignalKind, signal};

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    match std::env::args().nth(1).as_deref() {
        Some("init") => match init().await {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("swarm-helper: {error}");
                ExitCode::FAILURE
            }
        },
        _ => {
            eprintln!("The OpenCode Swarm worker runs this inside sandboxes.");
            ExitCode::FAILURE
        }
    }
}

/// Keeps the sandbox running until it is asked to stop. As its first process, it
/// also cleans up after any whose parents have ended.
async fn init() -> io::Result<()> {
    let mut terminate = signal(SignalKind::terminate())?;
    let mut child_ended = signal(SignalKind::child())?;
    loop {
        while let Ok(Some(_)) = wait(WaitOptions::NOHANG) {}
        tokio::select! {
            _ = terminate.recv() => return Ok(()),
            _ = child_ended.recv() => {}
        }
    }
}
