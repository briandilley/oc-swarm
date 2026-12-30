//! Images that this host sets up for new sandboxes: an administrator's script runs once in an image, and
//! the result is what sandboxes are made from. Results are images with labels that say all there is to
//! know, so nothing is lost if the worker ends at any moment. See ADR 0072.

use std::{
    collections::HashMap,
    sync::{Arc, PoisonError, RwLock},
    time::Duration,
};

use swarm_protocol::{
    capacity::Need,
    v1::{HostSetups, NetworkKind, Sandboxes, Setup, SetupResult, SetupState, setup_state::State},
};
use tokio::{
    sync::{Notify, watch},
    time::{Instant, sleep},
};

use crate::{
    backend::{Backend, Failure, MadeFrom, Order, Outcome, Prepared, Problems, Stage},
    network::Network,
};

/// Finds results that Docker finished or lost by itself.
const LOOK_EVERY: Duration = Duration::from_secs(60);
/// An image without a script can go away or change by somebody's hand.
const LOOK_AT_IMAGES_EVERY: Duration = Duration::from_secs(60 * 60);
/// After trouble that has nothing to do with a script, such as a download that failed. Twice as long after
/// each time, up to the second one.
const PAUSES: (Duration, Duration) = (Duration::from_secs(60), Duration::from_secs(30 * 60));

/// Of all scripts together, in bytes. A larger message than the server takes would end the connection.
const LONGEST_OUTPUTS: usize = 256 * 1024;

pub const NO_ROOM: &str =
    "It waits for sandboxes to stop, because there is no room on this host now.";
pub const NO_CONTAINERS: &str = "This host can't run containers right now, which this needs.";
const NOT_YET: &str = "This host is setting up the image for new sandboxes here, which can take several \
     minutes. This one starts right after that.";
const NOT_NOW: &str = "This host can't set up the image for new sandboxes here right now, such as because \
     other sandboxes use all its room. This one starts once that is done.";
const GONE: &str = "An administrator changed how this machine makes sandboxes before this one was ready. \
     Reset it, or delete it and create another.";
const FAILED: &str = "This host couldn't set up the image for new sandboxes here. An administrator can \
     see why on the machine's page.";

/// The checksum of a backend, an image and a script, which is also the name of what comes out.
pub type Sum = [u8; 32];

/// What a sandbox that waits for its image does next.
#[derive(Debug, PartialEq)]
pub enum Next {
    /// It is made from this image.
    Make(String, MadeFrom),
    /// Why it isn't there yet, in words for the sandbox's owner.
    Wait(&'static str),
    Fail(&'static str),
}

pub struct Setups {
    known: watch::Sender<Known>,
    /// There may be new results, or some that nobody needs any more.
    look: Notify,
    problems: Problems,
    /// What needs which image right now, so that nothing deletes it a moment before.
    starting: RwLock<HashMap<String, String>>,
}

#[derive(Default)]
struct Known {
    /// Whether the server's latest list says anything about this. If not, nothing is set up or deleted.
    told: bool,
    /// Whether this host has looked at the results that it has.
    looked: bool,
    all: Vec<One>,
    /// By machine, the last setup that worked.
    earlier: HashMap<String, Sum>,
    disk_bytes: u64,
}

#[derive(Clone, PartialEq)]
struct One {
    sum: Sum,
    wanted: Setup,
    step: Step,
    /// The `asked` that this step is about.
    asked: i64,
    problem: String,
    output: String,
    result: Option<Prepared>,
    /// When something went wrong that may work later, and how long to wait after that.
    pause: Option<(Instant, Duration)>,
    /// When it last looked at an image without a script.
    looked_at: Option<Instant>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Step {
    Waiting,
    Working(Stage),
    Ready,
    Failed,
}

impl One {
    fn new(wanted: &Setup) -> Option<Self> {
        Some(Self {
            sum: wanted.sha256.as_slice().try_into().ok()?,
            wanted: wanted.clone(),
            step: Step::Waiting,
            asked: wanted.asked,
            problem: String::new(),
            output: String::new(),
            result: None,
            pause: None,
            looked_at: None,
        })
    }

    fn is_plain(&self) -> bool {
        self.wanted.script.is_empty()
    }

    /// Whether to do it now.
    fn is_due(&self) -> bool {
        if self.wanted.only_keep || matches!(self.step, Step::Working(_)) {
            return false;
        }
        let again = LOOK_AT_IMAGES_EVERY;
        let is_old = self.looked_at.is_none_or(|at| at.elapsed() >= again);
        let is_over = |(since, pause): (Instant, Duration)| since.elapsed() >= pause;
        if self.step == Step::Failed && self.asked == self.wanted.asked {
            // A script that failed would fail again.
            return self.pause.map_or(self.is_plain() && is_old, is_over);
        }
        self.result
            .as_ref()
            .is_none_or(|result| result.asked < self.wanted.asked)
            || self.is_plain() && is_old
    }

    /// What it is after a try, or before one.
    fn settle(&mut self) {
        self.step = match &self.result {
            Some(result) if result.asked >= self.wanted.asked => Step::Ready,
            _ => Step::Waiting,
        };
        self.asked = self.wanted.asked;
        self.problem = String::new();
        self.output = String::new();
    }

    fn state(&self) -> SetupState {
        let state = match self.step {
            Step::Waiting => State::Waiting,
            Step::Working(Stage::Downloading) => State::Downloading,
            Step::Working(Stage::Running) => State::Running,
            Step::Working(Stage::Saving) => State::Saving,
            Step::Ready => State::Ready,
            Step::Failed => State::Failed,
        };
        let describe = |result: &Prepared| SetupResult {
            asked: result.asked,
            made_at: result.made_at,
            seconds: result.seconds,
            size_bytes: result.size_bytes,
            missing: result.missing.clone(),
        };
        SetupState {
            sha256: self.sum.into(),
            state: state.into(),
            asked: self.asked,
            problem: self.problem.clone(),
            output: self.output.clone(),
            result: self.result.as_ref().map(describe),
        }
    }
}

impl Known {
    fn find(&self, sum: &[u8]) -> Option<&One> {
        self.all.iter().find(|one| one.sum == sum)
    }
}

impl Setups {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            known: watch::Sender::new(Known::default()),
            look: Notify::new(),
            problems: Problems::default(),
            starting: RwLock::default(),
        })
    }

    pub fn want(&self, list: &Sandboxes) {
        let earlier = list.machines.iter().filter_map(|machine| {
            let sum = machine.earlier_setup.as_ref()?.as_slice().try_into().ok()?;
            Some((machine.id.clone(), sum))
        });
        let earlier = earlier.collect();
        let changed = self.known.send_if_modified(|known| {
            let told = list.setups.is_some();
            let mut changed = known.told != told || known.earlier != earlier;
            known.told = told;
            known.earlier = earlier;
            if let Some(list) = &list.setups {
                let mut new: Vec<One> = Vec::new();
                for next in list.setups.iter().filter_map(One::new) {
                    if new.iter().all(|one| one.sum != next.sum) {
                        new.push(match known.find(&next.sum) {
                            Some(before) => merge(before, next),
                            None => next,
                        });
                    }
                }
                changed |= known.all != new;
                known.all = new;
            }
            changed
        });
        if changed {
            self.look.notify_one();
        }
    }

    /// Changes along with [`Self::report`], and with what [`Self::next_for`] says.
    pub fn changes(&self) -> watch::Receiver<impl Sized + use<>> {
        self.known.subscribe()
    }

    /// What the server hears about all this.
    pub fn report(&self) -> HostSetups {
        let known = self.known.borrow();
        // Until then, nobody knows what is ready.
        let all = known.all.iter().filter(|_| known.looked);
        // Those that are only kept have nothing to say if there is nothing.
        let all = all.filter(|one| !one.wanted.only_keep || one.result.is_some());
        let mut left = LONGEST_OUTPUTS;
        let shorter = |mut state: SetupState| {
            match left.checked_sub(state.output.len()) {
                Some(rest) => left = rest,
                None => state.output.clear(),
            }
            state
        };
        HostSetups {
            states: all.map(One::state).map(shorter).collect(),
            disk_bytes: known.disk_bytes,
        }
    }

    /// What a new sandbox of this machine does.
    pub fn next_for(&self, machine: &str, setup: &[u8]) -> Next {
        let known = self.known.borrow();
        if !known.told || !known.looked {
            return Next::Wait(NOT_YET);
        }
        let Some(one) = known.find(setup) else {
            return Next::Fail(GONE);
        };
        if let Some(result) = &one.result {
            return Next::Make(result.id.clone(), MadeFrom::Setup);
        }
        if one.step != Step::Failed {
            let has_to_wait = one.step == Step::Waiting && !one.problem.is_empty();
            return Next::Wait(if has_to_wait { NOT_NOW } else { NOT_YET });
        }
        let earlier = known.earlier.get(machine).and_then(|sum| known.find(sum));
        match earlier {
            Some(One {
                result: Some(result),
                ..
            }) => Next::Make(result.id.clone(), MadeFrom::EarlierSetup),
            // The image is the same whether somebody looked at it or not.
            Some(one) if one.is_plain() => {
                Next::Make(one.wanted.image.clone(), MadeFrom::EarlierSetup)
            }
            _ => Next::Fail(FAILED),
        }
    }

    /// Keeps an image for a sandbox that is made from it now.
    pub fn starts_from(self: &Arc<Self>, sandbox: &str, image: &str) -> Starting {
        let mut starting = self
            .starting
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        starting.insert(sandbox.into(), image.into());
        Starting(self.clone(), sandbox.into())
    }

    /// The one to do next, and its backend. Those that somebody's new sandboxes wait for come first,
    /// because the server sorts them like that.
    pub fn to_do(&self) -> Option<(Sum, String)> {
        let known = self.known.borrow();
        let mut all = known.all.iter().filter(|_| known.told && known.looked);
        let next = all.find(|one| one.is_due())?;
        Some((next.sum, next.wanted.backend.clone()))
    }

    /// Whether what runs is still wanted, with the same network. One that had the normal network has to
    /// end as soon as a machine wants the proxy.
    pub fn wants(&self, sum: &Sum, network: NetworkKind) -> bool {
        let known = self.known.borrow();
        let one = known.find(sum);
        one.is_some_and(|one| !one.wanted.only_keep && one.wanted.network() == network)
    }

    pub fn network_of(&self, sum: &Sum) -> NetworkKind {
        let known = self.known.borrow();
        known
            .find(sum)
            .map_or(NetworkKind::Proxy, |one| one.wanted.network())
    }

    /// Says why nothing happens yet.
    pub fn has_to_wait(&self, sum: &Sum, problem: &str) {
        self.set(sum, |one| {
            if one.step != Step::Failed {
                one.problem = problem.into();
            }
        });
    }

    /// Sets up one image. If this is dropped, it begins again.
    pub async fn set_up(
        self: Arc<Self>,
        sum: Sum,
        may_use: Need,
        backend: Arc<dyn Backend>,
        network: Arc<Network>,
    ) {
        let one = self.known.borrow().find(&sum).cloned();
        let Some(One { wanted, result, .. }) = one else {
            return;
        };
        let is_plain = wanted.script.is_empty();
        let known = result.as_ref().filter(|_| is_plain);
        let order = Order {
            name: name_of(&sum),
            network: wanted.network(),
            asked: wanted.asked,
            // For an image without a script, only while somebody just asked for it. Otherwise each start of
            // the worker would bring another one.
            newest: match (&result, is_plain) {
                (Some(result), _) => result.asked < wanted.asked,
                (None, true) => false,
                (None, false) => wanted.asked > 0,
            },
            known: known.map(|result| result.id.clone()),
            image: wanted.image,
            script: wanted.script,
            cpu_millis: may_use.cpu_millis,
            memory_mb: may_use.memory_mb,
        };
        let _reset = Reset(&self, sum);
        // Only a look, which nobody has to see.
        if order.known.is_none() || order.newest {
            self.set(&sum, |one| {
                one.settle();
                one.asked = order.asked;
                one.step = Step::Working(match is_plain {
                    true => Stage::Downloading,
                    false => Stage::Running,
                });
            });
        }
        let tell = |stage| self.set(&sum, |one| one.step = Step::Working(stage));
        let outcome = backend.set_up(&order, &network, &tell).await;
        self.problems
            .note(format!("setting up the image {}", order.image), &outcome);
        self.set(&sum, |one| {
            one.looked_at = Some(Instant::now());
            match outcome {
                Ok(Outcome::Same) => {
                    if let Some(result) = &mut one.result {
                        result.asked = order.asked;
                    }
                    one.pause = None;
                    one.settle();
                }
                Ok(Outcome::Ready(result)) => {
                    one.result = Some(result);
                    one.pause = None;
                    one.settle();
                }
                Ok(Outcome::Failed { problem, output }) => {
                    one.pause = None;
                    one.fail(order.asked, problem, output);
                }
                Err(failure) => {
                    let (shortest, longest) = PAUSES;
                    let pause = one.pause.map_or(shortest, |(_, last)| last * 2);
                    one.pause = Some((Instant::now(), pause.min(longest)));
                    one.fail(order.asked, failure.describe(), String::new());
                }
            }
        });
        self.look.notify_one();
    }

    /// Changes what is known about one that is still wanted.
    fn set(&self, sum: &Sum, change: impl FnOnce(&mut One)) {
        self.known.send_if_modified(|known| {
            let Some(one) = known.all.iter_mut().find(|one| one.sum == *sum) else {
                return false;
            };
            let before = one.clone();
            change(one);
            *one != before
        });
    }

    /// Finds results, and deletes those that nobody needs. Has to run in the background.
    pub async fn keep(self: Arc<Self>, backends: Vec<Arc<dyn Backend>>) {
        loop {
            let found = self.look_at(&backends).await;
            self.problems
                .note("looking at images for sandboxes".into(), &found);
            let pause = match found {
                Ok(()) => LOOK_EVERY,
                Err(_) => LOOK_EVERY / 10,
            };
            tokio::select! {
                () = self.look.notified() => {}
                () = sleep(pause) => {}
            }
        }
    }

    async fn look_at(&self, backends: &[Arc<dyn Backend>]) -> Result<(), Failure> {
        let id_of = |one: &One| one.result.as_ref().map(|result| result.id.clone());
        let before: HashMap<Sum, Option<String>> = {
            let known = self.known.borrow();
            known.all.iter().map(|one| (one.sum, id_of(one))).collect()
        };
        let mut disk_bytes = 0;
        let mut found = Vec::new();
        for backend in backends {
            for result in backend.results().await? {
                disk_bytes += result.added_bytes;
                found.push((result, backend));
            }
        }
        // The newest first.
        found.sort_by_key(|(result, _)| std::cmp::Reverse((result.asked, result.made_at)));
        let mut unused = Vec::new();
        self.known.send_if_modified(|known| {
            let last = (known.looked, known.disk_bytes, known.all.clone());
            for one in known.all.iter_mut().filter(|one| !one.is_plain()) {
                // It got a result since this began to look.
                if before
                    .get(&one.sum)
                    .is_some_and(|before| *before != id_of(one))
                {
                    continue;
                }
                let name = name_of(&one.sum);
                let newest = found.iter().find(|(result, _)| result.name == name);
                one.result = newest.map(|(result, _)| Prepared {
                    // That changes without anything to do about it.
                    in_use: false,
                    ..result.clone()
                });
                if matches!(one.step, Step::Waiting | Step::Ready) {
                    let problem = std::mem::take(&mut one.problem);
                    one.settle();
                    if one.step == Step::Waiting {
                        one.problem = problem;
                    }
                }
            }
            known.looked = true;
            if known.told {
                let kept: Vec<_> = known
                    .all
                    .iter()
                    .filter_map(|one| one.result.as_ref())
                    .collect();
                let is_kept = |id: &str| kept.iter().any(|result| result.id == id);
                let all = found
                    .iter()
                    .filter(|(result, _)| !result.in_use && !is_kept(&result.id));
                unused.extend(all.map(|(result, backend)| (result.clone(), *backend)));
            }
            known.disk_bytes = disk_bytes;
            last != (known.looked, known.disk_bytes, known.all.clone())
        });
        let mut freed = 0;
        for (result, backend) in unused {
            let is_starting = {
                let starting = self.starting.read().unwrap_or_else(PoisonError::into_inner);
                starting.values().any(|image| *image == result.id)
            };
            if is_starting {
                continue;
            }
            tracing::info!(
                setup = result.name,
                "deleting an image that no machine needs"
            );
            // One that can't go is no reason to keep the others.
            let removed = backend.remove_result(&result).await;
            self.problems
                .note(format!("deleting the image {}", result.id), &removed);
            if removed.is_ok() {
                freed += result.added_bytes;
            }
        }
        if freed > 0 {
            self.known
                .send_modify(|known| known.disk_bytes = disk_bytes - freed);
        }
        Ok(())
    }
}

impl One {
    fn fail(&mut self, asked: i64, problem: String, output: String) {
        // Somebody has asked for it again meanwhile.
        if asked < self.wanted.asked {
            return self.settle();
        }
        self.step = Step::Failed;
        (self.problem, self.output) = (problem, output);
    }
}

fn name_of(sum: &Sum) -> String {
    sum.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// What is known stays, unless somebody asked to do it again.
fn merge(before: &One, next: One) -> One {
    let mut new = One {
        wanted: next.wanted,
        ..before.clone()
    };
    let is_working = matches!(new.step, Step::Working(_));
    if before.wanted.asked != new.wanted.asked && !is_working {
        new.pause = None;
        new.settle();
    }
    new
}

/// See [`Setups::starts_from`].
pub struct Starting(Arc<Setups>, String);

impl Drop for Starting {
    fn drop(&mut self) {
        let mut starting = self
            .0
            .starting
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        starting.remove(&self.1);
    }
}

/// Lets it begin again if it was interrupted.
struct Reset<'a>(&'a Setups, Sum);

impl Drop for Reset<'_> {
    fn drop(&mut self) {
        self.0.set(&self.1, |one| {
            if let Step::Working(_) = one.step {
                one.settle();
            }
        });
    }
}
