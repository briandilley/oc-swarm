//! What the tests of backends and of the helper have in common.
#![allow(dead_code, reason = "each test program uses only a part")]

#[path = "../../../server/tests/support/executable.rs"]
pub mod executable;
pub mod left;
pub mod odd_docker;
pub mod stand_in;
pub mod tools;

use std::{
    collections::HashMap,
    fs::{self, File},
    hash::{DefaultHasher, Hash, Hasher},
    io::{Read, Write},
    net::{Ipv4Addr, TcpListener},
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, LazyLock},
    time::Duration,
};

use async_trait::async_trait;
use swarm_protocol::{
    SANDBOX_CONNECTIONS, SANDBOX_REQUESTS, WORKSPACE,
    streams::{self, End, Opener, Stream},
    v1::{HelperReply, HelperRequest, NetworkKind, Run, helper_reply::Body, helper_request},
};
use swarm_worker::{
    accounts::{Accounts, SOCKET},
    agents::Program,
    backend::{
        About, Activity, Backend, Failure, Folders, Found, HOME, Io, MadeFrom, Readiness, Spec,
    },
    claude::{Claude, Source},
    docker::Docker,
    outside::Outside,
    programs::AgentPrograms,
    qemu::{Layers, Qemu, image},
};
use tempfile::TempDir;
use tokio::{
    io::{AsyncRead, AsyncWrite},
    process::Command,
    task::JoinSet,
    time::timeout,
};
use uuid::Uuid;

pub const IMAGE: &str = "alpine:3.20";
pub const PROXY: NetworkKind = NetworkKind::Proxy;
pub const NORMAL: NetworkKind = NetworkKind::Normal;
/// How long to wait for an answer.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(20);
/// Only for a step that uses up all memory. Before Linux in a virtual machine ends a program
/// for that, it throws out the files of what runs and reads them again, over and over. With
/// eight virtual machines at once, that took up to 20 seconds, and nothing in there got on.
/// Linux can stop earlier, with `min_ttl_ms`. But then it also ended programs beside others
/// that used many files, and those mostly finished without it.
pub const OUT_OF_MEMORY_TIMEOUT: Duration = Duration::from_secs(60);

pub fn spec(image: &str) -> Spec {
    Spec {
        id: Uuid::new_v4().to_string(),
        owner: "riley".into(),
        machine: "linux".into(),
        image: image.into(),
        cpu_millis: 500,
        memory_mb: 128,
        network: PROXY,
        daemon: false,
        root: false,
        root_anyway: false,
        made_from: MadeFrom::Image,
    }
}

/// Lists a container's connections. The Linux of Docker Desktop adds two to each that are always off.
/// Turning them on takes a right that no sandbox has.
pub const CARDS: &str = "ls /sys/class/net | grep -vxE 'tunl0|ip6tnl0'";

/// Says something if programs in there have IPv6, also for `::1`. Older versions of Docker, such as 20,
/// turn it off in containers.
pub const HAS_IPV6: &str = "grep ' lo$' /proc/net/if_inet6 2>/dev/null";

/// Where `./check` puts the programs that go into every sandbox.
pub fn helpers() -> Vec<PathBuf> {
    vec![concat!(env!("CARGO_MANIFEST_DIR"), "/../../target/sandbox").into()]
}

/// For tests without agent daemons.
pub fn no_agents() -> Program {
    Program {
        folders: Vec::new(),
        claude: no_claude(),
        sent: no_programs(),
    }
}

/// For tests of daemons with the worker's own program.
pub fn no_programs() -> Arc<AgentPrograms> {
    AgentPrograms::new(Path::new("/nowhere"), &[], true).unwrap()
}

pub fn no_claude() -> Arc<Claude> {
    Claude::new(PathBuf::new(), Source::default())
}

/// Docker on behalf of a host that only this test uses.
pub struct TestDocker {
    pub host: String,
    pub backend: Docker,
}

impl TestDocker {
    pub fn new() -> Self {
        let host = format!("test-{}", Uuid::new_v4());
        let backend = Docker::new(&host, helpers());
        Self { host, backend }
    }

    /// Runs a command in a sandbox, the way an attacker inside it could.
    pub async fn inside(&self, id: &str, script: &str) -> String {
        let output = Command::new("docker")
            .args(["exec", "-w", "/workspace"])
            .args([&format!("swarm-{id}"), "sh", "-c", script])
            .output()
            .await
            .unwrap();
        String::from_utf8([output.stdout, output.stderr].concat())
            .unwrap()
            .trim()
            .to_owned()
    }

    /// Puts files in a sandbox, as an image or an earlier worker could have left them.
    pub fn put(&self, id: &str, files: &[Put]) {
        let mut archive = tar::Builder::new(Vec::new());
        for (path, mode, what) in files {
            let mut header = tar::Header::new_gnu();
            header.set_mode(*mode);
            header.set_uid(0);
            header.set_gid(0);
            match what {
                What::File(contents) => {
                    header.set_size(contents.len() as u64);
                    let added = archive.append_data(&mut header, path, contents.as_bytes());
                    added.unwrap();
                }
                What::Link(target) => {
                    header.set_entry_type(tar::EntryType::Symlink);
                    header.set_size(0);
                    archive.append_link(&mut header, path, target).unwrap();
                }
                What::FolderOfTheUser => {
                    header.set_entry_type(tar::EntryType::Directory);
                    header.set_size(0);
                    header.set_uid(1000);
                    header.set_gid(1000);
                    archive
                        .append_data(&mut header, path, std::io::empty())
                        .unwrap();
                }
            }
        }
        // With `-a`, everything would belong to the container's user.
        let mut copy = std::process::Command::new("docker")
            .args(["cp", "-", &format!("swarm-{id}:/")])
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let archive = archive.into_inner().unwrap();
        copy.stdin.take().unwrap().write_all(&archive).unwrap();
        assert!(copy.wait().unwrap().success());
    }
}

/// A path, its rights and what is there.
pub type Put = (&'static str, u32, What);

pub enum What {
    File(String),
    Link(&'static str),
    FolderOfTheUser,
}

impl Drop for TestDocker {
    fn drop(&mut self) {
        left::remove_all(&self.host);
    }
}

/// QEMU on behalf of a host that only this test uses. All share one image.
pub struct TestQemu {
    pub host: String,
    pub folder: PathBuf,
    pub backend: Qemu,
}

impl TestQemu {
    pub fn new() -> Self {
        Self::for_host(&format!("test-{}", Uuid::new_v4()))
    }

    pub fn for_host(host: &str) -> Self {
        let state = concat!(env!("CARGO_MANIFEST_DIR"), "/../../target/qemu-test");
        // Another version of this project makes images of its own.
        let made = [
            include_str!("../../src/qemu/image.rs"),
            include_str!("../../../helper/src/boot.rs"),
        ];
        let mut version = DefaultHasher::new();
        made.hash(&mut version);
        let state = format!("{state}/{:08x}", version.finish() as u32);
        fs::create_dir_all(&state).unwrap();
        let only = File::create(format!("{state}/lock")).unwrap();
        only.lock().unwrap();
        let folder = PathBuf::from(&state).join("qemu");
        if !folder.join("images").join(image::NAME).exists() {
            prepare(&["--state-dir", &state]);
        }
        Self::with(host, folder)
    }

    pub fn with(host: &str, folder: PathBuf) -> Self {
        Self::connected(host, folder, Outside::new(0))
    }

    /// With sandboxes that may have the normal network.
    pub fn connected(host: &str, folder: PathBuf, outside: Outside) -> Self {
        let worker = env!("CARGO_BIN_EXE_swarm-worker");
        let outside = Arc::new(outside);
        let backend = Qemu::new(folder.clone(), host, worker.into(), helpers(), outside);
        Self {
            host: host.into(),
            folder,
            backend,
        }
    }

    pub async fn inside(&self, id: &str, script: &str) -> String {
        let helper = Helper::connect(&self.backend, id).await;
        let (stdout, stderr, _) = helper.shell(script).await;
        (stdout + &stderr).trim().to_owned()
    }
}

impl Drop for TestQemu {
    fn drop(&mut self) {
        // Its virtual machines may still be ending, and only need what they have open.
        let _ = fs::remove_dir_all(self.folder.join("sandboxes").join(&self.host));
    }
}

/// Accounts of this computer, on behalf of a host that only this test uses. Only works in the virtual
/// machine that `directly_on_the_host.rs` starts, where the program for accounts is installed.
pub struct TestAccounts {
    pub host: String,
    folder: TempDir,
    pub backend: Accounts,
}

impl TestAccounts {
    pub fn new() -> Self {
        let host = format!("test-{}", Uuid::new_v4());
        let folder = tempfile::tempdir().unwrap();
        let backend = accounts(&host, folder.path());
        Self {
            host,
            folder,
            backend,
        }
    }

    /// As after the worker has restarted.
    pub fn another_worker(&self) -> Accounts {
        accounts(&self.host, self.folder.path())
    }
}

fn accounts(host: &str, folder: &Path) -> Accounts {
    Accounts::new(folder.into(), host, Path::new(SOCKET), helpers())
}

/// One that [`TestAccounts`] can make.
pub fn account_spec() -> Spec {
    Spec {
        network: NORMAL,
        ..spec("")
    }
}

impl Drop for TestAccounts {
    fn drop(&mut self) {
        let all = fs::read_dir(self.folder.path().join("sandboxes").join(&self.host));
        for sandbox in all.into_iter().flatten().flatten() {
            let id = sandbox.file_name().into_string().unwrap();
            let mut said = String::new();
            let done = UnixStream::connect(SOCKET).and_then(|mut program| {
                writeln!(program, "1 delete {}", id.trim_start_matches('.'))?;
                program.read_to_string(&mut said)
            });
            // A second panic would hide why the test failed.
            if done.is_err() || said != "1 ok\n" {
                eprintln!("Cleaning up failed: {done:?} {said}");
            }
        }
    }
}

/// What makes the sandboxes of tests that work with all of them.
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Docker,
    Qemu,
    Accounts,
}

fn kind() -> Kind {
    match std::env::var("SWARM_TEST_BACKEND").as_deref() {
        Err(_) | Ok("docker") => Kind::Docker,
        Ok("qemu") => Kind::Qemu,
        Ok("accounts") => Kind::Accounts,
        Ok(other) => panic!("there are no tests for {other}"),
    }
}

/// Whether such a test uses virtual machines.
pub fn on_qemu() -> bool {
    kind() == Kind::Qemu
}

/// Whether such a test uses accounts of this computer.
pub fn on_the_host() -> bool {
    kind() == Kind::Accounts
}

/// Who a sandbox's programs run as. In accounts, that is also the name of its folder.
pub fn user_in(folders: &Folders) -> String {
    let own = Path::new(&folders.workspace).parent().unwrap();
    match own.file_name() {
        Some(number) => number.to_str().unwrap().into(),
        None => "1000".into(),
    }
}

/// Containers, virtual machines or accounts, for a host that only this test uses.
pub struct TestSandboxes {
    pub name: &'static str,
    image: &'static str,
    pub backend: Arc<dyn Backend>,
    owner: Owner,
}

/// Cleans up in the end.
enum Owner {
    Docker(Box<TestDocker>),
    Qemu(Box<TestQemu>),
    Accounts(Box<TestAccounts>),
}

impl TestSandboxes {
    pub fn new() -> Self {
        if on_the_host() {
            let accounts = TestAccounts::new();
            Self {
                name: "accounts",
                image: "",
                backend: Arc::new(accounts.another_worker()),
                owner: Owner::Accounts(Box::new(accounts)),
            }
        } else if on_qemu() {
            let qemu = TestQemu::new();
            let worker = env!("CARGO_BIN_EXE_swarm-worker");
            let backend = Qemu::new(
                qemu.folder.clone(),
                &qemu.host,
                worker.into(),
                helpers(),
                Arc::new(Outside::new(0)),
            );
            Self {
                name: "qemu",
                image: image::NAME,
                backend: Arc::new(backend),
                owner: Owner::Qemu(Box::new(qemu)),
            }
        } else {
            let docker = TestDocker::new();
            Self {
                name: "docker",
                image: IMAGE,
                backend: Arc::new(Docker::new(&docker.host, helpers())),
                owner: Owner::Docker(Box::new(docker)),
            }
        }
    }

    pub fn spec(&self) -> Spec {
        let mut spec = spec(self.image);
        if on_qemu() {
            // Linux itself needs a part of it.
            spec.memory_mb += 128;
        }
        if on_the_host() {
            spec.network = NORMAL;
        }
        spec
    }

    pub fn all(&self) -> HashMap<&'static str, Arc<dyn Backend>> {
        HashMap::from([(self.name, self.backend.clone())])
    }

    /// Runs a command in a sandbox, apart from the connection that a test uses.
    pub async fn inside(&self, id: &str, script: &str) -> String {
        match &self.owner {
            Owner::Docker(docker) => docker.inside(id, script).await,
            // Nothing else leads there.
            Owner::Qemu(_) | Owner::Accounts(_) => {
                let helper = Helper::connect(&*self.backend, id).await;
                let (stdout, stderr, _) = helper.shell(script).await;
                (stdout + &stderr).trim().to_owned()
            }
        }
    }

    /// Ends every helper that serves this sandbox.
    pub async fn crash_helpers(&self, id: &str) {
        let crash = "pkill -9 -f '[h]elper serve'";
        match &self.owner {
            Owner::Docker(docker) => drop(docker.inside(id, crash).await),
            Owner::Qemu(_) => {
                let helper = Helper::connect(&*self.backend, id).await;
                // It ends itself too.
                assert_eq!(reply(&mut helper.start(crash).await).await, None);
            }
            Owner::Accounts(_) => panic!("everything there ends with the helper"),
        }
    }
}

/// Where tests keep what `prepare-image` downloads. It still checks each file.
pub fn downloads() -> PathBuf {
    let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/../../target/downloads");
    fs::create_dir_all(folder).unwrap();
    folder.into()
}

/// Makes an image the way an administrator does.
pub fn prepare(more: &[&str]) {
    let made = std::process::Command::new(env!("CARGO_BIN_EXE_swarm-worker"))
        .args(&more[..2])
        .arg("prepare-image")
        .args(&more[2..])
        .env("SWARM_TEST_DOWNLOADS", downloads())
        .output()
        .unwrap();
    assert!(made.status.success(), "{made:?}");
}

/// Which layers around QEMU work on this computer.
pub fn layers() -> Layers {
    let found = std::process::Command::new(env!("CARGO_BIN_EXE_swarm-worker"))
        .args(["check-vm", "/usr/bin/env"])
        .output()
        .unwrap();
    assert!(found.status.success(), "{found:?}");
    serde_json::from_slice(&found.stdout).unwrap()
}

/// A connection to the helper in a sandbox.
pub struct Helper(Opener, JoinSet<()>);

impl Helper {
    pub async fn connect(backend: &dyn Backend, id: &str) -> Self {
        Self::over(backend.connect(id).await.unwrap(), streams::refuse)
    }

    /// `answer` gets what the sandbox asks the worker.
    pub fn over<F>(
        io: impl AsyncRead + AsyncWrite + Unpin + Send + 'static,
        answer: impl Fn(Stream) -> F + Send + 'static,
    ) -> Self
    where
        F: Future<Output = ()> + Send + 'static,
    {
        let end = End::Near(SANDBOX_REQUESTS, SANDBOX_CONNECTIONS);
        let (opener, work) = streams::connect(io, end, answer);
        let mut tasks = JoinSet::new();
        tasks.spawn(work);
        Self(opener, tasks)
    }

    pub async fn open(&self) -> Stream {
        self.0.open().await.unwrap()
    }

    pub async fn ask(&self, request: helper_request::Body) -> Stream {
        let mut stream = self.0.open().await.unwrap();
        send(&mut stream, request).await;
        stream
    }

    pub async fn start(&self, script: &str) -> Stream {
        self.ask(shell(script)).await
    }

    /// Runs a script to its end. Returns what it printed and its exit code.
    pub async fn shell(&self, script: &str) -> (String, String, i32) {
        Self::finish(self.0.open().await.unwrap(), script).await
    }

    /// Like [`Self::shell`], as an agent or a person runs it.
    pub async fn shell_for_people(&self, script: &str) -> (String, String, i32) {
        let mut stream = self.0.open().await.unwrap();
        let run = Run {
            finds_own_programs: true,
            ..run_shell(script)
        };
        send(&mut stream, helper_request::Body::Run(run)).await;
        Self::rest(stream).await
    }

    /// Like [`Self::shell`], for a script that uses up all memory.
    pub async fn use_up_memory(&self, script: &str) -> (String, String, i32) {
        Self::rest_within(self.start(script).await, OUT_OF_MEMORY_TIMEOUT).await
    }

    pub async fn finish(mut stream: Stream, script: &str) -> (String, String, i32) {
        send(&mut stream, shell(script)).await;
        Self::rest(stream).await
    }

    /// Everything a command still prints, and its exit code.
    pub async fn rest(stream: Stream) -> (String, String, i32) {
        Self::rest_within(stream, ANSWER_TIMEOUT).await
    }

    async fn rest_within(mut stream: Stream, limit: Duration) -> (String, String, i32) {
        let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
        let text = |bytes| String::from_utf8(bytes).unwrap();
        loop {
            match reply_within(&mut stream, limit).await {
                Some(Body::Stdout(bytes)) => stdout.extend(bytes),
                Some(Body::Stderr(bytes)) => stderr.extend(bytes),
                Some(Body::Exit(code)) => return (text(stdout), text(stderr), code),
                other => panic!("{other:?}"),
            }
        }
    }

    pub async fn has_ended(&self) -> bool {
        for _ in 0..100 {
            if self.0.is_closed() {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        false
    }
}

async fn send(stream: &mut Stream, request: helper_request::Body) {
    let request = HelperRequest {
        body: Some(request),
    };
    streams::write(stream, &request).await.unwrap();
}

fn shell(script: &str) -> helper_request::Body {
    helper_request::Body::Run(run_shell(script))
}

fn run_shell(script: &str) -> Run {
    Run {
        command: ["sh", "-c", script].map(String::from).into(),
        ..Default::default()
    }
}

/// Returns nothing if the stream was cut off.
pub async fn reply(stream: &mut Stream) -> Option<Body> {
    reply_within(stream, ANSWER_TIMEOUT).await
}

pub async fn reply_within(stream: &mut Stream, limit: Duration) -> Option<Body> {
    let reply = timeout(limit, streams::read(stream));
    let reply: HelperReply = reply.await.unwrap().ok()?;
    reply.body
}

/// A container that has its folders elsewhere, like something that shares the host's.
pub struct Elsewhere(Docker);

impl Elsewhere {
    pub fn new(docker: &TestDocker) -> Self {
        Self(Docker::new(&docker.host, helpers()))
    }

    pub fn all(id: &str) -> Folders {
        let folder = |name: &str| format!("/srv/{id}/{name}");
        Folders {
            workspace: folder("workspace"),
            home: folder("home"),
            programs: folder("programs"),
        }
    }
}

#[async_trait]
impl Backend for Elsewhere {
    fn about(&self) -> About {
        self.0.about()
    }

    async fn readiness(&self) -> Readiness {
        self.0.readiness().await
    }

    async fn list(&self) -> Result<Vec<Found>, Failure> {
        self.0.list().await
    }

    async fn create(&self, sandbox: &Spec) -> Result<(), Failure> {
        self.0.create(sandbox).await?;
        let Folders {
            workspace,
            home,
            programs,
        } = Self::all(&sandbox.id);
        // Docker says that it runs shortly before its first program does, whose file has to be there
        // until then. Without the usual folders, so that nothing can use them by mistake.
        let script = format!(
            "until [ \"$(readlink /proc/1/exe)\" = /.swarm/helper ]; do sleep 0.01; done;
            mkdir -p {workspace} {home} && chown 1000:1000 {workspace} {home} &&
            mv /.swarm {programs} && ln -sf {programs}/helper {programs}/bin/gh &&
            rm -r /workspace /home/agent"
        );
        let container = format!("swarm-{}", sandbox.id);
        let moved = Command::new("docker")
            .args(["exec", "--user=0", "--privileged", "--workdir=/"])
            .args([&container, "sh", "-c", &script])
            .output()
            .await?;
        assert!(moved.status.success(), "{moved:?}");
        Ok(())
    }

    async fn start(&self, id: &str, network: NetworkKind) -> Result<(), Failure> {
        self.0.start(id, network).await
    }

    async fn stop(&self, id: &str) -> Result<(), Failure> {
        self.0.stop(id).await
    }

    async fn delete(&self, id: &str) -> Result<(), Failure> {
        self.0.delete(id).await
    }

    async fn connect(&self, id: &str) -> Result<Box<dyn Io>, Failure> {
        let Folders {
            workspace,
            home,
            programs,
        } = self.folders(id);
        let mut helper = Command::new("docker")
            .args(["exec", "--interactive", "--workdir=/"])
            .arg(format!("--env={}={workspace}", WORKSPACE.0))
            .arg(format!("--env={}={home}", HOME.0))
            .args([&format!("swarm-{id}"), &format!("{programs}/helper")])
            .arg("serve")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let (stdin, stdout) = (helper.stdin.take().unwrap(), helper.stdout.take().unwrap());
        Ok(Box::new(tokio::io::join(stdout, stdin)))
    }

    fn folders(&self, id: &str) -> Folders {
        Self::all(id)
    }

    async fn activity(&self) -> Result<HashMap<String, Option<Activity>>, Failure> {
        self.0.activity().await
    }

    async fn disk_use(&self) -> Result<HashMap<String, u64>, Failure> {
        self.0.disk_use().await
    }
}

/// The files of a container image.
pub fn export(image: &str, to: &Path) {
    let to = to.display();
    let script = format!(
        "c=$(docker create {image}) && docker export $c | gzip -1 > {to}; docker rm $c >/dev/null"
    );
    let done = std::process::Command::new("sh")
        .args(["-c", &script])
        .status()
        .unwrap();
    assert!(done.success());
}

/// Taken by whoever uses an address. Not 7000, because AirPlay has that on many Macs.
const TAKEN: u16 = 7009;

/// One of this computer's many own addresses, which no other run of these tests has. So all can
/// use the same ports, which programs in the sandbox know.
///
/// macOS only has one such address. So there, a run waits for the one before.
pub static OWN: LazyLock<(Ipv4Addr, TcpListener)> = LazyLock::new(|| {
    loop {
        let [a, b, c, ..] = uuid::Uuid::new_v4().into_bytes();
        let address = if cfg!(target_os = "macos") {
            Ipv4Addr::LOCALHOST
        } else {
            Ipv4Addr::new(127, a.max(1), b, c.clamp(1, 254))
        };
        match TcpListener::bind((address, TAKEN)) {
            Ok(taken) => return (address, taken),
            Err(error) => assert_eq!(error.kind(), std::io::ErrorKind::AddrInUse),
        }
        if cfg!(target_os = "macos") {
            std::thread::sleep(Duration::from_millis(200));
        }
    }
});
