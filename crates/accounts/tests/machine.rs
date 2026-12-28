//! The real program with the real systemd, in a virtual machine: everything about sandboxes that run.
//! `machine.pl` has the tests, and runs in there as root.
#![cfg(target_os = "linux")]

use std::{
    env::consts::ARCH,
    fs::{self, File},
    path::Path,
    process::{Command, Output},
};

const DOCKERFILE: &str = include_str!("machine.Dockerfile");
const TESTS: &str = include_str!("machine.pl");
/// In seconds. Usually it takes less than a minute.
const LONGEST: &str = "150";
const RUN: &str = "timeout 140 perl /tests/machine.pl > /tests/said 2>&1
echo \"ended with $?\" >> /tests/said
dd if=/tests/said of=/dev/vdb conv=notrunc 2>/dev/null
sync
systemctl --no-block poweroff
";

#[test]
#[ignore = "needs /dev/kvm"]
fn sandboxes_run_in_their_accounts() {
    let kvm = File::options().read(true).write(true).open("/dev/kvm");
    assert!(
        kvm.is_ok(),
        "These tests need a virtual machine, but /dev/kvm is missing or not allowed: {kvm:?}"
    );
    let folder = tempfile::tempdir().unwrap();
    let out = folder.path();
    let files = out.join("files/tests");
    fs::create_dir_all(&files).unwrap();
    let ours = Path::new(env!("CARGO_MANIFEST_DIR"));
    for unit in [
        "swarm-accounts.socket",
        "swarm-accounts@.service",
        "swarm-sandboxes.slice",
    ] {
        fs::copy(ours.join("systemd").join(unit), files.join(unit)).unwrap();
    }
    let program = ours.join(format!("../../target/sandbox/swarm-accounts-{ARCH}"));
    fs::copy(program, files.join("swarm-accounts")).unwrap();
    fs::copy(ours.join("README.md"), files.join("README.md")).unwrap();
    fs::write(files.join("machine.pl"), TESTS).unwrap();
    fs::write(files.join("run"), RUN).unwrap();
    make_disk(out);

    let said = run_machine(out);
    println!("{said}");
    let failed: Vec<_> = said
        .lines()
        .filter(|line| line.starts_with("not ok"))
        .collect();
    assert!(failed.is_empty(), "{failed:#?}");
    assert!(
        said.contains("\nall tests ran\nended with 0\n"),
        "it stopped too early"
    );
}

/// Docker makes it, because only root can give files to other users.
fn make_disk(out: &Path) {
    let image = "swarm-test-accounts-machine";
    fs::write(out.join("Dockerfile"), DOCKERFILE).unwrap();
    let from = out.join("Dockerfile");
    run(
        "docker",
        &[
            "build",
            "-q",
            "-t",
            image,
            "-f",
            text(&from),
            text(&out.join("files")),
        ],
    );
    let owner = fs::metadata(out).unwrap();
    let (user, group) = {
        use std::os::unix::fs::MetadataExt;
        (owner.uid(), owner.gid())
    };
    let script = format!(
        "set -e; mkdir /disk; tar -C / --one-file-system --exclude=./disk --exclude=./out -cf - . \
         | tar -C /disk -xpf -
         cd /disk; mkdir -p proc sys dev run tmp; chmod 1777 tmp; cp -r /out/files/tests tests
         cp /boot/vmlinuz-* /out/kernel; cp /boot/initrd.img-* /out/initrd
         truncate -s 1M /out/said; mkfs.ext4 -q -d /disk /out/disk 3G
         chown {user}:{group} /out/kernel /out/initrd /out/said /out/disk"
    );
    let volume = format!("{}:/out", text(out));
    run(
        "docker",
        &[
            "run",
            "--rm",
            "--network=none",
            "-v",
            &volume,
            image,
            "sh",
            "-c",
            &script,
        ],
    );
}

fn run_machine(out: &Path) -> String {
    let console = if ARCH == "aarch64" {
        "ttyAMA0"
    } else {
        "ttyS0"
    };
    let kind: &[&str] = if ARCH == "aarch64" {
        &["-machine", "virt"]
    } else {
        &[]
    };
    let file = |name: &str| text(&out.join(name)).to_owned();
    let disk = |name| format!("file={},format=raw,if=virtio", file(name));
    let start = format!("root=/dev/vda rw quiet console={console}");
    let serial = format!("file:{}", file("console"));
    let (kernel, initrd, first, second) =
        (file("kernel"), file("initrd"), disk("disk"), disk("said"));
    let qemu = format!("qemu-system-{ARCH}");
    let options = [
        "--kill-after=5",
        LONGEST,
        &qemu,
        "-enable-kvm",
        "-cpu",
        "host",
        "-m",
        "2048",
        "-smp",
        "2",
        "-nodefaults",
        "-no-reboot",
        "-display",
        "none",
        "-net",
        "none",
        "-serial",
        &serial,
        "-kernel",
        &kernel,
        "-initrd",
        &initrd,
        "-append",
        &start,
        "-drive",
        &first,
        "-drive",
        &second,
    ];
    let done = Command::new("timeout")
        .args(options)
        .args(kind)
        .output()
        .unwrap();
    let said = fs::read(out.join("said")).unwrap();
    let said = String::from_utf8_lossy(&said).trim_matches('\0').to_owned();
    if said.is_empty() {
        let console = fs::read(out.join("console")).unwrap_or_default();
        panic!(
            "the tests said nothing: {done:?}\n{}",
            String::from_utf8_lossy(&console)
        );
    }
    said
}

fn run(program: &str, arguments: &[&str]) -> Output {
    let done = Command::new(program).args(arguments).output().unwrap();
    assert!(done.status.success(), "{program} {arguments:?}: {done:?}");
    done
}

fn text(path: &Path) -> &str {
    path.to_str().unwrap()
}
