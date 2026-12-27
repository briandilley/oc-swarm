//! Runs one virtual machine. Between the worker and QEMU is a process of ours that
//! keeps QEMU within its limits, and ends it soon after the worker leaves, however that
//! happens. So no machine can outlive its worker, and nothing has to be recorded to find
//! it again.

use std::{
    collections::VecDeque,
    fs::{self, File, OpenOptions},
    io::{self, Read as _, Seek as _, Write as _},
    os::{
        fd::{AsRawFd, OwnedFd},
        unix::{
            net::UnixStream as Pair,
            process::{CommandExt, ExitStatusExt},
        },
    },
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, anyhow, bail};
use rustix::{
    event::{PollFd, PollFlags, poll},
    fs::{Mode, OFlags, fstatvfs, openat},
    io::{FdFlags, fcntl_setfd},
    param::clock_ticks_per_second,
    process::{Pid, Resource, Rlimit, Signal, getuid, kill_process, setrlimit},
    stdio::{dup2_stdin, dup2_stdout},
};
use serde::{Deserialize, Serialize};
use swarm_protocol::{
    VM_CONNECTIONS,
    streams::{self, End, Opener},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, BufReader},
    net::UnixStream,
    task::JoinSet,
    time::timeout,
};

use super::confine::{self, Visible};
use crate::backend::Activity;

const START_TIMEOUT: Duration = Duration::from_secs(60);
/// How long a machine has to turn itself off once the worker has left it.
const STOP_TIMEOUT: Duration = Duration::from_secs(5);
/// Like the period of the limits that Linux has for containers.
const CPU_PERIOD: Duration = Duration::from_millis(100);
/// How often to look at a machine that uses all it may.
const LOOK_EVERY: Duration = Duration::from_millis(20);
/// What QEMU may need for itself, on top of the machine's memory. It normally takes
/// far less, but reserves more than it uses.
const MOST_OVERHEAD: u64 = 2 << 30;
const LONGEST_LINE: u64 = 500;
const MOST_LINES: usize = 50;

/// Everything about a machine that is about to start.
#[derive(Clone, Serialize, Deserialize)]
pub struct Setup {
    pub qemu: PathBuf,
    /// The name of the kind of computer that QEMU imitates, and settings for it.
    pub kind: String,
    /// Held for as long as the machine exists.
    pub lock: PathBuf,
    pub kernel: PathBuf,
    /// What Linux unpacks into memory first.
    pub start: PathBuf,
    /// What the helper does in there.
    pub work: String,
    pub disks: Vec<Disk>,
    pub cpu_millis: u32,
    pub memory_mb: u32,
    /// The machine ends once this computer's disk has less space than this.
    pub keep_free_bytes: u64,
    /// The user that QEMU runs as if the worker is root.
    pub user: u32,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Disk {
    /// How the helper finds it.
    pub name: String,
    pub path: PathBuf,
    pub writable: bool,
    /// The disk that this one only holds the changes to.
    pub base: Option<PathBuf>,
}

/// A machine that answered. Ends when dropped.
pub struct Machine {
    pub opener: Opener,
    process: u32,
    memory_bytes: u64,
    _work: JoinSet<()>,
}

impl Machine {
    /// Starts a machine and waits until its helper answers. `program` is the worker.
    pub async fn start(program: &Path, setup: &Setup) -> anyhow::Result<Self> {
        let (ours, theirs) = Pair::pair()?;
        ours.set_nonblocking(true)?;
        let mut ours = UnixStream::from_std(ours)?;
        let mut keeper = tokio::process::Command::new(program)
            .arg("run-vm")
            .arg(serde_json::to_string(setup)?)
            .env_clear()
            .envs(test_settings())
            .stdin(Stdio::from(OwnedFd::from(theirs)))
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            // Pressing Ctrl-C reaches only the worker, which lets machines end in order.
            .process_group(0)
            .spawn()
            .with_context(|| format!("can't run {}", program.display()))?;
        let output = keeper.stdout.take().context("no output")?;
        let errors = keeper.stderr.take().context("no errors")?;
        let mut work = JoinSet::new();
        let (last_words, said) = tokio::sync::oneshot::channel();
        work.spawn(async move {
            let _ = last_words.send(log(errors).await);
        });

        let mut output = BufReader::new(output);
        let mut process = String::new();
        let answer = async {
            output.read_line(&mut process).await?;
            read_line(&mut ours).await
        };
        let answer = match timeout(START_TIMEOUT, answer).await {
            Ok(answer) => answer?,
            Err(_) => bail!("the virtual machine doesn't answer"),
        };
        if answer.is_empty() {
            let said = timeout(STOP_TIMEOUT, said).await;
            let said = said.ok().and_then(Result::ok).unwrap_or_default();
            bail!("the virtual machine ended: {said}");
        }
        if answer != "ready" {
            bail!("the virtual machine can't start: {answer}");
        }
        let end = End::Near(VM_CONNECTIONS, 0);
        let (opener, connection) = streams::connect(ours, end, streams::refuse);
        work.spawn(async move {
            // Its keeper notices when this closes.
            let _until_then = output;
            connection.await;
        });
        Ok(Self {
            opener,
            process: process.trim().parse().context("no process")?,
            memory_bytes: u64::from(setup.memory_mb) << 20,
            _work: work,
        })
    }

    pub fn has_ended(&self) -> bool {
        self.opener.is_closed()
    }

    /// The process can't be another one, because its keeper holds on to it for as long
    /// as the connection is open. QEMU also needs some memory for itself, which doesn't
    /// count, so nobody seems to use more than they may.
    pub fn activity(&self) -> Option<Activity> {
        let mut activity = activity_of(self.process).filter(|_| !self.has_ended())?;
        activity.memory_bytes = activity.memory_bytes.min(self.memory_bytes);
        Some(activity)
    }
}

/// Passes on what QEMU and its keeper say, up to a point, because a machine may be able
/// to cause messages. Returns the last of it.
async fn log(from: impl tokio::io::AsyncRead + Unpin) -> String {
    let mut from = BufReader::new(from);
    let mut last = VecDeque::new();
    for number in 0.. {
        let mut line = Vec::new();
        let mut part = (&mut from).take(LONGEST_LINE);
        let read = part.read_until(b'\n', &mut line).await;
        if read.unwrap_or_default() == 0 {
            break;
        }
        if number < MOST_LINES {
            let line = String::from_utf8_lossy(&line).trim().to_owned();
            tracing::warn!(line, "from a virtual machine's process");
            last.push_back(line);
            if last.len() > 3 {
                last.pop_front();
            }
        }
    }
    Vec::from(last).join(" ")
}

/// Reads no further than the end of the line. Returns nothing if there isn't any.
async fn read_line(from: &mut UnixStream) -> io::Result<String> {
    let mut line = Vec::new();
    while line.len() < LONGEST_LINE as usize {
        match from.read_u8().await {
            Ok(b'\n') | Err(_) => break,
            Ok(byte) => line.push(byte),
        }
    }
    Ok(String::from_utf8_lossy(&line).into_owned())
}

/// The processor time that a process has used so far, from what Linux says about it.
fn cpu_time_in(status: &str) -> Option<Duration> {
    // The name comes first, in parentheses, and may itself contain anything.
    let (_, fields) = status.rsplit_once(')')?;
    let mut times = fields.split_whitespace().skip(11);
    let mut ticks = || times.next()?.parse::<u64>().ok();
    let ticks = ticks()? + ticks()?;
    Some(Duration::from_millis(
        ticks * 1000 / clock_ticks_per_second(),
    ))
}

/// The time and memory that a process has used so far.
fn activity_of(process: u32) -> Option<Activity> {
    let status = fs::read_to_string(format!("/proc/{process}/stat")).ok()?;
    let details = fs::read_to_string(format!("/proc/{process}/status")).ok()?;
    // Leaves out programs and libraries, which Linux can load again.
    let memory = details
        .lines()
        .find_map(|line| line.strip_prefix("RssAnon:"))?;
    let kilobytes: u64 = memory.split_whitespace().next()?.parse().ok()?;
    Some(Activity {
        cpu_time: cpu_time_in(&status)?,
        memory_bytes: kilobytes * 1024,
    })
}

/// Waits until nothing uses a machine's files any more.
pub async fn wait_until_ended(lock: &Path) -> bool {
    let deadline = Instant::now() + STOP_TIMEOUT * 3;
    while File::open(lock).is_ok_and(|lock| lock.try_lock().is_err()) {
        if Instant::now() > deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    true
}

/// The process between the worker and QEMU. Its input is the machine's connection to
/// the worker, and its output is open for as long as the worker wants the machine.
pub fn keep(setup: &str) -> anyhow::Result<()> {
    confine::close_inherited()?;
    confine::outlast_shutdown()?;
    let setup: Setup = serde_json::from_str(setup)?;
    let lock = File::open(&setup.lock).context("no lock")?;
    lock.try_lock().context("it is still running")?;

    let mut passed = Passed::default();
    let arguments = arguments(&setup, &mut passed)?;
    let largest = setup.disks.iter().filter(|disk| disk.writable);
    let largest = largest.map(|disk| fs::metadata(disk.base.as_ref().unwrap_or(&disk.path)));
    let largest = largest.map(|file| file.map_or(0, |file| file.len())).max();
    let largest = largest.unwrap_or_default();
    let limit = |resource, most: u64| {
        let limit = Rlimit {
            current: Some(most),
            maximum: Some(most),
        };
        setrlimit(resource, limit)
    };
    // A disk's file is larger than the disk itself, since it also says what is where.
    limit(Resource::Fsize, largest + largest / 100 + (64 << 20))?;
    limit(Resource::Core, 0)?;
    limit(
        Resource::As,
        (u64::from(setup.memory_mb) << 20) + MOST_OVERHEAD,
    )?;

    let qemu = setup.qemu.canonicalize().context("QEMU is gone")?;
    // To see how QEMU does from where there are no others.
    let processes = File::open("/proc")?;
    // Read there too the first time, and then remembered.
    clock_ticks_per_second();
    // Where this isn't possible, the other layers have to do. The page about the machine
    // says so if they can't.
    let _ = confine::leave_host(&Visible::new(&qemu, opened(&arguments)));
    let mut enter = Command::new("/proc/self/exe");
    enter
        .arg("enter-vm")
        .arg(&qemu)
        .args(&arguments)
        .env_clear()
        // Shows it that this process is still there.
        .stdout(Stdio::piped());
    enter.envs(test_settings());
    if getuid().is_root() {
        enter.uid(setup.user).gid(confine::group(setup.user)?);
    }
    let qemu = enter.spawn().context("can't start QEMU")?;
    let status = openat(
        &processes,
        format!("{}/stat", qemu.id()),
        OFlags::RDONLY | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    drop(processes);
    // Only QEMU has these from now on, so the worker notices when it ends.
    dup2_stdin(File::open("/dev/null")?)?;
    drop(passed);
    watch(qemu, status.into(), &setup, &lock)
}

/// The files among QEMU's arguments that it opens by itself.
fn opened(arguments: &[String]) -> impl Iterator<Item = PathBuf> {
    let opened = arguments.iter();
    let opened = opened.filter(|path| path.starts_with("/proc/self/fd/"));
    opened.map(PathBuf::from)
}

/// What tests of this program ask for. QEMU itself doesn't get to see it.
fn test_settings() -> impl Iterator<Item = (String, String)> {
    std::env::vars().filter(|(name, _)| cfg!(debug_assertions) && name.starts_with("SWARM_TEST_"))
}

/// Files that QEMU gets already open, because it can't open any itself.
#[derive(Default)]
struct Passed(Vec<File>);

impl Passed {
    fn add(&mut self, path: &Path, writable: bool) -> anyhow::Result<i32> {
        let file = OpenOptions::new().read(true).write(writable).open(path);
        let file = file.with_context(|| format!("can't open {}", path.display()))?;
        fcntl_setfd(&file, FdFlags::empty())?;
        let number = file.as_raw_fd();
        self.0.push(file);
        Ok(number)
    }
}

/// The machine has disks, a connection to the worker, and a way to give memory back.
/// There is no network, screen or anything else that isn't listed here.
fn arguments(setup: &Setup, passed: &mut Passed) -> anyhow::Result<Vec<String>> {
    // Looking for a clock that isn't there would take a second. Free memory goes back in
    // pieces of 128 KB, because Linux keeps 32 of them, and normally they are far larger.
    // It passes on the last word to the helper.
    let line = format!(
        "quiet panic=-1 reboot=t initcall_blacklist=cmos_init \
         page_reporting.page_reporting_order=5 {}",
        setup.work
    );
    let mut opened = |path| {
        let number = passed.add(path, false)?;
        anyhow::Ok(format!("/proc/self/fd/{number}"))
    };
    let (kernel, start) = (opened(&setup.kernel)?, opened(&setup.start)?);
    let processors = setup.cpu_millis.div_ceil(1000).to_string();
    let memory = format!("{}M", setup.memory_mb);
    let mut all: Vec<String> = [
        "-nodefaults",
        "-no-user-config",
        "-no-reboot",
        "-display",
        "none",
        "-sandbox",
        "on,obsolete=deny,elevateprivileges=deny,spawn=deny,resourcecontrol=deny",
        "-machine",
        &setup.kind,
        "-cpu",
        CPU,
        "-smp",
        &processors,
        "-m",
        &memory,
        "-kernel",
        &kernel,
        "-initrd",
        &start,
        "-append",
        &line,
        "-global",
        "virtio-mmio.force-legacy=false",
        "-device",
        "virtio-balloon-device,free-page-reporting=on",
        "-device",
        "virtio-serial-device,max_ports=2",
        "-chardev",
        "socket,id=worker,fd=0",
        "-device",
        "virtserialport,chardev=worker",
    ]
    .map(String::from)
    .into();
    let mut add = |option: &str, value: String| all.extend([option.into(), value]);
    for (index, disk) in setup.disks.iter().enumerate() {
        let mut open = |path, writable, name: &str| {
            let number = passed.add(path, writable)?;
            // Without a set of its own, QEMU would close and open the file by itself.
            add("-add-fd", format!("fd={number},set={number}"));
            add(
                "-blockdev",
                format!(
                    "driver=file,node-name={name}-file,filename=/dev/fdset/{number},\
                     read-only={},discard=unmap",
                    if writable { "off" } else { "on" },
                ),
            );
            anyhow::Ok(())
        };
        let name = format!("disk{index}");
        let mut format = "raw".to_owned();
        if let Some(base) = &disk.base {
            open(base, false, &format!("{name}-base"))?;
            format = format!("qcow2,backing={name}-base");
        }
        open(&disk.path, disk.writable, &name)?;
        if disk.base.is_some() {
            let raw =
                format!("driver=raw,node-name={name}-base,file={name}-base-file,read-only=on");
            add("-blockdev", raw);
        }
        let read_only = if disk.writable { "off" } else { "on" };
        add(
            "-blockdev",
            format!(
                "driver={format},node-name={name},file={name}-file,read-only={read_only},\
                 discard=unmap"
            ),
        );
        add(
            "-device",
            format!(
                "virtio-blk-device,drive={name},serial={},werror=report,rerror=report",
                disk.name
            ),
        );
    }
    Ok(all)
}

/// Leaves out virtual machines inside the machine, which Linux still has more trouble
/// keeping apart.
#[cfg(target_arch = "x86_64")]
const CPU: &str = "host,-vmx,-svm,pmu=off";
#[cfg(not(target_arch = "x86_64"))]
const CPU: &str = "host,pmu=off";

/// Watches over QEMU until it ends. The lock is next to the machine's disk.
fn watch(mut qemu: Child, mut status: File, setup: &Setup, lock: &File) -> anyhow::Result<()> {
    let process = Pid::from_child(&qemu);
    let mut output = io::stdout();
    writeln!(output, "{}", qemu.id())?;
    output.flush()?;
    let allowed = |time: Duration| time * setup.cpu_millis / 1000;
    let most = allowed(CPU_PERIOD).as_secs_f64();
    // How much more it may use right now. Grows with time, up to one period.
    let mut left = most;
    let mut before = (Instant::now(), Duration::ZERO);
    let mut paused = false;
    let mut leaving: Option<Instant> = None;
    loop {
        if let Some(status) = qemu.try_wait()? {
            return match (status.code(), status.signal()) {
                (Some(0), _) => Ok(()),
                (_, Some(signal)) => Err(anyhow!("QEMU was ended by signal {signal}")),
                _ => Err(anyhow!("QEMU failed")),
            };
        }
        if let Some(since) = leaving {
            if since.elapsed() > STOP_TIMEOUT {
                qemu.kill()?;
            }
            thread::sleep(LOOK_EVERY);
            continue;
        }

        let mut text = String::new();
        status.rewind()?;
        // Fails if it has just ended.
        let _ = status.read_to_string(&mut text);
        let now = (Instant::now(), cpu_time_in(&text).unwrap_or(before.1));
        left += allowed(now.0 - before.0).as_secs_f64();
        left = left.min(most) - now.1.saturating_sub(before.1).as_secs_f64();
        before = now;
        if paused != (left < 0.0) {
            paused = !paused;
            // This can't reach another process, because QEMU keeps its number until
            // this one has noticed its end.
            let signal = if paused { Signal::STOP } else { Signal::CONT };
            kill_process(process, signal)?;
        }
        let free = fstatvfs(lock)?;
        if free.f_bavail * free.f_frsize < setup.keep_free_bytes {
            qemu.kill()?;
            qemu.wait()?;
            bail!("ended a virtual machine, because this computer's disk is almost full");
        }

        let wait = if left < most / 2.0 {
            LOOK_EVERY
        } else {
            CPU_PERIOD
        };
        // Returns early once the worker has left, because that is always reported.
        let mut worker = [PollFd::new(&output, PollFlags::empty())];
        if poll(&mut worker, Some(&wait.try_into()?)).is_ok_and(|ready| ready > 0) {
            leaving = Some(Instant::now());
            // It needs to run to turn itself off.
            kill_process(process, Signal::CONT)?;
        }
    }
}

/// Becomes QEMU, without any way to reach more than it was given.
pub fn enter(mut command: impl Iterator<Item = String>) -> anyhow::Result<()> {
    let qemu = command.next().context("no program")?;
    let arguments: Vec<_> = command.collect();
    confine::end_with_parent()?;
    confine::outlast_shutdown()?;
    dup2_stdout(File::options().write(true).open("/dev/null")?)?;
    confine::limit_files(&Visible::new(Path::new(&qemu), opened(&arguments)))?;
    confine::limit_calls()?;
    // Each would reserve a lot of address space, which is limited.
    confine::become_program(&qemu, &arguments, c"MALLOC_ARENA_MAX=2")
}

/// Tells the worker which layers of protection work on this computer.
pub fn check(qemu: &Path) -> anyhow::Result<()> {
    let layers = confine::try_layers(qemu)?;
    println!("{}", serde_json::to_string(&layers)?);
    Ok(())
}
