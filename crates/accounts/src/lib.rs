//! Makes and deletes the accounts that sandboxes directly on a host run in. It has root rights, so
//! that the worker needs none. `README.md` says what it may do, and where each rule is.
#![cfg(any(target_os = "linux", target_os = "macos"))]
#![cfg_attr(
    target_os = "macos",
    expect(
        dead_code,
        unused_imports,
        reason = "starting a sandbox on a Mac comes next"
    )
)]

mod accounts;
mod folders;
mod leftovers;
#[cfg(target_os = "linux")]
mod limits;
mod programs;
mod ranges;
mod records;
mod request;
mod settings;
mod tools;
#[cfg(target_os = "linux")]
mod unit;

use std::{
    fs::File,
    io::{self, Write},
    os::{fd::AsFd, unix::net::UnixStream},
    path::Path,
};

use nix::{
    sys::{
        socket::getsockopt,
        stat::{Mode, umask},
    },
    unistd::{alarm, geteuid},
};

#[cfg(target_os = "macos")]
use nix::sys::socket::sockopt::LocalPeerCred;
#[cfg(target_os = "linux")]
use nix::sys::socket::sockopt::PeerCredentials;

#[cfg(target_os = "linux")]
pub use limits::CHECK;
pub use programs::END;
use ranges::Ranges;
use records::{Record, Records};
use request::{Id, Request, VERSION};
use settings::Settings;
#[cfg(target_os = "linux")]
pub use unit::{RUN, WAIT, become_helper};

/// Both are fixed, so that nobody can point this program at others.
const SETTINGS: &str = "/etc/swarm-accounts.conf";
const RECORDS: &str = "/var/lib/swarm-accounts";
/// In seconds. Then the system ends this program, so that a request that hangs doesn't keep its place for
/// good. Whatever it left can be asked for again.
const LONGEST_REQUEST: u32 = 600;

/// Whether accounts are emptied and kept for their person instead of deleted. macOS doesn't let a program
/// in the background delete any. See `docs/adr/0067-accounts-on-a-mac-stay-with-one-person.md`.
const ACCOUNTS_STAY: bool = cfg!(target_os = "macos");

/// The last line of an answer with several, so that the worker notices if some are missing.
const END_OF_LIST: &str = "end";

/// What to do about the connection after a request.
enum Done {
    /// Send this, after the word that says that it worked.
    Answer(String),
    #[cfg(target_os = "linux")]
    /// Somebody else has answered already, and the connection is the sandbox's now.
    Runs(Id, File),
    #[cfg(target_os = "linux")]
    /// The same, but the sandbox has ended since.
    Ended,
}

/// Does what the worker asks for on standard input, which is its connection. systemd starts this
/// program for each one.
pub fn answer_worker() -> Result<(), String> {
    // What this program makes gets its own rights right away. This is for the tools that it runs,
    // because the lists of accounts have to stay readable for everybody.
    umask(Mode::from_bits_truncate(0o022));
    alarm::set(LONGEST_REQUEST);
    let connection = io::stdin().as_fd().try_clone_to_owned();
    let mut worker = UnixStream::from(connection.map_err(|error| error.to_string())?);
    let done = work(&worker);
    let done = match done {
        #[cfg(target_os = "linux")]
        Ok(Done::Runs(id, group)) => {
            alarm::cancel();
            return Err(unit::become_waiting(&id, group));
        }
        #[cfg(target_os = "linux")]
        Ok(Done::Ended) => return Ok(()),
        Ok(Done::Answer(lines)) => Ok(lines),
        Err(problem) => Err(problem),
    };
    let answer = match &done {
        Ok(lines) => format!("{VERSION} ok\n{lines}"),
        Err(problem) => refusal(problem),
    };
    // What was done stays done, whether or not the worker still listens.
    let _ = worker.set_write_timeout(Some(request::LONGEST));
    let _ = worker.write_all(answer.as_bytes());
    done.map(drop)
}

fn work(worker: &UnixStream) -> Result<Done, String> {
    if !geteuid().is_root() {
        return Err("This program needs root rights.".into());
    }
    let settings = Settings::read(Path::new(SETTINGS), 0)?;
    #[cfg(target_os = "linux")]
    let asks = getsockopt(worker, PeerCredentials);
    #[cfg(target_os = "macos")]
    let asks = getsockopt(worker, LocalPeerCred);
    let asks = asks.map_err(|error| format!("Can't tell who asks: {error}."))?;
    if asks.uid() != settings.worker {
        return Err("Only the worker may ask.".into());
    }
    let request = Request::read(worker)?;
    let records = Records::open(Path::new(RECORDS))?;
    let lines = match request {
        Request::Check => {
            accounts::check(&settings)?;
            let (most, all) = (settings.most_accounts, &settings.all);
            format!(
                "most-accounts {most}\nall-memory {}\nall-processes {}\nall-processors {}\n{END_OF_LIST}\n",
                all.memory, all.processes, all.processors
            )
        }
        #[cfg(target_os = "macos")]
        Request::Start(..) => return Err("Sandboxes can't start directly on a Mac yet.".into()),
        #[cfg(target_os = "linux")]
        Request::Start(id, size, lengths) => {
            let group = accounts::start(worker, &settings, &records, &id, &size, lengths)?;
            return Ok(group.map_or(Done::Ended, |group| Done::Runs(id, group)));
        }
        Request::List => {
            // Somebody may have got a range since. The list is needed to delete such a sandbox, so
            // it always comes.
            let ranges = Ranges::read();
            let warning = |record: &Record| match &ranges {
                Ok(ranges) if ranges.share(record.number) => " number-shared",
                Ok(_) => "",
                Err(_) => " number-unchecked",
            };
            let all = records.all()?.into_iter();
            let lines = all.map(|(id, record)| {
                let (stage, folder) = (record.stage.name_for_worker(), record.folder());
                let warning = warning(&record);
                format!("{id} {stage} folder={}{warning}\n", folder.display())
            });
            lines.chain([format!("{END_OF_LIST}\n")]).collect()
        }
        Request::Measure => {
            let all = accounts::measure(&records)?.into_iter();
            let lines = all.map(|(id, used)| {
                let more = if used.is_all { "" } else { " incomplete" };
                format!("{id} {}{more}\n", used.bytes)
            });
            lines.chain([format!("{END_OF_LIST}\n")]).collect()
        }
        Request::Make(id, person) => {
            accounts::make(&settings, &records, &id, person.as_ref()).map(|()| String::new())?
        }
        Request::Stop(id) => accounts::stop(&records, &id).map(|()| String::new())?,
        Request::Delete(id) => accounts::delete(&records, &id).map(|()| String::new())?,
    };
    Ok(Done::Answer(lines))
}

/// Waits until a sandbox that this program has started has to end, and ends it. Standard input is the
/// worker's connection, and standard output is the folder of the sandbox's group. See `unit`.
#[cfg(target_os = "linux")]
pub fn wait_for_end(id: &str) -> Result<(), String> {
    let id = Id::parse(id)?;
    let (worker, group) = (io::stdin(), io::stdout());
    let group = group.as_fd().try_clone_to_owned();
    let group = File::from(group.map_err(|error| error.to_string())?);
    unit::wait(worker.as_fd(), group.as_fd())?;
    accounts::stop_after(&Records::open(Path::new(RECORDS))?, &id, &group)
}

/// Ends everything in one sandbox's account. This program starts itself for that, see `programs`.
pub fn end_programs(id: &str) -> Result<(), String> {
    let records = Records::open(Path::new(RECORDS))?;
    programs::end(&records, &Id::parse(id)?)
}

/// Whether the limits of all sandboxes apply to this process, see `limits`. systemd runs this right
/// before a sandbox's helper, and standard output is the worker's connection.
#[cfg(target_os = "linux")]
pub fn check_limits() -> Result<(), String> {
    let settings = Settings::read(Path::new(SETTINGS), 0);
    let fine = settings.and_then(|settings| limits::check(&settings.all));
    let answer = match &fine {
        Ok(()) => format!("{VERSION} ok\n"),
        Err(problem) => refusal(problem),
    };
    let written = io::stdout().write_all(answer.as_bytes());
    fine.and(written.map_err(|error| error.to_string()))
}

fn refusal(problem: &str) -> String {
    format!("{VERSION} problem {}\n", one_line(problem))
}

fn one_line(problem: &str) -> String {
    let words = problem.split(|letter: char| letter.is_whitespace() || letter.is_control());
    let words: Vec<_> = words.filter(|word| !word.is_empty()).collect();
    words.join(" ")
}
