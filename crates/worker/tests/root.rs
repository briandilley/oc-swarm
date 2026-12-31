//! Containers where agents are root: what they can do there, and that it ends at the container.

mod support;

use std::{
    collections::HashMap,
    net::Ipv4Addr,
    process::Stdio,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use support::{Helper, IMAGE, OWN, PROXY, TestDocker, What, helpers, no_agents, reply, spec};
use swarm_protocol::{
    PROGRAM_CONNECTIONS,
    streams::{self, End},
    v1::{
        Dial, Dialed, FilePart, Machine, Network as Policy, NetworkKind, Sandbox, Sandboxes,
        Upload, WriteFile, helper_reply::Body, helper_request::Body as Request, sandbox::Wanted,
    },
};
use swarm_worker::{
    backend::{Backend, Spec},
    docker::Docker,
    keeper::Keeper,
    network::Network,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader, join},
    net::TcpListener,
    process::Command,
    sync::watch,
    task::JoinSet,
    time::{sleep, timeout},
};

const NORMAL: NetworkKind = NetworkKind::Normal;
const DEBIAN: &str = "debian:stable-slim";
/// CHOWN, DAC_OVERRIDE, FOWNER, FSETID, KILL, SETGID, SETUID and SETFCAP. This is the whole list, and
/// each more is a way to do something to the host or to other sandboxes. See ADR 0071 first.
const RIGHTS: &str = "00000000800000fb";
const NONE: &str = "0000000000000000";

fn root(image: &str) -> Spec {
    Spec {
        root: true,
        // Whichever Docker is here.
        root_anyway: true,
        memory_mb: 512,
        cpu_millis: 1000,
        ..spec(image)
    }
}

async fn docker(arguments: &[&str]) -> String {
    let mut docker = Command::new("docker");
    let done = docker.args(arguments).stderr(Stdio::inherit()).output();
    String::from_utf8(done.await.unwrap().stdout)
        .unwrap()
        .trim()
        .to_owned()
}

#[tokio::test]
async fn root_has_exactly_these_rights_and_only_where_it_was_asked_for() {
    let test = TestDocker::new();
    let daemon = |root| Spec {
        daemon: true,
        machine: String::new(),
        root,
        ..spec(IMAGE)
    };
    // Whatever the server says, agent daemons hold logins and never get any rights.
    for (sandbox, user, rights) in [
        (root(IMAGE), "0", RIGHTS),
        (spec(IMAGE), "1000", NONE),
        (daemon(true), "61000", NONE),
        (daemon(false), "61000", NONE),
    ] {
        let id = &sandbox.id;
        test.backend.create(&sandbox).await.unwrap();
        // Inheritable and ambient rights would go to programs of other users.
        let (some, none) = (rights, NONE);
        let expected = format!(
            "{user}\n{user}\nCapInh:\t{none}\nCapPrm:\t{some}\nCapEff:\t{some}\nCapBnd:\t{some}\n\
             CapAmb:\t{none}\nNoNewPrivs:\t1\nSeccomp:\t2"
        );
        let look = "id -u; id -g; grep -E '^(Cap|NoNewPrivs|Seccomp:)' /proc/self/status";
        assert_eq!(test.inside(id, look).await, expected);
        let helper = Helper::connect(&test.backend, id).await;
        assert_eq!(helper.shell(look).await.0.trim(), expected);
        drop(helper);
        // The first program too.
        let first = test
            .inside(id, "grep -E '^Cap(Eff|Bnd)' /proc/1/status")
            .await;
        assert_eq!(first, format!("CapEff:\t{some}\nCapBnd:\t{some}"));

        let settings = "{{.HostConfig.Privileged}} {{len .HostConfig.Devices}} \
            {{len .HostConfig.Binds}} {{len .Mounts}} {{.HostConfig.SecurityOpt}} \
            {{.HostConfig.CapDrop}} {{.HostConfig.PidMode}} {{.HostConfig.IpcMode}} \
            {{.HostConfig.NetworkMode}} [{{.Config.User}}] {{.Config.WorkingDir}}";
        let settings = docker(&["inspect", "-f", settings, &format!("swarm-{id}")]).await;
        // Docker must not look up a user, or go to a folder, that root in there could replace.
        let (named, folder) = match user {
            "0" => (String::new(), "/"),
            user => (format!("{user}:{user}"), "/workspace"),
        };
        let usual = "false 0 0 0 [no-new-privileges] [ALL]  private none";
        assert_eq!(settings, format!("{usual} [{named}] {folder}"));
        let hidden = "{{join .HostConfig.MaskedPaths \" \"}}";
        let hidden = docker(&["inspect", "-f", hidden, &format!("swarm-{id}")]).await;
        assert!(hidden.contains("/proc/kcore"), "{hidden}");
        assert_eq!(hidden.contains("/proc/dynamic_debug"), user == "0");
        if user == "0" {
            assert!(hidden.contains("/sys/devices/virtual/powercap"), "{hidden}");
        }
        let found = test.backend.list().await.unwrap();
        let found = found.iter().find(|found| found.id == *id).unwrap();
        assert_eq!(found.root, user == "0");
    }
}

/// One that was made before root was possible has no mark for it, and could be in an image that
/// has one of its own.
#[tokio::test]
async fn an_older_sandbox_keeps_its_ordinary_user() {
    let test = TestDocker::new();
    let sandbox = spec(IMAGE);
    let (id, name) = (&sandbox.id, format!("swarm-{}", sandbox.id));
    let label = |key: &str, value: &str| format!("--label=swarm.{key}={value}");
    docker(&[
        "create",
        "--name",
        &name,
        "--network=none",
        "--user=1000:1000",
        "--cap-drop=ALL",
        "--security-opt=no-new-privileges",
        "--env=HOME=/home/agent",
        &label("host", &test.host),
        &label("sandbox", id),
        &label("owner", "riley"),
        &label("machine", "linux"),
        IMAGE,
        "sleep",
        "1000",
    ])
    .await;
    // Earlier workers made it too.
    test.put(id, &[("workspace", 0o755, What::FolderOfTheUser)]);
    docker(&["start", &name]).await;
    for network in [PROXY, NORMAL, PROXY] {
        test.backend.stop(id).await.unwrap();
        test.backend.start(id, network).await.unwrap();
        let look = "id -u; whoami; grep -E '^Cap(Eff|Bnd)' /proc/self/status | cut -f2";
        let expected = format!("1000\nagent\n{NONE}\n{NONE}");
        assert_eq!(test.inside(id, look).await, expected);
        assert!(!test.backend.list().await.unwrap()[0].root);
    }
}

/// A package source of our own, because tests ask nobody else. Its only package does what the
/// scripts of real ones do: it adds a user, gives it files and folders, and sets a group's right.
const MAKE_PACKAGE: &str = r#"set -e
mkdir -p /tmp/p/DEBIAN /tmp/p/usr/bin /tmp/p/var/lib/greeting /tmp/source
cat > /tmp/p/DEBIAN/control <<END
Package: swarm-greeting
Version: 1.0
Architecture: all
Maintainer: Alex <alex@swarm.test>
Description: Says hello
END
cat > /tmp/p/DEBIAN/postinst <<'END'
#!/bin/sh
set -e
groupadd -r greeter
useradd -r -g greeter -d /var/lib/greeting greeter
chown greeter:greeter /var/lib/greeting
chmod 2750 /var/lib/greeting
su -s /bin/sh greeter -c 'echo hello > /var/lib/greeting/words'
END
printf '#!/bin/sh\ncat /var/lib/greeting/words\n' > /tmp/p/usr/bin/swarm-greeting
chmod 755 /tmp/p/DEBIAN/postinst /tmp/p/usr/bin/swarm-greeting
dpkg-deb --build --root-owner-group /tmp/p /tmp/source/swarm-greeting.deb >/dev/null
cd /tmp/source
{ cat /tmp/p/DEBIAN/control
  echo "Filename: ./swarm-greeting.deb"
  echo "Size: $(stat -c %s swarm-greeting.deb)"
  echo "SHA256: $(sha256sum swarm-greeting.deb | cut -d' ' -f1)"
} > Packages
rm -rf /tmp/p"#;

const SOURCE: u16 = 7080;

/// Hands out these files at an address, until this is dropped.
async fn serve(address: Ipv4Addr, files: HashMap<String, Vec<u8>>) -> JoinSet<()> {
    let listener = TcpListener::bind((address, SOURCE)).await.unwrap();
    let mut all = JoinSet::new();
    all.spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let files = files.clone();
            tokio::spawn(async move {
                let mut stream = BufReader::new(stream);
                let mut asked = String::new();
                let mut line = String::new();
                while stream.read_line(&mut line).await? > 2 {
                    if asked.is_empty() {
                        asked = line.split(' ').nth(1).unwrap_or_default().into();
                    }
                    line.clear();
                }
                let name = asked.rsplit('/').next().unwrap_or_default();
                let (status, found) = match files.get(name) {
                    Some(found) => ("200 OK", &found[..]),
                    None => ("404 Not Found", &[][..]),
                };
                let head = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    found.len()
                );
                stream.write_all(head.as_bytes()).await?;
                stream.write_all(found).await?;
                stream.shutdown().await
            });
        }
    });
    all
}

/// Installs the package as an agent would, and shows that it works.
const INSTALL: &str = "export DEBIAN_FRONTEND=noninteractive
    rm -f /etc/apt/sources.list /etc/apt/sources.list.d/*
    echo 'deb [trusted=yes] SOURCE ./' > /etc/apt/sources.list
    apt-get update 2>&1 | grep -E '^[EW]:'
    apt-get install -y --no-install-recommends swarm-greeting 2>&1 | grep -E '^(E:|W:|dpkg: err)'
    swarm-greeting";
const LOOK: &str = "swarm-greeting; stat -c '%a %U %G' /var/lib/greeting; id -un; cat ~/kept";

async fn stop_and_start(test: &TestDocker, id: &str, network: NetworkKind) {
    test.backend.stop(id).await.unwrap();
    test.backend.start(id, network).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn installs_packages_that_stay_until_a_reset() {
    let test = TestDocker::new();
    let sandbox = Spec {
        network: NORMAL,
        ..root(DEBIAN)
    };
    let id = &sandbox.id;
    test.backend.create(&sandbox).await.unwrap();
    let before = test.backend.disk_use().await.unwrap()[id];
    let helper = Helper::connect(&test.backend, id).await;
    let made = helper.shell(MAKE_PACKAGE).await;
    assert_eq!((&*made.1, made.2), ("", 0));
    let files = files_of(id).await;

    let format = "{{range .IPAM.Config}}{{.Gateway}}{{end}}";
    let name = format!("swarm-{}", test.host);
    let gateway = docker(&["network", "inspect", "-f", format, &name]).await;
    // On a Mac, Docker's networks are in a virtual machine.
    let _source;
    if cfg!(target_os = "linux") {
        let gateway: Ipv4Addr = gateway.parse().unwrap();
        _source = serve(gateway, files).await;
        let install = INSTALL.replace("SOURCE", &format!("http://{gateway}:{SOURCE}/"));
        assert_eq!(helper.shell(&install).await.0, "hello\n");
    } else {
        let install = "dpkg -i /tmp/source/swarm-greeting.deb >/dev/null; swarm-greeting";
        assert_eq!(helper.shell(install).await.0, "hello\n");
    }
    helper
        .shell("echo kept > ~/kept; head -c 20000000 /dev/urandom > /usr/lib/large")
        .await;
    drop(helper);

    // After it slept, with another network, and with the next worker.
    let expected = "hello\n2750 greeter greeter\nroot\nkept\n";
    for network in [NORMAL, PROXY] {
        stop_and_start(&test, id, network).await;
        let helper = Helper::connect(&test.backend, id).await;
        assert_eq!(helper.shell(LOOK).await.0, expected);
    }
    let next = Docker::new(&test.host, helpers());
    let helper = Helper::connect(&next, id).await;
    assert_eq!(helper.shell(LOOK).await.0, expected);
    // It counts like the sandbox's other files.
    let more = next.disk_use().await.unwrap()[id] - before;
    assert!((20_000_000..40_000_000).contains(&more), "{more}");

    // A reset makes a new one, and nothing is left.
    next.delete(id).await.unwrap();
    next.create(&sandbox).await.unwrap();
    let helper = Helper::connect(&next, id).await;
    let left = "ls /home/agent; command -v swarm-greeting; grep greeter /etc/passwd";
    assert_eq!(helper.shell(left).await.0, "");
}

/// What `MAKE_PACKAGE` left in a sandbox.
async fn files_of(id: &str) -> HashMap<String, Vec<u8>> {
    let mut files = HashMap::new();
    for name in ["Packages", "swarm-greeting.deb"] {
        let path = format!("/tmp/source/{name}");
        let read = ["exec", &format!("swarm-{id}"), "cat", &path];
        let done = Command::new("docker").args(read).output().await.unwrap();
        assert!(done.status.success() && !done.stdout.is_empty(), "{done:?}");
        files.insert(name.into(), done.stdout);
    }
    files
}

/// The worker around a sandbox with the proxy.
struct Home {
    keeper: Keeper,
    /// Never locked.
    _lock: watch::Sender<bool>,
    sandbox: Spec,
}

impl Home {
    fn new(test: &TestDocker, sandbox: Spec) -> Self {
        let names = |name: &str| {
            Some(match name {
                "source.test" | "other.test" => Some(OWN.0.into()),
                _ => None,
            })
        };
        let network = Network::with_names(64, |address| address == OWN.0, names);
        let (lock, unlocked) = watch::channel(false);
        let backend: std::sync::Arc<dyn Backend> =
            std::sync::Arc::new(Docker::new(&test.host, helpers()));
        let backends = HashMap::from([("docker", backend)]);
        let home = Self {
            keeper: Keeper::start(backends, network, unlocked, no_agents()),
            _lock: lock,
            sandbox,
        };
        home.want(&["source.test:7080"], true);
        home
    }

    fn want(&self, destinations: &[&str], root: bool) {
        let sandbox = Sandbox {
            id: self.sandbox.id.clone(),
            owner_id: self.sandbox.owner.clone(),
            machine_id: self.sandbox.machine.clone(),
            wanted: Wanted::Running.into(),
            backend: "docker".into(),
            image: self.sandbox.image.clone(),
            cpu_millis: self.sandbox.cpu_millis,
            memory_mb: self.sandbox.memory_mb,
            root,
            root_anyway: root,
            ..Default::default()
        };
        let policy = Policy {
            public: false,
            destinations: destinations.iter().map(|&one| one.into()).collect(),
            kind: PROXY.into(),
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

    async fn shell(&self, script: &str) -> String {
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

    /// What the server hears about it.
    async fn told_root(&self) -> Option<bool> {
        let mut reports = self.keeper.reports();
        for _ in 0..2 {
            reports.changed().await.unwrap();
        }
        reports.borrow().reports[0].root
    }
}

/// Only what an administrator approved, and the rest is refused as always. Then root takes the
/// network device itself, which has to change nothing about that.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn with_the_proxy_root_only_reaches_what_is_approved_even_with_the_device() {
    let test = TestDocker::new();
    let home = Home::new(&test, root(DEBIAN));
    assert_eq!(home.shell(MAKE_PACKAGE).await, "");
    let _source = serve(OWN.0, files_of(&home.sandbox.id).await).await;
    let install = INSTALL.replace("SOURCE", "http://source.test:7080/");
    assert_eq!(home.shell(&install).await, "hello\n");
    assert_eq!(home.told_root().await, Some(true));

    // Without the proxy's variables, through the device. Bash can connect by itself.
    let connect = "try() { timeout 5 bash -c \"exec 3<>/dev/tcp/$1/$2\" 2>/dev/null \
            && echo \"$1 yes\" || echo \"$1 no\"; }
        try source.test 7080; try other.test 7080; try source.test 7999; try 192.168.1.1 80
        try 169.254.169.254 80; try 172.17.0.1 22; try example.com 443";
    let allowed = "source.test yes\nother.test no\nsource.test no\n192.168.1.1 no\n\
        169.254.169.254 no\n172.17.0.1 no\nexample.com no\n";
    assert_eq!(home.shell(connect).await, allowed);

    // Its own program in place of ours gets the device next. It only leads to the worker.
    let take = "cp /.swarm/helper /.swarm/real
        printf '#!/bin/sh\\n[ \"$1\" = network ] && id -u >> /tmp/took\\nexec /.swarm/real \"$@\"\\n' > /tmp/own
        chmod 755 /tmp/own; touch /tmp/took; chmod 666 /tmp/took; mv /tmp/own /.swarm/helper
        for p in /proc/[0-9]*; do
            tr '\\0' ' ' < $p/cmdline 2>/dev/null | grep -q '^/.swarm/helper network' \
                && kill -9 ${p#/proc/} && echo ended
        done
        for _ in $(seq 200); do
            [ -s /tmp/took ] && grep -q net0 /proc/net/route && break; sleep 0.1
        done
        cat /tmp/took";
    assert_eq!(home.shell(take).await, "ended\n0\n");
    sleep(Duration::from_secs(1)).await;
    assert_eq!(home.shell(connect).await, allowed);
    // Not even now can it change the network itself.
    let change = "(echo 1 > /proc/sys/net/ipv4/ip_forward) 2>/dev/null && echo FORWARDS
        /.swarm/real make-network other >/dev/null 2>&1 && echo MADE
        echo tried";
    assert_eq!(home.shell(change).await, "tried\n");
}

/// It can also say anything to the worker itself, in place of what holds the device.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn whoever_lies_about_the_device_only_harms_its_own_sandbox() {
    const MEETS: &str = "4712";
    let test = TestDocker::new();
    let other = root(IMAGE);
    test.backend.create(&other).await.unwrap();
    let replace = |says: &str| {
        format!(
            "cp /.swarm/helper /.swarm/real && cat > /.swarm/new <<'END'
#!/bin/sh
[ \"$1\" = network ] || exec /.swarm/real \"$@\"
{says}
END
chmod 755 /.swarm/new && mv /.swarm/new /.swarm/helper && echo done"
        )
    };
    let ready = "echo waiting; echo ready";
    for says in [
        "exec cat /dev/zero",
        "exec sleep 1000",
        "echo waiting; exec sleep 1000",
        &format!("{ready}; exec cat /dev/zero"),
    ] {
        let sandbox = root(IMAGE);
        let id = &sandbox.id;
        test.backend.create(&sandbox).await.unwrap();
        assert_eq!(test.inside(id, &replace(says)).await, "done");
        let since = Instant::now();
        let both = async {
            let next = async {
                sleep(Duration::from_millis(500)).await;
                test.backend.connections(&other.id).await.unwrap()
            };
            tokio::join!(test.backend.connections(id), next)
        };
        let (lies, honest) = timeout(Duration::from_secs(20), both).await.expect(says);
        println!("{says}: {:?}", since.elapsed());
        let look = "cut -f1 /proc/net/route | grep net0";
        assert_eq!(test.inside(&other.id, look).await, "net0", "{says}");
        assert!(honest.is_some());
        drop(lies.unwrap());
        test.backend.delete(id).await.unwrap();
    }

    // One that speaks as ours does. The worker still decides where each connection leads.
    let home = Home::new(&test, root(IMAGE));
    let id = home.sandbox.id.clone();
    let _source = serve(OWN.0, HashMap::new()).await;
    let container = format!("swarm-{id}");
    let says = format!("{ready}; exec nc 127.0.0.1 {MEETS}");
    assert_eq!(home.shell(&replace(&says)).await, "done\n");
    let mut meets = Command::new("docker")
        .args(["exec", "-i", &container, "nc", "-l", "-p", MEETS])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let io = join(meets.stdout.take().unwrap(), meets.stdin.take().unwrap());
    let end = End::Far(0, 4 * PROGRAM_CONNECTIONS);
    let (opener, connection) = streams::connect(io, end, streams::refuse);
    let mut work = JoinSet::new();
    work.spawn(connection);
    let kill = "kill -9 $(pgrep -f '^/.swarm/helper networ[k]') && echo ended";
    assert_eq!(home.shell(kill).await, "ended\n");
    let dial = async |dial: Dial| {
        let mut stream = opener.open().await.unwrap();
        streams::write(&mut stream, &dial).await.unwrap();
        let answer = timeout(Duration::from_secs(20), streams::read(&mut stream));
        let answer: Dialed = answer.await.unwrap().unwrap();
        answer.connected
    };
    let named = |name: &str, port| Dial {
        name: name.into(),
        port,
        ..Default::default()
    };
    let address = |address: Ipv4Addr, port| Dial {
        address: address.into(),
        port,
        ..Default::default()
    };
    assert!(dial(named("source.test", 7080)).await);
    for refused in [
        named("other.test", 7080),
        named("source.test", 7999),
        named("source.test", u32::MAX),
        named(&format!("{}.sandbox", other.id), 80),
        named(&"x".repeat(500_000), 80),
        address(Ipv4Addr::LOCALHOST, 7080),
        address(Ipv4Addr::new(169, 254, 169, 254), 80),
        Dial {
            datagrams: true,
            ..address(Ipv4Addr::new(192, 168, 1, 1), 53)
        },
        Dial::default(),
    ] {
        assert!(!dial(refused.clone()).await, "{refused:?}");
    }
    // What makes no sense, and more than any helper has.
    for bytes in [
        vec![0xff; 1000],
        vec![0; 1000],
        100_u32.to_be_bytes().into(),
    ] {
        let mut stream = opener.open().await.unwrap();
        stream.write_all(&bytes).await.unwrap();
        stream.flush().await.unwrap();
    }
    let mut held = Vec::new();
    let hold = async {
        for _ in 0..3 * PROGRAM_CONNECTIONS {
            let mut stream = opener.open().await.unwrap();
            stream.write_all(&[0]).await.unwrap();
            stream.flush().await.unwrap();
            held.push(stream);
        }
    };
    // It may have to wait for places, which come back once the worker is tired of waiting.
    let _ = timeout(Duration::from_secs(5), hold).await;
    assert!(held.len() > 200, "{}", held.len());
    assert_eq!(home.shell("echo still").await, "still\n");
    assert_eq!(home.told_root().await, Some(true));
}

/// Everything that would lead out of the container, from inside.
#[tokio::test]
async fn root_ends_at_its_container() {
    let test = TestDocker::new();
    let (sandbox, neighbor) = (root(IMAGE), root(IMAGE));
    test.backend.create(&sandbox).await.unwrap();
    test.backend.create(&neighbor).await.unwrap();
    test.inside(
        &neighbor.id,
        "echo secret > /home/agent/secret; sleep 1234 >/dev/null 2>&1 &",
    )
    .await;
    // Otherwise, what is missing would look like something that was refused.
    let missing =
        "for one in mknod mount umount chroot unshare nsenter hostname date nice ip arping dmesg ps
        do command -v $one >/dev/null || echo no $one; done; echo looked";
    assert_eq!(test.inside(&sandbox.id, missing).await, "looked");
    let attack = "
        mknod /tmp/disk b 8 0 2>/dev/null && echo MADE A DISK
        mknod /tmp/tun c 10 200 2>/dev/null && echo MADE A TUN
        mount -t tmpfs none /mnt 2>/dev/null && echo MOUNTED
        mount -o remount,rw /proc/sys 2>/dev/null && echo REMOUNTED
        umount /etc/hosts 2>/dev/null && echo UNMOUNTED
        for one in dev proc sys
        do mv /$one /moved 2>/dev/null && echo MOVED $one, which counts at the next start; done
        find /proc/dynamic_debug /sys/devices/virtual/powercap -mindepth 1 2>/dev/null
        chroot / true 2>/dev/null && echo CHANGED ROOT
        unshare -r true 2>/dev/null && echo NEW USERS
        unshare -m true 2>/dev/null && echo NEW MOUNTS
        nsenter -t 1 -m true 2>/dev/null && echo ENTERED
        (echo 1 > /proc/sys/kernel/sysrq) 2>/dev/null && echo CHANGED LINUX
        (echo b > /proc/sysrq-trigger) 2>/dev/null && echo RESTARTED
        (echo x > /proc/sys/kernel/core_pattern) 2>/dev/null && echo CRASH PROGRAM
        (echo 1 > /sys/fs/cgroup/cgroup.procs) 2>/dev/null && echo LEFT ITS LIMITS
        (echo max > /sys/fs/cgroup/memory.max) 2>/dev/null && echo MORE MEMORY
        (echo -1000 > /proc/self/oom_score_adj) 2>/dev/null && echo NEVER ENDS
        hostname other 2>/dev/null && echo RENAMED
        date -s 2020-01-01 >/dev/null 2>&1; [ $(date +%Y) = 2020 ] && echo CHANGED TIME
        nice -n -5 true 2>/dev/null && [ $(nice -n -5 nice 2>/dev/null) = -5 ] && echo FASTER
        ip link set lo down 2>/dev/null && echo DOWN
        ip addr add 10.9.9.9/32 dev lo 2>/dev/null && echo ADDED
        arping -c 1 -w 1 -I lo 10.0.0.1 2>&1 | grep -q 'not permitted' || echo RAW PACKETS
        dmesg >/dev/null 2>&1 && echo READ THE LOG OF LINUX
        ps -o args | grep -q '[s]leep 1234' && echo SEES THE NEIGHBOR
        find / -name docker.sock 2>/dev/null
        ls /dev | grep -E '^(sd|vd|nvme|kvm|mem|kmsg)'
        echo tried";
    assert_eq!(test.inside(&sandbox.id, attack).await, "tried");
    // Files with the rights of root have no effect for others.
    let own = "mkdir /tmp/own; cp /bin/busybox /tmp/own; chmod 4755 /tmp/own/busybox; adduser -D riley
        su riley -c 'cd /tmp/own; ./busybox id -u; ./busybox cat /etc/shadow 2>&1 | grep -c denied'";
    assert_eq!(test.inside(&sandbox.id, own).await, "1000\n1");
}

/// Its files are ours to replace, but only until the next start.
#[tokio::test]
async fn a_start_puts_our_helper_back() {
    let test = TestDocker::new();
    let sandbox = root(IMAGE);
    let id = &sandbox.id;
    test.backend.create(&sandbox).await.unwrap();
    let sum = "sha256sum /.swarm/helper /.swarm/rg /.swarm/gitconfig; readlink /.swarm/bin/gh";
    let before = test.inside(id, sum).await;
    // Also links that lead elsewhere, which nothing may follow.
    let replace = "cd /.swarm; mkdir /tmp/other; echo mine > /tmp/other/file
        rm -r rg bin; ln -s /tmp/other/file rg; ln -s /tmp/other bin; echo mine > gitconfig
        cp /bin/busybox /tmp/helper; mv /tmp/helper helper; echo $?";
    assert_eq!(test.inside(id, replace).await, "0");
    assert_ne!(test.inside(id, sum).await, before);
    stop_and_start(&test, id, PROXY).await;
    assert_eq!(test.inside(id, sum).await, before);
    let other = "cat /tmp/other/file; ls /tmp/other";
    assert_eq!(test.inside(id, other).await, "mine\nfile");
    let helper = Helper::connect(&test.backend, id).await;
    assert_eq!(helper.shell("id -u").await.0, "0\n");
}

/// Docker reads these files on the host at each start, and never in between. Older versions of runc
/// also read them for each program, but inside the container. Nothing here puts a pipe there,
/// because that could block the Docker that everyone shares if this didn't work.
#[tokio::test]
async fn docker_only_reads_small_ordinary_files_of_root() {
    let test = TestDocker::new();
    let sandbox = root(IMAGE);
    let id = &sandbox.id;
    test.backend.create(&sandbox).await.unwrap();
    let name = format!("swarm-{id}");
    for (path, change, kind) in [
        ("/etc/passwd", "rm P; ln -s /etc/shadow P", "link"),
        ("/etc/passwd", "rm P; mkdir -p P/folder", "folder"),
        ("/etc/group", "head -c 2000000 /dev/zero >> P", "large"),
        ("/etc/group", "rm P; ln -s /etc/passwd P", "link"),
    ] {
        // Through a connection from before, as something in the sandbox would.
        let helper = Helper::connect(&test.backend, id).await;
        let done = helper.shell(&change.replace('P', path)).await;
        assert_eq!(done.2, 0, "{kind}: {done:?}");
        // Whether something new starts in there now depends on runc, but nobody has to wait for it.
        drop((helper, test.backend.connect(id).await.unwrap()));
        let opened = timeout(Duration::from_secs(5), test.backend.connections(id)).await;
        drop(opened.unwrap().unwrap());

        stop_and_start(&test, id, PROXY).await;
        let opened = test.backend.connections(id).await.unwrap();
        let problem = test.backend.readiness().await.device_problem;
        assert_eq!(problem, None, "{kind}");
        drop(opened);
        let look = format!("stat -c '%F %u' {path}; id -un; eval echo ~root");
        let seen = test.inside(id, &look).await;
        assert_eq!(seen, "regular file 0\nroot\n/home/agent", "{kind}");
    }
    // Without a file, Docker gets on, and so do we. Changes by hand stay.
    let helper = Helper::connect(&test.backend, id).await;
    helper.shell("rm /etc/group; adduser -D riley").await;
    helper.shell("sed -i s,/home/agent,/srv, /etc/passwd").await;
    drop(test.backend.connect(id).await.unwrap());
    stop_and_start(&test, id, PROXY).await;
    let look = "eval echo ~root ~riley";
    assert_eq!(test.inside(id, look).await, "/srv /home/riley");
    let running = docker(&["inspect", "-f", "{{.State.Running}}", &name]).await;
    assert_eq!(running, "true");
}

/// Whoever opens one waits until something writes to it. Run it in a virtual machine with:
/// cargo test -p swarm-worker --test root -- --ignored --nocapture
#[tokio::test]
#[ignore = "needs a Docker of its own, because it could block one that others share"]
async fn a_pipe_in_place_of_the_users_only_holds_up_its_own_sandbox() {
    async fn soon<T>(what: &str, work: impl Future<Output = T>) -> T {
        let since = Instant::now();
        let done = timeout(Duration::from_secs(30), work).await;
        println!("{what}: {:?}", since.elapsed());
        done.unwrap_or_else(|_| panic!("{what} waits for good"))
    }

    let test = TestDocker::new();
    let (sandbox, other) = (root(IMAGE), root(IMAGE));
    let id = &sandbox.id;
    for one in [&sandbox, &other] {
        test.backend.create(one).await.unwrap();
    }
    for path in ["/etc/passwd", "/etc/group"] {
        let helper = Helper::connect(&test.backend, id).await;
        let replace = format!("rm {path} && mkfifo {path}");
        assert_eq!(helper.shell(&replace).await.2, 0);
        println!("a pipe at {path}");
        // Older versions of runc wait in the container now. That's only for what starts in there.
        let connected = soon("connect", test.backend.connect(id)).await;
        let device = soon("device", test.backend.connections(id)).await;
        soon("list", test.backend.list()).await.unwrap();
        soon("activity", test.backend.activity()).await.unwrap();
        soon("disk", test.backend.disk_use()).await.unwrap();
        // This one has to put its own helper in first.
        let next = Docker::new(&test.host, helpers());
        drop(soon("next worker", next.connect(id)).await.unwrap());
        soon("other sandbox", stop_and_start(&test, &other.id, PROXY)).await;
        assert_eq!(test.inside(&other.id, "id -u").await, "0");

        soon("stop", test.backend.stop(id)).await.unwrap();
        drop((helper, connected, device));
        soon("start", test.backend.start(id, PROXY)).await.unwrap();
        let look = format!("stat -c %F {path}; id -un");
        let seen = soon("inside", test.inside(id, &look)).await;
        assert_eq!(seen, "regular file\nroot");
        let helper = soon("helper", Helper::connect(&test.backend, id)).await;
        assert_eq!(helper.shell("id -u").await.0, "0\n");
    }
    // Also if someone deletes it like that.
    let helper = Helper::connect(&test.backend, id).await;
    helper.shell("rm /etc/passwd && mkfifo /etc/passwd").await;
    drop(soon("connect", test.backend.connect(id)).await);
    soon("delete", test.backend.delete(id)).await.unwrap();
}

/// The next worker puts its helper in while programs run, and root could swap folders for links then.
#[tokio::test]
async fn all_programs_stand_still_while_docker_writes_into_a_container() {
    let test = TestDocker::new();
    let (sandbox, other) = (root(IMAGE), spec(IMAGE));
    let count = "rm -f /tmp/n; (while :; do date +%s%N >> /tmp/n; done) >/dev/null 2>&1 &";
    for one in [&sandbox, &other] {
        test.backend.create(one).await.unwrap();
    }
    test.inside(&sandbox.id, count).await;
    let events = async || {
        let host = format!("label=swarm.host={}", test.host);
        let filters = [
            "--filter",
            &host,
            "--filter",
            "event=pause",
            "--filter",
            "event=unpause",
        ];
        // Docker cuts "0s" to whole seconds, which leaves out what happened just now.
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        let now = format!("--until={}.{:09}", now.as_secs(), now.subsec_nanos());
        let until = [&["events", "--since=10m", &now], &filters[..]].concat();
        let format = ["--format", "{{.Action}} {{.Actor.Attributes.name}}"];
        docker(&[&until[..], &format].concat()).await
    };
    assert_eq!(events().await, "");
    let name = format!("swarm-{}", sandbox.id);
    let expected = format!("pause {name}\nunpause {name}");
    let next = Docker::new(&test.host, helpers());
    for one in [&sandbox, &other] {
        drop(next.connect(&one.id).await.unwrap());
        // Only once for each worker, and never for others.
        drop(next.connect(&one.id).await.unwrap());
        assert_eq!(events().await, expected);
    }
    let running = "a=$(wc -l < /tmp/n); sleep 1; [ $(wc -l < /tmp/n) -gt $a ] && echo goes on";
    assert_eq!(test.inside(&sandbox.id, running).await, "goes on");

    // A worker that ended in between left it like this.
    docker(&["pause", &name]).await;
    let last = Docker::new(&test.host, helpers());
    drop(last.connect(&sandbox.id).await.unwrap());
    assert_eq!(test.inside(&sandbox.id, running).await, "goes on");
}

/// An image can name a user, and then Docker looks that up for each program. Older ones do it without
/// a limit, so the sandbox gets no root there, and says why.
#[tokio::test]
async fn an_image_with_a_user_only_gives_root_with_a_newer_docker() {
    let test = TestDocker::new();
    let image = format!("swarm-test-user:{}", test.host.to_lowercase());
    let make = format!("printf 'FROM {IMAGE}\\nUSER nobody\\n' | docker build -q -t {image} -");
    let made = Command::new("sh").args(["-c", &make]).status().await;
    assert!(made.unwrap().success());
    // The same version decides whether root is on by itself.
    let is_new = test.backend.readiness().await.root_warning.is_none();
    let (sandbox, ordinary) = (root(&image), spec(&image));
    for one in [&sandbox, &ordinary] {
        test.backend.create(one).await.unwrap();
    }
    for found in test.backend.list().await.unwrap() {
        let is_root = is_new && found.id == sandbox.id;
        let user = if is_root { "0" } else { "1000" };
        assert_eq!(test.inside(&found.id, "id -u").await, user);
        assert_eq!(found.root, is_root);
        // Nobody asked for root in the other one, so there is nothing to explain.
        let explains = found
            .no_root
            .is_some_and(|why| why.contains("names a user"));
        assert_eq!(explains, !is_new && found.id == sandbox.id);
    }
    // So choosing it for any Docker doesn't count for this one.
    let label = "{{index .Config.Labels \"swarm.root.anyway\"}}";
    let container = format!("swarm-{}", sandbox.id);
    if is_new {
        assert_eq!(docker(&["inspect", "-f", label, &container]).await, "0");
    }
    for one in [&sandbox, &ordinary] {
        test.backend.delete(&one.id).await.unwrap();
    }
    docker(&["image", "rm", &image]).await;
}

/// They lie outside of what Docker counts, and only root can write to them. While it runs, the
/// worker needs Docker's own folder for that, which these tests can't see.
#[tokio::test]
async fn the_hosts_files_in_a_container_count_too() {
    let test = TestDocker::new();
    let sandbox = root(IMAGE);
    let id = &sandbox.id;
    test.backend.create(&sandbox).await.unwrap();
    let used = async || test.backend.disk_use().await.unwrap()[id];
    assert!(used().await < 20_000_000);
    let fill = "for f in hosts hostname resolv.conf; do
        head -c 20000000 /dev/zero >> /etc/$f || echo refused; done";
    assert_eq!(test.inside(id, fill).await, "");
    // Also right after it was filled and stopped, and for the next worker.
    test.inside(id, "head -c 20000000 /dev/zero >> /etc/hosts")
        .await;
    test.backend.stop(id).await.unwrap();
    for _ in 0..2 {
        assert!((80_000_000..100_000_000).contains(&used().await));
    }
    let next = Docker::new(&test.host, helpers());
    assert!(next.disk_use().await.unwrap()[id] > 80_000_000);
}

/// Without a right for that, our helper would wait for them forever.
#[tokio::test]
async fn stopping_a_command_ends_programs_of_other_users_too() {
    let test = TestDocker::new();
    let sandbox = root(IMAGE);
    let id = &sandbox.id;
    test.backend.create(&sandbox).await.unwrap();
    let helper = Helper::connect(&test.backend, id).await;
    let script = "su -s /bin/sh nobody -c 'trap : TERM; sleep 1001 & \
        echo ready; while :; do sleep 1; done'";
    let mut command = helper.start(script).await;
    let ready = Some(Body::Stdout("ready\n".into()));
    assert_eq!(reply(&mut command).await, ready);
    assert_ne!(test.inside(id, "pgrep -u nobody").await, "");
    drop(command);
    for _ in 0..100 {
        if test.inside(id, "pgrep -u nobody").await.is_empty() {
            return;
        }
        sleep(Duration::from_millis(100)).await;
    }
    panic!("{}", test.inside(id, "ps").await);
}

/// Otherwise a service couldn't read its settings any more after someone changed them.
#[tokio::test]
async fn a_file_that_is_replaced_keeps_its_owner() {
    let test = TestDocker::new();
    let sandbox = root(IMAGE);
    let id = &sandbox.id;
    test.backend.create(&sandbox).await.unwrap();
    let helper = Helper::connect(&test.backend, id).await;
    let make = "for f in one two; do echo old > $f; chown nobody:mail $f; chmod 2640 $f; done";
    assert_eq!(helper.shell(make).await.2, 0);

    let new = FilePart {
        contents: b"new".into(),
        last: true,
    };
    let path = "/workspace/one".into();
    let mut stream = helper.ask(Request::WriteFile(WriteFile { path })).await;
    streams::write(&mut stream, &new).await.unwrap();
    assert!(matches!(reply(&mut stream).await, Some(Body::Done(_))));

    let upload = |replace| Upload {
        path: b"/workspace/two".into(),
        replace,
        ..Default::default()
    };
    // Says which version is there, and then replaces that.
    let mut replace = None;
    for _ in 0..2 {
        let mut stream = helper.ask(Request::Upload(upload(replace.take()))).await;
        streams::write(&mut stream, &new).await.unwrap();
        match reply(&mut stream).await {
            Some(Body::Exists(found)) => replace = Some(found.version),
            Some(Body::Found(_)) => {}
            other => panic!("{other:?}"),
        }
    }
    let look = "cat one two; echo; stat -c '%U %G %a' one two";
    let expected = "newnew\nnobody mail 2640\nnobody mail 2640\n";
    assert_eq!(helper.shell(look).await.0, expected);
}
