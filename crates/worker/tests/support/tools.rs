//! Everyday tools that need a network, and a container with what they connect to.

use std::{
    hash::{DefaultHasher, Hash, Hasher},
    io::Write,
    net::Ipv4Addr,
    process::{Command, Stdio},
};

use swarm_protocol::streams::Stream;
use tokio::{
    net::TcpStream,
    time::{Duration, Instant, sleep},
};

use super::Helper;

const DOCKERFILE: &str = include_str!("tools.Dockerfile");
/// Has two addresses, but only the one for IPv4 leads somewhere.
pub const NAME: &str = "both.test";
const SSH: u16 = 17022;
const DATABASE: u16 = 17432;
const WEB: u16 = 17080;

/// Ends when dropped.
pub struct Services(String);

impl Services {
    /// Listens on one of this computer's addresses.
    pub async fn start(image: &str, address: Ipv4Addr) -> Self {
        let services = Self(format!("swarm-test-tools-{}", uuid::Uuid::new_v4()));
        let script = format!(
            "/usr/sbin/sshd -p {SSH} -o ListenAddress={address}
             su postgres -c 'postgres -D ~/data -h {address} -p {DATABASE}' &
             exec node -e \"require('http').createServer((_, answer) => answer.end('fetched'))
                 .listen({WEB}, '{address}')\""
        );
        let run = [
            "run",
            "-d",
            "--init",
            "--network=host",
            "--name",
            &services.0,
        ];
        docker(&[&run[..], &[image, "sh", "-c", &script]].concat());
        for port in [SSH, DATABASE, WEB] {
            let mut tries = 0;
            while TcpStream::connect((address, port)).await.is_err() {
                tries += 1;
                assert!(tries < 300, "nothing listens on {port}");
                sleep(Duration::from_millis(100)).await;
            }
        }
        // A new database can take seconds for its first connection, wherever that comes from. It
        // already listens a little before that, and then says that it is still starting.
        let ask = format!(
            "for _ in $(seq 100); do
                 psql -h {address} -p {DATABASE} -U postgres -c 'select 1' && exit
                 sleep 0.2
             done; exit 1"
        );
        docker(&["exec", &services.0, "sh", "-c", &ask]);
        services
    }
}

impl Drop for Services {
    fn drop(&mut self) {
        let mut docker = Command::new("docker");
        let _ = docker.args(["rm", "-f", &self.0]).output();
    }
}

/// Returns its name. That says what it was made from, because another version of this project
/// may make its own at the same time.
pub fn make_image() -> String {
    // Docker refuses one of two builds that make the same image at once, if it had nothing of it before.
    static NAME: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    NAME.get_or_init(build_image).clone()
}

fn build_image() -> String {
    let mut version = DefaultHasher::new();
    DOCKERFILE.hash(&mut version);
    let name = format!("swarm-test-tools:{:016x}", version.finish());
    let build = Command::new("docker")
        .args(["build", "-q", "-t", &name, "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn();
    let mut build = build.unwrap();
    let mut file = build.stdin.take().unwrap();
    file.write_all(DOCKERFILE.as_bytes()).unwrap();
    drop(file);
    assert!(build.wait().unwrap().success());
    name
}

fn docker(arguments: &[&str]) {
    let done = Command::new("docker").args(arguments).output().unwrap();
    assert!(done.status.success(), "{done:?}");
}

/// None of them is told anything about the network. Each has to be done before `limit`.
pub async fn work(helper: &Helper, limit: Duration) {
    work_with(async || helper.open().await, limit).await;
}

/// The same with streams to a sandbox's helper.
pub async fn work_with(open: impl AsyncFn() -> Stream, limit: Duration) {
    let database = format!("psql -At -h {NAME} -p {DATABASE} -U postgres -c 'select 40 + 2'");
    let clone = format!("git clone -q ssh://git@{NAME}:{SSH}/home/git/shop; cat shop/page.txt");
    // Node only gives each address of a name 250 ms, which can be too short on a busy computer.
    // With more, it also has to notice at once that the other one leads nowhere.
    let fetch = format!(
        "node --network-family-autoselection-attempt-timeout=5000 -e \"fetch('http://{NAME}:{WEB}').then((answer) => answer.text()).then(console.log)\""
    );
    for (script, expected) in [
        (database, "42\n"),
        (clone, "cloned\n"),
        (fetch, "fetched\n"),
    ] {
        let start = Instant::now();
        let script = format!("cd /workspace; {script}");
        let (said, errors, _) = Helper::finish(open().await, &script).await;
        let took = start.elapsed();
        assert_eq!(said, expected, "{script}: {errors}");
        // Programs don't wait for an address that leads nowhere.
        assert!(took < limit, "{script}: {took:?}, not {limit:?}");
    }
}
