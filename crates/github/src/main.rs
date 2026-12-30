//! The keeper of the container `github`. `lib.rs` says what the server can ask of it.

mod keeper;

use std::process::ExitCode;

fn main() -> ExitCode {
    match keeper::keep() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("The keeper of GitHub logins: {error}");
            ExitCode::FAILURE
        }
    }
}
