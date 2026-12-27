//! Keeps this host's sandboxes as the server wants them. The server sends the
//! whole list, so nothing is lost if either side restarts at a bad moment.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::Arc,
    time::Duration,
};

use swarm_protocol::{
    streams::Stream,
    v1::{
        Sandbox, SandboxReport, SandboxReports, Sandboxes, sandbox::Wanted, sandbox_report::Status,
    },
};
use tokio::{
    sync::watch,
    task::JoinSet,
    time::{Instant, sleep},
};
use uuid::Uuid;

use crate::{
    backend::{Backend, Condition, Failure, Found, Spec},
    budget::{Budget, Place},
    links::Links,
    meter::Meter,
    network::Network,
};

/// Notices sandboxes that stopped or vanished by themselves.
const LOOK_EVERY: Duration = Duration::from_secs(5);
const RETRY_AFTER: Duration = Duration::from_secs(30);

pub type Backends = HashMap<&'static str, Arc<dyn Backend>>;

/// Does its work in the background until dropped, whether or not the server is
/// connected.
pub struct Keeper {
    backends: Backends,
    network: Arc<Network>,
    links: Arc<Links>,
    wanted: watch::Sender<Option<Sandboxes>>,
    reports: watch::Receiver<SandboxReports>,
    _work: JoinSet<()>,
}

impl Keeper {
    /// While `locked`, it stops everything and forgets what the server wanted.
    pub fn start(backends: Backends, network: Network, locked: watch::Receiver<bool>) -> Self {
        // Until the server's first list, nothing here is known to be unwanted.
        let (wanted, list) = watch::channel(None);
        let (sender, reports) = watch::channel(SandboxReports::default());
        let mut work = JoinSet::new();
        let meter = Meter::default();
        let network = Arc::new(network);
        let links = Arc::new(Links::new(network.clone()));
        for backend in backends.values() {
            work.spawn(meter.clone().measure(backend.clone()));
        }
        let keep = Work::new(backends.clone(), meter, network.clone(), links.clone());
        work.spawn(keep.keep(wanted.clone(), list, locked, sender));
        Self {
            backends,
            network,
            links,
            wanted,
            reports,
            _work: work,
        }
    }

    pub fn want(&self, list: Sandboxes) {
        self.network.set_policies(&list);
        self.wanted.send_replace(Some(list));
    }

    /// Opens a stream to the helper in one person's running sandbox. Otherwise says
    /// why not, in words to show them.
    pub async fn open(&self, id: &str, owner: &str) -> Result<Stream, String> {
        let backend = {
            let wanted = self.wanted.borrow();
            let mut sandboxes = wanted.iter().flat_map(|list| &list.sandboxes);
            let found = sandboxes.find(|sandbox| sandbox.id == id && sandbox.owner_id == owner);
            let found = found.filter(|sandbox| sandbox.wanted() == Wanted::Running);
            found.map(|sandbox| sandbox.backend.clone())
        };
        // Only reported as running if it really belongs to them.
        let running =
            |report: &SandboxReport| report.id == id && report.status() == Status::Running;
        let running = self.reports.borrow().reports.iter().any(running);
        match backend.and_then(|backend| self.backends.get(backend.as_str())) {
            Some(backend) if running => self.links.open(id, &**backend).await,
            _ => Err("This sandbox isn't running.".into()),
        }
    }

    /// Changes after every look, even if it found nothing new.
    pub fn reports(&self) -> watch::Receiver<SandboxReports> {
        self.reports.clone()
    }
}

struct Work {
    backends: Backends,
    meter: Meter,
    network: Arc<Network>,
    links: Arc<Links>,
    /// Connecting to helpers.
    connecting: JoinSet<()>,
    running: JoinSet<(String, Result<(), Failure>)>,
    /// Sandboxes that `running` is changing right now.
    busy: HashSet<String>,
    states: BTreeMap<String, State>,
}

struct State {
    status: Status,
    problem: String,
    /// What it was wanted to be when it failed, and when to try that again.
    retry: Option<(Wanted, Instant)>,
}

/// What to do about one sandbox.
enum Step {
    None(Status),
    Fail(&'static str),
    Create { replace: bool },
    Start,
    Stop,
    Delete,
}

impl Work {
    fn new(backends: Backends, meter: Meter, network: Arc<Network>, links: Arc<Links>) -> Self {
        Self {
            backends,
            meter,
            network,
            links,
            connecting: JoinSet::new(),
            running: JoinSet::new(),
            busy: HashSet::new(),
            states: BTreeMap::new(),
        }
    }

    async fn keep(
        mut self,
        forget: watch::Sender<Option<Sandboxes>>,
        mut list: watch::Receiver<Option<Sandboxes>>,
        mut locked: watch::Receiver<bool>,
        reports: watch::Sender<SandboxReports>,
    ) {
        let mut stopping = false;
        locked.mark_changed();
        loop {
            tokio::select! {
                biased;
                changed = locked.changed() => if changed.is_err() { return },
                changed = list.changed() => if changed.is_err() { return },
                Some(done) = self.running.join_next() => {
                    if let Ok((id, result)) = done {
                        self.finished(&id, result, &list.borrow());
                    }
                }
                () = sleep(LOOK_EVERY) => {}
            }
            if *locked.borrow_and_update() {
                // It is out of date by the time the host unlocks.
                forget.send_if_modified(|wanted| wanted.take().is_some());
                if !stopping {
                    self.interrupt().await;
                }
                stopping = true;
                self.stop_all().await;
                reports.send_replace(SandboxReports::default());
                continue;
            }
            stopping = false;
            let Some(mut wanted) = list.borrow_and_update().clone() else {
                continue;
            };
            wanted
                .sandboxes
                .retain(|sandbox| Uuid::parse_str(&sandbox.id).is_ok());
            let backends = wanted.sandboxes.iter();
            let backends = backends.map(|sandbox| (sandbox.id.clone(), sandbox.backend.clone()));
            let backends = backends.collect();
            self.look(wanted).await;
            self.connect_running(&backends);
            reports.send_replace(self.report());
        }
    }

    /// Drops everything it was doing, such as downloading an image.
    async fn interrupt(&mut self) {
        self.links.keep_only(&HashSet::new());
        self.connecting.shutdown().await;
        self.running.shutdown().await;
        self.busy.clear();
    }

    /// Keeps their files. Tries again at the next look if something goes wrong.
    async fn stop_all(&mut self) {
        self.states.clear();
        for backend in self.backends.clone().into_values() {
            let found = match backend.list().await {
                Ok(found) => found,
                Err(failure) => {
                    let problem = describe(&failure);
                    tracing::error!(problem, "can't stop sandboxes while locked");
                    continue;
                }
            };
            for Found { id, condition, .. } in found {
                if condition == Condition::Running && self.busy.insert(id.clone()) {
                    tracing::info!(sandbox = id, "stopping a sandbox while locked");
                    let backend = backend.clone();
                    self.running.spawn(async move {
                        let result = backend.stop(&id).await;
                        (id, result)
                    });
                }
            }
        }
    }

    /// Stays connected to every running sandbox, and to no others.
    fn connect_running(&mut self, backends: &HashMap<String, String>) {
        while self.connecting.try_join_next().is_some() {}
        let running = self.states.iter();
        let running = running.filter(|(_, state)| state.status == Status::Running);
        let running: HashSet<_> = running.map(|(id, _)| id.clone()).collect();
        self.links.keep_only(&running);
        for id in running {
            let backend = backends.get(&id);
            let backend = backend.and_then(|name| self.backends.get(name.as_str()));
            if let Some(backend) = backend.cloned()
                && !self.links.is_connected(&id)
            {
                let links = self.links.clone();
                self.connecting.spawn(async move {
                    if let Err(problem) = links.connect(&id, &*backend).await {
                        tracing::warn!(sandbox = id, problem, "can't connect to a sandbox");
                    }
                });
            }
        }
    }

    fn finished(&mut self, id: &str, result: Result<(), Failure>, list: &Option<Sandboxes>) {
        self.busy.remove(id);
        let Err(failure) = result else {
            return;
        };
        let mut sandboxes = list.iter().flat_map(|list| &list.sandboxes);
        let wanted = sandboxes.find(|sandbox| sandbox.id == id);
        let wanted = wanted.map_or(Wanted::Unspecified, Sandbox::wanted);
        self.fail(id, describe(&failure), wanted);
    }

    fn fail(&mut self, id: &str, problem: String, wanted: Wanted) {
        let state = State {
            status: Status::Failed,
            problem,
            retry: Some((wanted, Instant::now() + RETRY_AFTER)),
        };
        self.states.insert(id.into(), state);
    }

    fn set(&mut self, id: &str, status: Status) {
        let state = State {
            status,
            problem: String::new(),
            retry: None,
        };
        self.states.insert(id.into(), state);
    }

    /// Compares what exists with what is wanted, and starts closing the gap.
    async fn look(&mut self, wanted: Sandboxes) {
        let known: HashSet<_> = wanted
            .sandboxes
            .iter()
            .map(|sandbox| sandbox.id.clone())
            .collect();
        self.states.retain(|id, _| known.contains(id));

        let mut lists = HashMap::new();
        for (name, backend) in self.backends.clone() {
            lists.insert(name, (backend.list().await, backend));
        }
        let found = lists.values().filter_map(|(list, _)| list.as_ref().ok());
        let found: HashMap<_, _> = found
            .flatten()
            .map(|found| (found.id.as_str(), found.condition))
            .collect();
        let mut budget = Budget::new(&wanted, &found, &self.busy, &self.meter);
        for sandbox in wanted.sandboxes {
            if self.busy.contains(&sandbox.id) {
                continue;
            }
            let (found, backend) = match lists.get(sandbox.backend.as_str()) {
                Some((Ok(found), backend)) => (found, backend.clone()),
                Some((Err(failure), _)) => {
                    let problem = describe(failure);
                    self.fail(&sandbox.id, problem, sandbox.wanted());
                    // Look again as soon as the backend answers.
                    if let Some(state) = self.states.get_mut(&sandbox.id) {
                        state.retry = None;
                    }
                    continue;
                }
                None => {
                    let problem = "This host's worker can't make this kind of sandbox.";
                    self.fail(&sandbox.id, problem.into(), sandbox.wanted());
                    continue;
                }
            };
            let found = found.iter().find(|found| found.id == sandbox.id);
            self.take(next_step(&sandbox, found), sandbox, backend, &mut budget);
        }
        for (name, (found, backend)) in lists {
            let Ok(found) = found else {
                continue;
            };
            for left in found {
                if !known.contains(&left.id) && self.busy.insert(left.id.clone()) {
                    tracing::info!(sandbox = left.id, name, "removing an unknown sandbox");
                    let backend = backend.clone();
                    self.running.spawn(async move {
                        let result = backend.delete(&left.id).await;
                        (left.id, result)
                    });
                }
            }
        }
    }

    fn take(
        &mut self,
        step: Step,
        sandbox: Sandbox,
        backend: Arc<dyn Backend>,
        budget: &mut Budget,
    ) {
        let (id, wanted) = (sandbox.id.clone(), sandbox.wanted());
        match step {
            Step::None(status) => return self.set(&id, status),
            Step::Fail(problem) => return self.fail(&id, problem.into(), wanted),
            _ => {}
        }
        // Don't repeat something that just failed, unless something else is wanted now.
        let retry = self.states.get(&id).and_then(|state| state.retry);
        if retry.is_some_and(|(failed, at)| failed == wanted && Instant::now() < at) {
            return;
        }
        if let Step::Create { .. } | Step::Start = step {
            match budget.take(&sandbox, matches!(step, Step::Create { .. })) {
                Place::Taken => {}
                Place::Wait => return self.set(&id, Status::Preparing),
                Place::Refused(problem) => {
                    self.fail(&id, problem, wanted);
                    // It starts as soon as there is room.
                    if let Some(state) = self.states.get_mut(&id) {
                        state.retry = None;
                    }
                    return;
                }
            }
        }
        self.set(&id, Status::Preparing);
        self.busy.insert(id.clone());
        self.running.spawn(async move {
            let result = async {
                match step {
                    Step::Create { replace } => {
                        if replace {
                            backend.delete(&id).await?;
                        }
                        let spec = Spec {
                            id: sandbox.id,
                            owner: sandbox.owner_id,
                            machine: sandbox.machine_id,
                            image: sandbox.image,
                            cpu_millis: sandbox.cpu_millis,
                            memory_mb: sandbox.memory_mb,
                        };
                        backend.create(&spec).await
                    }
                    Step::Start => backend.start(&id).await,
                    Step::Stop => backend.stop(&id).await,
                    Step::Delete => backend.delete(&id).await,
                    Step::None(_) | Step::Fail(_) => Ok(()),
                }
            };
            let result = result.await;
            (id, result)
        });
    }

    fn report(&self) -> SandboxReports {
        let describe = |(id, state): (&String, &State)| SandboxReport {
            id: id.clone(),
            status: state.status.into(),
            problem: state.problem.clone(),
            usage: self.meter.latest(id),
            refused: self.network.refused(id),
        };
        SandboxReports {
            reports: self.states.iter().map(describe).collect(),
        }
    }
}

fn next_step(sandbox: &Sandbox, found: Option<&Found>) -> Step {
    // Checked here as well, so a mistake in the server can't mix people up.
    if found
        .is_some_and(|found| found.owner != sandbox.owner_id || found.machine != sandbox.machine_id)
    {
        return Step::Fail("This sandbox belongs to someone else.");
    }
    let condition = found.map(|found| found.condition);
    match (sandbox.wanted(), condition) {
        (Wanted::Deleted, None) => Step::None(Status::Gone),
        (Wanted::Deleted, Some(_)) => Step::Delete,
        (_, None) if sandbox.has_run => {
            Step::Fail("This sandbox is gone from its host, along with its files. Delete it here.")
        }
        (Wanted::Running, None) => Step::Create { replace: false },
        (Wanted::Running, Some(Condition::Incomplete)) => Step::Create { replace: true },
        (Wanted::Running, Some(Condition::Stopped)) => Step::Start,
        (Wanted::Running, Some(Condition::Running)) => Step::None(Status::Running),
        (_, Some(Condition::Running)) => Step::Stop,
        (_, _) => Step::None(Status::Stopped),
    }
}

pub fn describe(failure: &Failure) -> String {
    match failure {
        Failure::Explained(problem) => problem.clone(),
        Failure::Unexpected(error) => {
            tracing::error!(error = format!("{error:#}"), "a sandbox failed");
            "Something went wrong on the host. Its worker's log says more.".into()
        }
    }
}
