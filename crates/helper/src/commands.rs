//! Runs commands. Each has a supervisor: a second copy of this program that
//! adopts everything the command starts, so that all of it can be ended, however it
//! was started. The supervisor stays as long as any of that runs.

use std::{
    collections::{HashMap, HashSet},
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
    sync::{Arc, OnceLock},
    time::Duration,
};

use rustix::{
    cmsg_space,
    io::{FdFlags, fcntl_setfd},
    net::{
        RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, SendAncillaryBuffer,
        SendAncillaryMessage, SendFlags, recvmsg, sendmsg,
    },
    process::{Pid, Signal, WaitOptions, WaitStatus, getpid, kill_process, wait},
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

use crate::{DONE, Replies, Stop, files::explain, workspace};

/// How long a canceled command has to clean up.
pub const GRACE: Duration = Duration::from_secs(2);
/// More than a pipe holds.
const MOST_LEFT: usize = 2 * 1024 * 1024;
/// How much input may wait for a command that doesn't read it.
const MOST_WAITING: usize = 4 * 1024 * 1024;
pub const SUPERVISE: &str = "supervise";
/// How much sooner Linux ends a command than the helper, in thousandths of all memory.
const SOONER: i32 = 200;
/// What a shell reports for a command that was killed.
const KILLED: i32 = 137;
const OUT_OF_MEMORY: &str = "The sandbox ran out of memory, so Linux ended this command.\n";
/// For a command that failed by itself, such as a build that lost its compiler. Linux may also
/// have ended a part of another command.
const PART_OUT_OF_MEMORY: &str = "The sandbox ran out of memory while this command ran, so \
    Linux ended a program. That may be why it failed.\n";
/// Where Linux says how often it ended something for lack of memory. First for containers, in
/// both versions of cgroups, and last for the whole computer.
const COUNTS: [&str; 3] = [
    "/sys/fs/cgroup/memory.events",
    "/sys/fs/cgroup/memory/memory.oom_control",
    WHOLE_COMPUTER,
];
const WHOLE_COMPUTER: &str = "/proc/vmstat";

/// The same places. Before them comes this sandbox's own group, if it sees those of the computer.
fn counts() -> &'static [String] {
    static ALL: OnceLock<Vec<String>> = OnceLock::new();
    ALL.get_or_init(|| {
        let groups = fs::read_to_string("/proc/self/cgroup").unwrap_or_default();
        let others = COUNTS.map(String::from);
        own_count(&groups).into_iter().chain(others).collect()
    })
}

/// Nothing for a container, which only sees its own group and takes that for the whole tree.
fn own_count(groups: &str) -> Option<String> {
    let group = groups.lines().find_map(|line| line.strip_prefix("0::/"))?;
    (!group.is_empty()).then(|| format!("/sys/fs/cgroup/{group}/memory.events"))
}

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
    let killed_before = killed_for_memory(counts());
    let (input, reader) = input.unzip();
    // Its supervisor gets everything through this. It must not look for anything in this
    // process, because that may belong to the next command by then.
    let (control, its_control) = UnixStream::pair().map_err(cant_start)?;
    let reader = reader.map(Receiver::into_blocking_fd).transpose();
    send_file(&control, reader.map_err(cant_start)?).map_err(cant_start)?;
    control.set_nonblocking(true).map_err(cant_start)?;
    let mut control = tokio::net::UnixStream::from_std(control).map_err(cant_start)?;
    let mut supervisor = tokio::process::Command::new("/proc/self/exe")
        .arg(SUPERVISE)
        .arg(&run.group)
        .args(&run.command)
        .current_dir(folder)
        .envs(crate::environment())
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
                    let status = supervisor.wait().await.map_err(cant_start)?;
                    if let Some(command) = command.and_then(Pid::from_raw) {
                        end_unsupervised(command).await;
                    }
                    let failed = status.code().filter(|code| *code != 0);
                    break failed.unwrap_or(128 + status.signal().unwrap_or_default());
                }
            }
        };
        let killed = killed_for_memory(counts());
        // Anything it left running may keep these open, so don't wait for the end.
        send_rest(&output, &mut stdout, Body::Stdout, replies).await?;
        send_rest(&errors, &mut stderr, Body::Stderr, replies).await?;
        if let Some(reason) = about_memory(code, killed_before, killed, has_own_linux) {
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

/// Starts something that Linux ends before the helper and its supervisors if the sandbox runs
/// out of memory. Without this, it could end the helper, and with it all other commands,
/// because what many new files take up belongs to no process. A process passes this on to those
/// it starts. It can also undo it, but only harms its own sandbox with that.
pub fn sooner<T>(start: impl FnOnce() -> T) -> T {
    const PLACE: &str = "/proc/self/oom_score_adj";
    let own = fs::read_to_string(PLACE).unwrap_or_default();
    let own: i32 = own.trim().parse().unwrap_or_default();
    // Starting it matters more, so this may fail.
    let _ = fs::write(PLACE, (own + SOONER).min(1000).to_string());
    let started = start();
    let _ = fs::write(PLACE, own.to_string());
    started
}

/// How often Linux ended something for lack of memory, and where it says so.
type Killed = (&'static str, u64);

/// Nothing if Linux doesn't say it anywhere.
fn killed_for_memory(places: &'static [String]) -> Option<Killed> {
    places.iter().find_map(|place| {
        let all = fs::read_to_string(place).ok()?;
        let count = all
            .lines()
            .find_map(|line| line.strip_prefix("oom_kill "))?;
        Some((place.as_str(), count.trim().parse().ok()?))
    })
}

/// Whether nothing else runs on this Linux, as in a virtual machine.
fn has_own_linux() -> bool {
    let first = fs::read("/proc/1/cmdline").unwrap_or_default();
    first.split(|byte| *byte == 0).nth(1) == Some(b"virtual-machine")
}

/// What to say about a command that ended with this code.
fn about_memory(
    code: i32,
    before: Option<Killed>,
    after: Option<Killed>,
    has_own_linux: impl FnOnce() -> bool,
) -> Option<&'static str> {
    let ((place, before), (same, after)) = before.zip(after)?;
    if place != same || after <= before {
        return None;
    }
    match code {
        0 => None,
        KILLED => Some(OUT_OF_MEMORY),
        // Otherwise anything on the host could have run out of memory.
        _ if place != WHOLE_COMPUTER || has_own_linux() => Some(PART_OUT_OF_MEMORY),
        _ => None,
    }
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
    recvmsg(control, &mut bytes, &mut attached, RecvFlags::empty())?;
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
    // Processes whose own parents have ended become children of this one.
    #[cfg(target_os = "linux")]
    rustix::process::set_child_subreaper(Some(getpid()))?;
    let mut child_ended = signal(SignalKind::child())?;
    let mut end_all = signal(SignalKind::terminate())?;
    // `end` finds the group in the list of processes.
    let [_group, program, arguments @ ..] = arguments.as_slice() else {
        return Err(ErrorKind::InvalidInput.into());
    };
    let control = UnixStream::from(io::stdin().as_fd().try_clone_to_owned()?);
    let input = receive_file(&control)?;
    control.set_nonblocking(true)?;
    let mut until_canceled = tokio::net::UnixStream::from_std(control.try_clone()?)?;
    // Never has to wait, because it only says two numbers.
    let say = |number: i32| (&control).write_all(&number.to_ne_bytes());
    let mut command = std::process::Command::new(program);
    command
        .args(arguments)
        .stdin(input.map_or_else(Stdio::null, Stdio::from))
        .process_group(0);
    let started = sooner(|| command.spawn());
    let main = match started {
        Ok(child) => {
            let main = Pid::from_child(&child);
            // Whoever asked may have left already. Then this still has to end the command.
            let _ = say(main.as_raw_nonzero().get());
            main
        }
        Err(error) => {
            let missing = error.kind() == ErrorKind::NotFound;
            let reason = if missing {
                "not found".into()
            } else {
                error.to_string()
            };
            let message = format!("{}: {reason}\n", program.display());
            let _ = io::stderr().write_all(message.as_bytes());
            let _ = say(0);
            // The same codes as a shell.
            return say(if missing { 127 } else { 126 });
        }
    };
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

    end_descendants(&[Signal::TERM], |process, status| {
        if process == main {
            let _ = say(code(status));
        }
    })
    .await;
    Ok(())
}

/// Ends everything that descends from this process, and returns once nothing is left. Uses force
/// after a while, or at once if there is nothing to ask with.
pub async fn end_descendants(ask: &[Signal], mut ended: impl FnMut(Pid, WaitStatus)) {
    ask.iter().for_each(|signal| signal_all(*signal));
    let patience = if ask.is_empty() {
        Duration::ZERO
    } else {
        GRACE
    };
    let deadline = Instant::now() + patience;
    // Fails once there are no more children, so nothing can be left.
    while let Ok(next) = wait(WaitOptions::NOHANG) {
        if let Some((process, status)) = next {
            ended(process, status);
            continue;
        }
        if Instant::now() >= deadline {
            // Repeated, because they may start more in the meantime.
            signal_all(Signal::KILL);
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

pub fn processes() -> impl Iterator<Item = Pid> {
    let all = fs::read_dir("/proc").into_iter().flatten().flatten();
    all.filter_map(|process| Pid::from_raw(process.file_name().to_str()?.parse().ok()?))
}

/// Ends a command that lost its supervisor, before anyone hears that it ended. Nothing adopts
/// what it starts any more, so this finds only its descendants and its own group. Gives up on
/// one that starts others faster than this can stop them.
async fn end_unsupervised(command: Pid) {
    let deadline = Instant::now() + GRACE;
    let mut found = HashSet::new();
    // First stops them all, because those whose parent has ended can't be found.
    loop {
        let mut all = descendants(command);
        let id = command.as_raw_nonzero().get();
        all.extend(processes().filter(|process| {
            let group = |(_, group)| group == id;
            parent_and_group(process.as_raw_nonzero().get()).is_some_and(group)
        }));
        let before = found.len();
        for process in all {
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

/// Signals every process that descends from this one.
pub fn signal_all(signal: Signal) {
    for process in descendants(getpid()) {
        let _ = kill_process(process, signal);
    }
}

pub fn descendants(of: Pid) -> Vec<Pid> {
    let mut children: HashMap<i32, Vec<Pid>> = HashMap::new();
    for process in processes() {
        if let Some((parent, _)) = parent_and_group(process.as_raw_nonzero().get()) {
            children.entry(parent).or_default().push(process);
        }
    }
    let mut found = Vec::new();
    let mut next = vec![of];
    while let Some(parent) = next.pop() {
        let id = parent.as_raw_nonzero().get();
        let children = children.remove(&id).unwrap_or_default();
        found.extend(&children);
        next.extend(children);
    }
    found
}

fn parent_and_group(process: i32) -> Option<(i32, i32)> {
    // The name comes first, in parentheses, and may itself contain anything.
    let status = fs::read(format!("/proc/{process}/stat")).ok()?;
    let status = String::from_utf8_lossy(&status);
    let (_, fields) = status.rsplit_once(')')?;
    let mut fields = fields.split_whitespace().skip(1);
    Some((fields.next()?.parse().ok()?, fields.next()?.parse().ok()?))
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

    #[test]
    fn only_a_failure_while_memory_ran_out_says_so() {
        let own = |count| Some((COUNTS[0], count));
        let all = |count| Some((WHOLE_COMPUTER, count));
        let shared = |code, before, after| about_memory(code, before, after, || false);
        assert_eq!(shared(KILLED, own(1), own(2)), Some(OUT_OF_MEMORY));
        assert_eq!(shared(101, own(1), own(2)), Some(PART_OUT_OF_MEMORY));
        assert_eq!(shared(0, own(1), own(2)), None);
        for code in [2, KILLED] {
            assert_eq!(shared(code, own(2), own(2)), None);
            // One of them is missing, or they count different things.
            for (before, after) in [(None, own(2)), (own(1), None), (own(1), all(2))] {
                assert_eq!(shared(code, before, after), None);
            }
        }
        // That may have been anything on the host.
        assert_eq!(shared(2, all(1), all(2)), None);
        let alone = about_memory(2, all(1), all(2), || true);
        assert_eq!(alone, Some(PART_OUT_OF_MEMORY));
    }

    #[test]
    fn a_count_that_cannot_be_read_is_none() {
        // The second one exists, but counts nothing.
        let places = ["/missing", "/proc/self/stat"].map(String::from).into();
        assert_eq!(killed_for_memory(Vec::leak(places)), None);
    }

    #[test]
    fn a_sandbox_that_shares_its_computer_finds_its_own_count() {
        let shared = "0::/swarm.slice/swarm-sandboxes.slice/swarm-70000.service\n";
        let own =
            "/sys/fs/cgroup/swarm.slice/swarm-sandboxes.slice/swarm-70000.service/memory.events";
        assert_eq!(own_count(shared).as_deref(), Some(own));
        // The second one is the older version of cgroups.
        for container in ["0::/\n", "5:memory:/docker/1\n", ""] {
            assert_eq!(own_count(container), None);
        }
    }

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
