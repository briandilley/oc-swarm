//! Images that an administrator's script sets up for new sandboxes, with a real Docker.

mod support;

use std::{net::IpAddr, process::Stdio, sync::Arc, time::Duration};

use support::{
    Helper, IMAGE, NORMAL, PROXY, TestDocker, helpers, no_agents,
    odd_docker::{OddDocker, Then},
    spec,
};
use swarm_protocol::v1::{
    HostSetups, Machine, Network as Policy, Sandbox, SandboxReport, Sandboxes, Setup, SetupState,
    WantedSetups, sandbox::Wanted, sandbox_report::Status, setup_state::State,
};
use swarm_worker::{
    backend::{Backend, Failure, MadeFrom, Order, Outcome, Prepared, Spec, Stage},
    docker::{Docker, SetupLimits},
    keeper::Keeper,
    network::Network,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    process::Command,
    sync::watch,
    task::JoinSet,
    time::{sleep, timeout},
};
use uuid::Uuid;

const PATIENCE: Duration = Duration::from_secs(90);
/// All that root in a sandbox has, see `root.rs`.
const RIGHTS: &str = "00000000800000fb";

fn order(script: &str) -> Order {
    Order {
        name: Uuid::new_v4().simple().to_string(),
        image: IMAGE.into(),
        script: script.into(),
        network: PROXY,
        asked: 0,
        newest: false,
        known: None,
        cpu_millis: 1000,
        memory_mb: 256,
    }
}

async fn set_up(backend: &Docker, order: &Order) -> Result<Outcome, Failure> {
    let network = Arc::new(Network::new(100));
    let done = backend.set_up(order, &network, &|_| {});
    timeout(PATIENCE, done).await.unwrap()
}

async fn made(backend: &Docker, order: &Order) -> Prepared {
    match set_up(backend, order).await {
        Ok(Outcome::Ready(made)) => made,
        other => panic!("{other:?}"),
    }
}

async fn failed(backend: &Docker, order: &Order) -> (String, String) {
    match set_up(backend, order).await {
        Ok(Outcome::Failed { problem, output }) => (problem, output),
        other => panic!("{other:?}"),
    }
}

async fn docker(arguments: &[&str]) -> String {
    let mut docker = Command::new("docker");
    let done = docker.args(arguments).output();
    let done = done.await.unwrap();
    let errors = String::from_utf8_lossy(&done.stderr);
    assert!(done.status.success(), "docker {arguments:?}: {errors}");
    String::from_utf8(done.stdout).unwrap().trim().to_owned()
}

/// Runs something in an image, without any network.
async fn in_image(image: &str, script: &str) -> String {
    let run = [
        "run",
        "--rm",
        "--network=none",
        "--no-healthcheck",
        "--user=0",
        "--entrypoint=sh",
    ];
    docker(&[&run[..], &[image, "-c", script]].concat()).await
}

/// The containers of a host that scripts run in.
async fn scripts(host: &str) -> Vec<String> {
    let host = format!("label=swarm.host={host}");
    let filters = ["--filter", &host, "--filter", "label=swarm.setting-up"];
    let all = docker(&[&["ps", "-aq"][..], &filters].concat()).await;
    all.lines().map(String::from).collect()
}

async fn wait_until_none_is_left(host: &str) {
    for _ in 0..200 {
        if scripts(host).await.is_empty() {
            return;
        }
        sleep(Duration::from_millis(100)).await;
    }
    panic!("a container of a script is left");
}

/// An image that says all that ours could change by mistake.
async fn image_with_settings(host: &str) -> String {
    let name = format!("swarm-own-{host}");
    let file = format!(
        "FROM {IMAGE}\nRUN adduser -D worker && rm -r /srv && ln -s /etc /srv\nUSER worker\n\
         ENV OWN=yes\nWORKDIR /srv\nHEALTHCHECK --interval=1s CMD touch /tmp/checked\n\
         ENTRYPOINT [\"/bin/echo\"]\nCMD [\"hello\"]\nLABEL swarm.host={host}\n"
    );
    let mut build = Command::new("docker")
        .args(["build", "-q", "-t", &name, "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let mut input = build.stdin.take().unwrap();
    input.write_all(file.as_bytes()).await.unwrap();
    drop(input);
    assert!(build.wait().await.unwrap().success());
    name
}

#[tokio::test]
async fn a_script_has_the_rights_of_root_in_a_sandbox_and_leaves_only_its_files() {
    let test = TestDocker::new();
    let image = image_with_settings(&test.host).await;
    let everything = "find / -xdev ! -path '/proc*' ! -path '/sys*' ! -path '/dev*' \
        ! -path /.dockerenv | sort; find /etc -type f ! -name hosts ! -name hostname \
        ! -name resolv.conf -exec sha256sum {} + | sort";
    let before = in_image(&image, everything).await;

    // One that does nothing, but with the proxy and everything else that ours needs.
    let nothing = Order {
        image: image.clone(),
        ..order("true\n")
    };
    let result = made(&test.backend, &nothing).await;
    let after = in_image(&result.id, everything).await;
    assert_eq!(after, before.replacen("/bin\n", "/.swarm\n/bin\n", 1));
    assert_eq!(in_image(&result.id, "ls -A /.swarm").await, "");
    let settings = "{{.Config.User}} {{json .Config.Env}} {{.Config.WorkingDir}} \
        {{json .Config.Entrypoint}} {{json .Config.Cmd}} {{json .Config.Volumes}} \
        {{json .Config.Healthcheck}}";
    let settings = async |image: &str| docker(&["image", "inspect", "-f", settings, image]).await;
    assert_eq!(settings(&result.id).await, settings(&image).await);
    assert!(settings(&image).await.starts_with("worker "));
    let all = docker(&["image", "inspect", &result.id]).await;
    let history = docker(&["history", "--no-trunc", &result.id]).await;
    for ours in ["PROXY", "proxy", "127.0.0.1", "GIT_CONFIG", "SWARM_"] {
        assert!(!all.contains(ours) && !history.contains(ours), "{ours}");
    }

    let look = "#!/bin/busybox sh\n{ id -u; pwd; echo $HOME; grep -E '^(CapEff|CapBnd|NoNewPrivs)' \
        /proc/self/status; ls /dev | grep -c tun; env | grep -c GIT_CONFIG; echo $PATH; \
        git --version || true; } > /made 2>/dev/null\nsleep 3\n\
        [ ! -e /tmp/checked ]\n";
    let look = Order {
        image,
        ..order(look)
    };
    let network = Arc::new(Network::new(100));
    let stages = std::sync::Mutex::new(Vec::new());
    let tell = |stage| stages.lock().unwrap().push(stage);
    // The one before goes in the background, and could be seen instead.
    wait_until_none_is_left(&test.host).await;
    let work = test.backend.set_up(&look, &network, &tell);
    let watch = async {
        let one = &until_one_runs(&test.host).await;
        let settings = "{{.HostConfig.Privileged}} {{if .HostConfig.Devices}}some{{else}}none{{end}} \
            {{if .HostConfig.Binds}}some{{else}}none{{end}} {{.HostConfig.SecurityOpt}} {{.HostConfig.CapDrop}} \
            {{len .HostConfig.CapAdd}} {{.HostConfig.PidMode}} {{.HostConfig.IpcMode}} \
            {{.HostConfig.NetworkMode}} {{range .Mounts}}{{.Type}} {{.Destination}}{{end}} \
            {{.HostConfig.NanoCpus}} {{.HostConfig.Memory}} {{.HostConfig.MemorySwap}} \
            {{.Config.WorkingDir}} {{.Config.Healthcheck.Test}}";
        let hidden = docker(&["inspect", "-f", "{{.HostConfig.MaskedPaths}}", one]).await;
        for path in [
            "/proc/kcore",
            "/proc/dynamic_debug",
            "/sys/devices/virtual/powercap",
        ] {
            assert!(hidden.contains(path), "{hidden}");
        }
        docker(&["inspect", "-f", settings, one]).await
    };
    let (done, settings) = tokio::join!(work, timeout(PATIENCE, watch));
    let memory = 256 << 20;
    let expected = format!(
        "false none none [no-new-privileges] [ALL] 8  private none volume /.swarm 1000000000 {memory} {memory} / [NONE]"
    );
    assert_eq!(settings.unwrap(), expected);
    assert_eq!(*stages.lock().unwrap(), [Stage::Running, Stage::Saving]);
    let Ok(Outcome::Ready(result)) = done else {
        panic!("{done:?}");
    };
    let path = "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";
    assert_eq!(
        in_image(&result.id, "cat /made").await,
        format!("0\n/\n/root\nCapEff:\t{RIGHTS}\nCapBnd:\t{RIGHTS}\nNoNewPrivs:\t1\n0\n0\n{path}")
    );
    assert_eq!(result.missing, ["git"]);
    assert!(result.seconds >= 3 && result.size_bytes > 0);

    // Another worker knows it all.
    let known = Docker::new(&test.host, helpers()).results().await.unwrap();
    let known = known.into_iter().find(|one| one.name == look.name).unwrap();
    assert_eq!((&known.id, &known.missing), (&result.id, &result.missing));
    assert!(!known.in_use);
    wait_until_none_is_left(&test.host).await;
}

#[tokio::test]
async fn a_script_that_does_not_work_leaves_nothing_but_the_end_of_what_it_said() {
    let test = TestDocker::new();
    let long = "yes 0123456789 | head -n 5000; echo 'no such package' >&2; exit 3\n";
    let (problem, output) = failed(&test.backend, &order(long)).await;
    assert_eq!(problem, "The script ended with exit code 3.");
    assert!(
        output.ends_with("0123456789\nno such package\n"),
        "{output}"
    );
    assert_eq!(output.len(), 16 * 1024);

    let (problem, _) = failed(&test.backend, &order("kill -9 $$\n")).await;
    assert!(problem.contains("256 MB of memory"), "{problem}");
    let (problem, _) = failed(&test.backend, &order("#!/no/such/shell\ntrue\n")).await;
    assert!(
        problem.starts_with("The script ended with exit code 12"),
        "{problem}"
    );

    // As when Docker ends all containers to start again. The script did nothing wrong.
    let slow = order("sleep 60\n");
    let network = Arc::new(Network::new(100));
    let runs = tokio::sync::Notify::new();
    let tell = |stage| {
        if stage == Stage::Running {
            runs.notify_one();
        }
    };
    let end = async {
        runs.notified().await;
        docker(&["kill", &until_one_runs(&test.host).await]).await;
    };
    let work = timeout(PATIENCE, test.backend.set_up(&slow, &network, &tell));
    let (done, ()) = tokio::join!(work, end);
    match done.unwrap() {
        Err(Failure::Explained(problem)) => {
            assert!(problem.contains("didn't do that"), "{problem}");
        }
        other => panic!("{other:?}"),
    }

    // Files in volumes would get around the limits.
    let file = format!(
        "FROM {IMAGE}\nVOLUME /data\nLABEL swarm.host={}\n",
        test.host
    );
    let name = format!("swarm-volume-{}", test.host);
    let build = format!("printf '{file}' | docker build -q -t {name} -");
    let build = Command::new("sh").args(["-c", &build]).output().await;
    assert!(build.unwrap().status.success());
    let volume = Order {
        image: name,
        ..order("true\n")
    };
    match set_up(&test.backend, &volume).await {
        Err(Failure::Explained(problem)) => assert!(problem.contains("volumes"), "{problem}"),
        other => panic!("{other:?}"),
    }
    assert_eq!(test.backend.results().await.unwrap(), []);
    wait_until_none_is_left(&test.host).await;
}

#[tokio::test]
async fn a_script_has_limits() {
    let test = TestDocker::new();
    let within = |limits| Docker::new(&test.host, helpers()).setting_up_within(limits);
    let short = SetupLimits {
        time: Duration::from_secs(4),
        ..Default::default()
    };
    // Also one that ignores being asked to stop, or that closed its output.
    let never =
        order("trap '' TERM; echo begins; exec >/dev/null 2>&1; while true; do sleep 1; done\n");
    let (problem, output) = failed(&within(short), &never).await;
    assert!(problem.contains("took longer than 1 minutes"), "{problem}");
    assert_eq!(output, "begins\n");

    let small = SetupLimits {
        time: Duration::from_secs(8),
        disk_bytes: 20 << 20,
        ..Default::default()
    };
    let fills = order("dd if=/dev/zero of=/large bs=1M count=40; sleep 60\n");
    let (problem, _) = failed(&within(small), &fills).await;
    assert!(problem.contains("GB of disk space"), "{problem}");

    let full = SetupLimits {
        free_bytes: u64::MAX,
        ..Default::default()
    };
    let (problem, _) = failed(&within(full), &order("sleep 60\n")).await;
    assert!(problem.contains("free disk space"), "{problem}");
    assert_eq!(test.backend.results().await.unwrap(), []);
    wait_until_none_is_left(&test.host).await;
}

/// Answers everyone with the same page.
async fn page(listener: TcpListener) {
    while let Ok((mut stream, _)) = listener.accept().await {
        let mut head = [0; 1024];
        let _ = stream.read(&mut head).await;
        let page = "HTTP/1.1 200 OK\r\nContent-Length: 7\r\nConnection: close\r\n\r\nreached";
        let _ = stream.write_all(page.as_bytes()).await;
    }
}

#[tokio::test]
async fn with_the_proxy_a_script_reaches_the_internet_and_never_the_home_network() {
    let test = TestDocker::new();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let mut work = JoinSet::new();
    work.spawn(page(listener));
    let known = |name: &str| match name {
        "public.test" => Some(Some(IpAddr::from([127, 0, 0, 1]))),
        "home.test" => Some(Some(IpAddr::from([127, 0, 0, 2]))),
        _ => Some(None),
    };
    let public = |address| address == IpAddr::from([127, 0, 0, 1]);
    let network = Arc::new(Network::with_names(100, public, known));
    let script = format!(
        "wget -qO /proxy http://public.test:{port}/ || exit 1
         wget -qO /at-home http://home.test:{port}/ && exit 2
         unset http_proxy HTTP_PROXY https_proxy HTTPS_PROXY
         wget -qO /direct http://public.test:{port}/ || exit 3
         wget -T 5 -qO /at-home http://home.test:{port}/ && exit 4
         ip route | grep -q eth && exit 5
         rm -f /at-home
         helpers() {{
             for p in /proc/[0-9]*; do
                 tr '\\0' ' ' < $p/cmdline 2>/dev/null | grep -q '^/.swarm/helper network' && echo ${{p#/proc/}}
             done
             true
         }}
         # Docker doesn't start another one in there next to a script.
         kill -9 $(helpers) || exit 6
         sleep 4
         [ -z \"$(helpers)\" ] || exit 7\n"
    );
    let order = order(&script);
    // The server's lists don't name it.
    let list = async {
        loop {
            network.set_policies(&Sandboxes::default());
            sleep(Duration::from_millis(100)).await;
        }
    };
    let done = tokio::select! {
        done = timeout(PATIENCE, test.backend.set_up(&order, &network, &|_| {})) => done.unwrap(),
        () = list => unreachable!(),
    };
    let Ok(Outcome::Ready(made)) = done else {
        panic!("{done:?}");
    };
    assert_eq!(
        in_image(&made.id, "cat /proxy /direct").await,
        "reachedreached"
    );
}

/// Docker may still start what makes the network device, and nothing may start next to a script.
#[tokio::test]
async fn no_script_starts_before_docker_is_done_with_the_network_device() {
    let (test, odd) = (TestDocker::new(), OddDocker::new());
    let worker = Docker::new(&test.host, helpers()).at(odd.api());
    let mut is_made = false;
    odd.follow(move |request| {
        is_made |= request.contains("/containers/create") && request.contains("=swarm-device-");
        match is_made && request.contains("/containers/") && request.contains("/start") {
            true => Then::NeverAnswer,
            false => Then::PassOn,
        }
    });
    let order = order("echo one > /made\n");
    match set_up(&worker, &order).await {
        Err(Failure::Explained(problem)) => assert_eq!(problem, "Docker isn't answering."),
        other => panic!("{other:?}"),
    }
    wait_until_none_is_left(&test.host).await;
    assert!(!all_of(&test.host).await.contains("swarm-device-"));
    assert_eq!(test.backend.results().await.unwrap(), []);

    // A clear answer is enough, even if there is no device then.
    odd.follow(|_| Then::PassOn);
    let without = Docker::new(&test.host, helpers()).making_devices_with("/dev/not-there");
    made(&without, &order).await;
}

/// The names of all containers of a host.
async fn all_of(host: &str) -> String {
    let host = format!("label=swarm.host={host}");
    docker(&["ps", "-a", "--filter", &host, "--format", "{{.Names}}"]).await
}

/// Docker can finish something after the worker has given up on it, or has ended.
#[tokio::test]
async fn what_docker_finished_too_late_goes_and_nothing_else() {
    let test = TestDocker::new();
    let host = format!("swarm.host={}", test.host);
    let ours = format!("swarm-setup-{}", test.host);
    let unfinished = |which: &str| format!("{ours}:unfinished-{which}");
    let kept = format!("swarm-kept-{}", test.host);
    let names = [
        unfinished("one"),
        unfinished("two"),
        format!("swarm-setup-other-{}:unfinished-one", test.host),
    ];
    for name in &names {
        let build = format!(
            "printf 'FROM {IMAGE}\nLABEL {host} swarm.setup={name}' | docker build -q -t {name} -"
        );
        let build = Command::new("sh").args(["-c", &build]).output().await;
        let build = build.unwrap();
        assert!(build.status.success(), "{build:?}");
    }
    docker(&["tag", &names[1], &kept]).await;

    let make = async |name: &str, label: &str| {
        let create = ["create", "--network=none", "--name", name, "--label", &host];
        docker(&[&create[..], &["--label", label, IMAGE, "true"]].concat()).await
    };
    let sandbox = format!("swarm-{}", test.host);
    let id = make(&sandbox, &format!("swarm.sandbox={}", test.host)).await;
    let of_sandbox = format!("swarm-device-{id}");
    make(&of_sandbox, "swarm.device=network").await;
    let of_none = format!("swarm-device-{}", Uuid::new_v4().simple());
    make(&of_none, "swarm.device=network").await;

    // A worker cleans up when it looks for its results first.
    assert_eq!(test.backend.results().await.unwrap(), []);
    let images = async || {
        let format = ["--format", "{{.Repository}}:{{.Tag}}"];
        let filter = format!("label={host}");
        let all = docker(&[&["images", "--filter", &filter][..], &format].concat()).await;
        let mut all: Vec<_> = all.lines().map(String::from).collect();
        all.sort();
        all
    };
    let mut expected = [format!("{kept}:latest"), names[2].clone()];
    expected.sort();
    for _ in 0..200 {
        if images().await == expected && !all_of(&test.host).await.contains(&of_none) {
            break;
        }
        sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(images().await, expected);
    let containers = all_of(&test.host).await;
    let mut containers: Vec<_> = containers.lines().collect();
    containers.sort_unstable();
    let mut expected = [&sandbox[..], &of_sandbox];
    expected.sort_unstable();
    assert_eq!(containers, expected);
}

/// An image that somebody made from a sandbox, which has a file that says `kept`. Also returns the
/// sandbox and Docker's ID for it. The image has all labels of ours, also some of other containers.
async fn image_of_a_sandbox(test: &TestDocker) -> (String, String, String) {
    let sandbox = spec(IMAGE);
    test.backend.create(&sandbox).await.unwrap();
    let helper = Helper::connect(&test.backend, &sandbox.id).await;
    helper.shell("echo kept > /workspace/note").await;
    let image = format!("swarm-team-tools-{}", test.host);
    let more = "LABEL swarm.names-user=1 swarm.earlier-setup=1 swarm.root=1 swarm.check=network \
         swarm.device=network swarm.setting-up=one swarm.setup=two swarm.later=1 theirs=stays";
    let container = format!("swarm-{}", sandbox.id);
    docker(&["commit", "-c", more, &container, &image]).await;
    let own = docker(&["inspect", "-f", "{{.Id}}", &container]).await;
    (image, sandbox.id, own)
}

/// Which labels of a sandbox's container say something.
async fn labels(sandbox: &str) -> String {
    let format = "{{range $name, $value := .Config.Labels}}{{if $value}}{{$name}} {{end}}{{end}}";
    docker(&["inspect", "-f", format, &format!("swarm-{sandbox}")]).await
}

/// Its containers would otherwise seem to be that sandbox, and a start would delete the real one.
#[tokio::test]
async fn an_image_made_from_a_sandbox_does_nothing_to_that_sandbox() {
    let test = TestDocker::new();
    let (image, sandbox, own) = image_of_a_sandbox(&test).await;
    let is_untouched = async || {
        let found = test.backend.list().await.unwrap();
        let found: Vec<_> = found.iter().filter(|one| one.id == sandbox).collect();
        assert_eq!(found.len(), 1);
        assert!(!found[0].root && !found[0].earlier_setup, "{found:?}");
        test.backend.start(&sandbox, PROXY).await.unwrap();
        let helper = Helper::connect(&test.backend, &sandbox).await;
        let note = helper.shell("cat /workspace/note; ls /made").await.0;
        assert_eq!(note, "kept\n");
        let now = format!("swarm-{sandbox}");
        assert_eq!(docker(&["inspect", "-f", "{{.Id}}", &now]).await, own);
    };

    let order = Order {
        image: image.clone(),
        ..order("echo one > /made; while [ ! -e /go-on ]; do sleep 0.2; done; rm /go-on\n")
    };
    let during = async {
        let script = until_one_runs(&test.host).await;
        let runs = async || {
            let look = ["exec", "-u", "0", &script, "test", "-e", "/made"];
            let look = Command::new("docker").args(look).output().await;
            look.unwrap().status.success()
        };
        while !runs().await {
            sleep(Duration::from_millis(200)).await;
        }
        // It is the newer one.
        is_untouched().await;
        assert_eq!(test.backend.list().await.unwrap().len(), 1);
        assert_eq!(scripts(&test.host).await, std::slice::from_ref(&script));
        docker(&["exec", "-u", "0", &script, "touch", "/go-on"]).await;
    };
    let (result, ()) = tokio::join!(made(&test.backend, &order), during);
    wait_until_none_is_left(&test.host).await;
    is_untouched().await;

    // One from the result, and one from the image itself.
    for (image, made_from, expected) in [
        (&result.id, MadeFrom::Setup, "one\nkept\n"),
        (&image, MadeFrom::Image, "kept\n"),
    ] {
        let new = Spec {
            made_from,
            ..spec(image)
        };
        test.backend.create(&new).await.unwrap();
        let helper = Helper::connect(&test.backend, &new.id).await;
        let files = helper.shell("cat /made /workspace/note 2>/dev/null").await;
        assert_eq!(files.0, expected);
        // Only what each sandbox says of itself, and what isn't ours.
        let own = labels(&sandbox).await;
        assert_eq!(labels(&new.id).await, format!("{own} theirs"));
        is_untouched().await;
    }
    assert_eq!(test.backend.list().await.unwrap().len(), 3);
}

/// Nobody can clear the labels of these. They stay, whatever happens to the sandbox.
#[tokio::test]
async fn a_container_that_somebody_starts_from_such_an_image_is_theirs() {
    let test = TestDocker::new();
    let (image, sandbox, own) = image_of_a_sandbox(&test).await;
    // One even has the name that a move uses.
    let theirs = [
        format!("theirs-{}", test.host),
        format!("swarm-{sandbox}-new"),
    ];
    for name in &theirs {
        start_by_hand(name, &image).await;
    }
    let name = format!("swarm-{sandbox}");
    let is_untouched = async || {
        assert_eq!(test.backend.list().await.unwrap().len(), 1);
        test.backend.start(&sandbox, PROXY).await.unwrap();
        assert_eq!(docker(&["inspect", "-f", "{{.Id}}", &name]).await, own);
        let helper = Helper::connect(&test.backend, &sandbox).await;
        assert_eq!(helper.shell("cat /workspace/note").await.0, "kept\n");
    };
    is_untouched().await;

    // Someone can also have given a real one another name.
    let other = format!("renamed-{}", test.host);
    docker(&["rename", &name, &other]).await;
    is_untouched().await;

    // Nothing says any more where the label is from.
    let id = docker(&["image", "inspect", "-f", "{{.Id}}", &image]).await;
    docker(&["kill", &theirs[0], &theirs[1]]).await;
    docker(&["rmi", "-f", &id]).await;
    let images = docker(&["images", "-aq", "--no-trunc"]).await;
    assert!(!images.contains(&id), "{images}");
    is_untouched().await;

    test.backend.delete(&sandbox).await.unwrap();
    docker(&["inspect", &theirs[0], &theirs[1]]).await;
}

async fn start_by_hand(name: &str, image: &str) {
    let run = ["run", "-d", "--network=none", "--entrypoint=sleep"];
    docker(&[&run[..], &["--name", name, image, "300"]].concat()).await;
}

/// Such as to look for a mistake in the script.
#[tokio::test]
async fn a_container_that_somebody_starts_from_one_of_a_script_is_theirs() {
    let test = TestDocker::new();
    let theirs = format!("theirs-{}", test.host);
    let image = format!("swarm-looked-at-{}", test.host);
    let order = order("sleep 5\n");
    let look = async {
        let script = until_one_runs(&test.host).await;
        // Docker would stop it for a moment, in which the worker can't start anything there.
        docker(&["commit", "--pause=false", &script, &image]).await;
        start_by_hand(&theirs, &image).await;
    };
    tokio::join!(made(&test.backend, &order), look);

    // That of the script goes, so the worker has cleaned up. So does what a worker that crashed left.
    let own = docker(&["inspect", "-f", "{{.Id}}", &theirs]).await;
    let is_left = async || {
        for _ in 0..200 {
            if matches!(&scripts(&test.host).await[..], [one] if own.starts_with(one)) {
                return;
            }
            sleep(Duration::from_millis(100)).await;
        }
        panic!("{:?}", scripts(&test.host).await);
    };
    is_left().await;
    let host = format!("swarm.host={}", test.host);
    let left = ["run", "-d", "--network=none", "--label", &host, "--label"];
    let label = "swarm.setting-up=swarm.setting-up of another worker";
    docker(&[&left[..], &[label, "--entrypoint=sleep", &image, "300"]].concat()).await;
    let later = Docker::new(&test.host, helpers());
    later.results().await.unwrap();
    is_left().await;
    let runs = docker(&["inspect", "-f", "{{.State.Running}}", &theirs]).await;
    assert_eq!(runs, "true");
}

/// They have all its labels, and people do that to add what they need.
#[tokio::test]
async fn images_that_somebody_made_from_a_result_are_theirs() {
    let test = TestDocker::new();
    let result = made(&test.backend, &order("echo one > /made\n")).await;
    let theirs = format!("swarm-theirs-{}", test.host);
    let renamed = format!("swarm-renamed-{}", test.host);
    let first_name = "{{index .RepoTags 0}}";
    let ours = docker(&["image", "inspect", "-f", first_name, &result.id]).await;
    let build =
        format!("printf 'FROM {ours}\\nRUN echo two > /made' | docker build -q -t {theirs} -");
    let build = Command::new("sh").args(["-c", &build]).output().await;
    let build = build.unwrap();
    assert!(build.status.success(), "{build:?}");
    docker(&["tag", &result.id, &renamed]).await;

    let found = test.backend.results().await.unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].id, result.id);
    test.backend.remove_result(&found[0]).await.unwrap();
    assert_eq!(test.backend.results().await.unwrap(), []);
    assert_eq!(in_image(&theirs, "cat /made").await, "two");
    assert_eq!(in_image(&renamed, "cat /made").await, "one");
}

#[tokio::test]
async fn an_image_without_a_script_is_only_looked_at() {
    let test = TestDocker::new();
    let plain = made(&test.backend, &order("")).await;
    let id = docker(&["image", "inspect", "-f", "{{.Id}}", IMAGE]).await;
    assert_eq!((&plain.id, plain.added_bytes), (&id, 0));
    assert_eq!(plain.missing, ["git"]);
    let again = Order {
        known: Some(id),
        ..order("")
    };
    assert_eq!(set_up(&test.backend, &again).await.unwrap(), Outcome::Same);
    assert_eq!(test.backend.results().await.unwrap(), []);
}

#[tokio::test]
async fn a_sandbox_starts_whatever_a_script_did_to_the_files_that_docker_reads() {
    let test = TestDocker::new();
    let script =
        "rm /etc/passwd /etc/group; mkfifo /etc/passwd; mkdir /etc/group; echo 1 > /made\n";
    let result = made(&test.backend, &order(script)).await;
    for root in [false, true] {
        let sandbox = Spec {
            root,
            // Also with a Docker that has known holes.
            root_anyway: root,
            made_from: MadeFrom::Setup,
            ..spec(&result.id)
        };
        let created = timeout(PATIENCE, test.backend.create(&sandbox))
            .await
            .unwrap();
        created.unwrap();
        let helper = Helper::connect(&test.backend, &sandbox.id).await;
        assert_eq!(
            helper.shell("cat /made; id -u").await.0,
            format!("1\n{}\n", if root { 0 } else { 1000 })
        );
    }
    let found = test.backend.results().await.unwrap();
    assert!(found[0].in_use);
    // Docker keeps it.
    test.backend.remove_result(&found[0]).await.unwrap();
    assert_eq!(test.backend.results().await.unwrap(), found);
}

/// What the server would send.
#[derive(Clone)]
struct Wants {
    setups: Vec<Setup>,
    machines: Vec<Machine>,
    sandboxes: Vec<Sandbox>,
}

fn setup(script: &str) -> Setup {
    use sha2::{Digest, Sha256};
    Setup {
        sha256: Sha256::digest(script).to_vec(),
        backend: "docker".into(),
        image: IMAGE.into(),
        script: script.into(),
        network: NORMAL.into(),
        ..Default::default()
    }
}

impl Wants {
    fn new(setups: &[&Setup]) -> Self {
        Self {
            setups: setups.iter().copied().cloned().collect(),
            machines: vec![Machine {
                id: "linux".into(),
                network: Some(Policy {
                    kind: PROXY.into(),
                    ..Default::default()
                }),
                ..Default::default()
            }],
            sandboxes: Vec::new(),
        }
    }

    fn earlier(mut self, setup: &Setup) -> Self {
        self.machines[0].earlier_setup = Some(setup.sha256.clone());
        self.setups.push(Setup {
            only_keep: true,
            ..setup.clone()
        });
        self
    }

    /// Adds a sandbox that waits for this, and returns its ID.
    fn sandbox(&mut self, setup: &Setup) -> String {
        let spec = spec(IMAGE);
        self.sandboxes.push(Sandbox {
            id: spec.id.clone(),
            owner_id: spec.owner,
            machine_id: spec.machine,
            wanted: Wanted::Running.into(),
            backend: "docker".into(),
            image: IMAGE.into(),
            cpu_millis: 500,
            memory_mb: 128,
            setup: Some(setup.sha256.clone()),
            ..Default::default()
        });
        spec.id
    }

    fn list(&self) -> Sandboxes {
        Sandboxes {
            sandboxes: self.sandboxes.clone(),
            machines: self.machines.clone(),
            setups: Some(WantedSetups {
                setups: self.setups.clone(),
            }),
            ..Default::default()
        }
    }
}

struct Host {
    test: TestDocker,
    keeper: Keeper,
    lock: watch::Sender<bool>,
}

impl Host {
    fn new() -> Self {
        let test = TestDocker::new();
        let (lock, locked) = watch::channel(false);
        let keeper = keeper(&test.host, locked);
        Self { test, keeper, lock }
    }

    /// As after the worker has ended and another one started.
    fn restart(&mut self) {
        self.keeper = keeper(&self.test.host, self.lock.subscribe());
    }

    async fn setups(&self, what: &str, is: impl Fn(&HostSetups) -> bool) -> HostSetups {
        let mut changes = self.keeper.setups().changes();
        let wait = async {
            loop {
                let report = self.keeper.setups().report();
                if is(&report) {
                    return report;
                }
                changes.changed().await.unwrap();
            }
        };
        let waited = timeout(PATIENCE, wait).await;
        waited.unwrap_or_else(|_| panic!("never {what}: {:?}", self.keeper.setups().report()))
    }

    /// Waits until the host says this about one setup.
    async fn is(&self, setup: &Setup, state: State) -> SetupState {
        let of = |report: &HostSetups| {
            let mut all = report.states.iter();
            all.find(|one| one.sha256 == setup.sha256 && one.asked == setup.asked)
                .filter(|one| one.state() == state)
                .cloned()
        };
        let what = format!("{state:?}");
        of(&self.setups(&what, |report| of(report).is_some()).await).unwrap()
    }

    async fn sandbox(&self, id: &str, is: impl Fn(&SandboxReport) -> bool) -> SandboxReport {
        let mut reports = self.keeper.reports();
        let of = |all: &swarm_protocol::v1::SandboxReports| {
            let mut all = all.reports.iter();
            all.find(|one| one.id == id && is(one)).cloned()
        };
        let waited = timeout(PATIENCE, reports.wait_for(|all| of(all).is_some())).await;
        match waited {
            Ok(reports) => of(&reports.unwrap()).unwrap(),
            Err(_) => panic!("{:?}", self.keeper.reports().borrow().reports),
        }
    }

    async fn runs(&self, id: &str) -> SandboxReport {
        self.sandbox(id, |one| one.status() == Status::Running)
            .await
    }

    async fn inside(&self, id: &str, script: &str) -> String {
        let stream = self.keeper.open(id, "riley").await.unwrap();
        Helper::finish(stream, script).await.0.trim().to_owned()
    }

    /// The names of the results.
    async fn results(&self) -> Vec<String> {
        let all = self.test.backend.results().await.unwrap();
        let mut all: Vec<_> = all.into_iter().map(|one| one.name).collect();
        all.sort();
        all
    }

    async fn has_results(&self, setups: &[&Setup]) {
        let hex = |sum: &[u8]| {
            sum.iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>()
        };
        let mut expected: Vec<_> = setups.iter().map(|one| hex(&one.sha256)).collect();
        expected.sort();
        for _ in 0..100 {
            if self.results().await == expected {
                return;
            }
            sleep(Duration::from_millis(100)).await;
        }
        assert_eq!(self.results().await, expected);
    }
}

fn keeper(host: &str, locked: watch::Receiver<bool>) -> Keeper {
    let docker: Arc<dyn Backend> = Arc::new(Docker::new(host, helpers()));
    let backends = [("docker", docker)].into();
    Keeper::start(backends, Network::new(100), locked, no_agents())
}

#[tokio::test]
async fn sandboxes_wait_for_their_image_and_all_share_it() {
    let mut host = Host::new();
    let one = setup("sleep 2; adduser -D tools; echo one > /made; chown 1000 /usr/local/bin\n");
    let mut wants = Wants::new(&[&one]);
    let (first, second) = (wants.sandbox(&one), wants.sandbox(&one));
    host.keeper.want(wants.list());
    host.is(&one, State::Running).await;
    let waits = host.sandbox(&first, |one| {
        one.status() == Status::Preparing && !one.problem.is_empty()
    });
    assert!(waits.await.problem.contains("can take several minutes"));
    // Nobody starts it another time, whatever the server sends meanwhile.
    host.keeper.want(wants.list());
    for id in [&first, &second] {
        let report = host.runs(id).await;
        assert!(!report.earlier_setup && report.root == Some(false));
        // Without root, whoever runs there can still add tools if the script allowed it.
        let said = host
            .inside(
                id,
                "cat /made; id -u; touch /usr/local/bin/mine && echo mine",
            )
            .await;
        assert_eq!(said, "one\n1000\nmine");
    }
    let state = host.is(&one, State::Ready).await;
    let result = state.result.unwrap();
    assert_eq!(result.missing, ["git"]);
    host.has_results(&[&one]).await;

    // Another worker doesn't need the script again.
    host.restart();
    host.keeper.want(wants.list());
    let again = host.is(&one, State::Ready).await.result.unwrap();
    assert_eq!(
        (again.made_at, again.missing),
        (result.made_at, result.missing)
    );

    // One that no machine wants any more stays for as long as a sandbox sleeps in it.
    wants.setups.clear();
    wants.sandboxes[0].wanted = Wanted::Stopped.into();
    wants.sandboxes[0].has_run = true;
    wants.sandboxes[1].wanted = Wanted::Deleted.into();
    host.keeper.want(wants.list());
    host.sandbox(&first, |one| one.status() == Status::Stopped)
        .await;
    host.sandbox(&second, |one| one.status() == Status::Gone)
        .await;
    sleep(Duration::from_secs(2)).await;
    host.has_results(&[&one]).await;
    wants.sandboxes[0].wanted = Wanted::Running.into();
    host.keeper.want(wants.list());
    host.runs(&first).await;
    assert_eq!(host.inside(&first, "cat /made").await, "one");
    wants.sandboxes[0].wanted = Wanted::Deleted.into();
    host.keeper.want(wants.list());
    host.sandbox(&first, |one| one.status() == Status::Gone)
        .await;
    // It looks when something changes.
    host.restart();
    host.keeper.want(wants.list());
    host.has_results(&[]).await;
}

#[tokio::test]
async fn new_sandboxes_fall_back_to_the_last_image_that_worked() {
    let host = Host::new();
    let good = setup("echo good > /made\n");
    host.keeper.want(Wants::new(&[&good]).list());
    let first = host.is(&good, State::Ready).await.result.unwrap();

    let bad = setup("echo secret-word; exit 1\n");
    let mut wants = Wants::new(&[&bad]).earlier(&good);
    let id = wants.sandbox(&bad);
    host.keeper.want(wants.list());
    let state = host.is(&bad, State::Failed).await;
    assert_eq!(
        (state.output.as_str(), state.result),
        ("secret-word\n", None)
    );
    let report = host.runs(&id).await;
    assert!(report.earlier_setup && report.problem.is_empty());
    assert_eq!(host.inside(&id, "cat /made").await, "good");
    host.has_results(&[&good]).await;

    // Without one, the owner hears that it failed, but not what the script said.
    let mut wants = Wants::new(&[&bad]);
    let id = wants.sandbox(&bad);
    host.keeper.want(wants.list());
    let report = host
        .sandbox(&id, |one| one.status() == Status::Failed)
        .await;
    assert!(
        report.problem.contains("An administrator"),
        "{}",
        report.problem
    );
    assert!(!report.problem.contains("secret-word"));

    // One whose machine makes others by now would wait forever.
    let mut wants = Wants::new(&[&good]);
    let id = wants.sandbox(&bad);
    host.keeper.want(wants.list());
    let report = host
        .sandbox(&id, |one| one.status() == Status::Failed)
        .await;
    let advice = "Reset it, or delete it";
    assert!(report.problem.contains(advice), "{}", report.problem);

    // Once someone wants another try, the old result stays until there is a new one.
    let slow = setup("sleep 3; date +%s%N > /made\n");
    host.keeper.want(Wants::new(&[&slow]).list());
    let before = host.is(&slow, State::Ready).await.result.unwrap();
    assert!(before.made_at >= first.made_at);
    let again = Setup {
        asked: 5,
        ..slow.clone()
    };
    let mut wants = Wants::new(&[&again]);
    let id = wants.sandbox(&again);
    host.keeper.want(wants.list());
    assert_eq!(
        host.is(&again, State::Running).await.result.unwrap(),
        before
    );
    host.runs(&id).await;
    let old = host.inside(&id, "cat /made").await;
    let after = host.is(&again, State::Ready).await.result.unwrap();
    assert_eq!(after.asked, 5);
    let id = wants.sandbox(&again);
    host.keeper.want(wants.list());
    host.runs(&id).await;
    assert_ne!(host.inside(&id, "cat /made").await, old);
}

#[tokio::test]
async fn an_interrupted_script_begins_again_and_leaves_nothing() {
    let mut host = Host::new();
    let slow = setup("sleep 5; echo done > /made\n");
    let wants = Wants::new(&[&slow]);
    host.keeper.want(wants.list());
    host.is(&slow, State::Running).await;
    let first = until_one_runs(&host.test.host).await;

    // Nothing goes on while the server can't confirm this host.
    host.lock.send_replace(true);
    wait_until_none_is_left(&host.test.host).await;
    host.lock.send_replace(false);
    host.keeper.want(wants.list());
    host.is(&slow, State::Running).await;
    let second = until_one_runs(&host.test.host).await;
    assert_ne!(first, second);

    // Nor does what a machine with the proxy uses keep the normal network.
    let strict = Setup {
        network: PROXY.into(),
        ..slow.clone()
    };
    let wants = Wants::new(&[&strict]);
    host.keeper.want(wants.list());
    let mut third = second.clone();
    for _ in 0..200 {
        third = until_one_runs(&host.test.host).await;
        if third != second {
            break;
        }
    }
    assert_ne!(third, second);

    // As if the worker had crashed, which leaves the container.
    let left = "swarm.setting-up=swarm.setting-up of another worker";
    let label = format!("swarm.host={}", host.test.host);
    docker(&[
        "run",
        "-d",
        "--network=none",
        "--label",
        left,
        "--label",
        &label,
        IMAGE,
        "sleep",
        "300",
    ])
    .await;
    host.restart();
    host.keeper.want(wants.list());
    host.is(&strict, State::Ready).await;
    wait_until_none_is_left(&host.test.host).await;
    host.has_results(&[&strict]).await;
}

/// Returns its container, once there is only one. One that doesn't run yet may still be replaced, if Docker hides too little in it.
async fn until_one_runs(host: &str) -> String {
    let host = format!("label=swarm.host={host}");
    let filters = ["--filter", &host, "--filter", "label=swarm.setting-up"];
    for _ in 0..200 {
        let running = docker(&[&["ps", "-q"][..], &filters].concat()).await;
        if let [one] = running.lines().collect::<Vec<_>>()[..] {
            return one.into();
        }
        sleep(Duration::from_millis(100)).await;
    }
    panic!("none runs");
}
