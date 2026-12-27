//! How busy this computer is, including with work that isn't the swarm's.

use std::{
    sync::{Arc, Mutex, PoisonError},
    thread,
    time::Duration,
};

use swarm_protocol::v1::{Disk, HostUsage};
use sysinfo::{CpuRefreshKind, DiskRefreshKind, Disks, MemoryRefreshKind, RefreshKind, System};

const MEASURE_EVERY: Duration = Duration::from_secs(5);
/// Smaller ones only hold what the computer needs to start.
const SMALLEST_DISK: u64 = 2 * 1024 * 1024 * 1024;

/// The latest measurement. Taken on a thread of its own, because a failing disk
/// can take very long to answer.
#[derive(Clone, Default)]
pub struct Usage(Arc<Mutex<Option<HostUsage>>>);

impl Usage {
    pub fn measure() -> Self {
        let usage = Self::default();
        let latest = usage.clone();
        thread::spawn(move || {
            if let Err(error) = latest.keep_measuring() {
                tracing::warn!(%error, "can't measure this host's resources");
            }
        });
        usage
    }

    /// Returns nothing before the first measurement.
    pub fn latest(&self) -> Option<HostUsage> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn keep_measuring(&self) -> Result<(), sysinfo::Error> {
        let what = RefreshKind::nothing()
            .with_cpu(CpuRefreshKind::nothing().with_usage())
            .with_memory(MemoryRefreshKind::nothing().with_ram());
        let mut system = System::new_with_specifics(what)?;
        // Processor use is the change between two readings.
        thread::sleep(sysinfo::MINIMUM_CPU_UPDATE_INTERVAL);
        loop {
            system.refresh_specifics(what);
            let measured = HostUsage {
                processors: u32::try_from(system.cpus().len()).unwrap_or(u32::MAX),
                cpu_percent: system.global_cpu_usage(),
                memory_bytes: system.total_memory(),
                memory_used_bytes: system.used_memory(),
                disks: disks()?,
            };
            *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(measured);
            thread::sleep(MEASURE_EVERY);
        }
    }
}

fn disks() -> Result<Vec<Disk>, sysinfo::Error> {
    let kind = DiskRefreshKind::nothing().with_storage();
    let found = Disks::new_with_refreshed_list_specifics(kind)?;
    let mounts = found.iter().map(|disk| Mount {
        device: disk.name().to_string_lossy().into_owned(),
        system: disk.file_system().to_string_lossy().into_owned(),
        path: disk.mount_point().to_string_lossy().into_owned(),
        used: disk.total_space().saturating_sub(disk.available_space()),
        free: disk.available_space(),
    });
    // macOS splits its own disk into many volumes that share their space.
    let mounts = mounts.filter(|mount| {
        cfg!(not(target_os = "macos")) || mount.path == "/" || mount.path.starts_with("/Volumes/")
    });
    Ok(distinct(mounts.collect()))
}

struct Mount {
    device: String,
    system: String,
    path: String,
    used: u64,
    free: u64,
}

/// Lists each disk once, by its shortest path. The same one is often mounted in
/// several places.
fn distinct(mut mounts: Vec<Mount>) -> Vec<Disk> {
    // Containers' folders, which are on one of the other disks.
    mounts.retain(|mount| mount.system != "overlay");
    mounts.sort_by(|a, b| {
        let by_device = a.device.split('/').cmp(b.device.split('/'));
        by_device.then(a.path.len().cmp(&b.path.len()))
    });
    mounts.dedup_by(|later, first| later.device == first.device);
    // The parts of a ZFS pool share its free space, and each has its own used space.
    mounts.dedup_by(|part, pool| {
        let name = |mount: &Mount| mount.device.split('/').next().map(str::to_owned);
        let same = part.system == "zfs" && pool.system == "zfs" && name(part) == name(pool);
        if same {
            pool.used += part.used;
        }
        same
    });
    mounts.retain(|mount| mount.used + mount.free >= SMALLEST_DISK);
    mounts.sort_by(|a, b| a.path.cmp(&b.path));
    let disk = |mount: Mount| Disk {
        path: mount.path,
        bytes: mount.used + mount.free,
        used_bytes: mount.used,
    };
    mounts.into_iter().map(disk).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_each_disk_once() {
        const GB: u64 = 1 << 30;
        let mount = |device: &str, system: &str, path: &str, used, free| Mount {
            device: device.into(),
            system: system.into(),
            path: path.into(),
            used: used * GB,
            free: free * GB,
        };
        let disks = distinct(vec![
            mount("overlay", "overlay", "/var/lib/docker/overlay2/a", 60, 40),
            mount("/dev/sda2", "ext4", "/var/snap/bind", 60, 40),
            mount("/dev/sda2", "ext4", "/", 60, 40),
            mount("/dev/sda1", "vfat", "/boot/efi", 0, 1),
            // Two new drives of the same size.
            mount("/dev/sdb1", "ext4", "/srv/a", 1, 900),
            mount("/dev/sdc1", "ext4", "/srv/b", 1, 900),
            mount("tank", "zfs", "/tank", 1, 500),
            mount("tank-2", "zfs", "/tank-2", 7, 70),
            mount("tank/media", "zfs", "/tank/media", 300, 500),
            mount("tank/media/films", "zfs", "/tank/media/films", 200, 500),
        ]);
        let shown: Vec<_> = disks
            .iter()
            .map(|disk| (&*disk.path, disk.used_bytes / GB, disk.bytes / GB))
            .collect();
        let expected = [
            ("/", 60, 100),
            ("/srv/a", 1, 901),
            ("/srv/b", 1, 901),
            ("/tank", 501, 1001),
            ("/tank-2", 7, 77),
        ];
        assert_eq!(shown, expected);
    }
}
