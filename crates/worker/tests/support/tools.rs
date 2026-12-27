//! Everyday tools that need a network, and a container with what they connect to.

use std::{
    net::Ipv4Addr,
    process::{Command, Stdio},
};

use tokio::{
    net::TcpStream,
    time::{Duration, sleep},
};

use super::Helper;

pub const IMAGE: &str = "swarm-test-tools";
/// Has two addresses, but only the one for IPv4 leads somewhere.
pub const NAME: &str = "both.test";
const SSH: u16 = 17022;
const DATABASE: u16 = 17432;
const WEB: u16 = 17080;

/// Ends when dropped.
pub struct Services(String);

impl Services {
    /// Listens on one of this computer's addresses.
    pub async fn start(address: Ipv4Addr) -> Self {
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
        docker(&[&run[..], &[IMAGE, "sh", "-c", &script]].concat());
        for port in [SSH, DATABASE, WEB] {
            let mut tries = 0;
            while TcpStream::connect((address, port)).await.is_err() {
                tries += 1;
                assert!(tries < 300, "nothing listens on {port}");
                sleep(Duration::from_millis(100)).await;
            }
        }
        services
    }
}

impl Drop for Services {
    fn drop(&mut self) {
        let mut docker = Command::new("docker");
        let _ = docker.args(["rm", "-f", &self.0]).output();
    }
}

pub fn make_image() {
    let file = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/support/tools.Dockerfile"
    );
    let build = Command::new("docker")
        .args(["build", "-q", "-t", IMAGE, "-"])
        .stdin(std::fs::File::open(file).unwrap())
        .stdout(Stdio::null())
        .status();
    assert!(build.unwrap().success());
}

fn docker(arguments: &[&str]) {
    let done = Command::new("docker").args(arguments).output().unwrap();
    assert!(done.status.success(), "{done:?}");
}

/// None of them is told anything about the network.
pub async fn work(helper: &Helper) {
    let database = format!("psql -At -h {NAME} -p {DATABASE} -U postgres -c 'select 40 + 2'");
    let clone = format!("git clone -q ssh://git@{NAME}:{SSH}/home/git/shop; cat shop/page.txt");
    let fetch = format!(
        "node -e \"fetch('http://{NAME}:{WEB}').then((answer) => answer.text()).then(console.log)\""
    );
    for (script, expected) in [
        (database, "42\n"),
        (clone, "cloned\n"),
        (fetch, "fetched\n"),
    ] {
        let timed =
            format!("cd /workspace; start=$(date +%s); {script}; echo $(($(date +%s) - start))");
        let (said, errors, _) = helper.shell(&timed).await;
        let (said, seconds) = said.trim_end().rsplit_once('\n').unwrap_or_default();
        assert_eq!(format!("{said}\n"), expected, "{script}: {errors}");
        // Programs don't wait for an address that leads nowhere.
        assert!(seconds.parse::<u32>().unwrap() < 3, "{script}: {seconds} s");
    }
}
