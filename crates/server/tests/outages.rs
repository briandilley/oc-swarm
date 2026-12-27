mod support;

use std::time::Duration;

use ed25519_dalek::SigningKey;
use reqwest::StatusCode;
use support::{
    PATIENCE, Server,
    browser::{Browser, add_machine, audit, redirect, set_access, set_up},
    command,
    worker::{FakeWorker, TestHost, add_host, create_code},
};
use swarm_protocol::v1::{rejected::Reason, server_message};
use tokio::time::{Instant, sleep, timeout};

async fn joined(server: &Server, alex: &Browser, page: &str) -> TestHost {
    let host = TestHost::new();
    let code = create_code(alex, page).await;
    assert!(host.join(&server.url, &code, &[]).await.status.success());
    host
}

async fn set_limit(alex: &Browser, host: &str, seconds: &str) -> StatusCode {
    let form = [("seconds", seconds)];
    let response = alex.post(&format!("{host}/outage-limit"), &form).await;
    response.status()
}

#[tokio::test]
async fn draining_a_host_or_a_machine() {
    let (_database, server, alex) = set_up().await;
    let host = add_host(&alex, "Home server").await;
    let worker = joined(&server, &alex, &host).await;
    let _worker = worker.run();
    alex.wait_for(&host, "Online").await;
    let linux = add_machine(&alex, &host, "Linux containers", "linux").await;
    let windows = add_machine(&alex, &host, "Windows VMs", "windows").await;
    for machine in [&linux, &windows] {
        set_access(&alex, machine, "alex", true).await;
    }
    let states = async || {
        let list: serde_json::Value =
            serde_json::from_str(&alex.text("/api/machines").await).unwrap();
        [0, 1].map(|n| list[n]["state"].as_str().unwrap().to_owned())
    };
    let drain = async |path: &str, draining: &str| {
        let form = [("draining", draining)];
        let done = alex.post(&format!("{path}/drain"), &form).await;
        assert_eq!(redirect(&done), path);
    };
    assert_eq!(states().await, ["online", "online"]);
    drain(&linux, "true").await;
    assert_eq!(states().await, ["draining", "online"]);
    drain(&host, "true").await;
    drain(&host, "true").await;
    assert_eq!(states().await, ["draining", "draining"]);
    // The machine's own setting is separate from its host's.
    assert!(alex.text(&windows).await.contains("Start draining"));
    drain(&host, "false").await;
    assert_eq!(states().await, ["draining", "online"]);
    drain(&linux, "false").await;
    assert_eq!(states().await, ["online", "online"]);

    let events = audit(&alex).await;
    let drained: Vec<_> = events
        .iter()
        .filter(|event| event[1].contains("drain"))
        .map(|event| (event[1].as_str(), event[2].as_str()))
        .collect();
    let expected = [
        ("Started draining a machine", "Linux containers"),
        ("Started draining a host", "Home server"),
        ("Stopped draining a host", "Home server"),
        ("Stopped draining a machine", "Linux containers"),
    ];
    assert_eq!(drained, expected);
}

#[tokio::test]
async fn revoked_host_locks_at_once_and_needs_a_new_code_and_key() {
    let (_database, server, alex) = set_up().await;
    let host = add_host(&alex, "Laptop").await;
    let lost = joined(&server, &alex, &host).await;
    let (_worker, log) = lost.run_logged();
    log.wait_for_line("unlocked").await;
    let unused_code = create_code(&alex, &host).await;

    let revoked = Instant::now();
    alex.post(&format!("{host}/revoke"), &[]).await;
    log.wait_for_line(" locked").await;
    assert!(revoked.elapsed() < Duration::from_secs(2));
    assert!(alex.text(&host).await.contains("Revoked"));
    // It isn't let back in, and earlier codes no longer work.
    log.clear();
    let output = lost.command().arg("run").kill_on_drop(true).spawn();
    sleep(Duration::from_secs(2)).await;
    drop(output);
    assert!(alex.text(&host).await.contains("Revoked"));
    let output = TestHost::new().join(&server.url, &unused_code, &[]).await;
    assert!(!output.status.success());

    let _replacement = joined(&server, &alex, &host).await;
    assert!(!alex.text(&host).await.contains("Revoked"));
    let events = audit(&alex).await;
    assert!(
        events
            .iter()
            .any(|event| event[..3] == ["alex", "Revoked a host", "Laptop"])
    );
}

#[tokio::test]
async fn revoked_key_cannot_use_a_new_code() {
    let (_database, server, alex) = set_up().await;
    let host = add_host(&alex, "Laptop").await;
    let key = SigningKey::from_bytes(&[1; 32]);
    let introduce = async |key: &SigningKey, code: &str| {
        let mut worker = FakeWorker::connect(&server).await;
        let hello = worker.hello(key, code);
        let answer = worker.introduce(hello).await;
        (answer, worker)
    };
    let code = create_code(&alex, &host).await;
    let (answer, mut worker) = introduce(&key, &code).await;
    assert_eq!(answer, Ok(()));
    alex.post(&format!("{host}/revoke"), &[]).await;
    let Some(server_message::Body::Rejected(rejected)) = worker.receive().await else {
        panic!("not told about being revoked");
    };
    assert_eq!(rejected.reason(), Reason::UnknownHost);

    let code = create_code(&alex, &host).await;
    let (answer, _) = introduce(&key, &code).await;
    assert_eq!(answer, Err(Reason::KeyRetired));
    let new = SigningKey::from_bytes(&[2; 32]);
    let (answer, _worker) = introduce(&new, &code).await;
    assert_eq!(answer, Ok(()));

    // Removing the host retires its key as well.
    alex.post(&format!("{host}/remove"), &[]).await;
    let host = add_host(&alex, "Another").await;
    let code = create_code(&alex, &host).await;
    let (answer, _) = introduce(&new, &code).await;
    assert_eq!(answer, Err(Reason::KeyRetired));
}

#[tokio::test]
async fn host_locks_after_its_outage_limit_until_authorized_again() {
    let (database, server, alex) = set_up().await;
    let short = add_host(&alex, "Short").await;
    let long = add_host(&alex, "Long").await;
    assert_eq!(set_limit(&alex, &short, "10").await, StatusCode::SEE_OTHER);
    let short_host = joined(&server, &alex, &short).await;
    let long_host = joined(&server, &alex, &long).await;
    let (_short_worker, short_log) = short_host.run_logged();
    let (_long_worker, long_log) = long_host.run_logged();
    short_log.wait_for_line("unlocked").await;
    long_log.wait_for_line("unlocked").await;

    let address = server.url.strip_prefix("http://").unwrap().to_owned();
    server.stop().await;
    let stopped = Instant::now();
    short_log.wait_for_line(" locked").await;
    // The last check was up to one heartbeat before the server stopped.
    let locked_after = stopped.elapsed().as_secs_f64();
    assert!((4.0..11.0).contains(&locked_after), "{locked_after}");

    // Starting again doesn't unlock it. Only the server can.
    let (mut restarted, restarted_log) = short_host.run_logged();
    restarted_log.wait_for_line("connecting again").await;
    assert!(!restarted_log.text().contains("unlocked"));
    restarted.kill().await.unwrap();

    short_log.clear();
    let mut again = command(&database.url());
    again.env("SWARM_LISTEN", address);
    let server = Server::run(again).await;
    server.wait_for_ready(200).await;
    let unlocked = timeout(PATIENCE * 2, async {
        while !short_log.text().contains("unlocked") {
            sleep(Duration::from_millis(50)).await;
        }
    });
    unlocked.await.expect("never unlocked");
    // The default limit of a minute rode out the whole outage.
    assert!(!long_log.text().contains(" locked"));
}

#[tokio::test]
async fn new_outage_limit_reaches_a_connected_host() {
    let (_database, server, alex) = set_up().await;
    let host = add_host(&alex, "Home server").await;
    assert!(alex.text(&host).await.contains("60 seconds"));
    let worker = joined(&server, &alex, &host).await;
    let (_worker, log) = worker.run_logged();
    log.wait_for_line("unlocked").await;
    for wrong in ["", "9", "86401", "-60", "soon"] {
        let status = set_limit(&alex, &host, wrong).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{wrong}");
    }
    set_limit(&alex, &host, "10").await;
    set_limit(&alex, &host, "10").await;
    let page = alex.text(&host).await;
    assert!(page.contains("10 seconds") && page.contains("can take that long to apply"));
    // Long enough for a heartbeat to bring the new limit.
    sleep(Duration::from_secs(6)).await;
    server.stop().await;
    log.wait_for_line(" locked").await;
}

#[tokio::test]
async fn outage_limit_changes_are_audited() {
    let (_database, _server, alex) = set_up().await;
    let host = add_host(&alex, "Home server").await;
    set_limit(&alex, &host, "300").await;
    let events = audit(&alex).await;
    let change = "Changed a host's outage limit";
    let expected = ["alex", change, "Home server", "300 seconds. Was 60 seconds"];
    assert_eq!(events.last().unwrap(), &expected);
}
