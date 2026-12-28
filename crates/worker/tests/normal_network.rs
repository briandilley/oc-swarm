//! Containers with the normal network: what they reach, and what stays apart.

mod support;

use std::{
    collections::HashMap,
    future::pending,
    process::Stdio,
    sync::{Arc, Mutex},
    time::Duration,
};

use support::{Helper, IMAGE, PROXY, TestDocker, helpers, no_agents, spec, tools};
use swarm_protocol::v1::{
    Agent, Machine, Network, NetworkKind, Sandbox, SandboxReports, Sandboxes, sandbox::Wanted,
    sandbox_report::Status,
};
use swarm_worker::{
    backend::{Backend, Spec},
    docker::Docker,
    keeper::Keeper,
    network,
};
use tempfile::TempDir;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, UnixListener, UnixStream},
    process::Command,
    sync::watch,
    task::JoinSet,
    time::{sleep, timeout},
};

const NORMAL: NetworkKind = NetworkKind::Normal;

fn normal() -> Spec {
    Spec {
        network: NORMAL,
        ..spec(IMAGE)
    }
}

async fn docker(arguments: &[&str]) -> String {
    let mut docker = Command::new("docker");
    let output = docker
        .args(arguments)
        .stderr(Stdio::inherit())
        .output()
        .await
        .unwrap();
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

async fn address_of(id: &str) -> String {
    let format = "{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}";
    docker(&["inspect", "-f", format, &format!("swarm-{id}")]).await
}

async fn network_of(docker: &TestDocker, id: &str) -> NetworkKind {
    let all = docker.backend.list().await.unwrap();
    all.iter().find(|one| one.id == id).unwrap().network
}

/// Answers on TCP and UDP until the sandbox stops.
async fn listen(docker: &TestDocker, id: &str) {
    let serve = "(while true; do echo tcp | nc -l -p 4000; done) >/dev/null 2>&1 & \
         (while true; do echo udp | nc -u -l -p 4000 -w 1; done) >/dev/null 2>&1 &";
    docker.inside(id, serve).await;
}

#[tokio::test]
async fn containers_with_the_normal_network_stay_apart() {
    let docker = TestDocker::new();
    let (first, second, closed) = (normal(), normal(), spec(IMAGE));
    for sandbox in [&first, &second, &closed] {
        docker.backend.create(sandbox).await.unwrap();
    }
    assert_eq!(network_of(&docker, &first.id).await, NORMAL);
    assert_eq!(network_of(&docker, &closed.id).await, PROXY);
    listen(&docker, &first.id).await;
    let address = address_of(&first.id).await;
    let ask = format!(
        "echo hello | nc -w 2 {address} 4000; echo hello | nc -u -w 2 {address} 4000; \
         ping -c 1 -W 2 {address} 2>&1 | grep -c ' 0% packet loss'"
    );
    // It does answer, so silence towards the others means something.
    let itself = docker.inside(&first.id, &ask).await;
    assert!(
        itself.contains("tcp") && itself.contains("udp") && itself.ends_with('1'),
        "{itself}"
    );
    for other in [&second, &closed] {
        let answer = docker.inside(&other.id, &ask).await;
        assert!(
            !answer.contains("tcp") && !answer.contains("udp") && answer.ends_with('0'),
            "{answer}"
        );
    }
    listen(&docker, &second.id).await;
    let back = ask.replace(&address, &address_of(&second.id).await);
    let answer = docker.inside(&first.id, &back).await;
    assert!(
        !answer.contains("tcp") && !answer.contains("udp"),
        "{answer}"
    );
    // Docker's rules only cover the older addresses.
    let newer = "grep -v ' lo$' /proc/net/if_inet6";
    assert_eq!(docker.inside(&first.id, newer).await, "");
}

/// Raw packets would let one pretend to be the way out for the others.
#[tokio::test]
async fn not_even_root_can_disturb_the_shared_network() {
    let docker = TestDocker::new();
    let sandbox = normal();
    docker.backend.create(&sandbox).await.unwrap();
    let name = format!("swarm-{}", sandbox.id);
    let rights = "grep -E 'Cap(Prm|Eff|Bnd|Amb)' /proc/self/status | cut -f2 | sort -u";
    for user in ["1000", "0"] {
        let inside = async |script: &str| {
            let run = ["exec", "-u", user, &name, "sh", "-c", script];
            self::docker(&run).await
        };
        // Neither NET_RAW nor NET_ADMIN, nor any other.
        assert_eq!(inside(rights).await, "0000000000000000", "user {user}");
        let raw = "arping -c 1 -w 1 -I eth0 10.0.0.1 2>&1; ip link set eth0 down 2>&1; \
             ip addr add 10.9.9.9/32 dev eth0 2>&1";
        let refused = inside(raw).await;
        assert_eq!(refused.matches("not permitted").count(), 3, "{refused}");
    }
}

#[tokio::test]
async fn every_start_sets_the_network_and_keeps_files() {
    let docker = TestDocker::new();
    let (backend, sandbox) = (&docker.backend, spec(IMAGE));
    let id = &sandbox.id;
    backend.create(&sandbox).await.unwrap();
    docker.inside(id, "echo kept > file").await;
    let look = "env | grep -ic _proxy; netstat -ln | grep -c :3128; \
         ls /sys/class/net | tr '\\n' ' '; cat file";
    let seen = async || {
        let helper = Helper::connect(backend, id).await;
        // The helper needs a moment until its proxy listens.
        sleep(Duration::from_millis(500)).await;
        helper.shell(look).await.0
    };
    assert_eq!(seen().await, "6\n1\nlo kept\n");
    for (network, expected) in [
        (NORMAL, "0\n0\neth0 lo kept\n"),
        (NORMAL, "0\n0\neth0 lo kept\n"),
        (PROXY, "6\n1\nlo kept\n"),
        (NORMAL, "0\n0\neth0 lo kept\n"),
    ] {
        backend.stop(id).await.unwrap();
        assert_eq!(network_of(&docker, id).await, NetworkKind::Unspecified);
        assert_eq!(address_of(id).await, "");
        backend.start(id, network).await.unwrap();
        assert_eq!(network_of(&docker, id).await, network);
        assert_eq!(seen().await, expected);
    }
    // Someone removed it meanwhile, such as with `docker network prune`.
    backend.stop(id).await.unwrap();
    let name = format!("swarm-{}", docker.host);
    self::docker(&["network", "rm", &name]).await;
    backend.start(id, NORMAL).await.unwrap();
    assert_eq!(network_of(&docker, id).await, NORMAL);
    // Nothing of it is left once nobody needs it.
    backend.delete(id).await.unwrap();
    let left = self::docker(&["network", "ls", "-q", "--filter", &format!("name={name}")]).await;
    assert_eq!(left, "");
}

/// Containers from before have the proxy's variables built in.
#[tokio::test]
async fn an_older_container_can_get_the_normal_network() {
    let docker = TestDocker::new();
    let sandbox = spec(IMAGE);
    let label = |key: &str, value: &str| format!("--label=swarm.{key}={value}");
    self::docker(&[
        "create",
        "--name",
        &format!("swarm-{}", sandbox.id),
        "--network=none",
        "--user=1000",
        "--env=HTTP_PROXY=http://127.0.0.1:3128",
        "--env=https_proxy=http://127.0.0.1:3128",
        &label("host", &docker.host),
        &label("sandbox", &sandbox.id),
        &label("owner", "riley"),
        &label("machine", "linux"),
        IMAGE,
        "sleep",
        "1000",
    ])
    .await;
    let name = format!("swarm-{}", sandbox.id);
    self::docker(&["start", &name]).await;
    docker.backend.stop(&sandbox.id).await.unwrap();
    docker.backend.start(&sandbox.id, NORMAL).await.unwrap();
    self::docker(&["exec", "-u", "0", &name, "mkdir", "-p", "/workspace"]).await;
    let helper = Helper::connect(&docker.backend, &sandbox.id).await;
    let (count, _, _) = helper.shell("env | grep -ic _proxy").await;
    assert_eq!(count, "0\n");
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn containers_reach_the_host_but_not_what_only_it_should_reach() {
    let docker = TestDocker::new();
    let sandbox = normal();
    docker.backend.create(&sandbox).await.unwrap();
    let format = "{{range .IPAM.Config}}{{.Gateway}}{{end}}";
    let name = format!("swarm-{}", docker.host);
    let gateway = self::docker(&["network", "inspect", "-f", format, &name]).await;
    let mut services = JoinSet::new();
    let mut open = async |address: &str| {
        let listener = TcpListener::bind((address, 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        services.spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let _ = stream.write_all(b"reached\n").await;
            }
        });
        port
    };
    let (shared, own) = (open(&gateway).await, open("127.0.0.1").await);
    let ask = |port: u16| format!("nc -w 2 {gateway} {port} < /dev/null");
    assert_eq!(docker.inside(&sandbox.id, &ask(shared)).await, "reached");
    assert_eq!(docker.inside(&sandbox.id, &ask(own)).await, "");
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn everyday_tools_need_no_settings_in_containers() {
    tools::make_image();
    let docker = TestDocker::new();
    let sandbox = Spec {
        network: NORMAL,
        cpu_millis: 2000,
        memory_mb: 512,
        ..spec(tools::IMAGE)
    };
    docker.backend.create(&sandbox).await.unwrap();
    let format = "{{range .NetworkSettings.Networks}}{{.Gateway}}{{end}}";
    let name = format!("swarm-{}", sandbox.id);
    let host = self::docker(&["inspect", "-f", format, &name]).await;
    let _services = tools::Services::start(host.parse().unwrap()).await;
    let known = format!(
        "printf '2001:db8::1 {0}\\n{host} {0}\\n' >> /etc/hosts",
        tools::NAME
    );
    self::docker(&["exec", "-u", "0", &name, "sh", "-c", &known]).await;
    tools::work(&Helper::connect(&docker.backend, &sandbox.id).await).await;
}

#[tokio::test]
async fn the_worker_finds_out_what_docker_can_do() {
    let docker = TestDocker::new();
    let mut found = docker.backend.readiness().await;
    assert_eq!(found.problem, None);
    // Nobody waits for it.
    let checking = found.normal_network.problem.clone().unwrap();
    assert!(checking.contains("still checking"), "{checking}");
    // It gives up by itself if Docker takes longer than a minute.
    let finds_out = async {
        while found.normal_network.problem.as_ref() == Some(&checking) {
            sleep(Duration::from_millis(100)).await;
            found = docker.backend.readiness().await;
        }
    };
    let waited = timeout(Duration::from_secs(120), finds_out).await;
    assert!(waited.is_ok(), "it never finished");
    assert_eq!(found.normal_network.problem, None);
    if cfg!(target_os = "linux") {
        assert_eq!(found.normal_network.warning, None);
    }
    // It leaves nothing behind that nobody asked for.
    let of = format!("label=swarm.host={}", docker.host);
    let left = async |kind| self::docker(&[kind, "ls", "-q", "--filter", &of]).await;
    assert_eq!(left("container").await, "");
    let image = format!("swarm-check:{}", docker.host);
    assert_eq!(self::docker(&["images", "-q", &image]).await, "");
    // It says what it found before it removes the network.
    let removed = async {
        while !left("network").await.is_empty() {
            sleep(Duration::from_millis(100)).await;
        }
    };
    let waited = timeout(Duration::from_secs(60), removed).await;
    assert!(waited.is_ok(), "the network is still there");
}

/// Waits until a sandbox is like this, and returns everything it was reported to be before.
async fn wait_for(
    keeper: &Keeper,
    id: &str,
    wanted: (Status, NetworkKind),
) -> Vec<(Status, NetworkKind)> {
    let mut reports = keeper.reports();
    let mut before = Vec::new();
    let wait = async {
        loop {
            {
                let now = reports.borrow_and_update();
                let report = now.reports.iter().find(|report| report.id == id);
                let is = report.map(|report| (report.status(), report.network()));
                if is == Some(wanted) {
                    return;
                }
                before.extend(is);
            }
            reports.changed().await.unwrap();
        }
    };
    let waited = timeout(Duration::from_secs(60), wait).await;
    let now = keeper.reports().borrow().clone();
    assert!(waited.is_ok(), "never {wanted:?}, but {before:?}: {now:?}");
    before
}

/// What the server says about a machine with these sandboxes.
fn list(wanted: Wanted, network: NetworkKind, all: &[(&Spec, Option<Agent>)]) -> Sandboxes {
    let describe = |(spec, agent): &(&Spec, Option<Agent>)| Sandbox {
        id: spec.id.clone(),
        owner_id: spec.owner.clone(),
        machine_id: spec.machine.clone(),
        wanted: wanted.into(),
        backend: "docker".into(),
        image: spec.image.clone(),
        cpu_millis: spec.cpu_millis,
        memory_mb: spec.memory_mb,
        agent: agent.clone(),
        author: None,
        has_run: false,
    };
    Sandboxes {
        sandboxes: all.iter().map(describe).collect(),
        machines: vec![Machine {
            id: "linux".into(),
            network: Some(Network {
                kind: network.into(),
                ..Default::default()
            }),
            ..Default::default()
        }],
        ..Default::default()
    }
}

/// Docker, but it never answers anything about one container.
struct StuckDocker {
    folder: TempDir,
    /// Its whole ID.
    on: Arc<Mutex<Option<String>>>,
    _work: JoinSet<()>,
}

impl StuckDocker {
    fn new() -> Self {
        let folder = TempDir::new().unwrap();
        let server = UnixListener::bind(folder.path().join("docker")).unwrap();
        let on = Arc::new(Mutex::new(None::<String>));
        let is_about = on.clone();
        let mut work = JoinSet::new();
        work.spawn(async move {
            let mut connections = JoinSet::new();
            loop {
                let (ours, _) = server.accept().await.unwrap();
                let is_about = is_about.clone();
                connections.spawn(async move {
                    let docker = UnixStream::connect("/var/run/docker.sock").await.unwrap();
                    let (mut from, mut to) = ours.into_split();
                    let (mut answers, mut asks) = docker.into_split();
                    let ask = async {
                        let mut some = vec![0; 64 * 1024];
                        while let Ok(count @ 1..) = from.read(&mut some).await {
                            let line = some[..count].split(|&byte| byte == b'\r').next().unwrap();
                            let line = String::from_utf8_lossy(line).into_owned();
                            let stuck = is_about.lock().unwrap().clone();
                            if line.contains(" HTTP/1.1")
                                && stuck.is_some_and(|id| line.contains(&id))
                            {
                                return pending().await;
                            }
                            if asks.write_all(&some[..count]).await.is_err() {
                                break;
                            }
                        }
                        let _ = asks.shutdown().await;
                        pending().await
                    };
                    // Over once Docker closes it, which ends some of its answers.
                    tokio::select! {
                        () = ask => {}
                        _ = tokio::io::copy(&mut answers, &mut to) => {}
                    }
                });
            }
        });
        Self {
            folder,
            on,
            _work: work,
        }
    }

    fn api(&self) -> bollard::Docker {
        let socket = self.folder.path().join("docker");
        // This also finds out which version of Docker it is, like the worker does.
        bollard::Docker::connect_with_host(&format!("unix://{}", socket.display())).unwrap()
    }
}

#[tokio::test]
async fn one_stuck_container_does_not_keep_the_others_open() {
    let docker = TestDocker::new();
    let stuck_docker = StuckDocker::new();
    let backend = Docker::new(&docker.host, helpers())
        .at(stuck_docker.api())
        .stopping_within(Duration::from_secs(10));
    let backends = HashMap::from([("docker", Arc::new(backend) as Arc<dyn Backend>)]);
    let (_lock, unlocked) = watch::channel(false);
    let keeper = Keeper::start(backends, network::Network::new(100), unlocked, no_agents());
    let (stuck, other) = (spec(IMAGE), spec(IMAGE));
    let want = |network| {
        let all = [(&stuck, None), (&other, None)];
        keeper.want(list(Wanted::Running, network, &all));
    };
    want(NORMAL);
    for sandbox in [&stuck, &other] {
        wait_for(&keeper, &sandbox.id, (Status::Running, NORMAL)).await;
    }

    let name = format!("swarm-{}", stuck.id);
    let whole_id = self::docker(&["inspect", "-f", "{{.Id}}", &name]).await;
    *stuck_docker.on.lock().unwrap() = Some(whole_id);
    want(PROXY);
    wait_for(&keeper, &other.id, (Status::Running, PROXY)).await;
    assert_eq!(network_of(&docker, &stuck.id).await, NORMAL);
    // Its page says why, and the machine's page that it still has the normal network.
    let before = wait_for(&keeper, &stuck.id, (Status::Failed, NORMAL)).await;
    assert!(before.iter().all(|(_, network)| *network == NORMAL));
    let reports = keeper.reports().borrow().clone();
    let mut reports = reports.reports.iter();
    let report = reports.find(|report| report.id == stuck.id).unwrap();
    assert!(
        report
            .problem
            .starts_with("Docker can't stop this sandbox."),
        "{report:?}"
    );
    let entered = keeper.open(&stuck.id, &stuck.owner).await;
    assert_eq!(entered.err().unwrap(), "This sandbox isn't running.");

    // Measuring the others goes on, and nobody sees old numbers for this one.
    let measured = |reports: &SandboxReports| {
        let has = |id: &str| {
            let mut all = reports.reports.iter();
            all.any(|report| report.id == id && report.usage.is_some())
        };
        has(&other.id) && !has(&stuck.id)
    };
    let mut reports = keeper.reports();
    let waited = timeout(Duration::from_secs(30), reports.wait_for(measured));
    assert!(waited.await.is_ok(), "never measured");

    // It never gave up.
    *stuck_docker.on.lock().unwrap() = None;
    wait_for(&keeper, &stuck.id, (Status::Running, PROXY)).await;
}

#[tokio::test]
async fn closing_a_machine_is_quick_and_opening_it_waits() {
    let docker = TestDocker::new();
    let backend: Arc<dyn Backend> = Arc::new(Docker::new(&docker.host, helpers()));
    let backends = HashMap::from([("docker", backend)]);
    let (_lock, unlocked) = watch::channel(false);
    let keeper = Keeper::start(backends, network::Network::new(100), unlocked, no_agents());
    let (sandbox, daemon) = (spec(IMAGE), spec(IMAGE));
    let want = |wanted: Wanted, network: NetworkKind| {
        let agent = Some(Agent::default());
        keeper.want(list(wanted, network, &[(&sandbox, None), (&daemon, agent)]));
    };
    let id = &sandbox.id;
    let none = NetworkKind::Unspecified;
    // Without a choice, not even this starts.
    want(Wanted::Running, none);
    wait_for(&keeper, id, (Status::Failed, none)).await;
    assert_eq!(address_of(id).await, "");

    // Doesn't have to wait until failed things are tried again.
    want(Wanted::Running, NORMAL);
    let before = timeout(
        Duration::from_secs(20),
        wait_for(&keeper, id, (Status::Running, NORMAL)),
    );
    let before = before.await.unwrap();
    // It may have it as soon as it starts, so nobody is told that it doesn't.
    assert!(before.contains(&(Status::Preparing, NORMAL)), "{before:?}");
    // Whoever holds logins stays closed.
    wait_for(&keeper, &daemon.id, (Status::Running, PROXY)).await;
    docker
        .inside(id, "echo kept > file; sleep 1000 > /dev/null 2>&1 &")
        .await;

    want(Wanted::Running, PROXY);
    let before = wait_for(&keeper, id, (Status::Running, PROXY)).await;
    let still = before.iter().filter(|(_, network)| *network == NORMAL);
    assert!(still.count() > 0, "{before:?}");
    assert_eq!(docker.inside(id, "cat file; pgrep sleep").await, "kept");
    docker.inside(id, "sleep 1000 > /dev/null 2>&1 &").await;

    want(Wanted::Running, NORMAL);
    sleep(Duration::from_secs(7)).await;
    wait_for(&keeper, id, (Status::Running, PROXY)).await;
    assert_ne!(docker.inside(id, "pgrep sleep").await, "");
    want(Wanted::Stopped, NORMAL);
    wait_for(&keeper, id, (Status::Stopped, none)).await;
    want(Wanted::Running, NORMAL);
    wait_for(&keeper, id, (Status::Running, NORMAL)).await;
    assert_eq!(docker.inside(id, "cat file").await, "kept");
}
