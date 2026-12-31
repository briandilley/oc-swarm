//! Every backend has to pass `behaves`. Each also has its own tests for how well
//! it isolates sandboxes, because that differs too much to share.

mod support;

use std::{fs, sync::Arc, time::Duration};

use serde_json::json;
use support::{
    Helper, IMAGE, PROXY, Put, TestAccounts, TestDocker, TestQemu, What, account_spec, helpers,
    reply, spec, user_in,
};
use swarm_protocol::{
    GIT_SETTINGS,
    v1::{self, AskFolders, NetworkKind, helper_reply::Body, helper_request::Body as Request},
};
use swarm_worker::{
    backend::{Backend, Condition, Failure, Folders, Found, Order, Outcome, Spec},
    docker::Docker,
    network::Network,
    qemu::image,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{UnixListener, UnixStream},
    process::Command,
    sync::watch,
    task::JoinSet,
    time::{Instant, sleep, timeout},
};

/// Who the user in a sandbox is, for programs that ask.
const NAMES: &str = "whoami; eval echo ~$(whoami); id -un; id -gn; grep :1000: /etc/passwd /etc/group; \
    stat -c '%a %u %g' /etc/passwd /etc/group";
const NAMED: &str = "agent\n/home/agent\nagent\nagent\n\
    /etc/passwd:agent:x:1000:1000::/home/agent:/bin/sh\n/etc/group:agent:x:1000:\n\
    644 0 0\n644 0 0\n";

const ROOT_NAMED: &str = "root\nroot\n/home/agent\n/home/agent\n";

async fn condition(backend: &dyn Backend, id: &str) -> Option<Condition> {
    let all = backend.list().await.unwrap();
    all.iter()
        .find(|found| found.id == id)
        .map(|found| found.condition)
}

/// `other` is the same backend on behalf of another host.
async fn behaves(backend: &dyn Backend, other: &dyn Backend, new: impl Fn() -> Spec) {
    assert_eq!(backend.list().await.unwrap(), []);
    let sandbox = new();
    let network = sandbox.network;
    let id = &sandbox.id;
    backend.create(&sandbox).await.unwrap();
    let found = Found {
        id: id.clone(),
        owner: "riley".into(),
        machine: "linux".into(),
        condition: Condition::Running,
        network,
        root: sandbox.root,
        no_root: None,
        earlier_setup: false,
        problem: None,
    };
    assert_eq!(backend.list().await.unwrap(), [found]);
    backend.start(id, network).await.unwrap();
    let Folders { home, programs, .. } = backend.folders(id);
    let user = user_in(&backend.folders(id));
    let (names, named) = if sandbox.root {
        (
            "id -un; id -gn; eval echo ~root; echo $HOME",
            ROOT_NAMED.into(),
        )
    } else if user == "1000" {
        (NAMES, NAMED.to_owned())
    } else {
        // An account of the computer has its own.
        let names = "whoami; eval echo ~$(whoami); id -un; id -gn; id -G";
        let name = format!("swarm-{user}");
        (names, format!("{name}\n{home}\n{name}\n{name}\n{user}\n"))
    };

    let helper = Helper::connect(backend, id).await;
    let greeting = helper.shell("echo hello; echo problem >&2; exit 3").await;
    assert_eq!(greeting, ("hello\n".into(), "problem\n".into(), 3));

    assert_eq!(helper.shell(names).await.0, named);

    let search = helper
        .shell(&format!("echo needle > file && {programs}/rg needle"))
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

    // What `git` and `gh` need to find a login. Nobody but root can change it in there.
    let logins = format!(
        "cd {programs}; cat gitconfig; realpath bin/gh; echo $GIT_CONFIG_SYSTEM; \
         [ $(id -u) = 0 ] || (echo x >gitconfig) 2>/dev/null || echo kept; \
         printf 'protocol=https\nhost=github.com\n\n' | ./helper git-login get"
    );
    let (found, problem, code) = helper.shell(&logins).await;
    let kept = if sandbox.root { "" } else { "kept\n" };
    let expected = format!("{GIT_SETTINGS}{programs}/helper\n{programs}/gitconfig\n{kept}");
    assert_eq!((found, code), (expected, 1));
    // This test takes the worker's place, and answers nothing.
    assert!(problem.contains("isn't connected"), "{problem}");

    let activity = async |id: &str| *backend.activity().await.unwrap().get(id).unwrap();
    let before = activity(id).await.unwrap();
    assert!(before.memory_bytes > 0 && before.memory_bytes <= 128 << 20);
    let after = activity(id).await.unwrap();
    assert!(after.cpu_time >= before.cpu_time);

    let second = new();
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
    backend.start(id, network).await.unwrap();
    assert_eq!(condition(backend, id).await, Some(Condition::Running));
    let helper = Helper::connect(backend, id).await;
    assert_eq!(helper.shell(names).await.0, named);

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
    assert!(backend.start(id, network).await.is_err());

    let missing = Spec {
        image: "127.0.0.1:1/swarm-no-such-image:1".into(),
        ..new()
    };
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
    behaves(&docker.backend, &other.backend, || spec(IMAGE)).await;
}

#[tokio::test]
async fn docker_behaves_with_root() {
    let (docker, other) = (TestDocker::new(), TestDocker::new());
    let new = || with_root(spec(IMAGE));
    behaves(&docker.backend, &other.backend, new).await;
}

fn with_root(sandbox: Spec) -> Spec {
    Spec {
        root: true,
        root_anyway: true,
        ..sandbox
    }
}

#[tokio::test]
#[ignore = "needs QEMU and KVM. ./check runs it where it can"]
async fn qemu_behaves() {
    let (qemu, other) = (TestQemu::new(), TestQemu::new());
    behaves(&qemu.backend, &other.backend, || spec(image::NAME)).await;
}

#[tokio::test]
#[ignore = "directly_on_the_host.rs runs it"]
async fn accounts_behave() {
    let (accounts, other) = (TestAccounts::new(), TestAccounts::new());
    behaves(&accounts.backend, &other.backend, account_spec).await;
}

/// With the real program for accounts, whose own tests look closer.
#[tokio::test]
#[ignore = "directly_on_the_host.rs runs it"]
async fn accounts_isolate_sandboxes() {
    let accounts = TestAccounts::new();
    let worker = accounts.another_worker();
    let backend = &worker;
    let (sandbox, neighbor) = (account_spec(), account_spec());
    backend.create(&sandbox).await.unwrap();
    backend.create(&neighbor).await.unwrap();
    let theirs = backend.folders(&neighbor.id).home;
    let neighbors_helper = Helper::connect(backend, &neighbor.id).await;
    let script = "echo secret > ~/file; echo secret > /tmp/file; echo secret > /dev/shm/file; \
        chmod -R 777 ~; echo ready; exec sleep 1000";
    let mut busy = neighbors_helper.start(script).await;
    let ready = Some(Body::Stdout("ready\n".into()));
    assert_eq!(reply(&mut busy).await, ready);

    let helper = Helper::connect(backend, &sandbox.id).await;
    for file in [&format!("{theirs}/file"), "/tmp/file", "/dev/shm/file"] {
        let (seen, problem, code) = helper.shell(&format!("cat {file}")).await;
        assert_eq!((&*seen, code), ("", 1), "{file}");
        assert!(problem.contains("No such file"), "{problem}");
    }
    assert_eq!(helper.shell("pgrep -f 'sleep 100[0]'").await.0, "");

    let user = user_in(&backend.folders(&sandbox.id));
    let group = format!("/sys/fs/cgroup/swarm.slice/swarm-sandboxes.slice/swarm-{user}.service");
    let limit = |name: &str| fs::read_to_string(format!("{group}/{name}")).unwrap();
    let limits = ["cpu.max", "memory.max", "memory.swap.max", "pids.max"].map(limit);
    let expected = ["50000 100000\n", "134217728\n", "0\n", "2048\n"];
    assert_eq!(limits, expected);

    // The most that it can end is itself.
    let _ends = helper.start("setsid sleep 1001 & kill -9 -1").await;
    assert!(helper.has_ended().await);
    let stops = async |backend: &dyn Backend, id: &str| {
        for _ in 0..100 {
            if condition(backend, id).await == Some(Condition::Stopped) {
                return;
            }
            sleep(Duration::from_millis(100)).await;
        }
        panic!("it never stops");
    };
    stops(backend, &sandbox.id).await;
    let kept = neighbors_helper
        .shell("cat ~/file; pgrep sleep | wc -l")
        .await
        .0;
    assert_eq!(kept, "secret\n1\n");
    backend
        .start(&sandbox.id, NetworkKind::Normal)
        .await
        .unwrap();
    let helper = Helper::connect(backend, &sandbox.id).await;
    helper.shell("echo kept > file; setsid sleep 1002 &").await;

    // Nothing goes on without the worker, and the next one finds all of it.
    let next = accounts.another_worker();
    let count = async || {
        let done = Command::new("pgrep").args(["-c", "-u", &user]).output();
        String::from_utf8(done.await.unwrap().stdout).unwrap()
    };
    assert_ne!(count().await, "0\n");
    assert_eq!(
        condition(&next, &sandbox.id).await,
        Some(Condition::Stopping)
    );
    drop(worker);
    stops(&next, &sandbox.id).await;
    assert_eq!(count().await, "0\n");
    next.start(&sandbox.id, NetworkKind::Normal).await.unwrap();
    let helper = Helper::connect(&next, &sandbox.id).await;
    assert_eq!(
        helper.shell("cat file; pgrep sleep | wc -l").await.0,
        "kept\n0\n"
    );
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

/// Docker says that a container runs shortly before its first program does. That one is the helper,
/// and nothing may take its file away just then. `connect_to` gets the worker that started it.
async fn starts_survive_connections(
    connect_to: impl AsyncFn(&TestDocker, &str) -> Option<Failure>,
) {
    let test = TestDocker::new();
    let one = async || {
        let sandbox = spec(IMAGE);
        test.backend.create(&sandbox).await.unwrap();
        for round in 0..15 {
            let problem = connect_to(&test, &sandbox.id).await;
            let name = format!("swarm-{}", sandbox.id);
            let state = docker(&["inspect", "-f", "{{json .State}}", &name]).await;
            assert!(
                problem.is_none() && state.contains("\"Running\":true"),
                "in round {round}: {problem:?} {state}"
            );
            test.backend.stop(&sandbox.id).await.unwrap();
            test.backend.start(&sandbox.id, PROXY).await.unwrap();
        }
    };
    tokio::join!(one(), one(), one(), one(), one(), one());
}

#[tokio::test]
async fn docker_connects_right_after_a_start() {
    starts_survive_connections(async |test, id| test.backend.connect(id).await.err()).await;
}

#[tokio::test]
async fn a_new_worker_connects_right_after_the_last_one_started_a_sandbox() {
    starts_survive_connections(async |test, id| {
        let new = Docker::new(&test.host, helpers());
        new.connect(id).await.err()
    })
    .await;
}

/// It is several megabytes, and nothing in a sandbox can change it.
#[tokio::test]
async fn docker_puts_the_helper_in_once_for_each_worker_and_start() {
    let test = TestDocker::new();
    let sandbox = spec(IMAGE);
    test.backend.create(&sandbox).await.unwrap();
    // Any of its files tells.
    let is_old = async || {
        let first = "head -c 3 /.swarm/rg";
        test.inside(&sandbox.id, first).await == "old"
    };
    let make_old = || test.put(&sandbox.id, &[file(".swarm/rg", 0o755, "old")]);
    make_old();
    drop(test.backend.connect(&sandbox.id).await.unwrap());
    assert!(is_old().await);

    let new = Docker::new(&test.host, helpers());
    drop(new.connect(&sandbox.id).await.unwrap());
    assert!(!is_old().await);
    make_old();
    drop(new.connect(&sandbox.id).await.unwrap());
    assert!(is_old().await);

    new.stop(&sandbox.id).await.unwrap();
    new.start(&sandbox.id, PROXY).await.unwrap();
    assert!(!is_old().await);
}

/// So whoever asks a sandbox something new doesn't have to know what older helpers can't do.
#[tokio::test]
async fn a_new_worker_brings_its_helper_to_a_sandbox_that_runs() {
    let test = TestDocker::new();
    let sandbox = spec(IMAGE);
    test.backend.create(&sandbox).await.unwrap();
    let old = "#!/bin/sh\nexit 1\n";
    test.put(&sandbox.id, &[file(".swarm/helper", 0o755, old)]);
    let new = Docker::new(&test.host, helpers());
    let helper = Helper::connect(&new, &sandbox.id).await;
    let answer = reply(&mut helper.ask(Request::AskFolders(AskFolders {})).await).await;
    let usual = v1::Folders {
        workspace: "/workspace".into(),
        home: "/home/agent".into(),
        programs: "/.swarm".into(),
    };
    assert_eq!(answer, Some(Body::Folders(usual)));
}

/// Its container has the user number that daemons had before.
async fn older_daemon(test: &TestDocker) -> String {
    older_daemon_from(test, IMAGE).await
}

async fn older_daemon_from(test: &TestDocker, image: &str) -> String {
    let sandbox = Spec {
        machine: String::new(),
        memory_mb: 200,
        ..spec(image)
    };
    test.backend.create(&sandbox).await.unwrap();
    let fill = "cd; mkdir -p .swarm-daemon/$(printf 'long%.0s' $(seq 50)); echo sessions > .swarm-daemon/data; \
        chmod 600 .swarm-daemon/data; head -c 3000000 /dev/urandom > 'a size=1 ü'; ln -s 'a size=1 ü' link; \
        printf '#!/bin/sh\\necho runs' > program; chmod 750 program; mkfifo pipe; \
        cat link > $(echo .swarm-daemon/long*)/file";
    assert_eq!(test.inside(&sandbox.id, fill).await, "");
    test.backend.stop(&sandbox.id).await.unwrap();
    sandbox.id
}

/// Everything in a daemon's home folder, but not whose it is.
const HOME_OF_DAEMON: &str = "cd; find . | sort; readlink link; ./program; \
    find . -type f -print0 | sort -z | xargs -0 cat | sha256sum; \
    find . -type f -print0 | sort -z | xargs -0 stat -c '%n %a %s %Y'";
const WHOSE: &str = "id -u; whoami; stat -c %u ~; find ~ ! -user $(id -u) | wc -l";
const OLD: &str = "1000\nagent\n1000\n0";
const NEW: &str = "61000\nagent\n61000\n0";

/// All containers of a sandbox, by name.
async fn containers_of(id: &str) -> String {
    let label = format!("label=swarm.sandbox={id}");
    let names = docker(&["ps", "-a", "--format", "{{.Names}}", "--filter", &label]).await;
    names.trim_end().into()
}

#[tokio::test]
async fn an_older_daemon_moves_to_the_new_user_when_it_starts() {
    let test = TestDocker::new();
    let id = &older_daemon(&test).await;
    let name = format!("swarm-{id}");
    docker(&["start", &name]).await;
    let before = test.inside(id, HOME_OF_DAEMON).await;
    assert_eq!(test.inside(id, WHOSE).await, OLD);
    // While it runs, it stays where it is.
    test.backend.start(id, PROXY).await.unwrap();
    assert_eq!(test.inside(id, WHOSE).await, OLD);
    test.backend.stop(id).await.unwrap();

    test.backend.start(id, PROXY).await.unwrap();
    assert_eq!(test.inside(id, WHOSE).await, NEW);
    assert_eq!(test.inside(id, HOME_OF_DAEMON).await, before);
    assert_eq!(containers_of(id).await, name);
    let found = test.backend.list().await.unwrap();
    let [found] = found.as_slice() else {
        panic!("{found:?}");
    };
    assert_eq!((&*found.owner, &*found.machine), ("riley", ""));
    let about =
        "{{.Id}} {{.HostConfig.Memory}} {{.HostConfig.NanoCpus}} {{.HostConfig.NetworkMode}}";
    let moved = docker(&["inspect", "-f", about, &name]).await;
    assert!(moved.ends_with(" 209715200 500000000 none\n"), "{moved}");
    let helper = Helper::connect(&test.backend, id).await;
    assert_eq!(helper.shell("id -u").await.0, "61000\n");

    // Only once.
    test.backend.stop(id).await.unwrap();
    test.backend.start(id, PROXY).await.unwrap();
    assert_eq!(docker(&["inspect", "-f", about, &name]).await, moved);
}

/// Another container of the same daemon, which a move left behind. It does nothing.
async fn left_behind(
    test: &TestDocker,
    id: &str,
    how: &[&str],
    name: &str,
    user: &str,
    image: &str,
) {
    let labels = [
        ("host", &*test.host),
        ("sandbox", id),
        ("owner", "riley"),
        ("machine", ""),
    ];
    let labels = labels.map(|(name, value)| format!("--label=swarm.{name}={value}"));
    let (name, user) = (format!("--name={name}"), format!("--user={user}:{user}"));
    let mut all = how.to_vec();
    all.extend(labels.iter().map(String::as_str));
    all.extend([&*name, &*user, "--network=none", "--entrypoint=sleep"]);
    all.extend([image, "1000"]);
    docker(&all).await;
}

/// The worker or the whole computer can end at any moment, and then the same or another worker
/// goes on.
#[tokio::test]
async fn a_move_that_was_interrupted_loses_nothing() {
    let test = TestDocker::new();
    let conditions = async || {
        let found = test.backend.list().await.unwrap();
        found.iter().map(|one| one.condition).collect::<Vec<_>>()
    };
    let sessions = "cat ~/.swarm-daemon/data";

    // The new container doesn't have everything yet.
    let id = &older_daemon(&test).await;
    let (old, new) = (format!("swarm-{id}"), format!("swarm-{id}-new"));
    left_behind(&test, id, &["create"], &new, "61000", IMAGE).await;
    assert_eq!(conditions().await, [Condition::Stopped]);
    test.backend.start(id, PROXY).await.unwrap();
    assert_eq!(conditions().await, [Condition::Running]);
    assert_eq!(test.inside(id, WHOSE).await, NEW);
    assert_eq!(test.inside(id, sessions).await, "sessions");
    assert_eq!(containers_of(id).await, old);

    // The new one has started, and may have been used since. Only the old one still has to go.
    let later = "echo later > ~/.swarm-daemon/data";
    test.inside(id, later).await;
    let image = format!("swarm-test:{id}");
    // Images of daemons never belong to a sandbox.
    docker(&["commit", "-c", "LABEL swarm.sandbox=", &old, &image]).await;
    docker(&["rm", "-f", &old]).await;
    left_behind(&test, id, &["run", "-d"], &old, "1000", IMAGE).await;
    docker(&["stop", "-t", "0", &old]).await;
    // Docker only lists full seconds.
    sleep(Duration::from_millis(1100)).await;
    left_behind(&test, id, &["run", "-d"], &new, "61000", &image).await;
    assert_eq!(conditions().await, [Condition::Running]);
    test.backend.stop(id).await.unwrap();
    assert_eq!(conditions().await, [Condition::Stopped]);
    test.backend.start(id, PROXY).await.unwrap();
    assert_eq!(containers_of(id).await, old);
    assert_eq!(test.inside(id, sessions).await, "later");

    // Deleting it leaves nothing.
    left_behind(&test, id, &["create"], &new, "61000", IMAGE).await;
    test.backend.delete(id).await.unwrap();
    assert_eq!(containers_of(id).await, "");
    docker(&["rmi", &image]).await;
}

/// The old container stays until the next start if anything goes wrong once the new one runs.
#[tokio::test]
async fn an_old_container_that_stays_is_never_used_and_goes_with_the_daemon() {
    let test = TestDocker::new();
    let first = spec(IMAGE);
    test.backend.create(&first).await.unwrap();
    test.backend.stop(&first.id).await.unwrap();
    let sync = "#!/bin/sh\n[ $(id -u) = 1000 ] && exec /bin/sync \"$@\"\nexit 1\n";
    test.put(&first.id, &[file("usr/local/sbin/sync", 0o755, sync)]);
    let image = format!("swarm-test:{}", first.id);
    docker(&["commit", &format!("swarm-{}", first.id), &image]).await;

    for stops in [false, true] {
        let id = &older_daemon_from(&test, &image).await;
        test.backend.start(id, PROXY).await.unwrap();
        let (old, new) = (format!("swarm-{id}"), format!("swarm-{id}-new"));
        assert_eq!(containers_of(id).await, format!("{new}\n{old}"));

        // The same worker, and one that has just started.
        let later = Docker::new(&test.host, helpers());
        for (worker, writes) in [(&test.backend, "first"), (&later, "second")] {
            let found = worker.list().await.unwrap();
            let found: Vec<_> = found.iter().filter(|found| found.id == *id).collect();
            let [found] = found.as_slice() else {
                panic!("{found:?}");
            };
            assert_eq!(
                (found.condition, found.network),
                (Condition::Running, PROXY)
            );
            assert!(worker.activity().await.unwrap()[id].is_some());
            // Everything that runs in there comes through this connection, also terminals.
            let helper = Helper::connect(worker, id).await;
            let write = format!("id -u; echo {writes} >> ~/.swarm-daemon/data");
            assert_eq!(helper.shell(&write).await.0, "61000\n");
        }
        later.resize(id, 500, 300).await.unwrap();
        let memory = "{{.HostConfig.Memory}}";
        let memory = docker(&["inspect", "-f", memory, &new, &old]).await;
        assert_eq!(memory, "314572800\n209715200\n");
        let data = "cat ~/.swarm-daemon/data";
        let helper = Helper::connect(&later, id).await;
        assert_eq!(helper.shell(data).await.0, "sessions\nfirst\nsecond\n");
        drop(helper);

        if stops {
            later.stop(id).await.unwrap();
            assert_eq!(condition(&later, id).await, Some(Condition::Stopped));
            let state = "{{.State.Running}}";
            let states = docker(&["inspect", "-f", state, &new, &old]).await;
            assert_eq!(states, "false\nfalse\n");
        }
        // The old one has the daemon's logins too.
        later.delete(id).await.unwrap();
        assert_eq!(containers_of(id).await, "");
    }
    test.backend.delete(&first.id).await.unwrap();
    docker(&["rmi", &image]).await;
}

#[tokio::test]
async fn a_daemon_that_cant_move_goes_on_where_it_is() {
    let test = TestDocker::new();
    let id = &older_daemon(&test).await;
    // Something else has the name.
    let new = format!("swarm-{id}-new");
    docker(&["create", "--name", &new, IMAGE]).await;
    test.backend.start(id, PROXY).await.unwrap();
    assert_eq!(test.inside(id, WHOSE).await, OLD);
    assert_eq!(
        test.inside(id, "cat ~/.swarm-daemon/data").await,
        "sessions"
    );
    docker(&["rm", &new]).await;

    test.backend.stop(id).await.unwrap();
    test.backend.start(id, PROXY).await.unwrap();
    assert_eq!(test.inside(id, WHOSE).await, NEW);
    assert_eq!(
        test.inside(id, "cat ~/.swarm-daemon/data").await,
        "sessions"
    );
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
///
/// It keeps track of what happened. The real Docker behind it can take many seconds for anything
/// while others use it too, so times say nothing.
struct SlowDocker {
    folder: tempfile::TempDir,
    seen: watch::Sender<Seen>,
    _work: JoinSet<()>,
}

#[derive(Default)]
struct Seen {
    /// The next file is to be held back.
    hold: bool,
    /// The next request with this in its address too.
    hold_with: Option<&'static str>,
    held: bool,
    let_go: bool,
    /// Docker has answered that it saved what was held back.
    saved: bool,
    /// What the worker hadn't sent before it gave up is missing.
    cut: bool,
    /// The next request for this fails.
    refuse: Option<&'static str>,
    /// What it says about itself, as if someone had replaced it: its own version and that of runc.
    versions: Option<(&'static str, &'static str)>,
    /// Where the worker wanted to start a program in a container.
    started: Vec<String>,
    /// How many other requests Docker still has to answer.
    unanswered: usize,
}

impl SlowDocker {
    fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        let listener = UnixListener::bind(folder.path().join("socket")).unwrap();
        let seen = watch::Sender::new(Seen::default());
        let mut work = JoinSet::new();
        let all_seen = seen.clone();
        work.spawn(async move {
            while let Ok((worker, _)) = listener.accept().await {
                tokio::spawn(Self::pass_on(worker, all_seen.clone()));
            }
        });
        Self {
            folder,
            seen,
            _work: work,
        }
    }

    async fn pass_on(mut worker: UnixStream, seen: watch::Sender<Seen>) {
        let docker = std::env::var("DOCKER_HOST").unwrap_or_default();
        let docker = docker
            .strip_prefix("unix://")
            .unwrap_or("/var/run/docker.sock");
        let mut docker = UnixStream::connect(docker).await.unwrap();
        let (mut request, mut answer) = (vec![0; 64 * 1024], vec![0; 64 * 1024]);
        let (mut asked, mut held, mut worker_left) = (false, false, false);
        loop {
            tokio::select! {
                read = worker.read(&mut request), if !worker_left => {
                    let Ok(length @ 1..) = read else {
                        worker_left = true;
                        // Docker still saves what it was sent.
                        if held && !seen.borrow().cut { continue } else { break }
                    };
                    let request = &request[..length];
                    if request.starts_with(b"POST ") && is_for(request, "/exec") {
                        let address = String::from_utf8_lossy(request);
                        let address = address.split(' ').nth(1).unwrap().to_owned();
                        seen.send_modify(|seen| seen.started.push(address));
                    }
                    let refuse = seen.borrow().refuse;
                    if refuse.is_some_and(|path| is_for(request, path)) {
                        seen.send_modify(|seen| seen.refuse = None);
                        let refused = "HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\n\r\n";
                        if worker.write_all(refused.as_bytes()).await.is_err() {
                            break;
                        }
                        continue;
                    }
                    let versions = seen.borrow().versions;
                    if let Some(versions) = versions
                        && is_for(request, "/version")
                    {
                        let answer = says_versions(versions);
                        if worker.write_all(answer.as_bytes()).await.is_err() {
                            break;
                        }
                        continue;
                    }
                    let file = request.starts_with(b"PUT ") && seen.borrow().hold;
                    let with = seen.borrow().hold_with;
                    if file || with.is_some_and(|with| address_of(request).contains(with)) {
                        held = true;
                        seen.send_modify(|seen| {
                            (seen.hold, seen.hold_with, seen.held) = (false, None, true);
                        });
                        let mut seen = seen.subscribe();
                        seen.wait_for(|seen| seen.let_go).await.unwrap();
                    } else if !asked && !held {
                        asked = true;
                        seen.send_modify(|seen| seen.unanswered += 1);
                    }
                    if docker.write_all(request).await.is_err() {
                        break;
                    }
                }
                read = docker.read(&mut answer) => {
                    let Ok(length @ 1..) = read else { break };
                    if std::mem::take(&mut held) {
                        seen.send_modify(|seen| seen.saved = true);
                    }
                    if std::mem::take(&mut asked) {
                        seen.send_modify(|seen| seen.unanswered -= 1);
                    }
                    if worker.write_all(&answer[..length]).await.is_err() {
                        break;
                    }
                }
            }
        }
        if asked {
            seen.send_modify(|seen| seen.unanswered -= 1);
        }
    }

    /// Gives up on each request after this many seconds.
    async fn api(&self, limit: u64) -> bollard::Docker {
        let socket = self.folder.path().join("socket");
        let version = bollard::API_DEFAULT_VERSION;
        let docker =
            bollard::Docker::connect_with_unix(socket.to_str().unwrap(), limit, version).unwrap();
        // Old and new Dockers have none in common.
        docker.negotiate_version().await.unwrap()
    }

    fn hold_the_next(&self) {
        self.seen.send_modify(|seen| seen.hold = true);
    }

    async fn holds_one(&self) {
        let mut seen = self.seen.subscribe();
        seen.wait_for(|seen| seen.held).await.unwrap();
    }

    fn let_go(&self) {
        self.seen.send_modify(|seen| seen.let_go = true);
    }

    /// The worker waits for nothing but what is held back. A Docker that is slow to answer
    /// doesn't look like that.
    async fn is_all_that_is_left(&self) {
        let mut seen = self.seen.subscribe();
        loop {
            seen.wait_for(|seen| seen.unanswered == 0).await.unwrap();
            if timeout(Duration::from_secs(1), seen.changed())
                .await
                .is_err()
            {
                return;
            }
        }
    }
}

fn address_of(request: &[u8]) -> String {
    let line = request.split(|&byte| byte == b'\r').next();
    let line = String::from_utf8_lossy(line.unwrap_or_default());
    line.split(' ').nth(1).unwrap_or_default().into()
}

/// Whether a request is for something with this at the end of its address.
fn is_for(request: &[u8], path: &str) -> bool {
    address_of(request)
        .split('?')
        .next()
        .unwrap_or_default()
        .ends_with(path)
}

impl Seen {
    /// How many programs the worker wanted to start in this container. It also does so in others, such
    /// as to see whether sandboxes are kept apart.
    fn started_in(&self, container: &str) -> usize {
        let started = self.started.iter();
        started.filter(|one| one.contains(container)).count()
    }
}

/// What Docker says about the container of a sandbox.
async fn look(id: &str, format: &str) -> String {
    let said = Command::new("docker")
        .args(["inspect", "-f", format, &format!("swarm-{id}")])
        .output()
        .await
        .unwrap();
    String::from_utf8_lossy(&said.stdout).trim().to_owned()
}

async fn is_paused(id: &str) -> bool {
    look(id, "{{.State.Paused}}").await == "true"
}

/// Without any, it doesn't say them, as while it starts.
fn says_versions((docker, runc): (&str, &str)) -> String {
    let processor = match std::env::consts::ARCH {
        "x86_64" => "amd64",
        _ => "arm64",
    };
    let (status, body) = if docker.is_empty() {
        ("503 Service Unavailable", json!({ "message": "starting" }))
    } else {
        let runc = json!({ "Name": "runc", "Version": runc });
        let body = json!({ "Version": docker, "Arch": processor, "Components": [runc] });
        ("200 OK", body)
    };
    let body = body.to_string();
    let length = body.len();
    format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {length}\r\n\r\n{body}"
    )
}

/// The server may have decided with what the worker said about another Docker.
#[tokio::test]
async fn root_depends_on_the_docker_that_is_there_right_now() {
    let (test, other) = (TestDocker::new(), SlowDocker::new());
    let worker = Docker::new(&test.host, helpers()).at(other.api(120).await);
    // Now, because this asks the real one what it understands.
    let next = Docker::new(&test.host, helpers()).at(other.api(120).await);
    let is = |docker, runc| {
        let versions = Some((docker, runc));
        other.seen.send_modify(|seen| seen.versions = versions);
    };
    let is_root = async |id: &str| {
        let all = patiently(async || test.backend.list().await).await;
        all.iter().find(|found| found.id == id).unwrap().root
    };
    let by_itself = || Spec {
        root_anyway: false,
        ..with_root(spec(IMAGE))
    };
    for (docker, runc, sandbox, expected) in [
        ("29.10.1", "1.5.3", by_itself(), true),
        ("29.10.0", "1.5.3", by_itself(), false),
        ("29.10.0", "1.5.3", with_root(spec(IMAGE)), true),
        ("29.10.1", "1.1.11", with_root(spec(IMAGE)), false),
    ] {
        is(docker, runc);
        worker.create(&sandbox).await.unwrap();
        let case = format!("{docker} {runc}");
        assert_eq!(is_root(&sandbox.id).await, expected, "{case}");
        worker.delete(&sandbox.id).await.unwrap();
    }

    // An administrator chose it for any Docker, so it goes on, also with a new worker.
    let sandbox = with_root(spec(IMAGE));
    let id = &sandbox.id;
    is("29.10.1", "1.5.3");
    worker.create(&sandbox).await.unwrap();
    is("28.1.1", "1.2.5");
    let helper = Helper::connect(&next, id).await;
    assert_eq!(helper.shell("id -u").await.0, "0\n");
    drop(helper);
    worker.stop(id).await.unwrap();
    worker.start(id, PROXY).await.unwrap();
    drop(worker.connect(id).await.unwrap());
    let refused = |done: Result<(), Failure>| {
        let Err(Failure::Explained(problem)) = done else {
            panic!("{done:?}");
        };
        assert!(problem.contains("runc 1.1.11"), "{problem}");
        assert!(problem.contains("reset"), "{problem}");
    };
    is("29.10.1", "1.1.11");
    refused(worker.connect(id).await.map(drop));
    worker.stop(id).await.unwrap();
    refused(worker.start(id, PROXY).await);
    is("29.10.1", "1.5.3");
    worker.start(id, PROXY).await.unwrap();
    worker.stop(id).await.unwrap();
    // What it said before doesn't count for this.
    is("", "");
    assert!(worker.start(id, PROXY).await.is_err());
    assert_eq!(condition(&test.backend, id).await, Some(Condition::Stopped));
}

/// Nobody chose root for a Docker with known holes, so it only counts for the one that was there.
#[tokio::test]
async fn root_that_came_by_itself_ends_with_an_older_docker() {
    let (test, other) = (TestDocker::new(), SlowDocker::new());
    let worker = Docker::new(&test.host, helpers()).at(other.api(120).await);
    // Now, because this asks the real one what it understands.
    let next = Docker::new(&test.host, helpers()).at(other.api(120).await);
    let is = |docker, runc| {
        let versions = Some((docker, runc));
        other.seen.send_modify(|seen| seen.versions = versions);
    };
    // An image can claim anything, such as one that someone saved from a sandbox.
    let image = format!("swarm-test-claims:{}", test.host.to_lowercase());
    let make = format!(
        "printf 'FROM {IMAGE}\\nLABEL swarm.root=1 swarm.root.anyway=1\\n' | docker build -q -t {image} -"
    );
    let made = Command::new("sh").args(["-c", &make]).status().await;
    assert!(made.unwrap().success());
    let sandbox = Spec {
        root_anyway: false,
        ..with_root(spec(&image))
    };
    let (id, ordinary) = (&sandbox.id, spec(&image));
    is("29.10.1", "1.5.3");
    for one in [&sandbox, &ordinary] {
        worker.create(one).await.unwrap();
    }
    let labels =
        "{{index .Config.Labels \"swarm.root\"}} {{index .Config.Labels \"swarm.root.anyway\"}}";
    assert_eq!(look(id, labels).await, "1 0");
    assert_eq!(look(&ordinary.id, labels).await, "0 0");

    let container = &look(id, "{{.Id}}").await;
    let _connections = worker.connections(id).await.unwrap();
    test.inside(id, "echo mine > /workspace/kept").await;
    let problem = async || {
        // This is where it hears of another version.
        drop(worker.readiness().await);
        let all = patiently(async || worker.list().await).await;
        all.iter().find(|found| found.id == *id).unwrap().problem
    };
    assert_eq!(problem().await, None);

    is("28.1.1", "1.2.5");
    let started = other.seen.borrow().started_in(container);
    let refused = |done: Result<(), Failure>| {
        let Err(Failure::Explained(problem)) = done else {
            panic!("{done:?}");
        };
        for part in ["Docker 28.1.1", "Docker 29.10.1 or newer", "reset"] {
            assert!(problem.contains(part), "{problem}");
        }
    };
    refused(worker.connect(id).await.map(drop));
    // This one would first have to put its own helper in.
    other.hold_the_next();
    refused(next.connect(id).await.map(drop));
    refused(next.connections(id).await.map(drop));
    assert!(other.seen.borrow().hold);
    other.seen.send_modify(|seen| seen.hold = false);
    assert!(!is_paused(id).await);
    assert!(problem().await.unwrap().contains("too old"));
    assert_eq!(test.inside(id, END_DEVICE).await, "ended");
    let gave_up = async {
        while worker.readiness().await.device_problem.is_none() {
            sleep(Duration::from_millis(100)).await;
        }
    };
    timeout(Duration::from_secs(60), gave_up).await.unwrap();
    assert_eq!(other.seen.borrow().started_in(container), started);
    worker.stop(id).await.unwrap();
    refused(worker.start(id, PROXY).await);
    assert_eq!(condition(&test.backend, id).await, Some(Condition::Stopped));
    // The other one never had root.
    drop(worker.connect(&ordinary.id).await.unwrap());

    is("29.10.1", "1.5.3");
    worker.start(id, PROXY).await.unwrap();
    assert_eq!(problem().await, None);
    let helper = Helper::connect(&worker, id).await;
    assert_eq!(
        helper.shell("id -u; cat /workspace/kept").await.0,
        "0\nmine\n"
    );
    drop(helper);
    for one in [&sandbox, &ordinary] {
        worker.delete(&one.id).await.unwrap();
    }
    let removed = Command::new("docker").args(["rmi", &image]).output().await;
    assert!(removed.unwrap().status.success());
}

/// Docker does its part in the container of a script before anything of the image runs there.
#[tokio::test]
async fn a_script_still_runs_where_docker_is_too_old_for_root_in_sandboxes() {
    let (test, other) = (TestDocker::new(), SlowDocker::new());
    let worker = Docker::new(&test.host, helpers()).at(other.api(120).await);
    let sandbox = with_root(spec(IMAGE));
    worker.create(&sandbox).await.unwrap();
    let versions = Some(("20.10.8", "1.1.11"));
    other.seen.send_modify(|seen| seen.versions = versions);
    assert!(worker.connect(&sandbox.id).await.is_err());

    let order = Order {
        name: "old".into(),
        image: IMAGE.into(),
        // It also gets its network device.
        script: "set -e; id -u; grep net0 /proc/net/route".into(),
        network: PROXY,
        asked: 0,
        newest: false,
        known: None,
        cpu_millis: 1000,
        memory_mb: 256,
    };
    let network = Arc::new(Network::new(100));
    let done = worker.set_up(&order, &network, &|_| {});
    let done = timeout(Duration::from_secs(90), done).await.unwrap();
    assert!(matches!(done, Ok(Outcome::Ready(_))), "{done:?}");
}

/// Root can end the helper that holds the network device, and the worker then starts another.
#[tokio::test]
async fn no_new_device_after_docker_got_too_old_for_root() {
    let (test, other) = (TestDocker::new(), SlowDocker::new());
    let worker = Docker::new(&test.host, helpers()).at(other.api(120).await);
    let is = |runc| {
        let versions = Some(("29.10.1", runc));
        other.seen.send_modify(|seen| seen.versions = versions);
    };
    is("1.5.3");
    let sandbox = with_root(spec(IMAGE));
    let id = &sandbox.id;
    patiently(async || {
        test.backend.delete(id).await?;
        test.backend.create(&sandbox).await
    })
    .await;
    let container = &look(id, "{{.Id}}").await;
    let _connections = worker.connections(id).await.unwrap();
    assert_eq!(other.seen.borrow().started_in(container), 1);
    assert_eq!(test.inside(id, HAS_DEVICE).await, "yes");

    // One that is new enough gets another.
    assert_eq!(test.inside(id, END_DEVICE).await, "ended");
    let mut seen = other.seen.subscribe();
    let again = seen.wait_for(|seen| seen.started_in(container) == 2);
    drop(timeout(Duration::from_secs(60), again).await.unwrap());
    let has_device = async {
        while test.inside(id, HAS_DEVICE).await != "yes" {
            sleep(Duration::from_millis(100)).await;
        }
    };
    timeout(Duration::from_secs(60), has_device).await.unwrap();

    is("1.1.11");
    assert_eq!(test.inside(id, END_DEVICE).await, "ended");
    let gave_up = async {
        while worker.readiness().await.device_problem.is_none() {
            sleep(Duration::from_millis(100)).await;
        }
    };
    timeout(Duration::from_secs(60), gave_up).await.unwrap();
    assert_eq!(other.seen.borrow().started_in(container), 2);
}

/// The worker can connect to a sandbox again while it still makes a device for the connection before.
#[tokio::test]
async fn only_one_connection_at_a_time_makes_a_device() {
    let (test, slow) = (TestDocker::new(), SlowDocker::new());
    let worker = Docker::new(&test.host, helpers()).at(slow.api(120).await);
    let sandbox = with_root(spec(IMAGE));
    let id = &sandbox.id;
    patiently(async || {
        test.backend.delete(id).await?;
        test.backend.create(&sandbox).await
    })
    .await;
    let container = &look(id, "{{.Id}}").await;
    slow.seen
        .send_modify(|seen| seen.hold_with = Some("name=swarm-device-"));
    tokio::select! {
        _ = worker.connections(id) => panic!("it didn't wait for its device"),
        () = slow.holds_one() => {}
    }
    // Nobody waits for the first one any more, but it isn't done yet.
    let second = async { worker.connections(id).await.unwrap() };
    let let_go = async {
        slow.is_all_that_is_left().await;
        assert_eq!(slow.seen.borrow().started_in(container), 1);
        slow.let_go();
    };
    let (_connections, ()) = tokio::join!(second, let_go);
    assert_eq!(slow.seen.borrow().started_in(container), 2);
    // The first one took nothing away from the second.
    sleep(Duration::from_secs(2)).await;
    assert_eq!(test.inside(id, HAS_DEVICE).await, "yes");
    assert_eq!(worker.readiness().await.device_problem, None);
}

/// Ends the helper that holds the network device.
const END_DEVICE: &str = "for p in /proc/[0-9]*; do
        tr '\\0' ' ' < $p/cmdline 2>/dev/null | grep -q '^/.swarm/helper network' \
            && kill -9 ${p#/proc/} && echo ended
    done";
const HAS_DEVICE: &str = "grep -q net0 /proc/net/route && echo yes || echo no";

/// Docker could still begin to copy when nobody waits for that any more. Root could then lead it to
/// files of the host, if anything went on in there.
#[tokio::test]
async fn nothing_goes_on_with_root_while_docker_may_still_copy() {
    let (test, slow) = (TestDocker::new(), SlowDocker::new());
    // The next worker puts its own helper into a sandbox that runs. It gives up on that early.
    let worker = Docker::new(&test.host, helpers()).at(slow.api(10).await);
    let sandbox = with_root(spec(IMAGE));
    let id = &sandbox.id;
    patiently(async || {
        test.backend.delete(id).await?;
        test.backend.create(&sandbox).await
    })
    .await;
    let problem = async || {
        let all = patiently(async || worker.list().await).await;
        all.iter().find(|found| found.id == *id).unwrap().problem
    };
    assert_eq!(problem().await, None);

    slow.seen.send_modify(|seen| seen.cut = true);
    slow.hold_the_next();
    let connected = loop {
        let connected = worker.connect(id).await;
        if slow.seen.borrow().held {
            break connected;
        }
    };
    let Err(Failure::Explained(why)) = connected else {
        panic!("it connected while Docker still copies something");
    };
    assert_eq!(why, NO_ANSWER);
    assert!(is_paused(id).await);
    assert!(problem().await.unwrap().contains("stand still"));
    // Docker only begins now. The next try has to wait for that.
    slow.let_go();
    drop(patiently(async || worker.connect(id).await).await);
    assert!(!is_paused(id).await);
    assert_eq!(problem().await, None);

    // Docker can also fail to let them go on.
    let next = Docker::new(&test.host, helpers()).at(slow.api(120).await);
    slow.seen.send_modify(|seen| seen.refuse = Some("/unpause"));
    assert!(next.connect(id).await.is_err());
    assert_eq!(slow.seen.borrow().refuse, None);
    assert!(is_paused(id).await);
    drop(patiently(async || next.connect(id).await).await);
    assert!(!is_paused(id).await);
    let helper = Helper::connect(&next, id).await;
    assert_eq!(helper.shell("id -u").await.0, "0\n");
}

/// Docker can take long for this, and whoever connected may be gone by then.
#[tokio::test]
async fn a_slow_copy_shows_and_is_only_done_once() {
    let (test, slow) = (TestDocker::new(), SlowDocker::new());
    let limit = Duration::from_secs(2);
    let worker = Docker::new(&test.host, helpers()).at(slow.api(120).await);
    let worker = worker.standing_still_within(limit);
    let sandbox = with_root(spec(IMAGE));
    let id = &sandbox.id;
    patiently(async || {
        test.backend.delete(id).await?;
        test.backend.create(&sandbox).await
    })
    .await;
    let problem = async || {
        let all = patiently(async || worker.list().await).await;
        all.iter().find(|found| found.id == *id).unwrap().problem
    };
    slow.hold_the_next();
    tokio::select! {
        _ = worker.connect(id) => panic!("it connected while Docker still copies something"),
        () = slow.holds_one() => {}
    }
    assert!(is_paused(id).await);
    assert_eq!(problem().await, None);
    sleep(limit).await;
    assert!(problem().await.unwrap().contains("stand still"));

    slow.let_go();
    let goes_on = async {
        while is_paused(id).await {
            sleep(Duration::from_millis(100)).await;
        }
    };
    timeout(Duration::from_secs(60), goes_on).await.unwrap();
    assert_eq!(problem().await, None);
    // Nothing is copied again, so this one stays unused.
    slow.hold_the_next();
    drop(patiently(async || worker.connect(id).await).await);
    assert!(slow.seen.borrow().hold);
}

/// Someone could stop and start it right then.
#[tokio::test]
async fn a_sandbox_with_root_only_starts_once_docker_has_copied_everything() {
    let (test, slow) = (TestDocker::new(), SlowDocker::new());
    let worker = Docker::new(&test.host, helpers()).at(slow.api(120).await);
    let sandbox = with_root(spec(IMAGE));
    let id = &sandbox.id;
    patiently(async || {
        test.backend.delete(id).await?;
        test.backend.create(&sandbox).await
    })
    .await;
    slow.hold_the_next();
    let connect = async { drop(worker.connect(id).await) };
    let restart = async {
        slow.holds_one().await;
        patiently(async || test.backend.stop(id).await).await;
        tokio::select! {
            () = patiently(async || worker.start(id, PROXY).await) => {
                panic!("it started while Docker still copies something");
            }
            () = slow.is_all_that_is_left() => {}
        }
        slow.let_go();
        patiently(async || worker.start(id, PROXY).await).await;
        assert!(slow.seen.borrow().saved);
    };
    tokio::join!(connect, restart);
    let helper = Helper::connect(&worker, id).await;
    assert_eq!(helper.shell("id -u").await.0, "0\n");
}

const NO_ANSWER: &str = "Docker isn't answering.";

/// Tries again if the real Docker takes too long, as the worker does.
async fn patiently<T>(run: impl AsyncFn() -> Result<T, Failure>) -> T {
    let slow = [NO_ANSWER, "Docker can't stop this sandbox."];
    let tries = async {
        loop {
            match run().await {
                Err(Failure::Explained(problem))
                    if slow.iter().any(|slow| problem.starts_with(slow)) => {}
                done => return done.unwrap(),
            }
        }
    };
    let done = timeout(Duration::from_secs(180), tries).await;
    done.expect("it never got that far")
}

/// One from before users had names, which doesn't run.
async fn older_sandbox(test: &TestDocker, users: Put) -> String {
    let sandbox = spec(IMAGE);
    patiently(async || {
        // What an earlier try left.
        test.backend.delete(&sandbox.id).await?;
        test.backend.create(&sandbox).await
    })
    .await;
    patiently(async || test.backend.stop(&sandbox.id).await).await;
    test.put(&sandbox.id, &[users]);
    sandbox.id
}

#[tokio::test]
async fn an_interrupted_start_never_undoes_a_change() {
    let (test, slow) = (TestDocker::new(), SlowDocker::new());
    let worker = Docker::new(&test.host, helpers()).at(slow.api(120).await);
    // This image lets everybody change the file.
    let users = "root:x:0:0::/root:/bin/sh\n";
    let id = &older_sandbox(&test, file("etc/passwd", 0o666, users)).await;

    slow.hold_the_next();
    patiently(async || {
        tokio::select! {
            started = worker.start(id, PROXY) => {
                started?;
                panic!("it started without saving a name");
            }
            () = slow.holds_one() => Ok(()),
        }
    })
    .await;
    // Docker saves it only now, while the next start is already on its way.
    let let_go = async {
        slow.is_all_that_is_left().await;
        slow.let_go();
    };
    let start = async {
        patiently(async || worker.start(id, PROXY).await).await;
        assert!(slow.seen.borrow().saved, "Docker may still save the file");
    };
    tokio::join!(start, let_go);
    let change = "sed 's/^agent:/riley:/' /etc/passwd > new && cat new > /etc/passwd; whoami";
    assert_eq!(test.inside(id, change).await, "riley");

    // It also stays with the next start.
    patiently(async || worker.stop(id).await).await;
    patiently(async || worker.start(id, PROXY).await).await;
    let ours = "riley:x:1000:1000::/home/agent:/bin/sh";
    let seen = test
        .inside(id, "cat /etc/passwd; stat -c '%a' /etc/passwd")
        .await;
    assert_eq!(seen, format!("{users}{ours}\n666"));
}

#[tokio::test]
async fn a_docker_that_is_stuck_on_one_sandbox_only_holds_up_that_one() {
    let (test, slow) = (TestDocker::new(), SlowDocker::new());
    // Less than a start may take, so that a save that keeps to this limit shows.
    let worker = Docker::new(&test.host, helpers()).at(slow.api(10).await);
    let users = || file("etc/passwd", 0o644, "root:x:0:0::/root:/bin/sh\n");
    let stuck = &older_sandbox(&test, users()).await;
    let other = &older_sandbox(&test, users()).await;

    slow.hold_the_next();
    let gives_up = async {
        let started = loop {
            let started = worker.start(stuck, PROXY).await;
            if slow.seen.borrow().held {
                break started;
            }
            // The real Docker was too slow even before that.
            patiently(async || test.backend.stop(stuck).await).await;
        };
        let Err(Failure::Explained(problem)) = started else {
            panic!("it started while Docker still saves a file in it");
        };
        assert_eq!(problem, NO_ANSWER);
    };
    // Nothing lets go of the first one before this has started.
    let others = async {
        slow.holds_one().await;
        patiently(async || worker.start(other, PROXY).await).await;
    };
    tokio::join!(gives_up, others);
    // Trying again makes no difference until Docker has saved it.
    tokio::select! {
        () = patiently(async || worker.start(stuck, PROXY).await) => {
            panic!("it started while Docker still saves a file in it");
        }
        () = slow.is_all_that_is_left() => {}
    }
    let all = patiently(async || test.backend.list().await).await;
    let now = all.iter().find(|found| found.id == *stuck).unwrap();
    assert_eq!(now.condition, Condition::Stopped);

    slow.let_go();
    patiently(async || worker.start(stuck, PROXY).await).await;
    assert!(slow.seen.borrow().saved);
    assert_eq!(test.inside(stuck, "whoami").await, "agent");
}
