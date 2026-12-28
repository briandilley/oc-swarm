//! A restored server, until an administrator opens it.

mod support;

use std::time::Duration;

use ed25519_dalek::SigningKey;
use reqwest::StatusCode;
use serde_json::{Value, json};
use support::{
    MADE,
    browser::{
        Browser, PASSWORD, add, audit, choice, create_link, done, invite, person, refused,
        set_access, set_up,
    },
    home::{BEFORE_NETWORKS, Home, id},
    worker::{FakeWorker, add_host, create_code},
};
use swarm_protocol::v1::{
    WorkerHello, rejected::Reason, server_message::Body, worker_message::Body::Hello,
};
use tokio::time::{sleep, timeout};

const CLOSED: &str = "closed until an administrator opens it";

async fn open(by: &Browser) {
    done(by.post("/open", Value::Null).await).await;
}

/// How often someone opened the server.
async fn opened(alex: &Browser) -> usize {
    let events = audit(alex).await;
    let is_opening = |event: &&[String; 4]| event[1] == "Opened the server after a restore";
    events.iter().filter(is_opening).count()
}

#[tokio::test]
async fn every_way_in_from_a_backup_ends() {
    let (database, mut server, alex) = set_up().await;
    let (riley_path, riley) = invite(&server, &alex, "riley").await;
    let reset = create_link(&alex, &riley_path).await;
    let invited = add(&alex, "/people", json!({ "username": "sam" })).await;
    let invitation = create_link(&alex, &invited).await;
    let host = add_host(&alex, "Tower").await;
    let code = create_code(&alex, &host).await;
    let status = alex.json("/status").await;
    assert_eq!(status["closed"], false);
    assert_eq!(status["backupMadeAt"], Value::Null);
    refused(
        riley.post("/open", Value::Null).await,
        StatusCode::FORBIDDEN,
    )
    .await;
    open(&alex).await;
    assert_eq!(opened(&alex).await, 0);

    server.process.kill().await.unwrap();
    database.finish_restore().await;
    server.start_again(&database, &[]).await;
    for browser in [&alex, &riley] {
        assert!(!browser.is_signed_in().await);
    }
    let stranger = Browser::new(&server, "Someone");
    for link in [&reset, &invitation] {
        refused(stranger.get(link).await, StatusCode::NOT_FOUND).await;
        let chosen = stranger.post(link, choice("", PASSWORD)).await;
        refused(chosen, StatusCode::NOT_FOUND).await;
    }
    let mut worker = FakeWorker::connect(&server).await;
    let hello = worker.hello(&SigningKey::from_bytes(&[1; 32]), &code);
    assert_eq!(worker.introduce(hello).await, Err(Reason::CodeInvalid));

    // Only who knows the password hears that it isn't about that.
    let wrong = riley.sign_in("riley", "wrong horse battery").await;
    refused(wrong, StatusCode::UNAUTHORIZED).await;
    let right = refused(
        riley.sign_in("riley", PASSWORD).await,
        StatusCode::FORBIDDEN,
    )
    .await;
    assert!(right.contains(CLOSED), "{right}");
    let status = riley.json("/status").await;
    assert_eq!(status["closed"], true);
    assert_eq!(status["backupMadeAt"], Value::Null);
    done(alex.sign_in("alex", PASSWORD).await).await;
    assert_eq!(alex.json("/status").await["backupMadeAt"], MADE);

    // Administrators correct what is back. A new link works, but lets nobody in yet.
    done(alex.delete(&invited).await).await;
    let link = create_link(&alex, &riley_path).await;
    done(riley.post(&link, choice("", PASSWORD)).await).await;
    assert!(!riley.is_signed_in().await);
    refused(riley.get("/machines").await, StatusCode::UNAUTHORIZED).await;
    refused(
        riley.post("/open", Value::Null).await,
        StatusCode::UNAUTHORIZED,
    )
    .await;
    let administrator = json!({ "administrator": true });
    done(alex.patch(&riley_path, administrator).await).await;
    assert!(riley.is_signed_in().await);
    let nobody = json!({ "administrator": false });
    done(alex.patch(&riley_path, nobody).await).await;
    assert!(!riley.is_signed_in().await);

    // Twice at once, and once more.
    let other = Browser::new(&server, "Alex's phone");
    done(other.sign_in("alex", PASSWORD).await).await;
    tokio::join!(open(&alex), open(&other));
    open(&alex).await;
    assert_eq!(opened(&alex).await, 1);
    assert_eq!(alex.json("/status").await["closed"], false);
    assert!(riley.is_signed_in().await);
    done(stranger.sign_in("riley", PASSWORD).await).await;
}

#[tokio::test]
async fn nothing_starts_and_nothing_is_deleted_until_the_server_is_open() {
    let mut home = Home::new().await;
    home.use_image("alpine:3.20").await;
    let (kept, deleted) = (home.create("Kept").await, home.create("Deleted").await);
    for sandbox in [&kept, &deleted] {
        home.wait_until(sandbox, "running").await;
    }
    // Sam was invited after the backup.
    let (sam_path, sam) = invite(&home.server, &home.alex, "sam").await;
    set_access(&home.alex, &home.settings, &sam_path, true).await;
    let sandboxes = format!("{}/sandboxes", home.machine);
    let unknown = add(&sam, &sandboxes, json!({ "name": "Unknown" })).await;
    let unknown = format!("/sandboxes/{}", id(&unknown));
    sam.wait_for(&unknown, |sandbox| sandbox["state"] == "running")
        .await;
    home.kill_worker().await;
    let which = format!("id = '{}'", id(&unknown));
    home.forget("sandboxes", &which).await;
    let forget = "DELETE FROM users WHERE username = 'sam'";
    home.database.run(forget).await;
    done(home.riley.delete(&deleted).await).await;
    home.server.process.kill().await.unwrap();
    home.database.finish_restore().await;
    home.start_server_again().await;
    let alex = &home.alex;
    done(alex.sign_in("alex", PASSWORD).await).await;
    (home.worker, home.worker_files.log) = home.worker_files.run_logged();
    let alex = &home.alex;
    let has_unknown = |host: &Value| host["online"] == true && host["unowned"]["count"] == 1;
    let seen = alex.wait_for(&home.host, has_unknown).await;

    for sandbox in [&kept, &deleted, &unknown] {
        home.wait_until_ended(sandbox).await;
    }
    for path in [&home.host, &home.settings] {
        let reason = refused(alex.delete(path).await, StatusCode::CONFLICT).await;
        assert!(reason.contains(CLOSED), "{reason}");
    }
    let mark = json!({ "mark": seen["unowned"]["mark"] });
    let delete_unowned = format!("{}/delete-unowned", home.host);
    let refusal = alex.post(&delete_unowned, mark.clone()).await;
    refused(refusal, StatusCode::CONFLICT).await;
    // Administrators don't start work either, on a machine that they may use.
    let access = person(alex, "alex").await;
    set_access(alex, &home.settings, &access, true).await;
    let machine = alex.json(&home.machine).await;
    let reason = machine["unavailable"].as_str().unwrap();
    assert!(reason.contains(CLOSED), "{reason}");
    let new = json!({ "name": "New" });
    let terminals = format!("{kept}/terminals");
    let tool = format!("{kept}/logins/npm");
    let claude = format!("/claude-plans/{}/sign-in", id(&kept));
    for path in [
        &sandboxes,
        &terminals,
        "/device/ai-connections",
        &tool,
        "/claude-plans",
        &claude,
        "/chatgpt-plans",
    ] {
        let reason = refused(alex.post(path, new.clone()).await, StatusCode::CONFLICT).await;
        assert!(reason.contains(CLOSED), "{reason}");
    }
    // Hosts hear what they should have again and again.
    sleep(Duration::from_secs(12)).await;
    for sandbox in [&kept, &deleted, &unknown] {
        assert!(home.exists(sandbox).await, "{sandbox}");
        assert!(!home.is_running(sandbox).await, "{sandbox}");
    }

    open(alex).await;
    home.wait_until_removed(&deleted).await;
    done(home.riley.sign_in("riley", PASSWORD).await).await;
    let shown = home.wait_until(&kept, "stopped").await;
    assert!(
        shown.to_string().contains("restored from a backup"),
        "{shown}"
    );
    assert!(!home.is_running(&kept).await);
    done(home.riley.patch(&kept, json!({ "running": true })).await).await;
    home.wait_until(&kept, "running").await;
    assert!(home.exists(&unknown).await);
    done(alex.post(&delete_unowned, mark).await).await;
    home.wait_until_removed(&unknown).await;
}

/// What changed between a backup and restoring it.
#[derive(Clone, Copy, PartialEq)]
enum Since {
    /// The machine got the normal network.
    Opened,
    /// The same, and the backup is from a version without networks.
    Updated,
    /// The normal network was taken away.
    Closed,
}

async fn restore_with_another_network(since: Since) {
    let mut home = Home::with(&[("SWARM_TEST_NETWORK_CHECK", "on")]).await;
    home.use_image("alpine:3.20").await;
    let sandbox = home.create("Tests").await;
    home.wait_until(&sandbox, "running").await;
    let proxy = json!({ "network": { "network": "proxy" } });
    let is = async |home: &Home, network: &str| {
        let is = |one: &Value| one["state"] == "running" && one["network"] == network;
        home.riley.wait_for(&sandbox, is).await;
    };
    let run = async |home: &Home, running: bool| {
        let change = json!({ "running": running });
        done(home.riley.patch(&sandbox, change).await).await;
        let state = if running { "running" } else { "stopped" };
        home.wait_until(&sandbox, state).await;
    };
    let open_machine = async |home: &Home| {
        home.choose_normal_network().await;
        run(home, false).await;
        run(home, true).await;
        is(home, "normal").await;
    };
    if since == Since::Closed {
        open_machine(&home).await;
    }
    home.server.process.kill().await.unwrap();
    let backup = home.database.back_up().await;
    home.start_server_again().await;
    home.alex.wait_until_online(&home.host, true).await;
    if since == Since::Closed {
        done(home.alex.patch(&home.settings, proxy).await).await;
        is(&home, "proxy").await;
    } else {
        open_machine(&home).await;
    }

    home.kill_worker().await;
    home.server.process.kill().await.unwrap();
    if since == Since::Updated {
        backup.run(BEFORE_NETWORKS).await;
    }
    home.database.restore(backup).await;
    home.start_server_again().await;
    done(home.alex.sign_in("alex", PASSWORD).await).await;
    let restored = if since == Since::Closed {
        "normal"
    } else {
        "proxy"
    };
    // Its page doesn't claim what only the host knows.
    let machine = home.alex.json(&home.settings).await;
    assert_eq!(machine["network"], restored);
    assert_eq!(machine["unknownNetworks"], 1);
    home.start_worker_again().await;
    let told = |machine: &Value| machine["unknownNetworks"] == 0 && machine["stillNormal"] == 0;
    home.alex.wait_for(&home.settings, told).await;
    home.wait_until_ended(&sandbox).await;

    // It gets what the machine has now.
    open(&home.alex).await;
    done(home.riley.sign_in("riley", PASSWORD).await).await;
    home.wait_until(&sandbox, "stopped").await;
    if since == Since::Closed {
        home.choose_normal_network().await;
    }
    run(&home, true).await;
    is(&home, restored).await;
    let proxies = home.inside(&sandbox, "env | grep -ic _proxy || true").await;
    assert_eq!(proxies == "0", restored == "normal", "{proxies}");
}

#[tokio::test]
async fn a_backup_from_before_a_machine_was_opened_closes_it_again() {
    restore_with_another_network(Since::Opened).await;
}

#[tokio::test]
async fn a_backup_from_before_networks_closes_every_machine() {
    restore_with_another_network(Since::Updated).await;
}

#[tokio::test]
async fn a_backup_from_before_a_machine_was_closed_opens_it_again() {
    restore_with_another_network(Since::Closed).await;
}

/// What a host hears about its earlier self, which an administrator removed.
async fn hears(worker: &mut FakeWorker, hello: WorkerHello) -> Vec<String> {
    worker.send(Hello(hello)).await;
    match worker.receive().await {
        Some(Body::Welcome(welcome)) => welcome.removed_host_ids,
        other => panic!("not welcome: {other:?}"),
    }
}

#[tokio::test]
async fn hosts_hear_that_they_were_removed_once_the_server_is_open() {
    let (database, mut server, alex) = set_up().await;
    let removed = add_host(&alex, "Removed").await;
    let code = create_code(&alex, &removed).await;
    let old_key = SigningKey::from_bytes(&[1; 32]);
    let mut worker = FakeWorker::connect(&server).await;
    let hello = worker.hello(&old_key, &code);
    worker.introduce(hello).await.unwrap();
    done(alex.delete(&removed).await).await;
    let again = add_host(&alex, "Again").await;
    let code = create_code(&alex, &again).await;
    let key = SigningKey::from_bytes(&[2; 32]);
    let mut worker = FakeWorker::connect(&server).await;
    let hello = worker.hello(&key, &code);
    worker.introduce(hello).await.unwrap();

    server.process.kill().await.unwrap();
    database.finish_restore().await;
    server.start_again(&database, &[]).await;
    done(alex.sign_in("alex", PASSWORD).await).await;
    // A worker that hears it was removed deletes everything.
    let refusal = async || {
        let mut worker = FakeWorker::connect(&server).await;
        let hello = worker.hello(&old_key, "");
        worker.introduce(hello).await.unwrap_err()
    };
    assert_eq!(refusal().await, Reason::UnknownHost);
    let connect = async || {
        let worker = FakeWorker::connect(&server).await;
        let mut hello = worker.hello(&key, "");
        hello.earlier_host_ids = vec![id(&removed).into()];
        (worker, hello)
    };
    let (mut worker, hello) = connect().await;
    assert!(hears(&mut worker, hello).await.is_empty());
    open(&alex).await;
    // It connects again to hear the rest.
    assert!(worker.receive().await.is_none());
    let (mut worker, hello) = connect().await;
    assert_eq!(hears(&mut worker, hello).await, [id(&removed)]);
    assert_eq!(refusal().await, Reason::Removed);

    // Whoever comes first, no host goes on without having heard it.
    for round in 0..20 {
        let close = "UPDATE installation SET closed_for_backup = now()";
        database.run(close).await;
        let (mut worker, hello) = connect().await;
        let (heard, ()) = tokio::join!(hears(&mut worker, hello), async {
            sleep(Duration::from_millis(round % 5)).await;
            open(&alex).await;
        });
        if heard.is_empty() {
            let ended = timeout(Duration::from_secs(5), worker.receive()).await;
            assert!(ended.unwrap().is_none());
        } else {
            assert_eq!(heard, [id(&removed)]);
        }
    }
}
