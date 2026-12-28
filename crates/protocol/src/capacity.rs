//! Whether another sandbox fits. The server decides this before accepting one, and
//! the worker again before starting it.

use std::fmt;

use crate::v1::Limits;

const MB: u64 = 1024 * 1024;

/// What sandboxes take already. Running ones count with everything they may use, so
/// that they can't be promised more than there is.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Taken {
    /// That exist, running or not.
    pub sandboxes: u64,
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
    /// It doesn't exist yet, so it also needs a slot and storage.
    pub new: bool,
    /// It holds an agent daemon, which isn't counted among running sandboxes.
    pub agent: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Reached {
    Sandboxes,
    Running,
    Cpu,
    Memory,
    Storage,
}

impl fmt::Display for Reached {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Sandboxes => "sandbox",
            Self::Running => "running sandbox",
            Self::Cpu => "CPU",
            Self::Memory => "memory",
            Self::Storage => "storage",
        })
    }
}

/// Whose limit it is.
#[derive(Clone, Copy)]
pub enum Whose {
    /// What one person may have on a machine.
    Person,
    Machine,
    Host,
    /// What the host itself allows all sandboxes that run directly on it.
    Direct,
}

impl Reached {
    /// In words to show the sandbox's owner, who doesn't know about hosts, and shouldn't learn
    /// what others have.
    pub fn explain(self, whose: Whose) -> String {
        match whose {
            Whose::Person => {
                let first = match self {
                    Self::Sandboxes => "Delete one of yours there",
                    _ => "Stop one of yours there",
                };
                format!(
                    "You have reached your {self} limit on this machine. {first}, or ask an \
                     administrator for more."
                )
            }
            Whose::Machine => format!("This machine has reached its {self} limit."),
            Whose::Host => format!(
                "The computer behind this machine has reached its {self} limit for sandboxes."
            ),
            Whose::Direct => format!(
                "The computer behind this machine has reached its {self} limit for sandboxes that \
                 run directly on it."
            ),
        }
    }
}

impl Taken {
    pub fn add(&mut self, need: &Need) {
        self.sandboxes += u64::from(need.new && !need.agent);
        self.running += u64::from(!need.agent);
        self.cpu_millis += u64::from(need.cpu_millis);
        self.memory_mb += u64::from(need.memory_mb);
    }
}

impl Limits {
    /// The limit that stops another sandbox, if any.
    pub fn reached(&self, taken: &Taken, need: &Need) -> Option<Reached> {
        let over = |limit: Option<u32>, total: u64| limit.is_some_and(|most| total > most.into());
        if need.new
            && let Some(reached) = self.refuses_new(taken)
        {
            return Some(reached);
        }
        let mut after = *taken;
        after.add(need);
        if over(self.running, after.running) {
            Some(Reached::Running)
        } else if over(self.cpu_millis, after.cpu_millis) {
            Some(Reached::Cpu)
        } else if over(self.memory_mb, after.memory_mb) {
            Some(Reached::Memory)
        } else {
            None
        }
    }

    /// The limit that keeps another sandbox from being made, even if it doesn't run yet.
    pub fn refuses_new(&self, taken: &Taken) -> Option<Reached> {
        if self
            .sandboxes
            .is_some_and(|most| taken.sandboxes >= most.into())
        {
            Some(Reached::Sandboxes)
        } else if self.is_storage_full(taken) {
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
            fit(self.sandboxes.filter(|_| need.new), taken.sandboxes, 1),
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
            sandboxes: 3,
            running: 2,
            cpu_millis: 2000,
            memory_mb: 2048,
            storage_bytes: 5 * MB,
        };
        let limits = |running, cpu_millis, memory_mb, storage_mb| Limits {
            sandboxes: None,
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
        // Starting one that exists adds no files, and it has its slot.
        let start = Need { new: false, ..need };
        assert_eq!(
            limits(None, None, None, Some(5)).reached(&taken, &start),
            None
        );
        for (sandboxes, reached, room) in [
            (4, None, 1),
            (3, Some(Reached::Sandboxes), 0),
            (1, Some(Reached::Sandboxes), 0),
        ] {
            let slots = Limits {
                sandboxes: Some(sandboxes),
                running: Some(9),
                ..Default::default()
            };
            assert_eq!(slots.reached(&taken, &need), reached);
            assert_eq!(slots.room(&taken, &need), Some(room));
            assert_eq!(slots.reached(&taken, &start), None);
            assert_eq!(slots.room(&taken, &start), Some(7));
        }
    }
}
