//! Runs one virtual machine. Between the worker and QEMU is a process of ours that keeps QEMU
//! within its limits, and ends it soon after the worker leaves, however that happens. So no
//! virtual machine can outlive its worker, and nothing has to be recorded to find it again.

use std::{
    collections::VecDeque,
    fs::{self, File, OpenOptions},
    io::{self, Read as _, Seek as _, Write as _},
    net::Shutdown,
    os::{
        fd::{AsFd as _, AsRawFd, OwnedFd},
        unix::{
            fs::MetadataExt as _,
            net::UnixStream as Pair,
            process::{CommandExt, ExitStatusExt},
        },
    },
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex, PoisonError},
    thread,
    time::{Duration, Instant, SystemTime},
};

use anyhow::{Context, anyhow, bail};
use rustix::{
    event::{PollFd, PollFlags, poll},
    fs::{AtFlags, Dir, Mode, OFlags, fstatvfs, openat, statat, unlinkat},
    io::{Errno, FdFlags, fcntl_setfd},
    param::clock_ticks_per_second,
    process::{Pid, Resource, Rlimit, Signal, getuid, kill_process, setrlimit},
    stdio::{dup2_stdin, dup2_stdout},
};
use serde::{Deserialize, Deserializer, Serialize};
use swarm_protocol::{
    NORMAL_NETWORK, ONLY_PROXY, PROGRAM_CONNECTIONS, PROXY_NETWORK, READY, VM_CONNECTIONS,
    streams::{self, End, Opener, Stream},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, BufReader},
    net::UnixStream,
    sync::mpsc,
    task::JoinSet,
    time::{sleep, timeout},
};

use super::confine::{self, Visible};
use crate::{
    backend::Activity,
    outside::{Outside, Places},
};

/// The smallest computer that QEMU can imitate, with even less in it.
#[cfg(target_arch = "x86_64")]
const KIND: &str =
    "microvm,accel=kvm,acpi=off,pit=off,pic=off,rtc=off,isa-serial=off,x-option-roms=off";
#[cfg(not(target_arch = "x86_64"))]
const KIND: &str = "virt,accel=kvm,gic-version=max";
/// How long a virtual machine that starts may go without an answer and without writing
/// anything.
const START_TIMEOUT: Duration = Duration::from_secs(60);
/// How long a sandbox may take to start, even if it still writes. Only our own programs run
/// until then, but they repair a disk that wasn't saved. Images may take any time.
const SANDBOX_START_TIMEOUT: Duration = Duration::from_secs(10 * 60);
/// How long a virtual machine that turns itself off may go without saving anything.
const QUIET_TIMEOUT: Duration = Duration::from_secs(10);
/// How long it may take to save its files, even if it still makes progress.
const SAVE_TIMEOUT: Duration = Duration::from_secs(10 * 60);
/// How long messages from a virtual machine that has ended may take to arrive.
const LAST_WORDS_TIMEOUT: Duration = Duration::from_secs(5);
/// A file next to the lock. It exists from when a virtual machine starts until it has saved
/// everything, so that also a power cut doesn't go unnoticed.
pub const UNSAVED: &str = "unsaved";
/// With less space than this on the computer's disk, virtual machines that still fill it are
/// turned off, and none are started. It is also what the others need to save their files.
const KEEP_FREE: u64 = 2 << 30;
/// With less than this, virtual machines that save their files wait. A disk without any space
/// would damage the files of everyone.
const LEAST_FREE: u64 = 512 << 20;
/// How much more space a virtual machine may take during a shortage. Linux writes a little
/// even if nothing happens.
const STILL_FILLS: u64 = 16 << 20;
/// What the helper does in a virtual machine that is a sandbox.
pub const BOOT: &str = "boot";
/// Like the period of the limits that Linux has for containers.
const CPU_PERIOD: Duration = Duration::from_millis(100);
/// How often to look at a virtual machine that uses all it may.
const LOOK_EVERY: Duration = Duration::from_millis(20);
/// What QEMU may need for itself, on top of the virtual machine's memory. It normally takes
/// far less, but reserves more than it uses.
const MOST_OVERHEAD: u64 = 2 << 30;
const LONGEST_LINE: u64 = 500;
const MOST_LINES: usize = 50;

/// Everything about a virtual machine that is about to start.
#[derive(Clone, Serialize, Deserialize)]
pub struct Setup {
    pub qemu: PathBuf,
    /// Held for as long as the virtual machine exists.
    pub lock: PathBuf,
    pub kernel: PathBuf,
    /// What Linux unpacks into memory first.
    pub start: PathBuf,
    /// What the helper does in there.
    pub work: String,
    #[serde(deserialize_with = "read_connects")]
    pub network: Connects,
    pub disks: Vec<Disk>,
    pub cpu_millis: u32,
    pub memory_mb: u32,
    /// The user that QEMU runs as if the worker is root.
    pub user: u32,
    pub for_tests: ForTests,
}

/// How programs in a virtual machine can connect.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Connects {
    /// With the normal network.
    Normal,
    /// By themselves too, but the same is allowed as with the proxy.
    Proxy,
    /// Not without the proxy.
    OnlyProxy,
}

/// Also reads what workers said before there were three ways. One that still runs while its program
/// is replaced starts the new program. Whether it had the normal network was all it said.
fn read_connects<'a, D: Deserializer<'a>>(from: D) -> Result<Connects, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Written {
        Normal(bool),
        Now(Connects),
    }
    Ok(match Written::deserialize(from)? {
        Written::Normal(true) => Connects::Normal,
        // It wouldn't take connections that programs make by themselves.
        Written::Normal(false) => Connects::OnlyProxy,
        Written::Now(connects) => connects,
    })
}

/// What tests change.
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct ForTests {
    /// The most bytes a second that a virtual machine can save.
    pub disk_speed: Option<u64>,
    /// A file that says how many bytes are free.
    pub free_space: Option<PathBuf>,
    /// How long a virtual machine may take to save its files.
    pub save_timeout: Option<Duration>,
    /// How long one that starts may do nothing.
    pub start_timeout: Option<Duration>,
}

impl ForTests {
    pub fn from_environment() -> Self {
        let setting = |name: &str| std::env::var(name).ok().filter(|_| cfg!(debug_assertions));
        let number = |name: &str| setting(name)?.parse().ok();
        Self {
            disk_speed: number("SWARM_TEST_DISK_SPEED"),
            start_timeout: number("SWARM_TEST_START_SECONDS").map(Duration::from_secs),
            ..Self::default()
        }
    }
}

/// The space on the computer's disk. Can still be asked when no files can be opened.
pub struct Space {
    disk: File,
    /// Says something else in tests.
    said: Option<File>,
}

impl Space {
    /// Of the disk that has this file.
    pub fn around(file: &Path, for_tests: &ForTests) -> io::Result<Self> {
        let said = for_tests.free_space.as_ref();
        Ok(Self {
            disk: File::open(file)?,
            said: said.map(File::open).transpose()?,
        })
    }

    pub fn is_short(&self) -> anyhow::Result<bool> {
        Ok(self.free()? < KEEP_FREE)
    }

    fn free(&self) -> anyhow::Result<u64> {
        if let Some(mut said) = self.said.as_ref() {
            let mut text = String::new();
            said.rewind()?;
            said.read_to_string(&mut text)?;
            return Ok(text.trim().parse()?);
        }
        let space = fstatvfs(&self.disk)?;
        Ok(space.f_bavail * space.f_frsize)
    }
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

type Programs = Arc<Mutex<Option<mpsc::Sender<Stream>>>>;

/// A virtual machine that answered. Ends when dropped.
pub struct VirtualMachine {
    pub opener: Opener,
    pub connects: Connects,
    /// Whether it should have a network device, but couldn't make one.
    pub has_device_problem: bool,
    /// Who hears of connections that programs make, unless it has the normal network.
    programs: Programs,
    process: u32,
    memory_bytes: u64,
    watcher: Mutex<tokio::process::Child>,
    _work: JoinSet<()>,
}

impl VirtualMachine {
    /// Starts a virtual machine and waits until its helper answers. `program` is the worker.
    /// Connections go through `outside` if it has the normal network. Otherwise someone has to
    /// ask for them.
    pub async fn start(
        program: &Path,
        setup: &Setup,
        outside: Arc<Outside>,
    ) -> anyhow::Result<Self> {
        let (ours, theirs) = Pair::pair()?;
        ours.set_nonblocking(true)?;
        let mut ours = UnixStream::from_std(ours)?;
        let mut watcher = tokio::process::Command::new(program)
            .arg("run-vm")
            .arg(serde_json::to_string(setup)?)
            .env_clear()
            .envs(test_settings())
            .stdin(Stdio::from(OwnedFd::from(theirs)))
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            // Pressing Ctrl-C reaches only the worker, which lets virtual machines end in
            // order.
            .process_group(0)
            .spawn()
            .with_context(|| format!("can't run {}", program.display()))?;
        let output = watcher.stdout.take().context("no output")?;
        let errors = watcher.stderr.take().context("no errors")?;
        let mut work = JoinSet::new();
        let (last_words, said) = tokio::sync::oneshot::channel();
        // Goes on after this is dropped, because saving can still fail then.
        tokio::spawn(async move {
            let _ = last_words.send(log(errors).await);
        });

        let mut output = BufReader::new(output);
        let mut process = String::new();
        let answer = async {
            output.read_line(&mut process).await?;
            read_line(&mut ours).await
        };
        let answer = tokio::select! {
            answer = answer => answer?,
            () = hangs(setup) => bail!("the virtual machine doesn't answer"),
        };
        if answer.is_empty() {
            let said = timeout(LAST_WORDS_TIMEOUT, said).await;
            let said = said.ok().and_then(Result::ok).unwrap_or_default();
            bail!("the virtual machine ended: {said}");
        }
        let (mut connects, mut has_problem) = (setup.network, false);
        if let Some(problem) = answer.strip_prefix(ONLY_PROXY) {
            tracing::warn!(problem, "programs in a virtual machine need the proxy");
            (connects, has_problem) = (Connects::OnlyProxy, true);
        } else if answer != READY {
            bail!("the virtual machine can't start: {answer}");
        }
        let end = End::Near(VM_CONNECTIONS, PROGRAM_CONNECTIONS);
        let places = Places::default();
        let programs = Programs::default();
        let wanted = programs.clone();
        let connect = move |stream| {
            let (outside, places) = (outside.clone(), places.clone());
            let wanted = wanted.clone();
            async move {
                if connects == Connects::Normal {
                    return outside.serve(places, stream).await;
                }
                let wanted = wanted.lock().unwrap_or_else(PoisonError::into_inner);
                if let Some(wanted) = &*wanted {
                    // The program hears that nobody is there if this fails.
                    let _ = wanted.try_send(stream);
                }
            }
        };
        let (opener, connection) = streams::connect(ours, end, connect);
        work.spawn(async move {
            // Its watcher notices when this closes.
            let _until_then = output;
            connection.await;
        });
        Ok(Self {
            opener,
            connects,
            has_device_problem: has_problem,
            programs,
            process: process.trim().parse().context("no process")?,
            memory_bytes: u64::from(setup.memory_mb) << 20,
            watcher: Mutex::new(watcher),
            _work: work,
        })
    }

    /// Ends it at once, for one whose files nobody needs any more.
    pub fn kill(&self) {
        let mut watcher = self.watcher.lock().unwrap_or_else(PoisonError::into_inner);
        // QEMU ends along with it. Fails if both have ended already.
        let _ = watcher.start_kill();
    }

    /// What programs connect to from now on. Nobody else gets these any more.
    pub fn connections(&self) -> Option<mpsc::Receiver<Stream>> {
        if self.connects != Connects::Proxy {
            return None;
        }
        let (sender, connections) = mpsc::channel(PROGRAM_CONNECTIONS);
        *self.programs.lock().unwrap_or_else(PoisonError::into_inner) = Some(sender);
        Some(connections)
    }

    pub fn has_ended(&self) -> bool {
        self.opener.is_closed()
    }

    /// The process can't be another one, because its watcher holds on to it for as long
    /// as the connection is open. QEMU also needs some memory for itself, which doesn't
    /// count, so nobody seems to use more than they may.
    pub fn activity(&self) -> Option<Activity> {
        let mut activity = activity_of(self.process).filter(|_| !self.has_ended())?;
        activity.memory_bytes = activity.memory_bytes.min(self.memory_bytes);
        Some(activity)
    }
}

/// Returns once a virtual machine that starts takes too long.
async fn hangs(setup: &Setup) {
    let quiet = setup.for_tests.start_timeout.unwrap_or(START_TIMEOUT);
    let writable = setup.disks.iter().filter(|disk| disk.writable);
    let paths: Vec<_> = writable.map(|disk| &disk.path).collect();
    let last_written = || {
        let times = paths.iter().map(|path| fs::metadata(path)?.modified());
        times.filter_map(io::Result::ok).max()
    };
    let started = Instant::now();
    let (mut before, mut last_progress) = (last_written(), started);
    while last_progress.elapsed() < quiet
        && (setup.work != BOOT || started.elapsed() < SANDBOX_START_TIMEOUT)
    {
        sleep(Duration::from_millis(500)).await;
        let now = last_written();
        if now != before {
            (before, last_progress) = (now, Instant::now());
        }
    }
}

/// Passes on what QEMU and its watcher say, up to a point, because a virtual machine may be
/// able to cause messages. Returns the last of it.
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

/// Whether a virtual machine still uses these files, such as to save the rest.
pub fn is_in_use(lock: &Path) -> bool {
    File::open(lock).is_ok_and(|lock| lock.try_lock().is_err())
}

/// Waits until nothing uses a virtual machine's files any more.
pub async fn wait_until_ended(lock: &Path) -> bool {
    // The process beside QEMU keeps to the limit by itself.
    let deadline = Instant::now() + SAVE_TIMEOUT + QUIET_TIMEOUT;
    while is_in_use(lock) {
        if Instant::now() > deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    true
}

/// The process between the worker and QEMU. Its input is the virtual machine's connection to
/// the worker, and its output is open for as long as the worker wants the virtual machine.
pub fn keep(setup: &str) -> anyhow::Result<()> {
    confine::close_inherited()?;
    confine::outlast_shutdown()?;
    let setup: Setup = serde_json::from_str(setup)?;
    let lock = File::open(&setup.lock).context("no lock")?;
    // The worker has waited for an earlier virtual machine, but may just be looking at this.
    lock.lock()?;
    let folder = File::open(setup.lock.parent().context("no folder")?)?;
    File::create(setup.lock.with_file_name(UNSAVED))?;
    folder.sync_all()?;
    let writable = setup.disks.iter().filter(|disk| disk.writable);
    let saved: Result<Vec<_>, _> = writable.map(|disk| File::open(&disk.path)).collect();
    let saved = saved.context("can't open a disk")?;
    let space = Space::around(&setup.lock, &setup.for_tests)?;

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
    drop(passed);
    let status = Status {
        folder,
        process: qemu.id(),
        processes,
        saved,
        space,
        connection: Pair::from(io::stdin().as_fd().try_clone_to_owned()?),
    };
    dup2_stdin(File::open("/dev/null")?)?;
    watch(qemu, &status, &setup)?;
    // It only turns itself off after it has saved everything.
    match unlinkat(&status.folder, UNSAVED, AtFlags::empty()) {
        Ok(()) | Err(Errno::NOENT) => Ok(()),
        Err(error) => Err(error.into()),
    }
}

/// What the process beside QEMU can see and do, because it has no other files left.
struct Status {
    /// The sandbox's own, with the mark that not everything is saved.
    folder: File,
    process: u32,
    /// The folder where Linux says how each process does.
    processes: File,
    /// The disks that the virtual machine can change.
    saved: Vec<File>,
    space: Space,
    /// The virtual machine's connection to the worker. It turns itself off when this closes.
    connection: Pair,
}

impl Status {
    /// Whether the worker took the mark away, because it's about to delete the files. It may
    /// not be the one that started this.
    fn is_unwanted(&self) -> bool {
        let mark = statat(&self.folder, UNSAVED, AtFlags::empty());
        mark.is_err_and(|error| error == Errno::NOENT)
    }

    fn read(&self, path: &str) -> io::Result<String> {
        let flags = OFlags::RDONLY | OFlags::CLOEXEC;
        let path = format!("{}/{path}", self.process);
        let mut text = String::new();
        File::from(openat(&self.processes, path, flags, Mode::empty())?)
            .read_to_string(&mut text)?;
        Ok(text)
    }

    fn cpu_time(&self) -> Option<Duration> {
        cpu_time_in(&self.read("stat").ok()?)
    }

    /// Changes whenever the virtual machine writes something.
    fn last_saved(&self) -> Option<SystemTime> {
        let times = self.saved.iter();
        times
            .filter_map(|disk| disk.metadata().ok()?.modified().ok())
            .max()
    }

    /// How much space its disks take on this computer.
    fn size(&self) -> u64 {
        let disks = self.saved.iter().filter_map(|disk| disk.metadata().ok());
        disks.map(|disk| disk.blocks() * 512).sum()
    }

    /// Whether it waits for this computer's own disk. That can take long at the very end, when
    /// everything has been passed on and nothing more is written.
    fn waits_for_disk(&self) -> io::Result<bool> {
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
        let threads = format!("{}/task", self.process);
        let threads = openat(&self.processes, threads, flags, Mode::empty())?;
        for thread in Dir::read_from(threads)? {
            let thread = thread?;
            let name = thread.file_name().to_string_lossy();
            // Fails for a thread that has just ended, and for the folder's own names.
            let status = self.read(&format!("task/{name}/stat")).unwrap_or_default();
            let state = status.rsplit_once(')').map(|(_, fields)| fields.trim());
            if state.is_some_and(|state| state.starts_with('D')) {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

/// A virtual machine that turns itself off.
struct Leaving {
    since: Instant,
    /// How much space it took then.
    size: u64,
    last_progress: Instant,
    last_saved: Option<SystemTime>,
}

impl Leaving {
    fn new(status: &Status) -> Self {
        Self {
            since: Instant::now(),
            size: status.size(),
            last_progress: Instant::now(),
            last_saved: status.last_saved(),
        }
    }

    /// Whether others need the space that is left more than this one. What it still has to
    /// save was in its memory, so nobody loses files because it writes more than that.
    fn has_to_wait(&self, status: &Status, setup: &Setup) -> anyhow::Result<bool> {
        let free = status.space.free()?;
        let most = self.size + (u64::from(setup.memory_mb) << 20);
        Ok(free < LEAST_FREE || free < KEEP_FREE && status.size() > most)
    }

    /// It gets the time it needs, unless it hangs or never finishes. Waiting doesn't count as
    /// hanging, but the limit on its processors does, because a virtual machine that only
    /// computes doesn't save anything.
    fn is_overdue(&mut self, status: &Status, waits: bool, most: Duration) -> bool {
        let last_saved = status.last_saved();
        if waits || last_saved != self.last_saved || status.waits_for_disk().unwrap_or(false) {
            self.last_saved = last_saved;
            self.last_progress = Instant::now();
        }
        self.last_progress.elapsed() > QUIET_TIMEOUT || self.since.elapsed() > most
    }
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

/// The virtual machine has disks, a connection to the worker, and a way to give memory back.
/// There is no network card, screen or anything else that isn't listed here.
fn arguments(setup: &Setup, passed: &mut Passed) -> anyhow::Result<Vec<String>> {
    // Looking for a clock that isn't there would take a second. Free memory goes back in
    // pieces of 128 KB, because Linux keeps 32 of them, and normally they are far larger.
    // It passes on the last words to the helper.
    let line = format!(
        "quiet panic=-1 reboot=t initcall_blacklist=cmos_init \
         page_reporting.page_reporting_order=5 {}{}",
        setup.work,
        match setup.network {
            Connects::Normal => format!(" {NORMAL_NETWORK}"),
            Connects::Proxy => format!(" {PROXY_NETWORK}"),
            Connects::OnlyProxy => String::new(),
        },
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
        KIND,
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
        let speed = setup.for_tests.disk_speed.filter(|_| disk.writable);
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
        let mut drive = name.clone();
        let mut more = "";
        if let Some(speed) = speed {
            drive += "-slow";
            // The limit would hold back everything that waits as one, as no real disk does.
            more = ",request-merging=off";
            add(
                "-object",
                format!("throttle-group,id={name}-speed,x-bps-write={speed}"),
            );
            add(
                "-blockdev",
                format!(
                    "driver=throttle,node-name={drive},throttle-group={name}-speed,file={name},\
                     discard=unmap"
                ),
            );
        }
        add(
            "-device",
            format!(
                "virtio-blk-device,drive={drive},serial={},werror=report,rerror=report{more}",
                disk.name
            ),
        );
    }
    Ok(all)
}

/// Leaves out virtual machines inside the virtual machine, which Linux still has more trouble
/// keeping apart.
#[cfg(target_arch = "x86_64")]
const CPU: &str = "host,-vmx,-svm,pmu=off";
#[cfg(not(target_arch = "x86_64"))]
const CPU: &str = "host,pmu=off";

/// Watches over QEMU until it ends. The limits also count while the virtual machine turns
/// itself off, because nothing inside has to do that.
fn watch(mut qemu: Child, status: &Status, setup: &Setup) -> anyhow::Result<()> {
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
    let mut leaving: Option<Leaving> = None;
    // How large it was when the computer's disk got short of space.
    let mut before_shortage = None;
    let save_timeout = setup.for_tests.save_timeout.unwrap_or(SAVE_TIMEOUT);
    // Whether the worker has left. That is always reported at once.
    let has_left = |wait: Duration| {
        let mut worker = [PollFd::new(&output, PollFlags::empty())];
        let wait = wait.try_into().ok();
        poll(&mut worker, wait.as_ref()).is_ok_and(|ready| ready > 0)
    };
    loop {
        if let Some(ended) = qemu.try_wait()? {
            return match (ended.code(), ended.signal()) {
                (Some(0), _) if leaving.is_some() || has_left(Duration::ZERO) => Ok(()),
                (Some(0), _) => Err(anyhow!("a virtual machine ended by itself")),
                (_, Some(signal)) => Err(anyhow!("QEMU was ended by signal {signal}")),
                _ => Err(anyhow!("QEMU failed")),
            };
        }

        // Missing if it has just ended.
        let now = (Instant::now(), status.cpu_time().unwrap_or(before.1));
        left += allowed(now.0 - before.0).as_secs_f64();
        left = left.min(most) - now.1.saturating_sub(before.1).as_secs_f64();
        before = now;

        let mut waits = false;
        if let Some(leaving) = &mut leaving {
            if status.is_unwanted() {
                qemu.kill()?;
                qemu.wait()?;
                return Ok(());
            }
            waits = leaving.has_to_wait(status, setup)?;
            if leaving.is_overdue(status, waits, save_timeout) {
                qemu.kill()?;
                qemu.wait()?;
                bail!("ended a virtual machine that didn't finish saving its files");
            }
        } else if status.space.is_short()? {
            let size = status.size();
            if size > *before_shortage.get_or_insert(size) + STILL_FILLS {
                if setup.work != BOOT {
                    // Nobody needs an image that is only half made.
                    qemu.kill()?;
                    qemu.wait()?;
                    bail!("this computer's disk is almost full");
                }
                eprintln!("turning off a virtual machine, because it fills this computer's disk");
                status.connection.shutdown(Shutdown::Both)?;
                leaving = Some(Leaving::new(status));
            }
        } else {
            before_shortage = None;
        }

        let pause = waits || left < 0.0;
        if paused != pause {
            paused = pause;
            // This can't reach another process, because QEMU keeps its number until this one
            // has noticed its end.
            kill_process(process, if paused { Signal::STOP } else { Signal::CONT })?;
        }
        if leaving.is_some() {
            thread::sleep(LOOK_EVERY);
        } else if has_left(if left < most / 2.0 {
            LOOK_EVERY
        } else {
            CPU_PERIOD
        }) {
            leaving = Some(Leaving::new(status));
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
    confine::apply_rules(&Visible::new(Path::new(&qemu), opened(&arguments)))?;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn understands_a_worker_from_before_it_was_replaced() {
        let of = |network: &str| {
            let setup = format!(
                r#"{{"qemu":"/usr/bin/qemu","lock":"/a/about.json","kernel":"/a/kernel",
                "start":"/a/start","work":"boot","network":{network},"disks":[],
                "cpu_millis":500,"memory_mb":256,"user":70000,"for_tests":{{}}}}"#
            );
            let setup: Setup = serde_json::from_str(&setup).unwrap();
            // What is written now can be read too.
            let again: Setup =
                serde_json::from_str(&serde_json::to_string(&setup).unwrap()).unwrap();
            assert_eq!(again.network, setup.network);
            setup.network
        };
        assert_eq!(of("true"), Connects::Normal);
        assert_eq!(of("false"), Connects::OnlyProxy);
        assert_eq!(of("\"Proxy\""), Connects::Proxy);
    }
}
