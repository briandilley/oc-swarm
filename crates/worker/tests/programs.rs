//! Programs in sandboxes with the proxy that don't know about it. They connect as on any other
//! computer, through everything between them and the destination. The destinations are on this
//! computer, at an address that only this test has.

mod support;

use std::{
    collections::HashMap,
    net::IpAddr,
    sync::{
        Arc, LazyLock, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use rustix::process::{Resource, getrlimit, setrlimit};
use support::{
    CARDS, HAS_IPV6, Helper, OWN, TestDocker, TestQemu, export, helpers, no_agents, spec, tools,
};
use swarm_protocol::{
    PROGRAM_CONNECTIONS,
    v1::{Machine, Network as Policy, NetworkKind, Refused, Sandbox, Sandboxes, sandbox::Wanted},
};
use swarm_worker::{
    backend::{Backend, Spec},
    docker::Docker,
    keeper::Keeper,
    network::{Network, own_networks},
    outside::Outside,
    qemu::Qemu,
};
use tempfile::TempDir;
use tokio::{
    io::{AsyncWriteExt, copy},
    net::{TcpListener, TcpStream},
    sync::watch,
    task::JoinSet,
    time::sleep,
};

const ECHOES: u16 = 7003;
const CUTS_OFF: u16 = 7005;
const NOBODY: u16 = 7999;

/// What runs in the sandbox.
const CLIENT: &str = r#"
const net = require('net'), dgram = require('dgram'), dns = require('dns').promises, crypto = require('crypto')
// Closed at the end, so that Node ends by itself. With `process.exit()`, Node 24 sometimes waits for
// one of its threads forever, after everything was printed (nodejs/node#64274).
const opened = []
const open = (host, port) => new Promise((done, fail) => {
  const socket = net.connect({ host, port, allowHalfOpen: true }, () => done(socket))
  opened.push(() => socket.destroy())
  socket.once('error', fail)
})
const rest = async (socket) => { const all = []; for await (const part of socket) all.push(part); return Buffer.concat(all) }
const failure = (run) => run().then(() => 'connected', (error) => error.code)
const todo = {
  // Each with how long it took to hear about it.
  async connect(...places) {
    for (const place of places) {
      const split = place.lastIndexOf(':'), start = performance.now()
      const how = await failure(() => open(place.slice(0, split).replace(/[\[\]]/g, ''), place.slice(split + 1)))
      console.log(place, how, Math.round(performance.now() - start))
    }
  },
  async echo(count, bytes) {
    const one = async () => { const socket = await open('shop.test', 7003), sent = crypto.randomBytes(bytes); socket.end(sent); const same = sent.equals(await rest(socket)); console.log('.'); return same }
    const all = await Promise.allSettled(Array.from({ length: count }, one))
    console.log(all.filter(({ value }) => value).length)
  },
  async cut() { const socket = await open('shop.test', 7005); console.log(await failure(() => rest(socket))) },
  async datagram(host) {
    const socket = dgram.createSocket('udp4'), start = performance.now()
    opened.push(() => socket.close())
    const heard = new Promise((done) => socket.once('error', (error) => done(error.code)).once('message', () => done('answer')))
    await new Promise((done) => socket.connect(7003, host, done))
    socket.send('hello')
    console.log(await Promise.race([heard, new Promise((done) => setTimeout(done, 5000, 'nothing').unref())]), Math.round(performance.now() - start))
  },
  async names() {
    const one = await dns.resolve4('shop.test'), same = await dns.resolve4('SHOP.test'), other = await dns.resolve4('other.test')
    console.log(one.length, one[0] === same[0], one[0] !== other[0], await failure(() => dns.resolve6('shop.test')))
  },
  // Uses the same address of a name twice, whatever happened to that in between.
  async keep() {
    const { address } = await dns.lookup('moves.test')
    console.log(await failure(() => open(address, 7003)))
    await new Promise((done) => process.stdin.once('data', done))
    console.log(await failure(() => open(address, 7003)))
  },
}
const [what, ...how] = process.argv.slice(2)
todo[what](...how.map((one) => (isNaN(one) ? one : Number(one)))).catch((error) => console.log('FAILED', error)).finally(() => opened.forEach((close) => close()))
"#;

/// Docker's own address on this computer. An address like [`OWN`] always means the sandbox itself
/// in there, so programs need a name for that. A Mac has none, because Docker runs in a virtual machine.
static BRIDGE: LazyLock<Option<IpAddr>> = LazyLock::new(|| {
    if cfg!(target_os = "macos") {
        return None;
    }
    let networks = own_networks().unwrap();
    let mut bridges = networks.iter().filter(|one| one.interface == "docker0");
    Some(bridges.find(|one| one.address.is_ipv4()).unwrap().address)
});

/// Whether that name leads to this computer's metadata service by now.
static MOVED: AtomicBool = AtomicBool::new(false);

/// The names of this test. Nothing here asks a real name server.
fn known(name: &str) -> Option<Option<IpAddr>> {
    LOOKED_UP.lock().unwrap().push(name.into());
    Some(match name {
        "shop.test" | "other.test" | tools::NAME => Some(OWN.0.into()),
        "moves.test" if !MOVED.load(Ordering::Relaxed) => Some(OWN.0.into()),
        "moves.test" | "metadata.test" => Some("169.254.169.254".parse().unwrap()),
        "gone.test" => None,
        // Not the one that tests on a Mac use.
        _ => Some("127.0.0.9".parse().unwrap()),
    })
}

/// Every name that the worker really asked about.
static LOOKED_UP: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// Only this test's own addresses, in place of what is public.
fn network() -> Network {
    Network::with_names(
        4096,
        |address| address == OWN.0 || Some(address) == *BRIDGE,
        known,
    )
}

/// A sandbox, and the worker around it.
struct Home {
    keeper: Keeper,
    backend: &'static str,
    /// Never locked.
    _lock: watch::Sender<bool>,
    sandbox: Spec,
    /// Ends last, because the image is in there.
    _state: TempDir,
}

impl Home {
    /// In a virtual machine with the files of a container image.
    async fn in_virtual_machine(image: &str, network: Network) -> Self {
        // Makes the other image if it's missing.
        drop(TestQemu::new());
        let target = concat!(env!("CARGO_MANIFEST_DIR"), "/../../target");
        let state = tempfile::tempdir_in(target).unwrap();
        let files = state.path().join("files");
        export(image, &files);
        let paths = [state.path(), &files].map(|path| path.to_str().unwrap());
        support::prepare(&[
            "--state-dir",
            paths[0],
            "--name",
            "node",
            "--files",
            paths[1],
        ]);
        let qemu = Qemu::new(
            state.path().join("qemu"),
            &format!("test-{}", uuid::Uuid::new_v4()),
            env!("CARGO_BIN_EXE_swarm-worker").into(),
            helpers(),
            Arc::new(Outside::new(0)),
        );
        let sandbox = Spec {
            cpu_millis: 2000,
            memory_mb: 768,
            ..spec("node")
        };
        Self::start("qemu", Arc::new(qemu), sandbox, network, state).await
    }

    async fn in_container(docker: &TestDocker, image: &str, network: Network) -> Self {
        let sandbox = Spec {
            cpu_millis: 2000,
            memory_mb: 768,
            ..spec(image)
        };
        let backend = Docker::new(&docker.host, helpers());
        let state = tempfile::tempdir().unwrap();
        Self::start("docker", Arc::new(backend), sandbox, network, state).await
    }

    /// The same sandbox with a new worker.
    async fn restarted(self, docker: &TestDocker, network: Network) -> Self {
        let (sandbox, state) = (self.sandbox.clone(), tempfile::tempdir().unwrap());
        drop(self);
        let backend = Docker::new(&docker.host, helpers());
        Self::start("docker", Arc::new(backend), sandbox, network, state).await
    }

    async fn start(
        name: &'static str,
        backend: Arc<dyn Backend>,
        sandbox: Spec,
        network: Network,
        state: TempDir,
    ) -> Self {
        // Only shown for a test that fails.
        let log = tracing_subscriber::fmt().with_max_level(tracing::Level::WARN);
        let _ = log.with_test_writer().try_init();
        let (lock, unlocked) = watch::channel(false);
        let backends = HashMap::from([(name, backend)]);
        let home = Self {
            keeper: Keeper::start(backends, network, unlocked, no_agents()),
            backend: name,
            _lock: lock,
            sandbox,
            _state: state,
        };
        home.allow(false, &[]);
        let write = format!("cat > /tmp/client.js <<'END'\n{CLIENT}\nEND");
        assert_eq!(home.shell(&write).await, "");
        home
    }

    fn allow(&self, public: bool, destinations: &[&str]) {
        let sandbox = Sandbox {
            id: self.sandbox.id.clone(),
            owner_id: self.sandbox.owner.clone(),
            machine_id: self.sandbox.machine.clone(),
            wanted: Wanted::Running.into(),
            backend: self.backend.into(),
            image: self.sandbox.image.clone(),
            cpu_millis: self.sandbox.cpu_millis,
            memory_mb: self.sandbox.memory_mb,
            ..Default::default()
        };
        let policy = Policy {
            public,
            destinations: destinations.iter().map(|&one| one.into()).collect(),
            kind: NetworkKind::Proxy.into(),
        };
        self.keeper.want(Sandboxes {
            sandboxes: vec![sandbox],
            machines: vec![Machine {
                id: self.sandbox.machine.clone(),
                network: Some(policy),
                ..Default::default()
            }],
            ..Default::default()
        });
    }

    /// Runs a script the way a person would.
    async fn shell(&self, script: &str) -> String {
        // Only shown for a test that fails, so that the log says how far it came.
        println!("{script}");
        for _ in 0..600 {
            let (id, owner) = (&self.sandbox.id, &self.sandbox.owner);
            if let Ok(stream) = self.keeper.open(id, owner).await {
                let (stdout, stderr, _) = Helper::finish(stream, script).await;
                return stdout + &stderr;
            }
            sleep(Duration::from_millis(100)).await;
        }
        panic!("the sandbox didn't start");
    }

    async fn run(&self, what: &str) -> String {
        let said = self.shell(&format!("node /tmp/client.js {what}")).await;
        said.trim().to_owned()
    }

    /// What programs hear when they connect to each of these. They always hear it soon.
    async fn connect(&self, places: &[&str]) -> Vec<String> {
        let said = self.run(&format!("connect {}", places.join(" "))).await;
        let heard: Vec<_> = said
            .lines()
            .zip(places)
            .map(|(line, place)| {
                let words: Vec<_> = line.split(' ').collect();
                let [seen, how, time] = words[..] else {
                    panic!("{said}");
                };
                assert_eq!(seen, *place, "{said}");
                assert!(time.parse::<u32>().unwrap() < 1000, "{line}");
                how.to_owned()
            })
            .collect();
        assert_eq!(heard.len(), places.len(), "{said}");
        heard
    }

    /// What the administrator sees.
    async fn listed(&self) -> Vec<Refused> {
        let mut reports = self.keeper.reports();
        // The current look may have started before.
        for _ in 0..2 {
            reports.changed().await.unwrap();
        }
        reports.borrow().reports[0].refused.clone()
    }

    /// Only the destinations, sorted.
    async fn refused(&self) -> Vec<String> {
        let listed = self.listed().await.into_iter();
        let mut refused: Vec<_> = listed.map(|one| one.destination).collect();
        refused.sort();
        refused
    }
}

/// The destinations, until this is dropped.
async fn serve() -> JoinSet<()> {
    // Each connection has several files open. macOS starts programs with 256, and the real worker raises
    // that itself.
    let mut limit = getrlimit(Resource::Nofile);
    limit.current = Some(
        limit
            .maximum
            .unwrap_or(4096)
            .min(4096)
            .max(limit.current.unwrap_or(0)),
    );
    setrlimit(Resource::Nofile, limit).unwrap();
    let mut all = JoinSet::new();
    let bind = async |port| TcpListener::bind((OWN.0, port)).await.unwrap();
    let (echoes, cuts_off) = (bind(ECHOES).await, bind(CUTS_OFF).await);
    async fn echo(mut stream: TcpStream) -> std::io::Result<()> {
        let (mut from, mut to) = stream.split();
        copy(&mut from, &mut to).await?;
        to.shutdown().await
    }
    all.spawn(async move {
        loop {
            tokio::spawn(echo(echoes.accept().await.unwrap().0));
        }
    });
    all.spawn(async move {
        loop {
            let (mut stream, _) = cuts_off.accept().await.unwrap();
            stream.write_all(&[1; 5000]).await.unwrap();
            // Otherwise the program may not hear what came before.
            sleep(Duration::from_millis(300)).await;
            stream.set_zero_linger().unwrap();
        }
    });
    all
}

/// The same for every backend.
async fn programs_connect_by_the_same_rules(home: &Home) {
    const REFUSED: &str = "ECONNREFUSED";
    let _services = serve().await;
    // Another backend's test may have moved it.
    MOVED.store(false, Ordering::Relaxed);
    let (shop, other) = (
        format!("shop.test:{ECHOES}"),
        format!("other.test:{ECHOES}"),
    );
    home.allow(
        false,
        &[
            &shop,
            &format!("shop.test:{CUTS_OFF}"),
            &format!("shop.test:{NOBODY}"),
            &format!("moves.test:{ECHOES}"),
            "metadata.test",
            "*.inside.test",
            "gone.test",
        ],
    );
    assert_eq!(home.run("names").await, "1 true true ENODATA");
    // Only names that are approved with some port are ever looked up. Programs hear at once if one
    // of those doesn't exist, and about others when they connect.
    LOOKED_UP.lock().unwrap().clear();
    assert_eq!(home.connect(&["gone.test:443"]).await, ["ENOTFOUND"]);
    assert_eq!(home.connect(&["secret.other.test:443"]).await, [REFUSED]);
    let looked_up = std::mem::take(&mut *LOOKED_UP.lock().unwrap());
    assert!(
        looked_up.iter().all(|name| name == "gone.test"),
        "{looked_up:?}"
    );
    assert!(!looked_up.is_empty());
    // Another name or no name for the same place isn't approved, nor is another port.
    let places = [&*shop, &other, "shop.test:22", "example.com:443"];
    let heard = home.connect(&places).await;
    assert_eq!(heard, ["connected", REFUSED, REFUSED, REFUSED]);
    // Approved names that lead to somewhere private. Only the last one isn't there at all.
    let nobody = format!("shop.test:{NOBODY}");
    let places = ["metadata.test:80", "a.inside.test:443", &nobody];
    assert_eq!(home.connect(&places).await, [REFUSED; 3]);
    let refused = home.refused().await;
    let expected = [
        "a.inside.test",
        "example.com",
        "metadata.test",
        &other,
        "secret.other.test",
        "shop.test:22",
    ];
    assert_eq!(refused, expected);

    // Everything arrives, in both directions, and more than fit wait for their turn.
    let last = |said: String| said.lines().last().unwrap_or_default().to_owned();
    assert_eq!(last(home.run("echo 20 2000000").await), "20");
    let more = PROGRAM_CONNECTIONS + 50;
    assert_eq!(
        last(home.run(&format!("echo {more} 1000")).await),
        more.to_string()
    );
    // A connection that breaks off doesn't look like one that ended.
    assert_eq!(home.run("cut").await, "ECONNRESET");

    // An address that a program keeps is only worth as much as its name is at that moment.
    let kept = "(sleep 4; echo) | node /tmp/client.js keep";
    let moves = async {
        sleep(Duration::from_secs(2)).await;
        MOVED.store(true, Ordering::Relaxed);
    };
    let (kept, ()) = tokio::join!(home.shell(kept), moves);
    assert_eq!(kept, format!("connected\n{REFUSED}\n"));

    // Without a name, it is the address that counts.
    if let Some(bridge) = *BRIDGE {
        let direct = TcpListener::bind((bridge, 0)).await.unwrap();
        let itself = direct.local_addr().unwrap().to_string();
        home.allow(false, &[&itself]);
        let places = [&*itself, &shop];
        assert_eq!(home.connect(&places).await, ["connected", REFUSED]);
        home.allow(true, &[]);
        assert_eq!(home.connect(&[&itself]).await, ["connected"]);
    }
    home.allow(true, &[]);
    let places = [&*shop, &other, "shop.test:25"];
    let heard = home.connect(&places).await;
    assert_eq!(heard, ["connected", "connected", REFUSED]);

    // Nothing else than connections works, and nobody waits for an answer.
    for host in ["shop.test", "203.0.113.9"] {
        let heard = home.run(&format!("datagram {host}")).await;
        let (how, time) = heard.split_once(' ').unwrap();
        assert_eq!(how, REFUSED);
        assert!(time.parse::<u32>().unwrap() < 1000, "{heard}");
    }
    let newer = [
        "[2001:db8::9]:443",
        "[2606:4700::1111]:8443",
        "[fd00::1]:80",
    ];
    let has_ipv6 = !home.shell(HAS_IPV6).await.is_empty();
    let heard = home.connect(&newer).await;
    // Without it, Linux refuses these before our device sees them.
    let how = if has_ipv6 { REFUSED } else { "EADDRNOTAVAIL" };
    assert_eq!(heard, [how; 3]);
    // The administrator sees these too, each once, and why.
    let listed = home.listed().await;
    let (udp, newer) = ("not UDP", "IPv6 addresses only work through the proxy");
    for (place, reason) in [
        (&*shop, udp),
        (&format!("203.0.113.9:{ECHOES}"), udp),
        ("[2001:db8::9]", newer),
        ("[2606:4700::1111]:8443", newer),
        ("[fd00::1]", newer),
    ] {
        let is = |one: &&Refused| one.destination == place && one.reason.contains(reason);
        let expected = usize::from(has_ipv6 || reason != newer);
        assert_eq!(
            listed.iter().filter(is).count(),
            expected,
            "{place}: {listed:?}"
        );
    }
    // An ordinary user can't change any of that.
    let change = "ip link set net0 down 2>&1; ip addr add 10.9.9.9/32 dev net0 2>&1; \
        echo nameserver 1.1.1.1 2>&1 >> /etc/resolv.conf; ls /dev/net/tun";
    home.shell(change).await;
    assert_eq!(home.connect(&[&shop]).await, ["connected"]);

    // The proxy goes on next to it, and says why it refuses something.
    home.allow(false, &[]);
    let ask = format!("printf 'CONNECT {shop} HTTP/1.1\\r\\n\\r\\n' | nc -w 5 127.0.0.1 3128");
    let said = home.shell(&ask).await;
    assert!(said.contains("isn't an approved destination"), "{said}");
}

/// With the rule of real workers.
async fn nothing_private_is_ever_reached(home: &Home) {
    home.allow(true, &[]);
    let places = [
        "169.254.169.254:80",
        "10.0.0.1:443",
        "172.17.0.1:22",
        "192.168.1.1:80",
        "100.64.0.1:80",
        "0.0.0.1:80",
        "localhost.:80",
    ];
    let heard = home.connect(&places).await;
    assert_eq!(heard, ["ECONNREFUSED"; 7]);
    let refused = home.refused().await;
    for place in &places[..6] {
        let place = place.trim_end_matches(":80").trim_end_matches(":443");
        assert!(
            refused.iter().any(|one| one == place),
            "{place}: {refused:?}"
        );
    }
}

/// These share the ports of [`OWN`], so only one runs at a time.
static ALONE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

const NODE_IMAGE: &str = "node:24-alpine";

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn programs_in_containers_connect_by_the_same_rules() {
    let (_alone, docker) = (ALONE.lock().await, TestDocker::new());
    let home = Home::in_container(&docker, NODE_IMAGE, network()).await;
    programs_connect_by_the_same_rules(&home).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn nothing_private_is_ever_reached_from_containers() {
    let (_alone, docker) = (ALONE.lock().await, TestDocker::new());
    let home = Home::in_container(&docker, NODE_IMAGE, Network::new(100)).await;
    nothing_private_is_ever_reached(&home).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[cfg_attr(
    target_os = "macos",
    ignore = "its services use the host's network, which on a Mac is that of Docker's virtual machine"
)]
async fn everyday_tools_need_no_settings_in_containers_with_the_proxy() {
    let (_alone, docker) = (ALONE.lock().await, TestDocker::new());
    let image = tools::make_image();
    let _services = tools::Services::start(&image, OWN.0).await;
    let home = Home::in_container(&docker, &image, network()).await;
    home.allow(true, &[]);
    let (id, owner) = (&home.sandbox.id, &home.sandbox.owner);
    let open = async || home.keeper.open(id, owner).await.unwrap();
    tools::work_with(open, Duration::from_secs(2)).await;
}

/// As after the worker restarts. More than are made at the same time.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn many_containers_get_their_devices_at_once() {
    let docker = TestDocker::new();
    let sandboxes: Vec<_> = (0..12).map(|_| spec(support::IMAGE)).collect();
    for sandbox in &sandboxes {
        docker.backend.create(sandbox).await.unwrap();
    }
    let connect = sandboxes.iter().map(async |sandbox| {
        let connections = docker.backend.connections(&sandbox.id).await.unwrap();
        let on = docker.inside(&sandbox.id, CARDS).await;
        assert_eq!(on, "lo\nnet0");
        connections
    });
    let _connections = futures_util::future::join_all(connect).await;
    assert_eq!(docker.backend.readiness().await.device_problem, None);
}

/// Neither its programs nor root in there, which has no rights either.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn nobody_in_a_container_can_take_or_change_its_device() {
    let (_alone, docker) = (ALONE.lock().await, TestDocker::new());
    let _services = serve().await;
    let home = Home::in_container(&docker, NODE_IMAGE, network()).await;
    home.allow(true, &[]);
    let shop = format!("shop.test:{ECHOES}");
    assert_eq!(home.connect(&[&shop]).await, ["connected"]);
    let attack = "for p in /proc/[0-9]*; do
            tr '\\0' ' ' < $p/cmdline 2>/dev/null | grep -q '^/.swarm/helper network' || continue
            echo found
            kill -9 ${p#/proc/} 2>/dev/null && echo KILLED
            ls $p/fd 2>/dev/null | grep -q . && echo LISTED
            head -c 1 $p/mem >/dev/null 2>&1 && echo READ
        done
        ip link set net0 down 2>/dev/null && echo DOWN
        ip addr add 10.9.9.9/32 dev net0 2>/dev/null && echo ADDED
        ip route add 10.0.0.0/8 dev lo 2>/dev/null && echo ROUTED
        mknod /tmp/tun c 10 200 2>/dev/null && echo MADE
        /.swarm/helper make-network other 2>/dev/null && echo HANDED OVER
        su -s /bin/sh nobody -c true 2>/dev/null && echo CHANGED USER
        true";
    let name = &*format!("swarm-{}", home.sandbox.id);
    for user in ["1000", "0"] {
        let said = docker_says(&["exec", "-u", user, name, "sh", "-c", attack]).await;
        assert_eq!(said, "found\n", "{user}");
    }

    // Whoever takes the place of our helper gets nothing, not even as root.
    let joined = format!("--network=container:{name}");
    let folder = helpers()[0].canonicalize().unwrap();
    let folder = format!("{}:/ours:ro", folder.display());
    let ours = format!("/ours/swarm-helper-{}", std::env::consts::ARCH);
    let make = ["run", "--rm", &joined, "--cap-add=NET_ADMIN"];
    let make = [&make[..], &["--device=/dev/net/tun", "-v", &folder]].concat();
    let make = [&make[..], &[support::IMAGE, &ours, "make-network"]].concat();
    let ours = "/.swarm/helper";
    // Root would become our helper's user, which it has no right for here.
    let (other, nobody) = ("someone else took", "refused");
    for (user, place, why) in [("1000", "first", other), ("0", "second", nobody)] {
        docker_says(&["exec", "-d", "-u", user, name, ours, "network", place]).await;
        sleep(Duration::from_millis(500)).await;
        let said = docker_says(&[&make[..], &[place]].concat()).await;
        assert!(said.contains(why), "{user}: {said}");
    }
    // Our helper takes nothing from anyone in there either.
    let waits = [
        "exec", "-u", "64998", name, "timeout", "3", ours, "network", "third",
    ];
    let hand_over = async {
        sleep(Duration::from_secs(1)).await;
        for user in ["1000", "0"] {
            docker_says(&["exec", "-u", user, name, ours, "make-network", "third"]).await;
        }
    };
    let (said, ()) = tokio::join!(docker_says(&waits), hand_over);
    assert_eq!(said, "waiting\n");
    assert_eq!(home.connect(&[&shop]).await, ["connected"]);
}

/// Everything that a command of Docker prints.
async fn docker_says(arguments: &[&str]) -> String {
    let mut docker = tokio::process::Command::new("docker");
    let done = docker.args(arguments).output().await.unwrap();
    String::from_utf8_lossy(&[done.stdout, done.stderr].concat()).into_owned()
}

/// One that only waits for data would otherwise wait forever.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn programs_in_containers_notice_when_the_worker_restarts() {
    let (_alone, docker) = (ALONE.lock().await, TestDocker::new());
    let _services = serve().await;
    let home = Home::in_container(&docker, NODE_IMAGE, network()).await;
    home.allow(true, &[]);
    let wait = "cat > /tmp/wait.js <<'END'
const fs = require('fs'), say = (what) => fs.appendFileSync('/tmp/heard', what + ' ')
const socket = require('net').connect(7003, 'shop.test', () => say('connected'))
socket.on('error', (error) => say(error.code)).on('end', () => say('end'))
END
        setsid node /tmp/wait.js > /dev/null 2>&1 < /dev/null &
        for _ in $(seq 100); do grep -q connected /tmp/heard 2>/dev/null && break; sleep 0.1; done
        cat /tmp/heard";
    assert_eq!(home.shell(wait).await, "connected ");
    let home = home.restarted(&docker, network()).await;
    home.allow(true, &[]);
    let shop = format!("shop.test:{ECHOES}");
    assert_eq!(home.connect(&[&shop]).await, ["connected"]);
    let look = "for _ in $(seq 50); do grep -q 'connected .' /tmp/heard && break; sleep 0.1; done
        cat /tmp/heard";
    assert_eq!(home.shell(look).await, "connected ECONNRESET ");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_container_without_a_device_still_has_the_proxy() {
    let (_alone, docker) = (ALONE.lock().await, TestDocker::new());
    let _services = serve().await;
    let sandbox = spec(NODE_IMAGE);
    let backend = Docker::new(&docker.host, helpers()).making_devices_with("/dev/net/missing");
    let backend = Arc::new(backend);
    let state = tempfile::tempdir().unwrap();
    let home = Home::start("docker", backend.clone(), sandbox, network(), state).await;
    home.allow(true, &[]);
    let shop = format!("shop.test:{ECHOES}");
    assert_eq!(home.shell(CARDS).await, "lo\n");
    let ask = format!(
        "(printf 'CONNECT {shop} HTTP/1.1\\r\\n\\r\\nhello'; sleep 1) | nc -w 5 127.0.0.1 3128"
    );
    assert!(home.shell(&ask).await.ends_with("hello"));
    // The host's page says so, but only while there is such a sandbox.
    let problem = backend.readiness().await.device_problem.unwrap();
    assert!(problem.contains("modprobe tun"), "{problem}");
    drop(home);
    for _ in 0..50 {
        if backend.readiness().await.device_problem.is_none() {
            return;
        }
        sleep(Duration::from_millis(100)).await;
    }
    panic!("the problem stays");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs QEMU and KVM. ./check runs it where it can"]
async fn programs_in_virtual_machines_connect_by_the_same_rules() {
    let _alone = ALONE.lock().await;
    let home = Home::in_virtual_machine(NODE_IMAGE, network()).await;
    programs_connect_by_the_same_rules(&home).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs QEMU and KVM. ./check runs it where it can"]
async fn nothing_private_is_ever_reached_from_virtual_machines() {
    let _alone = ALONE.lock().await;
    let home = Home::in_virtual_machine(NODE_IMAGE, Network::new(100)).await;
    nothing_private_is_ever_reached(&home).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs QEMU and KVM. ./check runs it where it can"]
async fn everyday_tools_need_no_settings_in_virtual_machines_with_the_proxy() {
    let _alone = ALONE.lock().await;
    let image = tools::make_image();
    let _services = tools::Services::start(&image, OWN.0).await;
    let home = Home::in_virtual_machine(&image, network()).await;
    home.allow(true, &[]);
    let (id, owner) = (&home.sandbox.id, &home.sandbox.owner);
    let open = async || home.keeper.open(id, owner).await.unwrap();
    tools::work_with(open, Duration::from_secs(2)).await;
}
