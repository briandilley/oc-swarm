//! Whether the limits for all sandboxes together really apply. Without them, sandboxes could use up
//! the whole computer.
//!
//! systemd sets them for a slice, a group that all sandboxes run in. **It doesn't complain if the
//! slice's file is missing: then there are no limits.** What `systemctl show` says can also be ahead of
//! what Linux does, because systemd only applies a change when the next unit starts in the slice. For the
//! same reason, a look at Linux before a sandbox starts can be wrong.
//!
//! So this asks Linux, and from within the sandbox's own unit. By then, systemd has applied everything.

use std::{fs, path::Path};

use crate::settings::Limits;

/// The word that starts this program as the check.
pub const CHECK: &str = "limits";
pub const SLICE: &str = "swarm-sandboxes.slice";
pub const GROUPS: &str = "/sys/fs/cgroup";
const MB: u64 = 1 << 20;
/// Processes that a unit needs to begin.
const SPACE: u64 = 2;

/// Only makes sense for a program in a unit of the slice.
pub fn check(expected: &Limits) -> Result<(), String> {
    let groups = fs::read_to_string("/proc/self/cgroup");
    let groups = groups.map_err(|error| format!("Can't tell which limits apply: {error}."))?;
    if has_old_groups(&groups) {
        return Err(
            "This computer uses the first version of cgroups, and limits for sandboxes need the \
             second one. Start Linux with `systemd.unified_cgroup_hierarchy=1`, or update the system."
                .into(),
        );
    }
    let slice = slice_of(&groups).ok_or_else(|| format!("This doesn't run in {SLICE}."))?;
    compare(&Path::new(GROUPS).join(slice), expected)
}

/// Whether another unit fits into the slice. If not, systemd fails without saying why.
pub fn check_space() -> Result<(), String> {
    let slice = Path::new(GROUPS).join("swarm.slice").join(SLICE);
    let read = |name| fs::read_to_string(slice.join(name)).ok();
    let number = |name| read(name)?.trim().parse::<u64>().ok();
    match (number("pids.current"), number("pids.max")) {
        (Some(runs), Some(most)) if runs + SPACE > most => Err(format!(
            "The sandboxes directly on this host use all {most} processes that they may have \
             together. Stop one, or try again later."
        )),
        _ => Ok(()),
    }
}

/// The old version has a line of its own for each kind of limit, also where both are in use.
fn has_old_groups(groups: &str) -> bool {
    let mut kinds = groups.lines().filter_map(|line| line.split(':').nth(1));
    let limits = ["memory", "pids", "cpu"];
    !groups.lines().any(|line| line.starts_with("0::"))
        || kinds.any(|kinds| kinds.split(',').any(|kind| limits.contains(&kind)))
}

/// The slice's folder, from the line that Linux has for the version of groups that systemd uses today.
fn slice_of(groups: &str) -> Option<&Path> {
    let own = groups.lines().find_map(|line| line.strip_prefix("0::/"))?;
    let slice = Path::new(own).parent()?;
    slice.ends_with(SLICE).then_some(slice)
}

fn compare(slice: &Path, expected: &Limits) -> Result<(), String> {
    // Linux leaves out the files of limits that nobody has set.
    let read = |name: &str| fs::read_to_string(slice.join(name)).unwrap_or_default();
    let number = |name: &str| read(name).trim().parse::<u64>().ok();

    let memory = number("memory.max").map(|bytes| bytes / MB);
    same("all-memory", expected.memory, memory, "MemoryMax", "M")?;
    let tasks = number("pids.max");
    same("all-processes", expected.processes, tasks, "TasksMax", "")?;
    let processors = percent(&read("cpu.max"));
    same(
        "all-processors",
        expected.processors,
        processors,
        "CPUQuota",
        "%",
    )?;
    // This one is there whenever the one for memory is, unless Linux doesn't count it.
    if !slice.join("memory.swap.max").exists() {
        return Err(
            "Linux doesn't count here how much of the disk programs use as memory, so it can't limit \
             that. Start it with `swapaccount=1`."
                .into(),
        );
    }
    if number("memory.swap.max") != Some(0) {
        return Err(format!(
            "Sandboxes could use the computer's disk as memory, beyond their limit. Write \
             MemorySwapMax=0 into {SLICE}, then run `systemctl daemon-reload`."
        ));
    }
    Ok(())
}

/// The time that programs get, and in which time, such as `150000 100000`.
fn percent(limit: &str) -> Option<u64> {
    let (time, within) = limit.trim().split_once(' ')?;
    let (time, within): (u64, u64) = (time.parse().ok()?, within.parse().ok()?);
    time.checked_mul(100)?.checked_div(within)
}

/// Says what to write where, because either of the two can be the right one.
fn same(
    setting: &str,
    expected: u64,
    found: Option<u64>,
    property: &str,
    unit: &str,
) -> Result<(), String> {
    let wanted = format!("{property}={expected}{unit}");
    match found {
        Some(found) if found == expected => Ok(()),
        Some(found) => Err(format!(
            "{SLICE} has {property}={found}{unit}, but /etc/swarm-accounts.conf has `{setting} = \
             {expected}`. To keep the limit of the slice, change that line to `{setting} = {found}`. \
             To keep the other one, write {wanted} into the slice, then run `systemctl daemon-reload`."
        )),
        None => Err(format!(
            "{SLICE} doesn't have the limit {wanted}, so sandboxes could use up this computer. Install \
             its file in /etc/systemd/system, then run `systemctl daemon-reload`."
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Settings;

    const EXPECTED: Limits = Limits {
        memory: 1024,
        processes: 1000,
        processors: 150,
    };
    const GOOD: [(&str, &str); 4] = [
        ("memory.max", "1073741824\n"),
        ("memory.swap.max", "0\n"),
        ("pids.max", "1000\n"),
        ("cpu.max", "150000 100000\n"),
    ];

    fn with(file: &str, text: Option<&str>) -> Result<(), String> {
        let slice = tempfile::tempdir().unwrap();
        for (name, good) in GOOD {
            let text = if name == file { text } else { Some(good) };
            if let Some(text) = text {
                fs::write(slice.path().join(name), text).unwrap();
            }
        }
        compare(slice.path(), &EXPECTED)
    }

    #[test]
    fn every_limit_has_to_apply() {
        assert_eq!(with("", None), Ok(()));
        for (name, _) in GOOD {
            for text in [
                Some(""),
                Some("max\n"),
                Some("max 100000\n"),
                Some("lots\n"),
            ] {
                let problem = with(name, text).unwrap_err();
                assert!(problem.contains("systemctl daemon-reload"), "{problem}");
            }
        }
        for name in ["memory.max", "pids.max", "cpu.max"] {
            let problem = with(name, None).unwrap_err();
            assert!(problem.contains("doesn't have the limit"), "{problem}");
        }
        assert!(with("memory.swap.max", Some("4096\n")).is_err());
        let problem = with("memory.swap.max", None).unwrap_err();
        assert!(problem.contains("swapaccount=1"), "{problem}");
        assert!(with("cpu.max", Some("150000 0\n")).is_err());
        // As systemd writes a small one.
        assert_eq!(with("cpu.max", Some("15000 10000\n")), Ok(()));
    }

    #[test]
    fn says_how_to_keep_a_stricter_limit() {
        for (name, text, slice, setting) in [
            (
                "memory.max",
                "536870912\n",
                "MemoryMax=512M",
                "all-memory = 512",
            ),
            ("pids.max", "300\n", "TasksMax=300", "all-processes = 300"),
            (
                "cpu.max",
                "50000 100000\n",
                "CPUQuota=50%",
                "all-processors = 50",
            ),
        ] {
            let problem = with(name, Some(text)).unwrap_err();
            let has = format!("{SLICE} has {slice}, but");
            let change = format!("change that line to `{setting}`");
            assert!(
                problem.contains(&has) && problem.contains(&change),
                "{problem}"
            );
        }
    }

    #[test]
    fn only_counts_in_the_slice() {
        let slice = |groups: &str| slice_of(groups).map(Path::to_owned);
        let ours = "swarm.slice/swarm-sandboxes.slice";
        let unit = format!("0::/{ours}/swarm-70001.service\n");
        assert_eq!(slice(&unit), Some(ours.into()));
        assert_eq!(
            slice(&format!("1:name=systemd:/x\n{unit}")),
            Some(ours.into())
        );
        for other in [
            "",
            "0::/\n",
            "0::/system.slice/swarm-70001.service\n",
            "0::/swarm.slice/swarm-sandboxes.slice\n",
            "0::/other-swarm-sandboxes.slice/swarm-70001.service\n",
            "4:memory:/swarm.slice/swarm-sandboxes.slice/swarm-70001.service\n",
        ] {
            assert_eq!(slice(other), None, "{other}");
        }
    }

    #[test]
    fn knows_the_old_groups() {
        let new = "0::/swarm.slice/swarm-sandboxes.slice/swarm-70001.service\n";
        assert!(!has_old_groups(new));
        // systemd's own, which has no limits.
        assert!(!has_old_groups(&format!("1:name=systemd:/x\n{new}")));
        assert!(has_old_groups(&format!("4:cpu,cpuacct:/x\n{new}")));
        assert!(has_old_groups(&format!("7:memory:/x\n{new}")));
        assert!(has_old_groups("3:pids:/x\n1:name=systemd:/x\n"));
        assert!(has_old_groups(""));
    }

    /// Whoever installs both files as they are gets sandboxes that start.
    #[test]
    fn our_files_fit_together() {
        let page = include_str!("../README.md");
        let settings = page.split("```").find(|part| part.contains("\nworker = "));
        let settings = Settings::parse(settings.unwrap()).unwrap();
        let limits = &settings.all;
        let slice = include_str!("../systemd/swarm-sandboxes.slice");
        for line in [
            format!("MemoryMax={}M", limits.memory),
            "MemorySwapMax=0".into(),
            format!("TasksMax={}", limits.processes),
            format!("CPUQuota={}%", limits.processors),
        ] {
            assert!(slice.lines().any(|one| one == line), "{line}");
        }
        let socket = include_str!("../systemd/swarm-accounts.socket");
        let value = |key| socket.lines().find_map(|line| line.strip_prefix(key));
        assert_eq!(value("SocketUser="), Some(&*settings.worker.to_string()));
        let connections: usize = value("MaxConnections=").unwrap().parse().unwrap();
        assert!(connections >= settings.most_accounts + crate::unit::SPARE);
    }
}
