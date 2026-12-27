mod support;

use std::time::Duration;

use ed25519_dalek::SigningKey;
use reqwest::StatusCode;
use serde_json::{Value, json};
use support::{
    PATIENCE, Server, TestDatabase,
    browser::{Browser, add_machine, audit, done, person, refused, set_access, set_up, set_up_on},
    command,
    link::Link,
    worker::{FakeWorker, TestHost, add_host, create_code},
};
use swarm_protocol::v1::{
    Backend, Backends, ClaudeCode, Heartbeat, rejected::Reason, server_message, worker_message,
};
use tokio::time::{Instant, sleep, timeout};

async fn joined(server: &Server, alex: &Browser, page: &str) -> TestHost {
    let host = TestHost::new();
    let code = create_code(alex, page).await;
    assert!(host.join(&server.url, &code, &[]).await.status.success());
    host
}

async fn set_limit(alex: &Browser, host: &str, seconds: i64) {
    done(
        alex.patch(host, json!({ "outageLimitSeconds": seconds }))
            .await,
    )
    .await;
}

async fn is_revoked(alex: &Browser, host: &str) -> bool {
    alex.json(host).await["revoked"] == true
}

#[tokio::test]
async fn draining_a_host_or_a_machine() {
    let (_database, server, alex) = set_up().await;
    let host = add_host(&alex, "Home server").await;
    let worker = joined(&server, &alex, &host).await;
    let mut running = worker.run();
    alex.wait_until_online(&host, true).await;
    let linux = add_machine(&alex, &host, "Linux containers", "linux").await;
    let windows = add_machine(&alex, &host, "Windows VMs", "windows").await;
    let me = person(&alex, "alex").await;
    for machine in [&linux, &windows] {
        set_access(&alex, machine, &me, true).await;
    }
    let states = async || {
        let list = alex.json("/machines").await;
        [0, 1].map(|n| list[n]["state"].as_str().unwrap().to_owned())
    };
    let drain = async |path: &str, draining: bool| {
        done(alex.patch(path, json!({ "draining": draining })).await).await;
    };
    assert_eq!(states().await, ["online", "online"]);
    running.kill().await.unwrap();
    alex.wait_until_online(&host, false).await;
    assert_eq!(states().await, ["offline", "offline"]);
    let _running = worker.run();
    alex.wait_until_online(&host, true).await;
    drain(&linux, true).await;
    assert_eq!(states().await, ["draining", "online"]);
    drain(&host, true).await;
    drain(&host, true).await;
    assert_eq!(states().await, ["draining", "draining"]);
    // The machine's own setting is separate from its host's.
    let settings = alex.json(&windows).await;
    assert_eq!(settings["draining"], false);
    assert_eq!(settings["hostDraining"], true);
    drain(&host, false).await;
    assert_eq!(states().await, ["draining", "online"]);
    drain(&linux, false).await;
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
    let (mut worker, log) = lost.run_logged();
    log.wait_for_line("unlocked").await;
    let unused_code = create_code(&alex, &host).await;

    let revoked = Instant::now();
    done(alex.post(&format!("{host}/revoke"), Value::Null).await).await;
    log.wait_for_line(" locked").await;
    assert!(revoked.elapsed() < Duration::from_secs(2));
    assert!(is_revoked(&alex, &host).await);
    // It isn't let back in, and earlier codes no longer work.
    worker.kill().await.unwrap();
    let output = lost.command().arg("run").kill_on_drop(true).spawn();
    sleep(Duration::from_secs(2)).await;
    drop(output);
    assert!(is_revoked(&alex, &host).await);
    let output = TestHost::new().join(&server.url, &unused_code, &[]).await;
    assert!(!output.status.success());

    let _replacement = joined(&server, &alex, &host).await;
    assert!(!is_revoked(&alex, &host).await);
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
    done(alex.post(&format!("{host}/revoke"), Value::Null).await).await;
    let Some(server_message::Body::Rejected(rejected)) = worker.receive().await else {
        panic!("not told about being revoked");
    };
    assert_eq!(rejected.reason(), Reason::KeyRetired);

    let code = create_code(&alex, &host).await;
    let (answer, _) = introduce(&key, &code).await;
    assert_eq!(answer, Err(Reason::KeyRetired));
    let new = SigningKey::from_bytes(&[2; 32]);
    let (answer, _worker) = introduce(&new, &code).await;
    assert_eq!(answer, Ok(()));

    // Removing the host retires its key as well.
    done(alex.delete(&host).await).await;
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
    set_limit(&alex, &short, 10).await;
    let short_host = joined(&server, &alex, &short).await;
    let long_host = joined(&server, &alex, &long).await;
    let (mut short_worker, short_log) = short_host.run_logged();
    let (mut long_worker, long_log) = long_host.run_logged();
    short_log.wait_for_line("unlocked").await;
    long_log.wait_for_line("unlocked").await;

    let address = server.url.strip_prefix("http://").unwrap().to_owned();
    server.stop().await;
    let stopped = Instant::now();
    short_log.wait_for_line(" locked").await;
    // The last check was up to one heartbeat before the server stopped.
    let locked_after = stopped.elapsed().as_secs_f64();
    assert!((4.0..11.0).contains(&locked_after), "{locked_after}");

    // Starting again within the limit changes nothing.
    long_worker.kill().await.unwrap();
    let (_long_worker, long_log) = long_host.run_logged();
    long_log.wait_for_line("unlocked").await;

    // Starting again doesn't unlock it. Only the server can.
    short_worker.kill().await.unwrap();
    let (_short_worker, short_log) = short_host.run_logged();
    short_log.wait_for_line("connecting again").await;
    assert!(!short_log.text().contains("unlocked"));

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
    assert_eq!(alex.json(&host).await["outageLimitSeconds"], 60);
    let worker = joined(&server, &alex, &host).await;
    let (_worker, log) = worker.run_logged();
    log.wait_for_line("unlocked").await;
    for wrong in [json!(9), json!(86401), json!(-60), json!("soon")] {
        let response = alex
            .patch(&host, json!({ "outageLimitSeconds": wrong }))
            .await;
        refused(response, StatusCode::UNPROCESSABLE_ENTITY).await;
    }
    set_limit(&alex, &host, 10).await;
    set_limit(&alex, &host, 10).await;
    // Long enough for a heartbeat to bring the new limit.
    sleep(Duration::from_secs(6)).await;
    server.stop().await;
    log.wait_for_line(" locked").await;
}

#[tokio::test]
async fn offline_host_keeps_the_limit_it_last_heard() {
    let (_database, server, alex) = set_up().await;
    let host = add_host(&alex, "Home server").await;
    set_limit(&alex, &host, 3600).await;
    let worker = joined(&server, &alex, &host).await;
    let mut running = worker.run();
    alex.wait_until_online(&host, true).await;
    running.kill().await.unwrap();
    let before = alex.wait_until_online(&host, false).await;
    set_limit(&alex, &host, 10).await;
    done(alex.post(&format!("{host}/revoke"), Value::Null).await).await;
    let after = alex.json(&host).await;
    assert!(before["mayWorkUntil"].is_string());
    assert_eq!(before["mayWorkUntil"], after["mayWorkUntil"]);
}

#[tokio::test]
async fn outage_limit_changes_are_audited() {
    let (_database, _server, alex) = set_up().await;
    let host = add_host(&alex, "Home server").await;
    set_limit(&alex, &host, 300).await;
    let events = audit(&alex).await;
    let change = "Changed a host's outage limit";
    let expected = ["alex", change, "Home server", "300 seconds. Was 60 seconds"];
    assert_eq!(events.last().unwrap(), &expected);
}

/// A host whose worker is this test, on a server that can lose its database.
struct Watched {
    database: TestDatabase,
    link: Link,
    _server: Server,
    alex: Browser,
    host: String,
    worker: FakeWorker,
}

impl Watched {
    async fn new() -> Self {
        let database = TestDatabase::new().await;
        let link = Link::new(true).await;
        let (server, alex) = set_up_on(&database.url_through(&link.address)).await;
        let host = add_host(&alex, "Home server").await;
        let code = create_code(&alex, &host).await;
        let mut worker = FakeWorker::connect(&server).await;
        let hello = worker.hello(&SigningKey::from_bytes(&[7; 32]), &code);
        worker.introduce(hello).await.unwrap();
        let mut new = Self {
            database,
            link,
            _server: server,
            alex,
            host,
            worker,
        };
        new.beat(1).await;
        assert_eq!(new.confirmed().await, 1);
        new
    }

    async fn beat(&mut self, number: u64) {
        let usage = None;
        let heartbeat = Heartbeat { number, usage };
        let body = worker_message::Body::Heartbeat(heartbeat);
        self.worker.send(body).await;
    }

    /// Which heartbeat the server answers next.
    async fn confirmed(&mut self) -> u64 {
        match self.worker.receive().await {
            Some(server_message::Body::Authorized(authorized)) => authorized.heartbeat_number,
            other => panic!("{other:?}"),
        }
    }

    /// Nothing may allow the host to work on while nobody can check that.
    async fn hears_nothing(&mut self, seconds: u64) {
        let heard = timeout(Duration::from_secs(seconds), self.worker.receive()).await;
        assert!(heard.is_err(), "{heard:?}");
    }
}

#[tokio::test]
async fn nothing_a_host_says_gets_lost_while_the_database_is_away() {
    let mut all = Watched::new().await;
    all.link.up.send(false).unwrap();
    for (number, backend) in [(2, "old"), (3, "new")] {
        all.beat(number).await;
        let backend = Backend {
            name: backend.into(),
            ..Default::default()
        };
        let backends = vec![backend];
        let backends = worker_message::Body::Backends(Backends { backends });
        all.worker.send(backends).await;
        let claude = ClaudeCode {
            ready: number == 3,
            ..Default::default()
        };
        let claude = worker_message::Body::ClaudeCode(claude);
        all.worker.send(claude).await;
        // Longer than one try takes.
        all.hears_nothing(4).await;
    }
    all.link.up.send(true).unwrap();
    // Only the newest, over the same connection.
    assert_eq!(all.confirmed().await, 3);
    let saved = async {
        loop {
            let query = "SELECT backends::text || ' ' || claude_ready FROM hosts";
            let saved = all.database.text(query).await;
            if saved.contains("new") && saved.ends_with(" true") {
                return;
            }
            sleep(Duration::from_millis(50)).await;
        }
    };
    timeout(Duration::from_secs(5), saved).await.unwrap();
    all.beat(4).await;
    assert_eq!(all.confirmed().await, 4);
    all.alex.wait_until_online(&all.host, true).await;
}

#[tokio::test]
async fn a_host_that_was_removed_during_an_outage_is_refused_after_it() {
    let mut all = Watched::new().await;
    all.link.up.send(false).unwrap();
    all.beat(2).await;
    let revoke = "UPDATE hosts SET public_key = NULL, revoked = true";
    all.database.run(revoke).await;
    all.hears_nothing(2).await;
    all.link.up.send(true).unwrap();
    let answer = all.worker.receive().await;
    let refused = matches!(answer, Some(server_message::Body::Rejected(_)));
    assert!(refused, "{answer:?}");
}

#[tokio::test]
async fn other_problems_with_the_database_still_end_the_connection() {
    let mut all = Watched::new().await;
    let broken = "ALTER TABLE hosts RENAME last_seen_at TO other";
    all.database.run(broken).await;
    all.beat(2).await;
    assert_eq!(all.worker.receive().await, None);
}

#[tokio::test]
async fn a_host_locks_when_only_the_database_is_away() {
    let database = TestDatabase::new().await;
    let link = Link::new(true).await;
    let (server, alex) = set_up_on(&database.url_through(&link.address)).await;
    let host = add_host(&alex, "Short").await;
    set_limit(&alex, &host, 10).await;
    let worker = joined(&server, &alex, &host).await;
    let (_worker, log) = worker.run_logged();
    log.wait_for_line("unlocked").await;
    alex.wait_until_online(&host, true).await;
    let since = Instant::now();
    link.up.send(false).unwrap();
    log.wait_for_line(" locked").await;
    // The last check was up to one heartbeat before.
    let locked_after = since.elapsed().as_secs_f64();
    assert!((4.0..11.0).contains(&locked_after), "{locked_after}");
    link.up.send(true).unwrap();
    log.clear();
    log.wait_for_line("unlocked").await;
}
