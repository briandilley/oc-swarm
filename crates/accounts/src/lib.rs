//! Makes and deletes the accounts that sandboxes directly on a host run in. It has root rights, so
//! that the worker needs none. `README.md` says what it may do, and where each rule is.
#![cfg(target_os = "linux")]

mod accounts;
mod folders;
mod limits;
mod programs;
mod ranges;
mod records;
mod request;
mod settings;

use std::{
    io::{self, Write},
    os::{fd::AsFd, unix::net::UnixStream},
    path::Path,
};

use nix::{
    sys::{
        socket::{getsockopt, sockopt::PeerCredentials},
        stat::{Mode, umask},
    },
    unistd::geteuid,
};

pub use limits::CHECK;
pub use programs::END;
use ranges::Ranges;
use records::{NOBODYS_NUMBER, Record, Records};
use request::{Id, Request, VERSION};
use settings::Settings;

/// Both are fixed, so that nobody can point this program at others.
const SETTINGS: &str = "/etc/swarm-accounts.conf";
const RECORDS: &str = "/var/lib/swarm-accounts";

/// Does what the worker asks for on standard input, which is its connection. systemd starts this
/// program for each one.
pub fn answer_worker() -> Result<(), String> {
    // What this program makes gets its own rights right away. This is for the tools that it runs,
    // because the lists of accounts have to stay readable for everybody.
    umask(Mode::from_bits_truncate(0o022));
    let connection = io::stdin().as_fd().try_clone_to_owned();
    let mut worker = UnixStream::from(connection.map_err(|error| error.to_string())?);
    let done = work(&worker);
    let answer = match &done {
        Ok(lines) => format!("{VERSION} ok\n{lines}"),
        Err(problem) => format!("{VERSION} problem {}\n", one_line(problem)),
    };
    // What was done stays done, whether or not the worker still listens.
    let _ = worker.set_write_timeout(Some(request::LONGEST));
    let _ = worker.write_all(answer.as_bytes());
    done.map(drop)
}

fn work(worker: &UnixStream) -> Result<String, String> {
    if !geteuid().is_root() {
        return Err("This program needs root rights.".into());
    }
    let settings = Settings::read(Path::new(SETTINGS), 0)?;
    let asks = getsockopt(worker, PeerCredentials)
        .map_err(|error| format!("Can't tell who asks: {error}."))?;
    if asks.uid() != settings.worker {
        return Err("Only the worker may ask.".into());
    }
    let request = Request::read(worker)?;
    let records = Records::open(Path::new(RECORDS))?;
    match request {
        Request::List => {
            // Somebody may have got a range since. The list is needed to delete such a sandbox, so
            // it always comes.
            let ranges = Ranges::read();
            let warning = |record: &Record| match &ranges {
                Ok(ranges) if ranges.cover(record.number) => " number-shared",
                Ok(ranges) if ranges.cover(NOBODYS_NUMBER) => " number-shared",
                Ok(_) => "",
                Err(_) => " number-unchecked",
            };
            let all = records.all()?.into_iter();
            let lines = all
                .map(|(id, record)| format!("{id} {}{}\n", record.stage.name(), warning(&record)));
            Ok(lines.collect())
        }
        Request::Make(id) => accounts::make(&settings, &records, &id).map(|()| String::new()),
        Request::Stop(id) => accounts::stop(&records, &id).map(|()| String::new()),
        Request::Delete(id) => accounts::delete(&records, &id).map(|()| String::new()),
    }
}

/// Ends everything in one sandbox's account. This program starts itself for that, see `programs`.
pub fn end_programs(id: &str) -> Result<(), String> {
    let records = Records::open(Path::new(RECORDS))?;
    programs::end(&records, &Id::parse(id)?)
}

/// Whether the limits of all sandboxes apply to this process. See `limits`.
pub fn check_limits() -> Result<(), String> {
    limits::check(&Settings::read(Path::new(SETTINGS), 0)?.all)
}

fn one_line(problem: &str) -> String {
    let words = problem.split(|letter: char| letter.is_whitespace() || letter.is_control());
    let words: Vec<_> = words.filter(|word| !word.is_empty()).collect();
    words.join(" ")
}
