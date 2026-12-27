//! Every backend has to pass `behaves`. Each also has its own tests for how well
//! it isolates sandboxes, because that differs too much to share.

mod support;

use std::{sync::Arc, time::Duration};

use support::{Helper, IMAGE, PROXY, TestDocker, TestQemu, reply, spec};
use swarm_protocol::{GIT_SETTINGS, v1::helper_reply::Body};
use swarm_worker::{
    backend::{Backend, Condition, Failure, Found},
    qemu::image,
};
use tokio::{process::Command, time::Instant};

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
    tokio::time::sleep(Duration::from_millis(500)).await;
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
