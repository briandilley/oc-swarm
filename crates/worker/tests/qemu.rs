//! What only virtual machines have to keep to. How they behave like every other sandbox
//! is in `backends.rs`.

mod support;

use std::{
    fs,
    path::Path,
    process::Command,
    time::{Duration, Instant},
};

use rustix::fs::statvfs;
use support::{Helper, TestQemu, prepare, spec};
use swarm_worker::{
    backend::{Backend, Condition, Failure, Spec},
    qemu::image,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    time::sleep,
};

const MB: u64 = 1 << 20;

/// The process of a sandbox's machine, found by its files.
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
async fn machines_are_isolated() {
    let qemu = TestQemu::new();
    let sandbox = spec(image::NAME);
    qemu.backend.create(&sandbox).await.unwrap();
    let inside = async |script: &str| qemu.inside(&sandbox.id, script).await;

    assert_eq!(inside("id -u; id -g; id -G").await, "1000\n1000\n1000");
    let status = inside("grep -E 'CapEff|NoNewPrivs' /proc/self/status").await;
    let values: Vec<_> = status.split_whitespace().collect();
    assert_eq!(values, ["CapEff:", "0000000000000000", "NoNewPrivs:", "1"]);
    // No network, and nothing of the host's.
    assert_eq!(inside("ls /sys/class/net").await, "lo");
    assert_eq!(inside("tail -n +2 /proc/net/route").await, "");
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
    assert_eq!(inside("echo $HTTPS_PROXY $HOME").await.lines().count(), 1);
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
    let environment = fs::read(format!("{process}/environ")).unwrap();
    assert_eq!(environment, b"MALLOC_ARENA_MAX=2\0");
    let files = qemu.folder.join("sandboxes");
    let mode = std::os::unix::fs::PermissionsExt::mode(&fs::metadata(files).unwrap().permissions());
    assert_eq!(mode & 0o777, 0o700);

    // Files outlive a stop, and programs don't.
    inside("echo kept > /workspace/file; sleep 1000 >/dev/null 2>&1 &").await;
    qemu.backend.stop(&sandbox.id).await.unwrap();
    assert_eq!(process_of(&sandbox), None);
    qemu.backend.start(&sandbox.id).await.unwrap();
    assert_eq!(inside("cat /workspace/file").await, "kept");
    assert_eq!(inside("pgrep sleep").await, "");
}

/// A stand-in for a QEMU that a machine has taken control of.
#[test]
#[ignore = "needs QEMU and KVM. ./check runs it where it can"]
fn qemu_cannot_reach_the_hosts_files() {
    let folder = tempfile::tempdir().unwrap();
    let secret = folder.path().join("secret");
    fs::write(&secret, "secret").unwrap();
    let secret = secret.display();
    let script = format!(
        "cat {secret}; cat /etc/passwd; ls /home; echo x > {secret}; echo x > /dev/shm/new; \
         echo done"
    );
    let output = Command::new(env!("CARGO_BIN_EXE_swarm-worker"))
        .args(["enter-vm", &std::process::id().to_string()])
        .args(["/bin/sh", "-c", &script])
        .output()
        .unwrap();
    assert_eq!(output.stdout, b"done\n", "{output:?}");
    let refused = String::from_utf8(output.stderr).unwrap();
    assert_eq!(refused.matches("ermission denied").count(), 5, "{refused}");
}

#[tokio::test]
#[ignore = "needs QEMU and KVM. ./check runs it where it can"]
async fn machines_stay_within_limits() {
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

    // Something that wants all memory ends, and the machine goes on.
    let hog = "head -c 1000000000 /dev/zero | tail > /dev/null; echo survived";
    assert!(inside(hog).await.contains("survived"));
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
async fn machines_cannot_fill_the_hosts_disk() {
    let mut qemu = TestQemu::new();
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

    // The host is about to run out of space.
    let free = || {
        let space = statvfs(&qemu.folder).unwrap();
        space.f_bavail * space.f_frsize
    };
    let limit = free() - 300 * MB;
    qemu.backend.stop(id).await.unwrap();
    qemu.backend.keep_free_bytes = limit;
    qemu.backend.start(id).await.unwrap();
    let helper = Helper::connect(&qemu.backend, id).await;
    let _filling = helper.start("cat /dev/urandom > /workspace/large").await;
    let ended = async || {
        let all = qemu.backend.list().await.unwrap();
        all[0].condition == Condition::Stopped
    };
    let started = Instant::now();
    while !ended().await {
        assert!(started.elapsed() < Duration::from_secs(60));
        sleep(Duration::from_millis(100)).await;
    }
    // Others may have made space again.
    qemu.backend.keep_free_bytes = u64::MAX;
    let Err(Failure::Explained(problem)) = qemu.backend.start(id).await else {
        panic!("there is no space");
    };
    assert!(problem.contains("almost full"), "{problem}");
    qemu.backend.keep_free_bytes = 0;
    qemu.backend.start(id).await.unwrap();
    assert_eq!(qemu.inside(id, "cat /workspace/file").await, "kept");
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
