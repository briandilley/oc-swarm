//! Runs commands. Each has a supervisor: a second copy of this program that
//! keeps track of everything the command starts, so that all of it can be ended, however it
//! was started. The supervisor stays as long as any of that runs. How it does that, and what
//! can escape from it, depends on the system and is in `processes`.

use std::{
    collections::HashSet,
    ffi::OsString,
    fs,
    io::{self, ErrorKind, IoSlice, IoSliceMut, Write},
    mem::MaybeUninit,
    os::{
        fd::{AsFd, OwnedFd},
        unix::{
            net::UnixStream,
            process::{CommandExt, ExitStatusExt},
        },
    },
    path::PathBuf,
    process::Stdio,
    sync::Arc,
    time::Duration,
};

use rustix::{
    cmsg_space,
    io::{FdFlags, fcntl_setfd},
    net::{
        RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, SendAncillaryBuffer,
        SendAncillaryMessage, SendFlags, recvmsg, sendmsg,
    },
    process::{Pid, Signal, WaitOptions, WaitStatus, kill_process, wait},
};
use swarm_protocol::{
    streams::{self, Stream},
    v1::{FilePart, Run, helper_reply::Body},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, ReadHalf},
    net::unix::pipe::{Receiver, Sender, pipe},
    signal::unix::{SignalKind, signal},
    sync::{Semaphore, mpsc},
    task::yield_now,
    time::{Instant, sleep},
};

use crate::{
    DONE, Replies, Stop,
    files::explain,
    memory,
    processes::{self, Family},
    workspace,
};

/// How long a canceled command has to clean up.
pub const GRACE: Duration = Duration::from_secs(2);
/// More than a pipe holds.
const MOST_LEFT: usize = 2 * 1024 * 1024;
/// How much input may wait for a command that doesn't read it.
const MOST_WAITING: usize = 4 * 1024 * 1024;
pub const SUPERVISE: &str = "supervise";
pub const BEGIN: &str = "begin";

pub async fn run(
    run: Run,
    from: &mut ReadHalf<Stream>,
    replies: &mut Replies,
) -> Result<Body, Stop> {
    let folder = start_in(&run.folder)?;
    let cant_start = |error: io::Error| Stop::Problem(format!("The command can't start: {error}."));
    let (stdout, mut output) = pipe().map_err(cant_start)?;
    let (stderr, mut errors) = pipe().map_err(cant_start)?;
    let input = run.input.then(pipe).transpose().map_err(cant_start)?;
    let memory = memory::Before::now();
    let (input, reader) = input.unzip();
    // Its supervisor gets everything through this. It must not look for anything in this
    // process, because that may belong to the next command by then.
    let (control, its_control) = UnixStream::pair().map_err(cant_start)?;
    let reader = reader.map(Receiver::into_blocking_fd).transpose();
    send_file(&control, reader.map_err(cant_start)?).map_err(cant_start)?;
    control.set_nonblocking(true).map_err(cant_start)?;
    let mut control = tokio::net::UnixStream::from_std(control).map_err(cant_start)?;
    let mut supervisor = crate::supervisor(false)
        .map_err(cant_start)?
        .arg(SUPERVISE)
        .arg(&run.group)
        .args(&run.command)
        .current_dir(folder)
        .envs(crate::environment(run.finds_own_programs))
        .envs(&run.environment)
        // It ends the command once the other end closes, however that happens.
        .stdin(OwnedFd::from(its_control))
        .stdout(stdout.into_blocking_fd().map_err(cant_start)?)
        .stderr(stderr.into_blocking_fd().map_err(cant_start)?)
        .spawn()
        .map_err(cant_start)?;

    let work = async {
        let (mut stdout, mut stderr) = (vec![0; 32 * 1024], vec![0; 32 * 1024]);
        let (mut output_open, mut errors_open) = (true, true);
        let mut number = [0; 4];
        let mut command = None;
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
                // The supervisor says which process the command is, and later how it ended. It
                // may stay longer than that.
                read = control.read_exact(&mut number) => {
                    let number = i32::from_ne_bytes(number);
                    if read.is_ok() && command.is_some() {
                        break number;
                    }
                    if read.is_ok() {
                        command = Some(number);
                        continue;
                    }
                    // Something else ended the supervisor, and its command may go on.
                    let number = supervisor.id().and_then(|id| Pid::from_raw(id.cast_signed()));
                    let status = supervisor.wait().await.map_err(cant_start)?;
                    if let Some(command) = command.and_then(Pid::from_raw) {
                        end_unsupervised(Family::without_supervisor(number, command)).await;
                    }
                    let failed = status.code().filter(|code| *code != 0);
                    break failed.unwrap_or(128 + status.signal().unwrap_or_default());
                }
            }
        };
        let about_memory = memory.explain(code);
        // Anything it left running may keep these open, so don't wait for the end.
        send_rest(&output, &mut stdout, Body::Stdout, replies).await?;
        send_rest(&errors, &mut stderr, Body::Stderr, replies).await?;
        if let Some(reason) = about_memory {
            replies.send(Body::Stderr(reason.into())).await?;
        }
        Ok(Body::Exit(code))
    };
    tokio::select! {
        result = work => result,
        stop = pass_input(from, input) => Err(stop),
    }
}

pub fn start_in(folder: &str) -> Result<PathBuf, Stop> {
    // Without a slash at the end, because people see this.
    let folder: PathBuf = workspace().join(folder).components().collect();
    let found =
        fs::metadata(&folder).map_err(|error| explain(&error, &folder.to_string_lossy()))?;
    if !found.is_dir() {
        return Err(Stop::Problem(format!(
            "{} isn't a folder.",
            folder.display()
        )));
    }
    Ok(folder)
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
    // Asks Linux itself. Tokio may not have heard of the last output yet when the command has
    // already ended, and its `try_read` would then find nothing.
    while sent < MOST_LEFT
        && let Ok(length @ 1..) = rustix::io::read(pipe, &mut *buffer)
    {
        replies.send(kind(buffer[..length].into())).await?;
        sent += length;
    }
    Ok(())
}

/// Sends the supervisor the file that its command reads as its input, if any.
pub fn send_file(control: &UnixStream, file: Option<OwnedFd>) -> io::Result<()> {
    let files: Vec<_> = file.iter().map(AsFd::as_fd).collect();
    let mut space = [MaybeUninit::uninit(); cmsg_space!(ScmRights(1))];
    let mut attached = SendAncillaryBuffer::new(&mut space);
    if !files.is_empty() {
        attached.push(SendAncillaryMessage::ScmRights(&files));
    }
    // A file can't go without at least one byte.
    let byte = [IoSlice::new(&[0])];
    sendmsg(control, &byte, &mut attached, SendFlags::empty())?;
    Ok(())
}

pub fn receive_file(control: &UnixStream) -> io::Result<Option<OwnedFd>> {
    let mut space = [MaybeUninit::uninit(); cmsg_space!(ScmRights(1))];
    let mut attached = RecvAncillaryBuffer::new(&mut space);
    let mut byte = [0];
    let mut bytes = [IoSliceMut::new(&mut byte)];
    if recvmsg(control, &mut bytes, &mut attached, RecvFlags::empty())?.bytes == 0 {
        // Whoever had to send it is gone.
        return Err(ErrorKind::UnexpectedEof.into());
    }
    let file = attached.drain().find_map(|message| match message {
        RecvAncillaryMessage::ScmRights(mut files) => files.next(),
        _ => None,
    });
    if let Some(file) = &file {
        // The command only gets it as its input.
        fcntl_setfd(file, FdFlags::CLOEXEC)?;
    }
    Ok(file)
}

/// Runs one command and says how it ended. What the command left running in the
/// background then stays until the sandbox stops, as in a normal shell, or until
/// someone ends its group. Its own standard input is a socket to whoever started it. If
/// that closes before the command ends, ends the command and everything it started.
pub async fn supervise(arguments: Vec<OsString>) -> io::Result<()> {
    let mut family = Family::adopt()?;
    let mut child_ended = signal(SignalKind::child())?;
    let mut end_all = signal(SignalKind::terminate())?;
    // `end` finds the group in the list of processes.
    let [_group, command @ ..] = arguments.as_slice() else {
        return Err(ErrorKind::InvalidInput.into());
    };
    let control = UnixStream::from(io::stdin().as_fd().try_clone_to_owned()?);
    let input = receive_file(&control)?;
    control.set_nonblocking(true)?;
    let mut until_canceled = tokio::net::UnixStream::from_std(control.try_clone()?)?;
    // Never has to wait, because it only says two numbers.
    let say = |number: i32| (&control).write_all(&number.to_ne_bytes());
    let (begins, its_control) = UnixStream::pair()?;
    let mut first = std::process::Command::new(processes::own_file()?);
    first
        .arg(BEGIN)
        .args(command)
        .stdin(OwnedFd::from(its_control))
        .process_group(0);
    family.mark(&mut first);
    let main = Pid::from_child(&memory::sooner(|| first.spawn())?);
    // Whoever asked may have left already. Then this still has to end the command.
    let _ = say(main.as_raw_nonzero().get());
    // The command only begins now, because it may end this process at once. Without its number,
    // nobody could end it after that. Fails if something has ended it already.
    let _ = send_file(&begins, input);
    let mut byte = [0];
    let canceled = until_canceled.read(&mut byte);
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
                // It has no children any more.
                Err(_) if family.is_gone() => return Ok(()),
                Err(_) => break,
            }
        }
        tokio::select! {
            _ = child_ended.recv() => {}
            () = family.may_have_changed() => {}
            _ = end_all.recv() => break,
            _ = &mut canceled, if !has_ended => break,
        }
    }

    end_family(&mut family, &[Signal::TERM], |process, status| {
        if process == main {
            let _ = say(code(status));
        }
    })
    .await;
    Ok(())
}

/// Becomes a command, once its supervisor sends what it reads as its input. Returns only if there
/// is no supervisor any more.
pub fn begin(command: &[OsString]) -> io::Result<()> {
    let [program, arguments @ ..] = command else {
        return Err(ErrorKind::InvalidInput.into());
    };
    let input = receive_file(&UnixStream::from(io::stdin().as_fd().try_clone_to_owned()?))?;
    let error = std::process::Command::new(program)
        .args(arguments)
        .stdin(input.map_or_else(Stdio::null, Stdio::from))
        .exec();
    let missing = error.kind() == ErrorKind::NotFound;
    let reason = if missing {
        "not found".into()
    } else {
        error.to_string()
    };
    let message = format!("{}: {reason}\n", program.display());
    let _ = io::stderr().write_all(message.as_bytes());
    // The same codes as a shell.
    std::process::exit(if missing { 127 } else { 126 })
}

/// Ends everything that this process has started, and returns once nothing is left. Uses force
/// after a while, or at once if there is nothing to ask with.
pub async fn end_family(
    family: &mut Family,
    ask: &[Signal],
    mut ended: impl FnMut(Pid, WaitStatus),
) {
    for signal in ask {
        family.signal(*signal);
    }
    let patience = if ask.is_empty() {
        Duration::ZERO
    } else {
        GRACE
    };
    let deadline = Instant::now() + patience;
    loop {
        match wait(WaitOptions::NOHANG) {
            Ok(Some((process, status))) => {
                ended(process, status);
                continue;
            }
            // It has no children any more.
            Err(_) if family.is_gone() => return,
            _ => {}
        }
        if Instant::now() >= deadline {
            // Repeated, because they may start more in the meantime.
            family.signal(Signal::KILL);
        }
        sleep(Duration::from_millis(10)).await;
    }
}

/// As a shell reports it.
pub fn code(status: WaitStatus) -> i32 {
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
        let words = processes::arguments(*process);
        let mut words = words.iter().skip(1);
        words
            .next()
            .is_some_and(|word| word == SUPERVISE.as_bytes())
            && words.next().is_some_and(|group| {
                !group.is_empty() && groups.iter().any(|one| one.as_bytes() == group)
            })
    };
    // The cheap question first.
    let all = processes::all().filter(is_one);
    all.filter(|process| processes::is_ours(*process)).collect()
}

/// Ends a command that lost its supervisor, before anyone hears that it ended. Gives up on one
/// that starts others faster than this can stop them.
async fn end_unsupervised(mut left: Family) {
    let deadline = Instant::now() + GRACE;
    let mut found = HashSet::new();
    // First stops them all, because those whose parent has ended can't be found.
    loop {
        let before = found.len();
        for process in left.running() {
            if found.insert(process) {
                let _ = kill_process(process, Signal::STOP);
            }
        }
        if found.len() == before || Instant::now() >= deadline {
            break;
        }
        // Everything else in the helper goes on meanwhile.
        yield_now().await;
    }
    loop {
        // At least once, however long that took. Fails for those that are gone.
        found.retain(|process| kill_process(*process, Signal::KILL).is_ok());
        if found.is_empty() || Instant::now() >= deadline {
            break;
        }
        sleep(Duration::from_millis(10)).await;
    }
}

#[cfg(test)]
mod tests {
    use swarm_protocol::{
        streams::{End, connect, refuse},
        v1::HelperReply,
    };
    use tokio::{
        io::{copy, duplex, split},
        time::timeout,
    };

    use super::*;

    #[tokio::test]
    async fn the_last_output_is_sent_before_tokio_hears_of_it() {
        let echo = async |stream| {
            let (mut from, mut to) = split(stream);
            let _ = copy(&mut from, &mut to).await;
        };
        let (near, far) = duplex(1024);
        let (opener, work) = connect(near, End::Near(1, 0), refuse);
        tokio::spawn(work);
        tokio::spawn(connect(far, End::Far(1, 0), echo).1);
        let (mut sent, to) = split(opener.open().await.unwrap());
        let mut replies = Replies(to);

        // Tokio only looks for news while this waits for something, which it doesn't in between.
        let (command, output) = pipe().unwrap();
        rustix::io::write(&command, b"last").unwrap();
        let rest = send_rest(&output, &mut [0; 8], Body::Stdout, &mut replies).await;
        assert!(rest.is_ok());
        let reply = timeout(Duration::from_secs(5), streams::read(&mut sent)).await;
        let reply: HelperReply = reply.expect("the output is lost").unwrap();
        assert_eq!(reply.body, Some(Body::Stdout(b"last".into())));
    }
}
