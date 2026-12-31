//! A sandbox that runs. This program starts the helper in the sandbox's account itself, because launchd has
//! nothing like the units of systemd: no limits for memory and processors, and nothing that hides other
//! folders. What a sandbox can reach is what any account on the Mac can.
//!
//! **The worker's connection is the helper's input and output.** When it ends, everything in the sandbox has
//! to end. The helper can't be trusted with that: the sandbox may have halted it. So this program stays and
//! waits, see [`wait`]. If it's ended itself, which only root can do, the sandbox goes on for as long as the
//! worker's connection does. What the helper has started can go on after that, until a worker sees it and
//! asks to stop the sandbox or to start it again.

use std::{
    env::current_exe,
    fmt::Display,
    fs::{File, OpenOptions, metadata},
    io::{self, Read, Seek, Write},
    os::{
        fd::{AsFd, BorrowedFd},
        unix::{
            fs::{MetadataExt, OpenOptionsExt},
            net::UnixStream,
            process::CommandExt,
        },
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread::sleep,
    time::{Duration, Instant},
};

use nix::{
    errno::Errno,
    poll::{PollFd, PollFlags, PollTimeout, poll},
    sys::wait::{WaitPidFlag, WaitStatus, waitpid},
    unistd::Pid,
};
use rustix::process::{Resource, Rlimit, getrlimit, nice, setrlimit};

use crate::{
    accounts::name_of,
    programs::become_account,
    records::Record,
    request::{Id, Kind, Size, VERSION},
    tools::{ourselves, output},
};

/// The word that starts this program as the one that waits.
pub const WAIT: &str = "wait";
/// The word that starts this program as the one that turns into the helper.
pub const RUN: &str = "run";
const GETCONF: &str = "/usr/bin/getconf";
/// In the sandbox's own folder, where only root can write and read it. Whoever waits for the end of a
/// sandbox has it locked, and each start makes a new one with the number of the helper's process.
const STARTED: &str = "started";
/// How long the last time that this sandbox ran may take to end.
const LONGEST_END: Duration = Duration::from_secs(10);
/// How often to look whether the helper has ended. macOS says at once when the worker leaves.
const PAUSE: u16 = 250;
/// Apple's default is 256, which is too few for many tools.
const OPEN_FILES: u64 = 10240;
/// Whoever works on the Mac comes first. Only holds for what the helper starts, and not for what launchd starts for
/// the account, such as simulators.
const NICE: i32 = 10;

fn mark_of(record: &Record) -> PathBuf {
    record.folder().join(STARTED)
}

/// launchd has no limit for connections, so there is always room to stop a sandbox.
pub fn check_room(_most: usize) -> Result<(), String> {
    Ok(())
}

/// Older workers only ask this, and offer both if it says yes. So it says no as long as one of them can't.
pub fn check_limits() -> Result<(), String> {
    check_kind(Kind::Sandbox)?;
    check_kind(Kind::Agent)
}

/// `make` and `start` ask this too, so that no worker can have an agent here before we offer that.
pub fn check_kind(kind: Kind) -> Result<(), String> {
    match kind {
        Kind::Sandbox => Ok(()),
        Kind::Agent => Err("Agents can't run directly on a Mac yet.".into()),
    }
}

/// Waits until nobody watches the last time that this sandbox ran.
pub fn wait_until_gone(record: &Record) -> Result<(), String> {
    let mark = match File::open(mark_of(record)) {
        Ok(mark) => mark,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(format!("Can't tell whether the sandbox runs: {error}.")),
    };
    let late = Instant::now() + LONGEST_END;
    while mark.try_lock().is_err() {
        if Instant::now() >= late {
            return Err("This sandbox already runs. Stop it first.".into());
        }
        sleep(Duration::from_millis(20));
    }
    Ok(())
}

/// Starts the helper in the sandbox's account. Returns the file that stands for this start.
pub fn start(worker: &UnixStream, record: &Record, size: &Size) -> Result<Option<File>, String> {
    let problem = |error| format!("Can't start the sandbox: {error}.");
    let (number, folder, mark) = (record.number, record.folder(), mark_of(record));
    let _ = std::fs::remove_file(&mark);
    let mut options = OpenOptions::new();
    let options = options.create_new(true).read(true).write(true).mode(0o600);
    let mut mark = options.open(&mark).map_err(problem)?;
    mark.try_lock().map_err(|error| problem(error.into()))?;

    let connection = || worker.as_fd().try_clone_to_owned().map(Stdio::from);
    let name = name_of(number);
    let helper = folder.join("programs/helper");
    let helper = helper.to_str().ok_or("The folder's name isn't text.")?;
    let (account, processes) = (number.to_string(), size.processes.to_string());
    let mut arguments = vec![
        RUN,
        helper,
        &account,
        &processes,
        "serve",
        "shares-computer",
    ];
    // The record says that, and not the worker. The helper then keeps everything in there to the daemon's
    // own destinations.
    if record
        .whose
        .as_ref()
        .is_some_and(|whose| whose.kind == Kind::Agent)
    {
        arguments.push("agent-daemon");
    }
    let helper = ourselves(&arguments)?
        .env_remove("LC_ALL")
        .env("HOME", folder.join("home"))
        .env("USER", &name)
        .env("LOGNAME", &name)
        .env("SHELL", "/bin/zsh")
        .env("LANG", "en_US.UTF-8")
        .env(
            "PATH",
            "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin",
        )
        .env("SWARM_WORKSPACE", folder.join("workspace"))
        .current_dir(folder.join("workspace"))
        .stdin(connection().map_err(problem)?)
        .stdout(connection().map_err(problem)?)
        .stderr(Stdio::null())
        .spawn()
        .map_err(problem)?;
    writeln!(mark, "{}", helper.id()).map_err(problem)?;
    Ok(Some(mark))
}

/// Gives up root's rights for good, and turns this process into the helper. It answers the worker itself, so
/// that its answer always comes before anything of the helper.
pub fn become_helper(helper: &str, arguments: &[String]) -> String {
    let problem = match prepare(arguments) {
        Ok((arguments, temporary)) => {
            let greeted = io::stdout().write_all(format!("{VERSION} ok\n").as_bytes());
            if let Err(error) = greeted.and_then(|()| io::stdout().flush()) {
                return format!("Can't answer the worker: {error}.");
            }
            let error = Command::new(helper)
                .args(arguments)
                .env("TMPDIR", temporary)
                .exec();
            return format!("Can't start the helper: {error}.");
        }
        Err(problem) => problem,
    };
    let _ = writeln!(io::stdout(), "{VERSION} problem {problem}");
    problem
}

/// Goes into the account, sets the only limits that macOS has for one, and finds its temporary folder.
/// Nobody in the account can raise the number of processes or the priority again.
fn prepare(arguments: &[String]) -> Result<(&[String], String), String> {
    let [number, processes, arguments @ ..] = arguments else {
        return Err("The account or the number of processes is missing.".into());
    };
    let number = number.parse().map_err(|_| "The account is wrong.")?;
    let processes = processes
        .parse()
        .map_err(|_| "The number of processes is wrong.")?;
    become_account(number)?;
    let limit = || {
        let (current, maximum) = (Some(processes), Some(processes));
        setrlimit(Resource::Nproc, Rlimit { current, maximum })?;
        let maximum = getrlimit(Resource::Nofile).maximum;
        let current = Some(maximum.map_or(OPEN_FILES, |most| most.min(OPEN_FILES)));
        setrlimit(Resource::Nofile, Rlimit { current, maximum })?;
        nice(NICE).map(drop)
    };
    limit().map_err(|error| format!("Can't limit the sandbox: {error}."))?;
    let done = output(GETCONF, &["DARWIN_USER_TEMP_DIR"])?;
    let temporary = String::from_utf8_lossy(&done.stdout).trim().to_owned();
    if !done.status.success() || !Path::new(&temporary).is_dir() {
        return Err("macOS made no folder for the sandbox's temporary files.".into());
    }
    Ok((arguments, temporary))
}

/// Turns this process into one that only waits, and has nothing else: no environment, no open records.
/// The lock stays with the file. Only returns if that didn't work.
pub fn become_waiting(id: &Id, mark: File) -> String {
    let problem = |error| format!("Can't wait for the end of the sandbox: {error}.");
    let program = match current_exe() {
        Ok(program) => program,
        Err(error) => return problem(error),
    };
    let error = Command::new(program)
        .args([WAIT, &id.to_string()])
        .env_clear()
        .current_dir("/")
        // Standard input stays the connection.
        .stdout(mark)
        .exec();
    problem(error)
}

/// Returns once the worker has left, or the helper has ended. Reads nothing from either of them.
///
/// Whoever starts the sandbox again holds its record and waits for this lock. So the lock has to go before
/// this program waits for the record. After that, `is_another` tells whose turn it is.
pub fn wait(worker: BorrowedFd<'_>, mark: BorrowedFd<'_>) -> Result<(), String> {
    let mark = mark.try_clone_to_owned();
    let mut mark = File::from(mark.map_err(|error| cant_watch(&error))?);
    let waited = wait_for_either(worker, &mut mark);
    mark.unlock().map_err(|error| cant_watch(&error))?;
    waited
}

fn cant_watch(error: &dyn Display) -> String {
    format!("Can't watch the sandbox: {error}.")
}

fn wait_for_either(worker: BorrowedFd<'_>, mark: &mut File) -> Result<(), String> {
    let mut text = String::new();
    let read = mark.rewind().and_then(|()| mark.read_to_string(&mut text));
    read.map_err(|error| cant_watch(&error))?;
    let helper = text.trim().parse().map_err(|error| cant_watch(&error))?;
    // This process has started it, before it became the one that waits.
    let helper = Pid::from_raw(helper);
    loop {
        match waitpid(helper, Some(WaitPidFlag::WNOHANG)) {
            Ok(WaitStatus::StillAlive) | Err(Errno::EINTR) => {}
            // Also if it isn't there any more.
            Ok(_) | Err(Errno::ECHILD) => return Ok(()),
            Err(error) => return Err(cant_watch(&error)),
        }
        if has_left(worker, PAUSE.into()).map_err(|error| cant_watch(&error))? {
            return Ok(());
        }
    }
}

/// Whether the other end of a connection is closed by then, also if it has sent something before.
fn has_left(worker: BorrowedFd<'_>, longest: PollTimeout) -> nix::Result<bool> {
    let mut watched = [PollFd::new(worker, PollFlags::POLLHUP)];
    match poll(&mut watched, longest) {
        Ok(_) => Ok(watched[0].any().unwrap_or(true)),
        Err(Errno::EINTR) => Ok(false),
        Err(error) => Err(error),
    }
}

/// Whether this sandbox was started again since. Then the new start is none of our business.
pub fn is_another(record: &Record, mark: &File) -> bool {
    let inode = |about: io::Result<std::fs::Metadata>| about.ok().map(|about| about.ino());
    let now = inode(metadata(mark_of(record)));
    now.is_some() && now != inode(mark.metadata())
}

/// The helper is a program of the account like any other, so `programs` ends it.
pub fn stop(_number: u32) -> Result<(), String> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::records::Stage;

    #[test]
    fn notices_when_the_worker_leaves() {
        let (mut worker, program) = UnixStream::pair().unwrap();
        let has_left = |longest: u16| has_left(program.as_fd(), longest.into()).unwrap();
        assert!(!has_left(50));
        // Whatever the helper hasn't read yet doesn't count.
        worker.write_all(b"for the helper").unwrap();
        assert!(!has_left(50));
        let start = Instant::now();
        drop(worker);
        assert!(has_left(5000));
        assert!(start.elapsed() < Duration::from_secs(4));
    }

    #[test]
    fn knows_one_start_from_another() {
        let folder = tempfile::tempdir().unwrap();
        let record = Record {
            number: 70001,
            stage: Stage::Ready,
            parent: folder.path().into(),
            whose: None,
        };
        std::fs::create_dir(record.folder()).unwrap();
        let make = || {
            let _ = std::fs::remove_file(mark_of(&record));
            let mark = File::create(mark_of(&record)).unwrap();
            mark.try_lock().unwrap();
            mark
        };
        assert_eq!(wait_until_gone(&record), Ok(()));
        let first = make();
        assert!(!is_another(&record, &first));
        let problem = wait_until_gone(&record).unwrap_err();
        assert!(problem.contains("already runs"), "{problem}");
        let second = make();
        assert!(is_another(&record, &first) && !is_another(&record, &second));
        drop(second);
        assert_eq!(wait_until_gone(&record), Ok(()));
        // The sandbox is stopped, and nobody has started it since.
        std::fs::remove_file(mark_of(&record)).unwrap();
        assert!(!is_another(&record, &first));
    }

    #[test]
    fn waits_for_the_helper_and_the_worker() {
        let (worker, program) = UnixStream::pair().unwrap();
        let mark = |seconds: &str| {
            let helper = Command::new("/bin/sleep").arg(seconds).spawn().unwrap();
            let mut mark = tempfile::tempfile().unwrap();
            writeln!(mark, "{}", helper.id()).unwrap();
            (helper, mark)
        };
        let start = Instant::now();
        let (_, ends) = mark("0.5");
        ends.try_lock().unwrap();
        wait(program.as_fd(), ends.as_fd()).unwrap();
        // The lock belongs to the file, however often it's open. So this one has to be a new one.
        assert_eq!(ends.try_lock().ok(), Some(()));
        assert!(start.elapsed() < Duration::from_secs(5));
        let (mut helper, stays) = mark("30");
        drop(worker);
        wait(program.as_fd(), stays.as_fd()).unwrap();
        assert!(start.elapsed() < Duration::from_secs(10));
        helper.kill().unwrap();
        helper.wait().unwrap();
    }

    #[test]
    fn the_helper_never_runs_as_root() {
        let words = |words: &[&str]| {
            words
                .iter()
                .map(|&word| word.into())
                .collect::<Vec<String>>()
        };
        // Root and somebody's own account aren't a sandbox's.
        for wrong in [
            &[][..],
            &["70001"],
            &["70001", "many", "serve"],
            &["0", "2048", "serve"],
            &["501", "2048", "serve"],
        ] {
            assert!(prepare(&words(wrong)).is_err(), "{wrong:?}");
        }
    }
}
