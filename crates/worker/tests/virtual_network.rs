//! The normal network of virtual machines, which goes through our helper and the worker. The
//! other sides are all in this test, at an address that only exists for its sandboxes.

mod support;

use std::{
    fs,
    net::{Ipv4Addr, SocketAddr},
    path::Path,
    process::Command,
    sync::LazyLock,
    time::{Duration, Instant},
};

use support::{Helper, PROXY, TestQemu, spec, tools};
use swarm_protocol::{VM_NETWORK_CONNECTIONS, v1::NetworkKind};
use swarm_worker::{
    backend::{Backend, Spec},
    outside::Outside,
};
use tempfile::TempDir;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream, UdpSocket},
    task::JoinSet,
    time::sleep,
};

const NORMAL: NetworkKind = NetworkKind::Normal;
/// Only for documentation, so no real network has it.
const HERE: Ipv4Addr = Ipv4Addr::new(198, 51, 100, 1);
/// Taken by whoever uses an address.
const TAKEN: u16 = 7000;
const SENDS: u16 = 7001;
const COUNTS: u16 = 7002;
const ECHOES: u16 = 7003;
const READS_LATE: u16 = 7004;
const CUTS_OFF: u16 = 7005;
const DATAGRAMS: u16 = 7006;
const NAMES: u16 = 7053;
const NOBODY: u16 = 7999;

/// What runs in the sandbox.
const CLIENT: &str = r#"
const net = require('net'), dgram = require('dgram'), dns = require('dns'), crypto = require('crypto')
const HERE = '198.51.100.1'
// Its usual 250 ms for each address of a name can be too short on a busy computer. With more, it also
// has to notice at once that the other one leads nowhere.
net.setDefaultAutoSelectFamilyAttemptTimeout(5000)
const sum = (bytes) => crypto.createHash('sha256').update(bytes).digest('hex')
const open = (port, host = HERE) => new Promise((done, fail) => {
  const socket = net.connect({ port, host, allowHalfOpen: true }, () => done(socket))
  socket.once('error', fail)
})
const rest = async (socket) => { const all = []; for await (const part of socket) all.push(part); return Buffer.concat(all) }
const timed = async (run) => { const start = performance.now(); const result = await run(); return `${result} ${Math.round(performance.now() - start)}` }
const failure = (run) => run().then(() => 'connected', (error) => error.code)
const todo = {
  async receive(bytes) { const socket = await open(7001); socket.end(String(bytes)); let n = 0; for await (const part of socket) n += part.length; return n },
  async send(bytes) {
    const socket = await open(7002), part = Buffer.alloc(1 << 20, 7)
    for (let left = bytes; left > 0; left -= part.length) if (!socket.write(part.subarray(0, left))) await new Promise((next) => socket.once('drain', next))
    socket.end()
    return String(await rest(socket))
  },
  // Each side ends on its own, and what comes back has to be the same. Says when each is done, so
  // that only waiting too long for the next one counts as stuck.
  async echo(count, bytes) {
    const one = async () => { const socket = await open(7003), sent = crypto.randomBytes(bytes); socket.end(sent); const same = sum(await rest(socket)) === sum(sent); console.log(); return same }
    const all = await Promise.allSettled(Array.from({ length: count }, one))
    return all.filter(({ value }) => value).length
  },
  async stuck(count) {
    for (let n = 0; n < count; n++) open(7004).then((socket) => { socket.on('error', () => {}); socket.write(Buffer.alloc(4 << 20)) }, () => {})
    await new Promise(() => setInterval(() => {}, 1000))
  },
  async cut() { const socket = await open(7005); return failure(() => rest(socket)) },
  refused: () => timed(() => failure(() => open(7999))),
  blocked: (...hosts) => Promise.all(hosts.map((host) => failure(() => open(7003, host)))),
  async datagrams() {
    const socket = dgram.createSocket('udp4'), sizes = []
    for (const size of [1, 1400, 9000, 65507]) {
      const sent = crypto.randomBytes(size)
      socket.send(sent, 7006, HERE)
      const [answer, from] = await new Promise((done) => socket.once('message', (...all) => done(all)))
      if (sum(answer) !== sum(sent) || from.address !== HERE || from.port !== 7006) throw new Error('wrong')
      sizes.push(size)
    }
    return sizes
  },
  name: () => timed(async () => (await dns.promises.resolve4('both.test')).join()),
  // This name also has an IPv6 address, which leads nowhere.
  both: () => timed(async () => (await dns.promises.lookup('both.test', { all: true })).length && (await open(7003, 'both.test')).remoteAddress),
}
const [what, ...how] = process.argv.slice(2)
todo[what](...how.map((one) => (isNaN(one) ? one : Number(one)))).then((all) => console.log(String(all)), (error) => console.log('FAILED', error)).finally(() => process.exit())
"#;

/// An image with Node, and its sandboxes' way out.
struct Place {
    qemu: TestQemu,
    /// Ends last, because the image is in there.
    state: TempDir,
}

impl Place {
    fn new(outside: Outside) -> Self {
        Self::with("node:24-alpine", outside)
    }

    fn with(image: &str, outside: Outside) -> Self {
        // Makes the other image if it's missing.
        drop(TestQemu::new());
        let target = concat!(env!("CARGO_MANIFEST_DIR"), "/../../target");
        let state = tempfile::tempdir_in(target).unwrap();
        export(image, &state.path().join("files"));
        let host = format!("test-{}", uuid::Uuid::new_v4());
        let qemu = TestQemu::connected(&host, state.path().join("qemu"), outside);
        let place = Self { qemu, state };
        place.prepare("node");
        place
    }

    fn prepare(&self, name: &str) {
        let state = self.state.path();
        let files = state.join("files");
        support::prepare(&[
            "--state-dir",
            state.to_str().unwrap(),
            "--name",
            name,
            "--files",
            files.to_str().unwrap(),
        ]);
    }

    async fn sandbox(&self) -> (Spec, Helper) {
        let sandbox = Spec {
            cpu_millis: 2000,
            memory_mb: 768,
            network: NORMAL,
            ..spec("node")
        };
        self.qemu.backend.create(&sandbox).await.unwrap();
        let helper = self.helper(&sandbox).await;
        (sandbox, helper)
    }

    async fn helper(&self, sandbox: &Spec) -> Helper {
        let helper = Helper::connect(&self.qemu.backend, &sandbox.id).await;
        let write = format!("cat > /tmp/client.js <<'END'\n{CLIENT}\nEND");
        assert_eq!(helper.shell(&write).await.2, 0);
        helper
    }
}

/// The files of a container image.
fn export(image: &str, to: &Path) {
    let to = to.display();
    let script = format!(
        "c=$(docker create {image}) && docker export $c | gzip -1 > {to}; docker rm $c >/dev/null"
    );
    let done = Command::new("sh").args(["-c", &script]).status().unwrap();
    assert!(done.success());
}

async fn run(helper: &Helper, what: &str) -> String {
    // Only shown for a test that fails, so that the log says how far it came.
    println!("{what}");
    let (out, errors, _) = helper.shell(&format!("node /tmp/client.js {what}")).await;
    assert_eq!(errors, "", "{what}");
    out.trim().to_owned()
}

/// The time in milliseconds that comes last.
fn split_time(answer: &str) -> (&str, u64) {
    let split = answer.rsplit_once(' ');
    let split = split.and_then(|(answer, time)| Some((answer, time.parse().ok()?)));
    split.unwrap_or_else(|| panic!("{answer}"))
}

/// One of this computer's many own addresses, which no other run of these tests has. So all can
/// use the same ports, which programs in the sandbox know.
static OWN: LazyLock<(Ipv4Addr, std::net::TcpListener)> = LazyLock::new(|| {
    loop {
        let [a, b, c, ..] = uuid::Uuid::new_v4().into_bytes();
        let address = Ipv4Addr::new(127, a.max(1), b, c.clamp(1, 254));
        match std::net::TcpListener::bind((address, TAKEN)) {
            Ok(taken) => return (address, taken),
            Err(error) => assert_eq!(error.kind(), std::io::ErrorKind::AddrInUse),
        }
    }
});

/// Leads to this computer, but only from the one address.
fn outside() -> Outside {
    let leads_to = |address| (address == HERE).then(|| OWN.0);
    Outside::with_rules(4096, leads_to, || {
        // The first never answers.
        [NOBODY, NAMES]
            .map(|port| SocketAddr::from((OWN.0, port)))
            .into()
    })
}

/// Every other side that these tests need. Those of one run go one after the other, because they
/// share an address.
async fn serve() -> JoinSet<()> {
    let mut all = JoinSet::new();
    let mut each = async |port, run: fn(TcpStream) -> _| {
        let listener = TcpListener::bind((OWN.0, port)).await.unwrap();
        all.spawn(async move {
            loop {
                let (stream, _) = listener.accept().await.unwrap();
                tokio::spawn(run(stream));
            }
        });
    };
    type Served = std::pin::Pin<Box<dyn Future<Output = std::io::Result<()>> + Send>>;
    fn sends(mut stream: TcpStream) -> Served {
        Box::pin(async move {
            let mut count = String::new();
            stream.read_to_string(&mut count).await?;
            let mut left: usize = count.parse().unwrap();
            let part = vec![9; 1 << 18];
            while left > 0 {
                let length = left.min(part.len());
                stream.write_all(&part[..length]).await?;
                left -= length;
            }
            stream.shutdown().await
        })
    }
    fn counts(mut stream: TcpStream) -> Served {
        Box::pin(async move {
            let received = tokio::io::copy(&mut stream, &mut tokio::io::sink()).await?;
            stream.write_all(received.to_string().as_bytes()).await?;
            stream.shutdown().await
        })
    }
    fn echoes(mut stream: TcpStream) -> Served {
        Box::pin(async move {
            let (mut from, mut to) = stream.split();
            tokio::io::copy(&mut from, &mut to).await?;
            to.shutdown().await
        })
    }
    fn reads_late(mut stream: TcpStream) -> Served {
        Box::pin(async move {
            sleep(Duration::from_secs(20)).await;
            tokio::io::copy(&mut stream, &mut tokio::io::sink()).await?;
            // Never says that it is done.
            std::future::pending().await
        })
    }
    fn cuts_off(mut stream: TcpStream) -> Served {
        Box::pin(async move {
            stream.write_all(&[1; 5000]).await?;
            sleep(Duration::from_millis(300)).await;
            stream.set_zero_linger()
        })
    }
    each(SENDS, sends).await;
    each(COUNTS, counts).await;
    each(ECHOES, echoes).await;
    each(READS_LATE, reads_late).await;
    each(CUTS_OFF, cuts_off).await;
    let bind = async |port| UdpSocket::bind((OWN.0, port)).await.unwrap();
    let (datagrams, names) = (bind(DATAGRAMS).await, bind(NAMES).await);
    let silent = bind(NOBODY).await;
    all.spawn(async move {
        let _silent = silent;
        std::future::pending().await
    });
    all.spawn(async move {
        let mut datagram = vec![0; 65535];
        loop {
            let (length, from) = datagrams.recv_from(&mut datagram).await.unwrap();
            let _ = datagrams.send_to(&datagram[..length], from).await;
        }
    });
    all.spawn(async move {
        let mut question = vec![0; 1500];
        loop {
            let (length, from) = names.recv_from(&mut question).await.unwrap();
            let _ = names.send_to(&answer(&question[..length]), from).await;
        }
    });
    all
}

/// Every name has two addresses, but only the older kind leads somewhere.
fn answer(question: &[u8]) -> Vec<u8> {
    let name = question[12..].iter().position(|&byte| byte == 0).unwrap();
    let kind = question[12 + name + 2];
    let mut answer = question[..12 + name + 5].to_vec();
    let address: &[u8] = match kind {
        1 => &HERE.octets(),
        28 => &[0x20, 1, 0xd, 0xb8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1],
        _ => &[],
    };
    answer[2..4].copy_from_slice(&[0x81, 0x80]);
    let answers = u8::from(!address.is_empty());
    answer[6..12].copy_from_slice(&[0, answers, 0, 0, 0, 0]);
    if answers > 0 {
        answer.extend([0xc0, 12, 0, kind, 0, 1, 0, 0, 0, 60, 0, address.len() as u8]);
        answer.extend(address);
    }
    answer
}

fn memory_mb() -> u64 {
    let status = fs::read_to_string("/proc/self/status").unwrap();
    let mut lines = status.lines();
    let line = lines
        .find_map(|line| line.strip_prefix("RssAnon:"))
        .unwrap();
    line.split_whitespace()
        .next()
        .unwrap()
        .parse::<u64>()
        .unwrap()
        / 1024
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs QEMU and KVM. ./check runs it where it can"]
async fn virtual_machines_can_have_the_normal_network() {
    let place = Place::new(outside());
    let _services = serve().await;
    let (sandbox, helper) = place.sandbox().await;
    let backend = &place.qemu.backend;

    // Correct in both directions, also for many at once and for those that end by half.
    assert_eq!(run(&helper, "receive 50000000").await, "50000000");
    assert_eq!(run(&helper, "send 50000000").await, "50000000");
    assert_eq!(run(&helper, "echo 100 200000").await, "100");
    // More than fit wait for their turn. Linux asks again after 1, 3, 7 and then 15 seconds.
    let more = VM_NETWORK_CONNECTIONS + 100;
    let all = run(&helper, &format!("echo {more} 1000")).await;
    assert_eq!(all, more.to_string());
    assert_eq!(run(&helper, "cut").await, "ECONNRESET");
    let refused = run(&helper, "refused").await;
    let (refused, time) = split_time(&refused);
    assert_eq!(refused, "ECONNREFUSED");
    assert!(time < 1000, "{time} ms");
    assert_eq!(run(&helper, "datagrams").await, "1,1400,9000,65507");

    // Names work although the first server is silent, and so does one with an IPv6 address.
    let name = run(&helper, "name").await;
    let (name, time) = split_time(&name);
    assert_eq!(name, "198.51.100.1");
    assert!((1000..4000).contains(&time), "{time} ms");
    let both = run(&helper, "both").await;
    let (both, time) = split_time(&both);
    assert_eq!(both, "198.51.100.1");
    // From then on, nothing waits for the silent one, nor for IPv6.
    assert!(time < 1000, "{time} ms");
    assert_eq!(
        helper
            .shell("grep -v ' lo$' /proc/net/if_inet6; env | grep -i _proxy")
            .await
            .0,
        ""
    );

    // The worker decides what is within reach, and programs hear about it at once.
    let blocked = run(&helper, "blocked 203.0.113.9 198.51.100.2 0.0.0.1").await;
    assert_eq!(blocked, "ECONNREFUSED,ECONNREFUSED,ECONNREFUSED");
    // An ordinary user can't change it, and there are no ways to become another one.
    let change = "ip link set net0 down 2>&1; ip addr add 10.9.9.9/32 dev net0 2>&1";
    let refused = helper.shell(change).await.0;
    assert_eq!(refused.matches("not permitted").count(), 2, "{refused}");

    // The next start sets the network anew, and files stay.
    helper.shell("echo kept > /workspace/file").await;
    for (network, seen) in [(PROXY, "kept\n6\nlo\n"), (NORMAL, "kept\n0\nlo\nnet0\n")] {
        backend.stop(&sandbox.id).await.unwrap();
        backend.start(&sandbox.id, network).await.unwrap();
        assert_eq!(backend.list().await.unwrap()[0].network, network);
        let helper = Helper::connect(backend, &sandbox.id).await;
        let look = "cat file; env | grep -ic _proxy; ls /sys/class/net";
        assert_eq!(helper.shell(look).await.0, seen);
    }
    let helper = place.helper(&sandbox).await;
    assert_eq!(run(&helper, "echo 1 1000").await, "1");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs QEMU and KVM. ./check runs it where it can"]
async fn everyday_tools_need_no_settings_in_virtual_machines() {
    let image = tools::make_image();
    let place = Place::with(&image, outside());
    let _names = serve().await;
    let _services = tools::Services::start(&image, OWN.0).await;
    let (_, helper) = place.sandbox().await;
    // Only the first question waits for the silent name server.
    let first = run(&helper, "name").await;
    let (_, waited) = split_time(&first);
    assert!(waited >= 1000, "{waited} ms");
    tools::work(&helper, Duration::from_secs(2)).await;
}

/// A container with the normal network can't reach them either.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs QEMU and KVM. ./check runs it where it can"]
async fn containers_of_others_stay_out_of_reach() {
    let place = Place::new(Outside::new(4096));
    let (_, helper) = place.sandbox().await;
    let name = format!("swarm-test-{}", uuid::Uuid::new_v4());
    let named = format!(
        "com.docker.network.bridge.name=own{}",
        &name[name.len() - 8..]
    );
    let networks = [
        (format!("{name}-usual"), vec![]),
        (format!("{name}-named"), vec!["-o", named.as_str()]),
    ];
    let mut others = Others(Vec::new());
    for (network, options) in &networks {
        docker(&[&["network", "create"], &options[..], &[network]].concat());
        others.0.push(["network", "rm", network].map(String::from));
    }
    let gateway = "{{range .IPAM.Config}}{{.Gateway}}{{end}}";
    let host = docker(&["network", "inspect", "-f", gateway, "bridge"]);
    let published = format!("{host}::80");
    for network in ["bridge", &networks[0].0, &networks[1].0] {
        let container = format!("{name}-in-{}", others.0.len());
        let serve = "while true; do echo reached | nc -l -p 80; done";
        let run = [
            "run",
            "-d",
            "--init",
            "--name",
            &container,
            "--network",
            network,
        ];
        // Only the first one publishes something, on another port.
        let publish = ["-p", published.as_str()];
        let publish = &publish[..if network == "bridge" { 2 } else { 0 }];
        docker(&[&run[..], publish, &["alpine:3.20", "sh", "-c", serve]].concat());
        others.0.push(["rm", "-f", &container].map(String::from));
        let format = "{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}";
        let address = docker(&["inspect", "-f", format, &container]);
        // The host does reach it, so a refusal means something.
        let mut tries = 0;
        while TcpStream::connect((address.as_str(), 80)).await.is_err() {
            tries += 1;
            assert!(tries < 100, "nothing listens in {network}");
            sleep(Duration::from_millis(100)).await;
        }
        let ask = |to: &str| format!("nc -w 3 {} < /dev/null 2>&1", to.replace(':', " "));
        let direct = helper.shell(&ask(&format!("{address}:80"))).await.0;
        assert!(!direct.contains("reached"), "{network}: {direct}");
        if network == "bridge" {
            let port = docker(&["port", &container, "80/tcp"]);
            assert_eq!(helper.shell(&ask(&port)).await.0, "reached\n");
        }
    }
}

/// How to remove what a test made with Docker, in the order that it was made.
struct Others(Vec<[String; 3]>);

impl Drop for Others {
    fn drop(&mut self) {
        for remove in self.0.iter().rev() {
            let _ = Command::new("docker").args(remove).output();
        }
    }
}

fn docker(arguments: &[&str]) -> String {
    let done = Command::new("docker").args(arguments).output().unwrap();
    assert!(done.status.success(), "{arguments:?}: {done:?}");
    String::from_utf8(done.stdout).unwrap().trim().to_owned()
}

/// A sandbox can't keep the worker or its own agent from working by using the network a lot.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs QEMU and KVM. ./check runs it where it can"]
async fn a_busy_network_holds_up_nothing_else() {
    let place = Place::new(outside());
    let _services = serve().await;
    let (_sandbox, helper) = place.sandbox().await;
    let slowest = async || {
        let mut slowest = Duration::ZERO;
        for n in 0..100 {
            let asked = Instant::now();
            let said = helper
                .shell(&format!("echo {n} > /workspace/n; cat /workspace/n"))
                .await;
            assert_eq!(said.0, format!("{n}\n"));
            slowest = slowest.max(asked.elapsed());
        }
        slowest
    };
    let before = memory_mb();
    let download = helper
        .start("node /tmp/client.js receive 100000000000")
        .await;
    sleep(Duration::from_secs(1)).await;
    let time = slowest().await;
    assert!(time < Duration::from_secs(1), "{time:?} during a download");
    drop(download);

    // Nobody on the other side reads yet, so everything waits that can.
    let stuck = format!("node /tmp/client.js stuck {}", VM_NETWORK_CONNECTIONS + 100);
    let stuck = helper.start(&stuck).await;
    sleep(Duration::from_secs(5)).await;
    let time = slowest().await;
    assert!(
        time < Duration::from_secs(1),
        "{time:?} with all places taken"
    );
    let more = memory_mb().saturating_sub(before);
    assert!(more < 128, "the worker took {more} MB more");
    drop(stuck);
    // Linux remembers its connections for a minute. After that, their places are free, even
    // though the other side never says that it is done.
    let ended = Instant::now();
    let all = "timeout 10 node /tmp/client.js echo 200 1000";
    while helper.shell(all).await.0.trim() != "200" {
        assert!(ended.elapsed() < Duration::from_secs(180), "still taken");
        sleep(Duration::from_secs(5)).await;
    }
}

#[tokio::test]
#[ignore = "needs QEMU and KVM. ./check runs it where it can"]
async fn sandboxes_from_older_images_get_the_driver_from_a_newer_one() {
    let place = Place::new(outside());
    let backend = &place.qemu.backend;
    // As if the image were from before.
    let marker = place.qemu.folder.join("images/node/network");
    fs::remove_file(&marker).unwrap();
    assert_eq!(backend.readiness().await.proxy_only_images, ["node"]);
    let sandbox = Spec {
        memory_mb: 256,
        ..spec("node")
    };
    backend.create(&sandbox).await.unwrap();
    let helper = Helper::connect(backend, &sandbox.id).await;
    helper.shell("echo kept > /workspace/file").await;
    backend.stop(&sandbox.id).await.unwrap();
    let refused = backend
        .start(&sandbox.id, NORMAL)
        .await
        .unwrap_err()
        .describe();
    assert!(refused.contains("prepare-image"), "{refused}");
    // It can still be used as before.
    backend.start(&sandbox.id, PROXY).await.unwrap();
    backend.stop(&sandbox.id).await.unwrap();

    place.prepare("node");
    assert_eq!(backend.readiness().await.proxy_only_images, [""; 0]);
    backend.start(&sandbox.id, NORMAL).await.unwrap();
    let helper = Helper::connect(backend, &sandbox.id).await;
    let look = "cat /workspace/file; ls /sys/class/net";
    assert_eq!(helper.shell(look).await.0, "kept\nlo\nnet0\n");
}
