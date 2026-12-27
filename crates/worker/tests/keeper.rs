//! What happens to sandboxes when the server can't confirm the host.

mod support;

use std::{collections::HashMap, sync::Arc, time::Duration};

use async_trait::async_trait;
use support::{Helper, IMAGE, TestDocker, no_agents, spec};
use swarm_protocol::v1::{
    Agent, Machine, Sandbox, SandboxReports, Sandboxes, sandbox::Wanted, sandbox_report::Status,
};
use swarm_worker::{
    backend::{About, Activity, Backend, Condition, Failure, Found, Io, Readiness, Spec},
    docker::Docker,
    keeper::{Backends, Keeper},
    network::Network,
};
use tokio::{
    sync::watch,
    time::{sleep, timeout},
};

fn list(all: &[(&Spec, Wanted)]) -> Sandboxes {
    let describe = |(spec, wanted): &(&Spec, Wanted)| Sandbox {
        id: spec.id.clone(),
        owner_id: spec.owner.clone(),
        machine_id: spec.machine.clone(),
        wanted: (*wanted).into(),
        has_run: false,
        backend: "docker".into(),
        image: spec.image.clone(),
        cpu_millis: spec.cpu_millis,
        memory_mb: spec.memory_mb,
        agent: None,
    };
    Sandboxes {
        sandboxes: all.iter().map(describe).collect(),
        machines: vec![Machine {
            id: "linux".into(),
            ..Default::default()
        }],
        limits: None,
        claude: false,
    }
}

async fn wait_for(keeper: &Keeper, id: &str, status: Status) {
    let is = |reports: &SandboxReports| {
        let mut all = reports.reports.iter();
        all.any(|report| report.id == id && report.status() == status)
    };
    let mut reports = keeper.reports();
    let waited = timeout(Duration::from_secs(30), reports.wait_for(is)).await;
    assert!(waited.is_ok(), "never {status:?}");
}

#[tokio::test]
async fn a_locked_host_stops_everything_until_the_server_answers() {
    let docker = TestDocker::new();
    let helpers = concat!(env!("CARGO_MANIFEST_DIR"), "/../../target/sandbox");
    let backend = Arc::new(Docker::new(&docker.host, vec![helpers.into()]));
    let backends = HashMap::from([("docker", backend.clone() as Arc<dyn Backend>)]);
    let conditions = async || {
        let all = backend.list().await.unwrap().into_iter();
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
    let (first, second) = (spec(IMAGE), spec(IMAGE));
    let (lock, locked) = watch::channel(false);
    let keeper = Keeper::start(
        backends.clone(),
        Network::new(100),
        locked.clone(),
        no_agents(),
    );
    keeper.want(list(&[(&first, Wanted::Running)]));
    wait_for(&keeper, &first.id, Status::Running).await;
    let stream = keeper.open(&first.id, &first.owner).await.unwrap();
    let (_, _, code) = Helper::finish(stream, "echo kept > /workspace/file").await;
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
    let (contents, _, _) = Helper::finish(stream, "cat /workspace/file").await;
    assert_eq!(contents, "kept\n");

    // A worker that starts out locked doesn't need to hear from the server first.
    drop(keeper);
    lock.send_replace(true);
    let _keeper = Keeper::start(backends, Network::new(100), locked, no_agents());
    wait_until_stopped(&first.id).await;
}

/// Never finishes a download.
struct Stuck;

#[async_trait]
impl Backend for Stuck {
    fn about(&self) -> About {
        About {
            label: "Stuck",
            systems: &["linux"],
            containers: false,
        }
    }

    async fn readiness(&self) -> Readiness {
        Readiness::default()
    }

    async fn list(&self) -> Result<Vec<Found>, Failure> {
        Ok(Vec::new())
    }

    async fn create(&self, _: &Spec) -> Result<(), Failure> {
        std::future::pending().await
    }

    async fn start(&self, _: &str) -> Result<(), Failure> {
        unreachable!()
    }

    async fn stop(&self, _: &str) -> Result<(), Failure> {
        unreachable!()
    }

    async fn delete(&self, _: &str) -> Result<(), Failure> {
        unreachable!()
    }

    async fn connect(&self, _: &str) -> Result<Box<dyn Io>, Failure> {
        unreachable!()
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
    let backends = HashMap::from([("docker", Arc::new(Stuck) as Arc<dyn Backend>)]);
    let (_lock, unlocked) = watch::channel(false);
    let keeper = Keeper::start(backends, Network::new(100), unlocked, no_agents());
    let sandbox = spec(IMAGE);
    for (wanted, status) in [
        (Wanted::Running, Status::Preparing),
        (Wanted::Stopped, Status::Stopped),
        (Wanted::Running, Status::Preparing),
        (Wanted::Deleted, Status::Gone),
    ] {
        keeper.want(list(&[(&sandbox, wanted)]));
        wait_for(&keeper, &sandbox.id, status).await;
    }
}

#[tokio::test]
async fn agents_use_containers_whatever_their_machine_uses() {
    let docker = TestDocker::new();
    let helpers = concat!(env!("CARGO_MANIFEST_DIR"), "/../../target/sandbox");
    let containers = Arc::new(Docker::new(&docker.host, vec![helpers.into()]));
    let agent = spec("");
    let mut wanted = list(&[(&agent, Wanted::Running)]);
    wanted.sandboxes[0].backend = "machines".into();
    wanted.sandboxes[0].agent = Some(Agent::default());
    let (_lock, unlocked) = watch::channel(false);
    let start = |backends: Backends| {
        let keeper = Keeper::start(backends, Network::new(100), unlocked.clone(), no_agents());
        keeper.want(wanted.clone());
        keeper
    };

    let mut backends: Backends = HashMap::from([("machines", Arc::new(Stuck) as _)]);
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
