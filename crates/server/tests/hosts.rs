mod support;

use std::{fs, os::unix::fs::PermissionsExt, time::Duration};

use ed25519_dalek::SigningKey;
use reqwest::StatusCode;
use support::{
    Server, TestDatabase,
    browser::{Browser, audit, redirect, set_up},
    command,
    worker::{FakeWorker, TestHost, add_host, create_code, running_host, signal},
};
use swarm_protocol::v1::{rejected::Reason, server_message};
use tokio::{process::Command, time::Instant};

fn text(output: &std::process::Output) -> String {
    String::from_utf8([&*output.stdout, &*output.stderr].concat()).unwrap()
}

#[tokio::test]
async fn host_joins_with_a_code_and_shows_its_status() {
    let (database, server, alex) = set_up().await;
    let page = add_host(&alex, "Home server").await;
    assert!(alex.text(&page).await.contains("Not joined yet"));

    let expired = create_code(&alex, &page).await;
    database
        .run("UPDATE host_codes SET expires_at = expires_at - interval '1 hour'")
        .await;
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
    let shown = alex.wait_for(&page, "Online").await;
    assert!(shown.contains(std::env::consts::ARCH) && shown.contains("0.1.0"));
    let open = Command::new("lsof")
        .args(["-nP", "-a", "-iTCP", "-sTCP:LISTEN", "-p"])
        .arg(worker.id().unwrap().to_string())
        .output()
        .await
        .expect("this test needs lsof");
    assert!(open.stdout.is_empty(), "the worker is listening");

    worker.kill().await.unwrap();
    alex.wait_for(&page, "Offline").await;
    assert!(alex.text("/hosts").await.contains("Offline"));
    let _worker = host.run();
    alex.wait_for(&page, "Online").await;

    let events = audit(&alex).await;
    let hosts: Vec<_> = events.iter().filter(|e| e[1].contains("ost")).collect();
    let refused = "The code was wrong, used or expired";
    let expected = [
        ["alex", "Added a host", "Home server", ""],
        ["alex", "Created a code for a host", "Home server", ""],
        ["alex", "Created a code for a host", "Home server", ""],
        ["alex", "Created a code for a host", "Home server", ""],
        ["Not signed in", "Host refused", "", refused],
        ["Not signed in", "Host refused", "", refused],
        ["Not signed in", "Host refused", "", refused],
        ["Not signed in", "Host joined", "Home server", ""],
        ["Not signed in", "Host refused", "", refused],
    ];
    assert_eq!(hosts, expected.iter().collect::<Vec<_>>());
    assert!(!alex.text("/audit").await.contains(&code));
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
    alex.wait_for(&page, "Online").await;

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
    assert!(alex.text(&page).await.contains("Online"));
    let mut again = FakeWorker::connect(&server).await;
    let hello = again.hello(&key, "");
    assert_eq!(again.introduce(hello).await, Ok(()));
    assert!(worker.receive().await.is_none());
    assert!(alex.text(&page).await.contains("Online"));
}

#[tokio::test]
async fn incompatible_versions_are_explained() {
    let (_database, server, alex) = set_up().await;
    let page = add_host(&alex, "Old laptop").await;
    let code = create_code(&alex, &page).await;
    let key = SigningKey::from_bytes(&[1; 32]);

    let mut worker = FakeWorker::connect(&server).await;
    let mut hello = worker.hello(&key, &code);
    hello.protocol_version = 0;
    let answer = worker.introduce(hello).await;
    assert_eq!(answer, Err(Reason::ProtocolVersion));

    // The code wasn't used up, so an updated worker can join.
    let mut worker = FakeWorker::connect(&server).await;
    let hello = worker.hello(&key, &code);
    assert_eq!(worker.introduce(hello).await, Ok(()));
    drop(worker);
    alex.wait_for(&page, "Offline").await;

    let mut worker = FakeWorker::connect(&server).await;
    let mut hello = worker.hello(&key, "");
    hello.protocol_version = 2;
    let answer = worker.introduce(hello).await;
    assert_eq!(answer, Err(Reason::ProtocolVersion));
    alex.wait_for(&page, "Needs an update").await;
}

#[tokio::test]
async fn silent_host_goes_offline_and_returns() {
    let (_database, server, alex) = set_up().await;
    let (page, _host, worker) = running_host(&server, &alex, "Sleepy").await;
    // Frozen, so the connection stays open without anything arriving.
    signal(&worker, "-STOP").await;
    let frozen = Instant::now();
    alex.wait_for(&page, "Offline").await;
    assert!(frozen.elapsed() < Duration::from_secs(30));
    signal(&worker, "-CONT").await;
    alex.wait_for(&page, "Online").await;
}

#[tokio::test]
async fn host_returns_after_the_server_restarts() {
    let (database, server, alex) = set_up().await;
    let (page, _host, _worker) = running_host(&server, &alex, "Tower").await;
    let address = server.url.strip_prefix("http://").unwrap().to_owned();
    server.stop().await;

    let mut again = command(&database.url());
    again.env("SWARM_LISTEN", address);
    let server = Server::run(again).await;
    server.wait_for_ready(200).await;
    alex.wait_for(&page, "Online").await;
}

#[tokio::test]
async fn host_can_join_again_after_losing_its_key() {
    let (_database, server, alex) = set_up().await;
    let (page, _host, _old) = running_host(&server, &alex, "Reinstalled").await;
    let code = create_code(&alex, &page).await;
    let new = TestHost::new();
    assert!(new.join(&server.url, &code, &[]).await.status.success());
    let mut worker = new.run();
    // The old worker's key no longer works, so stopping the new one shows.
    tokio::time::sleep(Duration::from_secs(7)).await;
    alex.wait_for(&page, "Online").await;
    worker.kill().await.unwrap();
    alex.wait_for(&page, "Offline").await;
}

#[tokio::test]
async fn hosts_and_machines_are_managed_in_web_settings() {
    let (database, server, alex) = set_up().await;
    let page = add_host(&alex, "  Home   server ").await;
    let machines = format!("{page}/machines");
    let add = async |name: &str, system: &str| {
        let form = [("name", name), ("system", system)];
        alex.post(&machines, &form).await
    };
    assert_eq!(redirect(&add("Linux containers", "linux").await), page);
    assert_eq!(redirect(&add("Windows VMs", "windows").await), page);
    assert!(
        alex.text("/hosts")
            .await
            .contains("Linux containers, Windows VMs")
    );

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
        let response = add(name, "linux").await;
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert!(response.text().await.unwrap().contains(reason), "{name}");
    }
    let unknown = add("Other", "plan9").await;
    assert_eq!(unknown.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let duplicate = alex.post("/hosts", &[("name", "HOME server")]).await;
    assert_eq!(duplicate.status(), StatusCode::UNPROCESSABLE_ENTITY);

    let id = database
        .text("SELECT id::text FROM machines WHERE system = 'windows'")
        .await;
    let machine = format!("{machines}/{id}");
    let taken = [("name", "linux containers"), ("system", "windows")];
    let response = alex.post(&machine, &taken).await;
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let form = [("name", "Mac VMs"), ("system", "macos")];
    assert_eq!(redirect(&alex.post(&machine, &form).await), machine);
    alex.post(&format!("{machine}/remove"), &[]).await;
    let missing = alex.post(&machine, &form).await;
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);

    alex.post(&page, &[("name", "Basement")]).await;
    alex.post(&format!("{page}/remove"), &[]).await;
    assert_eq!(alex.get(&page).await.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        database.text("SELECT count(*)::text FROM machines").await,
        "0"
    );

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
            "And its machines: Linux containers",
        ],
    ];
    assert_eq!(events[2..], expected);

    // Only administrators can do any of this.
    let stranger = Browser::new(&server, "");
    assert_eq!(redirect(&stranger.get("/hosts").await), "/sign-in");
    database.run("UPDATE users SET administrator = false").await;
    assert_eq!(alex.get("/hosts").await.status(), StatusCode::FORBIDDEN);
    assert_eq!(alex.get(&page).await.status(), StatusCode::FORBIDDEN);
    for path in [
        "/hosts",
        &page,
        &format!("{page}/remove"),
        &format!("{page}/code"),
        &machines,
        &machine,
        &format!("{machine}/remove"),
    ] {
        let response = alex.post(path, &form).await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN, "{path}");
    }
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
    alex.post(&format!("{page}/remove"), &[]).await;
    let told = worker.receive().await;
    assert!(matches!(told, Some(server_message::Body::Rejected(_))));
    assert!(worker.receive().await.is_none());
    let mut worker = FakeWorker::connect(&server).await;
    let hello = worker.hello(&key, "");
    assert_eq!(worker.introduce(hello).await, Err(Reason::UnknownHost));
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
