//! Makes sandboxes with QEMU. Each one is a small virtual machine with its own Linux. It
//! has no network card, and only one connection, which leads to this worker.

mod confine;
pub mod image;
mod virtual_machine;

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
use rustix::process::getuid;
use serde::{Deserialize, Serialize};
use swarm_protocol::{
    NO_PROXY,
    streams::{self, CantOpen, Stream},
    v1::{NetworkKind, Run},
};
use tokio::{process::Command, sync::mpsc};
use virtual_machine::{BOOT, Disk, Space, UNSAVED, VirtualMachine, is_in_use, wait_until_ended};
pub use virtual_machine::{Connects, ForTests, Setup, check, enter, keep};

use crate::{
    backend::{
        About, Activity, Backend, Condition, Failure, Found, HOME, Io, NormalNetwork, Programs,
        Readiness, Spec, proxy_variables,
    },
    outside::Outside,
};

const KVM: &str = "/dev/kvm";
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
const ABOUT: &str = "about.json";
/// Everything that is different from the image.
const CHANGES: &str = "changes";
/// Exists from just before the sandbox first runs. Without it, nobody can have used it.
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
    /// This worker's own program, which also looks after each virtual machine.
    worker: PathBuf,
    programs: Programs,
    running: Mutex<HashMap<String, Arc<VirtualMachine>>>,
    pub for_tests: ForTests,
    outside: Arc<Outside>,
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
    /// Only ever touches sandboxes it made for this host. Those with the normal network
    /// connect through `outside`.
    pub fn new(
        folder: PathBuf,
        host: &str,
        worker: PathBuf,
        helpers: Vec<PathBuf>,
        outside: Arc<Outside>,
    ) -> Self {
        let qemu = Self {
            folder,
            host: host.into(),
            worker,
            programs: Programs(helpers),
            running: Mutex::default(),
            for_tests: ForTests::from_environment(),
            outside,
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

    fn running(&self) -> MutexGuard<'_, HashMap<String, Arc<VirtualMachine>>> {
        self.running.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Nothing if it isn't running.
    fn virtual_machine(&self, id: &str) -> Option<Arc<VirtualMachine>> {
        let mut running = self.running();
        running.retain(|_, one| !one.has_ended());
        running.get(id).cloned()
    }

    fn device_problem(&self) -> Option<String> {
        const PROBLEM: &str = "Programs in some virtual machines on this host only have the \
             proxy. Those that don't know it, such as Git over SSH, can't connect to anything. \
             The worker's log says why. Restart those sandboxes to try again.";
        let running = self.running();
        let mut all = running.values();
        all.any(|one| one.has_device_problem && !one.has_ended())
            .then(|| PROBLEM.into())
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

    /// What a virtual machine that took control of QEMU could reach here, and how to prevent
    /// it.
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

    /// Starts a sandbox's virtual machine, once an earlier one has ended.
    async fn run(&self, id: &str, folder: &Path, network: NetworkKind) -> Result<(), Failure> {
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
        let lock = folder.join(ABOUT);
        if Space::around(&lock, &self.for_tests)?.is_short()? {
            let problem = "This host's disk is almost full, so this sandbox can't run right now. \
                It starts by itself once there is room again.";
            return Err(Failure::Explained(problem.into()));
        }
        if !wait_until_ended(&lock).await {
            return Err(Failure::Explained("This sandbox is still stopping.".into()));
        }
        let has_driver = folder.join(image::NETWORK).exists().then_some(true);
        let has_driver = has_driver.map_or_else(|| image::add_network(&self.folder, folder), Ok);
        let connects = match (network, has_driver) {
            (NetworkKind::Normal, Err(error)) => return Err(error.into()),
            (NetworkKind::Normal, Ok(true)) => Connects::Normal,
            (NetworkKind::Normal, Ok(false)) => {
                return Err(Failure::Explained(
                    "This sandbox's image is too old for the normal network. An administrator \
                     can change that on the host with: swarm-worker prepare-image"
                        .into(),
                ));
            }
            (_, Ok(true)) => Connects::Proxy,
            (_, Ok(false)) => Connects::OnlyProxy,
            (_, Err(error)) => {
                let error = format!("{error:#}");
                tracing::warn!(id, error, "programs in a virtual machine need the proxy");
                Connects::OnlyProxy
            }
        };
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
            lock,
            kernel: folder.join(image::KERNEL),
            start: start.clone(),
            work: BOOT.into(),
            network: connects,
            disks: vec![Disk {
                name: "system".into(),
                path: folder.join(CHANGES),
                writable: true,
                base: Some(folder.join(image::DISK)),
            }],
            cpu_millis: made.cpu_millis,
            memory_mb: made.memory_mb,
            user: user_for(id),
            for_tests: self.for_tests.clone(),
        };
        let started = VirtualMachine::start(&self.worker, &setup, self.outside.clone()).await;
        fs::remove_file(start)?;
        self.running().insert(id.into(), Arc::new(started?));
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
            least_memory_mb: LEAST_MEMORY_MB,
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
            normal_network: NormalNetwork::default(),
            proxy_only_images: image::without_network(&self.folder),
            device_problem: self.device_problem(),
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
            let running = self.virtual_machine(&id);
            let network = match &running {
                Some(running) if running.connects == Connects::Normal => NetworkKind::Normal,
                Some(_) => NetworkKind::Proxy,
                // Its connections ended along with the worker's side of them.
                None => NetworkKind::Unspecified,
            };
            let (condition, lost) = if running.is_some() {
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
                network,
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
        if image.join(image::NETWORK).exists() {
            File::create(folder.join(image::NETWORK))?;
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
        // From here on it is kept, also after a power cut. So the disk first has everything that
        // it needs to start again.
        File::open(folder.join(CHANGES))?.sync_all()?;
        let mut first = FirstStart(Some(folder.join(READY)));
        File::create(folder.join(READY))?;
        for changed in [Some(folder.as_path()), folder.parent()] {
            File::open(changed.context("no folder")?)?.sync_all()?;
        }
        self.run(&sandbox.id, &folder, sandbox.network).await?;
        first.0 = None;
        Ok(())
    }

    async fn start(&self, id: &str, network: NetworkKind) -> Result<(), Failure> {
        let folder = self.existing(id)?;
        if self.virtual_machine(id).is_some() {
            return Ok(());
        }
        if let Some(problem) = hardware_problem() {
            return Err(Failure::Explained(problem));
        }
        self.run(id, &folder, network).await
    }

    async fn stop(&self, id: &str) -> Result<(), Failure> {
        let folder = self.existing(id)?;
        self.running().remove(id);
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
        if let Some(running) = self.virtual_machine(id) {
            running.kill();
        }
        // Ends one that still saves its files.
        match fs::remove_file(folder.join(UNSAVED)) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error.into()),
            _ => {}
        }
        self.stop(id).await?;
        // At once, because half of it couldn't be listed any more.
        let old = unlisted(&folder);
        fs::rename(folder, &old)?;
        Ok(fs::remove_dir_all(old)?)
    }

    async fn connect(&self, id: &str) -> Result<Box<dyn Io>, Failure> {
        self.existing(id)?;
        let Some(running) = self.virtual_machine(id) else {
            return Err(Failure::Explained("This sandbox isn't running.".into()));
        };
        let mut stream = running.opener.open().await.map_err(|error| {
            Failure::Explained(match error {
                CantOpen::Busy => "This sandbox isn't answering.".into(),
                CantOpen::Closed => "This sandbox has just stopped.".into(),
            })
        })?;
        // Its helper came with the virtual machine, so it is always this worker's version.
        let path = "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";
        let normal = running.connects == Connects::Normal;
        let mut environment = vec![(HOME.0, HOME.1.into()), ("PATH", path.into())];
        let mut command = vec!["/.swarm/helper".into(), "serve".into()];
        if normal {
            command.push(NO_PROXY.into());
        } else {
            environment.extend(proxy_variables());
        }
        let serve = Run {
            command,
            folder: "/workspace".into(),
            environment: environment
                .into_iter()
                .map(|(name, value)| (name.into(), value))
                .collect(),
            input: true,
            group: String::new(),
        };
        streams::write(&mut stream, &serve).await?;
        Ok(Box::new(stream))
    }

    async fn connections(&self, id: &str) -> Result<Option<mpsc::Receiver<Stream>>, Failure> {
        Ok(self
            .virtual_machine(id)
            .and_then(|running| running.connections()))
    }

    async fn activity(&self) -> Result<HashMap<String, Option<Activity>>, Failure> {
        let all = self.list().await?.into_iter();
        Ok(all
            .map(|found| {
                let activity = self
                    .virtual_machine(&found.id)
                    .and_then(|running| running.activity());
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

fn made(folder: &Path) -> anyhow::Result<Made> {
    let made = fs::read(folder.join(ABOUT)).context("can't read about a sandbox")?;
    serde_json::from_slice(&made).context("a sandbox's description is damaged")
}

/// Forgets that a sandbox may have run, if its first start fails or is canceled.
struct FirstStart(Option<PathBuf>);

impl Drop for FirstStart {
    fn drop(&mut self) {
        if let Some(ready) = &self.0 {
            let _ = fs::remove_file(ready);
        }
    }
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

/// A user that nothing else on this computer is likely to be, and different for each virtual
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
        return Some("Virtual machines need a host with Linux for now.".into());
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
