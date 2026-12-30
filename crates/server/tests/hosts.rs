mod support;

use std::{
    convert::Infallible,
    fs,
    future::pending,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::Stdio,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use axum::response::IntoResponse;
use ed25519_dalek::SigningKey;
use futures_util::stream::unfold;
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};
use support::{
    PATIENCE, Server, TestDatabase,
    browser::{
        Browser, add, add_machine, audit, done, invite, person, refused, set_access, set_up,
        set_up_with,
    },
    command,
    home::shares,
    terminals::size,
    worker::{FakeWorker, TestHost, add_host, create_code, running_host, signal},
};
use swarm_protocol::v1::{
    Backend, Disk, Done, Heartbeat, HelperReply, HelperRequest, HostUsage, NetworkKind,
    OpenSandbox, Opened, SandboxReport, SandboxReports, helper_reply, helper_request,
    rejected::Reason, sandbox::Wanted, sandbox_report::Status, server_message, worker_message,
};
use swarm_protocol::{
    OLDEST_WORKER, ONLY_ASKS, PROTOCOL_VERSION,
    streams::{self, Stream},
};
use tokio::{
    io::{AsyncBufReadExt, BufReader, copy_bidirectional},
    net::{TcpListener, TcpStream},
    process::Command,
    sync::{broadcast, mpsc},
    time::{Instant, sleep, timeout},
};

fn text(output: &std::process::Output) -> String {
    String::from_utf8([&*output.stdout, &*output.stderr].concat()).unwrap()
}

#[tokio::test]
async fn host_joins_with_a_code_and_shows_its_status() {
    let (database, server, alex) = set_up().await;
    let page = add_host(&alex, "Home server").await;
    assert_eq!(alex.json(&page).await["joined"], false);

    let expired = create_code(&alex, &page).await;
    database
        .run("UPDATE host_codes SET expires_at = expires_at - interval '1 hour'")
        .await;
    let output = TestHost::new().join(&server.url, &expired, &[]).await;
    assert!(text(&output).contains("wrong, used or expired"));
    let replaced = create_code(&alex, &page).await;
    let code = create_code(&alex, &page).await;
    let host = TestHost::new();
    for wrong in ["guess", &expired, &replaced] {
        let output = host.join(&server.url, wrong, &[]).await;
        assert!(!output.status.success());
        assert!(text(&output).contains("wrong, used or expired"));
    }
    let output = host.join(&server.url, &code, &[]).await;
    assert!(text(&output).contains("joined the swarm as Home server"));
    // The code only worked for the first host.
    let output = TestHost::new().join(&server.url, &code, &[]).await;
    assert!(text(&output).contains("wrong, used or expired"));

    let mut worker = host.run();
    let shown = alex.wait_until_online(&page, true).await;
    let platform = shown["platform"].as_str().unwrap();
    assert!(platform.contains(std::env::consts::ARCH));
    assert_eq!(shown["workerVersion"], "development");
    let open = Command::new("lsof")
        .args(["-nP", "-a", "-iTCP", "-sTCP:LISTEN", "-p"])
        .arg(worker.id().unwrap().to_string())
        .output()
        .await
        .expect("this test needs lsof");
    assert!(open.stdout.is_empty(), "the worker is listening");

    worker.kill().await.unwrap();
    alex.wait_until_online(&page, false).await;
    assert_eq!(alex.json("/hosts").await[0]["online"], false);
    let _worker = host.run();
    alex.wait_until_online(&page, true).await;

    let events = audit(&alex).await;
    let hosts: Vec<_> = events.iter().filter(|e| e[1].contains("ost")).collect();
    let refused = "The code was wrong, used or expired";
    let expected = [
        ["alex", "Added a host", "Home server", ""],
        ["alex", "Created a code for a host", "Home server", ""],
        // Repeated within a few minutes, so recorded once.
        ["", "Host refused", "", refused],
        ["alex", "Created a code for a host", "Home server", ""],
        ["alex", "Created a code for a host", "Home server", ""],
        ["", "Host joined", "Home server", ""],
    ];
    assert_eq!(hosts, expected.iter().collect::<Vec<_>>());
    assert!(!alex.json("/audit").await.to_string().contains(&code));
    assert!(!server.output().contains(&code));
}

#[tokio::test]
async fn private_key_stays_private() {
    let (database, server, alex) = set_up().await;
    let page = add_host(&alex, "Blade").await;
    let code = create_code(&alex, &page).await;
    let host = TestHost::new();
    host.join(&server.url, &code, &[]).await;

    let folder = host.state.path().join("worker");
    let mode = |path: &std::path::Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&folder), 0o700);
    for file in ["key", "settings.json"] {
        assert_eq!(mode(&folder.join(file)), 0o600);
    }
    assert!(!folder.join("joining").exists());

    // The server has the matching public key and nothing more.
    let secret: [u8; 32] = fs::read(folder.join("key")).unwrap().try_into().unwrap();
    let public = SigningKey::from_bytes(&secret).verifying_key().to_bytes();
    let hex = |bytes: [u8; 32]| bytes.map(|byte| format!("{byte:02x}")).concat();
    let stored = database
        .text("SELECT encode(public_key, 'hex') FROM hosts")
        .await;
    assert_eq!(stored, hex(public));
    assert_ne!(stored, hex(secret));

    fs::set_permissions(folder.join("key"), fs::Permissions::from_mode(0o644)).unwrap();
    let output = host.command().arg("run").output().await.unwrap();
    assert!(text(&output).contains("other users can read"));
}

#[tokio::test]
async fn impostors_are_refused() {
    let (_database, server, alex) = set_up().await;
    let page = add_host(&alex, "Studio").await;
    let code = create_code(&alex, &page).await;
    let key = SigningKey::from_bytes(&[1; 32]);
    let other = SigningKey::from_bytes(&[2; 32]);

    let mut worker = FakeWorker::connect(&server).await;
    let genuine = worker.hello(&key, &code);
    assert_eq!(worker.introduce(genuine.clone()).await, Ok(()));
    alex.wait_until_online(&page, true).await;

    // An unregistered key.
    let mut impostor = FakeWorker::connect(&server).await;
    let hello = impostor.hello(&other, "");
    assert_eq!(impostor.introduce(hello).await, Err(Reason::UnknownHost));
    // The host's public key, copied without its private key.
    let mut impostor = FakeWorker::connect(&server).await;
    let mut hello = impostor.hello(&other, "");
    hello.public_key = genuine.public_key.clone();
    assert_eq!(impostor.introduce(hello).await, Err(Reason::BadSignature));
    // A recording of the real host.
    let mut impostor = FakeWorker::connect(&server).await;
    assert_eq!(impostor.introduce(genuine).await, Err(Reason::BadSignature));
    // Nonsense.
    let mut impostor = FakeWorker::connect(&server).await;
    let mut hello = impostor.hello(&other, "");
    hello.public_key = vec![0; 31];
    assert_eq!(impostor.introduce(hello).await, Err(Reason::BadSignature));

    // None of that disturbed the real one, which a new connection replaces.
    assert_eq!(alex.json(&page).await["online"], true);
    let mut again = FakeWorker::connect(&server).await;
    let hello = again.hello(&key, "");
    assert_eq!(again.introduce(hello).await, Ok(()));
    assert!(worker.receive().await.is_none());
    assert_eq!(alex.json(&page).await["online"], true);
}

#[tokio::test]
async fn strangers_cannot_stall_the_server_or_fill_the_audit_log() {
    let (_database, server, alex) = set_up().await;
    let key = SigningKey::from_bytes(&[3; 32]);
    let mut workers = Vec::new();
    for _ in 0..40 {
        let worker = FakeWorker::connect(&server).await;
        let hello = worker.hello(&key, "");
        workers.push((worker, hello));
    }
    let started = Instant::now();
    let mut answers = tokio::task::JoinSet::new();
    for (mut worker, hello) in workers {
        answers.spawn(async move { worker.introduce(hello).await });
    }
    let answers = answers.join_all().await;
    assert!(
        answers
            .iter()
            .all(|answer| *answer == Err(Reason::UnknownHost))
    );
    assert!(started.elapsed() < Duration::from_secs(5));
    // Some may be recorded at the same moment, but a second wave adds nothing.
    let recorded = audit(&alex).await.len();
    for _ in 0..5 {
        let mut worker = FakeWorker::connect(&server).await;
        let hello = worker.hello(&key, "");
        assert_eq!(worker.introduce(hello).await, Err(Reason::UnknownHost));
    }
    assert_eq!(audit(&alex).await.len(), recorded);
}

#[tokio::test]
async fn joining_can_be_interrupted_and_only_one_worker_runs() {
    let (_database, server, alex) = set_up().await;
    let host = TestHost::new();
    let mut waiting = host
        .command()
        .args(["join", &server.url])
        .stdin(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    // Held open, as if someone hadn't typed the code yet.
    let _input = waiting.stdin.take();
    // It saves a new identity just before asking.
    while !host.state.path().join("worker/joining/key").exists() {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    signal(&waiting, "-INT").await;
    let exit = tokio::time::timeout(Duration::from_secs(3), waiting.wait()).await;
    let exit = exit.expect("still waiting").unwrap();
    assert!(exit.success(), "{exit}");

    let (_page, host, _worker) = running_host(&server, &alex, "Tower", &[]).await;
    let second = host.command().arg("run").output().await.unwrap();
    assert!(text(&second).contains("already running"));
}

#[tokio::test]
async fn hosts_report_how_busy_they_are() {
    let (_database, server, alex) = set_up().await;
    let (page, _host, mut worker) = running_host(&server, &alex, "Tower", &[]).await;
    let host = alex.wait_for(&page, |host| host["usage"].is_object()).await;
    let usage = &host["usage"];
    assert!(usage["processors"].as_u64().unwrap() > 0);
    let within = |used: &Value, total: &Value| {
        let (used, total) = (used.as_u64().unwrap(), total.as_u64().unwrap());
        assert!(0 < used && used <= total, "{used} of {total}");
    };
    within(&usage["memoryUsedBytes"], &usage["memoryBytes"]);
    within(&usage["disks"][0]["usedBytes"], &usage["disks"][0]["bytes"]);
    worker.kill().await.unwrap();
    let host = alex.wait_until_online(&page, false).await;
    assert!(host["usage"].is_null());

    // A host can't make the page show nonsense.
    let code = create_code(&alex, &page).await;
    let mut liar = FakeWorker::connect(&server).await;
    let hello = liar.hello(&SigningKey::from_bytes(&[1; 32]), &code);
    assert_eq!(liar.introduce(hello).await, Ok(()));
    let disk = Disk {
        path: "x".repeat(500),
        bytes: 1,
        used_bytes: 2,
    };
    let usage = HostUsage {
        cpu_percent: f32::NAN,
        memory_used_bytes: 5,
        disks: vec![disk; 1000],
        ..HostUsage::default()
    };
    let heartbeat = Heartbeat {
        number: 1,
        usage: Some(usage),
    };
    liar.send(worker_message::Body::Heartbeat(heartbeat)).await;
    let host = alex.wait_for(&page, |host| host["usage"].is_object()).await;
    let usage = &host["usage"];
    assert_eq!(usage["cpuPercent"], 0.0);
    assert_eq!(usage["memoryUsedBytes"], 0);
    assert_eq!(usage["disks"].as_array().unwrap().len(), 32);
    assert_eq!(usage["disks"][0]["usedBytes"], 1);
    assert_eq!(usage["disks"][0]["path"].as_str().unwrap().len(), 60);
}

#[tokio::test]
async fn incompatible_versions_are_explained() {
    let (database, server, alex) = set_up().await;
    let page = add_host(&alex, "Old laptop").await;
    let code = create_code(&alex, &page).await;
    let key = SigningKey::from_bytes(&[1; 32]);

    let mut worker = FakeWorker::connect(&server).await;
    let mut hello = worker.hello(&key, &code);
    hello.protocol_version = OLDEST_WORKER - 1;
    let answer = worker.introduce(hello).await;
    assert_eq!(answer, Err(Reason::ProtocolVersion));
    // Whoever installs or updates a host has to know which version it needs. Strangers never hear it.
    let version = async |protocol_version, code: &str| {
        let mut worker = FakeWorker::connect(&server).await;
        let mut hello = worker.hello(&key, code);
        hello.protocol_version = protocol_version;
        worker.version_in_refusal(hello).await
    };
    for asks in [ONLY_ASKS, OLDEST_WORKER - 1] {
        assert_eq!(version(asks, &code).await, "development");
        for wrong in ["", "wrong"] {
            assert_eq!(version(asks, wrong).await, "");
        }
    }
    let mut worker = FakeWorker::connect(&server).await;
    let mut hello = worker.hello(&key, "wrong");
    hello.protocol_version = ONLY_ASKS;
    let answer = worker.introduce(hello).await;
    assert_eq!(answer, Err(Reason::CodeInvalid));

    // The code wasn't used up, so an updated worker can join.
    let mut worker = FakeWorker::connect(&server).await;
    let hello = worker.hello(&key, &code);
    assert_eq!(worker.introduce(hello).await, Ok(()));
    drop(worker);
    alex.wait_until_online(&page, false).await;
    // From now on, its key is enough.
    for asks in [ONLY_ASKS, OLDEST_WORKER - 1] {
        assert_eq!(version(asks, "").await, "development");
    }

    let mut worker = FakeWorker::connect(&server).await;
    let mut hello = worker.hello(&key, "");
    hello.protocol_version += 1;
    let answer = worker.introduce(hello).await;
    assert_eq!(answer, Err(Reason::ProtocolVersion));
    alex.wait_for(&page, |host| host["needsUpdate"] == "server")
        .await;
    let mut worker = FakeWorker::connect(&server).await;
    let mut hello = worker.hello(&key, "");
    hello.protocol_version = OLDEST_WORKER - 1;
    let answer = worker.introduce(hello).await;
    assert_eq!(answer, Err(Reason::ProtocolVersion));
    alex.wait_for(&page, |host| host["needsUpdate"] == "worker")
        .await;

    // Older ones that the server still knows can work, and their page says that they are old.
    for version in OLDEST_WORKER..=PROTOCOL_VERSION {
        let mut worker = FakeWorker::connect(&server).await;
        let mut hello = worker.hello(&key, "");
        hello.protocol_version = version;
        assert_eq!(worker.introduce(hello).await, Ok(()));
        let old = (version < PROTOCOL_VERSION).then_some("worker");
        alex.wait_for(&page, |host| {
            host["online"] == true && host["needsUpdate"].as_str() == old
        })
        .await;
        // Older daemons can't say which sessions are newer than a restored backup.
        let tells = database
            .text("SELECT (daemon_protocol(id, NULL) >= 35)::text FROM hosts")
            .await;
        if [OLDEST_WORKER, PROTOCOL_VERSION].contains(&version) {
            assert_eq!(tells, (version == PROTOCOL_VERSION).to_string());
        }
    }
}

/// The host says whether it can and whether that is safe. An administrator only decides the second.
#[tokio::test]
async fn agents_are_only_root_where_the_host_and_the_machine_allow_it() {
    let (_database, server, alex) = set_up().await;
    let host = add_host(&alex, "Linux box").await;
    let code = create_code(&alex, &host).await;
    let connect = async |problem: &str, warning: &str| {
        let mut worker = FakeWorker::connect(&server).await;
        let mut hello = worker.hello(&SigningKey::from_bytes(&[1; 32]), &code);
        hello.backends = vec![Backend {
            name: "docker".into(),
            label: "Docker".into(),
            systems: vec!["linux".into()],
            containers: true,
            least_memory_mb: 64,
            networks: vec![NetworkKind::Proxy.into()],
            root_problem: problem.into(),
            root_warning: warning.into(),
            ..Default::default()
        }];
        worker.introduce(hello).await.unwrap();
        worker
    };
    let mut worker = connect("", "").await;
    let settings = add_machine(&alex, &host, "Linux", "linux").await;
    let limits = json!({ "backend": "docker", "image": "test", "cpuMillis": 500, "memoryMb": 128 });
    let change = json!({ "sandboxes": limits, "network": { "network": "proxy" } });
    done(alex.patch(&settings, change).await).await;
    set_access(&alex, &settings, &person(&alex, "alex").await, true).await;
    let id = settings.rsplit('/').next().unwrap();
    let sandboxes = format!("/machines/{id}/sandboxes");
    let sandbox = add(&alex, &sandboxes, json!({ "name": "Tests" })).await;
    let id = sandbox.rsplit('/').next().unwrap();
    let path = format!("/sandboxes/{id}");
    let choose = async |root: &str| {
        done(alex.patch(&settings, json!({ "root": root })).await).await;
    };
    let nonsense = alex.patch(&settings, json!({ "root": "maybe" })).await;
    assert!(nonsense.status().is_client_error());

    for (problem, warning, root, gives) in [
        ("", "", "auto", true),
        ("", "", "off", false),
        ("", "It has holes.", "auto", false),
        ("", "It has holes.", "on", true),
        ("", "It has holes.", "off", false),
        ("It is too old.", "It has holes.", "on", false),
        ("It is too old.", "", "auto", false),
    ] {
        choose(root).await;
        drop(worker);
        worker = connect(problem, warning).await;
        let case = format!("{problem:?} {warning:?} {root}");
        let asked = async {
            loop {
                let list = worker.list().await;
                if let Some(one) = list.sandboxes.iter().find(|one| one.id == id) {
                    return (one.root, one.root_anyway);
                }
            }
        };
        let asked = timeout(PATIENCE, asked).await.unwrap();
        assert_eq!(asked, (gives, root == "on"), "{case}");
        let shown = alex.json(&settings).await;
        assert_eq!(shown["root"], root);
        let backend = &shown["host"]["backends"][0];
        assert_eq!(backend["rootProblem"], problem);
        assert_eq!(backend["rootWarning"], warning);
    }

    // It has none because of its image, so a reset wouldn't change anything.
    choose("on").await;
    drop(worker);
    let mut worker = connect("", "It has holes.").await;
    let report = async |worker: &mut FakeWorker, root: Option<bool>, problem: &str| {
        let report = SandboxReport {
            id: id.into(),
            status: Status::Running.into(),
            network: NetworkKind::Proxy.into(),
            root,
            root_problem: problem.into(),
            ..Default::default()
        };
        let reports = SandboxReports {
            reports: vec![report],
            ..Default::default()
        };
        let reports = worker_message::Body::SandboxReports(reports);
        worker.send(reports).await;
    };
    let shows = async |problem: &str, changes: bool, not_yet: u32, by_image: u32| {
        let is_shown = |one: &Value| one["root"] == false && one["rootProblem"] == problem;
        let shown = alex.wait_for(&path, is_shown).await;
        assert_eq!(shown["resetChangesRoot"], changes);
        let machine = alex.json(&settings).await;
        assert_eq!(machine["notRootYet"], not_yet);
        assert_eq!(machine["noRootByImage"], by_image);
        assert_eq!(machine["stillRoot"], 0);
    };
    report(&mut worker, Some(false), "Its image names a user.").await;
    shows("Its image names a user.", false, 0, 1).await;
    // While it can't say, that stays.
    report(&mut worker, None, "").await;
    shows("Its image names a user.", false, 0, 1).await;
    // Another image, or a newer Docker, would change it.
    let other = json!({ "backend": "docker", "image": "other", "cpuMillis": 500, "memoryMb": 128 });
    done(alex.patch(&settings, json!({ "sandboxes": other })).await).await;
    shows("Its image names a user.", true, 1, 0).await;
    done(alex.patch(&settings, json!({ "sandboxes": limits })).await).await;
    report(&mut worker, Some(false), "").await;
    shows("", true, 1, 0).await;
}

/// What it says and understands is compared in `crates/protocol/tests/oldest.rs`.
#[tokio::test]
async fn the_oldest_worker_still_runs_sandboxes() {
    let (_database, server, alex) = set_up().await;
    let host = add_host(&alex, "Old laptop").await;
    let code = create_code(&alex, &host).await;
    let mut worker = FakeWorker::connect(&server).await;
    let mut hello = worker.hello(&SigningKey::from_bytes(&[1; 32]), &code);
    hello.protocol_version = OLDEST_WORKER;
    hello.backends = vec![Backend {
        name: "docker".into(),
        label: "Docker".into(),
        systems: vec!["linux".into()],
        containers: true,
        least_memory_mb: 64,
        ..Default::default()
    }];
    worker.introduce(hello).await.unwrap();

    let settings = add_machine(&alex, &host, "Linux", "linux").await;
    let limits = json!({ "backend": "docker", "image": "test", "cpuMillis": 500, "memoryMb": 128 });
    done(alex.patch(&settings, json!({ "sandboxes": limits })).await).await;
    let proxy = json!({ "network": { "network": "proxy" } });
    done(alex.patch(&settings, proxy).await).await;
    set_access(&alex, &settings, &person(&alex, "alex").await, true).await;
    let id = settings.rsplit('/').next().unwrap();
    let sandboxes = format!("/machines/{id}/sandboxes");
    let sandbox = add(&alex, &sandboxes, json!({ "name": "Tests" })).await;
    let id = sandbox.rsplit('/').next().unwrap();
    let path = format!("/sandboxes/{id}");
    let state = async |expected: &str| {
        alex.wait_for(&path, |sandbox| sandbox["state"] == expected)
            .await
    };

    worker.follow(id, Wanted::Running, Status::Running).await;
    let sandbox = state("running").await;
    // It makes them without root, whatever the server asks for, and nobody claims anything else.
    assert!(sandbox["root"].is_null());
    let machine = alex.json(&settings).await;
    let shown = ["root", "stillRoot", "notRootYet"].map(|name| machine[name].clone());
    assert_eq!(shown, [json!("auto"), json!(0), json!(0)]);
    assert_eq!(machine["host"]["tellsRoot"], false);
    done(alex.patch(&path, json!({ "running": false })).await).await;
    worker.follow(id, Wanted::Stopped, Status::Stopped).await;
    state("stopped").await;
    done(alex.delete(&path).await).await;
    worker.follow(id, Wanted::Deleted, Status::Gone).await;
    alex.wait_for(&sandboxes, |all| all.as_array().is_some_and(Vec::is_empty))
        .await;
}

/// Answers what the server asks an older host's sandboxes and agent daemons, and passes on
/// whether that was about signing in.
async fn answer(mut stream: Stream, daemon: u16, signs_in: mpsc::UnboundedSender<bool>) {
    let Ok(open) = streams::read::<OpenSandbox>(&mut stream).await else {
        return;
    };
    let _ = signs_in.send(open.claude_sign_in.is_some());
    let _ = streams::write(&mut stream, &Opened::default()).await;
    if open.agent {
        // Such a worker doesn't know the field for signing in to Claude, and does this anyway.
        let mut daemon = TcpStream::connect(("127.0.0.1", daemon)).await.unwrap();
        let _ = copy_bidirectional(&mut stream, &mut daemon).await;
    } else if let Ok(request) = streams::read::<HelperRequest>(&mut stream).await {
        let start = matches!(request.body, Some(helper_request::Body::StartTerminal(_)));
        let _ = signs_in.send(start);
        let body = Some(helper_reply::Body::Done(Done {}));
        let _ = streams::write(&mut stream, &HelperReply { body }).await;
    }
}

/// It would open an empty shell instead, or send the agent daemon something that it can't read.
#[tokio::test]
async fn nobody_signs_in_through_the_oldest_worker_but_signing_out_works() {
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    let program = here.join(format!(
        "../protocol/oldest/{OLDEST_WORKER}/agent-daemon.mjs"
    ));
    let free = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = free.local_addr().unwrap().port();
    drop(free);
    let mut daemon = Command::new("node")
        .arg(program)
        .env("PORT", port.to_string())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut said = BufReader::new(daemon.stderr.take().unwrap()).lines();
    assert_eq!(said.next_line().await.unwrap().unwrap(), "ready");

    let (database, server, alex) = set_up().await;
    let host = add_host(&alex, "Old laptop").await;
    let code = create_code(&alex, &host).await;
    let (signs_in, mut asked) = mpsc::unbounded_channel();
    let connect = async |version: u32| {
        let mut worker = FakeWorker::connect(&server).await;
        let mut hello = worker.hello(&SigningKey::from_bytes(&[1; 32]), &code);
        hello.protocol_version = version;
        hello.backends = vec![Backend {
            name: "docker".into(),
            label: "Docker".into(),
            systems: vec!["linux".into()],
            containers: true,
            least_memory_mb: 64,
            ..Default::default()
        }];
        worker.introduce(hello).await.unwrap();
        worker
    };
    let run = |worker: FakeWorker| {
        let signs_in = signs_in.clone();
        tokio::spawn(worker.serve(move |stream| answer(stream, port, signs_in.clone())))
    };
    let new = run(connect(PROTOCOL_VERSION).await);
    let settings = add_machine(&alex, &host, "Linux", "linux").await;
    let limits = json!({ "backend": "docker", "image": "test", "cpuMillis": 500, "memoryMb": 128 });
    let change = json!({ "sandboxes": limits, "network": { "network": "proxy" } });
    done(alex.patch(&settings, change).await).await;
    set_access(&alex, &settings, &person(&alex, "alex").await, true).await;
    let machine = settings.rsplit('/').next().unwrap();
    let claude = json!({ "machineId": machine, "name": "Home" });
    let another = json!({ "machineId": machine, "name": "Work" });
    let plan = done(alex.post("/claude-plans", claude.clone()).await).await;
    let plan = format!("/claude-plans/{}", plan["id"].as_str().unwrap());
    // Such a daemon only ever had the one from before.
    let before = "UPDATE ai_connections SET own_folder = false";
    database.run(before).await;
    let sandboxes = format!("/machines/{machine}/sandboxes");
    let sandbox = add(&alex, &sandboxes, json!({ "name": "Tests" })).await;
    let sandbox = format!("/sandboxes/{}", sandbox.rsplit('/').next().unwrap());

    // Somebody goes back to the version from before.
    new.abort();
    alex.wait_until_online(&host, false).await;
    run(connect(OLDEST_WORKER).await);
    alex.wait_until_online(&host, true).await;
    alex.wait_for(&sandbox, |sandbox| sandbox["state"] == "running")
        .await;
    while asked.try_recv().is_ok() {}
    let sign_in = format!("{plan}/sign-in");
    let account = json!({ "account": "plan", "size": size() });
    let tool = json!({ "size": size() });
    for refusal in [
        alex.post("/claude-plans", another).await,
        alex.post(&format!("{plan}/start"), claude.clone()).await,
        alex.get(&sign_in).await,
        alex.post(&sign_in, account).await,
        alex.post(&format!("{sandbox}/logins/npm"), tool.clone())
            .await,
        alex.post(&format!("{sandbox}/logins/gh"), tool).await,
    ] {
        let reason = refused(refusal, StatusCode::CONFLICT).await;
        assert!(reason.contains("This host needs an update"), "{reason}");
    }

    done(alex.delete(&plan).await).await;
    alex.wait_for("/claude-plans", |all| *all == json!([]))
        .await;
    while let Ok(signs_in) = asked.try_recv() {
        assert!(!signs_in);
    }
    let understood = async {
        while let Some(line) = said.next_line().await.unwrap() {
            assert!(!line.contains("wrong request"), "{line}");
            if line == "understood plan/sign-out" {
                return;
            }
        }
        panic!("the daemon ended");
    };
    let understood = timeout(Duration::from_secs(10), understood).await;
    understood.expect("nobody signed out");
}

/// Its daemon would sign in over the login that is there, because it knows only one folder. And it can't
/// say which session needs a login for GitHub.
#[tokio::test]
async fn second_accounts_need_a_newer_worker() {
    let (database, server, alex) = set_up().await;
    let host = add_host(&alex, "Old laptop").await;
    let code = create_code(&alex, &host).await;
    let connect = async |version: u32| {
        let mut worker = FakeWorker::connect(&server).await;
        let mut hello = worker.hello(&SigningKey::from_bytes(&[1; 32]), &code);
        hello.protocol_version = version;
        hello.backends = vec![Backend {
            name: "docker".into(),
            label: "Docker".into(),
            systems: vec!["linux".into()],
            containers: true,
            least_memory_mb: 64,
            ..Default::default()
        }];
        worker.introduce(hello).await.unwrap();
        worker
    };
    let run = |worker: FakeWorker| tokio::spawn(worker.serve(|_| async {}));
    let old = run(connect(38).await);
    let settings = add_machine(&alex, &host, "Linux", "linux").await;
    let limits = json!({ "backend": "docker", "image": "test", "cpuMillis": 500, "memoryMb": 128 });
    done(alex.patch(&settings, json!({ "sandboxes": limits })).await).await;
    set_access(&alex, &settings, &person(&alex, "alex").await, true).await;
    let plan = |name: &str| json!({ "machineId": settings.rsplit('/').next(), "name": name });
    let first = done(alex.post("/claude-plans", plan("Home")).await).await;
    let first = format!("/claude-plans/{}", first["id"].as_str().unwrap());
    let refusal = alex.post("/claude-plans", plan("Work")).await;
    let reason = refused(refusal, StatusCode::CONFLICT).await;
    assert_eq!(
        reason,
        "This host is too old for a second Claude plan. Ask an administrator to update it."
    );
    // The first one still works there.
    done(alex.post(&format!("{first}/start"), plan("")).await).await;
    done(alex.delete(&first).await).await;
    let refusal = alex.post("/claude-plans", plan("Work")).await;
    let reason = refused(refusal, StatusCode::CONFLICT).await;
    assert!(reason.contains("still being signed out"), "{reason}");
    let folders = "SELECT string_agg(own_folder::text, ' ') FROM ai_connections
        WHERE provider = 'claude-plan'";
    assert_eq!(database.text(folders).await, "false");

    old.abort();
    alex.wait_until_online(&host, false).await;
    let new = run(connect(PROTOCOL_VERSION).await);
    alex.wait_until_online(&host, true).await;
    let work = done(alex.post("/claude-plans", plan("Work")).await).await;
    let work = format!("/claude-plans/{}", work["id"].as_str().unwrap());
    // Somebody goes back to the version from before.
    new.abort();
    alex.wait_until_online(&host, false).await;
    let _old = run(connect(38).await);
    alex.wait_until_online(&host, true).await;
    let start = json!({ "account": "plan", "size": size() });
    for refusal in [
        alex.post(&format!("{work}/start"), plan("")).await,
        alex.get(&format!("{work}/sign-in")).await,
        alex.post(&format!("{work}/sign-in"), start).await,
    ] {
        let reason = refused(refusal, StatusCode::CONFLICT).await;
        assert!(reason.contains("too old for this Claude plan"), "{reason}");
    }

    let github =
        "INSERT INTO git_connections (id, owner_id, provider, kind, name, account, personal, usual)
        SELECT gen_random_uuid(), id, 'github', 'gh', 'GitHub', one, true, one = 'alex-example'
        FROM users, unnest(ARRAY['alex-example', 'alex-work']) one";
    database.run(github).await;
    let network = json!({ "network": { "network": "proxy" } });
    done(alex.patch(&settings, network).await).await;
    let machine = settings.rsplit('/').next().unwrap();
    let sandboxes = format!("/machines/{machine}/sandboxes");
    let sandbox = add(&alex, &sandboxes, json!({ "name": "Tests" })).await;
    let sandbox = sandbox.rsplit('/').next().unwrap();
    let start = async |account: &str| {
        let account = format!("SELECT id::text FROM git_connections WHERE account = '{account}'");
        let account = database.text(&account).await;
        let new = json!({
            "machineId": machine, "sandboxId": sandbox, "gitAccountId": account,
            "aiConnectionId": work.rsplit('/').next(), "model": "claude", "text": "Hello",
        });
        alex.post("/sessions", new).await.text().await.unwrap()
    };
    let needs = "This host needs an update before a session in your own sandbox";
    let answer = start("alex-work").await;
    assert!(answer.contains(needs), "{answer}");
    let answer = start("alex-example").await;
    assert!(!answer.contains(needs), "{answer}");
}

/// The agent that signs them in runs next to sandboxes, and nobody has chosen how to make those.
#[tokio::test]
async fn nobody_signs_in_to_a_plan_on_a_machine_that_is_not_set_up() {
    let (database, server, alex) = set_up().await;
    let host = add_host(&alex, "Laptop").await;
    let code = create_code(&alex, &host).await;
    let mut worker = FakeWorker::connect(&server).await;
    let mut hello = worker.hello(&SigningKey::from_bytes(&[1; 32]), &code);
    hello.backends = vec![Backend {
        name: "docker".into(),
        label: "Docker".into(),
        systems: vec!["linux".into()],
        containers: true,
        least_memory_mb: 64,
        ..Default::default()
    }];
    worker.introduce(hello).await.unwrap();
    let _worker = tokio::spawn(worker.serve(|_| async {}));
    let settings = add_machine(&alex, &host, "Linux", "linux").await;
    let (_, riley) = invite(&server, &alex, "riley").await;
    for username in ["alex", "riley"] {
        let person = person(&alex, username).await;
        set_access(&alex, &settings, &person, true).await;
    }
    let machine = settings.rsplit('/').next().unwrap();
    let kinds = ["/claude-plans", "/chatgpt-plans"];
    let new = json!({ "machineId": machine, "name": "Own" });
    let people = [
        (&alex, "Set up sandboxes for this machine first"),
        (&riley, "An administrator has to set up this machine first."),
    ];
    for (by, expected) in people {
        for kind in kinds {
            let refusal = by.post(kind, new.clone()).await;
            let reason = refused(refusal, StatusCode::CONFLICT).await;
            assert!(reason.contains(expected), "{reason}");
            // So the page can say it before anyone tries.
            let shown = by.json(&format!("/machines/{machine}")).await;
            assert_eq!(shown["noAgents"], reason);
            assert_eq!(by.json("/machines").await[0]["noAgents"], reason);
        }
    }
    assert_eq!(database.count("agents").await, "0");
    assert_eq!(database.count("plans").await, "0");

    let with = async |backend: Value| {
        let sandboxes =
            json!({ "backend": backend, "image": "test", "cpuMillis": 500, "memoryMb": 128 });
        let change = json!({ "sandboxes": sandboxes, "network": { "network": "proxy" } });
        done(alex.patch(&settings, change).await).await;
    };
    with(json!("docker")).await;
    let mut plans = Vec::new();
    for (kind, name) in kinds.into_iter().zip(["Claude", "ChatGPT"]) {
        let new = json!({ "machineId": machine, "name": name });
        let plan = done(riley.post(kind, new).await).await;
        plans.push(format!("{kind}/{}/start", plan["id"].as_str().unwrap()));
    }
    let personal = format!("/machines/{machine}/set-up");
    let personal = done(riley.post(&personal, Value::Null).await).await;

    // Also once they have an agent there, if Alex takes that back.
    with(Value::Null).await;
    for plan in plans {
        let refusal = riley.post(&plan, new.clone()).await;
        let reason = refused(refusal, StatusCode::CONFLICT).await;
        assert!(reason.contains("An administrator has to"), "{reason}");
    }
    let connection = json!({
        "name": "Work", "provider": "compatible", "address": "https://model.test/v1", "key": "sk"
    });
    let connection = done(riley.post("/ai-connections", connection).await).await;
    for sandbox in [Value::Null, personal["id"].clone()] {
        let session = json!({
            "machineId": machine, "aiConnectionId": connection["id"], "model": "test-model",
            "text": "Hello", "sandboxId": sandbox
        });
        let refusal = riley.post("/sessions", session).await;
        let reason = refused(refusal, StatusCode::CONFLICT).await;
        assert!(
            reason.contains("How it runs sandboxes isn't chosen"),
            "{reason}"
        );
    }
}

#[tokio::test]
async fn an_older_worker_is_never_asked_for_ports() {
    let (_database, server, alex) = set_up_with(&[("SWARM_PREVIEW_PORTS", "0")]).await;
    let host = add_host(&alex, "Old laptop").await;
    let code = create_code(&alex, &host).await;
    let settings = add_machine(&alex, &host, "Linux", "linux").await;
    let mut sandbox = None;
    // The last one is how the version before ports was.
    for version in [OLDEST_WORKER, 30] {
        let mut worker = FakeWorker::connect(&server).await;
        let mut hello = worker.hello(&SigningKey::from_bytes(&[1; 32]), &code);
        hello.protocol_version = version;
        hello.backends = vec![Backend {
            name: "docker".into(),
            label: "Docker".into(),
            systems: vec!["linux".into()],
            containers: true,
            least_memory_mb: 64,
            ..Default::default()
        }];
        worker.introduce(hello).await.unwrap();
        // Nobody answers there, so whoever asked would wait.
        let asked = Arc::new(AtomicUsize::new(0));
        let count = asked.clone();
        let worker = tokio::spawn(worker.serve(move |stream| {
            count.fetch_add(1, Ordering::Relaxed);
            async move {
                let _stream = stream;
                pending().await
            }
        }));
        if sandbox.is_none() {
            let limits =
                json!({ "backend": "docker", "image": "test", "cpuMillis": 500, "memoryMb": 128 });
            let network = json!({ "network": "proxy" });
            let chosen = json!({ "sandboxes": limits, "network": network });
            done(alex.patch(&settings, chosen).await).await;
            set_access(&alex, &settings, &person(&alex, "alex").await, true).await;
            let id = settings.rsplit('/').next().unwrap();
            let sandboxes = format!("/machines/{id}/sandboxes");
            let added = add(&alex, &sandboxes, json!({ "name": "Tests" })).await;
            let id = added.rsplit('/').next().unwrap();
            sandbox = Some(format!("/sandboxes/{id}"));
        }
        let sandbox = sandbox.as_ref().unwrap();
        alex.wait_until_online(&host, true).await;
        alex.wait_for(sandbox, |sandbox| sandbox["state"] == "running")
            .await;

        let since = Instant::now();
        let port = json!({ "port": 3000 });
        for answer in [
            alex.get(&format!("{sandbox}/ports")).await,
            alex.post(&format!("{sandbox}/previews"), port).await,
        ] {
            let reason = refused(answer, StatusCode::CONFLICT).await;
            assert!(reason.contains("too old for ports"), "{reason}");
        }
        assert!(since.elapsed() < Duration::from_secs(2));
        assert_eq!(asked.load(Ordering::Relaxed), 0);
        assert_eq!(alex.json("/previews").await["open"], json!([]));
        worker.abort();
        alex.wait_until_online(&host, false).await;
    }
}

/// A daemon that has everything but never takes a prompt. Counts how often it was asked.
async fn daemon_that_says_later(asked: Arc<AtomicUsize>) -> u16 {
    let (new_lines, _) = broadcast::channel::<Value>(64);
    let daemon = async move |request: axum::extract::Request| {
        let path = request.uri().path().to_owned();
        let body = axum::body::to_bytes(request.into_body(), 1 << 20).await;
        let body: Value = serde_json::from_slice(&body.unwrap()).unwrap_or_default();
        match path.rsplit('/').next().unwrap() {
            "follow" => {
                let lines = unfold(new_lines.subscribe(), async |mut lines| {
                    let line = timeout(Duration::from_secs(1), lines.recv()).await;
                    let line = line.map_or(json!({ "type": "alive" }), Result::unwrap);
                    Some((Ok::<_, Infallible>(format!("{line}\n")), lines))
                });
                axum::body::Body::from_stream(lines).into_response()
            }
            "logins" => axum::Json(json!({ "claude": false, "chatgpt": [] })).into_response(),
            // It never read them, and nothing happened.
            "stop" => axum::Json(json!({ "missing": body["prompts"], "last": 0 })).into_response(),
            "prompts" => {
                asked.fetch_add(1, Ordering::Relaxed);
                // The server hears everything about this session, so it can stop it.
                let session = path.split('/').nth(2).unwrap();
                let _ = new_lines.send(json!({ "session": session, "type": "synced" }));
                StatusCode::TOO_EARLY.into_response()
            }
            _ => StatusCode::NO_CONTENT.into_response(),
        }
    };
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let app = axum::Router::new().fallback(daemon);
    tokio::spawn(async { axum::serve(listener, app).await.unwrap() });
    port
}

/// An agent daemon says so until it has the AI connection. If that never comes, the prompt goes,
/// and its owner reads what to do.
#[tokio::test]
async fn no_prompt_waits_forever_for_a_daemon_that_says_later() {
    let (database, server, alex) = set_up().await;
    let host = add_host(&alex, "Tower").await;
    let code = create_code(&alex, &host).await;
    let mut worker = FakeWorker::connect(&server).await;
    let mut hello = worker.hello(&SigningKey::from_bytes(&[1; 32]), &code);
    hello.backends = vec![Backend {
        name: "docker".into(),
        label: "Docker".into(),
        systems: vec!["linux".into()],
        containers: true,
        least_memory_mb: 64,
        ..Default::default()
    }];
    worker.introduce(hello).await.unwrap();
    let asked = Arc::<AtomicUsize>::default();
    let port = daemon_that_says_later(asked.clone()).await;
    let (signs_in, _signs_in) = mpsc::unbounded_channel();
    tokio::spawn(worker.serve(move |stream| answer(stream, port, signs_in.clone())));
    let settings = add_machine(&alex, &host, "Linux", "linux").await;
    let limits = json!({ "backend": "docker", "image": "test", "cpuMillis": 500, "memoryMb": 128 });
    let network = json!({ "network": "proxy" });
    // Each session gets a sandbox of its own.
    let change = json!({ "sandboxes": limits, "network": network, "shares": shares(2, 2) });
    done(alex.patch(&settings, change).await).await;
    set_access(&alex, &settings, &person(&alex, "alex").await, true).await;
    let machine = settings.rsplit('/').next().unwrap();

    for (goes, says) in [
        ("disconnected", "Choose another one"),
        ("damaged", "can't read the key of this AI connection"),
    ] {
        let service = json!({
            "name": goes, "provider": "compatible", "address": "https://model.test/v1",
            "key": "sk-of-alex"
        });
        let connection = add(&alex, "/ai-connections", service).await;
        let connection_id = connection.rsplit('/').next().unwrap();
        let new = json!({
            "machineId": machine, "aiConnectionId": connection_id, "model": "small", "text": "Hello"
        });
        let session = add(&alex, "/sessions", new).await;
        let before = asked.load(Ordering::Relaxed);
        let tried_again = async {
            while asked.load(Ordering::Relaxed) < before + 2 {
                sleep(Duration::from_millis(50)).await;
            }
        };
        timeout(Duration::from_secs(30), tried_again).await.unwrap();
        assert_eq!(
            alex.json(&session).await["waiting"][0]["text"],
            "Hello",
            "{goes}"
        );

        if goes == "damaged" {
            let damage = "UPDATE ai_connections SET api_key = '\\x00' WHERE api_key IS NOT NULL";
            database.run(damage).await;
        } else {
            done(alex.delete(&connection).await).await;
        }
        let is_over = |one: &Value| one["waiting"] == json!([]) && one["state"] == "idle";
        let shown = alex.wait_for(&session, is_over).await;
        let dropped = format!(
            "SELECT string_agg(entry::text, ' ') FROM session_entries WHERE session_id = '{}'",
            session.rsplit('/').next().unwrap()
        );
        let told = format!("{shown} {}", database.text(&dropped).await);
        assert!(told.contains(says), "{told}");
        assert!(told.contains("\"dropped\""), "{told}");
        // Nobody asks the daemon again. One request may still be on its way.
        sleep(Duration::from_secs(1)).await;
        let last = asked.load(Ordering::Relaxed);
        sleep(Duration::from_secs(5)).await;
        assert_eq!(asked.load(Ordering::Relaxed), last, "{goes}");
    }
}

/// It would start a container with the normal network again, and never say so.
#[tokio::test]
async fn the_oldest_worker_never_gets_the_normal_network() {
    let (_database, server, alex) = set_up().await;
    let host = add_host(&alex, "Old laptop").await;
    let code = create_code(&alex, &host).await;
    let connect = async |version: u32| {
        let mut worker = FakeWorker::connect(&server).await;
        let mut hello = worker.hello(&SigningKey::from_bytes(&[1; 32]), &code);
        hello.protocol_version = version;
        let mut backend = Backend {
            name: "docker".into(),
            label: "Docker".into(),
            systems: vec!["linux".into()],
            containers: true,
            least_memory_mb: 64,
            ..Default::default()
        };
        if version > OLDEST_WORKER {
            backend.networks = vec![NetworkKind::Proxy.into(), NetworkKind::Normal.into()];
            backend.device_problem = "Run this on the host: modprobe tun.".into();
        }
        hello.backends = vec![backend];
        worker.introduce(hello).await.unwrap();
        worker
    };
    let mut worker = connect(PROTOCOL_VERSION).await;
    let settings = add_machine(&alex, &host, "Linux", "linux").await;
    let limits = json!({ "backend": "docker", "image": "test", "cpuMillis": 500, "memoryMb": 128 });
    let change = json!({ "sandboxes": limits, "shares": shares(2, 2) });
    done(alex.patch(&settings, change).await).await;
    let choose = async |network: &str| {
        let change = json!({ "network": { "network": network } });
        alex.patch(&settings, change).await
    };
    done(choose("normal").await).await;
    set_access(&alex, &settings, &person(&alex, "alex").await, true).await;
    let machine = format!("/machines/{}", settings.rsplit('/').next().unwrap());
    let sandboxes = format!("{machine}/sandboxes");
    let sandbox = add(&alex, &sandboxes, json!({ "name": "Tests" })).await;
    let id = sandbox.rsplit('/').next().unwrap();
    let path = format!("/sandboxes/{id}");
    let state = async |expected: &str| {
        alex.wait_for(&path, |sandbox| sandbox["state"] == expected)
            .await
    };
    worker
        .follow_with(id, Wanted::Running, Status::Running, NetworkKind::Normal)
        .await;
    state("running").await;
    let before = alex.json(&settings).await;
    assert_eq!(before["host"]["tellsNetworks"], true);
    let problem = &before["host"]["backends"][0]["deviceProblem"];
    assert_eq!(problem, "Run this on the host: modprobe tun.");
    assert_eq!(before["unknownNetworks"], 0);

    // Somebody goes back to the version from before. Nothing goes on there, and nobody hears
    // that it is closed.
    drop(worker);
    let mut worker = connect(OLDEST_WORKER).await;
    worker.follow(id, Wanted::Stopped, Status::Running).await;
    state("starting").await;
    let shown = alex.json(&settings).await;
    assert_eq!(shown["host"]["tellsNetworks"], false);
    assert_eq!(shown["host"]["backends"][0]["deviceProblem"], "");
    assert_eq!(shown["unknownNetworks"], 1);
    worker.follow(id, Wanted::Stopped, Status::Stopped).await;
    let failed = state("failed").await;
    let problem = failed["problem"].as_str().unwrap();
    assert!(
        problem.contains("too old for the normal network"),
        "{problem}"
    );
    let shown = alex.json(&machine).await;
    assert_eq!(shown["unavailable"], problem);

    // Also once its machine has the proxy, because the container still has the other one.
    done(choose("proxy").await).await;
    worker.follow(id, Wanted::Stopped, Status::Stopped).await;
    state("failed").await;
    let shown = alex.json(&settings).await;
    assert_eq!(shown["unknownNetworks"], 1);
    done(alex.patch(&path, json!({ "running": false })).await).await;
    worker.follow(id, Wanted::Stopped, Status::Stopped).await;
    state("stopped").await;
    // Nothing connects from there now.
    assert_eq!(alex.json(&settings).await["unknownNetworks"], 0);
    let start = json!({ "running": true });
    let start = alex.patch(&path, start).await;
    assert_eq!(refused(start, StatusCode::CONFLICT).await, problem);
    // Others can run with the proxy, and nobody claims to know.
    let other = add(&alex, &sandboxes, json!({ "name": "Other" })).await;
    let other = other.rsplit('/').next().unwrap();
    worker.follow(other, Wanted::Running, Status::Running).await;
    let unknown = |machine: &Value| machine["unknownNetworks"] == 1;
    alex.wait_for(&settings, unknown).await;

    let reason = refused(choose("normal").await, StatusCode::UNPROCESSABLE_ENTITY).await;
    assert!(reason.contains("needs an update first"), "{reason}");

    // A new worker takes the network away before it starts anything.
    drop(worker);
    let mut worker = connect(PROTOCOL_VERSION).await;
    worker
        .follow_with(other, Wanted::Running, Status::Running, NetworkKind::Proxy)
        .await;
    let known = |machine: &Value| machine["unknownNetworks"] == 0;
    alex.wait_for(&settings, known).await;
    done(alex.patch(&path, json!({ "running": true })).await).await;
    worker
        .follow_with(id, Wanted::Running, Status::Running, NetworkKind::Proxy)
        .await;
    assert_eq!(state("running").await["network"], "proxy");
    assert_eq!(alex.json(&settings).await["stillNormal"], 0);
}

/// It doesn't know everyone's share, the size of daemons or that a sandbox replaces another one.
#[tokio::test]
async fn the_oldest_worker_gets_nothing_that_it_does_not_know() {
    let (_database, server, alex) = set_up().await;
    let host = add_host(&alex, "Old laptop").await;
    let code = create_code(&alex, &host).await;
    let key = SigningKey::from_bytes(&[1; 32]);
    let mut worker = FakeWorker::connect(&server).await;
    let mut hello = worker.hello(&key, &code);
    hello.protocol_version = OLDEST_WORKER;
    hello.backends = vec![Backend {
        name: "docker".into(),
        label: "Docker".into(),
        systems: vec!["linux".into()],
        containers: true,
        least_memory_mb: 64,
        ..Default::default()
    }];
    let backends = hello.backends.clone();
    worker.introduce(hello).await.unwrap();
    let settings = add_machine(&alex, &host, "Linux", "linux").await;
    let sandboxes =
        json!({ "backend": "docker", "image": "test", "cpuMillis": 500, "memoryMb": 128 });
    let change = json!({
        "sandboxes": sandboxes, "network": { "network": "proxy" }, "shares": shares(2, 1)
    });
    done(alex.patch(&settings, change).await).await;
    set_access(&alex, &settings, &person(&alex, "alex").await, true).await;
    let machine = format!("/machines/{}", settings.rsplit('/').next().unwrap());
    let state = async |sandbox: &str, expected: &str| {
        let path = format!("/sandboxes/{sandbox}");
        alex.wait_for(&path, |sandbox| sandbox["state"] == expected)
            .await
    };
    let id = |made: Value| made["id"].as_str().unwrap().to_owned();

    // The server keeps to shares by itself.
    let set_up = alex.post(&format!("{machine}/set-up"), Value::Null).await;
    let personal = id(done(set_up).await);
    worker
        .follow(&personal, Wanted::Running, Status::Running)
        .await;
    state(&personal, "running").await;
    let list = format!("{machine}/sandboxes");
    let second = add(&alex, &list, json!({ "name": "Second" })).await;
    let second = second.rsplit('/').next().unwrap();
    state(second, "stopped").await;
    let start = json!({ "running": true });
    let start = alex.patch(&format!("/sandboxes/{second}"), start).await;
    let reason = refused(start, StatusCode::CONFLICT).await;
    assert!(reason.contains("your running sandbox limit"), "{reason}");
    let third = alex.post(&list, json!({ "name": "Third" })).await;
    let reason = refused(third, StatusCode::CONFLICT).await;
    assert!(reason.contains("your sandbox limit"), "{reason}");

    // It would delete a sandbox and then have no room for the next one.
    let storage = |most: Option<u32>| json!({ "limits": { "maxStorageMb": most } });
    let reset = format!("/sandboxes/{personal}/reset");
    let nothing = json!({ "sessions": [] });
    done(alex.patch(&settings, storage(Some(0))).await).await;
    let refusal = alex.post(&reset, nothing.clone()).await;
    let reason = refused(refusal, StatusCode::CONFLICT).await;
    assert!(reason.contains("storage limit"), "{reason}");
    assert!(reason.contains("updated the worker"), "{reason}");
    state(&personal, "running").await;
    done(alex.patch(&settings, storage(None)).await).await;
    // One more than Alex may have is no problem.
    done(
        alex.patch(&settings, json!({ "shares": shares(1, 1) }))
            .await,
    )
    .await;
    let new = id(done(alex.post(&reset, nothing).await).await);
    worker
        .follow(&personal, Wanted::Deleted, Status::Gone)
        .await;
    worker.follow(&new, Wanted::Running, Status::Running).await;
    state(&new, "running").await;

    // Its daemons would keep their size.
    let size = json!({ "agents": { "agentCpuMillis": 2000, "agentMemoryMb": 2048 } });
    let refusal = alex.patch(&host, size.clone()).await;
    let reason = refused(refusal, StatusCode::CONFLICT).await;
    assert!(reason.contains("Update it first"), "{reason}");
    assert_eq!(alex.json(&host).await["agentMemoryMb"], 1024);
    let mut worker = FakeWorker::connect(&server).await;
    let mut hello = worker.hello(&key, "");
    hello.backends = backends;
    worker.introduce(hello).await.unwrap();
    done(alex.patch(&host, size).await).await;
    assert_eq!(alex.json(&host).await["agentMemoryMb"], 2048);
}

#[tokio::test]
async fn silent_host_goes_offline_and_returns() {
    let (_database, server, alex) = set_up().await;
    let (page, _host, worker) = running_host(&server, &alex, "Sleepy", &[]).await;
    // Frozen, so the connection stays open without anything arriving.
    signal(&worker, "-STOP").await;
    let frozen = Instant::now();
    alex.wait_until_online(&page, false).await;
    assert!(frozen.elapsed() < Duration::from_secs(30));
    signal(&worker, "-CONT").await;
    alex.wait_until_online(&page, true).await;
}

#[tokio::test]
async fn host_returns_after_the_server_restarts() {
    let (database, server, alex) = set_up().await;
    let (page, _host, _worker) = running_host(&server, &alex, "Tower", &[]).await;
    let address = server.url.strip_prefix("http://").unwrap().to_owned();
    server.stop().await;

    let mut again = command(&database.url());
    again.env("SWARM_LISTEN", address);
    let server = Server::run(again).await;
    server.wait_for_ready(200).await;
    alex.wait_until_online(&page, true).await;
}

#[tokio::test]
async fn host_can_join_again_after_losing_its_key() {
    let (_database, server, alex) = set_up().await;
    let (page, _host, _old) = running_host(&server, &alex, "Reinstalled", &[]).await;
    let code = create_code(&alex, &page).await;
    let new = TestHost::new();
    assert!(new.join(&server.url, &code, &[]).await.status.success());
    let mut worker = new.run();
    // The old worker's key no longer works, so stopping the new one shows.
    tokio::time::sleep(Duration::from_secs(7)).await;
    alex.wait_until_online(&page, true).await;
    worker.kill().await.unwrap();
    alex.wait_until_online(&page, false).await;
}

#[tokio::test]
async fn hosts_and_machines_are_managed_in_web_settings() {
    let (database, _server, alex) = set_up().await;
    let host = add_host(&alex, "  Home   server ").await;
    let machines = format!("{host}/machines");
    add_machine(&alex, &host, "Linux containers", "linux").await;
    let machine = add_machine(&alex, &host, "Windows VMs", "windows").await;
    let listed = alex.json("/hosts").await;
    assert_eq!(listed[0]["name"], "Home server");
    assert_eq!(listed[0]["machines"][1]["name"], "Windows VMs");

    let long = "x".repeat(61);
    for (name, reason) in [
        (
            "linux CONTAINERS",
            "already a machine called linux CONTAINERS",
        ),
        ("  ", "Enter a name"),
        (long.as_str(), "at most 60"),
        ("a\u{7}b", "control characters"),
    ] {
        let body = json!({ "name": name, "system": "linux" });
        let response = alex.post(&machines, body).await;
        let given = refused(response, StatusCode::UNPROCESSABLE_ENTITY).await;
        assert!(given.contains(reason), "{given}");
    }
    let body = json!({ "name": "Other", "system": "plan9" });
    refused(
        alex.post(&machines, body).await,
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
    let body = json!({ "name": "HOME server" });
    refused(
        alex.post("/hosts", body).await,
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;

    let describe =
        |name: &str, system: &str| json!({ "description": { "name": name, "system": system } });
    let taken = alex
        .patch(&machine, describe("linux containers", "windows"))
        .await;
    refused(taken, StatusCode::UNPROCESSABLE_ENTITY).await;
    let renamed = describe("Mac VMs", "macos");
    done(alex.patch(&machine, renamed.clone()).await).await;
    assert_eq!(alex.json(&machine).await["system"], "macos");
    done(alex.delete(&machine).await).await;
    refused(
        alex.patch(&machine, renamed.clone()).await,
        StatusCode::NOT_FOUND,
    )
    .await;

    done(alex.patch(&host, json!({ "name": "Basement" })).await).await;
    done(alex.delete(&host).await).await;
    refused(alex.get(&host).await, StatusCode::NOT_FOUND).await;
    assert_eq!(database.count("machines").await, "0");

    let events = audit(&alex).await;
    let expected = [
        ["alex", "Added a host", "Home server", ""],
        [
            "alex",
            "Added a machine",
            "Linux containers",
            "Linux on Home server",
        ],
        [
            "alex",
            "Added a machine",
            "Windows VMs",
            "Windows on Home server",
        ],
        [
            "alex",
            "Changed a machine",
            "Mac VMs",
            "macOS. Was Windows VMs, Windows",
        ],
        ["alex", "Removed a machine", "Mac VMs", ""],
        ["alex", "Renamed a host", "Basement", "Was Home server"],
        [
            "alex",
            "Removed a host",
            "Basement",
            "Its machines: Linux containers",
        ],
    ];
    assert_eq!(events[2..], expected);
}

#[tokio::test]
async fn only_administrators_manage_hosts() {
    let (database, server, alex) = set_up().await;
    let host = add_host(&alex, "Home server").await;
    let machine = add_machine(&alex, &host, "Linux containers", "linux").await;
    let stranger = Browser::new(&server, "");
    let routes = [
        (Method::GET, "/hosts".to_owned()),
        (Method::POST, "/hosts".into()),
        (Method::GET, host.clone()),
        (Method::PATCH, host.clone()),
        (Method::DELETE, host.clone()),
        (Method::POST, format!("{host}/code")),
        (Method::POST, format!("{host}/revoke")),
        (Method::POST, format!("{host}/machines")),
        (Method::GET, machine.clone()),
        (Method::PATCH, machine.clone()),
        (Method::DELETE, machine.clone()),
    ];
    database.run("UPDATE users SET administrator = false").await;
    let before = database.count("audit_events").await;
    for (method, path) in routes {
        let body = json!({ "name": "Mine", "system": "linux", "draining": true });
        let response = stranger.send(method.clone(), &path, body.clone()).await;
        refused(response, StatusCode::UNAUTHORIZED).await;
        let response = alex.send(method, &path, body).await;
        refused(response, StatusCode::FORBIDDEN).await;
    }
    assert_eq!(database.count("audit_events").await, before);
}

#[tokio::test]
async fn removed_host_is_disconnected() {
    let (_database, server, alex) = set_up().await;
    let page = add_host(&alex, "Sold").await;
    let code = create_code(&alex, &page).await;
    let key = SigningKey::from_bytes(&[1; 32]);
    let mut worker = FakeWorker::connect(&server).await;
    let hello = worker.hello(&key, &code);
    assert_eq!(worker.introduce(hello).await, Ok(()));
    done(alex.delete(&page).await).await;
    let told = worker.receive().await;
    assert!(matches!(told, Some(server_message::Body::Rejected(_))));
    assert!(worker.receive().await.is_none());
    let mut worker = FakeWorker::connect(&server).await;
    let hello = worker.hello(&key, "");
    assert_eq!(worker.introduce(hello).await, Err(Reason::Removed));

    // Once it joined again, it can delete what is left of that, but nothing that
    // belongs to another host or perhaps to another server.
    let again = add_host(&alex, "Again").await;
    let code = create_code(&alex, &again).await;
    let mut worker = FakeWorker::connect(&server).await;
    let mut hello = worker.hello(&SigningKey::from_bytes(&[2; 32]), &code);
    let id = |path: &str| path.rsplit('/').next().unwrap().to_owned();
    let other = add_host(&alex, "Other").await;
    let unknown = uuid::Uuid::new_v4().to_string();
    hello.earlier_host_ids = vec![id(&page), id(&other), unknown, "nonsense".into()];
    worker.send(worker_message::Body::Hello(hello)).await;
    let Some(server_message::Body::Welcome(welcome)) = worker.receive().await else {
        panic!("not welcome");
    };
    assert_eq!(welcome.removed_host_ids, [id(&page)]);
}

#[tokio::test]
async fn workers_connect_over_https_with_a_private_authority() {
    let folder = tempfile::tempdir().unwrap();
    let path = |name: &str| folder.path().join(name).to_str().unwrap().to_owned();
    let certificate = rcgen::generate_simple_self_signed(["localhost".to_owned()]).unwrap();
    fs::write(path("cert.pem"), certificate.cert.pem()).unwrap();
    fs::write(path("key.pem"), certificate.signing_key.serialize_pem()).unwrap();

    let database = TestDatabase::new().await;
    let mut https = command(&database.url());
    https
        .env("SWARM_URL", "https://localhost")
        .env("SWARM_TLS_CERT", path("cert.pem"))
        .env("SWARM_TLS_KEY", path("key.pem"));
    let server = Server::run(https).await;
    server.wait_for_line("database is ready").await;
    let url = server.url.replace("http://127.0.0.1", "https://localhost");

    let host = TestHost::new();
    let output = host.join(&url, "code", &[]).await;
    assert!(text(&output).contains("certificate"), "{}", text(&output));
    // Trusted now, so the server gets to judge the code.
    let trust = ["--ca-file", &path("cert.pem")];
    let output = host.join(&url, "code", &trust).await;
    assert!(text(&output).contains("wrong, used or expired"));

    for address in ["http://swarm.example", "http://192.168.1.20:8080"] {
        let output = host.join(address, "code", &[]).await;
        assert!(text(&output).contains("use https://"));
    }
}
