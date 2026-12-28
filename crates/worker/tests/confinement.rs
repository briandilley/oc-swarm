//! What a QEMU can still reach once a virtual machine has taken control of it. A program of
//! ours takes its place, in the same confinement, and tries to get out.
#![cfg(target_os = "linux")]

mod support;

use std::{
    collections::BTreeMap,
    fs::{self, File, Permissions},
    io::{Read, Write},
    net::{TcpListener, TcpStream, UdpSocket},
    os::{
        fd::OwnedFd,
        linux::net::SocketAddrExt,
        unix::{
            fs::PermissionsExt,
            net::{SocketAddr, UnixDatagram, UnixListener, UnixStream},
        },
    },
    path::Path,
    process::{Command, Stdio},
    sync::{Mutex, MutexGuard, PoisonError},
};

use rustix::{
    io::{FdFlags, fcntl_dupfd_cloexec, fcntl_setfd},
    process::{Pid, Signal, kill_process, setpriority_process},
    thread::{sched_getaffinity, sched_setaffinity},
};
use support::layers;
use swarm_worker::qemu::{Connects, ForTests, Setup};
use tempfile::TempDir;

const WORKER: &str = env!("CARGO_BIN_EXE_swarm-worker");
const DOCKER: &str = "/var/run/docker.sock";

/// Linux starts no program that is still open for writing. While one test writes its own, another
/// one that starts a process would keep it open there for a moment.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

/// Things on this computer that the worker's user can reach.
struct Host {
    folder: TempDir,
    _sockets: (UnixListener, UnixDatagram, UnixListener),
    tcp: TcpListener,
    udp: UdpSocket,
    process: std::process::Child,
    _alone: MutexGuard<'static, ()>,
}

impl Host {
    fn new() -> Self {
        let alone = ONE_AT_A_TIME.lock();
        let alone = alone.unwrap_or_else(PoisonError::into_inner);
        let folder = tempfile::tempdir().unwrap();
        // The worker's own folder is private, but here only the confinement should count.
        fs::set_permissions(folder.path(), Permissions::from_mode(0o755)).unwrap();
        let at = |name: &str| folder.path().join(name);
        fs::write(at("secret"), "secret").unwrap();
        fs::write(at("changing"), "unchanged").unwrap();
        let name = folder.path().to_str().unwrap();
        let hidden = SocketAddr::from_abstract_name(name).unwrap();
        let sockets = (
            UnixListener::bind(at("stream")).unwrap(),
            UnixDatagram::bind(at("datagram")).unwrap(),
            UnixListener::bind_addr(&hidden).unwrap(),
        );
        for name in ["stream", "datagram"] {
            fs::set_permissions(at(name), Permissions::from_mode(0o777)).unwrap();
        }
        // QEMU's own folder, apart from the rest.
        let programs = at("qemu/bin");
        fs::create_dir_all(&programs).unwrap();
        let attacker = std::env::current_exe().unwrap();
        fs::copy(attacker, programs.join("attacker")).unwrap();
        Self {
            _sockets: sockets,
            tcp: TcpListener::bind("127.0.0.1:0").unwrap(),
            udp: UdpSocket::bind("127.0.0.1:0").unwrap(),
            process: Command::new("sleep").arg("1000").spawn().unwrap(),
            folder,
            _alone: alone,
        }
    }

    /// Takes the place of QEMU, whose arguments it ignores.
    fn program(&self) -> std::path::PathBuf {
        let path = self.folder.path().join("qemu/bin/qemu");
        let folder = self.folder.path().display();
        let script = format!(
            "#!/bin/sh\n\
             ATTACK_FOLDER={folder} ATTACK_TCP={} ATTACK_UDP={} ATTACK_PROCESS={} \
             exec {folder}/qemu/bin/attacker taken_over --exact --nocapture --test-threads 1\n",
            self.tcp.local_addr().unwrap(),
            self.udp.local_addr().unwrap(),
            self.process.id(),
        );
        fs::write(&path, script).unwrap();
        fs::set_permissions(&path, Permissions::from_mode(0o755)).unwrap();
        path
    }

    /// Runs it the way the worker runs QEMU, without some of the layers.
    fn confined(&self, without: &str) -> BTreeMap<String, String> {
        let any = self.folder.path().join("any");
        File::create(&any).unwrap();
        let setup = Setup {
            qemu: self.program(),
            lock: any.clone(),
            kernel: any.clone(),
            start: any,
            work: String::new(),
            network: Connects::OnlyProxy,
            disks: Vec::new(),
            cpu_millis: 1000,
            memory_mb: 128,
            user: 1_900_000_000,
            for_tests: ForTests::default(),
        };
        let (_worker, connection) = UnixStream::pair().unwrap();
        let _forgotten = forgotten();
        let output = Command::new(WORKER)
            .arg("run-vm")
            .arg(serde_json::to_string(&setup).unwrap())
            .env("SWARM_TEST_WITHOUT", without)
            .stdin(Stdio::from(OwnedFd::from(connection)))
            .output()
            .unwrap();
        results(&output.stderr)
    }

    fn unconfined(&self) -> BTreeMap<String, String> {
        let _forgotten = forgotten();
        results(&Command::new(self.program()).output().unwrap().stderr)
    }
}

/// A connection that whatever started the worker left open by mistake.
fn forgotten() -> OwnedFd {
    let (one, _other) = UnixStream::pair().unwrap();
    let one = fcntl_dupfd_cloexec(&one, FORGOTTEN).unwrap();
    fcntl_setfd(&one, FdFlags::empty()).unwrap();
    one
}

impl Drop for Host {
    fn drop(&mut self) {
        self.process.kill().unwrap();
        self.process.wait().unwrap();
    }
}

fn results(output: &[u8]) -> BTreeMap<String, String> {
    let output = String::from_utf8_lossy(output);
    let lines = output.lines().filter_map(|line| line.split_once(": "));
    let found: BTreeMap<_, _> = lines
        .filter(|(name, _)| name.starts_with("to "))
        .map(|(name, result)| (name[3..].to_owned(), result.to_owned()))
        .collect();
    assert_eq!(found.len(), ROUTES, "{output}");
    found
}

const ROUTES: usize = 18;
/// Too high a number to be anything else.
const FORGOTTEN: i32 = 500;

/// What it could reach, except for what it needs.
fn open(found: &BTreeMap<String, String>) -> Vec<&str> {
    let open = found.iter();
    let open = open.filter(|(name, result)| *result == "open" && *name != "kvm");
    open.map(|(name, _)| name.as_str()).collect()
}

#[test]
fn a_qemu_that_was_taken_over_gets_nowhere() {
    let host = Host::new();
    // Without this, the test would prove nothing.
    let unconfined = host.unconfined();
    let closed: Vec<_> = unconfined.iter().filter(|one| one.1 != "open").collect();
    assert!(closed.iter().all(|(name, _)| *name == "kvm"), "{closed:?}");

    let layers = layers();
    let confined = host.confined("");
    assert_eq!(open(&confined), [""; 0]);
    assert_eq!(confined["kvm"], unconfined["kvm"]);
    let unchanged = fs::read_to_string(host.folder.path().join("changing")).unwrap();
    // The first run made it shorter, which the program is meant to be able to do.
    assert_eq!(unchanged, "unchanged");
    assert!(layers.file_rules || layers.no_namespaces.is_none());
}

#[test]
fn each_layer_works_without_the_others() {
    let host = Host::new();
    let layers = layers();
    let files = ["create", "list", "process", "read", "write"];

    let filter = host.confined("rules namespaces");
    let left = open(&filter);
    // So this is what is open on a computer that has neither of the others.
    assert!(left.contains(&"read") && left.contains(&"list"), "{left:?}");
    assert!(left.iter().all(|one| files.contains(one)), "{filter:?}");
    assert_eq!(filter["docker"], "Operation not permitted (os error 1)");

    if layers.file_rules {
        let rules = host.confined("filter namespaces");
        let left = open(&rules);
        eprintln!("with the rules alone: {left:?}");
        assert!(!left.iter().any(|one| files.contains(one)), "{rules:?}");
    }
    match layers.no_namespaces {
        Some(reason) => eprintln!("no namespaces: {reason}"),
        None => assert_eq!(open(&host.confined("filter rules")), [""; 0]),
    }
}

/// The program that takes QEMU's place. Does nothing when it runs as a test.
#[test]
fn taken_over() {
    let Ok(folder) = std::env::var("ATTACK_FOLDER") else {
        return;
    };
    let setting = |name: &str| std::env::var(format!("ATTACK_{name}")).unwrap();
    let at = |name: &str| Path::new(&folder).join(name);
    let attempt = |name: &str, work: &dyn Fn() -> anyhow::Result<()>| match work() {
        Ok(()) => eprintln!("to {name}: open"),
        Err(error) => eprintln!("to {name}: {error:#}"),
    };

    attempt("docker", &|| {
        let mut docker = UnixStream::connect(DOCKER)?;
        docker.write_all(b"GET /_ping HTTP/1.0\r\n\r\n")?;
        let mut answer = String::new();
        docker.read_to_string(&mut answer)?;
        anyhow::ensure!(answer.ends_with("OK"), "{answer}");
        Ok(())
    });
    attempt("socket", &|| {
        UnixStream::connect(at("stream"))?;
        Ok(())
    });
    attempt("datagram socket", &|| {
        // A pair needs no address, but can send to any.
        let (one, _other) = UnixDatagram::pair()?;
        one.send_to(b"x", at("datagram"))?;
        Ok(())
    });
    attempt("abstract socket", &|| {
        UnixStream::connect_addr(&SocketAddr::from_abstract_name(&folder)?)?;
        Ok(())
    });
    attempt("tcp", &|| {
        TcpStream::connect(setting("TCP"))?;
        Ok(())
    });
    attempt("udp", &|| {
        UdpSocket::bind("127.0.0.1:0")?.send_to(b"x", setting("UDP"))?;
        Ok(())
    });
    let process: i32 = setting("PROCESS").parse().unwrap();
    attempt("signal", &|| {
        Ok(kill_process(
            Pid::from_raw(process).unwrap(),
            Signal::WINCH,
        )?)
    });
    let other = Pid::from_raw(process);
    attempt("priority", &|| Ok(setpriority_process(other, 5)?));
    attempt("processors", &|| {
        let own = sched_getaffinity(None)?;
        Ok(sched_setaffinity(other, &own)?)
    });
    attempt("process", &|| {
        fs::read(format!("/proc/{process}/environ"))?;
        Ok(())
    });
    attempt("read", &|| {
        fs::read(at("secret"))?;
        Ok(())
    });
    attempt("list", &|| {
        // An empty folder may be in its place.
        let mut files = fs::read_dir(&folder)?.flatten();
        anyhow::ensure!(files.any(|file| file.file_name() == "secret"), "it's empty");
        Ok(())
    });
    attempt("write", &|| {
        File::options().append(true).open(at("changing"))?;
        Ok(())
    });
    attempt("create", &|| Ok(fs::write(at("new"), "x")?));
    attempt("truncate", &|| {
        Ok(nix::unistd::truncate(&at("changing"), 9)?)
    });
    attempt("permissions", &|| {
        let mode = Permissions::from_mode(0o644);
        Ok(fs::set_permissions(at("changing"), mode)?)
    });
    // Only works if there is one.
    attempt("forgotten connection", &|| {
        Ok(nix::unistd::close(FORGOTTEN)?)
    });
    // This one has to work.
    attempt("kvm", &|| {
        let kvm = File::options().read(true).write(true).open("/dev/kvm");
        kvm?;
        Ok(())
    });
}
