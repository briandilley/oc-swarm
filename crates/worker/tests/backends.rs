//! Every backend has to pass `behaves`. Each also has its own tests for how well
//! it isolates sandboxes, because that differs too much to share.

mod support;

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use support::{Helper, IMAGE, PROXY, Put, TestDocker, TestQemu, What, helpers, reply, spec};
use swarm_protocol::{GIT_SETTINGS, v1::helper_reply::Body};
use swarm_worker::{
    backend::{Backend, Condition, Failure, Found},
    docker::Docker,
    qemu::image,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{UnixListener, UnixStream},
    process::Command,
    sync::Notify,
    task::JoinSet,
    time::{Instant, sleep, timeout},
};

/// Who the user in a sandbox is, for programs that ask.
const NAMES: &str = "whoami; eval echo ~$(whoami); id -un; id -gn; grep :1000: /etc/passwd /etc/group; \
    stat -c '%a %u %g' /etc/passwd /etc/group";
const NAMED: &str = "agent\n/home/agent\nagent\nagent\n\
    /etc/passwd:agent:x:1000:1000::/home/agent:/bin/sh\n/etc/group:agent:x:1000:\n\
    644 0 0\n644 0 0\n";

async fn condition(backend: &dyn Backend, id: &str) -> Option<Condition> {
    let all = backend.list().await.unwrap();
    all.iter()
        .find(|found| found.id == id)
        .map(|found| found.condition)
}

/// `other` is the same backend on behalf of another host.
async fn behaves(backend: &dyn Backend, other: &dyn Backend, image: &str) {
    assert_eq!(backend.list().await.unwrap(), []);
    let sandbox = spec(image);
    let id = &sandbox.id;
    backend.create(&sandbox).await.unwrap();
    let found = Found {
        id: id.clone(),
        owner: "riley".into(),
        machine: "linux".into(),
        condition: Condition::Running,
        network: PROXY,
        problem: None,
    };
    assert_eq!(backend.list().await.unwrap(), [found]);
    backend.start(id, PROXY).await.unwrap();

    let helper = Helper::connect(backend, id).await;
    let greeting = helper.shell("echo hello; echo problem >&2; exit 3").await;
    assert_eq!(greeting, ("hello\n".into(), "problem\n".into(), 3));

    assert_eq!(helper.shell(NAMES).await.0, NAMED);

    let search = helper
        .shell("echo needle > file && /.swarm/rg needle")
        .await;
    assert_eq!(search.0, "file:needle\n");

    // Linux ends commands before what looks after them, if the memory runs out.
    let marks = "cat /proc/self/oom_score_adj; sleep 1; cat /proc/$PPID/oom_score_adj; \
        cat /proc/$(pgrep -f '[h]elper serve')/oom_score_adj; (cat /proc/self/oom_score_adj)";
    assert_eq!(helper.shell(marks).await.0, "200\n0\n0\n200\n");
    // Nobody hears that a command ended while it still runs, even without a supervisor.
    // Not even if it keeps starting others.
    let script = "sleep 1001 & setsid sleep 1002 & (while :; do sleep 0.01; done) & \
        echo ready; sleep 1003; true";
    let mut command = helper.start(script).await;
    assert_eq!(
        reply(&mut command).await,
        Some(Body::Stdout("ready\n".into()))
    );
    helper
        .shell("pkill -9 -f '^/proc/self/exe supervise .*sleep 1001'")
        .await;
    assert_eq!(reply(&mut command).await, Some(Body::Exit(137)));
    assert_eq!(helper.shell("ps -o args | grep '^sleep'").await.0, "");

    // What `git` and `gh` need to find a login. Nobody in there can change it.
    let logins = "cat /.swarm/gitconfig; readlink /.swarm/bin/gh; echo $GIT_CONFIG_SYSTEM; \
                  echo x 2>/dev/null >/.swarm/gitconfig || echo kept; \
                  printf 'protocol=https\nhost=github.com\n\n' | /.swarm/helper git-login get";
    let (found, problem, code) = helper.shell(logins).await;
    let expected = format!("{GIT_SETTINGS}/.swarm/helper\n/.swarm/gitconfig\nkept\n");
    assert_eq!((found, code), (expected, 1));
    // This test takes the worker's place, and answers nothing.
    assert!(problem.contains("isn't connected"), "{problem}");

    let activity = async |id: &str| *backend.activity().await.unwrap().get(id).unwrap();
    let before = activity(id).await.unwrap();
    assert!(before.memory_bytes > 0 && before.memory_bytes <= 128 << 20);
    let after = activity(id).await.unwrap();
    assert!(after.cpu_time >= before.cpu_time);

    let second = spec(image);
    backend.create(&second).await.unwrap();
    let started = Instant::now();
    backend.stop(id).await.unwrap();
    assert!(
        started.elapsed() < Duration::from_secs(4),
        "had to be killed"
    );
    backend.stop(id).await.unwrap();
    assert_eq!(condition(backend, id).await, Some(Condition::Stopped));
    assert!(helper.has_ended().await);
    assert!(backend.connect(id).await.is_err());
    assert!(activity(id).await.is_none());
    assert!(backend.disk_use().await.unwrap().contains_key(id));
    let unaffected = condition(backend, &second.id).await;
    assert_eq!(unaffected, Some(Condition::Running));
    backend.start(id, PROXY).await.unwrap();
    assert_eq!(condition(backend, id).await, Some(Condition::Running));
    let helper = Helper::connect(backend, id).await;
    assert_eq!(helper.shell(NAMES).await.0, NAMED);

    // Another host sharing the same system can't see or remove it.
    assert_eq!(other.list().await.unwrap(), []);
    other.delete(id).await.unwrap();
    assert!(other.stop(id).await.is_err());
    assert_eq!(condition(backend, id).await, Some(Condition::Running));

    // A running one can be deleted, and so can one that is already gone.
    for id in [id, &second.id, id] {
        backend.delete(id).await.unwrap();
        assert_eq!(condition(backend, id).await, None);
    }
    assert!(backend.start(id, PROXY).await.is_err());

    let missing = spec("127.0.0.1:1/swarm-no-such-image:1");
    let problem = backend.create(&missing).await.unwrap_err().describe();
    assert!(problem.contains("swarm-no-such-image"), "{problem}");
    assert_ne!(
        condition(backend, &missing.id).await,
        Some(Condition::Running)
    );
}

#[tokio::test]
async fn docker_behaves() {
    let (docker, other) = (TestDocker::new(), TestDocker::new());
    behaves(&docker.backend, &other.backend, IMAGE).await;
}

#[tokio::test]
#[ignore = "needs QEMU and KVM. ./check runs it where it can"]
async fn qemu_behaves() {
    let (qemu, other) = (TestQemu::new(), TestQemu::new());
    behaves(&qemu.backend, &other.backend, image::NAME).await;
}

#[tokio::test]
async fn docker_isolates_sandboxes() {
    let docker = TestDocker::new();
    let sandbox = spec(IMAGE);
    docker.backend.create(&sandbox).await.unwrap();
    let inside = async |script: &str| docker.inside(&sandbox.id, script).await;

    assert_eq!(inside("id -u; id -g").await, "1000\n1000");
    let status = inside("grep -E 'CapEff|CapBnd|NoNewPrivs' /proc/self/status").await;
    let values: Vec<_> = status.split_whitespace().collect();
    let none = "0000000000000000";
    assert_eq!(
        values,
        ["CapEff:", none, "CapBnd:", none, "NoNewPrivs:", "1"]
    );
    // Some systems list unused devices, but only the internal one is on.
    let on = inside("ip link | grep '[<,]UP' | cut -d: -f2").await;
    assert_eq!(on, "lo");
    let routes = "tail -n +2 /proc/net/route; grep -v ' lo$' /proc/net/ipv6_route";
    assert_eq!(inside(routes).await, "");
    assert_eq!(
        inside("ls -A /workspace /home/agent").await,
        "/home/agent:\n\n/workspace:"
    );
    // Only Docker's own small files come from outside, such as /etc/hosts.
    let disks =
        inside("grep ' /dev/' /proc/self/mounts | grep -v ' /etc/'; ls /dev | grep sd").await;
    assert!(
        !disks.contains("/dev/sd") && !disks.contains("/dev/vd"),
        "{disks}"
    );
    assert!(
        inside("find / -name docker.sock 2>/dev/null")
            .await
            .is_empty()
    );

    let limits = "cd /sys/fs/cgroup; cat cpu.max memory.max memory.swap.max pids.max";
    assert_eq!(inside(limits).await, "50000 100000\n134217728\n0\n2048");
    assert!(
        inside("touch /.swarm/helper; echo x > /.swarm/helper")
            .await
            .contains("Permission denied")
    );

    // The first process cleans up after others, and can't be killed from inside.
    inside("(sleep 0.1 &) ; kill -9 1").await;
    sleep(Duration::from_millis(500)).await;
    assert_eq!(inside("grep -l 'State:.Z' /proc/[0-9]*/status").await, "");

    inside("head -c 20000000 /dev/urandom > /workspace/large").await;
    let size = docker.backend.disk_use().await.unwrap()[&sandbox.id];
    assert!((20_000_000..30_000_000).contains(&size), "{size}");

    // Files outlive a stop, and programs don't.
    inside("echo kept > /workspace/file; sleep 1000 >/dev/null 2>&1 &").await;
    docker.backend.stop(&sandbox.id).await.unwrap();
    docker.backend.start(&sandbox.id, PROXY).await.unwrap();
    assert_eq!(inside("cat /workspace/file").await, "kept");
    assert_eq!(inside("pgrep sleep").await, "");
}

#[tokio::test]
async fn docker_replaces_a_half_made_sandbox() {
    let docker = Arc::new(TestDocker::new());
    let sandbox = spec(IMAGE);
    let label = |key: &str, value: &str| format!("--label=swarm.{key}={value}");
    let made = Command::new("docker")
        .args(["create", "--name", &format!("swarm-{}", sandbox.id)])
        .args([label("host", &docker.host), label("sandbox", &sandbox.id)])
        .args([
            label("owner", "riley"),
            label("machine", "linux"),
            IMAGE.into(),
        ])
        .output()
        .await
        .unwrap();
    assert!(made.status.success(), "{made:?}");
    let backend = &docker.backend;
    assert_eq!(
        condition(backend, &sandbox.id).await,
        Some(Condition::Incomplete)
    );
    // It may only appear after the worker looked, because Docker finishes canceled requests.
    backend.create(&sandbox).await.unwrap();
    assert_eq!(
        condition(backend, &sandbox.id).await,
        Some(Condition::Running)
    );
    // This one may have files in it.
    assert!(backend.create(&sandbox).await.is_err());
    assert_eq!(
        condition(backend, &sandbox.id).await,
        Some(Condition::Running)
    );
}

#[tokio::test]
async fn docker_refuses_images_with_volumes() {
    let docker = TestDocker::new();
    let sandbox = spec(IMAGE);
    docker.backend.create(&sandbox).await.unwrap();
    let image = format!("swarm-test:{}", sandbox.id);
    let container = format!("swarm-{}", sandbox.id);
    let run = async |args: &[&str]| {
        let done = Command::new("docker").args(args).output().await.unwrap();
        assert!(done.status.success(), "{done:?}");
    };
    run(&["commit", "--change", "VOLUME /data", &container, &image]).await;
    let created = docker.backend.create(&spec(&image)).await;
    run(&["rmi", &image]).await;
    let Err(Failure::Explained(problem)) = created else {
        panic!("volumes should be refused");
    };
    assert!(problem.contains("volumes"), "{problem}");
}

async fn docker(args: &[&str]) -> String {
    let done = Command::new("docker").args(args).output().await.unwrap();
    assert!(done.status.success(), "{done:?}");
    String::from_utf8(done.stdout).unwrap()
}

fn file(path: &'static str, mode: u32, contents: &str) -> Put {
    (path, mode, What::File(contents.into()))
}

#[tokio::test]
async fn docker_keeps_the_names_of_an_image() {
    let test = TestDocker::new();
    let sandbox = spec("node:24-alpine");
    test.backend.create(&sandbox).await.unwrap();
    let show = "cat /etc/passwd /etc/group";
    let before = docker(&["run", "--rm", &sandbox.image, "sh", "-c", show]).await;
    let line = |home: &str| format!("node:x:1000:1000::{home}:/bin/sh\n");
    assert!(before.contains(&line("/home/node")), "{before}");
    let expected = before.replace(&line("/home/node"), &line("/home/agent"));
    assert_eq!(test.inside(&sandbox.id, show).await, expected.trim());
    assert_eq!(test.inside(&sandbox.id, "whoami").await, "node");
}

#[tokio::test]
async fn docker_names_the_user_in_older_sandboxes() {
    let test = TestDocker::new();
    let sandbox = spec(IMAGE);
    let id = &sandbox.id;
    test.backend.create(&sandbox).await.unwrap();
    let start_with = async |files: &[Put]| {
        test.backend.stop(id).await.unwrap();
        test.put(id, files);
        test.backend.start(id, PROXY).await.unwrap();
    };
    let inside = async |script: &str| test.inside(id, script).await;

    // The name is taken, and nobody but root may read one of the files.
    let users = "root:x:0:0::/root:/bin/sh\nagent:x:100:100::/:/bin/false";
    let private = file("etc/group", 0o600, "root:x:0:\n");
    start_with(&[file("etc/passwd", 0o644, users), private]).await;
    let ours = "agent-2:x:1000:1000::/home/agent:/bin/sh";
    assert_eq!(
        inside("whoami; cat /etc/passwd").await,
        format!("agent-2\n{users}\n{ours}")
    );
    assert_eq!(inside("stat -c '%a %u' /etc/group").await, "600 0");

    // Someone in the sandbox may have made these links, if the image lets them.
    let secret = || file("etc/secret", 0o600, "secret:x:1:1::/:\n");
    let link = ("etc/passwd", 0o777, What::Link("secret"));
    start_with(&[secret(), link]).await;
    let look = "whoami 2>&1; readlink /etc/passwd; stat -c '%a %u %s' /etc/secret";
    let untouched = "whoami: unknown uid 1000\nsecret\n600 0 17";
    assert_eq!(inside(look).await, untouched);
    docker(&[
        "exec",
        "-u",
        "0",
        &format!("swarm-{id}"),
        "rm",
        "/etc/passwd",
    ])
    .await;

    // It starts without a name, and gets one as soon as that is possible.
    let large = "x:x:1:1::/:\n".repeat(20_000);
    start_with(&[file("etc/passwd", 0o644, &large)]).await;
    assert!(inside("whoami").await.contains("unknown uid"));
    start_with(&[file("etc/passwd", 0o644, "")]).await;
    assert_eq!(inside("whoami").await, "agent");
}

#[tokio::test]
async fn docker_follows_links_that_came_with_an_image() {
    let test = TestDocker::new();
    let first = spec(IMAGE);
    test.backend.create(&first).await.unwrap();
    test.backend.stop(&first.id).await.unwrap();
    let users = "root:x:0:0::/root:/bin/sh\nriley:x:5:5::/:/bin/sh\n";
    let link = |path, target| (path, 0o777, What::Link(target));
    test.put(
        &first.id,
        &[
            file("store/users", 0o444, users),
            link("store/link", "/store/users"),
            // More steps up than there are, which would leave the container if anything did.
            link("etc/passwd", "../../../../store/link"),
            link("etc/group", "/nowhere"),
        ],
    );
    let image = format!("swarm-test:{}", first.id);
    docker(&["commit", &format!("swarm-{}", first.id), &image]).await;
    let second = spec(&image);
    let created = test.backend.create(&second).await;
    let look = "id; cat /etc/passwd; stat -c '%F %a %u' /etc/passwd /etc/group; cat /store/users";
    let seen = test.inside(&second.id, look).await;
    test.backend.delete(&second.id).await.unwrap();
    docker(&["rmi", &image]).await;
    created.unwrap();
    let ours = "agent:x:1000:1000::/home/agent:/bin/sh\n";
    let expected = format!(
        "uid=1000(agent) gid=1000(agent) groups=1000(agent)\n{users}{ours}\
         regular file 444 0\nregular file 644 0\n{users}"
    );
    assert_eq!(seen, expected.trim());
}

/// Between a worker and Docker. Can hold the next file for a container back until it is let go,
/// and still passes it on if the worker has given up on it by then, as a stuck Docker would.
struct SlowDocker {
    folder: tempfile::TempDir,
    hold: Arc<AtomicBool>,
    let_go: Arc<Notify>,
    late: Arc<Notify>,
    _work: JoinSet<()>,
}

impl SlowDocker {
    fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        let listener = UnixListener::bind(folder.path().join("socket")).unwrap();
        let hold = Arc::new(AtomicBool::new(false));
        let (let_go, late) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
        let mut work = JoinSet::new();
        let state = (hold.clone(), let_go.clone(), late.clone());
        work.spawn(async move {
            while let Ok((worker, _)) = listener.accept().await {
                let (hold, let_go, late) = state.clone();
                tokio::spawn(Self::pass_on(worker, hold, let_go, late));
            }
        });
        Self {
            folder,
            hold,
            let_go,
            late,
            _work: work,
        }
    }

    async fn pass_on(
        worker: UnixStream,
        hold: Arc<AtomicBool>,
        let_go: Arc<Notify>,
        late: Arc<Notify>,
    ) {
        let docker = std::env::var("DOCKER_HOST").unwrap_or_default();
        let docker = docker
            .strip_prefix("unix://")
            .unwrap_or("/var/run/docker.sock");
        let docker = UnixStream::connect(docker).await.unwrap();
        let (mut from_worker, mut to_worker) = worker.into_split();
        let (mut from_docker, mut to_docker) = docker.into_split();
        tokio::spawn(async move { tokio::io::copy(&mut from_docker, &mut to_worker).await });
        let mut part = vec![0; 64 * 1024];
        while let Ok(length @ 1..) = from_worker.read(&mut part).await {
            let mut request = part[..length].to_vec();
            let held = request.starts_with(b"PUT ") && hold.swap(false, Ordering::SeqCst);
            if held {
                // The rest of it comes at once.
                let rest = from_worker.read_to_end(&mut request);
                let _ = timeout(Duration::from_millis(200), rest).await;
                let_go.notified().await;
            }
            to_docker.write_all(&request).await.unwrap();
            if held {
                sleep(Duration::from_millis(500)).await;
                late.notify_one();
            }
        }
    }

    /// Its time limit is shorter than what a start may take, so that a save that keeps to it
    /// shows.
    fn api(&self) -> bollard::Docker {
        let socket = self.folder.path().join("socket");
        // Both old and new Dockers have this one.
        let version = bollard::ClientVersion {
            major_version: 1,
            minor_version: 44,
        };
        bollard::Docker::connect_with_unix(socket.to_str().unwrap(), 10, &version).unwrap()
    }
}

#[tokio::test]
async fn an_interrupted_start_never_undoes_a_change() {
    let slow = SlowDocker::new();
    let mut test = TestDocker::new();
    test.backend = Docker::new(&test.host, helpers()).at(slow.api());
    let sandbox = spec(IMAGE);
    let id = &sandbox.id;
    test.backend.create(&sandbox).await.unwrap();
    test.backend.stop(id).await.unwrap();
    // This image lets everybody change the file.
    let users = "root:x:0:0::/root:/bin/sh\n";
    test.put(id, &[file("etc/passwd", 0o666, users)]);

    slow.hold.store(true, Ordering::SeqCst);
    let start = timeout(Duration::from_secs(1), test.backend.start(id, PROXY));
    assert!(start.await.is_err());
    assert!(!slow.hold.load(Ordering::SeqCst), "it didn't get that far");
    let let_go = slow.let_go.clone();
    tokio::spawn(async move {
        sleep(Duration::from_secs(4)).await;
        let_go.notify_one();
    });
    test.backend.start(id, PROXY).await.unwrap();
    let change = "sed 's/^agent:/riley:/' /etc/passwd > new && cat new > /etc/passwd; whoami";
    assert_eq!(test.inside(id, change).await, "riley");
    timeout(Duration::from_secs(8), slow.late.notified())
        .await
        .unwrap();
    assert_eq!(test.inside(id, "whoami").await, "riley");

    // It also stays with the next start.
    test.backend.stop(id).await.unwrap();
    test.backend.start(id, PROXY).await.unwrap();
    let ours = "riley:x:1000:1000::/home/agent:/bin/sh";
    let seen = test
        .inside(id, "cat /etc/passwd; stat -c '%a' /etc/passwd")
        .await;
    assert_eq!(seen, format!("{users}{ours}\n666"));
}

#[tokio::test]
async fn a_docker_that_is_stuck_on_one_sandbox_only_holds_up_that_one() {
    let slow = SlowDocker::new();
    let mut test = TestDocker::new();
    test.backend = Docker::new(&test.host, helpers()).at(slow.api());
    let (stuck, other) = (spec(IMAGE), spec(IMAGE));
    for sandbox in [&stuck, &other] {
        test.backend.create(sandbox).await.unwrap();
        test.backend.stop(&sandbox.id).await.unwrap();
        let users = "root:x:0:0::/root:/bin/sh\n";
        test.put(&sandbox.id, &[file("etc/passwd", 0o644, users)]);
    }

    slow.hold.store(true, Ordering::SeqCst);
    let others = async {
        while slow.hold.load(Ordering::SeqCst) {
            sleep(Duration::from_millis(10)).await;
        }
        let start = timeout(
            Duration::from_secs(10),
            test.backend.start(&other.id, PROXY),
        );
        start.await.expect("it waits for the other one").unwrap();
        assert_eq!(test.inside(&other.id, "whoami").await, "agent");
    };
    let (started, ()) = tokio::join!(test.backend.start(&stuck.id, PROXY), others);
    let Err(Failure::Explained(problem)) = started else {
        panic!("it started while Docker still saves a file in it");
    };
    assert_eq!(problem, "Docker isn't answering.");
    // Trying again makes no difference until Docker has saved it.
    let again = timeout(Duration::from_secs(2), test.backend.start(&stuck.id, PROXY));
    assert!(again.await.is_err());
    let now = condition(&test.backend, &stuck.id).await;
    assert_eq!(now, Some(Condition::Stopped));

    slow.let_go.notify_one();
    test.backend.start(&stuck.id, PROXY).await.unwrap();
    assert_eq!(test.inside(&stuck.id, "whoami").await, "agent");
}
