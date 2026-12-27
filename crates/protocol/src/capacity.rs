//! Whether another sandbox fits. The server decides this before accepting one, and
//! the worker again before starting it.

use std::fmt;

use crate::v1::Limits;

const MB: u64 = 1024 * 1024;

/// What sandboxes take already. Running ones count with everything they may use, so
/// that they can't be promised more than there is.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Taken {
    pub running: u64,
    pub cpu_millis: u64,
    pub memory_mb: u64,
    /// Measured, and includes stopped sandboxes.
    pub storage_bytes: u64,
}

/// What one more running sandbox takes.
#[derive(Clone, Copy, Debug)]
pub struct Need {
    pub cpu_millis: u32,
    pub memory_mb: u32,
    /// It doesn't exist yet, so it also needs storage.
    pub new: bool,
    /// It holds an agent daemon, which isn't counted among running sandboxes.
    pub agent: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Reached {
    Running,
    Cpu,
    Memory,
    Storage,
}

impl fmt::Display for Reached {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Running => "running sandbox",
            Self::Cpu => "CPU",
            Self::Memory => "memory",
            Self::Storage => "storage",
        })
    }
}

impl Reached {
    /// In words to show the sandbox's owner, who doesn't know about hosts.
    pub fn explain(self, whole_host: bool) -> String {
        if whole_host {
            format!("The computer behind this machine has reached its {self} limit for sandboxes.")
        } else {
            format!("This machine has reached its {self} limit.")
        }
    }
}

impl Taken {
    pub fn add(&mut self, need: &Need) {
        self.running += u64::from(!need.agent);
        self.cpu_millis += u64::from(need.cpu_millis);
        self.memory_mb += u64::from(need.memory_mb);
    }
}

impl Limits {
    /// The limit that stops another sandbox, if any.
    pub fn reached(&self, taken: &Taken, need: &Need) -> Option<Reached> {
        let over = |limit: Option<u32>, total: u64| limit.is_some_and(|most| total > most.into());
        let mut after = *taken;
        after.add(need);
        if over(self.running, after.running) {
            Some(Reached::Running)
        } else if over(self.cpu_millis, after.cpu_millis) {
            Some(Reached::Cpu)
        } else if over(self.memory_mb, after.memory_mb) {
            Some(Reached::Memory)
        } else if need.new && self.is_storage_full(taken) {
            Some(Reached::Storage)
        } else {
            None
        }
    }

    fn is_storage_full(&self, taken: &Taken) -> bool {
        let most = self.storage_mb.map(|most| u64::from(most) * MB);
        most.is_some_and(|most| taken.storage_bytes >= most)
    }

    /// How many more sandboxes fit, or nothing if there is no limit.
    pub fn room(&self, taken: &Taken, need: &Need) -> Option<u64> {
        if need.new && self.is_storage_full(taken) {
            return Some(0);
        }
        let fit = |limit: Option<u32>, taken: u64, each: u32| {
            let free = u64::from(limit?).saturating_sub(taken);
            Some(free / u64::from(each.max(1)))
        };
        [
            fit(self.running, taken.running, 1),
            fit(self.cpu_millis, taken.cpu_millis, need.cpu_millis),
            fit(self.memory_mb, taken.memory_mb, need.memory_mb),
        ]
        .into_iter()
        .flatten()
        .min()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_the_limit_that_is_reached() {
        let need = Need {
            cpu_millis: 1000,
            memory_mb: 1024,
            new: true,
            agent: false,
        };
        let taken = Taken {
            running: 2,
            cpu_millis: 2000,
            memory_mb: 2048,
            storage_bytes: 5 * MB,
        };
        let limits = |running, cpu_millis, memory_mb, storage_mb| Limits {
            running,
            cpu_millis,
            memory_mb,
            storage_mb,
        };
        for (limits, reached, room) in [
            (limits(None, None, None, None), None, None),
            (
                limits(Some(3), Some(3000), Some(3072), Some(6)),
                None,
                Some(1),
            ),
            (
                limits(Some(2), None, None, None),
                Some(Reached::Running),
                Some(0),
            ),
            (
                limits(Some(9), Some(2999), None, None),
                Some(Reached::Cpu),
                Some(0),
            ),
            (
                limits(Some(9), None, Some(3071), None),
                Some(Reached::Memory),
                Some(0),
            ),
            (
                limits(Some(9), None, None, Some(5)),
                Some(Reached::Storage),
                Some(0),
            ),
            // Less than what is taken, because someone lowered it.
            (
                limits(Some(1), None, None, None),
                Some(Reached::Running),
                Some(0),
            ),
            (limits(Some(9), Some(5500), None, None), None, Some(3)),
        ] {
            assert_eq!(limits.reached(&taken, &need), reached, "{limits:?}");
            assert_eq!(limits.room(&taken, &need), room, "{limits:?}");
        }
        // Starting one that exists adds no files.
        let start = Need { new: false, ..need };
        assert_eq!(
            limits(None, None, None, Some(5)).reached(&taken, &start),
            None
        );
    }
}
