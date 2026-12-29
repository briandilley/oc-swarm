//! What only virtual machines have to keep to. How they behave like every other sandbox
//! is in `backends.rs`.

mod support;

use std::{
    fs::{self, File},
    io::Read,
    os::unix::fs::{FileExt, MetadataExt},
    path::Path,
    process::Command,
    sync::Arc,
    time::{Duration, Instant},
};

use support::{Helper, IMAGE, PROXY, TestDocker, TestQemu, What, layers, prepare, spec};
use swarm_protocol::archive;
use swarm_worker::{
    backend::{Backend, Condition, Failure, Spec},
    outside::Outside,
    qemu::{Qemu, image},
};
use tempfile::NamedTempFile;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    time::sleep,
};

const MB: u64 = 1 << 20;

/// The process of a sandbox's virtual machine, found by its files.
fn process_of(sandbox: &Spec) -> Option<String> {
    let all = fs::read_dir("/proc").unwrap().flatten();
    let mut paths = all.map(|entry| entry.path());
    let found = paths.find(|path| {
        let opened = fs::read_dir(path.join("fd")).into_iter().flatten();
        let mut opened = opened
            .flatten()
            .filter_map(|fd| fs::read_link(fd.path()).ok());
        let is_qemu = fs::read_link(path.join("exe"))
            .is_ok_and(|program| program.to_string_lossy().contains("qemu-system"));
        is_qemu && opened.any(|file| file.to_string_lossy().contains(&sandbox.id))
    });
    Some(found?.to_str()?.to_owned())
}

#[tokio::test]
#[ignore = "needs QEMU and KVM. ./check runs it where it can"]
async fn virtual_machines_are_isolated() {
    let qemu = TestQemu::new();
    let sandbox = spec(image::NAME);
    qemu.backend.create(&sandbox).await.unwrap();
    let inside = async |script: &str| qemu.inside(&sandbox.id, script).await;

    assert_eq!(inside("id -u; id -g; id -G").await, "1000\n1000\n1000");
    let status = inside("grep -E 'CapEff|NoNewPrivs' /proc/self/status").await;
    let values: Vec<_> = status.split_whitespace().collect();
    assert_eq!(values, ["CapEff:", "0000000000000000", "NoNewPrivs:", "1"]);
    // No network card, only a device that leads to our helper. Nothing of the host's.
    let cards = "ls /sys/class/net; ls -d /sys/class/net/*/device 2>/dev/null";
    assert_eq!(inside(cards).await, "lo\nnet0");
    assert_eq!(inside("cat /sys/class/net/net0/tun_flags").await, "0x1001");
    // Some kinds of computers always have an empty PCI bus, with only its bridge.
    let others = "cat /sys/bus/pci/devices/*/class 2>/dev/null | grep -v 0x060000";
    assert_eq!(inside(others).await, "");
    let disks = "ls /sys/block | grep -v '^loop\\|^ram'";
    assert_eq!(inside(disks).await, "vda");
    let forbidden = "head -c 1 /dev/vda; head -c 1 /dev/vport*; echo x > /.swarm/helper";
    let output = inside(forbidden).await;
    assert_eq!(output.lines().count(), 3, "{output}");
    assert!(!output.contains("x\n"), "{output}");
    let empty = "ls -A /workspace /home/agent";
    assert_eq!(inside(empty).await, "/home/agent:\n\n/workspace:");
    let settings = inside("echo \"$HTTPS_PROXY and $HOME\"").await;
    assert_eq!(settings, "http://127.0.0.1:3128 and /home/agent");
    // Its clock is the host's.
    let time = inside("date +%s").await.parse::<u64>().unwrap();
    let now = std::time::UNIX_EPOCH.elapsed().unwrap().as_secs();
    assert!(now.abs_diff(time) < 5, "{time} instead of {now}");

    // The first process cleans up after others, and can't be killed from inside.
    inside("(sleep 0.1 &) ; kill -9 1").await;
    sleep(Duration::from_millis(500)).await;
    assert_eq!(inside("grep -l 'State:.Z' /proc/[0-9]*/status").await, "");

    // What controls it on the host has no more rights than it needs.
    let process = process_of(&sandbox).unwrap();
    let status = fs::read_to_string(format!("{process}/status")).unwrap();
    for line in ["CapEff:\t0000000000000000", "NoNewPrivs:\t1", "Seccomp:\t2"] {
        assert!(status.contains(line), "{line}: {status}");
    }
    let has_own = |kind: &str| {
        let of = |process: &str| fs::read_link(format!("{process}/ns/{kind}")).unwrap();
        of(&process) != of("/proc/self")
    };
    let possible = layers().no_namespaces.is_none();
    for kind in ["net", "pid", "mnt", "ipc"] {
        assert_eq!(has_own(kind), possible, "{kind}");
    }
    let environment = fs::read(format!("{process}/environ")).unwrap();
    assert_eq!(environment, b"MALLOC_ARENA_MAX=2\0");
    let files = qemu.folder.join("sandboxes");
    let mode = std::os::unix::fs::PermissionsExt::mode(&fs::metadata(files).unwrap().permissions());
    assert_eq!(mode & 0o777, 0o700);

    // Files outlive a stop, and programs don't.
    inside("echo kept > /workspace/file; sleep 1000 >/dev/null 2>&1 &").await;
    qemu.backend.stop(&sandbox.id).await.unwrap();
    assert_eq!(process_of(&sandbox), None);
    qemu.backend.start(&sandbox.id, PROXY).await.unwrap();
    assert_eq!(inside("cat /workspace/file").await, "kept");
    assert_eq!(inside("pgrep sleep").await, "");
}

/// The worker deletes what never ran, so this has to be right even if it ends at any moment.
#[tokio::test]
#[ignore = "needs QEMU and KVM. ./check runs it where it can"]
async fn a_sandbox_counts_as_used_before_it_first_runs() {
    let qemu = TestQemu::new();
    let sandbox = spec(image::NAME);
    let sandboxes = qemu.folder.join("sandboxes").join(&qemu.host);
    let folder = sandboxes.join(&sandbox.id);
    let runs = async {
        while !folder.join("unsaved").exists() {
            sleep(Duration::from_millis(1)).await;
        }
        assert!(folder.join("ready").exists());
    };
    tokio::select! {
        created = qemu.backend.create(&sandbox) => panic!("too fast: {created:?}"),
        () = runs => {}
    }
    // It was canceled, so nobody could use it.
    let found = qemu.backend.list().await.unwrap().remove(0);
    assert_eq!(found.condition, Condition::Incomplete);
}

/// A sandbox on a slow disk, with this much left to save.
async fn unsaved(qemu: &mut TestQemu) -> Spec {
    qemu.backend.for_tests.disk_speed = Some(5 * MB);
    let mut sandbox = spec(image::NAME);
    // Linux only keeps a part of its memory full of files that aren't saved.
    sandbox.memory_mb = 1024;
    sandbox.cpu_millis = 1000;
    qemu.backend.create(&sandbox).await.unwrap();
    let write = "head -c 100000000 /dev/urandom > large; sha256sum large > sum; echo written";
    assert_eq!(qemu.inside(&sandbox.id, write).await, "written");
    sandbox
}

#[tokio::test]
#[ignore = "needs QEMU and KVM. ./check runs it where it can"]
async fn a_slow_disk_loses_nothing() {
    let mut qemu = TestQemu::new();
    let sandbox = unsaved(&mut qemu).await;
    let id = &sandbox.id;
    let started = Instant::now();
    qemu.backend.stop(id).await.unwrap();
    // Otherwise there was nothing to wait for.
    let took = started.elapsed();
    assert!(took > Duration::from_secs(8), "{took:?}");

    let found = async || qemu.backend.list().await.unwrap().remove(0);
    assert_eq!(found().await.condition, Condition::Stopped);
    assert_eq!(found().await.problem, None);
    qemu.backend.start(id, PROXY).await.unwrap();
    assert_eq!(qemu.inside(id, "sha256sum -c sum").await, "large: OK");

    // Nobody waits for files that are about to be deleted.
    let write = "head -c 100000000 /dev/urandom > other; echo written";
    assert_eq!(qemu.inside(id, write).await, "written");
    let started = Instant::now();
    qemu.backend.delete(id).await.unwrap();
    assert!(started.elapsed() < Duration::from_secs(3));
}

#[tokio::test]
#[ignore = "needs QEMU and KVM. ./check runs it where it can"]
async fn deleting_ends_a_virtual_machine_that_still_saves() {
    let mut qemu = TestQemu::new();
    let id = unsaved(&mut qemu).await.id;
    let stop = tokio::time::timeout(Duration::from_secs(1), qemu.backend.stop(&id));
    assert!(stop.await.is_err());
    // The worker may have been started again since.
    let again = TestQemu::for_host(&qemu.host);
    let found = again.backend.list().await.unwrap().remove(0);
    assert_eq!(found.condition, Condition::Stopping);
    let started = Instant::now();
    again.backend.delete(&id).await.unwrap();
    let took = started.elapsed();
    assert!(took < Duration::from_secs(3), "{took:?}");
    assert_eq!(again.backend.list().await.unwrap(), []);
}

#[tokio::test]
#[ignore = "needs QEMU and KVM. ./check runs it where it can"]
async fn a_virtual_machine_that_hangs_ends_and_says_so() {
    let mut qemu = TestQemu::new();
    let sandbox = unsaved(&mut qemu).await;
    let id = &sandbox.id;
    let process = process_of(&sandbox).unwrap();
    let process = process.rsplit('/').next().unwrap();
    let found = async || qemu.backend.list().await.unwrap().remove(0);
    let hang = async {
        while found().await.condition != Condition::Stopping {
            sleep(Duration::from_millis(10)).await;
        }
        // It is let go on once when it is asked to end.
        sleep(Duration::from_millis(500)).await;
        let sent = Command::new("kill").args(["-STOP", process]).status();
        assert!(sent.unwrap().success());
    };
    let started = Instant::now();
    let (stopped, ()) = tokio::join!(qemu.backend.stop(id), hang);
    stopped.unwrap();
    assert!(started.elapsed() < Duration::from_secs(20));
    assert_eq!(process_of(&sandbox), None);
    let problem = found().await.problem.unwrap();
    assert!(problem.contains("may be missing"), "{problem}");

    // Whoever comes back to it while it runs hears that too.
    qemu.backend.start(id, PROXY).await.unwrap();
    assert_eq!(qemu.inside(id, "echo works").await, "works");
    assert_eq!(found().await.problem, Some(problem));
    qemu.backend.stop(id).await.unwrap();
    assert_eq!(found().await.problem, None);
    qemu.backend.start(id, PROXY).await.unwrap();
    assert_eq!(found().await.problem, None);
}

/// The process beside QEMU.
fn watcher_of(sandbox: &Spec) -> Option<String> {
    let mut all = fs::read_dir("/proc").unwrap().flatten();
    let process = all.find(|process| {
        let command = fs::read(process.path().join("cmdline")).unwrap_or_default();
        let command = String::from_utf8_lossy(&command);
        command.contains("\0run-vm\0") && command.contains(&sandbox.id)
    });
    Some(process?.path().to_string_lossy().into_owned())
}

#[tokio::test]
#[ignore = "needs QEMU and KVM. ./check runs it where it can"]
async fn what_was_saved_survives_a_crash() {
    let qemu = TestQemu::new();
    let sandbox = spec(image::NAME);
    let id = &sandbox.id;
    qemu.backend.create(&sandbox).await.unwrap();
    for (round, find) in [process_of, watcher_of].into_iter().enumerate() {
        let write = format!(
            "echo {round} > saved; sync saved .
             nohup sh -c 'while true; do head -c 5000000 /dev/urandom > new; mv new file; done' \
                 >/dev/null 2>&1 &
             sleep 1; echo writes"
        );
        assert_eq!(qemu.inside(id, &write).await, "writes");
        assert!(process_of(&sandbox).is_some() && watcher_of(&sandbox).is_some());
        let disk = qemu.folder.join("sandboxes").join(&qemu.host).join(id);
        let disk = disk.join("changes");
        let changed = || fs::metadata(&disk).unwrap().modified().unwrap();
        let (before, started) = (changed(), Instant::now());
        while changed() == before {
            assert!(
                started.elapsed() < Duration::from_secs(10),
                "it doesn't write"
            );
            sleep(Duration::from_millis(1)).await;
        }
        let process = find(&sandbox).unwrap();
        let process = process.rsplit('/').next().unwrap();
        let killed = Command::new("kill").args(["-9", process]).status();
        assert!(killed.unwrap().success());

        // Neither goes on without the other.
        let found = async || qemu.backend.list().await.unwrap().remove(0);
        let ended = Instant::now();
        while process_of(&sandbox).is_some()
            || watcher_of(&sandbox).is_some()
            || found().await.condition != Condition::Stopped
        {
            assert!(ended.elapsed() < Duration::from_secs(3));
            sleep(Duration::from_millis(20)).await;
        }
        assert!(found().await.problem.is_some());
        qemu.backend.start(id, PROXY).await.unwrap();
        assert_eq!(qemu.inside(id, "cat saved").await, round.to_string());
        assert_eq!(qemu.inside(id, "echo ok > new; cat new").await, "ok");
        assert!(found().await.problem.is_some());
    }
}

#[tokio::test]
#[ignore = "needs QEMU and KVM. ./check runs it where it can"]
async fn virtual_machines_stay_within_limits() {
    let qemu = TestQemu::new();
    let sandbox = spec(image::NAME);
    let id = &sandbox.id;
    qemu.backend.create(&sandbox).await.unwrap();
    let inside = async |script: &str| qemu.inside(id, script).await;
    let activity = async || qemu.backend.activity().await.unwrap()[id].unwrap();

    // It wants more than a processor and may have half.
    inside("yes > /dev/null 2>&1 & yes > /dev/null 2>&1 &").await;
    sleep(Duration::from_secs(1)).await;
    let (before, started) = (activity().await.cpu_time, Instant::now());
    sleep(Duration::from_secs(4)).await;
    let used = (activity().await.cpu_time - before).as_secs_f64();
    let share = used / started.elapsed().as_secs_f64();
    assert!((0.4..0.6).contains(&share), "{share}");
    inside("killall yes").await;

    // Something that wants all memory ends, and the virtual machine goes on.
    let hog = "head -c 1000000000 /dev/zero | tail > /dev/null; echo survived";
    let helper = Helper::connect(&qemu.backend, id).await;
    let (survived, ..) = helper.use_up_memory(hog).await;
    assert!(survived.contains("survived"), "{survived}");
    let process = process_of(&sandbox).unwrap();
    let status = fs::read_to_string(format!("{process}/status")).unwrap();
    let most = status.lines().find_map(|line| line.strip_prefix("VmHWM:"));
    let most = most.unwrap().split_whitespace().next().unwrap();
    assert!(most.parse::<u64>().unwrap() < 256 << 10, "{most} KB");
    assert!(inside("grep MemTotal /proc/meminfo").await.len() > 10);

    let mut other = spec(image::NAME);
    other.cpu_millis = 10_000_000;
    let Err(Failure::Explained(problem)) = qemu.backend.create(&other).await else {
        panic!("too many processors");
    };
    assert!(problem.contains("fewer processors"), "{problem}");
}

#[tokio::test]
#[ignore = "needs QEMU and KVM. ./check runs it where it can"]
async fn virtual_machines_cannot_fill_the_hosts_disk() {
    let qemu = TestQemu::new();
    let state = qemu.folder.parent().unwrap().to_str().unwrap().to_owned();
    prepare(&["--state-dir", &state, "--name", "small", "--disk-gb", "1"]);
    assert_eq!(
        qemu.backend.readiness().await.images,
        [image::NAME, "small"]
    );

    let sandbox = spec("small");
    let id = &sandbox.id;
    qemu.backend.create(&sandbox).await.unwrap();
    // An image can go while sandboxes still use it.
    fs::remove_dir_all(qemu.folder.join("images/small")).unwrap();
    let used = async |qemu: &TestQemu| qemu.backend.disk_use().await.unwrap()[id];
    let start = used(&qemu).await;
    assert!(start < 20 * MB, "{start}");
    let fill = "cat /dev/zero > /workspace/large; ls -l /workspace | wc -l";
    let output = qemu.inside(id, fill).await;
    assert!(output.contains("No space left"), "{output}");
    qemu.inside(id, "sync").await;
    let full = used(&qemu).await;
    assert!((800 * MB..1100 * MB).contains(&full), "{full}");
    // What is deleted there is free again here.
    qemu.inside(id, "rm /workspace/large; echo kept > /workspace/file; sync")
        .await;
    let mut now = full;
    for _ in 0..100 {
        now = used(&qemu).await;
        if now < 100 * MB {
            break;
        }
        sleep(Duration::from_millis(100)).await;
    }
    assert!(now < 100 * MB, "{now}");
}

#[tokio::test]
#[ignore = "needs QEMU and KVM. ./check runs it where it can"]
async fn the_user_in_older_virtual_machines_gets_a_name() {
    let folder = tempfile::tempdir().unwrap();
    // An image with a link, where the user may change everything in `/etc`.
    let docker = TestDocker::new();
    let container = spec(IMAGE);
    docker.backend.create(&container).await.unwrap();
    docker.backend.stop(&container.id).await.unwrap();
    let users = "root:x:0:0::/root:/bin/sh\n";
    docker.put(
        &container.id,
        &[
            ("etc", 0o755, What::FolderOfTheUser),
            ("store/users", 0o444, What::File(users.into())),
            ("etc/passwd", 0o777, What::Link("/store/users")),
            ("secret/passwd", 0o600, What::File("secret".into())),
        ],
    );
    let files = folder.path().join("files.tar");
    let export = Command::new("docker")
        .args(["export", "-o", files.to_str().unwrap()])
        .arg(format!("swarm-{}", container.id))
        .status();
    assert!(export.unwrap().success());
    let state = folder.path().to_str().unwrap();
    let files = files.to_str().unwrap();
    let image = ["--name", "old", "--disk-gb", "1", "--files", files];
    prepare(&[&["--state-dir", state], &image[..]].concat());

    let qemu = TestQemu::with("test", folder.path().join("qemu"));
    let sandbox = spec("old");
    let id = &sandbox.id;
    qemu.backend.create(&sandbox).await.unwrap();
    let inside = async |script: &str| qemu.inside(id, script).await;
    let restart = async || {
        qemu.backend.stop(id).await.unwrap();
        qemu.backend.start(id, PROXY).await.unwrap();
    };
    let ours = "agent:x:1000:1000::/home/agent:/bin/sh";
    let look = "whoami; cat /etc/passwd; stat -c '%F %a %u' /etc/passwd";
    let named = format!("agent\n{users}{ours}\nregular file 444 0");
    assert_eq!(inside(look).await, named);
    assert_eq!(inside("cat /store/users").await, users.trim());

    // As it was before the update. Its owner and rights stay.
    let old = "cd /etc; rm passwd group; echo root:x:0:0::/root:/bin/sh > passwd; chmod 640 passwd";
    inside(old).await;
    assert!(inside("whoami").await.contains("unknown uid"));
    restart().await;
    let named = format!("agent\n{users}{ours}\nregular file 640 1000");
    assert_eq!(inside(look).await, named);
    assert_eq!(inside("id -gn; ls -A /etc | grep swarm").await, "agent");

    // Nothing that they put there leads anywhere.
    inside("cd /etc; ln -sf /secret/passwd passwd; ln -s /secret/passwd passwd.swarm").await;
    restart().await;
    assert!(inside("whoami").await.contains("unknown uid"));
    let kept = "readlink /etc/passwd; cat /etc/passwd 2>/dev/null || echo private";
    assert_eq!(inside(kept).await, "/secret/passwd\nprivate");
    inside("cd /etc; rm passwd; echo root:x:0:0::/root:/bin/sh > passwd").await;
    restart().await;
    assert_eq!(inside("whoami; ls /etc | grep swarm").await, "agent");

    // A full disk still starts, so that its owner can make room.
    let fill = "cd /etc; echo root:x:0:0::/root:/bin/sh > passwd; cat /dev/zero > /workspace/large
        for n in 1 2 3; do dd if=/dev/zero of=/workspace/large$n bs=4096; sync; done
        echo more > /workspace/more";
    let filled = inside(fill).await;
    assert!(filled.ends_with("No space left on device"), "{filled}");
    restart().await;
    let full = inside("cat /etc/passwd; ls /etc | grep swarm; whoami; rm /workspace/*").await;
    assert_eq!(full, format!("{users}whoami: unknown uid 1000"));
    restart().await;
    assert_eq!(inside("whoami").await, "agent");
}

/// Makes an image from 40 MB of files on a disk that saves this much in a second. Doing
/// nothing for six seconds is too long.
async fn prepare_slowly(speed: u64) -> std::process::Output {
    let folder = tempfile::tempdir().unwrap();
    let large = folder.path().join("large");
    let mut random = File::open("/dev/urandom").unwrap().take(40 * MB);
    std::io::copy(&mut random, &mut File::create(large).unwrap()).unwrap();
    let archive = folder.path().join("files.tar");
    let pack = |command: &mut Command| assert!(command.status().unwrap().success());
    pack(
        Command::new("tar")
            .arg("-cf")
            .arg(&archive)
            .args(["-C", "/etc", "hostname"]),
    );
    pack(
        Command::new("tar")
            .arg("-rf")
            .arg(&archive)
            .arg("-C")
            .arg(folder.path())
            .arg("large"),
    );
    let mut prepare = tokio::process::Command::new(env!("CARGO_BIN_EXE_swarm-worker"));
    prepare.arg("--state-dir").arg(folder.path());
    prepare
        .args(["prepare-image", "--name", "large", "--files"])
        .arg(&archive);
    prepare.env("SWARM_TEST_DOWNLOADS", support::downloads());
    prepare.env("SWARM_TEST_DISK_SPEED", speed.to_string());
    prepare.env("SWARM_TEST_START_SECONDS", "6");
    prepare.output().await.unwrap()
}

#[tokio::test]
#[ignore = "needs QEMU and KVM. ./check runs it where it can"]
async fn an_image_gets_the_time_it_needs() {
    let started = Instant::now();
    let (slow, stuck) = tokio::join!(prepare_slowly(3 * MB), prepare_slowly(1));
    assert!(slow.status.success(), "{slow:?}");
    assert!(started.elapsed() > Duration::from_secs(12));
    assert!(!stuck.status.success());
    let problem = String::from_utf8_lossy(&stuck.stderr);
    assert!(problem.contains("doesn't answer"), "{problem}");
}

/// How much space the host seems to have.
struct FreeSpace(NamedTempFile);

impl FreeSpace {
    fn of(qemu: &mut TestQemu) -> Self {
        let space = Self(NamedTempFile::new().unwrap());
        space.set(100_000 * MB);
        qemu.backend.for_tests.free_space = Some(space.0.path().into());
        space
    }

    /// Always of the same length, so that nobody reads half of it.
    fn set(&self, bytes: u64) {
        let bytes = format!("{bytes:020}");
        self.0.as_file().write_all_at(bytes.as_bytes(), 0).unwrap();
    }
}

#[tokio::test]
#[ignore = "needs QEMU and KVM. ./check runs it where it can"]
async fn a_full_disk_only_ends_who_still_fills_it() {
    let mut qemu = TestQemu::new();
    let space = FreeSpace::of(&mut qemu);
    let (idle, busy) = (spec(image::NAME), spec(image::NAME));
    for sandbox in [&idle, &busy] {
        qemu.backend.create(sandbox).await.unwrap();
    }
    let found = async |of: &Spec| {
        let mut all = qemu.backend.list().await.unwrap().into_iter();
        all.find(|found| found.id == of.id).unwrap()
    };
    let write = "head -c 20000000 /dev/urandom > large; sha256sum large > sum; echo written";
    for sandbox in [&idle, &busy] {
        assert_eq!(qemu.inside(&sandbox.id, write).await, "written");
    }
    let processes = [&idle, &busy].map(|sandbox| process_of(sandbox).unwrap());
    let helper = Helper::connect(&qemu.backend, &busy.id).await;
    let _filling = helper.start("cat /dev/urandom > more").await;

    space.set(1900 * MB);
    let started = Instant::now();
    while found(&busy).await.condition != Condition::Stopped {
        assert!(started.elapsed() < Duration::from_secs(30));
        sleep(Duration::from_millis(100)).await;
    }
    // It was turned off in order.
    assert_eq!(found(&busy).await.problem, None);
    let Err(Failure::Explained(problem)) = qemu.backend.start(&busy.id, PROXY).await else {
        panic!("there is no space");
    };
    assert!(problem.contains("almost full"), "{problem}");
    // This one only had a little left to write.
    assert_eq!(found(&idle).await.condition, Condition::Running);
    assert_eq!(process_of(&idle).as_ref(), Some(&processes[0]));
    let check = "sha256sum -c sum";
    assert_eq!(qemu.inside(&idle.id, check).await, "large: OK");

    space.set(100_000 * MB);
    qemu.backend.start(&busy.id, PROXY).await.unwrap();
    assert_eq!(qemu.inside(&busy.id, check).await, "large: OK");
}

#[tokio::test]
#[ignore = "needs QEMU and KVM. ./check runs it where it can"]
async fn saving_waits_for_space() {
    let mut qemu = TestQemu::new();
    let space = FreeSpace::of(&mut qemu);
    let sandbox = unsaved(&mut qemu).await;
    let id = &sandbox.id;
    let used = async || qemu.backend.disk_use().await.unwrap()[id];
    let shortage = async {
        while used().await < 50 * MB {
            sleep(Duration::from_millis(20)).await;
        }
        space.set(400 * MB);
        sleep(Duration::from_secs(1)).await;
        let before = used().await;
        // Longer than a virtual machine may do nothing.
        sleep(Duration::from_secs(12)).await;
        // It would save 60 MB meanwhile. The host's file system needs a few kilobytes of its own once it writes what it has.
        let more = used().await.saturating_sub(before);
        assert!(more < MB, "{more}");
        let found = qemu.backend.list().await.unwrap().remove(0);
        assert_eq!(found.condition, Condition::Stopping);
        space.set(100_000 * MB);
    };
    let (stopped, ()) = tokio::join!(qemu.backend.stop(id), shortage);
    stopped.unwrap();
    qemu.backend.start(id, PROXY).await.unwrap();
    assert_eq!(qemu.inside(id, "sha256sum -c sum").await, "large: OK");
}

/// Takes the place of our helper, and ignores that it should turn the virtual machine off.
const TAKEN_OVER: &str = "#!/busybox sh
b=/busybox
$b mount -t devtmpfs none /dev
for driver in /drivers/*; do $b insmod $driver; done
while ! [ -b /dev/vda ] || ! $b ls /dev | $b grep -q vport; do $b sleep 0.1; done
echo ready > /dev/$($b ls /dev | $b grep vport)
while true; do :; done &
while true; do $b dd if=/dev/zero of=/dev/vda bs=1M; done
";

#[tokio::test]
#[ignore = "needs QEMU and KVM. ./check runs it where it can"]
async fn whoever_takes_over_a_virtual_machine_keeps_to_its_limits_to_the_end() {
    let mut qemu = TestQemu::new();
    let sandbox = spec(image::NAME);
    let id = &sandbox.id;
    qemu.backend.create(&sandbox).await.unwrap();
    qemu.backend.stop(id).await.unwrap();

    // Linux starts what comes last, and the drivers come first.
    let folder = qemu.folder.join("sandboxes").join(&qemu.host).join(id);
    let drivers = folder.join("drivers");
    let mut start = fs::read(&drivers).unwrap();
    start.resize(start.len().next_multiple_of(4), 0);
    let library = format!("lib/ld-musl-{}.so.1", std::env::consts::ARCH);
    archive::add(&mut start, "lib", archive::FOLDER, (0, 0), &[]).unwrap();
    for (from, to) in [("bin/busybox", "busybox"), (&library, &library)] {
        let docker = ["run", "--rm", IMAGE, "cat", &format!("/{from}")];
        let read = Command::new("docker").args(docker).output().unwrap();
        assert!(read.status.success(), "{read:?}");
        archive::add(&mut start, to, archive::PROGRAM, (0, 0), &read.stdout).unwrap();
    }
    archive::finish(&mut start).unwrap();
    // The file itself belongs to the image.
    fs::remove_file(&drivers).unwrap();
    fs::write(&drivers, start).unwrap();
    let programs = tempfile::tempdir().unwrap();
    for (name, contents) in [("swarm-helper", TAKEN_OVER), ("rg", "")] {
        let name = format!("{name}-{}", std::env::consts::ARCH);
        fs::write(programs.path().join(name), contents).unwrap();
    }
    let worker = env!("CARGO_BIN_EXE_swarm-worker").into();
    let programs = vec![programs.path().into()];
    qemu.backend = Qemu::new(
        qemu.folder.clone(),
        &qemu.host,
        worker,
        programs,
        Arc::new(Outside::new(0)),
    );
    let space = FreeSpace::of(&mut qemu);
    qemu.backend.for_tests.disk_speed = Some(50 * MB);
    qemu.backend.for_tests.save_timeout = Some(Duration::from_secs(12));
    qemu.backend.start(id, PROXY).await.unwrap();

    let process = process_of(&sandbox).unwrap();
    let cpu_time = || {
        let stat = fs::read_to_string(format!("{process}/stat")).unwrap();
        let (_, fields) = stat.rsplit_once(')').unwrap();
        let fields = fields.split_whitespace().skip(11).take(2);
        let ticks: f64 = fields.map(|ticks| ticks.parse::<f64>().unwrap()).sum();
        ticks / rustix::param::clock_ticks_per_second() as f64
    };
    let changes = folder.join("changes");
    let size = || fs::metadata(&changes).unwrap().blocks() * 512;
    let attack = async {
        while qemu.backend.list().await.unwrap()[0].condition != Condition::Stopping {
            sleep(Duration::from_millis(10)).await;
        }
        // It may use half a processor.
        let (started, before) = (Instant::now(), (cpu_time(), size()));
        sleep(Duration::from_secs(3)).await;
        let used = (cpu_time() - before.0) / started.elapsed().as_secs_f64();
        assert!((0.3..0.6).contains(&used), "{used}");
        assert!(size() > before.1 + 20 * MB, "it doesn't write");

        // From now on, it takes the last space there is.
        let total = 2100 * MB + size();
        let mut least = u64::MAX;
        while process_of(&sandbox).is_some() {
            least = total - size();
            space.set(least);
            sleep(Duration::from_millis(5)).await;
        }
        // It had already written more than what its memory holds, so it has to wait as soon
        // as others need the space.
        assert!((2000 * MB..2048 * MB).contains(&least), "{least}");
    };
    let started = Instant::now();
    let (stopped, ()) = tokio::join!(qemu.backend.stop(id), attack);
    stopped.unwrap();
    let took = started.elapsed().as_secs();
    assert!((11..20).contains(&took), "{took}");
    let found = qemu.backend.list().await.unwrap().remove(0);
    assert_eq!(found.condition, Condition::Stopped);
    assert!(found.problem.unwrap().contains("may be missing"));
}

#[tokio::test]
async fn what_is_missing_is_explained() {
    let folder = tempfile::tempdir().unwrap();
    let qemu = TestQemu::with("test", folder.path().into());
    let problem = qemu.backend.readiness().await.problem.unwrap();
    // Depends on where this runs.
    let known = ["with Linux", "apt install", "/dev/kvm", "prepare-image"];
    assert!(
        known.iter().any(|known| problem.contains(known)),
        "{problem}"
    );
    let created = qemu.backend.create(&spec("none")).await;
    assert!(matches!(created, Err(Failure::Explained(_))), "{created:?}");
}

#[tokio::test]
async fn changed_downloads_are_refused() {
    // The SHA-256 of "expected".
    const SUM: &str = "cea23dd4b87e8b00d19fb9ccaaef93e97353c7353e2070f3baf05aeb3995dff4";
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}/", listener.local_addr().unwrap());
    let serving = tokio::spawn(async move {
        for contents in ["expected", "replaced"] {
            let (mut socket, _) = listener.accept().await.unwrap();
            let _ = socket.read(&mut [0; 1024]).await.unwrap();
            let head = "HTTP/1.1 200 OK\r\nconnection: close\r\ncontent-length: 8\r\n\r\n";
            let answer = format!("{head}{contents}");
            socket.write_all(answer.as_bytes()).await.unwrap();
        }
    });
    let folder = tempfile::tempdir().unwrap();
    let save = async |to: &Path| {
        let answer = reqwest::get(&address).await.unwrap();
        image::save(answer, SUM, to).await
    };
    let (good, bad) = (folder.path().join("good"), folder.path().join("bad"));
    save(&good).await.unwrap();
    assert_eq!(fs::read(good).unwrap(), b"expected");
    let error = save(&bad).await.unwrap_err().to_string();
    assert!(error.contains("isn't the expected file"), "{error}");
    assert!(!bad.exists());
    serving.await.unwrap();
}
