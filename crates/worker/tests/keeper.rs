//! What happens to sandboxes when the server can't confirm the host.

mod support;

use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};

use async_trait::async_trait;
use support::{Helper, TestDocker, TestSandboxes, helpers, no_agents, spec};
use swarm_protocol::v1::{
    Agent, Limits, Machine, Network, NetworkKind, Sandbox, SandboxReports, Sandboxes,
    sandbox::Wanted, sandbox_report::Status,
};
use swarm_worker::{
    backend::{About, Activity, Backend, Condition, Failure, Found, Io, Readiness, Spec, System},
    docker::Docker,
    keeper::{Backends, Keeper},
    network,
};
use tokio::{
    sync::{Notify, watch},
    time::{Instant, sleep, timeout},
};

fn list(backend: &str, all: &[(&Spec, Wanted)]) -> Sandboxes {
    let describe = |(spec, wanted): &(&Spec, Wanted)| Sandbox {
        id: spec.id.clone(),
        owner_id: spec.owner.clone(),
        machine_id: spec.machine.clone(),
        wanted: (*wanted).into(),
        has_run: false,
        backend: backend.into(),
        image: spec.image.clone(),
        cpu_millis: spec.cpu_millis,
        memory_mb: spec.memory_mb,
        ..Default::default()
    };
    Sandboxes {
        sandboxes: all.iter().map(describe).collect(),
        machines: vec![Machine {
            id: "linux".into(),
            network: Some(Network {
                kind: all[0].0.network.into(),
                ..Default::default()
            }),
            ..Default::default()
        }],
        ..Default::default()
    }
}

async fn wait_for(keeper: &Keeper, id: &str, status: Status) {
    let is = |reports: &SandboxReports| {
        let mut all = reports.reports.iter();
        all.any(|report| report.id == id && report.status() == status)
    };
    let mut reports = keeper.reports();
    let waited = timeout(Duration::from_secs(60), reports.wait_for(is)).await;
    assert!(waited.is_ok(), "never {status:?}");
}

#[tokio::test]
async fn a_locked_host_stops_everything_until_the_server_answers() {
    let sandboxes = TestSandboxes::new();
    let backends = sandboxes.all();
    let conditions = async || {
        let all = sandboxes.backend.list().await.unwrap().into_iter();
        all.map(|found| (found.id, found.condition))
            .collect::<HashMap<_, _>>()
    };
    let wait_until_stopped = async |id: &str| {
        for _ in 0..100 {
            if conditions().await.get(id) == Some(&Condition::Stopped) {
                return;
            }
            sleep(Duration::from_millis(100)).await;
        }
        panic!("still running");
    };
    let (first, second) = (sandboxes.spec(), sandboxes.spec());
    let list = |all: &[(&Spec, Wanted)]| list(sandboxes.name, all);
    let (lock, locked) = watch::channel(false);
    let keeper = Keeper::start(
        backends.clone(),
        network::Network::new(100),
        locked.clone(),
        no_agents(),
    );
    keeper.want(list(&[(&first, Wanted::Running)]));
    wait_for(&keeper, &first.id, Status::Running).await;
    let stream = keeper.open(&first.id, &first.owner).await.unwrap();
    let (_, _, code) = Helper::finish(stream, "echo kept > file").await;
    assert_eq!(code, 0);
    assert!(keeper.open(&first.id, "alex").await.is_err());

    lock.send_replace(true);
    wait_until_stopped(&first.id).await;
    assert!(keeper.open(&first.id, &first.owner).await.is_err());
    // Even if the server asks before it has confirmed this host.
    keeper.want(list(&[
        (&first, Wanted::Running),
        (&second, Wanted::Running),
    ]));
    sleep(Duration::from_secs(1)).await;
    // Unlocking isn't a reason to start anything either.
    lock.send_replace(false);
    sleep(Duration::from_secs(1)).await;
    let found = conditions().await;
    assert_eq!(
        found,
        HashMap::from([(first.id.clone(), Condition::Stopped)])
    );

    keeper.want(list(&[(&first, Wanted::Stopped)]));
    wait_for(&keeper, &first.id, Status::Stopped).await;
    keeper.want(list(&[(&first, Wanted::Running)]));
    wait_for(&keeper, &first.id, Status::Running).await;
    let stream = keeper.open(&first.id, &first.owner).await.unwrap();
    let (contents, _, _) = Helper::finish(stream, "cat file").await;
    assert_eq!(contents, "kept\n");

    // A worker that starts out locked doesn't need to hear from the server first.
    drop(keeper);
    lock.send_replace(true);
    let _keeper = Keeper::start(backends, network::Network::new(100), locked, no_agents());
    wait_until_stopped(&first.id).await;
}

#[tokio::test]
async fn what_the_server_does_not_name_is_kept_until_it_says_so() {
    let sandboxes = TestSandboxes::new();
    let (_lock, unlocked) = watch::channel(false);
    let network = network::Network::new(100);
    let keeper = Keeper::start(sandboxes.all(), network, unlocked, no_agents());
    let (known, kept) = (sandboxes.spec(), sandboxes.spec());
    let mut wanted = list(
        sandboxes.name,
        &[(&known, Wanted::Running), (&kept, Wanted::Running)],
    );
    keeper.want(wanted.clone());
    for sandbox in [&known, &kept] {
        wait_for(&keeper, &sandbox.id, Status::Running).await;
    }
    let stream = keeper.open(&kept.id, &kept.owner).await.unwrap();
    let (_, _, code) = Helper::finish(stream, "echo kept > file; sync file .").await;
    assert_eq!(code, 0);

    // As after restoring a backup. Another one that was removed makes no difference.
    let all = std::mem::take(&mut wanted.sandboxes);
    wanted.sandboxes = vec![all[0].clone()];
    wanted.removed_ids = vec!["00000000-0000-4000-8000-000000000001".into()];
    keeper.want(wanted.clone());
    let mut reports = keeper.reports();
    let is_kept = |reports: &SandboxReports| {
        let all = &reports.kept;
        all.len() == 1 && all[0].id == kept.id && all[0].disk_bytes.is_some()
    };
    let waited = timeout(Duration::from_secs(30), reports.wait_for(is_kept)).await;
    let told = waited.unwrap().unwrap().kept[0].clone();
    assert_eq!(
        (&told.owner_id, &told.machine_id),
        (&kept.owner, &kept.machine)
    );
    assert_eq!(told.backend, sandboxes.name);
    let condition = async || {
        let all = sandboxes.backend.list().await.unwrap();
        let found = all.into_iter().find(|found| found.id == kept.id);
        found.map(|found| found.condition)
    };
    let becomes = async |expected: Option<Condition>| {
        for _ in 0..300 {
            if condition().await == expected {
                return;
            }
            sleep(Duration::from_millis(100)).await;
        }
        panic!("never {expected:?}");
    };
    becomes(Some(Condition::Stopped)).await;
    assert!(keeper.open(&kept.id, &kept.owner).await.is_err());

    // The server knows it again.
    wanted.sandboxes = all;
    keeper.want(wanted.clone());
    wait_for(&keeper, &kept.id, Status::Running).await;
    let stream = keeper.open(&kept.id, &kept.owner).await.unwrap();
    let (contents, _, _) = Helper::finish(stream, "cat file").await;
    assert_eq!(contents, "kept\n");
    assert!(keeper.reports().borrow().kept.is_empty());

    // Somebody deleted both, but only one is off the list. The list counts.
    wanted.sandboxes.truncate(1);
    wanted.removed_ids = vec![known.id.clone(), kept.id.clone()];
    keeper.want(wanted);
    becomes(None).await;
    wait_for(&keeper, &known.id, Status::Running).await;
}

/// Never finishes a download, and never stops anything.
#[derive(Default)]
struct Stuck {
    found: Vec<Found>,
    /// Then it can't even say what it has.
    silent: AtomicBool,
    /// Then it never answers that question.
    hangs: AtomicBool,
    /// Then it takes a second to.
    is_slow: AtomicBool,
    /// How often it was asked to.
    stops: AtomicUsize,
}

impl Stuck {
    fn running(sandbox: &Spec) -> Arc<Self> {
        Arc::new(Self {
            found: vec![Found {
                root: false,
                no_root: None,
                earlier_setup: false,
                id: sandbox.id.clone(),
                owner: sandbox.owner.clone(),
                machine: sandbox.machine.clone(),
                condition: Condition::Running,
                network: sandbox.network,
                problem: None,
            }],
            ..Self::default()
        })
    }
}

/// Why someone can't get in. Nobody can with [`Stuck`], but some get further.
async fn enter(keeper: &Keeper, sandbox: &Spec) -> String {
    let entered = keeper.open(&sandbox.id, &sandbox.owner).await;
    entered.err().unwrap()
}

const GOT_IN: &str = "It got this far.";
const STAYS_OUT: &str = "This sandbox isn't running.";

#[async_trait]
impl Backend for Stuck {
    fn about(&self) -> About {
        About {
            label: "Stuck",
            systems: &["linux"],
            containers: false,
            agents: None,
            least_memory_mb: 0,
            networks: &[NetworkKind::Proxy, NetworkKind::Normal],
        }
    }

    async fn readiness(&self) -> Readiness {
        Readiness::default()
    }

    async fn list(&self) -> Result<Vec<Found>, Failure> {
        if self.hangs.load(Ordering::Relaxed) {
            std::future::pending::<()>().await;
        }
        if self.is_slow.load(Ordering::Relaxed) {
            sleep(Duration::from_secs(1)).await;
        }
        if self.silent.load(Ordering::Relaxed) {
            return Err(Failure::Explained("It isn't answering.".into()));
        }
        Ok(self.found.clone())
    }

    async fn create(&self, _: &Spec) -> Result<(), Failure> {
        std::future::pending().await
    }

    async fn start(&self, _: &str, _: NetworkKind) -> Result<(), Failure> {
        unreachable!()
    }

    async fn stop(&self, _: &str) -> Result<(), Failure> {
        self.stops.fetch_add(1, Ordering::Relaxed);
        std::future::pending().await
    }

    async fn delete(&self, _: &str) -> Result<(), Failure> {
        unreachable!()
    }

    async fn connect(&self, _: &str) -> Result<Box<dyn Io>, Failure> {
        Err(Failure::Explained(GOT_IN.into()))
    }

    async fn activity(&self) -> Result<HashMap<String, Option<Activity>>, Failure> {
        Ok(HashMap::new())
    }

    async fn disk_use(&self) -> Result<HashMap<String, u64>, Failure> {
        Ok(HashMap::new())
    }
}

#[tokio::test]
async fn an_unwanted_sandbox_is_not_finished() {
    let backends = HashMap::from([("stuck", Arc::new(Stuck::default()) as Arc<dyn Backend>)]);
    let (_lock, unlocked) = watch::channel(false);
    let keeper = Keeper::start(backends, network::Network::new(100), unlocked, no_agents());
    let sandbox = spec("any");
    for (wanted, status) in [
        (Wanted::Running, Status::Preparing),
        (Wanted::Stopped, Status::Stopped),
        (Wanted::Running, Status::Preparing),
        (Wanted::Deleted, Status::Gone),
    ] {
        keeper.want(list("stuck", &[(&sandbox, wanted)]));
        wait_for(&keeper, &sandbox.id, status).await;
    }
}

/// Such as when someone stops signing in to Claude and starts again.
#[tokio::test]
async fn a_sandbox_that_is_only_unwanted_for_a_moment_goes_on() {
    let sandbox = spec("any");
    let stuck = Stuck::running(&sandbox);
    let backends: Backends = HashMap::from([("stuck", stuck.clone() as _)]);
    let (_lock, unlocked) = watch::channel(false);
    let keeper = Keeper::start(backends, network::Network::new(100), unlocked, no_agents());
    let want = |wanted| keeper.want(list("stuck", &[(&sandbox, wanted)]));
    want(Wanted::Running);
    wait_for(&keeper, &sandbox.id, Status::Running).await;
    stuck.is_slow.store(true, Ordering::Relaxed);
    want(Wanted::Stopped);
    sleep(Duration::from_millis(300)).await;
    want(Wanted::Running);
    sleep(Duration::from_secs(3)).await;
    assert_eq!(stuck.stops.load(Ordering::Relaxed), 0);
    // It still stops if that is what they want.
    want(Wanted::Stopped);
    let stops = async {
        while stuck.stops.load(Ordering::Relaxed) == 0 {
            sleep(Duration::from_millis(100)).await;
        }
    };
    timeout(Duration::from_secs(10), stops).await.unwrap();
}

/// Whatever else is wrong, nothing new starts in there, and nobody hears that it is closed.
#[tokio::test]
async fn a_sandbox_that_should_be_closed_is_out_of_reach_at_once() {
    let sandbox = Spec {
        network: NetworkKind::Normal,
        ..spec("any")
    };
    let stuck = Stuck::running(&sandbox);
    let backends: Backends = HashMap::from([("stuck", stuck.clone() as _)]);
    let (_lock, unlocked) = watch::channel(false);
    let start = || {
        Keeper::start(
            backends.clone(),
            network::Network::new(100),
            unlocked.clone(),
            no_agents(),
        )
    };
    let open = list("stuck", &[(&sandbox, Wanted::Running)]);
    let mut closed = open.clone();
    closed.machines[0].network.as_mut().unwrap().kind = NetworkKind::Proxy.into();
    let has = |keeper: &Keeper| {
        let report = keeper.reports().borrow().reports[0].clone();
        (report.network(), report.network_unknown)
    };

    let keeper = start();
    keeper.want(open);
    wait_for(&keeper, &sandbox.id, Status::Running).await;
    assert_eq!(enter(&keeper, &sandbox).await, GOT_IN);
    stuck.silent.store(true, Ordering::Relaxed);
    keeper.want(closed.clone());
    assert_eq!(enter(&keeper, &sandbox).await, STAYS_OUT);
    wait_for(&keeper, &sandbox.id, Status::Failed).await;
    assert_eq!(enter(&keeper, &sandbox).await, STAYS_OUT);
    assert_eq!(has(&keeper), (NetworkKind::Normal, false));
    stuck.silent.store(false, Ordering::Relaxed);
    wait_for(&keeper, &sandbox.id, Status::Preparing).await;
    assert_eq!(enter(&keeper, &sandbox).await, STAYS_OUT);
    assert_eq!(has(&keeper), (NetworkKind::Normal, false));
    drop(keeper);

    // A worker that just started doesn't know what it has, and says so.
    stuck.silent.store(true, Ordering::Relaxed);
    let keeper = start();
    keeper.want(closed);
    wait_for(&keeper, &sandbox.id, Status::Failed).await;
    assert_eq!(has(&keeper), (NetworkKind::Unspecified, true));
}

#[tokio::test]
async fn a_backend_that_never_answers_holds_up_nothing_else() {
    let (sandbox, other_sandbox) = (spec("any"), spec("any"));
    let (stuck, other) = (Stuck::running(&sandbox), Stuck::running(&other_sandbox));
    let backends: Backends =
        HashMap::from([("stuck", stuck.clone() as _), ("other", other.clone() as _)]);
    let (lock, locked) = watch::channel(false);
    let keeper = Keeper::start(backends, network::Network::new(100), locked, no_agents());
    let want = |others: Wanted| {
        let mut all = list("stuck", &[(&sandbox, Wanted::Running)]);
        let more = list("other", &[(&other_sandbox, others)]);
        all.sandboxes.extend(more.sandboxes);
        keeper.want(all);
    };
    want(Wanted::Running);
    for one in [&sandbox, &other_sandbox] {
        wait_for(&keeper, &one.id, Status::Running).await;
    }

    stuck.hangs.store(true, Ordering::Relaxed);
    want(Wanted::Stopped);
    wait_for(&keeper, &sandbox.id, Status::Failed).await;
    assert_eq!(other.stops.load(Ordering::Relaxed), 1);
    let reports = keeper.reports().borrow().clone();
    let mut reports = reports.reports.iter();
    let report = reports.find(|report| report.id == sandbox.id).unwrap();
    assert_eq!(report.problem, "Stuck isn't answering.");
    // It is probably still running.
    assert_eq!(enter(&keeper, &sandbox).await, GOT_IN);

    // By now it asks again. Locking doesn't wait for that, and claims nothing.
    sleep(Duration::from_secs(7)).await;
    lock.send_replace(true);
    sleep(Duration::from_secs(2)).await;
    assert_eq!(enter(&keeper, &sandbox).await, STAYS_OUT);
    let mut reports = keeper.reports();
    let cleared = reports.wait_for(|reports| reports.reports.is_empty());
    let cleared = timeout(Duration::from_secs(60), cleared).await.is_ok();
    assert!(cleared, "never cleared");
    assert_eq!(stuck.stops.load(Ordering::Relaxed), 0);

    // It stops what it couldn't as soon as there is an answer.
    stuck.hangs.store(false, Ordering::Relaxed);
    let stopped = async {
        while stuck.stops.load(Ordering::Relaxed) == 0 {
            sleep(Duration::from_millis(100)).await;
        }
    };
    let stopped = timeout(Duration::from_secs(60), stopped).await;
    assert!(stopped.is_ok(), "never stopped");
}

#[tokio::test]
async fn agents_use_containers_whatever_their_machine_uses() {
    let docker = TestDocker::new();
    let containers = Arc::new(Docker::new(&docker.host, helpers()));
    let agent = spec("");
    let mut wanted = list("machines", &[(&agent, Wanted::Running)]);
    wanted.sandboxes[0].agent = Some(Agent::default());
    let (_lock, unlocked) = watch::channel(false);
    let start = |backends: Backends| {
        let keeper = Keeper::start(
            backends,
            network::Network::new(100),
            unlocked.clone(),
            no_agents(),
        );
        keeper.want(wanted.clone());
        keeper
    };

    let mut backends: Backends = HashMap::from([("machines", Arc::new(Stuck::default()) as _)]);
    let keeper = start(backends.clone());
    wait_for(&keeper, &agent.id, Status::Failed).await;
    let reports = keeper.reports().borrow().clone();
    let problem = &reports.reports[0].problem;
    assert!(problem.contains("run containers"), "{problem}");
    drop(keeper);

    backends.insert("containers", containers.clone());
    let keeper = start(backends);
    wait_for(&keeper, &agent.id, Status::Running).await;
    assert_eq!(containers.list().await.unwrap()[0].id, agent.id);
    // The other backend knows nothing about it, which doesn't matter.
    let mut reports = keeper.reports();
    let is_measured = |reports: &SandboxReports| reports.reports[0].usage.is_some();
    let waited = timeout(Duration::from_secs(30), reports.wait_for(is_measured)).await;
    assert!(waited.is_ok(), "never measured");
}

/// Never says whether it gave a sandbox another size, like Docker when it is stuck on one. Only
/// says how much disk space they use when it may.
#[derive(Default)]
struct StuckOnResize {
    sandboxes: Mutex<HashMap<String, Found>>,
    asked: AtomicUsize,
    measures: Notify,
    may_measure: Notify,
}

impl StuckOnResize {
    fn set(&self, id: &str, condition: Condition) -> Result<(), Failure> {
        self.sandboxes
            .lock()
            .unwrap()
            .get_mut(id)
            .unwrap()
            .condition = condition;
        Ok(())
    }

    fn is(&self, id: &str, condition: Condition) -> bool {
        self.sandboxes.lock().unwrap()[id].condition == condition
    }
}

#[async_trait]
impl Backend for StuckOnResize {
    fn about(&self) -> About {
        About {
            label: "Stuck on one",
            systems: &["linux"],
            containers: true,
            agents: Some(System::Linux),
            least_memory_mb: 0,
            networks: &[NetworkKind::Proxy, NetworkKind::Normal],
        }
    }

    async fn readiness(&self) -> Readiness {
        Readiness::default()
    }

    async fn list(&self) -> Result<Vec<Found>, Failure> {
        Ok(self.sandboxes.lock().unwrap().values().cloned().collect())
    }

    async fn create(&self, spec: &Spec) -> Result<(), Failure> {
        let found = Found {
            root: false,
            no_root: None,
            earlier_setup: false,
            id: spec.id.clone(),
            owner: spec.owner.clone(),
            machine: spec.machine.clone(),
            condition: Condition::Running,
            network: spec.network,
            problem: None,
        };
        let mut all = self.sandboxes.lock().unwrap();
        all.insert(spec.id.clone(), found);
        Ok(())
    }

    async fn start(&self, id: &str, _: NetworkKind) -> Result<(), Failure> {
        self.set(id, Condition::Running)
    }

    async fn resize(&self, _: &str, _: u32, _: u32) -> Result<(), Failure> {
        self.asked.fetch_add(1, Ordering::Relaxed);
        std::future::pending().await
    }

    async fn stop(&self, id: &str) -> Result<(), Failure> {
        self.set(id, Condition::Stopped)
    }

    async fn delete(&self, id: &str) -> Result<(), Failure> {
        self.sandboxes.lock().unwrap().remove(id);
        Ok(())
    }

    async fn connect(&self, _: &str) -> Result<Box<dyn Io>, Failure> {
        Err(Failure::Explained("Nothing is in there.".into()))
    }

    async fn activity(&self) -> Result<HashMap<String, Option<Activity>>, Failure> {
        let all = self.sandboxes.lock().unwrap();
        Ok(all.keys().map(|id| (id.clone(), None)).collect())
    }

    async fn disk_use(&self) -> Result<HashMap<String, u64>, Failure> {
        self.measures.notify_one();
        self.may_measure.notified().await;
        let all = self.sandboxes.lock().unwrap();
        Ok(all.keys().map(|id| (id.clone(), 1)).collect())
    }
}

#[tokio::test]
async fn a_daemon_that_cannot_be_resized_holds_up_nothing_else() {
    let backend = Arc::new(StuckOnResize::default());
    let backends: Backends = HashMap::from([("stuck", backend.clone() as _)]);
    let (lock, locked) = watch::channel(false);
    let keeper = Keeper::start(backends, network::Network::new(100), locked, no_agents());
    let (daemon, first, second) = (spec(""), spec("any"), spec("any"));
    let want = |memory: u32, first_is: Wanted, second_is: Wanted| {
        let all = [
            (&daemon, Wanted::Running),
            (&first, first_is),
            (&second, second_is),
        ];
        let mut wanted = list("stuck", &all);
        wanted.sandboxes[0].agent = Some(Agent::default());
        wanted.sandboxes[0].memory_mb = memory;
        keeper.want(wanted);
    };
    let asked = async |times: usize| {
        for _ in 0..200 {
            if backend.asked.load(Ordering::Relaxed) >= times {
                return;
            }
            sleep(Duration::from_millis(50)).await;
        }
        panic!("it never resized {times} times");
    };
    // Much less than one try may take.
    let soon = Duration::from_secs(8);
    want(1024, Wanted::Running, Wanted::Stopped);
    asked(1).await;
    let others_go_on = async {
        wait_for(&keeper, &first.id, Status::Running).await;
        want(1024, Wanted::Stopped, Wanted::Running);
        wait_for(&keeper, &first.id, Status::Stopped).await;
        wait_for(&keeper, &second.id, Status::Running).await;
        wait_for(&keeper, &daemon.id, Status::Running).await;
        // It doesn't ask again and again meanwhile, but does for another size.
        assert_eq!(backend.asked.load(Ordering::Relaxed), 1);
        want(2048, Wanted::Stopped, Wanted::Running);
        asked(2).await;
        // A host without its server still stops everything.
        lock.send_replace(true);
        for id in [&daemon.id, &second.id] {
            while !backend.is(id, Condition::Stopped) {
                sleep(Duration::from_millis(50)).await;
            }
        }
    };
    let waited = timeout(soon, others_go_on).await;
    assert!(waited.is_ok(), "something waited for the daemon");
}

/// The clock only moves on while everything waits for it, so nothing here waited for the next
/// regular look.
#[tokio::test(start_paused = true)]
async fn a_new_sandbox_starts_as_soon_as_the_storage_in_use_is_known() {
    let backend = Arc::new(StuckOnResize::default());
    let (old, new) = (spec("any"), spec("any"));
    backend.create(&old).await.unwrap();
    let backends: Backends = HashMap::from([("stuck", backend.clone() as _)]);
    let (_lock, unlocked) = watch::channel(false);
    let start = Instant::now();
    let keeper = Keeper::start(backends, network::Network::new(100), unlocked, no_agents());
    let mut wanted = list("stuck", &[(&old, Wanted::Running), (&new, Wanted::Running)]);
    wanted.machines[0].limits = Some(Limits {
        storage_mb: Some(1000),
        ..Default::default()
    });
    keeper.want(wanted);
    backend.measures.notified().await;
    assert_eq!(start.elapsed(), Duration::ZERO);

    // Between two regular looks.
    sleep(Duration::from_secs(1)).await;
    wait_for(&keeper, &new.id, Status::Preparing).await;
    assert_eq!(backend.sandboxes.lock().unwrap().len(), 1);
    let known = Instant::now();
    backend.may_measure.notify_one();
    wait_for(&keeper, &new.id, Status::Running).await;
    assert_eq!(known.elapsed(), Duration::ZERO);
}
