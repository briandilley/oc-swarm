//! Prepares images for virtual machines. An image is a version of Linux, its drivers and
//! a disk with everything else.

use std::{
    fs::{self, File, Permissions},
    io::{Read, Seek, SeekFrom},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use anyhow::{Context, bail};
use flate2::read::GzDecoder;
use sha2::{Digest, Sha256};
use swarm_protocol::archive;
use tokio::process::Command;

use super::{
    PROCESSOR, find, hardware_problem, user_for,
    virtual_machine::{Connects, Disk, ForTests, Setup, VirtualMachine, wait_until_ended},
};
use crate::{
    backend::{Programs, System},
    notes::{create_private, is_name},
    outside::Outside,
};

pub const NAME: &str = "alpine-3.25.1";
pub const KERNEL: &str = "kernel";
pub const DRIVERS: &str = "drivers";
pub const DISK: &str = "disk";
/// Says that the drivers include the one for networks. Without it, there is only the proxy.
pub const NETWORK: &str = "network";

const SOURCE: &str = "https://dl-cdn.alpinelinux.org/alpine/v3.25/releases";
const LARGEST: usize = 256 << 20;
/// Without any progress.
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(60);
const MEMORY_MB: u32 = 768;

/// A file that Alpine published, and what it has to contain.
struct Part {
    path: &'static str,
    sum: &'static str,
}

#[cfg(target_arch = "x86_64")]
const PARTS: [Part; 4] = [
    Part {
        path: "x86_64/netboot-3.25.1/vmlinuz-virt",
        sum: "e0d2b6564c86a6979191387635e362b980ae948046dc0e4c85112064245adea2",
    },
    Part {
        path: "x86_64/netboot-3.25.1/initramfs-virt",
        sum: "229a8c43670fb2bebcfa8d8970cd91db64475b96ac00e7b949f6b681ff61c878",
    },
    Part {
        path: "x86_64/netboot-3.25.1/modloop-virt",
        sum: "dea332e048c325f0e5318a020740f0f169b6551e91beb742f6da1447cd2ac1bc",
    },
    Part {
        path: "x86_64/alpine-minirootfs-3.25.1-x86_64.tar.gz",
        sum: "b1382140c8e6c1b83d2aa7a1e2f1ea96d049110e9e75f79ea64af63ec0fa5a53",
    },
];
#[cfg(not(target_arch = "x86_64"))]
const PARTS: [Part; 4] = [
    Part {
        path: "aarch64/netboot-3.25.1/vmlinuz-virt",
        sum: "76c75d9e2f489ff3616ab70108891d4a5966e5dd96065a4bd17f0738c213e85a",
    },
    Part {
        path: "aarch64/netboot-3.25.1/initramfs-virt",
        sum: "bcb5d2b6662334fe1aaa75b1d04e0a7f66215bc8594b6f25e2c112c1b28dc2be",
    },
    Part {
        path: "aarch64/netboot-3.25.1/modloop-virt",
        sum: "6d7a213d43840d95379fc57b8ff9eb23ad054029776cc3f95c9cae10e76aa3e9",
    },
    Part {
        path: "aarch64/alpine-minirootfs-3.25.1-aarch64.tar.gz",
        sum: "ec3045bc27d4fdb0a6f4405f7f8a71058477832225c03f853f062e949d442964",
    },
];

/// Makes an image, or replaces the one with the same name for new sandboxes. Its files
/// come from Alpine, or from an archive on this computer.
pub async fn prepare(
    folder: &Path,
    worker: &Path,
    programs: &Programs,
    name: &str,
    files: Option<&Path>,
    disk_gb: u32,
) -> anyhow::Result<()> {
    if !is_name(name) {
        bail!("an image's name can only have letters, digits, dots, dashes and underscores");
    }
    if let Some(problem) = hardware_problem() {
        bail!(problem);
    }
    let format = find("mkfs.ext4").context("mkfs.ext4 is missing. Install e2fsprogs")?;
    let qemu = find(super::QEMU).context("QEMU is missing")?;
    let images = folder.join("images");
    create_private(&images)?;
    // Neither is a name that an image can have.
    let only = File::create(images.join(".lock"))?;
    only.try_lock().context("another image is being prepared")?;
    let new = images.join(".new");
    if new.exists() {
        fs::remove_dir_all(&new)?;
    }
    fs::create_dir(&new)?;
    let result = async {
        let [linux, early, drivers, own] = &PARTS;
        let (kernel, early_files) = (new.join(KERNEL), new.join("early"));
        let all_drivers = new.join("all-drivers");
        for (part, path) in [
            (linux, &kernel),
            (early, &early_files),
            (drivers, &all_drivers),
        ] {
            download(part.path, part.sum, path).await?;
        }
        let files = match files {
            Some(files) => files.canonicalize().context("can't find that archive")?,
            None => {
                let path = new.join("files");
                download(own.path, own.sum, &path).await?;
                path
            }
        };
        unpack_kernel(&kernel)?;

        println!("Filling the disk");
        let disk = new.join(DISK);
        File::create_new(&disk)?.set_len(u64::from(disk_gb) << 30)?;
        let formatted = Command::new(format)
            .args(["-q", "-F", "-m", "0", "-J", "size=16"])
            .args(["-E", "lazy_itable_init=1,lazy_journal_init=1"])
            .arg(&disk)
            .output()
            .await?;
        if !formatted.status.success() {
            bail!(
                "mkfs.ext4 failed: {}",
                String::from_utf8_lossy(&formatted.stderr)
            );
        }
        let collected = new.join("collected");
        File::create_new(&collected)?.set_len(64 << 20)?;
        let start = new.join("start");
        write_start(&start, &early_files, programs)?;
        let lock = new.join("lock");
        File::create_new(&lock)?;
        let disk = |name: &str, path: &Path, writable| Disk {
            name: name.into(),
            path: path.into(),
            writable,
            base: None,
        };
        let setup = Setup {
            qemu,
            lock: lock.clone(),
            kernel: kernel.clone(),
            start,
            work: "fill".into(),
            network: Connects::OnlyProxy,
            disks: vec![
                disk("drivers", &all_drivers, false),
                disk("files", &files, false),
                disk("collected", &collected, true),
                disk("system", &new.join(DISK), true),
            ],
            cpu_millis: 1000,
            memory_mb: MEMORY_MB,
            user: user_for(name),
            for_tests: ForTests::from_environment(),
        };
        // It has finished once it answers.
        drop(VirtualMachine::start(worker, &setup, Arc::new(Outside::new(0))).await?);
        if !wait_until_ended(&lock).await {
            bail!("the virtual machine doesn't end");
        }
        let mut drivers = fs::read(&collected)?;
        let last = drivers.iter().rposition(|byte| *byte != 0);
        // The archive itself ends with a few zeros.
        drivers.truncate(last.context("there are no drivers")? + 4);
        fs::write(new.join(DRIVERS), drivers)?;
        make_readable(&kernel)?;

        let done = new.join("done");
        fs::create_dir(&done)?;
        for part in [KERNEL, DRIVERS, DISK] {
            File::open(new.join(part))?.sync_all()?;
            fs::rename(new.join(part), done.join(part))?;
        }
        File::create(done.join(NETWORK))?;
        // Sandboxes have links of their own to the old one's files.
        let place = images.join(name);
        if place.exists() {
            fs::remove_dir_all(&place)?;
        }
        Ok(fs::rename(done, place)?)
    };
    let result = result.await;
    let cleaned = fs::remove_dir_all(&new);
    result.and(cleaned.map_err(Into::into))
}

async fn download(path: &str, sum: &str, to: &Path) -> anyhow::Result<()> {
    // Tests keep them in a folder, because each makes images of its own.
    let kept = std::env::var_os("SWARM_TEST_DOWNLOADS").filter(|_| cfg!(debug_assertions));
    let kept = kept.map(|folder| Path::new(&folder).join(sum));
    if let Some(contents) = kept.as_ref().and_then(|kept| fs::read(kept).ok())
        && check(&contents, sum).is_ok()
    {
        return Ok(fs::write(to, contents)?);
    }
    println!("Downloading {path}");
    let address = format!("{SOURCE}/{path}");
    let client = reqwest::Client::builder()
        .https_only(true)
        .read_timeout(DOWNLOAD_TIMEOUT)
        .build()?;
    let fetch = async {
        let answer = client.get(&address).send().await?.error_for_status()?;
        save(answer, sum, to).await
    };
    fetch
        .await
        .with_context(|| format!("can't download {address}"))?;
    if let Some(kept) = kept {
        // Others may read it meanwhile, so it gets its name once it's whole.
        let new = kept.with_extension(std::process::id().to_string());
        fs::copy(to, &new)?;
        fs::rename(new, kept)?;
    }
    Ok(())
}

/// Saves a file, unless it isn't exactly the one that was expected.
pub async fn save(mut answer: reqwest::Response, sum: &str, to: &Path) -> anyhow::Result<()> {
    let mut contents = Vec::new();
    while let Some(part) = answer.chunk().await? {
        if contents.len() + part.len() > LARGEST {
            bail!("it is too large");
        }
        contents.extend(part);
    }
    check(&contents, sum)?;
    Ok(fs::write(to, contents)?)
}

fn check(contents: &[u8], sum: &str) -> anyhow::Result<()> {
    let found = Sha256::digest(contents);
    let found: String = found.iter().map(|byte| format!("{byte:02x}")).collect();
    if found != sum {
        bail!("it isn't the expected file. Its SHA-256 is {found} instead of {sum}");
    }
    Ok(())
}

/// Some versions of Linux come in a program that unpacks them, which older versions of
/// QEMU can't run.
fn unpack_kernel(path: &Path) -> anyhow::Result<()> {
    let mut file = File::open(path)?;
    let mut head = [0; 32];
    file.read_exact(&mut head)?;
    if head[4..8] != *b"zimg" {
        return Ok(());
    }
    if head[24..28] != *b"gzip" {
        bail!("this Linux is compressed in an unknown way");
    }
    let number =
        |at: usize| u32::from_le_bytes([head[at], head[at + 1], head[at + 2], head[at + 3]]);
    file.seek(SeekFrom::Start(number(8).into()))?;
    let mut kernel = Vec::new();
    GzDecoder::new(file.take(number(12).into())).read_to_end(&mut kernel)?;
    Ok(fs::write(path, kernel)?)
}

/// Writes what Linux unpacks into memory first: an image's drivers, and this worker's
/// version of the programs that every sandbox gets.
pub fn write_start(to: &Path, drivers: &Path, programs: &Programs) -> anyhow::Result<()> {
    let [helper, search] = programs.read(System::Linux, PROCESSOR)?;
    let mut start = fs::read(drivers)?;
    start.resize(start.len().next_multiple_of(4), 0);
    let none = (0, 0);
    archive::add(&mut start, "dev", archive::FOLDER, none, &[])?;
    // Programs expect these from the very beginning.
    archive::add(&mut start, "dev/null", archive::DEVICE, (1, 3), &[])?;
    archive::add(&mut start, "dev/console", archive::DEVICE, (5, 1), &[])?;
    archive::add(&mut start, "init", archive::PROGRAM, none, &helper)?;
    archive::add(&mut start, "rg", archive::PROGRAM, none, &search)?;
    archive::finish(&mut start)?;
    fs::write(to, start)?;
    make_readable(to)
}

/// QEMU opens these two again, and may be another user. The folder stays private.
fn make_readable(path: &Path) -> anyhow::Result<()> {
    Ok(fs::set_permissions(path, Permissions::from_mode(0o644))?)
}

/// The images that are ready.
pub fn list(folder: &Path) -> Vec<String> {
    let entries = fs::read_dir(folder.join("images")).into_iter().flatten();
    let names = entries.flatten().map(|entry| entry.file_name());
    let mut names: Vec<_> = names.filter_map(|name| name.into_string().ok()).collect();
    names.retain(|name| is_name(name));
    names.sort();
    names
}

/// The images whose sandboxes can only use the proxy.
pub fn without_network(folder: &Path) -> Vec<String> {
    let has = |name: &String| folder.join("images").join(name).join(NETWORK).exists();
    list(folder).into_iter().filter(|name| !has(name)).collect()
}

/// Gives a sandbox the drivers of a newer image with exactly the same Linux. Its files stay
/// as they are. Returns whether there was one.
pub fn add_network(folder: &Path, sandbox: &Path) -> anyhow::Result<bool> {
    let kernel = fs::read(sandbox.join(KERNEL))?;
    for name in list(folder) {
        let image = folder.join("images").join(name);
        if !image.join(NETWORK).exists() || fs::read(image.join(KERNEL))? != kernel {
            continue;
        }
        let new = sandbox.join("new-drivers");
        if new.exists() {
            fs::remove_file(&new)?;
        }
        fs::hard_link(image.join(DRIVERS), &new)?;
        fs::rename(new, sandbox.join(DRIVERS))?;
        File::create(sandbox.join(NETWORK))?;
        return Ok(true);
    }
    Ok(false)
}

/// Where an image is, if there is one.
pub fn find_image(folder: &Path, name: &str) -> Option<PathBuf> {
    let names = list(folder);
    names
        .contains(&name.to_owned())
        .then(|| folder.join("images").join(name))
}
