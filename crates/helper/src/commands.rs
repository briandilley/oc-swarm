//! Runs commands. Each has a supervisor: a second copy of this program that
//! adopts everything the command starts, so that all of it can be ended, however it
//! was started. The supervisor stays as long as any of that runs.

use std::{
    collections::{HashMap, HashSet},
    ffi::OsString,
    fs::{self, File},
    io::{self, ErrorKind, Write},
    os::{
        fd::AsRawFd,
        unix::process::{CommandExt, ExitStatusExt},
    },
    path::Path,
    process::Stdio,
    sync::Arc,
    time::Duration,
};

use rustix::process::{Pid, Signal, WaitOptions, WaitStatus, getpid, kill_process, wait};
use swarm_protocol::{
    streams::{self, Stream},
    v1::{FilePart, Run, helper_reply::Body},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, ReadHalf, stdin},
    net::unix::pipe::{Receiver, Sender, pipe},
    signal::unix::{SignalKind, signal},
    sync::{Semaphore, mpsc},
    time::{Instant, sleep},
};

use crate::{DONE, Replies, Stop, WORKSPACE, files::explain};

/// How long a canceled command has to clean up.
const GRACE: Duration = Duration::from_secs(2);
/// More than a pipe holds.
const MOST_LEFT: usize = 2 * 1024 * 1024;
/// How much input may wait for a command that doesn't read it.
const MOST_WAITING: usize = 4 * 1024 * 1024;
/// In place of a path, for a command without input.
const NO_INPUT: &str = "-";
pub const SUPERVISE: &str = "supervise";

pub async fn run(
    run: Run,
    from: &mut ReadHalf<Stream>,
    replies: &mut Replies,
) -> Result<Body, Stop> {
    let folder = Path::new(WORKSPACE).join(&run.folder);
    let found =
        fs::metadata(&folder).map_err(|error| explain(&error, &folder.to_string_lossy()))?;
    if !found.is_dir() {
        return Err(Stop::Problem(format!(
            "{} isn't a folder.",
            folder.display()
        )));
    }
    let cant_start = |error: io::Error| Stop::Problem(format!("The command can't start: {error}."));
    let (stdout, mut output) = pipe().map_err(cant_start)?;
    let (stderr, mut errors) = pipe().map_err(cant_start)?;
    // The supervisor opens this through /proc, so it doesn't have to inherit it.
    let input = run.input.then(pipe).transpose().map_err(cant_start)?;
    let (input, reader) = input.unzip();
    let input_path = reader.as_ref().map_or(NO_INPUT.into(), |reader| {
        format!("/proc/{}/fd/{}", std::process::id(), reader.as_raw_fd())
    });
    // It says here how the command ended, and may stay longer than that.
    let (said, mut ended) = pipe().map_err(cant_start)?;
    let said_path = format!("/proc/{}/fd/{}", std::process::id(), said.as_raw_fd());
    let mut supervisor = tokio::process::Command::new("/proc/self/exe")
        .arg(SUPERVISE)
        .arg(&run.group)
        .arg(input_path)
        .arg(said_path)
        .args(&run.command)
        .current_dir(folder)
        .envs(&run.environment)
        // It ends the command once this closes, however that happens.
        .stdin(Stdio::piped())
        .stdout(stdout.into_blocking_fd().map_err(cant_start)?)
        .stderr(stderr.into_blocking_fd().map_err(cant_start)?)
        .spawn()
        .map_err(cant_start)?;
    let _until_canceled = supervisor.stdin.take();

    let work = async {
        let (mut stdout, mut stderr) = (vec![0; 32 * 1024], vec![0; 32 * 1024]);
        let (mut output_open, mut errors_open) = (true, true);
        let mut code = [0; 4];
        let code = loop {
            tokio::select! {
                read = output.read(&mut stdout), if output_open => {
                    let length = read.unwrap_or_default();
                    output_open = length > 0;
                    if output_open {
                        replies.send(Body::Stdout(stdout[..length].into())).await?;
                    }
                }
                read = errors.read(&mut stderr), if errors_open => {
                    let length = read.unwrap_or_default();
                    errors_open = length > 0;
                    if errors_open {
                        replies.send(Body::Stderr(stderr[..length].into())).await?;
                    }
                }
                read = ended.read_exact(&mut code) => {
                    // This process has the other end too, so it can't just close.
                    read.map_err(cant_start)?;
                    break i32::from_ne_bytes(code);
                }
                // Often at the same time, so what it said counts. If it said nothing, something
                // else ended it.
                status = supervisor.wait() => {
                    let status = status.map_err(cant_start)?;
                    drop(said);
                    if ended.read_exact(&mut code).await.is_ok() {
                        break i32::from_ne_bytes(code);
                    }
                    let failed = status.code().filter(|code| *code != 0);
                    break failed.unwrap_or(128 + status.signal().unwrap_or_default());
                }
            }
        };
        // Anything it left running may keep these open, so don't wait for the end.
        send_rest(&output, &mut stdout, Body::Stdout, replies).await?;
        send_rest(&errors, &mut stderr, Body::Stderr, replies).await?;
        Ok(Body::Exit(code))
    };
    tokio::select! {
        result = work => result,
        stop = pass_input(from, input) => Err(stop),
    }
}

/// Gives a command its input, and returns once whoever asked has left. Reads ahead to
/// notice that, even if the command isn't reading.
async fn pass_input(from: &mut ReadHalf<Stream>, input: Option<Sender>) -> Stop {
    let Some(mut input) = input else {
        // Nothing more is sent to this command, so this is the end of the stream.
        let _ = from.read_u8().await;
        return Stop::Canceled;
    };
    let (parts, mut waiting) = mpsc::unbounded_channel::<Vec<u8>>();
    let room = Arc::new(Semaphore::new(MOST_WAITING));
    let read = async {
        let mut parts = Some(parts);
        while let Ok(FilePart { contents, last }) = streams::read(from).await {
            let size = contents
                .len()
                .min(MOST_WAITING)
                .try_into()
                .unwrap_or(u32::MAX);
            if let (Ok(place), Some(parts)) = (room.acquire_many(size).await, &parts) {
                place.forget();
                let _ = parts.send(contents);
            }
            if last {
                parts = None;
            }
        }
    };
    let write = async {
        while let Some(part) = waiting.recv().await {
            // Fails once the command has closed its input, which is up to the command.
            let _ = input.write_all(&part).await;
            room.add_permits(part.len().min(MOST_WAITING));
        }
        // Tells the command that this is all.
        drop(input);
        std::future::pending::<()>().await;
    };
    tokio::select! {
        () = read => {}
        () = write => {}
    }
    Stop::Canceled
}

async fn send_rest(
    pipe: &Receiver,
    buffer: &mut [u8],
    kind: fn(Vec<u8>) -> Body,
    replies: &mut Replies,
) -> Result<(), Stop> {
    let mut sent = 0;
    while sent < MOST_LEFT
        && let Ok(length @ 1..) = pipe.try_read(buffer)
    {
        replies.send(kind(buffer[..length].into())).await?;
        sent += length;
    }
    Ok(())
}

/// Runs one command and says how it ended. What the command left running in the
/// background then stays until the sandbox stops, as in a normal shell, or until
/// someone ends its group. If standard input closes before the command ends, ends the
/// command and everything it started.
pub async fn supervise(arguments: Vec<OsString>) -> io::Result<()> {
    // Processes whose own parents have ended become children of this one.
    #[cfg(target_os = "linux")]
    rustix::process::set_child_subreaper(Some(getpid()))?;
    let mut child_ended = signal(SignalKind::child())?;
    let mut end_all = signal(SignalKind::terminate())?;
    // `end` finds the group in the list of processes.
    let [_group, input, said, program, arguments @ ..] = arguments.as_slice() else {
        return Err(ErrorKind::InvalidInput.into());
    };
    let input = match input.to_str() {
        Some(NO_INPUT) => Stdio::null(),
        _ => File::open(input)?.into(),
    };
    let mut said = File::options().write(true).open(said)?;
    let mut say = |code: i32| said.write_all(&code.to_ne_bytes());
    let started = std::process::Command::new(program)
        .args(arguments)
        .stdin(input)
        .process_group(0)
        .spawn();
    let main = match started {
        Ok(child) => Pid::from_child(&child),
        Err(error) => {
            let missing = error.kind() == ErrorKind::NotFound;
            let reason = if missing {
                "not found".into()
            } else {
                error.to_string()
            };
            let message = format!("{}: {reason}\n", program.display());
            let _ = io::stderr().write_all(message.as_bytes());
            // The same codes as a shell.
            return say(if missing { 127 } else { 126 });
        }
    };
    let mut control = stdin();
    let mut byte = [0];
    let canceled = control.read(&mut byte);
    tokio::pin!(canceled);
    let mut has_ended = false;
    loop {
        loop {
            match wait(WaitOptions::NOHANG) {
                Ok(Some((process, status))) if process == main => {
                    // Whoever asked may have left just now.
                    let _ = say(code(status));
                    has_ended = true;
                }
                Ok(Some(_)) => {}
                Ok(None) => break,
                // Nothing is left.
                Err(_) => return Ok(()),
            }
        }
        tokio::select! {
            _ = child_ended.recv() => {}
            _ = end_all.recv() => break,
            _ = &mut canceled, if !has_ended => break,
        }
    }

    signal_all(Signal::TERM);
    let deadline = Instant::now() + GRACE;
    // Fails once there are no more children, so nothing can be left.
    while let Ok(ended) = wait(WaitOptions::NOHANG) {
        if let Some((process, status)) = ended {
            if process == main {
                let _ = say(code(status));
            }
            continue;
        }
        if Instant::now() >= deadline {
            // Repeated, because they may start more in the meantime.
            signal_all(Signal::KILL);
        }
        sleep(Duration::from_millis(10)).await;
    }
    Ok(())
}

/// As a shell reports it.
fn code(status: WaitStatus) -> i32 {
    let signal = status.terminating_signal().unwrap_or_default();
    status.exit_status().unwrap_or(128 + signal)
}

/// Ends all commands that were started in these groups, with everything they left
/// running. Something in the sandbox can only escape this by ending its supervisor.
pub async fn end(groups: &[String]) -> Result<Body, Stop> {
    let deadline = Instant::now() + 2 * GRACE;
    let mut told = HashSet::new();
    loop {
        let found = supervisors(groups);
        if found.is_empty() {
            return Ok(DONE);
        }
        let late = Instant::now() > deadline;
        if Instant::now() > deadline + GRACE {
            return Err(Stop::Problem("Some commands can't be ended.".into()));
        }
        for process in found {
            if late {
                // Ours end by then, so this only looks like one.
                let _ = kill_process(process, Signal::KILL);
            } else if told.insert(process) {
                let _ = kill_process(process, Signal::TERM);
            }
        }
        sleep(Duration::from_millis(20)).await;
    }
}

fn supervisors(groups: &[String]) -> Vec<Pid> {
    let is_one = |process: &Pid| {
        let line = fs::read(format!("/proc/{}/cmdline", process.as_raw_nonzero()));
        let line = line.unwrap_or_default();
        let mut words = line.split(|byte| *byte == 0).skip(1);
        words.next() == Some(SUPERVISE.as_bytes())
            && words.next().is_some_and(|group| {
                !group.is_empty() && groups.iter().any(|one| one.as_bytes() == group)
            })
    };
    processes().filter(is_one).collect()
}

fn processes() -> impl Iterator<Item = Pid> {
    let all = fs::read_dir("/proc").into_iter().flatten().flatten();
    all.filter_map(|process| Pid::from_raw(process.file_name().to_str()?.parse().ok()?))
}

/// Signals every process that descends from this one.
pub fn signal_all(signal: Signal) {
    let mut children: HashMap<i32, Vec<i32>> = HashMap::new();
    for process in processes() {
        let id = process.as_raw_nonzero().get();
        if let Some(parent) = parent(id) {
            children.entry(parent).or_default().push(id);
        }
    }
    let mut next = vec![getpid().as_raw_nonzero().get()];
    while let Some(parent) = next.pop() {
        for id in children.remove(&parent).unwrap_or_default() {
            if let Some(process) = Pid::from_raw(id) {
                let _ = kill_process(process, signal);
            }
            next.push(id);
        }
    }
}

fn parent(process: i32) -> Option<i32> {
    // The name comes first, in parentheses, and may itself contain anything.
    let status = fs::read(format!("/proc/{process}/stat")).ok()?;
    let status = String::from_utf8_lossy(&status);
    let (_, fields) = status.rsplit_once(')')?;
    fields.split_whitespace().nth(1)?.parse().ok()
}
