//! Runs commands. Each has a supervisor: a second copy of this program that
//! adopts everything the command starts, so that canceling can end all of it.

use std::{
    collections::HashMap,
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

use rustix::process::{Pid, Signal, WaitOptions, getpid, kill_process, wait};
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

use crate::{Replies, Stop, WORKSPACE, files::explain};

/// How long a canceled command has to clean up.
const GRACE: Duration = Duration::from_secs(2);
/// More than a pipe holds.
const MOST_LEFT: usize = 2 * 1024 * 1024;
/// How much input may wait for a command that doesn't read it.
const MOST_WAITING: usize = 4 * 1024 * 1024;
/// In place of a path, for a command without input.
const NO_INPUT: &str = "-";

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
    let mut supervisor = tokio::process::Command::new("/proc/self/exe")
        .arg("supervise")
        .arg(input_path)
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
        let status = loop {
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
                status = supervisor.wait() => break status,
            }
        };
        // Anything it left running may keep these open, so don't wait for the end.
        send_rest(&output, &mut stdout, Body::Stdout, replies).await?;
        send_rest(&errors, &mut stderr, Body::Stderr, replies).await?;
        let status = status.map_err(cant_start)?;
        let signal = status.signal().unwrap_or_default();
        Ok(Body::Exit(status.code().unwrap_or(128 + signal)))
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

/// Runs one command and leaves with its exit code. What the command left running in
/// the background then stays until the sandbox stops, as in a normal shell. If
/// standard input closes first, ends the command and everything it started.
pub async fn supervise(command: Vec<OsString>) -> io::Result<()> {
    // Processes whose own parents have ended become children of this one.
    #[cfg(target_os = "linux")]
    rustix::process::set_child_subreaper(Some(getpid()))?;
    let mut child_ended = signal(SignalKind::child())?;
    let (input, command) = command.split_first().ok_or(ErrorKind::InvalidInput)?;
    let (program, arguments) = command.split_first().ok_or(ErrorKind::InvalidInput)?;
    let input = match input.to_str() {
        Some(NO_INPUT) => Stdio::null(),
        _ => File::open(input)?.into(),
    };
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
            std::process::exit(if missing { 127 } else { 126 });
        }
    };
    let mut control = stdin();
    let mut byte = [0];
    let canceled = control.read(&mut byte);
    tokio::pin!(canceled);
    loop {
        while let Ok(Some((process, status))) = wait(WaitOptions::NOHANG) {
            if process == main {
                let signal = status.terminating_signal().unwrap_or_default();
                std::process::exit(status.exit_status().unwrap_or(128 + signal));
            }
        }
        tokio::select! {
            _ = child_ended.recv() => {}
            _ = &mut canceled => break,
        }
    }

    signal_all(Signal::TERM);
    let deadline = Instant::now() + GRACE;
    // Fails once there are no more children, so nothing can be left.
    while let Ok(ended) = wait(WaitOptions::NOHANG) {
        if ended.is_some() {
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

/// Signals every process that descends from this one.
pub fn signal_all(signal: Signal) {
    let mut children: HashMap<i32, Vec<i32>> = HashMap::new();
    for process in fs::read_dir("/proc").into_iter().flatten().flatten() {
        let id = process.file_name().to_str().and_then(|id| id.parse().ok());
        if let Some(id) = id
            && let Some(parent) = parent(id)
        {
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
