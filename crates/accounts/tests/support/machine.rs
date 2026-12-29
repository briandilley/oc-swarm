//! Starts a small virtual machine with a systemd of its own, which runs a script as root. The worker's
//! tests use this too.

use std::{
    env::consts::ARCH,
    fs::{self, File},
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    process::{Command, Output},
};

use tempfile::TempDir;

const FILES: [(&str, &str); 4] = [
    ("README.md", "README.md"),
    ("swarm-accounts.socket", "systemd/swarm-accounts.socket"),
    ("swarm-accounts@.service", "systemd/swarm-accounts@.service"),
    ("swarm-sandboxes.slice", "systemd/swarm-sandboxes.slice"),
];

pub struct Machine {
    folder: TempDir,
}

/// What it gets, and how long it may run, in seconds.
pub struct Size {
    pub memory_mb: u32,
    pub processors: u32,
    /// What is empty takes no space.
    pub disk_gb: u32,
    pub longest: u32,
}

impl Machine {
    /// With the program for accounts and what belongs to it in `/tests`, but not installed.
    pub fn new() -> Self {
        let kvm = File::options().read(true).write(true).open("/dev/kvm");
        assert!(
            kvm.is_ok(),
            "These tests need a virtual machine, but /dev/kvm is missing or not allowed: {kvm:?}"
        );
        let folder = tempfile::tempdir().unwrap();
        let machine = Self { folder };
        fs::create_dir_all(machine.files()).unwrap();
        let project = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        for (name, from) in FILES {
            let from = project.join("crates/accounts").join(from);
            fs::copy(from, machine.files().join(name)).unwrap();
        }
        let program = project.join(format!("target/sandbox/swarm-accounts-{ARCH}"));
        fs::copy(program, machine.files().join("swarm-accounts")).unwrap();
        machine
    }

    /// What will be in `/tests`.
    pub fn files(&self) -> PathBuf {
        self.folder.path().join("files/tests")
    }

    /// Runs a script in a computer that Docker makes from this. Returns what it said, with a last line
    /// such as `ended with 0`.
    pub fn run(&self, name: &str, dockerfile: &str, script: &str, size: &Size) -> String {
        let limit = size.longest - 10;
        let run = format!(
            "export PATH=/usr/sbin:/usr/bin
timeout {limit} {script} > /tests/said 2>&1
echo \"ended with $?\" >> /tests/said
dd if=/tests/said of=/dev/vdb conv=notrunc 2>/dev/null
sync
systemctl --no-block poweroff
"
        );
        fs::write(self.files().join("run"), run).unwrap();
        self.make_disk(name, dockerfile, size.disk_gb);
        self.start(size)
    }

    /// Docker makes it, because only root can give files to other users.
    fn make_disk(&self, name: &str, dockerfile: &str, size_gb: u32) {
        let out = self.folder.path();
        let from = out.join("Dockerfile");
        fs::write(&from, dockerfile).unwrap();
        let files = out.join("files");
        run(
            "docker",
            &["build", "-q", "-t", name, "-f", text(&from), text(&files)],
        );
        let owner = fs::metadata(out).unwrap();
        let (user, group) = (owner.uid(), owner.gid());
        let script = format!(
            "set -e; PATH=/usr/sbin:/usr/bin; mkdir /disk; tar -C / --one-file-system --exclude=./disk --exclude=./out -cf - . \
             | tar -C /disk -xpf -
             cd /disk; mkdir -p proc sys dev run tmp; chmod 1777 tmp; cp -r /out/files/tests tests
             cp /boot/vmlinuz-* /out/kernel; cp /boot/initrd.img-* /out/initrd
             truncate -s 8M /out/said; mkfs.ext4 -q -d /disk /out/disk {size_gb}G
             chown {user}:{group} /out/kernel /out/initrd /out/said /out/disk"
        );
        let volume = format!("{}:/out", text(out));
        let how = ["run", "--rm", "--network=none", "-v", &volume, name];
        run("docker", &[&how[..], &["sh", "-c", &script]].concat());
    }

    /// Starts the computer that `run` made, also once more after that. It then runs the same script again.
    pub fn start(&self, size: &Size) -> String {
        let out = self.folder.path();
        // What it said the last time.
        File::create(out.join("said"))
            .unwrap()
            .set_len(8 << 20)
            .unwrap();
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
        let (longest, memory, processors) = (
            size.longest.to_string(),
            size.memory_mb.to_string(),
            size.processors.to_string(),
        );
        let options = [
            "--kill-after=5",
            &longest,
            &qemu,
            "-enable-kvm",
            "-cpu",
            "host",
            "-m",
            &memory,
            "-smp",
            &processors,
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
}

#[allow(dead_code, reason = "only the worker's tests bring programs")]
pub fn make_executable(file: &Path) {
    fs::set_permissions(file, fs::Permissions::from_mode(0o755)).unwrap();
}

pub fn run(program: &str, arguments: &[&str]) -> Output {
    let done = Command::new(program).args(arguments).output().unwrap();
    assert!(done.status.success(), "{program} {arguments:?}: {done:?}");
    done
}

pub fn text(path: &Path) -> &str {
    path.to_str().unwrap()
}
