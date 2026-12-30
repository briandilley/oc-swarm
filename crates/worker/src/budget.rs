//! Keeps sandboxes within their owner's share and the limits of their machine and this host.
//! The server checks these too, but it can be wrong about what runs here.

use std::collections::{HashMap, HashSet};

use swarm_protocol::{
    capacity::{Need, Reached, Taken, Whose},
    v1::{Limits, Sandbox, Sandboxes, sandbox::Wanted},
};

use crate::{backend::Condition, meter::Meter};

/// What the check of a program for agents may use, which is what a daemon has unless somebody
/// changed that.
pub const CHECK: Need = Need {
    cpu_millis: 1000,
    memory_mb: 1024,
    new: false,
    agent: true,
};

/// What a script that sets up an image may use, if the host's own limits have that much.
const SETUP: Need = Need {
    cpu_millis: 2000,
    memory_mb: 2048,
    new: false,
    agent: true,
};

pub struct Budget {
    host: Share,
    machines: HashMap<String, Share>,
    /// Of each person on a machine, which comes first.
    people: HashMap<(String, String), Share>,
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
        let people = machines.clone().flat_map(|machine| {
            let of = |owner: &str| (machine.id.clone(), owner.to_owned());
            let shares = machine.shares.iter();
            shares.map(move |one| (of(&one.owner_id), share(one.limits)))
        });
        let mut budget = Self {
            host: share(list.limits),
            people: people.collect(),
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
            // Whoever deletes one can use its slot at once, or one that can't be deleted would
            // hold up the next. One that was never finished is made again.
            let exists = is_busy(id) || condition.is_some_and(|one| *one != Condition::Incomplete);
            let has_slot = exists && sandbox.agent.is_none() && sandbox.wanted() != Wanted::Deleted;
            for share in budget.shares(sandbox) {
                for taken in [&mut share.taken, &mut share.staying] {
                    taken.sandboxes += u64::from(has_slot);
                }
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

    /// Counts the check of a program for agents, which only this host knows about. What is about to
    /// start waits for its end.
    pub fn add_check(&mut self) {
        self.host.taken.add(&CHECK);
    }

    /// Takes a place for such a check, if there is one right now.
    pub fn take_check(&mut self) -> bool {
        let fits = self.host.reached(&self.host.taken, &CHECK).is_none();
        if fits {
            self.add_check();
        }
        fits
    }

    /// The same for a script that sets up an image. Returns what it may use.
    pub fn take_setup(&mut self) -> Option<Need> {
        let need = self.setup();
        let fits = self.host.reached(&self.host.taken, &need).is_none();
        fits.then(|| {
            self.add_setup();
            need
        })
    }

    pub fn add_setup(&mut self) {
        let need = self.setup();
        self.host.taken.add(&need);
    }

    fn setup(&self) -> Need {
        let limits = &self.host.limits;
        Need {
            cpu_millis: SETUP.cpu_millis.min(limits.cpu_millis.unwrap_or(u32::MAX)),
            memory_mb: SETUP.memory_mb.min(limits.memory_mb.unwrap_or(u32::MAX)),
            ..SETUP
        }
    }

    /// All that a sandbox has to fit in.
    fn shares(&mut self, sandbox: &Sandbox) -> impl Iterator<Item = &mut Share> {
        let person = self.people.get_mut(&owner(sandbox));
        let machine = self.machines.get_mut(&sandbox.machine_id);
        person.into_iter().chain(machine).chain([&mut self.host])
    }

    /// Takes a place for a sandbox that is about to start.
    pub fn take(&mut self, sandbox: &Sandbox, new: bool) -> Place {
        // Its slot and storage are those of the one before it, which may still be there.
        let new = new && !sandbox.replaces;
        let need = need(sandbox, new);
        let person = self.people.get(&owner(sandbox));
        let machine = self.machines.get(&sandbox.machine_id);
        let shares = [
            (person, Whose::Person),
            (machine, Whose::Machine),
            (Some(&self.host), Whose::Host),
        ];
        let mut wait = false;
        for (share, whose) in shares {
            let Some(share) = share else {
                continue;
            };
            if let Some(reached) = share.reached(&share.staying, &need) {
                return Place::Refused(reached.explain(whose));
            }
            let unsure = new && share.limits.storage_mb.is_some() && !share.measured;
            wait |= unsure || share.reached(&share.taken, &need).is_some();
        }
        if wait {
            return Place::Wait;
        }
        for share in self.shares(sandbox) {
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

fn owner(sandbox: &Sandbox) -> (String, String) {
    (sandbox.machine_id.clone(), sandbox.owner_id.clone())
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
            ..Default::default()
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

    #[test]
    fn a_check_only_takes_what_is_free_and_others_wait_for_its_end() {
        let sandbox = |id: &str| Sandbox {
            id: id.into(),
            wanted: Wanted::Running.into(),
            memory_mb: 1024,
            ..Default::default()
        };
        let budget = |running: &[&str]| {
            let list = Sandboxes {
                sandboxes: running.iter().map(|id| sandbox(id)).collect(),
                limits: Some(Limits {
                    memory_mb: Some(2048),
                    ..Default::default()
                }),
                ..Default::default()
            };
            let found = running.iter().map(|&id| (id, Condition::Running));
            Budget::new(&list, &found.collect(), |_| false, &Meter::default())
        };
        assert!(!budget(&["one", "two"]).take_check());
        let mut some = budget(&["one"]);
        assert!(some.take_check());
        // Not refused, because it only takes a moment.
        assert!(matches!(some.take(&sandbox("two"), false), Place::Wait));
        assert!(!some.take_check());
    }

    #[test]
    fn keeps_each_person_to_their_share() {
        let sandbox = |id: &str, owner: &str, wanted: Wanted| Sandbox {
            id: id.into(),
            owner_id: owner.into(),
            machine_id: "linux".into(),
            wanted: wanted.into(),
            ..Default::default()
        };
        let share = |owner: &str| swarm_protocol::v1::Share {
            owner_id: owner.into(),
            limits: Some(Limits {
                sandboxes: Some(2),
                running: Some(1),
                ..Default::default()
            }),
        };
        // What Riley has, and whether a sandbox that is there may start and a new one be made.
        let place = |has: [(Wanted, Condition); 2], owner: &str, new: bool| {
            let has: Vec<_> = ["one", "two"].into_iter().zip(has).collect();
            let next = sandbox("next", owner, Wanted::Running);
            let known = has.iter();
            let known = known.map(|(id, (wanted, _))| sandbox(id, "riley", *wanted));
            let list = Sandboxes {
                sandboxes: known.chain([next.clone()]).collect(),
                machines: vec![Machine {
                    id: "linux".into(),
                    shares: vec![share("alex"), share("riley")],
                    ..Default::default()
                }],
                ..Default::default()
            };
            let found = has.iter().map(|(id, (_, condition))| (*id, *condition));
            let found = found.collect();
            Budget::new(&list, &found, |_| false, &Meter::default()).take(&next, new)
        };
        let stopped = (Wanted::Stopped, Condition::Stopped);
        let running = (Wanted::Running, Condition::Running);
        let refused = |place: Place, reason: &str| match place {
            Place::Refused(why) => assert!(why.contains(reason), "{why}"),
            _ => panic!("it fits"),
        };
        refused(
            place([stopped, stopped], "riley", true),
            "your sandbox limit",
        );
        refused(
            place([stopped, running], "riley", false),
            "your running sandbox limit",
        );
        let stops = (Wanted::Stopped, Condition::Running);
        assert!(matches!(
            place([stopped, stops], "riley", false),
            Place::Wait
        ));
        // One that takes the place of another only has to wait until that has stopped.
        let again = |has: [(Wanted, Condition); 2]| {
            let has: Vec<_> = ["one", "two"].into_iter().zip(has).collect();
            let known = has.iter();
            let known = known.map(|(id, (wanted, _))| sandbox(id, "riley", *wanted));
            let next = Sandbox {
                replaces: true,
                ..sandbox("next", "riley", Wanted::Running)
            };
            let full = Limits {
                sandboxes: Some(1),
                running: Some(1),
                storage_mb: Some(0),
                ..Default::default()
            };
            let list = Sandboxes {
                sandboxes: known.chain([next.clone()]).collect(),
                machines: vec![Machine {
                    id: "linux".into(),
                    limits: Some(full),
                    shares: vec![swarm_protocol::v1::Share {
                        owner_id: "riley".into(),
                        limits: Some(full),
                    }],
                    ..Default::default()
                }],
                limits: Some(full),
                ..Default::default()
            };
            let found = has.iter().map(|(id, (_, condition))| (*id, *condition));
            Budget::new(&list, &found.collect(), |_| false, &Meter::default()).take(&next, true)
        };
        let goes = (Wanted::Deleted, Condition::Running);
        assert!(matches!(again([stopped, goes]), Place::Wait));
        assert!(matches!(again([stopped, stopped]), Place::Taken));
        refused(again([stopped, running]), "your running sandbox limit");
        for free in [
            place([stopped, stopped], "riley", false),
            place([running, running], "alex", true),
            place(
                [stopped, (Wanted::Deleted, Condition::Stopped)],
                "riley",
                true,
            ),
            place(
                [stopped, (Wanted::Running, Condition::Incomplete)],
                "riley",
                true,
            ),
        ] {
            assert!(matches!(free, Place::Taken));
        }
    }
}
