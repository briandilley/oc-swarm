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
    links::Links,
    meter::Meter,
};

/// Notices sandboxes that stopped or vanished by themselves.
const LOOK_EVERY: Duration = Duration::from_secs(5);
const RETRY_AFTER: Duration = Duration::from_secs(30);

pub type Backends = HashMap<&'static str, Arc<dyn Backend>>;

/// Does its work in the background until dropped, whether or not the server is
/// connected.
pub struct Keeper {
    backends: Backends,
    links: Arc<Links>,
    wanted: watch::Sender<Option<Sandboxes>>,
    reports: watch::Receiver<SandboxReports>,
    _work: JoinSet<()>,
}

impl Keeper {
    pub fn start(backends: Backends) -> Self {
        // Until the server's first list, nothing here is known to be unwanted.
        let (wanted, list) = watch::channel(None);
        let (sender, reports) = watch::channel(SandboxReports::default());
        let mut work = JoinSet::new();
        let meter = Meter::default();
        let links = Arc::new(Links::default());
        for backend in backends.values() {
            work.spawn(meter.clone().measure(backend.clone()));
        }
        work.spawn(Work::new(backends.clone(), meter, links.clone()).keep(list, sender));
        Self {
            backends,
            links,
            wanted,
            reports,
            _work: work,
        }
    }

    pub fn want(&self, list: Sandboxes) {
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
    links: Arc<Links>,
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
    fn new(backends: Backends, meter: Meter, links: Arc<Links>) -> Self {
        Self {
            backends,
            meter,
            links,
            running: JoinSet::new(),
            busy: HashSet::new(),
            states: BTreeMap::new(),
        }
    }

    async fn keep(
        mut self,
        mut list: watch::Receiver<Option<Sandboxes>>,
        reports: watch::Sender<SandboxReports>,
    ) {
        loop {
            tokio::select! {
                changed = list.changed() => if changed.is_err() { return },
                Some(done) = self.running.join_next() => {
                    if let Ok((id, result)) = done {
                        self.finished(&id, result, &list.borrow());
                    }
                }
                () = sleep(LOOK_EVERY) => {}
            }
            let Some(wanted) = list.borrow_and_update().clone() else {
                continue;
            };
            self.look(wanted.sandboxes).await;
            let running = self.states.iter();
            let running = running.filter(|(_, state)| state.status == Status::Running);
            let running = running.map(|(id, _)| id.clone()).collect();
            self.links.keep_only(&running);
            reports.send_replace(self.report());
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
    async fn look(&mut self, mut wanted: Vec<Sandbox>) {
        wanted.retain(|sandbox| Uuid::parse_str(&sandbox.id).is_ok());
        let known: HashSet<_> = wanted.iter().map(|sandbox| sandbox.id.clone()).collect();
        self.states.retain(|id, _| known.contains(id));

        let mut lists = HashMap::new();
        for (name, backend) in self.backends.clone() {
            lists.insert(name, (backend.list().await, backend));
        }
        for sandbox in wanted {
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
            self.take(next_step(&sandbox, found), sandbox, backend);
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

    fn take(&mut self, step: Step, sandbox: Sandbox, backend: Arc<dyn Backend>) {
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
