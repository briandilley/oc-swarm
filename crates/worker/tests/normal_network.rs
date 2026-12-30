//! Containers with the normal network: what they reach, and what stays apart.

mod support;

use std::{
    collections::HashMap,
    future::pending,
    process::Stdio,
    sync::{Arc, Mutex},
    time::Duration,
};

#[cfg(target_os = "linux")]
use support::tools;
use support::{CARDS, Helper, IMAGE, PROXY, TestDocker, helpers, no_agents, spec};
use swarm_protocol::v1::{
    Agent, Machine, Network, NetworkKind, Sandbox, SandboxReports, Sandboxes, sandbox::Wanted,
    sandbox_report::Status,
};
use swarm_worker::{
    backend::{Backend, Condition, Spec},
    docker::Docker,
    keeper::Keeper,
    network,
};
use tempfile::TempDir;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{UnixListener, UnixStream},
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
    let address = docker(&["inspect", "-f", format, &format!("swarm-{id}")]).await;
    // What Docker 29 says for none.
    address.replace("invalid IP", "")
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
    stay_apart([normal(), normal(), spec(IMAGE)]).await;
}

#[tokio::test]
async fn root_in_containers_with_the_normal_network_stays_apart() {
    stay_apart([normal(), normal(), spec(IMAGE)].map(with_root)).await;
}

fn with_root(sandbox: Spec) -> Spec {
    Spec {
        root: true,
        ..sandbox
    }
}

async fn stay_apart([first, second, closed]: [Spec; 3]) {
    let docker = TestDocker::new();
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
    let rights = "grep -E 'Cap(Eff|Bnd)' /proc/self/status | cut -f2 | sort -u";
    // Neither NET_RAW nor NET_ADMIN. `root.rs` says which ones those with root have.
    let (none, some) = ("0000000000000000", "00000000800000fb");
    for (sandbox, user, expected) in [
        (normal(), "1000", none),
        (normal(), "0", none),
        (with_root(normal()), "0", some),
    ] {
        docker.backend.create(&sandbox).await.unwrap();
        let name = format!("swarm-{}", sandbox.id);
        let inside = async |script: &str| {
            let run = ["exec", "-u", user, &name, "sh", "-c", script];
            self::docker(&run).await
        };
        assert_eq!(inside(rights).await, expected, "user {user}");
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
    let look = &format!(
        "env | grep -ic _proxy; netstat -ln | grep -c :3128; {CARDS} | tr '\\n' ' '; cat file"
    );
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
    nothing_is_left(&docker.host).await;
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
    let sandboxes = [normal(), with_root(normal())];
    for sandbox in &sandboxes {
        docker.backend.create(sandbox).await.unwrap();
    }
    let format = "{{range .IPAM.Config}}{{.Gateway}}{{end}}";
    let name = format!("swarm-{}", docker.host);
    let gateway = self::docker(&["network", "inspect", "-f", format, &name]).await;
    let mut services = JoinSet::new();
    let mut open = async |address: &str| {
        let listener = tokio::net::TcpListener::bind((address, 0)).await.unwrap();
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
    for sandbox in &sandboxes {
        assert_eq!(docker.inside(&sandbox.id, &ask(shared)).await, "reached");
        assert_eq!(docker.inside(&sandbox.id, &ask(own)).await, "");
    }
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn everyday_tools_need_no_settings_in_containers() {
    let image = tools::make_image();
    let docker = TestDocker::new();
    let sandbox = Spec {
        network: NORMAL,
        cpu_millis: 2000,
        memory_mb: 512,
        ..spec(&image)
    };
    docker.backend.create(&sandbox).await.unwrap();
    let format = "{{range .NetworkSettings.Networks}}{{.Gateway}}{{end}}";
    let name = format!("swarm-{}", sandbox.id);
    let host = self::docker(&["inspect", "-f", format, &name]).await;
    let _services = tools::Services::start(&image, host.parse().unwrap()).await;
    let known = format!(
        "printf '2001:db8::1 {0}\\n{host} {0}\\n' >> /etc/hosts",
        tools::NAME
    );
    self::docker(&["exec", "-u", "0", &name, "sh", "-c", &known]).await;
    let helper = Helper::connect(&docker.backend, &sandbox.id).await;
    tools::work(&helper, Duration::from_secs(2)).await;
}

#[tokio::test]
async fn the_worker_finds_out_what_docker_can_do() {
    let docker = TestDocker::new();
    let mut found = docker.backend.readiness().await;
    assert_eq!(found.problem, None);
    // Nobody waits for it.
    let checking = found.normal_network.problem.clone().unwrap();
    assert!(checking.contains("still checking"), "{checking}");
    finds_out(&docker.backend).await;
    found = docker.backend.readiness().await;
    assert_eq!(found.normal_network.problem, None);
    if cfg!(target_os = "linux") {
        assert_eq!(found.normal_network.warning, None);
    }
    // It leaves nothing behind that nobody asked for.
    nothing_is_left(&docker.host).await;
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
        ..Default::default()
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

/// Between a worker and Docker.
struct OddDocker {
    folder: TempDir,
    rule: Arc<Mutex<Rule>>,
    _work: JoinSet<()>,
}

/// What happens with a request, by its first line.
type Rule = Box<dyn FnMut(&str) -> Then + Send>;

enum Then {
    PassOn,
    NeverAnswer,
    Refuse,
}

impl OddDocker {
    /// Passes everything on at first.
    fn new() -> Self {
        let folder = TempDir::new().unwrap();
        let server = UnixListener::bind(folder.path().join("docker")).unwrap();
        let rule: Arc<Mutex<Rule>> = Arc::new(Mutex::new(Box::new(|_| Then::PassOn)));
        let current = rule.clone();
        let mut work = JoinSet::new();
        work.spawn(async move {
            let mut connections = JoinSet::new();
            loop {
                let (worker, _) = server.accept().await.unwrap();
                connections.spawn(Self::pass_on(worker, current.clone()));
            }
        });
        Self {
            folder,
            rule,
            _work: work,
        }
    }

    async fn pass_on(mut worker: UnixStream, rule: Arc<Mutex<Rule>>) {
        // What Docker says if it couldn't kill a container within ten seconds.
        let problem = r#"{"message":"tried to kill container, but did not receive an exit event"}"#;
        let refusal = format!(
            "HTTP/1.1 500 Internal Server Error\r\nContent-Type: application/json\r\n\
             Content-Length: {}\r\n\r\n{problem}",
            problem.len()
        );
        let mut docker = UnixStream::connect("/var/run/docker.sock").await.unwrap();
        let (mut request, mut answer) = (vec![0; 64 * 1024], vec![0; 64 * 1024]);
        let mut asks = true;
        // Over once Docker closes it, which ends some of its answers.
        loop {
            tokio::select! {
                read = worker.read(&mut request), if asks => {
                    let Ok(count @ 1..) = read else {
                        asks = false;
                        let _ = docker.shutdown().await;
                        continue;
                    };
                    let request = &request[..count];
                    let line = request.split(|&byte| byte == b'\r').next().unwrap();
                    let line = String::from_utf8_lossy(line);
                    let then = if line.contains(" HTTP/1.1") {
                        rule.lock().unwrap()(&line)
                    } else {
                        Then::PassOn
                    };
                    let done = match then {
                        Then::PassOn => docker.write_all(request).await,
                        Then::NeverAnswer => pending().await,
                        Then::Refuse => worker.write_all(refusal.as_bytes()).await,
                    };
                    if done.is_err() {
                        break;
                    }
                }
                read = docker.read(&mut answer) => {
                    let Ok(count @ 1..) = read else { break };
                    if worker.write_all(&answer[..count]).await.is_err() {
                        break;
                    }
                }
            }
        }
    }

    fn follow(&self, rule: impl FnMut(&str) -> Then + Send + 'static) {
        *self.rule.lock().unwrap() = Box::new(rule);
    }

    fn api(&self) -> bollard::Docker {
        let socket = self.folder.path().join("docker");
        // This also finds out which version of Docker it is, like the worker does.
        bollard::Docker::connect_with_host(&format!("unix://{}", socket.display())).unwrap()
    }
}

/// What a host has, apart from its sandboxes.
async fn left(host: &str) -> String {
    let of = format!("label=swarm.host={host}");
    let checks = ["ps", "-a", "--filter", &of, "--filter", "label=swarm.check"];
    let format = ["--format", "{{.Names}} {{.State}}"];
    let mut left = docker(&[&checks[..], &format[..]].concat()).await;
    for kind in ["image", "network"] {
        left += &docker(&[kind, "ls", "-q", "--filter", &of]).await;
    }
    left
}

/// Waits however long Docker takes for that.
async fn nothing_is_left(host: &str) {
    let gone = async {
        while !left(host).await.is_empty() {
            sleep(Duration::from_millis(200)).await;
        }
    };
    if timeout(Duration::from_secs(120), gone).await.is_err() {
        panic!("still there: {}", left(host).await);
    }
}

/// Waits until a check has ended.
async fn finds_out(backend: &Docker) {
    let checks = async || {
        let problem = backend.readiness().await.normal_network.problem;
        problem.is_some_and(|problem| problem.contains("still checking"))
    };
    let ends = async {
        while checks().await {
            sleep(Duration::from_millis(100)).await;
        }
    };
    let ended = timeout(Duration::from_secs(120), ends).await;
    assert!(ended.is_ok(), "it never finished");
}

#[tokio::test]
async fn what_a_check_leaves_goes_away_although_docker_refuses() {
    let (docker, odd) = (TestDocker::new(), OddDocker::new());
    let worker = Docker::new(&docker.host, helpers()).at(odd.api());
    // Nothing waits until this one is deleted.
    let sandbox = spec(IMAGE);
    worker.create(&sandbox).await.unwrap();
    // Two containers, twice each.
    let refusals = Arc::new(Mutex::new([
        ("containers", 4),
        ("images", 2),
        ("networks", 2),
    ]));
    let still = refusals.clone();
    odd.follow(move |line| {
        let mut still = still.lock().unwrap();
        let of = |kind: &str| line.starts_with("DELETE ") && line.contains(&format!("/{kind}/"));
        match still.iter_mut().find(|(kind, _)| of(kind)) {
            Some((_, times @ 1..)) => {
                *times -= 1;
                Then::Refuse
            }
            _ => Then::PassOn,
        }
    });
    finds_out(&worker).await;
    nothing_is_left(&docker.host).await;
    assert!(
        refusals
            .lock()
            .unwrap()
            .iter()
            .all(|(_, times)| *times == 0)
    );
    let list = worker.list().await.unwrap();
    assert_eq!(list[0].condition, Condition::Running);
}

#[tokio::test]
async fn a_worker_removes_only_what_an_earlier_ones_checks_left() {
    let (test, neighbor, odd) = (TestDocker::new(), TestDocker::new(), OddDocker::new());
    let earlier = Docker::new(&test.host, helpers()).at(odd.api());
    odd.follow(|line| match line.starts_with("DELETE ") {
        true => Then::Refuse,
        false => Then::PassOn,
    });
    finds_out(&earlier).await;
    let network = format!("swarm-{}", test.host);
    let seen = left(&test.host).await;
    assert_eq!(seen.matches("running").count(), 2, "{seen}");
    drop(earlier);

    // An image can bring our label along. And this one was connected, but hasn't started yet.
    let make = async |host: &str, more: &[&str]| {
        let host = format!("--label=swarm.host={host}");
        let make = ["create", "--label=swarm.check=network", &host];
        docker(&[&make[..], more, &[IMAGE, "sleep", "1000"]].concat()).await
    };
    let label = "--label=swarm.sandbox=one";
    let sandbox = make(&test.host, &[label, "--network", &network]).await;
    let theirs = make(&neighbor.host, &[]).await;
    let is_there = async |id: &str| {
        docker(&["ps", "-aq", "--no-trunc", "--filter", &format!("id={id}")]).await == id
    };

    let checks = async || {
        let left = left(&test.host).await;
        left.contains("running")
    };
    finds_out(&test.backend).await;
    let gone = async {
        while checks().await {
            sleep(Duration::from_millis(200)).await;
        }
    };
    let gone = timeout(Duration::from_secs(120), gone).await;
    assert!(gone.is_ok(), "still there: {}", left(&test.host).await);
    // It has everything that it needs to start.
    docker(&["start", &sandbox]).await;
    let state = docker(&["inspect", "-f", "{{.State.Running}}", &sandbox]).await;
    assert_eq!(state, "true");
    assert!(is_there(&theirs).await);

    // The network goes away with it, and the images that lost their name are gone too.
    docker(&["rm", "-f", &sandbox]).await;
    let next = Docker::new(&test.host, helpers());
    finds_out(&next).await;
    nothing_is_left(&test.host).await;
    assert!(is_there(&theirs).await);
}

#[tokio::test]
async fn sandboxes_start_while_a_check_can_not_be_removed() {
    let (docker, odd) = (TestDocker::new(), OddDocker::new());
    let worker = Docker::new(&docker.host, helpers()).at(odd.api());
    odd.follow(|line| match line.starts_with("DELETE ") {
        true => Then::NeverAnswer,
        false => Then::PassOn,
    });
    let sandbox = normal();
    // Docker's own time limit for the two containers would be four minutes.
    let created = timeout(Duration::from_secs(180), worker.create(&sandbox)).await;
    created.expect("it waits for the clean-up").unwrap();
    assert_eq!(network_of(&docker, &sandbox.id).await, NORMAL);
    assert_eq!(left(&docker.host).await.matches("running").count(), 2);
}

/// More than one thread, because the clean-up after it blocks one. An upload that the worker had
/// begun would then stay half sent, and Docker waits for that before it removes the container.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_stuck_container_does_not_keep_the_others_open() {
    let docker = TestDocker::new();
    let odd = OddDocker::new();
    let backend = Docker::new(&docker.host, helpers())
        .at(odd.api())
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
    odd.follow(move |line| match line.contains(&whole_id) {
        true => Then::NeverAnswer,
        false => Then::PassOn,
    });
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
    odd.follow(|_| Then::PassOn);
    wait_for(&keeper, &stuck.id, (Status::Running, PROXY)).await;
}

/// More than one thread, for the same reason.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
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
