//! A sandbox that runs. systemd starts the helper in the sandbox's account, in a unit of its own that
//! sees little of the computer.
//!
//! **The worker's connection is the helper's input and output.** When it ends, everything in the
//! sandbox has to end. The helper can't be trusted with that: the sandbox may have halted it. So this
//! program stays and waits, see [`wait`]. If it's ended itself, systemd ends the sandbox (`BindsTo`).

use std::{
    env::current_exe,
    fs::{self, File},
    io::Read,
    os::{
        fd::{AsFd, BorrowedFd},
        unix::{
            fs::{FileExt, MetadataExt},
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
    fcntl::{OFlag, openat},
    poll::{PollFd, PollFlags, PollTimeout, poll},
    sys::stat::Mode,
};

use crate::{
    limits,
    records::Record,
    request::{Id, Kind, Size},
    settings::is_plain,
    tools::{command, explain, output},
};

const SYSTEMCTL: &str = "/usr/bin/systemctl";
const SYSTEMD_RUN: &str = "/usr/bin/systemd-run";
/// The word that starts this program as the one that waits.
pub const WAIT: &str = "wait";
/// The word that starts this program in the sandbox's account, right before the helper.
pub const RUN: &str = "run";
const SOCKET: &str = "swarm-accounts.socket";
/// Connections beyond those of running sandboxes, so that `list` and `stop` always get one.
pub const SPARE: usize = 10;
const LONGEST_START: Duration = Duration::from_secs(60);
/// How long systemd may take to forget a sandbox that has just ended.
const LONGEST_END: Duration = Duration::from_secs(10);
/// How often to look again while nothing runs in the unit. That is so for a moment before the helper
/// starts, and when it has ended.
const PAUSE: u16 = 100;
/// Linux doesn't always say when a group is gone. If it has just reported something, it waits for 10 ms
/// with the next report, and forgets that one if the group is removed by then (`cgroup_file_notify` and
/// `cgroup_rm_file` in `kernel/cgroup/cgroup.c`). So this looks by itself once in a while.
const LONGEST_LOOK: u16 = 1000;
const MOST_PAUSES: u32 = 100;

/// What every sandbox gets, whatever the worker asks for.
const SETTINGS: [&str; 34] = [
    // No way to get more rights.
    "NoNewPrivileges=yes",
    "CapabilityBoundingSet=",
    "LockPersonality=yes",
    "RestrictRealtime=yes",
    "KeyringMode=private",
    // Little to see of the computer and of others.
    "PrivateDevices=yes",
    "PrivateIPC=yes",
    "PrivateTmp=yes",
    "ProtectControlGroups=yes",
    "ProtectKernelLogs=yes",
    "ProtectKernelModules=yes",
    "ProtectKernelTunables=yes",
    "ProtectProc=invisible",
    "ProtectHome=tmpfs",
    "ProtectSystem=strict",
    "RemoveIPC=yes",
    "TemporaryFileSystem=/dev/shm:mode=1777",
    // The sockets of services are in there. Finding names can need these two files.
    "TemporaryFileSystem=/run:ro",
    "BindReadOnlyPaths=-/run/systemd/resolve/resolv.conf",
    "BindReadOnlyPaths=-/run/systemd/resolve/stub-resolv.conf",
    // Where rented servers get their credentials.
    "IPAddressDeny=169.254.0.0/16",
    // Everything ends at once. The main program can't delay it.
    "KillSignal=SIGKILL",
    "TimeoutStopSec=10",
    "TimeoutStartSec=30",
    // A program that needs too much memory ends, but not the whole sandbox.
    "OOMPolicy=continue",
    "MemorySwapMax=0",
    "IgnoreSIGPIPE=no",
    "Environment=PATH=/usr/local/bin:/usr/bin:/bin",
    "Environment=LANG=C.UTF-8",
    // A line for each, because systemd skips those that aren't there.
    "InaccessiblePaths=-/var/lib/docker",
    "InaccessiblePaths=-/var/lib/containerd",
    "InaccessiblePaths=-/var/lib/swarm-accounts",
    "InaccessiblePaths=-/var/spool",
    "InaccessiblePaths=-/var/log",
];
/// Where people keep files of their own. The sandboxes' folders may be in one of them.
const PLACES: [&str; 3] = ["/srv", "/mnt", "/media"];

/// What Linux calls the group of a unit's programs.
fn group_of(number: u32) -> PathBuf {
    Path::new(limits::GROUPS)
        .join("swarm.slice")
        .join(limits::SLICE)
        .join(name_of(number))
}

fn name_of(number: u32) -> String {
    format!("swarm-{number}.service")
}

/// Otherwise a full host couldn't stop anything. systemd just closes the connections beyond that.
pub fn check_room(most: usize) -> Result<(), String> {
    let needed = most + SPARE;
    let shown = ["show", "--property=MaxConnections", "--value", SOCKET];
    let done = output(SYSTEMCTL, &shown)?;
    let has = String::from_utf8_lossy(&done.stdout)
        .trim()
        .parse::<usize>();
    match has {
        Ok(has) if has >= needed => Ok(()),
        Ok(has) => Err(format!(
            "{SOCKET} has MaxConnections={has}, but {most} sandboxes need at least {needed}, so that \
             there is always room to stop one. Write MaxConnections={needed} into it, then run \
             `systemctl daemon-reload`."
        )),
        Err(_) => Err(explain(SYSTEMCTL, &done)),
    }
}

/// Whether the limits for all sandboxes would apply to one that starts now. Only a unit in the slice can
/// tell, see `limits`, so this runs one that does nothing else.
pub fn check_limits() -> Result<(), String> {
    let (own_unit, own_program) = (own_unit()?, own_program()?);
    limits::check_space()?;
    let arguments = [
        "--quiet",
        "--wait",
        "--pipe",
        "--collect",
        &format!("--slice={}", limits::SLICE),
        &format!("--property=BindsTo={own_unit}"),
        &format!("--property=After={own_unit}"),
        "--property=RuntimeMaxSec=30",
        // The worker asks again and again, and the logs would fill up with that.
        "--property=LogLevelMax=notice",
        "--",
        &own_program,
        limits::CHECK,
    ];
    let done = output(SYSTEMD_RUN, &arguments)?;
    let said = String::from_utf8_lossy(&done.stdout);
    match said.trim_end().split_once(" problem ") {
        _ if done.status.success() => Ok(()),
        Some((_, problem)) => Err(problem.into()),
        None => Err(format!(
            "systemd can't check the limits for sandboxes: {}",
            explain(SYSTEMD_RUN, &done)
        )),
    }
}

/// Whether one that is for this could start now.
pub fn check_kind(kind: Kind) -> Result<(), String> {
    match kind {
        Kind::Sandbox => check_limits(),
        // Nothing would keep it to its allowed destinations.
        Kind::Agent => Err("Agents can't run directly on a computer with Linux.".into()),
    }
}

/// Waits until systemd has forgotten the last time that this sandbox ran.
pub fn wait_until_gone(record: &Record) -> Result<(), String> {
    let late = Instant::now() + LONGEST_END;
    let shown = [
        "show",
        "--property=LoadState",
        "--value",
        &name_of(record.number),
    ];
    loop {
        let done = output(SYSTEMCTL, &shown)?;
        if !done.status.success() {
            return Err(explain(SYSTEMCTL, &done));
        }
        if done.stdout.trim_ascii() == b"not-found" {
            return Ok(());
        }
        if Instant::now() >= late {
            return Err("This sandbox already runs. Stop it first.".into());
        }
        sleep(Duration::from_millis(20));
    }
}

/// Has systemd start the helper. The check of the limits runs right before it, and that one answers
/// the worker, so that its answer always comes first. Returns the folder of the unit's group, or
/// nothing if it has ended already.
pub fn start(worker: &UnixStream, record: &Record, size: &Size) -> Result<Option<File>, String> {
    let (number, parent) = (record.number, &*record.parent);
    let own_program = own_program()?;
    limits::check_space()?;
    let properties = properties(&own_unit()?, &own_program, number, parent, size);
    let mut arguments = vec!["--quiet".into(), "--pipe".into(), "--collect".into()];
    arguments.push(format!("--unit={}", name_of(number)));
    arguments.push(format!("--slice={}", limits::SLICE));
    arguments.extend(properties.map(|property| format!("--property={property}")));
    let helper = parent.join(format!("{number}/programs/helper"));
    arguments.extend(["--".into(), own_program, RUN.into()]);
    arguments.push(helper.display().to_string());
    arguments.extend(["serve", "shares-computer"].map(String::from));
    let arguments: Vec<_> = arguments.iter().map(String::as_str).collect();

    let problem = |error| format!("Can't start the sandbox: {error}.");
    let connection = || worker.as_fd().try_clone_to_owned().map(Stdio::from);
    let mut asks = command(SYSTEMD_RUN, &arguments)
        .stdin(connection().map_err(problem)?)
        .stdout(connection().map_err(problem)?)
        .stderr(Stdio::piped())
        .spawn()
        .map_err(problem)?;
    let late = Instant::now() + LONGEST_START;
    let group = loop {
        if let Ok(group) = File::open(group_of(number)) {
            break Ok(Some(group));
        }
        if asks.try_wait().map_err(problem)?.is_some() {
            let mut said = String::new();
            let from = asks.stderr.take();
            let _ = from.map(|from| from.take(1000).read_to_string(&mut said));
            break match said.trim() {
                "" => Ok(None),
                said => Err(format!("systemd can't start the sandbox: {said}")),
            };
        }
        if Instant::now() >= late {
            break Err("systemd takes too long to start the sandbox. Try again later.".into());
        }
        sleep(Duration::from_millis(5));
    };
    // The unit has the connection by now, so this one isn't needed any more.
    let _ = asks.kill();
    let _ = asks.wait();
    group
}

/// Turns this process into the helper. It runs in the sandbox's account by now. Its errors would go to
/// the pipe that only `start` reads, and only until the unit runs. So they go nowhere, and not to the
/// computer's logs, which a sandbox could fill.
pub fn become_helper(helper: &str, arguments: &[String]) -> String {
    let error = Command::new(helper)
        .args(arguments)
        .stderr(Stdio::null())
        .exec();
    format!("Can't start the helper: {error}.")
}

fn properties(
    own_unit: &str,
    own_program: &str,
    number: u32,
    parent: &Path,
    size: &Size,
) -> impl Iterator<Item = String> + use<> {
    let folder = parent.join(number.to_string());
    let folder = folder.display();
    let mut all = vec![
        format!("User={number}"),
        format!("Group={number}"),
        format!("BindsTo={own_unit}"),
        format!("After={own_unit}"),
        format!("MemoryMax={}M", size.memory),
        format!("TasksMax={}", size.processes),
        format!("CPUQuota={}%", size.processors),
        // As root, but within the unit's limits. If it says no, the helper never starts.
        format!("ExecStartPre=+{own_program} {}", limits::CHECK),
        // Not even the numbers of the other sandboxes.
        format!("TemporaryFileSystem={}:ro", parent.display()),
        format!("BindPaths={folder}/home {folder}/workspace"),
        format!("BindReadOnlyPaths={folder}/programs"),
        format!("WorkingDirectory={folder}/workspace"),
        format!("Environment=SWARM_WORKSPACE={folder}/workspace"),
    ];
    all.extend(PLACES.map(|place| {
        // An inaccessible folder can't have accessible ones in it.
        if parent.starts_with(place) {
            format!("TemporaryFileSystem={place}:ro")
        } else {
            format!("InaccessiblePaths=-{place}")
        }
    }));
    SETTINGS.into_iter().map(String::from).chain(all)
}

/// systemd ends the sandbox together with this one.
fn own_unit() -> Result<String, String> {
    let groups = fs::read_to_string("/proc/self/cgroup").unwrap_or_default();
    let unit = groups.trim().rsplit('/').next().unwrap_or_default();
    let is_ours = unit.starts_with("swarm-accounts@") && unit.ends_with(".service");
    if is_ours
        && unit
            .chars()
            .all(|one| one.is_ascii_alphanumeric() || "-@._".contains(one))
    {
        Ok(unit.into())
    } else {
        Err("Only systemd can start sandboxes, with swarm-accounts.socket.".into())
    }
}

fn own_program() -> Result<String, String> {
    let program = current_exe().ok();
    let program = program.as_deref().and_then(Path::to_str);
    // Linux adds a word to the name of a program whose file is gone.
    program.filter(|program| is_plain(program)).map(Into::into).ok_or_else(|| {
        "The program for accounts was just replaced, or its path has unusual characters. Try again."
            .into()
    })
}

/// Turns this process into one that only waits, and has nothing else: no environment, no open records
/// or locks. Only returns if that didn't work.
pub fn become_waiting(id: &Id, group: File) -> String {
    let error = Command::new("/proc/self/exe")
        .args([WAIT, &id.to_string()])
        .env_clear()
        .current_dir("/")
        // Standard input stays the connection.
        .stdout(group)
        .exec();
    format!("Can't wait for the end of the sandbox: {error}.")
}

/// Returns once the worker has left, or the sandbox has ended. Reads nothing from either of them: Linux
/// says when the other end of a connection is closed, and whether a group still has programs.
pub fn wait(worker: BorrowedFd<'_>, group: BorrowedFd<'_>) -> Result<(), String> {
    let flags = OFlag::O_RDONLY | OFlag::O_CLOEXEC;
    let events = match openat(group, "cgroup.events", flags, Mode::empty()) {
        Ok(events) => File::from(events),
        Err(Errno::ENOENT | Errno::ENODEV) => return Ok(()),
        Err(error) => return Err(format!("Can't watch the sandbox: {error}.")),
    };
    let mut pauses = 0;
    loop {
        let mut text = [0; 200];
        // Once systemd has removed the group, this fails.
        let Ok(length) = events.read_at(&mut text, 0) else {
            return Ok(());
        };
        let runs = text[..length].starts_with(b"populated 1");
        pauses = if runs { 0 } else { pauses + 1 };
        if pauses > MOST_PAUSES {
            return Ok(());
        }
        let longest: PollTimeout = if runs { LONGEST_LOOK } else { PAUSE }.into();
        let mut watched = [
            // Without anything to wait for, Linux still says when the other end is closed.
            PollFd::new(worker, PollFlags::empty()),
            PollFd::new(events.as_fd(), PollFlags::POLLPRI),
        ];
        match poll(&mut watched, longest) {
            Ok(_) | Err(Errno::EINTR) => {}
            Err(error) => return Err(format!("Can't wait for the worker: {error}.")),
        }
        if watched[0].any().unwrap_or(true) {
            return Ok(());
        }
    }
}

/// Whether this sandbox was started again since. Then its new unit is none of our business.
pub fn is_another(record: &Record, group: &File) -> bool {
    let inode = |about: std::io::Result<fs::Metadata>| about.ok().map(|about| about.ino());
    let now = inode(fs::metadata(group_of(record.number)));
    now.is_some() && now != inode(group.metadata())
}

/// Has systemd end the unit, and waits for that. It doesn't start the helper after this, even if it
/// was just about to.
pub fn stop(number: u32) -> Result<(), String> {
    // Without systemd, there can't be a unit. It says itself to check this.
    if !Path::new("/run/systemd/system").exists() {
        return Ok(());
    }
    let done = output(SYSTEMCTL, &["stop", &name_of(number)])?;
    match done.status.code() {
        // The second one says that there is no such unit.
        Some(0 | 5) => Ok(()),
        _ => Err(explain(SYSTEMCTL, &done)),
    }
}
