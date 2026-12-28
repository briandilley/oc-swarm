//! The keeper of the container `phones`. ADR 0057 says what it may do and why.

use std::process::ExitCode;

#[cfg(target_os = "linux")]
mod keeper;

#[cfg(target_os = "linux")]
fn main() -> ExitCode {
    keeper::main()
}

#[cfg(not(target_os = "linux"))]
fn main() -> ExitCode {
    eprintln!("This only works on Linux.");
    ExitCode::FAILURE
}
