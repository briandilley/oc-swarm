//! Makes sandboxes with QEMU. Each one is a small virtual machine with its own Linux. It
//! has no network, and only one connection, which leads to this worker.

mod confine;
pub mod image;
mod machine;

use std::{
    collections::HashMap,
    fs::{self, DirBuilder, File, OpenOptions},
    io::Write,
    os::unix::fs::{DirBuilderExt, MetadataExt},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    thread::available_parallelism,
};

use anyhow::{Context, bail};
use async_trait::async_trait;
pub use confine::Layers;
use machine::{Disk, Machine, UNSAVED, is_in_use, wait_until_ended};
pub use machine::{Setup, check, enter, keep};
use rustix::process::getuid;
use serde::{Deserialize, Serialize};
use swarm_protocol::{
    streams::{self, CantOpen},
    v1::Run,
};
use tokio::process::Command;

use crate::backend::{
    About, Activity, Backend, Condition, Failure, Found, Io, Programs, Readiness, Spec, environment,
};

const KVM: &str = "/dev/kvm";
/// Leaves this much of the host's disk to everything else.
pub const KEEP_FREE: u64 = 2 << 30;
/// Linux itself needs most of this.
const LEAST_MEMORY_MB: u32 = 128;

#[cfg(target_arch = "x86_64")]
const PROCESSOR: &str = "x86_64";
#[cfg(not(target_arch = "x86_64"))]
const PROCESSOR: &str = "aarch64";
#[cfg(target_arch = "x86_64")]
const QEMU: &str = "qemu-system-x86_64";
#[cfg(not(target_arch = "x86_64"))]
const QEMU: &str = "qemu-system-aarch64";
/// The smallest computer that QEMU can imitate, with even less in it.
#[cfg(target_arch = "x86_64")]
const KIND: &str =
    "microvm,accel=kvm,acpi=off,pit=off,pic=off,rtc=off,isa-serial=off,x-option-roms=off";
#[cfg(not(target_arch = "x86_64"))]
const KIND: &str = "virt,accel=kvm,gic-version=max";

const ABOUT: &str = "about.json";
/// Everything that is different from the image.
const CHANGES: &str = "changes";
/// Exists once the sandbox has run.
const READY: &str = "ready";
/// Exists if the sandbox ended too early the last time, for as long as it runs again.
const LOST: &str = "lost";
/// What its owner then reads.
const MAY_BE_LOST: &str = "This sandbox ended before it had saved everything. Files that it \
    changed just before may be missing or incomplete.";

pub struct Qemu {
    /// Holds the images, and the sandboxes of every host that this computer has been.
    folder: PathBuf,
    host: String,
    /// This worker's own program, which also looks after each machine.
    worker: PathBuf,
    programs: Programs,
    machines: Mutex<HashMap<String, Arc<Machine>>>,
    pub keep_free_bytes: u64,
    /// The most bytes a second that a sandbox can save, for tests.
    pub disk_speed: Option<u64>,
}

/// What a sandbox was made with.
#[derive(Serialize, Deserialize)]
struct Made {
    owner: String,
    machine: String,
    cpu_millis: u32,
    memory_mb: u32,
}

impl Qemu {
    /// Only ever touches sandboxes it made for this host.
    pub fn new(folder: PathBuf, host: &str, worker: PathBuf, helpers: Vec<PathBuf>) -> Self {
        let qemu = Self {
            folder,
            host: host.into(),
            worker,
            programs: Programs(helpers),
            machines: Mutex::default(),
            keep_free_bytes: KEEP_FREE,
            disk_speed: test_disk_speed(),
        };
        if let Err(error) = qemu.finish_removing() {
            tracing::warn!(%error, "can't remove what is left of old sandboxes");
        }
        qemu
    }

    /// An earlier worker may have been interrupted.
    fn finish_removing(&self) -> anyhow::Result<()> {
        let folder = self.sandboxes()?;
        if !folder.exists() {
            return Ok(());
        }
        for entry in fs::read_dir(folder)? {
            let entry = entry?;
            if entry.file_name().as_encoded_bytes().starts_with(b".") {
                fs::remove_dir_all(entry.path())?;
            }
        }
        Ok(())
    }

    fn machines(&self) -> MutexGuard<'_, HashMap<String, Arc<Machine>>> {
        self.machines.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Nothing if it isn't running.
    fn machine(&self, id: &str) -> Option<Arc<Machine>> {
        let mut machines = self.machines();
        machines.retain(|_, machine| !machine.has_ended());
        machines.get(id).cloned()
    }

    fn sandboxes(&self) -> anyhow::Result<PathBuf> {
        if !is_name(&self.host) {
            bail!("this host has an unusable ID");
        }
        Ok(self.folder.join("sandboxes").join(&self.host))
    }

    fn sandbox(&self, id: &str) -> anyhow::Result<PathBuf> {
        if !is_name(id) {
            bail!("a sandbox has an unusable ID");
        }
        Ok(self.sandboxes()?.join(id))
    }

    fn existing(&self, id: &str) -> anyhow::Result<PathBuf> {
        let folder = self.sandbox(id)?;
        if !folder.exists() {
            bail!("sandbox {id} doesn't exist");
        }
        Ok(folder)
    }

    /// What a machine that took control of QEMU could reach here, and how to prevent it.
    async fn warning(&self) -> Option<String> {
        // In a process of its own, because trying it can't be undone.
        let tried = Command::new(&self.worker)
            .arg("check-vm")
            .arg(find(QEMU)?)
            .kill_on_drop(true)
            .output();
        let layers: Option<Layers> = serde_json::from_slice(&tried.await.ok()?.stdout).ok();
        if layers.is_some_and(|layers| layers.file_rules || layers.no_namespaces.is_none()) {
            return None;
        }
        let (reach, more) = if getuid().is_root() {
            (
                "read files that every user of the host can read",
                "or let the worker make namespaces, which needs CAP_SYS_ADMIN",
            )
        } else {
            (
                "read and change every file of the user that runs the worker",
                "allow user namespaces, or run the worker as root",
            )
        };
        Some(format!(
            "A virtual machine that breaks out of QEMU could {reach}. This host's Linux \
             doesn't prevent that yet. Use version 5.13 or newer with Landlock turned on, {more}."
        ))
    }

    /// Starts a sandbox's machine, once an earlier one has ended.
    async fn run(&self, id: &str, folder: &Path) -> Result<(), Failure> {
        let made = made(folder)?;
        if available_parallelism()
            .is_ok_and(|most| made.cpu_millis.div_ceil(1000) as usize > most.get())
        {
            let problem = "This host has fewer processors than the machine asks for.";
            return Err(Failure::Explained(problem.into()));
        }
        if made.memory_mb < LEAST_MEMORY_MB {
            return Err(Failure::Explained(format!(
                "A virtual machine needs at least {LEAST_MEMORY_MB} MB of memory."
            )));
        }
        let space = rustix::fs::statvfs(folder)?;
        if space.f_bavail * space.f_frsize < self.keep_free_bytes {
            return Err(Failure::Explained(
                "This host's disk is almost full.".into(),
            ));
        }
        let lock = folder.join(ABOUT);
        if !wait_until_ended(&lock).await {
            return Err(Failure::Explained("This sandbox is still stopping.".into()));
        }
        // It starts either way, and its owner hears about it.
        let lost = folder.join(LOST);
        if folder.join(UNSAVED).exists() {
            fs::rename(folder.join(UNSAVED), lost)?;
        } else if lost.exists() {
            fs::remove_file(lost)?;
        }
        let start = folder.join("start");
        image::write_start(&start, &folder.join(image::DRIVERS), &self.programs)?;
        let setup = Setup {
            qemu: find(QEMU).context("QEMU is gone")?,
            kind: KIND.into(),
            lock,
            kernel: folder.join(image::KERNEL),
            start: start.clone(),
            work: "boot".into(),
            disks: vec![Disk {
                name: "system".into(),
                path: folder.join(CHANGES),
                writable: true,
                base: Some(folder.join(image::DISK)),
            }],
            cpu_millis: made.cpu_millis,
            memory_mb: made.memory_mb,
            keep_free_bytes: self.keep_free_bytes,
            user: user_for(id),
            disk_speed: self.disk_speed,
        };
        let machine = Machine::start(&self.worker, &setup).await;
        fs::remove_file(start)?;
        self.machines().insert(id.into(), Arc::new(machine?));
        Ok(())
    }
}

#[async_trait]
impl Backend for Qemu {
    fn about(&self) -> About {
        About {
            label: "QEMU",
            systems: &["linux"],
            containers: false,
        }
    }

    async fn readiness(&self) -> Readiness {
        let images = image::list(&self.folder);
        let missing = images.is_empty().then(|| {
            "There is no image for virtual machines yet. Run this on the host: \
             swarm-worker prepare-image"
                .to_owned()
        });
        let problem = hardware_problem();
        let warning = match problem {
            Some(_) => None,
            None => self.warning().await,
        };
        Readiness {
            problem: problem.or(missing),
            warning,
            images,
        }
    }

    async fn list(&self) -> Result<Vec<Found>, Failure> {
        let entries = match fs::read_dir(self.sandboxes()?) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error.into()),
        };
        let mut all = Vec::new();
        for entry in entries {
            let Ok(id) = entry?.file_name().into_string() else {
                continue;
            };
            // Others are only just being made or removed.
            if !is_name(&id) {
                continue;
            }
            let folder = self.sandbox(&id)?;
            let made = made(&folder)?;
            let has = |name: &str| folder.join(name).exists();
            let (condition, lost) = if self.machine(&id).is_some() {
                (Condition::Running, has(LOST))
            } else if !has(READY) {
                (Condition::Incomplete, false)
            } else if is_in_use(&folder.join(ABOUT)) {
                // Perhaps left behind by an earlier worker.
                (Condition::Stopping, false)
            } else {
                (Condition::Stopped, has(UNSAVED))
            };
            all.push(Found {
                id,
                owner: made.owner,
                machine: made.machine,
                condition,
                problem: lost.then_some(MAY_BE_LOST),
            });
        }
        Ok(all)
    }

    async fn create(&self, sandbox: &Spec) -> Result<(), Failure> {
        if let Some(problem) = hardware_problem() {
            return Err(Failure::Explained(problem));
        }
        let Some(image) = image::find_image(&self.folder, &sandbox.image) else {
            return Err(Failure::Explained(format!(
                "The image {} isn't on this host. An administrator can add one there with: \
                 swarm-worker prepare-image",
                sandbox.image
            )));
        };
        let folder = self.sandbox(&sandbox.id)?;
        let new = unlisted(&folder);
        create_private(&new)?;
        let made = Made {
            owner: sandbox.owner.clone(),
            machine: sandbox.machine.clone(),
            cpu_millis: sandbox.cpu_millis,
            memory_mb: sandbox.memory_mb,
        };
        let mut about = File::create(new.join(ABOUT))?;
        about.write_all(&serde_json::to_vec(&made)?)?;
        about.sync_all()?;
        // From now on it is listed.
        fs::rename(new, &folder)?;
        // Links, so that the image can be replaced or removed.
        for part in [image::KERNEL, image::DRIVERS, image::DISK] {
            fs::hard_link(image.join(part), folder.join(part))?;
        }
        let made = Command::new(find("qemu-img").context("qemu-img is gone")?)
            .args(["create", "-q", "-f", "qcow2", "-F", "raw"])
            .args(["-b", image::DISK, CHANGES])
            .current_dir(&folder)
            .output()
            .await?;
        if !made.status.success() {
            let problem = String::from_utf8_lossy(&made.stderr).into_owned();
            return Err(anyhow::anyhow!("qemu-img failed: {problem}").into());
        }
        self.run(&sandbox.id, &folder).await?;
        File::create(folder.join(READY))?;
        Ok(())
    }

    async fn start(&self, id: &str) -> Result<(), Failure> {
        let folder = self.existing(id)?;
        if self.machine(id).is_some() {
            return Ok(());
        }
        if let Some(problem) = hardware_problem() {
            return Err(Failure::Explained(problem));
        }
        self.run(id, &folder).await
    }

    async fn stop(&self, id: &str) -> Result<(), Failure> {
        let folder = self.existing(id)?;
        self.machines().remove(id);
        if wait_until_ended(&folder.join(ABOUT)).await {
            Ok(())
        } else {
            Err(anyhow::anyhow!("sandbox {id} doesn't stop").into())
        }
    }

    async fn delete(&self, id: &str) -> Result<(), Failure> {
        let Ok(folder) = self.existing(id) else {
            return Ok(());
        };
        if let Some(machine) = self.machine(id) {
            machine.kill();
        }
        self.stop(id).await?;
        // At once, because half of it couldn't be listed any more.
        let old = unlisted(&folder);
        fs::rename(folder, &old)?;
        Ok(fs::remove_dir_all(old)?)
    }

    async fn connect(&self, id: &str) -> Result<Box<dyn Io>, Failure> {
        self.existing(id)?;
        let Some(machine) = self.machine(id) else {
            return Err(Failure::Explained("This sandbox isn't running.".into()));
        };
        let mut stream = machine.opener.open().await.map_err(|error| {
            Failure::Explained(match error {
                CantOpen::Busy => "This sandbox isn't answering.".into(),
                CantOpen::Closed => "This sandbox has just stopped.".into(),
            })
        })?;
        // Its helper came with the machine, so it is always this worker's version.
        let path = "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";
        let environment = environment().into_iter().chain([("PATH", path.into())]);
        let serve = Run {
            command: ["/.swarm/helper", "serve"].map(String::from).into(),
            folder: "/workspace".into(),
            environment: environment
                .map(|(name, value)| (name.into(), value))
                .collect(),
            input: true,
            group: String::new(),
        };
        streams::write(&mut stream, &serve).await?;
        Ok(Box::new(stream))
    }

    async fn activity(&self) -> Result<HashMap<String, Option<Activity>>, Failure> {
        let all = self.list().await?.into_iter();
        Ok(all
            .map(|found| {
                let activity = self
                    .machine(&found.id)
                    .and_then(|machine| machine.activity());
                (found.id, activity)
            })
            .collect())
    }

    async fn disk_use(&self) -> Result<HashMap<String, u64>, Failure> {
        let mut all = HashMap::new();
        for Found { id, .. } in self.list().await? {
            let changes = fs::metadata(self.sandbox(&id)?.join(CHANGES))?;
            all.insert(id, changes.blocks() * 512);
        }
        Ok(all)
    }
}

/// Waits until every virtual machine that this computer still runs has saved its files.
pub async fn wait_until_saved(folder: &Path) {
    let folders = |of: PathBuf| {
        let entries = fs::read_dir(of).into_iter().flatten().flatten();
        entries.map(|entry| entry.path())
    };
    let all = folders(folder.join("sandboxes")).flat_map(folders);
    let locks: Vec<_> = all.map(|sandbox| sandbox.join(ABOUT)).collect();
    let locks: Vec<_> = locks.into_iter().filter(|lock| is_in_use(lock)).collect();
    if locks.is_empty() {
        return;
    }
    tracing::info!(
        count = locks.len(),
        "waiting for virtual machines to save their files"
    );
    for lock in locks {
        wait_until_ended(&lock).await;
    }
}

/// How fast a disk seems to be in tests of this program.
fn test_disk_speed() -> Option<u64> {
    let speed = std::env::var("SWARM_TEST_DISK_SPEED").ok()?;
    speed.parse().ok().filter(|_| cfg!(debug_assertions))
}

fn made(folder: &Path) -> anyhow::Result<Made> {
    let made = fs::read(folder.join(ABOUT)).context("can't read about a sandbox")?;
    serde_json::from_slice(&made).context("a sandbox's description is damaged")
}

/// Where a sandbox is while it is being made or removed.
fn unlisted(folder: &Path) -> PathBuf {
    let mut name = std::ffi::OsString::from(".");
    name.push(folder.file_name().unwrap_or_default());
    folder.with_file_name(name)
}

/// Whether something can be the name of a folder here.
fn is_name(name: &str) -> bool {
    let allowed = |c: char| c.is_ascii_alphanumeric() || "._-".contains(c);
    let starts_well = name.starts_with(|c: char| c.is_ascii_alphanumeric());
    starts_well && name.len() <= 60 && name.chars().all(allowed)
}

fn create_private(folder: &Path) -> anyhow::Result<()> {
    let created = DirBuilder::new().recursive(true).mode(0o700).create(folder);
    created.with_context(|| format!("can't create {}", folder.display()))
}

/// A user that nothing else on this computer is likely to be, and different for each
/// machine. Only used if the worker is root.
fn user_for(id: &str) -> u32 {
    const FIRST: u32 = 1_900_000_000;
    let hash = id.bytes().fold(5381_u32, |hash, byte| {
        hash.wrapping_mul(33) ^ u32::from(byte)
    });
    FIRST + hash % 100_000_000
}

/// Finds a program. The usual folders come last, because some of them are often only
/// known to root.
fn find(program: &str) -> Option<PathBuf> {
    let known = std::env::var_os("PATH").unwrap_or_default();
    let usual = [
        "/usr/local/bin",
        "/usr/bin",
        "/usr/local/sbin",
        "/usr/sbin",
        "/sbin",
    ];
    let folders = std::env::split_paths(&known).chain(usual.map(PathBuf::from));
    let mut paths = folders.map(|folder| folder.join(program));
    paths.find(|path| path.is_absolute() && path.is_file())
}

/// Why this computer can't run virtual machines, and what to do about it. They would
/// also work without its processor's help, but far too slowly.
fn hardware_problem() -> Option<String> {
    if !cfg!(target_os = "linux") {
        return Some("Virtual machines need a host with Linux.".into());
    }
    if find(QEMU).is_none() || find("qemu-img").is_none() {
        let package = if cfg!(target_arch = "x86_64") {
            "qemu-system-x86"
        } else {
            "qemu-system-arm"
        };
        return Some(format!(
            "QEMU isn't installed on the host. On Debian and Ubuntu, run this there: \
             sudo apt install {package} qemu-utils"
        ));
    }
    let error = OpenOptions::new().read(true).write(true).open(KVM).err()?;
    Some(match error.kind() {
        std::io::ErrorKind::PermissionDenied => format!(
            "The host's worker may not use {KVM}. Add the user it runs as to the group kvm, \
             and start the worker again."
        ),
        _ => format!(
            "The host's processor doesn't offer hardware virtualization ({KVM} is missing). \
             Turn it on in the computer's firmware settings, where it is often called VT-x, \
             AMD-V or SVM. If the host is itself a virtual machine, turn on nested \
             virtualization for it."
        ),
    })
}
