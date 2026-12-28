//! Linux ends programs when memory runs out, chooses which, and counts them.

use std::{fs, sync::OnceLock};

/// How much sooner Linux ends a command than the helper, in thousandths of all memory.
const SOONER: i32 = 200;
/// What a shell reports for a command that was killed.
const KILLED: i32 = 137;
const OUT_OF_MEMORY: &str = "The sandbox ran out of memory, so Linux ended this command.\n";
/// For a command that failed by itself, such as a build that lost its compiler. Linux may also
/// have ended a part of another command.
const PART_OUT_OF_MEMORY: &str = "The sandbox ran out of memory while this command ran, so \
    Linux ended a program. That may be why it failed.\n";
/// Where Linux says how often it ended something for lack of memory. First for containers, in
/// both versions of cgroups, and last for the whole computer.
const COUNTS: [&str; 3] = [
    "/sys/fs/cgroup/memory.events",
    "/sys/fs/cgroup/memory/memory.oom_control",
    WHOLE_COMPUTER,
];
const WHOLE_COMPUTER: &str = "/proc/vmstat";

/// The same places. Before them comes this sandbox's own group, if it sees those of the computer.
fn counts() -> &'static [String] {
    static ALL: OnceLock<Vec<String>> = OnceLock::new();
    ALL.get_or_init(|| {
        let groups = fs::read_to_string("/proc/self/cgroup").unwrap_or_default();
        let others = COUNTS.map(String::from);
        own_count(&groups).into_iter().chain(others).collect()
    })
}

/// Nothing for a container, which only sees its own group and takes that for the whole tree.
fn own_count(groups: &str) -> Option<String> {
    let group = groups.lines().find_map(|line| line.strip_prefix("0::/"))?;
    (!group.is_empty()).then(|| format!("/sys/fs/cgroup/{group}/memory.events"))
}

/// Starts something that Linux ends before the helper and its supervisors if the sandbox runs
/// out of memory. Without this, it could end the helper, and with it all other commands,
/// because what many new files take up belongs to no process. A process passes this on to those
/// it starts. It can also undo it, but only harms its own sandbox with that.
pub fn sooner<T>(start: impl FnOnce() -> T) -> T {
    const PLACE: &str = "/proc/self/oom_score_adj";
    let own = fs::read_to_string(PLACE).unwrap_or_default();
    let own: i32 = own.trim().parse().unwrap_or_default();
    // Starting it matters more, so this may fail.
    let _ = fs::write(PLACE, (own + SOONER).min(1000).to_string());
    let started = start();
    let _ = fs::write(PLACE, own.to_string());
    started
}

/// How often Linux ended something for lack of memory, and where it says so.
type Killed = (&'static str, u64);

/// Nothing if Linux doesn't say it anywhere.
fn killed_for_memory(places: &'static [String]) -> Option<Killed> {
    places.iter().find_map(|place| {
        let all = fs::read_to_string(place).ok()?;
        let count = all
            .lines()
            .find_map(|line| line.strip_prefix("oom_kill "))?;
        Some((place.as_str(), count.trim().parse().ok()?))
    })
}

/// How often that was before a command started.
pub struct Before(Option<Killed>);

impl Before {
    pub fn now() -> Self {
        Self(killed_for_memory(counts()))
    }

    /// What to say about a command that has just ended with this code.
    pub fn explain(self, code: i32) -> Option<&'static str> {
        about_memory(code, self.0, killed_for_memory(counts()), has_own_linux)
    }
}

/// Whether nothing else runs on this Linux, as in a virtual machine.
fn has_own_linux() -> bool {
    let first = fs::read("/proc/1/cmdline").unwrap_or_default();
    first.split(|byte| *byte == 0).nth(1) == Some(b"virtual-machine")
}

fn about_memory(
    code: i32,
    before: Option<Killed>,
    after: Option<Killed>,
    has_own_linux: impl FnOnce() -> bool,
) -> Option<&'static str> {
    let ((place, before), (same, after)) = before.zip(after)?;
    if place != same || after <= before {
        return None;
    }
    match code {
        0 => None,
        KILLED => Some(OUT_OF_MEMORY),
        // Otherwise anything on the host could have run out of memory.
        _ if place != WHOLE_COMPUTER || has_own_linux() => Some(PART_OUT_OF_MEMORY),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_failure_while_memory_ran_out_says_so() {
        let own = |count| Some((COUNTS[0], count));
        let all = |count| Some((WHOLE_COMPUTER, count));
        let shared = |code, before, after| about_memory(code, before, after, || false);
        assert_eq!(shared(KILLED, own(1), own(2)), Some(OUT_OF_MEMORY));
        assert_eq!(shared(101, own(1), own(2)), Some(PART_OUT_OF_MEMORY));
        assert_eq!(shared(0, own(1), own(2)), None);
        for code in [2, KILLED] {
            assert_eq!(shared(code, own(2), own(2)), None);
            // One of them is missing, or they count different things.
            for (before, after) in [(None, own(2)), (own(1), None), (own(1), all(2))] {
                assert_eq!(shared(code, before, after), None);
            }
        }
        // That may have been anything on the host.
        assert_eq!(shared(2, all(1), all(2)), None);
        let alone = about_memory(2, all(1), all(2), || true);
        assert_eq!(alone, Some(PART_OUT_OF_MEMORY));
    }

    #[test]
    fn a_count_that_cannot_be_read_is_none() {
        // The second one exists, but counts nothing.
        let places = ["/missing", "/proc/self/stat"].map(String::from).into();
        assert_eq!(killed_for_memory(Vec::leak(places)), None);
    }

    #[test]
    fn a_sandbox_that_shares_its_computer_finds_its_own_count() {
        let shared = "0::/swarm.slice/swarm-sandboxes.slice/swarm-70000.service\n";
        let own =
            "/sys/fs/cgroup/swarm.slice/swarm-sandboxes.slice/swarm-70000.service/memory.events";
        assert_eq!(own_count(shared).as_deref(), Some(own));
        // The second one is the older version of cgroups.
        for container in ["0::/\n", "5:memory:/docker/1\n", ""] {
            assert_eq!(own_count(container), None);
        }
    }
}
