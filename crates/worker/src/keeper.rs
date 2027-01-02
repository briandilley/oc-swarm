//! Keeps this host's sandboxes as the server wants them. The server sends the
//! whole list, so nothing is lost if either side restarts at a bad moment.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::Arc,
    time::Duration,
};

use futures_util::future::join_all;
use prost::Message;
use swarm_protocol::{
    LARGEST_MESSAGE,
    streams::{Opener, Stream},
    v1::{
        ClaudeCode, ClaudeSignIn, Kept, NetworkKind, Sandbox, SandboxReport, SandboxReports,
        Sandboxes, claude_sign_in, sandbox::Wanted, sandbox_report::Status,
    },
};
use tokio::{
    sync::watch,
    task::{AbortHandle, JoinSet},
    time::{Instant, sleep, timeout},
};
use uuid::Uuid;

use crate::{
    agents::{self, Program},
    backend::{Backend, Condition, Failure, Found, MadeFrom, Problems, Spec},
    budget::{Budget, Place},
    claude::Claude,
    links::{Authors, Links, NOT_RUNNING, Running, has_to_close},
    meter::Meter,
    network::Network,
    programs::{self, AgentPrograms, Sum},
    setups::{self, Next, Setups},
};

/// Notices sandboxes that stopped or vanished by themselves.
const LOOK_EVERY: Duration = Duration::from_secs(5);
const RETRY_AFTER: Duration = Duration::from_secs(30);
/// Longer than any backend's own limit, which can say more about what is wrong.
const LIST_TIMEOUT: Duration = Duration::from_secs(25);
/// Docker may never answer about one container.
const LONGEST_RESIZE: Duration = Duration::from_secs(20);
/// Most sandboxes have saved their files long before this.
const USUAL_STOP: Duration = Duration::from_secs(3);
/// How long a container takes until this notices that it runs.
const LONGEST_START: Duration = Duration::from_secs(15);
const LOOK_AGAIN_AFTER: Duration = Duration::from_millis(200);
const STILL_SAVING: &str =
    "It is still saving its files. That can take a few minutes if there is much to save.";

const NO_NETWORK_CHOSEN: &str = "An administrator hasn't chosen this machine's network yet.";

/// Also true for machines whose sandboxes are made in another way, unless their agents run in accounts.
const NEEDS_CONTAINERS: &str =
    "This machine's host has to be able to run containers, because agents use one.";

/// No program can run for a daemon, see `AgentPrograms::is_stuck`. Only administrators hear why,
/// because that is about programs.
const STUCK: &str = "Your agent can't start on this host. An administrator has to look at it. Your \
    conversations are still there.";

const NO_CONTAINERS: &str =
    "This host can't run containers, which it needs to try a program for agents.";

pub type Backends = HashMap<&'static str, Arc<dyn Backend>>;

/// What each backend has, or why it can't say.
type Lists = HashMap<&'static str, (Result<Vec<Found>, Failure>, Arc<dyn Backend>)>;

/// Does its work in the background until dropped, whether or not the server is
/// connected.
pub struct Keeper {
    network: Arc<Network>,
    links: Arc<Links>,
    backends: Backends,
    claude: Arc<Claude>,
    programs: Arc<AgentPrograms>,
    setups: Arc<Setups>,
    wanted: watch::Sender<Option<Sandboxes>>,
    reports: watch::Receiver<SandboxReports>,
    _work: JoinSet<()>,
}

impl Keeper {
    /// While `locked`, it stops everything and forgets what the server wanted.
    pub fn start(
        backends: Backends,
        network: Network,
        locked: watch::Receiver<bool>,
        daemon: Program,
    ) -> Self {
        // Until the server's first list, nothing here is known to be unwanted.
        let (wanted, list) = watch::channel(None);
        let (sender, reports) = watch::channel(SandboxReports::default());
        let (found, running) = watch::channel(HashMap::new());
        let mut work = JoinSet::new();
        let meter = Meter::default();
        let network = Arc::new(network);
        let links = Arc::new(Links::new(network.clone(), running));
        for (name, backend) in &backends {
            work.spawn(meter.clone().measure(name, backend.clone()));
        }
        let claude = daemon.claude.clone();
        work.spawn(claude.clone().keep());
        let programs = daemon.sent.clone();
        work.spawn(programs.clone().keep(links.clone()));
        let setups = Setups::new();
        let containers = backends.values().filter(|one| one.about().containers);
        work.spawn(setups.clone().keep(containers.cloned().collect()));
        let keep = Work::new(
            backends.clone(),
            meter,
            network.clone(),
            links.clone(),
            found,
            daemon,
            setups.clone(),
        );
        work.spawn(keep.keep(wanted.clone(), list, locked, sender));
        Self {
            network,
            links,
            backends,
            claude,
            programs,
            setups,
            wanted,
            reports,
            _work: work,
        }
    }

    pub fn want(&self, list: Sandboxes) {
        self.network.set_policies(&list);
        // At once, because looking at what runs can take a while.
        let networks = networks(&list);
        let chosen = list.sandboxes.iter();
        let chosen = chosen.map(|one| (one.id.clone(), network_for(one, &networks)));
        self.links.set_networks(chosen.collect());
        self.claude.want(&list, |daemon| {
            let name = runs_through(&self.backends, daemon)?;
            self.backends[name].about().agents
        });
        self.programs.want(&list);
        self.setups.want(&list);
        self.wanted.send_replace(Some(list));
    }

    /// Opens a stream to the helper in one person's running sandbox. Otherwise says
    /// why not, in words to show them.
    pub async fn open(&self, id: &str, owner: &str) -> Result<Stream, String> {
        self.check(id, owner, false)?;
        self.links.open(id).await
    }

    /// Opens a connection to one person's agent daemon.
    pub async fn open_agent(&self, id: &str, owner: &str) -> Result<Stream, String> {
        self.check(id, owner, true)?;
        agents::connect(&self.links, id).await
    }

    /// Asks for something about signing in to Claude next to one person's agent daemon. The
    /// answer and what follows come through the stream.
    pub async fn sign_in_to_claude(
        &self,
        id: &str,
        owner: &str,
        asked: ClaudeSignIn,
    ) -> Result<Stream, String> {
        if let Some(claude_sign_in::Body::Start(_)) = asked.body {
            // The daemon may only just start, for example after someone canceled and tries again.
            // It first ends whatever ran before it, so nothing can start until it answers.
            // One that is about to stop would take it along.
            let mut deadline = Instant::now() + LONGEST_START;
            loop {
                let is_ending = self.links.running(id).is_some_and(|one| one.ending);
                if is_ending {
                    deadline = Instant::now() + LONGEST_START;
                } else if self.check(id, owner, true).is_ok() || Instant::now() > deadline {
                    break;
                }
                sleep(LOOK_AGAIN_AFTER).await;
            }
            self.open_agent(id, owner).await?;
        }
        self.check(id, owner, true)?;
        agents::sign_in_to_claude(&self.links, id, asked).await
    }

    /// Has all agent daemons save their logins, because they end once this is dropped.
    pub async fn end_agents(&self) {
        let agents = self.links.agents();
        join_all(agents.iter().map(|id| agents::end(&self.links, id))).await;
    }

    /// Sandboxes can ask for logins through this until it closes, and this host for programs.
    pub fn reach_server(&self, opener: Opener) {
        self.links.reach_server(opener);
        self.programs.connected();
    }

    fn check(&self, id: &str, owner: &str, agent: bool) -> Result<(), String> {
        let is_wanted = {
            let wanted = self.wanted.borrow();
            let mut sandboxes = wanted.iter().flat_map(|list| &list.sandboxes);
            sandboxes.any(|sandbox| sandbox.id == id && sandbox.wanted() == Wanted::Running)
        };
        match self.links.running(id) {
            Some(running) if is_wanted && running.owner == owner && running.agent == agent => {
                Ok(())
            }
            _ => Err(NOT_RUNNING.into()),
        }
    }

    /// Whether agents here can use Claude Code.
    pub fn claude(&self) -> watch::Receiver<ClaudeCode> {
        self.claude.state()
    }

    /// What this host has for its agent daemons.
    pub fn programs(&self) -> &AgentPrograms {
        &self.programs
    }

    /// The images that this host sets up for new sandboxes.
    pub fn setups(&self) -> &Setups {
        &self.setups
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
    /// Each connects to one sandbox's helper and saves names for commits there. At most one for each
    /// sandbox, so that a slow one undoes nothing, and nothing piles up for a sandbox that never
    /// answers.
    connecting: HashMap<String, JoinSet<()>>,
    daemon: Program,
    /// Each keeps one agent daemon running.
    daemons: HashMap<String, JoinSet<()>>,
    /// The CPU and memory that each agent daemon should have, and what gives it that. People can
    /// change it while the daemon runs.
    sizes: HashMap<String, ((u32, u32), JoinSet<()>)>,
    /// The program that is being checked, at most one at a time.
    check: Option<(Sum, JoinSet<()>)>,
    setups: Arc<Setups>,
    /// The image that is being set up, at most one at a time, and how its script connects.
    setting_up: Option<(setups::Sum, NetworkKind, JoinSet<()>)>,
    jobs: JoinSet<Finished>,
    /// The job that is changing each sandbox right now.
    busy: HashMap<String, Job>,
    next_job: u64,
    running: watch::Sender<HashMap<String, Running>>,
    states: BTreeMap<String, State>,
    /// Which wish of the server each state is about.
    wanted_numbers: HashMap<String, i64>,
    /// Those that the server didn't name.
    kept: Vec<Kept>,
    problems: Problems,
}

struct Job {
    number: u64,
    kind: Kind,
    since: Instant,
    handle: AbortHandle,
}

#[derive(PartialEq)]
enum Kind {
    Creates,
    /// Waits until a sandbox has saved its files.
    Saves,
    /// Waits until an agent daemon has saved its logins, and stops it. It stays connected for that.
    Ends,
    Other,
}

struct Finished {
    id: String,
    number: u64,
    result: Result<(), Failure>,
}

struct State {
    status: Status,
    problem: String,
    /// What it was wanted to be when it failed, and when to try that again.
    retry: Option<(Goal, Instant)>,
    /// It failed because nothing more may run here.
    no_place: bool,
    /// What it has, or may have any moment because it is just starting. Missing if its
    /// backend hasn't said yet.
    network: Option<NetworkKind>,
    /// Whether programs run as root in it, and why not if they should. Missing until there is one.
    root: Option<(bool, Option<String>)>,
    /// Whether it was made from an earlier setup than its machine's own.
    earlier_setup: bool,
}

/// What a sandbox should be, and how it should connect while it runs.
type Goal = (Wanted, NetworkKind);

/// What to do about one sandbox.
enum Step {
    None(Status),
    /// Found running, for this owner.
    Running(String),
    Fail(&'static str),
    Create {
        replace: bool,
    },
    Start,
    Stop,
    Delete,
}

impl Work {
    fn new(
        backends: Backends,
        meter: Meter,
        network: Arc<Network>,
        links: Arc<Links>,
        running: watch::Sender<HashMap<String, Running>>,
        daemon: Program,
        setups: Arc<Setups>,
    ) -> Self {
        Self {
            backends,
            meter,
            network,
            links,
            connecting: HashMap::new(),
            daemon,
            daemons: HashMap::new(),
            sizes: HashMap::new(),
            check: None,
            setups,
            setting_up: None,
            jobs: JoinSet::new(),
            busy: HashMap::new(),
            next_job: 0,
            running,
            states: BTreeMap::new(),
            wanted_numbers: HashMap::new(),
            kept: Vec::new(),
            problems: Problems::default(),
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
        let mut setups = self.setups.changes();
        locked.mark_changed();
        loop {
            tokio::select! {
                biased;
                changed = locked.changed() => if changed.is_err() { return },
                changed = list.changed() => if changed.is_err() { return },
                Some(done) = self.jobs.join_next() => {
                    // Fails if it was canceled.
                    if let Ok(done) = done {
                        self.finished(done, &list.borrow());
                    }
                }
                // One that waited for either may start now.
                () = self.meter.measured_another() => {}
                Ok(()) = setups.changed() => {}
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
            let Some(wanted) = valid(&mut list) else {
                continue;
            };
            self.forget_unwanted(&wanted);
            // Locking doesn't wait for a backend that is stuck.
            let lists = tokio::select! {
                biased;
                changed = locked.changed() => {
                    if changed.is_err() {
                        return;
                    }
                    locked.mark_changed();
                    continue;
                }
                lists = self.lists() => lists,
            };
            // That took a while. What was only unwanted for a moment has to go on.
            let Some(wanted) = valid(&mut list) else {
                continue;
            };
            self.forget_unwanted(&wanted);
            self.look(wanted, lists);
            self.connect_running();
            reports.send_replace(self.report());
        }
    }

    /// Drops everything it was doing, such as downloading an image.
    async fn interrupt(&mut self) {
        self.daemons.clear();
        self.sizes.clear();
        if let Some((_, mut work)) = self.check.take() {
            work.shutdown().await;
        }
        if let Some((_, _, mut work)) = self.setting_up.take() {
            work.shutdown().await;
        }
        for (_, mut work) in self.connecting.drain() {
            work.shutdown().await;
        }
        self.links.keep_only(&HashSet::new());
        self.jobs.shutdown().await;
        self.busy.clear();
        self.running.send_replace(HashMap::new());
    }

    /// Keeps their files. Tries again at the next look if something goes wrong.
    async fn stop_all(&mut self) {
        self.states.clear();
        for (_, (found, backend)) in self.lists().await {
            // Tried again at the next look.
            for Found { id, condition, .. } in found.unwrap_or_default() {
                if condition == Condition::Running && !self.busy.contains_key(&id) {
                    tracing::info!(sandbox = id, "stopping a sandbox while locked");
                    let (backend, of) = (backend.clone(), id.clone());
                    self.start(id, Kind::Saves, async move { backend.stop(&of).await });
                }
            }
        }
    }

    /// Does something to one sandbox in the background.
    fn start(
        &mut self,
        id: String,
        kind: Kind,
        work: impl Future<Output = Result<(), Failure>> + Send + 'static,
    ) {
        self.next_job += 1;
        let number = self.next_job;
        let of = id.clone();
        let handle = self.jobs.spawn(async move {
            Finished {
                id: of,
                number,
                result: work.await,
            }
        });
        let job = Job {
            number,
            kind,
            since: Instant::now(),
            handle,
        };
        self.busy.insert(id, job);
    }

    /// Stays connected to every running sandbox, and to no others.
    fn connect_running(&mut self) {
        let running = self.running.borrow().clone();
        // First, because they use the connections.
        self.connecting.retain(|id, work| {
            while work.try_join_next().is_some() {}
            running.contains_key(id) && !work.is_empty()
        });
        self.links.keep_only(&running.keys().cloned().collect());
        self.daemons.retain(|id, _| running.contains_key(id));
        for (id, Running { agent, authors, .. }) in running {
            if agent {
                // It would start again just before its container stops.
                if self.is_ending(&id) {
                    continue;
                }
                let (links, daemon) = (self.links.clone(), self.daemon.clone());
                self.daemons.entry(id).or_insert_with_key(|id| {
                    let mut work = JoinSet::new();
                    work.spawn(agents::keep_running(links, id.clone(), daemon));
                    work
                });
            } else if !self.links.is_connected(&id) || !self.links.has_authors(&id, &authors) {
                let links = self.links.clone();
                // One that is still at it finds out by itself what is wanted now. They log what goes
                // wrong, and the next look tries again.
                self.connecting.entry(id).or_insert_with_key(|id| {
                    let (id, mut work) = (id.clone(), JoinSet::new());
                    work.spawn(async move {
                        if links.connect(&id).await.is_ok() {
                            links.write_authors(&id).await;
                        }
                    });
                    work
                });
            }
        }
    }

    /// Stops a sandbox or an agent daemon in the background.
    fn stop(&mut self, id: String, backend: Arc<dyn Backend>) {
        let (links, of) = (self.links.clone(), id.clone());
        let daemon = self.daemons.remove(&id);
        let kind = match daemon {
            Some(_) => Kind::Ends,
            None => Kind::Saves,
        };
        self.start(id, kind, async move {
            if let Some(daemon) = daemon {
                agents::end(&links, &of).await;
                drop(daemon);
            }
            backend.stop(&of).await
        });
    }

    fn is_ending(&self, id: &str) -> bool {
        self.busy.get(id).is_some_and(|job| job.kind == Kind::Ends)
    }

    fn finished(&mut self, done: Finished, list: &Option<Sandboxes>) {
        let Finished { id, number, result } = done;
        // It may have ended just before it was canceled for another one.
        if self.busy.get(&id).is_none_or(|job| job.number != number) {
            return;
        }
        self.busy.remove(&id);
        self.problems.note(format!("sandbox {id}"), &result);
        let Err(failure) = result else {
            return;
        };
        let goal = list.as_ref().and_then(|list| {
            let sandbox = list.sandboxes.iter().find(|sandbox| sandbox.id == id)?;
            Some((sandbox.wanted(), network_for(sandbox, &networks(list))))
        });
        let nothing = (Wanted::Unspecified, NetworkKind::Unspecified);
        self.fail(&id, failure.describe(), goal.unwrap_or(nothing));
    }

    /// Creating can take long, because of downloads. So don't finish it for a sandbox
    /// that isn't wanted any more. Whatever it left behind is cleaned up like the rest.
    /// Nor does anyone wait for files to be saved that are about to be deleted.
    fn cancel_unwanted(&mut self, list: &Sandboxes) {
        let removed = &list.removed_ids;
        let wanted = list.sandboxes.iter();
        let wanted: HashMap<_, _> = wanted
            .map(|sandbox| (sandbox.id.as_str(), sandbox.wanted()))
            .collect();
        self.busy.retain(|id, job| {
            let wanted = wanted.get(id.as_str());
            let keep = match job.kind {
                Kind::Creates => wanted == Some(&Wanted::Running),
                Kind::Saves | Kind::Ends => {
                    wanted != Some(&Wanted::Deleted) && !removed.contains(id)
                }
                Kind::Other => true,
            };
            if !keep {
                job.handle.abort();
            }
            keep
        });
    }

    fn fail(&mut self, id: &str, problem: String, goal: Goal) {
        let state = State {
            status: Status::Failed,
            problem,
            retry: Some((goal, Instant::now() + RETRY_AFTER)),
            no_place: false,
            network: self.network_now(id),
            root: self.root_now(id),
            earlier_setup: self.earlier_setup_now(id),
        };
        self.states.insert(id.into(), state);
    }

    fn set(&mut self, id: &str, status: Status, problem: &str) {
        let state = State {
            status,
            problem: problem.into(),
            retry: None,
            no_place: false,
            network: self.network_now(id),
            root: self.root_now(id),
            earlier_setup: self.earlier_setup_now(id),
        };
        self.states.insert(id.into(), state);
    }

    fn network_now(&self, id: &str) -> Option<NetworkKind> {
        self.states.get(id)?.network
    }

    fn root_now(&self, id: &str) -> Option<(bool, Option<String>)> {
        self.states.get(id)?.root.clone()
    }

    fn earlier_setup_now(&self, id: &str) -> bool {
        self.states.get(id).is_some_and(|state| state.earlier_setup)
    }

    fn set_found(&mut self, id: &str, network: NetworkKind, made: Option<&Found>) {
        if let Some(state) = self.states.get_mut(id) {
            state.network = Some(network);
            state.root = made.map(|found| (found.root, found.no_root.clone()));
            state.earlier_setup = made.is_some_and(|found| found.earlier_setup);
        }
    }

    /// Asks all at once, so that a slow one doesn't hold up the others for long.
    async fn lists(&self) -> Lists {
        let ask = async |(&name, backend): (&&'static str, &Arc<dyn Backend>)| {
            let list = list(&**backend).await;
            self.problems.note(listing(name), &list);
            (name, (list, backend.clone()))
        };
        join_all(self.backends.iter().map(ask))
            .await
            .into_iter()
            .collect()
    }

    fn forget_unwanted(&mut self, wanted: &Sandboxes) {
        let known = wanted.sandboxes.iter();
        let known: HashSet<_> = known.map(|sandbox| sandbox.id.as_str()).collect();
        self.states.retain(|id, _| known.contains(id.as_str()));
        self.sizes.retain(|id, _| known.contains(id.as_str()));
        self.cancel_unwanted(wanted);
    }

    /// Compares what exists with what is wanted, and starts closing the gap.
    fn look(&mut self, wanted: Sandboxes, lists: Lists) {
        let known: HashSet<_> = wanted
            .sandboxes
            .iter()
            .map(|sandbox| sandbox.id.clone())
            .collect();
        let numbers = wanted.sandboxes.iter();
        let numbers = numbers.filter_map(|one| Some((one.id.clone(), one.wanted_number?)));
        self.wanted_numbers = numbers.collect();
        let found = lists.values().filter_map(|(list, _)| list.as_ref().ok());
        let found: HashMap<_, _> = found
            .flatten()
            .map(|found| (found.id.as_str(), found.condition))
            .collect();
        // After a restore, the server may not know some that are still here.
        if lists.values().all(|(list, _)| list.is_ok()) {
            let exists = |id: &str| known.contains(id) || found.contains_key(id);
            self.daemon.sent.keep_only(exists);
        }
        let is_busy = |id: &str| self.busy.contains_key(id);
        let mut budget = Budget::new(&wanted, &found, is_busy, &self.meter);
        self.check.take_if(|(program, work)| {
            while work.try_join_next().is_some() {}
            work.is_empty() || !self.daemon.sent.wants(program)
        });
        if self.check.is_some() {
            budget.add_check();
        }
        self.setting_up.take_if(|(setup, network, work)| {
            while work.try_join_next().is_some() {}
            work.is_empty() || !self.setups.wants(setup, *network)
        });
        if self.setting_up.is_some() {
            budget.add_setup();
        }
        let before = self.running.borrow().clone();
        let mut running = HashMap::new();
        let networks = networks(&wanted);
        for sandbox in wanted.sandboxes {
            let network = network_for(&sandbox, &networks);
            let goal = (sandbox.wanted(), network);
            if let Some(job) = self.busy.get(&sandbox.id) {
                if job.kind == Kind::Saves && job.since.elapsed() > USUAL_STOP {
                    self.set(&sandbox.id, Status::Preparing, STILL_SAVING);
                }
                continue;
            }
            let name = runs_through(&self.backends, &sandbox);
            let (found, backend) = match name.and_then(|name| lists.get(name)) {
                Some((Ok(found), backend)) => (found, backend.clone()),
                Some((Err(failure), _)) => {
                    let mut problem = failure.describe();
                    if name != Some(sandbox.backend.as_str()) {
                        problem = format!("{NEEDS_CONTAINERS} {problem}");
                    }
                    self.fail(&sandbox.id, problem, goal);
                    // It may only be busy, so don't end what runs there, unless it has to end
                    // anyway.
                    let last = before.get(&sandbox.id);
                    if let Some(last) = last.filter(|last| !has_to_close(last.network, network)) {
                        running.insert(sandbox.id.clone(), last.clone());
                    }
                    // Look again as soon as the backend answers.
                    if let Some(state) = self.states.get_mut(&sandbox.id) {
                        state.retry = None;
                    }
                    continue;
                }
                None => {
                    let problem = match sandbox.agent {
                        Some(_) => NEEDS_CONTAINERS,
                        None => "This host's worker can't make this kind of sandbox.",
                    };
                    self.fail(&sandbox.id, problem.into(), goal);
                    continue;
                }
            };
            let found = found.iter().find(|found| found.id == sandbox.id);
            let has = found.map_or(NetworkKind::Unspecified, |found| found.network);
            let mut step = next_step(&sandbox, network, found);
            // Docker's settings may have changed since it started.
            if matches!(step, Step::Running(_))
                && has == NetworkKind::Normal
                && backend.refuses_normal_network().is_some()
            {
                step = Step::Stop;
            }
            if let Step::Running(owner) = &step {
                self.resize(&sandbox, &backend);
                let found = Running {
                    owner: owner.clone(),
                    backend: backend.clone(),
                    agent: sandbox.agent.is_some(),
                    authors: Authors {
                        usual: sandbox.author.clone(),
                        folders: sandbox.folder_authors.clone(),
                    },
                    network: has,
                    ending: false,
                };
                running.insert(sandbox.id.clone(), found);
            }
            let id = sandbox.id.clone();
            let may_get = match step {
                Step::Create { .. } | Step::Start => network,
                _ => has,
            };
            // One that never ran is made again.
            let made = found.filter(|found| found.condition != Condition::Incomplete);
            self.take(step, sandbox, network, found, backend, &mut budget);
            self.set_found(
                &id,
                if self.busy.contains_key(&id) {
                    may_get
                } else {
                    has
                },
                made,
            );
        }
        // First, because people may wait for it.
        self.set_up_image(&lists, &mut budget);
        self.check_program(&lists, &mut budget);
        let kept = std::mem::take(&mut self.kept);
        for (name, (found, backend)) in lists {
            let Ok(found) = found else {
                // They are still there, but it may be busy.
                let same = kept.iter().filter(|one| one.backend == name);
                self.kept.extend(same.cloned());
                continue;
            };
            for left in found {
                if !known.contains(&left.id) {
                    self.keep_or_delete(left, name, &backend, &wanted.removed_ids);
                }
            }
        }
        let ending = before.into_iter().filter(|(id, _)| self.is_ending(id));
        running.extend(ending.map(|(id, one)| {
            let ending = true;
            (id, Running { ending, ..one })
        }));
        self.running.send_replace(running);
    }

    /// The server doesn't know everything after it was restored from a backup. So a sandbox that
    /// it doesn't name only goes if the server says so, or if it never ran.
    fn keep_or_delete(
        &mut self,
        found: Found,
        name: &'static str,
        backend: &Arc<dyn Backend>,
        removed: &[String],
    ) {
        let never_ran = found.condition == Condition::Incomplete;
        let (id, backend) = (found.id, backend.clone());
        if !never_ran {
            self.kept.push(Kept {
                id: id.clone(),
                owner_id: found.owner,
                machine_id: found.machine,
                backend: name.into(),
                disk_bytes: self.meter.disk_bytes(&id),
            });
        }
        if self.busy.contains_key(&id) {
            return;
        }
        let of = id.clone();
        if never_ran || removed.contains(&id) {
            tracing::info!(sandbox = id, name, "deleting a removed sandbox");
            self.start(id, Kind::Other, async move { backend.delete(&of).await });
        } else if found.condition == Condition::Running {
            tracing::warn!(
                sandbox = id,
                name,
                "stopping a sandbox that the server doesn't know"
            );
            self.stop(id, backend);
        }
    }

    /// Tries the next program for agents, if there is one. Comes after all sandboxes, because
    /// people wait for those.
    fn check_program(&mut self, lists: &Lists, budget: &mut Budget) {
        let programs = &self.daemon.sent;
        let Some(program) = programs.to_try().filter(|_| self.check.is_none()) else {
            return;
        };
        let backend = match for_containers(&self.backends).and_then(|name| lists.get(name)) {
            Some((Ok(_), backend)) => backend.clone(),
            Some((Err(failure), _)) => return programs.has_to_wait(&program, &failure.describe()),
            None => return programs.has_to_wait(&program, NO_CONTAINERS),
        };
        if !budget.take_check() {
            return programs.has_to_wait(&program, programs::NO_ROOM);
        }
        let mut work = JoinSet::new();
        work.spawn(programs.clone().check(program, backend));
        self.check = Some((program, work));
    }

    /// Sets up the next image for new sandboxes, if there is one.
    fn set_up_image(&mut self, lists: &Lists, budget: &mut Budget) {
        let setups = &self.setups;
        let Some((setup, name)) = setups.to_do().filter(|_| self.setting_up.is_none()) else {
            return;
        };
        let backend = match lists.get(name.as_str()) {
            Some((Ok(_), backend)) if backend.about().containers => backend.clone(),
            Some((Err(failure), _)) => return setups.has_to_wait(&setup, &failure.describe()),
            _ => return setups.has_to_wait(&setup, setups::NO_CONTAINERS),
        };
        let Some(may_use) = budget.take_setup() else {
            return setups.has_to_wait(&setup, setups::NO_ROOM);
        };
        let network = setups.network_of(&setup);
        let mut work = JoinSet::new();
        let to_network = self.network.clone();
        work.spawn(setups.clone().set_up(setup, may_use, backend, to_network));
        self.setting_up = Some((setup, network, work));
    }

    /// Gives an agent daemon that runs its new size, in the background. Until that works, it goes
    /// on with the old one.
    fn resize(&mut self, daemon: &Sandbox, backend: &Arc<dyn Backend>) {
        let size = (daemon.cpu_millis, daemon.memory_mb);
        let has = self.sizes.get(&daemon.id).map(|(size, _)| *size);
        if daemon.agent.is_none() || has == Some(size) {
            return;
        }
        let (backend, id) = (backend.clone(), daemon.id.clone());
        let mut work = JoinSet::new();
        work.spawn(async move {
            let problems = Problems::default();
            loop {
                let resized = timeout(LONGEST_RESIZE, backend.resize(&id, size.0, size.1)).await;
                let resized = resized.unwrap_or_else(|late| Err(late.into()));
                problems.note(format!("resizing agent daemon {id}"), &resized);
                if resized.is_ok() {
                    return;
                }
                sleep(RETRY_AFTER).await;
            }
        });
        // Ends what still tries the size before.
        self.sizes.insert(daemon.id.clone(), (size, work));
    }

    fn take(
        &mut self,
        step: Step,
        sandbox: Sandbox,
        network: NetworkKind,
        found: Option<&Found>,
        backend: Arc<dyn Backend>,
        budget: &mut Budget,
    ) {
        let (id, goal) = (sandbox.id.clone(), (sandbox.wanted(), network));
        let problem = found.and_then(|found| found.problem).unwrap_or_default();
        match step {
            Step::None(status) => return self.set(&id, status, problem),
            Step::Running(_) => return self.set(&id, Status::Running, problem),
            Step::Fail(problem) => return self.fail(&id, problem.into(), goal),
            _ => {}
        }
        let mut from = (sandbox.image.clone(), MadeFrom::Image);
        if let (Step::Create { .. }, Some(setup), None) = (&step, &sandbox.setup, &sandbox.agent) {
            match self.setups.next_for(&sandbox.machine_id, setup) {
                Next::Make(image, made_from) => from = (image, made_from),
                Next::Wait(why) => return self.set(&id, Status::Preparing, why),
                Next::Fail(problem) => {
                    self.fail(&id, problem.into(), goal);
                    // It goes on as soon as that works.
                    if let Some(state) = self.states.get_mut(&id) {
                        state.retry = None;
                    }
                    return;
                }
            }
        }
        // Don't repeat something that just failed, unless something else is wanted now.
        let retry = self.states.get(&id).and_then(|state| state.retry);
        if retry.is_some_and(|(failed, at)| failed == goal && Instant::now() < at) {
            return;
        }
        if let Step::Create { .. } | Step::Start = step {
            match budget.take(&sandbox, matches!(step, Step::Create { .. })) {
                Place::Taken => {}
                Place::Wait => return self.set(&id, Status::Preparing, ""),
                Place::Refused(problem) => {
                    self.fail(&id, problem, goal);
                    // It starts as soon as there is room.
                    if let Some(state) = self.states.get_mut(&id) {
                        state.retry = None;
                        state.no_place = true;
                    }
                    return;
                }
            }
        }
        self.sizes.remove(&id);
        self.set(&id, Status::Preparing, "");
        if matches!(step, Step::Stop) {
            return self.stop(id, backend);
        }
        let still_saves = found.is_some_and(|found| found.condition == Condition::Stopping);
        let kind = match step {
            Step::Create { .. } => Kind::Creates,
            Step::Start if still_saves => Kind::Saves,
            _ => Kind::Other,
        };
        let is_from_setup = from.1 != MadeFrom::Image;
        let starting = is_from_setup.then(|| self.setups.starts_from(&id, &from.0));
        self.start(id.clone(), kind, async move {
            let _starting = starting;
            match step {
                Step::Create { replace } => {
                    if replace {
                        backend.delete(&id).await?;
                    }
                    let spec = Spec {
                        id: sandbox.id,
                        owner: sandbox.owner_id,
                        machine: sandbox.machine_id,
                        image: match sandbox.agent {
                            Some(_) if backend.about().containers => agents::IMAGE.into(),
                            Some(_) => String::new(),
                            None => from.0,
                        },
                        cpu_millis: sandbox.cpu_millis,
                        memory_mb: sandbox.memory_mb,
                        network,
                        daemon: sandbox.agent.is_some(),
                        root: sandbox.root,
                        root_anyway: sandbox.root_anyway,
                        made_from: from.1,
                    };
                    backend.create(&spec).await
                }
                Step::Start => {
                    if sandbox.agent.is_some() {
                        let (cpu, memory) = (sandbox.cpu_millis, sandbox.memory_mb);
                        backend.resize(&id, cpu, memory).await?;
                    }
                    backend.start(&id, network).await
                }
                Step::Delete => backend.delete(&id).await,
                Step::None(_) | Step::Running(_) | Step::Fail(_) | Step::Stop => Ok(()),
            }
        });
    }

    /// Leaves out blocked connections once there are too many to send at once.
    fn report(&self) -> SandboxReports {
        let mut left = LARGEST_MESSAGE / 2;
        let running = self.running.borrow();
        let describe = |(id, state): (&String, &State)| {
            let refused = self.network.refused(id);
            let size: usize = refused.iter().map(Message::encoded_len).sum();
            let fits = left.checked_sub(size);
            left = fits.unwrap_or(left);
            // Its container runs, but that alone is no use to anyone.
            let is_stuck = state.status == Status::Running && self.daemon.sent.is_stuck(id);
            let (status, problem) = match is_stuck {
                true => (Status::Failed, STUCK),
                false => (state.status, state.problem.as_str()),
            };
            SandboxReport {
                id: id.clone(),
                status: status.into(),
                problem: problem.into(),
                usage: self.meter.latest(id),
                refused: fits.map(|_| refused).unwrap_or_default(),
                network: state.network.unwrap_or_default().into(),
                network_unknown: state.network.is_none(),
                no_place: state.no_place,
                wanted_number: self.wanted_numbers.get(id).copied(),
                workspace: running
                    .get(id)
                    .map(|one| one.backend.folders(id).workspace)
                    .unwrap_or_default(),
                program: self.daemon.sent.told(id),
                root: state.root.as_ref().map(|(root, _)| *root),
                root_problem: state
                    .root
                    .as_ref()
                    .and_then(|(_, why_not)| why_not.clone())
                    .unwrap_or_default(),
                earlier_setup: state.earlier_setup,
            }
        };
        SandboxReports {
            reports: self.states.iter().map(describe).collect(),
            kept: self.kept.clone(),
        }
    }
}

/// Usually what the server says. But older servers named the backend of the machine, whatever that can run.
/// Then an agent daemon runs through one that uses container images, and has always done so.
fn runs_through(backends: &Backends, sandbox: &Sandbox) -> Option<&'static str> {
    let own = backends.get_key_value(sandbox.backend.as_str());
    if sandbox.agent.is_none() || own.is_some_and(|(_, own)| own.about().agents.is_some()) {
        return own.map(|(name, _)| *name);
    }
    for_containers(backends)
}

fn for_containers(backends: &Backends) -> Option<&'static str> {
    let fitting = backends
        .iter()
        .filter(|(_, backend)| backend.about().containers);
    fitting.map(|(name, _)| *name).min()
}

/// What the server wants now, without what can't be a sandbox.
fn valid(list: &mut watch::Receiver<Option<Sandboxes>>) -> Option<Sandboxes> {
    let mut wanted = list.borrow_and_update().clone()?;
    let sandboxes = &mut wanted.sandboxes;
    sandboxes.retain(|sandbox| Uuid::parse_str(&sandbox.id).is_ok());
    Some(wanted)
}

/// Fails if the backend doesn't answer, which says nothing about what it has.
async fn list(backend: &dyn Backend) -> Result<Vec<Found>, Failure> {
    let list = timeout(LIST_TIMEOUT, backend.list()).await;
    list.unwrap_or_else(|_| {
        let label = backend.about().label;
        Err(Failure::Explained(format!("{label} isn't answering.")))
    })
}

fn listing(backend: &str) -> String {
    format!("listing the sandboxes of {backend}")
}

/// What each machine's administrator chose.
fn networks(list: &Sandboxes) -> HashMap<String, NetworkKind> {
    let chosen = list.machines.iter().map(|machine| {
        let network = machine.network.as_ref();
        let kind = network.map_or(NetworkKind::Unspecified, |network| network.kind());
        (machine.id.clone(), kind)
    });
    chosen.collect()
}

/// Agent daemons hold logins, so they never get more than the proxy.
fn network_for(sandbox: &Sandbox, networks: &HashMap<String, NetworkKind>) -> NetworkKind {
    match sandbox.agent {
        Some(_) => NetworkKind::Proxy,
        None => {
            let chosen = networks.get(&sandbox.machine_id).copied();
            chosen.unwrap_or(NetworkKind::Unspecified)
        }
    }
}

fn next_step(sandbox: &Sandbox, network: NetworkKind, found: Option<&Found>) -> Step {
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
        (Wanted::Running, condition)
            if network == NetworkKind::Unspecified && condition != Some(Condition::Running) =>
        {
            Step::Fail(NO_NETWORK_CHOSEN)
        }
        (Wanted::Running, None) => Step::Create { replace: false },
        (Wanted::Running, Some(Condition::Incomplete)) => Step::Create { replace: true },
        // Starting waits until it has saved its files.
        (Wanted::Running, Some(Condition::Stopped | Condition::Stopping)) => Step::Start,
        // Closing doesn't wait. It starts again at the next look. Opening waits until someone
        // stops it, because that would end what runs in it.
        (Wanted::Running, Some(Condition::Running))
            if found.is_some_and(|found| has_to_close(found.network, network)) =>
        {
            Step::Stop
        }
        (Wanted::Running, Some(Condition::Running)) => {
            Step::Running(found.map(|found| found.owner.clone()).unwrap_or_default())
        }
        (_, Some(Condition::Running | Condition::Stopping)) => Step::Stop,
        (_, _) => Step::None(Status::Stopped),
    }
}

/// Stops all sandboxes of a host that this computer no longer is, or deletes them.
/// Tries until it succeeds.
pub async fn clear_out(backends: Backends, delete: bool) {
    let problems = Problems::default();
    loop {
        let mut done = true;
        for (name, backend) in &backends {
            let mut check = |result: Result<(), Failure>| {
                problems.note(format!("clearing {name} after an earlier host"), &result);
                done &= result.is_ok();
            };
            let found = match list(&**backend).await {
                Ok(found) => found,
                Err(failure) => {
                    check(Err(failure));
                    continue;
                }
            };
            for Found { id, condition, .. } in found {
                if delete {
                    check(backend.delete(&id).await);
                } else if matches!(condition, Condition::Running | Condition::Stopping) {
                    check(backend.stop(&id).await);
                }
            }
            if delete {
                match backend.results().await {
                    Ok(results) => {
                        for result in results {
                            check(backend.remove_result(&result).await);
                        }
                    }
                    Err(failure) => check(Err(failure)),
                }
            }
        }
        if done {
            return;
        }
        sleep(RETRY_AFTER).await;
    }
}
