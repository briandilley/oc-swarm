//! Runs a virtual machine from the inside. Linux starts this program first, from
//! memory. It prepares the disk's system, and then stays as that system's first
//! process. Nothing else runs there except what the worker asks for.

use std::{
    ffi::CStr,
    fs::{self, DirBuilder, File, OpenOptions, Permissions},
    future::pending,
    io::{self, BufRead, BufReader, ErrorKind, Read, Seek, Write},
    os::unix::{
        fs::{MetadataExt, OpenOptionsExt, PermissionsExt, chown, fchown, symlink},
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use flate2::bufread::GzDecoder;
use rustix::{
    fs::{sync, syncfs},
    io::Errno,
    mount::{MountFlags, mount, mount_move, mount_remount},
    process::{Resource, Rlimit, Signal, WaitOptions, chroot, setrlimit, wait},
    system::{RebootCommand, init_module, reboot, sethostname},
    thread::set_no_new_privs,
};
use swarm_protocol::{
    GIT_SETTINGS, NORMAL_NETWORK, ONLY_PROXY, PROGRAM_CONNECTIONS, PROXY_NETWORK, READY,
    VM_CONNECTIONS, archive, names,
    streams::{self, End, Stream},
    v1::Run,
};
use tokio::{
    io::{AsyncWriteExt, copy, join, split},
    net::unix::pipe::pipe,
    signal::unix::{SignalKind, signal},
};

use crate::{lookups::Names, network, processes::Family};

/// Where the disk goes until it becomes the whole system.
const ROOT: &str = "/root";
const HELPER: &str = "/.swarm/helper";
const DRIVERS: &str = "/drivers";
/// The user that everything the worker asks for runs as.
const USER: u32 = 1000;
const MOST_PROCESSES: u64 = 2048;
const DEVICE_TIMEOUT: Duration = Duration::from_secs(10);
const STOP_TIMEOUT: Duration = Duration::from_secs(2);

/// What programs in a virtual machine can connect with, besides the proxy.
#[derive(Clone, Copy, PartialEq)]
pub enum Network {
    None,
    Normal,
    /// Connections go to the worker by name, and it decides as it does for the proxy.
    Proxy,
}

impl Network {
    pub fn from(wanted: &str) -> Self {
        match wanted {
            NORMAL_NETWORK => Self::Normal,
            PROXY_NETWORK => Self::Proxy,
            _ => Self::None,
        }
    }
}

/// Does `work`, tells the worker how it went, and turns the virtual machine off. [`boot`] only
/// comes back if it fails, because it otherwise becomes the helper that stays.
pub fn start(work: fn() -> io::Result<()>) -> ! {
    let said = match work() {
        Ok(()) => format!("{READY}\n"),
        Err(error) => format!("{error}\n"),
    };
    if let Ok(mut port) = open_port() {
        let _ = port.write_all(said.as_bytes());
        // Returns once the worker has seen it and closed its end.
        let _ = port.read(&mut [0]);
    }
    turn_off()
}

/// Continues with the system on the disk.
pub fn boot() -> io::Result<()> {
    mount_basics()?;
    let mut drivers: Vec<_> = fs::read_dir(DRIVERS)?.flatten().collect();
    drivers.sort_by_key(fs::DirEntry::file_name);
    for driver in drivers {
        load(&fs::read(driver.path())?)?;
    }
    mount_disk()?;
    let inside = |path: &str| format!("{ROOT}{path}");
    for (path, mode) in [("/dev", 0o755), ("/proc", 0o755), ("/sys", 0o755)] {
        make_folder(&inside(path), mode)?;
        mount_move(path, inside(path))?;
    }
    make_folder(&inside("/.swarm"), 0o755)?;
    let flags = MountFlags::NOSUID | MountFlags::NODEV;
    mount("tmpfs", inside("/.swarm"), "tmpfs", flags, c"mode=755")?;
    for (from, to) in [("/init", inside(HELPER)), ("/rg", inside("/.swarm/rg"))] {
        fs::copy(from, to)?;
        // What stays here keeps using memory.
        fs::remove_file(from)?;
    }
    fs::remove_dir_all(DRIVERS)?;
    fs::write(inside("/.swarm/gitconfig"), GIT_SETTINGS)?;
    make_folder(&inside("/.swarm/bin"), 0o755)?;
    symlink(HELPER, inside("/.swarm/bin/gh"))?;
    mount_remount(inside("/.swarm"), flags | MountFlags::RDONLY, c"")?;
    let dev = inside("/dev");
    make_folder(&format!("{dev}/pts"), 0o755)?;
    let options = c"mode=620,ptmxmode=666,gid=5";
    mount(
        "devpts",
        format!("{dev}/pts"),
        "devpts",
        MountFlags::NOSUID,
        options,
    )?;
    make_folder(&format!("{dev}/shm"), 0o1777)?;
    mount("tmpfs", format!("{dev}/shm"), "tmpfs", flags, c"mode=1777")?;
    // As shells expect them.
    for (name, target) in [
        ("fd", ""),
        ("stdin", "/0"),
        ("stdout", "/1"),
        ("stderr", "/2"),
    ] {
        symlink(format!("/proc/self/fd{target}"), format!("{dev}/{name}"))?;
    }
    std::env::set_current_dir(ROOT)?;
    mount_move(".", "/")?;
    enter(".")?;
    // A sandbox works without a name too, for example if its disk is full.
    let _ = name_user(false);
    sethostname(b"sandbox")?;
    turn_on_loopback()?;
    // Linux passes on what the worker wants, after `boot` itself.
    let wanted = std::env::args_os().skip(2);
    let mut helper = Command::new(HELPER);
    Err(helper.arg("virtual-machine").args(wanted).exec())
}

/// Puts a system on an empty disk, and collects the drivers that `boot` needs. Runs
/// with Alpine's own files around it, instead of on the host, because what it unpacks
/// may come from anywhere.
pub fn fill() -> io::Result<()> {
    const NEEDED: [&str; 5] = ["virtio_mmio", "virtio_blk", "virtio_balloon", "ext4", "tun"];
    const ALL_DRIVERS: &str = "/all-drivers";
    mount_basics()?;
    let version = fs::read_to_string("/proc/sys/kernel/osrelease")?;
    let early = PathBuf::from(format!("/lib/modules/{}/kernel", version.trim()));
    // The first is part of Linux itself on some processors.
    for driver in [
        "drivers/virtio/virtio_mmio.ko",
        "drivers/block/virtio_blk.ko",
        "fs/squashfs/squashfs.ko",
    ] {
        if let Ok(driver) = fs::read(early.join(driver)) {
            load(&driver)?;
        }
    }
    make_folder(ALL_DRIVERS, 0o755)?;
    mount(
        disk("drivers")?,
        ALL_DRIVERS,
        "squashfs",
        MountFlags::RDONLY,
        None,
    )?;
    let folder = format!("{ALL_DRIVERS}/modules/{}", version.trim());
    let folder = Path::new(&folder);
    let list = fs::read_to_string(folder.join("modules.dep"))?;
    let mut order: Vec<&str> = Vec::new();
    for name in NEEDED {
        let line = list.lines().find(|line| {
            let file = line
                .split(':')
                .next()
                .and_then(|path| path.rsplit('/').next());
            file.and_then(|file| file.split('.').next()) == Some(name)
        });
        // Each comes after what it needs, which the list has the other way round.
        for path in line.unwrap_or_default().split_whitespace().rev() {
            let path = path.trim_end_matches(':');
            if !order.contains(&path) {
                order.push(path);
            }
        }
    }
    let mut collected = Vec::new();
    archive::add(&mut collected, "drivers", archive::FOLDER, (0, 0), &[])?;
    for (index, path) in order.into_iter().enumerate() {
        let mut driver = Vec::new();
        unpacked(File::open(folder.join(path))?)?.read_to_end(&mut driver)?;
        load(&driver)?;
        let name = format!("drivers/{index:02}");
        archive::add(&mut collected, &name, archive::PROGRAM, (0, 0), &driver)?;
    }
    archive::finish(&mut collected)?;
    let mut to = OpenOptions::new().write(true).open(disk("collected")?)?;
    to.write_all(&collected)?;
    to.sync_all()?;

    mount_disk()?;
    let files = unpacked(File::open(disk("files")?)?)?;
    // Links in there may point anywhere, so they have to mean places on this disk.
    enter(ROOT)?;
    let mut files = tar::Archive::new(files);
    files.set_preserve_permissions(true);
    files.set_preserve_ownerships(true);
    files.set_unpack_xattrs(true);
    files.unpack("/")?;
    make_folder("/tmp", 0o1777)?;
    make_folder("/home", 0o755)?;
    for path in ["/workspace", "/home/agent"] {
        make_folder(path, 0o755)?;
        chown(path, Some(USER), Some(USER))?;
    }
    make_folder("/etc", 0o755)?;
    let _ = name_user(true);
    // Empty in an exported container, because its host supplies it.
    if fs::metadata("/etc/hosts").map_or(0, |file| file.len()) == 0 {
        fs::write(
            "/etc/hosts",
            "127.0.0.1\tlocalhost sandbox\n::1\tlocalhost\n",
        )?;
    }
    // Only now, so that nothing was unpacked into it. The connection is in there.
    make_folder("/dev", 0o755)?;
    mount("devtmpfs", "/dev", "devtmpfs", MountFlags::NOSUID, None)?;
    sync();
    mount_remount("/", MountFlags::RDONLY, c"")?;
    Ok(())
}

/// Gives the user that everything runs as a name. `new` means that nothing ever ran on this
/// disk, so that all links there belong to the image. Later, someone in the sandbox may have
/// made them.
fn name_user(new: bool) -> io::Result<()> {
    let look = |path: &str| {
        if new {
            fs::metadata(path)
        } else {
            fs::symlink_metadata(path)
        }
    };
    if !look("/etc")?.is_dir() {
        return Err(ErrorKind::NotADirectory.into());
    }
    for (path, complete) in names::FILES {
        // With the same owner and rights, so that nobody can read or change more than before.
        let (contents, mode, owner, group) = match look(path) {
            Ok(file) if file.is_file() && file.len() <= names::LARGEST as u64 => {
                (fs::read(path)?, file.mode(), file.uid(), file.gid())
            }
            Ok(_) => continue,
            Err(error) if error.kind() == ErrorKind::NotFound => (Vec::new(), 0o644, 0, 0),
            Err(error) => return Err(error),
        };
        let Some(contents) = complete(&contents) else {
            continue;
        };
        let part = format!("{path}.swarm");
        // Left from when the virtual machine ended too early.
        let _ = fs::remove_file(&part);
        let write = || {
            let mut options = OpenOptions::new();
            let mut file = options
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&part)?;
            file.write_all(&contents)?;
            fchown(&file, Some(owner), Some(group))?;
            file.set_permissions(Permissions::from_mode(mode & 0o7777))?;
            file.sync_all()?;
            // Replaces a link instead of following it.
            fs::rename(&part, path)
        };
        if let Err(error) = write() {
            let _ = fs::remove_file(&part);
            return Err(error);
        }
    }
    Ok(())
}

/// Runs what the worker asks for, until it leaves. Without the normal network, programs can still
/// connect as if they had it, unless that doesn't work here. They have the proxy as well.
pub async fn virtual_machine(network: Network) -> io::Result<()> {
    // So that nobody inside can become root.
    set_no_new_privs(true)?;
    let most = Some(MOST_PROCESSES);
    let limit = Rlimit {
        current: most,
        maximum: most,
    };
    setrlimit(Resource::Nproc, limit)?;
    let mut child_ended = signal(SignalKind::child())?;
    let (device, problem) = match network {
        Network::None => (None, None),
        Network::Normal => (Some(network::create(false)?), None),
        Network::Proxy => match network::create(true) {
            Ok(device) => (Some(device), None),
            Err(error) => (None, Some(error)),
        },
    };
    let port = open_port()?;
    // Reads and writes wait on threads of their own, because Linux doesn't reliably say
    // when more has arrived here.
    let mut port = join(
        tokio::fs::File::from_std(port.try_clone()?),
        tokio::fs::File::from_std(port),
    );
    let said = match problem {
        None => format!("{READY}\n"),
        Some(problem) => format!("{ONLY_PROXY}{problem}\n"),
    };
    port.write_all(said.as_bytes()).await?;
    port.flush().await?;
    let end = End::Far(VM_CONNECTIONS, PROGRAM_CONNECTIONS);
    let (opener, serving) = streams::connect(port, end, async |stream| {
        // Fails if whoever asked has left.
        let _ = run(stream).await;
    });
    let network = async {
        match device {
            Some(device) => {
                let names = (network == Network::Proxy).then(Names::new);
                network::run(device, opener, names).await
            }
            None => pending().await,
        }
    };
    tokio::pin!(serving, network);
    loop {
        while let Ok(Some(_)) = wait(WaitOptions::NOHANG) {}
        tokio::select! {
            _ = child_ended.recv() => {}
            () = &mut serving => break,
            ended = &mut network => return ended,
        }
    }
    turn_off()
}

/// Connects a stream to the input and output of a program. The program has to end by
/// itself once its input does.
async fn run(mut stream: Stream) -> io::Result<()> {
    let run: Run = streams::read(&mut stream).await?;
    let (program, arguments) = run.command.split_first().ok_or(ErrorKind::InvalidInput)?;
    let (mut input, stdin) = pipe()?;
    let (stdout, mut output) = pipe()?;
    // Its end is noticed along with that of all other processes.
    Command::new(program)
        .args(arguments)
        .current_dir(&run.folder)
        .env_clear()
        .envs(&run.environment)
        .uid(USER)
        .gid(USER)
        .stdin(Stdio::from(stdin.into_blocking_fd()?))
        .stdout(Stdio::from(stdout.into_blocking_fd()?))
        .stderr(Stdio::null())
        .spawn()?;
    let (mut from, mut to) = split(stream);
    tokio::select! {
        _ = copy(&mut from, &mut input) => {}
        _ = copy(&mut output, &mut to) => {}
    }
    Ok(())
}

/// Ends everything, keeps the files and turns the virtual machine off.
fn turn_off() -> ! {
    let deadline = Instant::now() + STOP_TIMEOUT;
    // Fails once there are no more children, so nothing can be left.
    while let Ok(ended) = wait(WaitOptions::NOHANG)
        && Instant::now() < deadline
    {
        if ended.is_none() {
            Family::own().signal(Signal::KILL);
            thread::sleep(Duration::from_millis(5));
        }
    }
    let saved = File::open("/").and_then(|disk| Ok(syncfs(&disk)?));
    let _ = mount_remount("/", MountFlags::RDONLY, c"");
    if saved.is_ok() {
        // QEMU ends instead of starting it again, which says that everything is saved.
        let _ = reboot(RebootCommand::Restart);
    }
    // The host gives up on this virtual machine soon, and tells its owner.
    loop {
        thread::park();
    }
}

fn mount_basics() -> io::Result<()> {
    let flags = MountFlags::NOSUID | MountFlags::NOEXEC;
    mount("devtmpfs", "/dev", "devtmpfs", flags, c"mode=755")?;
    for (path, kind) in [("/proc", "proc"), ("/sys", "sysfs")] {
        make_folder(path, 0o755)?;
        mount(kind, path, kind, flags | MountFlags::NODEV, None)?;
    }
    Ok(())
}

fn mount_disk() -> io::Result<()> {
    make_folder(ROOT, 0o755)?;
    let flags = MountFlags::NOATIME | MountFlags::NOSUID | MountFlags::NODEV;
    // Gives the space of deleted files back to the host, and doesn't fill unused parts
    // with zeros, which would take space there.
    mount(
        disk("system")?,
        ROOT,
        "ext4",
        flags,
        c"discard,noinit_itable",
    )?;
    Ok(())
}

/// Finds a disk by the name that the worker gave it. It may take a moment to appear.
fn disk(name: &str) -> io::Result<PathBuf> {
    wait_for(name, || {
        let mut disks = fs::read_dir("/sys/block").ok()?.flatten();
        let is = |disk: &fs::DirEntry| {
            fs::read_to_string(disk.path().join("serial")).is_ok_and(|serial| serial.trim() == name)
        };
        let path = Path::new("/dev").join(disks.find(is)?.file_name());
        path.exists().then_some(path)
    })
}

/// The connection to the worker.
fn open_port() -> io::Result<File> {
    let path = wait_for("connection", || {
        let mut devices = fs::read_dir("/dev").ok()?.flatten();
        let is = |device: &fs::DirEntry| device.file_name().to_string_lossy().starts_with("vport");
        Some(devices.find(is)?.path())
    })?;
    OpenOptions::new().read(true).write(true).open(path)
}

fn wait_for<T>(name: &str, mut find: impl FnMut() -> Option<T>) -> io::Result<T> {
    let started = Instant::now();
    loop {
        if let Some(found) = find() {
            return Ok(found);
        }
        if started.elapsed() > DEVICE_TIMEOUT {
            return Err(io::Error::other(format!("the {name} device is missing")));
        }
        thread::sleep(Duration::from_millis(5));
    }
}

fn load(driver: &[u8]) -> io::Result<()> {
    match init_module(driver, <&CStr>::default()) {
        Ok(()) | Err(Errno::EXIST) => Ok(()),
        Err(error) => Err(error.into()),
    }
}

/// Reads a file that may be compressed.
fn unpacked(file: File) -> io::Result<Box<dyn Read>> {
    let mut file = BufReader::with_capacity(256 * 1024, file);
    let compressed = file.fill_buf()?.starts_with(&[0x1f, 0x8b]);
    file.rewind()?;
    Ok(if compressed {
        Box::new(GzDecoder::new(file))
    } else {
        Box::new(file)
    })
}

/// Leaves an existing one as it is.
fn make_folder(path: &str, mode: u32) -> io::Result<()> {
    match DirBuilder::new().create(path) {
        // Not while creating it, because that leaves some of these out.
        Ok(()) => fs::set_permissions(path, Permissions::from_mode(mode)),
        Err(error) if error.kind() == ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(error),
    }
}

/// Makes a folder the root of everything.
fn enter(folder: &str) -> io::Result<()> {
    chroot(folder)?;
    std::env::set_current_dir("/")
}

/// Turns on the network that only this virtual machine can see. Linux then also gives it the
/// address 127.0.0.1.
fn turn_on_loopback() -> io::Result<()> {
    const LOOPBACK: u32 = 1;
    network::turn_on(LOOPBACK, None)
}
