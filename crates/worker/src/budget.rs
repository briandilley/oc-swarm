//! Keeps sandboxes within the limits of their machine and of this host. The server
//! checks these too, but it can be wrong about what runs here.

use std::collections::{HashMap, HashSet};

use swarm_protocol::{
    capacity::{Need, Reached, Taken, Whose},
    v1::{Limits, Sandbox, Sandboxes, sandbox::Wanted},
};

use crate::{backend::Condition, meter::Meter};

pub struct Budget {
    host: Share,
    machines: HashMap<String, Share>,
}

#[derive(Default)]
struct Share {
    limits: Limits,
    /// Everything that runs now or is about to.
    taken: Taken,
    /// Leaves out what is about to stop.
    staying: Taken,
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
        is_busy: impl Fn(&str) -> bool,
        meter: &Meter,
    ) -> Self {
        let share = |limits: Option<Limits>| Share {
            limits: limits.unwrap_or_default(),
            measured: true,
            ..Default::default()
        };
        let machines = list.machines.iter();
        let mut budget = Self {
            host: share(list.limits),
            machines: machines
                .map(|machine| (machine.id.clone(), share(machine.limits)))
                .collect(),
        };
        for sandbox in &list.sandboxes {
            let id = sandbox.id.as_str();
            let condition = found.get(id);
            let runs = matches!(condition, Some(Condition::Running | Condition::Stopping));
            let runs = runs || is_busy(id);
            let stays = runs && sandbox.wanted() == Wanted::Running;
            let storage = condition.map(|_| meter.disk_bytes(id));
            for share in budget.shares(&sandbox.machine_id) {
                if runs {
                    share.taken.add(&need(sandbox, false));
                }
                if stays {
                    share.staying.add(&need(sandbox, false));
                }
                match storage {
                    Some(Some(bytes)) => {
                        for taken in [&mut share.taken, &mut share.staying] {
                            taken.storage_bytes = taken.storage_bytes.saturating_add(bytes);
                        }
                    }
                    Some(None) => share.measured = false,
                    None => {}
                }
            }
        }
        // Not on the list, so about to be stopped. Their files stay.
        let known: HashSet<_> = list.sandboxes.iter().map(|one| one.id.as_str()).collect();
        for (id, condition) in found.iter().filter(|(id, _)| !known.contains(*id)) {
            let share = &mut budget.host;
            share.taken.running += u64::from(*condition == Condition::Running);
            let bytes = meter.disk_bytes(id).unwrap_or_default();
            for taken in [&mut share.taken, &mut share.staying] {
                taken.storage_bytes = taken.storage_bytes.saturating_add(bytes);
            }
        }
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
        let machine = self.machines.get(&sandbox.machine_id);
        let shares = machine.map(|share| (share, Whose::Machine)).into_iter();
        let mut wait = false;
        for (share, whose) in shares.chain([(&self.host, Whose::Host)]) {
            if let Some(reached) = share.reached(&share.staying, &need) {
                return Place::Refused(reached.explain(whose));
            }
            let unsure = new && share.limits.storage_mb.is_some() && !share.measured;
            wait |= unsure || share.reached(&share.taken, &need).is_some();
        }
        if wait {
            return Place::Wait;
        }
        for share in self.shares(&sandbox.machine_id) {
            share.taken.add(&need);
            share.staying.add(&need);
        }
        Place::Taken
    }
}

impl Share {
    fn reached(&self, taken: &Taken, need: &Need) -> Option<Reached> {
        self.limits.reached(taken, need)
    }
}

fn need(sandbox: &Sandbox, new: bool) -> Need {
    Need {
        cpu_millis: sandbox.cpu_millis,
        memory_mb: sandbox.memory_mb,
        new,
        agent: sandbox.agent.is_some(),
    }
}

#[cfg(test)]
mod tests {
    use swarm_protocol::v1::Machine;

    use super::*;

    #[test]
    fn waits_for_what_is_about_to_stop() {
        let sandbox = |id: &str, wanted: Wanted| Sandbox {
            id: id.into(),
            machine_id: "linux".into(),
            wanted: wanted.into(),
            cpu_millis: 1000,
            memory_mb: 1024,
            ..Default::default()
        };
        let limits = Some(Limits {
            running: Some(1),
            ..Default::default()
        });
        let machines = vec![Machine {
            id: "linux".into(),
            limits,
            network: None,
        }];
        let new = sandbox("new", Wanted::Running);
        let place = |other: Option<Wanted>, busy: bool| {
            let others = other.map(|wanted| sandbox("old", wanted));
            let list = Sandboxes {
                sandboxes: others.into_iter().chain([new.clone()]).collect(),
                machines: machines.clone(),
                limits,
                ..Default::default()
            };
            let old = [("old", Condition::Running)];
            let found = if busy { HashMap::new() } else { old.into() };
            let busy = |id: &str| busy && id == "old";
            Budget::new(&list, &found, busy, &Meter::default()).take(&new, true)
        };
        for busy in [false, true] {
            assert!(matches!(
                place(Some(Wanted::Running), busy),
                Place::Refused(_)
            ));
            assert!(matches!(place(Some(Wanted::Stopped), busy), Place::Wait));
        }
        // One that the server doesn't know.
        assert!(matches!(place(None, false), Place::Wait));
        assert!(matches!(place(None, true), Place::Taken));
    }
}
