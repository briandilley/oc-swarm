//! Keeps sandboxes within the limits of their machine and of this host. The server
//! checks these too, but it can be wrong about what runs here.

use std::collections::{HashMap, HashSet};

use swarm_protocol::{
    capacity::{Need, Taken},
    v1::{Limits, Sandbox, Sandboxes, sandbox::Wanted},
};

use crate::{backend::Condition, meter::Meter};

pub struct Budget {
    host: Share,
    machines: HashMap<String, Share>,
    /// Some that still run are about to stop.
    leaving: bool,
}

#[derive(Default)]
struct Share {
    limits: Limits,
    taken: Taken,
    /// Everything that exists has been measured.
    measured: bool,
}

pub enum Place {
    Taken,
    /// There may be room in a moment.
    Wait,
    /// In words to show the sandbox's owner.
    Refused(String),
}

impl Budget {
    pub fn new(
        list: &Sandboxes,
        found: &HashMap<&str, Condition>,
        busy: &HashSet<String>,
        meter: &Meter,
    ) -> Self {
        let share = |limits: Option<Limits>| Share {
            limits: limits.unwrap_or_default(),
            taken: Taken::default(),
            measured: true,
        };
        let machines = list.machines.iter();
        let mut budget = Self {
            host: share(list.limits),
            machines: machines
                .map(|machine| (machine.id.clone(), share(machine.limits)))
                .collect(),
            leaving: false,
        };
        let mut staying = HashSet::new();
        for sandbox in &list.sandboxes {
            let id = sandbox.id.as_str();
            let condition = found.get(id);
            let wanted = sandbox.wanted() == Wanted::Running;
            let runs = wanted && (condition == Some(&Condition::Running) || busy.contains(id));
            if runs {
                staying.insert(id);
            }
            let storage = condition.map(|_| meter.disk_bytes(id));
            for share in budget.shares(&sandbox.machine_id) {
                if runs {
                    share.taken.add(&need(sandbox, false));
                }
                match storage {
                    Some(Some(bytes)) => {
                        share.taken.storage_bytes = share.taken.storage_bytes.saturating_add(bytes);
                    }
                    Some(None) => share.measured = false,
                    None => {}
                }
            }
        }
        budget.leaving = found
            .iter()
            .any(|(id, condition)| *condition == Condition::Running && !staying.contains(id));
        budget
    }

    fn shares(&mut self, machine: &str) -> impl Iterator<Item = &mut Share> {
        self.machines
            .get_mut(machine)
            .into_iter()
            .chain([&mut self.host])
    }

    /// Takes a place for a sandbox that is about to start.
    pub fn take(&mut self, sandbox: &Sandbox, new: bool) -> Place {
        let need = need(sandbox, new);
        let leaving = self.leaving;
        let machines = self.machines.get(&sandbox.machine_id);
        let shares = machines.map(|share| (share, false)).into_iter();
        for (share, whole_host) in shares.chain([(&self.host, true)]) {
            if new && share.limits.storage_mb.is_some() && !share.measured {
                return Place::Wait;
            }
            if let Some(reached) = share.limits.reached(&share.taken, &need) {
                return if leaving {
                    Place::Wait
                } else {
                    Place::Refused(reached.explain(whole_host))
                };
            }
        }
        for share in self.shares(&sandbox.machine_id) {
            share.taken.add(&need);
        }
        Place::Taken
    }
}

fn need(sandbox: &Sandbox, new: bool) -> Need {
    Need {
        cpu_millis: sandbox.cpu_millis,
        memory_mb: sandbox.memory_mb,
        new,
    }
}
