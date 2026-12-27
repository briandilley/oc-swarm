//! What the worker does when Docker can't keep sandboxes apart, or stops doing it. That needs
//! a Docker that the test may restart and set up wrongly, so it runs one in a container.
//! Run it with: cargo test -p swarm-worker --test own_docker -- --ignored

mod support;

use std::{
    fs,
    os::unix::fs::MetadataExt,
    path::Path,
    time::{Duration, Instant},
};

use bollard::{API_DEFAULT_VERSION, Docker as Api};
use support::{IMAGE, helpers, spec};
use swarm_protocol::v1::NetworkKind;
use swarm_worker::{
    backend::{Backend, Failure, NormalNetwork, Spec},
    docker::Docker,
};
use tempfile::TempDir;
use tokio::{process::Command, time::sleep};

const OWN: &str = "docker:29-dind";

struct OwnDocker {
    name: String,
    folder: TempDir,
}

async fn run(program: &str, arguments: &[&str]) -> String {
    let done = Command::new(program).args(arguments).output().await;
    let done = done.unwrap();
    assert!(done.status.success(), "{arguments:?}: {done:?}");
    String::from_utf8(done.stdout).unwrap().trim().to_owned()
}

impl OwnDocker {
    async fn start(settings: &str) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let own = Self {
            name: format!("swarm-test-{}", uuid::Uuid::new_v4()),
            folder,
        };
        own.set(settings);
        let at = own.folder.path().to_str().unwrap();
        // The test isn't root, so its group may use it.
        let group = fs::metadata(at).unwrap().gid().to_string();
        let shared = format!("{at}:/own");
        run(
            "docker",
            &[
                "run",
                "-d",
                "--privileged",
                "--name",
                &own.name,
                "-v",
                &shared,
                OWN,
                "dockerd",
                "-H",
                "unix:///own/docker.sock",
                "-G",
                &group,
                "--config-file",
                "/own/daemon.json",
            ],
        )
        .await;
        own.wait().await;
        let load = format!("docker save {IMAGE} | docker -H unix://{at}/docker.sock load");
        run("sh", &["-c", &load]).await;
        own
    }

    fn set(&self, settings: &str) {
        fs::write(self.folder.path().join("daemon.json"), settings).unwrap();
    }

    fn socket(&self) -> String {
        let socket = self.folder.path().join("docker.sock");
        socket.to_str().unwrap().to_owned()
    }

    async fn wait(&self) {
        for _ in 0..300 {
            if Path::new(&self.socket()).exists() && self.api().ping().await.is_ok() {
                return;
            }
            sleep(Duration::from_millis(100)).await;
        }
        panic!("it doesn't start");
    }

    fn api(&self) -> Api {
        Api::connect_with_unix(&self.socket(), 120, API_DEFAULT_VERSION).unwrap()
    }

    async fn restart(&self) {
        run("docker", &["restart", "-t", "20", &self.name]).await;
        self.wait().await;
    }

    async fn inside(&self, script: &str) -> String {
        run("docker", &["exec", &self.name, "sh", "-c", script]).await
    }
}

impl Drop for OwnDocker {
    fn drop(&mut self) {
        let remove = ["rm", "-f", "-v", &self.name];
        let _ = std::process::Command::new("docker").args(remove).output();
    }
}

/// Asks every few moments, as the worker does.
async fn finds(docker: &Docker) -> NormalNetwork {
    for _ in 0..600 {
        let found = docker.readiness().await;
        let known = |problem: &String| !problem.contains("still checking");
        if found.problem.is_none() && found.normal_network.problem.as_ref().is_none_or(known) {
            return found.normal_network;
        }
        sleep(Duration::from_millis(100)).await;
    }
    panic!("it never finds out");
}

fn normal() -> Spec {
    Spec {
        network: NetworkKind::Normal,
        ..spec(IMAGE)
    }
}

const WRONG: &str = r#"{ "iptables": false, "live-restore": true }"#;
const RIGHT: &str = r#"{ "live-restore": true }"#;

#[tokio::test]
#[ignore = "starts a Docker of its own, which needs a privileged container"]
async fn sandboxes_only_get_a_network_that_keeps_them_apart() {
    if !Path::new("/proc/self").exists() {
        panic!("needs Linux");
    }
    let own = OwnDocker::start(WRONG).await;
    let docker = Docker::new("own", helpers()).at(own.api());
    let problem = finds(&docker).await.problem.unwrap();
    assert!(
        problem.contains("doesn't keep sandboxes apart"),
        "{problem}"
    );
    let sandbox = normal();
    let Err(Failure::Explained(refused)) = docker.create(&sandbox).await else {
        panic!("it should be refused");
    };
    assert_eq!(refused, problem);

    // Notices by itself once someone has fixed it.
    own.set(RIGHT);
    own.restart().await;
    assert_eq!(finds(&docker).await, NormalNetwork::default());
    docker.delete(&sandbox.id).await.unwrap();
    docker.create(&sandbox).await.unwrap();
    assert_eq!(docker.refuses_normal_network(), None);

    // Also after settings changed without a restart.
    own.set(r#"{ "live-restore": true, "debug": true }"#);
    own.inside("kill -HUP 1").await;
    let mut seen = false;
    for _ in 0..50 {
        let problem = docker.readiness().await.normal_network.problem;
        seen |= problem.is_some_and(|problem| problem.contains("still checking"));
        sleep(Duration::from_millis(50)).await;
    }
    assert!(seen, "it didn't check again");
    assert_eq!(finds(&docker).await.problem, None);

    // Running sandboxes lose it as soon as they aren't kept apart any more.
    own.set(WRONG);
    own.restart().await;
    assert_eq!(finds(&docker).await.problem, Some(problem.clone()));
    assert_eq!(docker.refuses_normal_network(), Some(problem));
}

/// Docker itself doesn't notice that, for example when a service for firewall rules restarts.
#[tokio::test]
#[ignore = "starts a Docker of its own, which needs a privileged container"]
async fn cleared_firewall_rules_are_noticed_while_someone_relies_on_them() {
    let own = OwnDocker::start(RIGHT).await;
    // Can be taken away, so that a check doesn't work.
    let programs = own.folder.path().join("programs");
    let link = || std::os::unix::fs::symlink(&helpers()[0], &programs).unwrap();
    link();
    let docker = Docker::new("own", vec![programs.clone()])
        .at(own.api())
        .checking_every(Duration::from_secs(2));
    docker.create(&normal()).await.unwrap();
    let checks = async || {
        let made = "docker -H unix:///own/docker.sock events --since 1h --until 0s \
             --filter event=create --filter label=swarm.check | wc -l";
        own.inside(made).await.parse::<u32>().unwrap()
    };
    // Nobody sees that it checks again, or that it can't.
    let undisturbed = async |time: Duration| {
        let start = Instant::now();
        while start.elapsed() < time {
            assert_eq!(
                docker.readiness().await.normal_network,
                NormalNetwork::default()
            );
            assert_eq!(docker.refuses_normal_network(), None);
            sleep(Duration::from_millis(100)).await;
        }
    };
    let before = checks().await;
    undisturbed(Duration::from_secs(12)).await;
    assert!(checks().await >= before + 4);
    fs::remove_file(&programs).unwrap();
    undisturbed(Duration::from_secs(10)).await;
    link();

    own.inside("iptables -P FORWARD ACCEPT; iptables -F").await;
    // It waits a minute after one that didn't work.
    let start = Instant::now();
    while docker.refuses_normal_network().is_none() {
        assert!(start.elapsed() < Duration::from_secs(100), "never noticed");
        docker.readiness().await;
        sleep(Duration::from_millis(200)).await;
    }
    let problem = docker.readiness().await.normal_network.problem.unwrap();
    assert!(problem.contains("Restart Docker"), "{problem}");
    // As it says.
    own.restart().await;
    assert_eq!(finds(&docker).await, NormalNetwork::default());
}

/// As on a rented server. Set SWARM_TEST_CREDENTIALS to 169.254.169.254:80 for this one.
#[tokio::test]
#[ignore = "starts a Docker of its own, which needs a privileged container"]
async fn the_worker_warns_about_a_servers_own_credentials() {
    let own = OwnDocker::start("{}").await;
    let docker = Docker::new("own", helpers()).at(own.api());
    // Only exists in the container that this Docker runs in.
    own.inside(
        "ip addr add 169.254.169.254/32 dev lo; \
         (while true; do nc -l -p 80 -s 169.254.169.254 < /dev/null; done) > /dev/null 2>&1 &",
    )
    .await;
    let found = finds(&docker).await;
    assert_eq!(found.problem, None);
    let warning = found.warning.unwrap();
    assert!(warning.contains("rented server"), "{warning}");
}
