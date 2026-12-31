//! The server, a real worker and real sandboxes together: containers, or virtual machines
//! with `SWARM_TEST_BACKEND=qemu`.

mod support;

use std::{fs, os::unix::fs::PermissionsExt, path::PathBuf, time::Duration};

use ed25519_dalek::SigningKey;
use futures_util::future::join_all;
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};
use sqlx::{Connection, Executor, PgConnection};
use support::{
    BEFORE_LOGINS, Server,
    backend::{on_qemu, sandboxes},
    browser::{Browser, add_machine, audit, done, person, refused, set_access, set_up},
    commands::Running,
    home::{BEFORE_NETWORKS, Home, NETWORK_CHECK, docker, id, only, shares},
    worker::{FakeWorker, TestHost, add_host, create_code},
};
use swarm_protocol::v1::{
    Kept, NetworkKind, SandboxReport, SandboxReports, sandbox_report::Status, worker_message,
};
use tempfile::TempDir;
use tokio::{process::Command, time::Instant};

const IMAGE: &str = "alpine:3.20";
const MISSING: &str = "127.0.0.1:1/swarm-no-such-image:1";

#[tokio::test]
async fn riley_creates_stops_and_deletes_a_private_sandbox() {
    let home = Home::new().await;
    let (alex, riley) = (&home.alex, &home.riley);
    let list = format!("{}/sandboxes", home.machine);
    let body = json!({ "name": "Tests" });
    let reason = refused(riley.post(&list, body.clone()).await, StatusCode::CONFLICT).await;
    assert!(reason.contains("isn't chosen yet"), "{reason}");
    assert_eq!(riley.json(&home.machine).await["unavailable"], reason);

    home.use_image(IMAGE).await;
    assert!(riley.json(&home.machine).await["unavailable"].is_null());
    let sandbox = home.create("Tests").await;
    home.wait_until(&sandbox, "running").await;
    assert!(home.exists(&sandbox).await);
    home.inside(&sandbox, "echo kept > file").await;

    // Alex runs the server, but the sandbox is Riley's.
    refused(alex.get(&list).await, StatusCode::NOT_FOUND).await;
    set_access(alex, &home.settings, &person(alex, "alex").await, true).await;
    assert_eq!(alex.json(&list).await, json!([]));
    refused(alex.get(&sandbox).await, StatusCode::NOT_FOUND).await;
    let stop = json!({ "running": false });
    refused(
        alex.patch(&sandbox, stop.clone()).await,
        StatusCode::NOT_FOUND,
    )
    .await;
    refused(alex.delete(&sandbox).await, StatusCode::NOT_FOUND).await;

    done(riley.patch(&sandbox, stop).await).await;
    home.wait_until(&sandbox, "stopped").await;
    done(riley.patch(&sandbox, json!({ "running": true })).await).await;
    home.wait_until(&sandbox, "running").await;
    assert_eq!(home.inside(&sandbox, "cat file").await, "kept");

    done(riley.delete(&sandbox).await).await;
    home.wait_until_gone(&sandbox).await;
    assert!(!home.exists(&sandbox).await);

    done(
        alex.patch(&home.settings, json!({ "draining": true }))
            .await,
    )
    .await;
    let reason = refused(riley.post(&list, body).await, StatusCode::CONFLICT).await;
    assert!(reason.contains("draining"));

    let events = audit(alex).await;
    let about: Vec<_> = events
        .iter()
        .filter(|event| event[1].contains("sandbox"))
        .map(|event| event.each_ref().map(String::as_str))
        .collect();
    let machine = "Machine Linux containers";
    let chosen = sandboxes(IMAGE).await;
    let label = if on_qemu() { "QEMU" } else { "Docker" };
    let image = chosen["image"].as_str().unwrap();
    let settings = format!(
        "{label}, {image}, 0.5 CPU, {} MB. Was Off",
        chosen["memoryMb"]
    );
    let changed = "Changed how a machine runs sandboxes";
    let network = about[1][3];
    assert!(
        network.starts_with("Through the proxy (Only: ") && network.ends_with("Was: Not chosen")
    );
    let expected = [
        ["alex", changed, "Linux containers", &settings],
        [
            "alex",
            "Changed where a machine's sandboxes may connect",
            "Linux containers",
            network,
        ],
        ["riley", "Created a sandbox", "", machine],
        ["riley", "Deleted a sandbox", "", machine],
    ];
    assert_eq!(about, expected);
}

#[tokio::test]
async fn usage_is_shown_for_each_sandbox_and_machine() {
    let mut home = Home::new().await;
    home.use_image(IMAGE).await;
    let idle = home.create("Idle").await;
    let busy = home.create("Busy").await;
    home.wait_until(&idle, "running").await;
    home.wait_until(&busy, "running").await;
    home.inside(&busy, "yes > /dev/null 2>&1 &").await;

    // It wants a whole processor and may have half.
    let working = |sandbox: &Value| sandbox["usage"]["cpuMillis"].as_u64() > Some(300);
    let seen = home.riley.wait_for(&busy, working).await;
    assert!(seen["usage"]["cpuMillis"].as_u64().unwrap() < 700);
    let most = sandboxes(IMAGE).await["memoryMb"].as_u64().unwrap() << 20;
    assert!(seen["usage"]["memoryBytes"].as_u64().unwrap() <= most);
    let quiet = home.riley.json(&idle).await;
    assert!(quiet["usage"]["cpuMillis"].as_u64().unwrap() < 100);

    let both = |machine: &Value| {
        machine["usage"]["cpuMillis"].as_u64() > Some(300)
            && machine["usage"]["diskBytes"].as_u64() > Some(0)
    };
    let machine = home.alex.wait_for(&home.settings, both).await;
    assert_eq!(machine["usage"]["sandboxes"], 2);
    assert_eq!(machine["usage"]["running"], 2);
    let host = home.alex.json(&home.host).await;
    assert!(both(&host["machines"][0]));
    // People don't learn what a machine's other users are doing.
    assert!(home.riley.json(&home.machine).await["usage"].is_null());

    done(home.riley.patch(&busy, json!({ "running": false })).await).await;
    let rested = |sandbox: &Value| {
        sandbox["state"] == "stopped"
            && sandbox["usage"]["memoryBytes"] == 0
            && sandbox["usage"]["diskBytes"].is_u64()
    };
    home.riley.wait_for(&busy, rested).await;
    home.worker.kill().await.unwrap();
    home.alex.wait_until_online(&home.host, false).await;
    assert!(home.riley.json(&idle).await["usage"].is_null());
    assert!(home.alex.json(&home.settings).await["usage"].is_null());
}

#[tokio::test]
async fn riley_runs_commands() {
    let mut home = Home::new().await;
    home.use_image(IMAGE).await;
    let sandbox = home.create("Tests").await;
    let commands = format!("{sandbox}/commands");
    home.wait_until(&sandbox, "running").await;
    let container = match on_qemu() {
        true => String::new(),
        false => home.container(&sandbox).await,
    };
    let count = async |home: &Home, name: &str| {
        let list = format!("pgrep -x {name} | wc -l");
        if on_qemu() {
            home.inside(&sandbox, &list).await
        } else {
            // Also works without a worker.
            docker(&["exec", &container, "sh", "-c", &list]).await
        }
    };
    let wait_until_none = async |home: &Home, name: &str| {
        for _ in 0..100 {
            if count(home, name).await == "0" {
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("{name} is still running");
    };

    let script = "echo out; sleep 1; echo err >&2; exit 4";
    let mut command = Running::start(&home.riley, &sandbox, script).await;
    command.expect("stdout", "out\n").await;
    command.expect("stderr", "err\n").await;
    command.expect("exit", 4).await;
    assert_eq!(command.next().await, None);

    // One that nobody reads doesn't stop others, or the host's own messages.
    let ignored = Running::start(&home.riley, &sandbox, "yes").await;
    let large = Running::start(&home.riley, &sandbox, "seq 1 3000000").await;
    let small = Running::start(&home.riley, &sandbox, "sleep 1; seq 1 10").await;
    let (large, small) = tokio::join!(large.rest(), small.rest());
    assert_eq!((large, small), (22_888_896, 21));
    assert_eq!(home.alex.json(&home.host).await["online"], true);
    assert_eq!(count(&home, "yes").await, "1");
    drop(ignored);
    wait_until_none(&home, "yes").await;

    // Only Riley, only while it runs, and only with something to run.
    let body = json!({ "command": "ls" });
    refused(
        home.alex.post(&commands, body.clone()).await,
        StatusCode::NOT_FOUND,
    )
    .await;
    let empty = home.riley.post(&commands, json!({ "command": " " })).await;
    refused(empty, StatusCode::UNPROCESSABLE_ENTITY).await;

    // A command with nothing to say still stops when its browser leaves.
    let quiet = Running::start(&home.riley, &sandbox, "sleep 1000").await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(count(&home, "sleep").await, "1");
    drop(quiet);
    wait_until_none(&home, "sleep").await;

    // And when the host disconnects.
    let mut lost = Running::start(&home.riley, &sandbox, "echo ready; sleep 1000").await;
    lost.expect("stdout", "ready\n").await;
    home.worker.kill().await.unwrap();
    let (kind, reason) = lost.next().await.unwrap();
    assert_eq!(kind, "problem");
    assert!(reason.as_str().unwrap().contains("was lost"));
    if on_qemu() {
        home.wait_until_ended(&sandbox).await;
    } else {
        wait_until_none(&home, "sleep").await;
    }
    home.alex.wait_until_online(&home.host, false).await;
    let reason = refused(
        home.riley.post(&commands, body.clone()).await,
        StatusCode::CONFLICT,
    )
    .await;
    assert!(reason.contains("offline"), "{reason}");
    home.worker = home.worker_files.run();
    home.alex.wait_until_online(&home.host, true).await;
    assert_eq!(home.inside(&sandbox, "echo again").await, "again");

    // A crashed helper only affects what runs in its own sandbox.
    let other = home.create("Other").await;
    home.wait_until(&other, "running").await;
    let mut unharmed = Running::start(&home.riley, &other, "sleep 2; echo unharmed").await;
    let mut crashed = Running::start(&home.riley, &sandbox, "echo ready; sleep 1000").await;
    crashed.expect("stdout", "ready\n").await;
    home.crash_helpers(&sandbox).await;
    assert_eq!(crashed.next().await.unwrap().0, "problem");
    unharmed.expect("stdout", "unharmed\n").await;
    let mut again = Running::start(&home.riley, &sandbox, "echo recovered").await;
    again.expect("stdout", "recovered\n").await;

    set_access(
        &home.alex,
        &home.settings,
        &person(&home.alex, "riley").await,
        false,
    )
    .await;
    let reason = refused(
        home.riley.post(&commands, body.clone()).await,
        StatusCode::CONFLICT,
    )
    .await;
    assert!(reason.contains("any more"), "{reason}");
}

#[tokio::test]
async fn nothing_runs_until_alex_chooses_a_network() {
    let home = Home::new().await;
    let image = json!({ "backend": "docker", "image": IMAGE, "cpuMillis": 500, "memoryMb": 128 });
    done(
        home.alex
            .patch(&home.settings, json!({ "sandboxes": image }))
            .await,
    )
    .await;
    assert!(home.alex.json(&home.settings).await["network"].is_null());
    let list = format!("{}/sandboxes", home.machine);
    let response = home.riley.post(&list, json!({ "name": "Tests" })).await;
    let reason = refused(response, StatusCode::CONFLICT).await;
    assert_eq!(
        reason,
        "An administrator has to set up this machine first. Its network isn't chosen yet."
    );
    let machine = home.riley.json(&home.machine).await;
    assert_eq!(machine["unavailable"], reason);

    // Destinations alone aren't a choice.
    for wrong in [
        json!({ "destinations": ["example.com"] }),
        json!({ "network": "open" }),
        json!({ "network": null }),
    ] {
        let change = json!({ "network": wrong });
        let response = home.alex.patch(&home.settings, change).await;
        refused(response, StatusCode::UNPROCESSABLE_ENTITY).await;
    }
    let choose = json!({ "network": { "network": "proxy" } });
    done(home.alex.patch(&home.settings, choose).await).await;
    let settings = home.alex.json(&home.settings).await;
    assert_eq!(settings["network"], "proxy");
    // The list that every machine starts with is still there.
    assert!(settings["destinations"].to_string().contains("github.com"));
    let sandbox = home.create("Tests").await;
    let seen = home.wait_until(&sandbox, "running").await;
    assert_eq!(seen["network"], "proxy");
    assert_eq!(seen["machineNetwork"], "proxy");
}

/// An update never opens a machine, and never stops what runs there.
#[tokio::test]
async fn machines_from_before_keep_the_proxy() {
    let mut home = Home::new().await;
    home.use_image(IMAGE).await;
    let sandbox = home.create("Tests").await;
    home.wait_until(&sandbox, "running").await;
    home.server.process.kill().await.unwrap();
    home.database.run(BEFORE_NETWORKS).await;
    home.start_server_again().await;

    assert_eq!(home.alex.json(&home.settings).await["network"], "proxy");
    let known = |sandbox: &Value| sandbox["network"] == "proxy";
    let seen = home.riley.wait_for(&sandbox, known).await;
    assert_eq!(seen["state"], "running");
    // One that is added later has to be chosen for.
    let new = add_machine(&home.alex, &home.host, "Later", "linux").await;
    assert!(home.alex.json(&new).await["network"].is_null());
}

/// Existing servers have newer migrations already when they get this one.
#[tokio::test]
async fn an_older_server_gets_the_same_database_as_a_new_one() {
    let (database, server, _alex) = set_up().await;
    server.stop().await;
    let everything = "SELECT string_agg(what, E'\\n' ORDER BY what) FROM (
        SELECT concat_ws(' ', table_name, column_name, data_type, column_default, is_nullable)
        FROM information_schema.columns WHERE table_schema = 'public'
        UNION ALL
        SELECT concat_ws(' ', conrelid::regclass, conname, pg_get_constraintdef(oid))
        FROM pg_constraint WHERE connamespace = 'public'::regnamespace
        UNION ALL SELECT indexdef FROM pg_indexes WHERE schemaname = 'public'
        UNION ALL SELECT pg_get_triggerdef(oid) FROM pg_trigger WHERE NOT tgisinternal
        UNION ALL SELECT concat_ws(' ', version, encode(checksum, 'hex')) FROM _sqlx_migrations
    ) one (what)";
    let new = database.text(everything).await;
    assert!(new.contains("tells_networks") && new.contains("api.github.com"));
    database.run(BEFORE_NETWORKS).await;
    assert_ne!(database.text(everything).await, new);
    let server = Server::start(&database.url()).await;
    server.wait_for_ready(200).await;
    server.stop().await;
    assert_eq!(database.text(everything).await, new);
}

/// The one that this run's sandboxes use.
fn backend(host: &Value) -> &Value {
    let name = if on_qemu() { "qemu" } else { "docker" };
    let mut backends = host["backends"].as_array().unwrap().iter();
    backends.find(|backend| backend["name"] == name).unwrap()
}

/// With a host that has found out whether it can.
async fn home_with_the_normal_network() -> Home {
    let home = Home::with(&[("SWARM_TEST_NETWORK_CHECK", "on")]).await;
    wait_until_checked(&home).await;
    home
}

/// Every worker checks it anew.
async fn wait_until_checked(home: &Home) {
    let can = |host: &Value| backend(host)["networks"] == json!(["proxy", "normal"]);
    home.alex.wait_within(NETWORK_CHECK, &home.host, can).await;
}

async fn choose_network(home: &Home, network: &str) {
    let change = json!({ "network": { "network": network } });
    done(home.alex.patch(&home.settings, change).await).await;
}

#[tokio::test]
async fn a_switch_is_only_called_done_once_every_sandbox_followed() {
    let mut home = home_with_the_normal_network().await;
    choose_network(&home, "normal").await;
    home.use_image(IMAGE).await;
    let sandbox = home.create("Tests").await;
    let seen = home.wait_until(&sandbox, "running").await;
    assert_eq!(seen["network"], "normal");
    // Neither variables nor a proxy, so programs find nothing to set up.
    let variables = "echo kept > file; env | grep -ic _proxy || true";
    assert_eq!(home.inside(&sandbox, variables).await, "0");

    // Nobody knows what happens on a host that is offline.
    home.kill_worker().await;
    choose_network(&home, "proxy").await;
    let machine = home.alex.json(&home.settings).await;
    assert_eq!(machine["network"], "proxy");
    assert_eq!(machine["stillNormal"], 1);
    home.start_worker_again().await;
    let followed = |machine: &Value| machine["stillNormal"] == 0;
    home.alex.wait_for(&home.settings, followed).await;
    let closed = |sandbox: &Value| sandbox["network"] == "proxy" && sandbox["state"] == "running";
    home.riley.wait_for(&sandbox, closed).await;
    let seen = "cat file; env | grep -ic _proxy";
    assert_eq!(home.inside(&sandbox, seen).await, "kept\n6");

    // Opening waits for the next start.
    wait_until_checked(&home).await;
    choose_network(&home, "normal").await;
    let waits = |sandbox: &Value| sandbox["machineNetwork"] == "normal";
    let seen = home.riley.wait_for(&sandbox, waits).await;
    assert_eq!(seen["network"], "proxy");
    for running in [false, true] {
        let change = json!({ "running": running });
        done(home.riley.patch(&sandbox, change).await).await;
        let state = if running { "running" } else { "stopped" };
        home.wait_until(&sandbox, state).await;
    }
    assert_eq!(home.riley.json(&sandbox).await["network"], "normal");
    assert_eq!(home.inside(&sandbox, "cat file").await, "kept");

    let events = audit(&home.alex).await;
    let changes = events
        .iter()
        .filter(|event| event[1].contains("may connect"));
    let changes: Vec<_> = changes.map(|event| event[3].as_str()).collect();
    assert_eq!(changes[0], "Normal network. Was: Not chosen");
    assert!(
        changes[1].starts_with("Through the proxy (Only: "),
        "{changes:?}"
    );
    assert!(
        changes[1].ends_with("). Was: Normal network"),
        "{changes:?}"
    );
}

#[tokio::test]
async fn a_host_that_cannot_keep_sandboxes_apart_is_refused() {
    // Nobody has checked there.
    let home = Home::new().await;
    home.use_image(IMAGE).await;
    if on_qemu() {
        return;
    }
    let change = json!({ "network": { "network": "normal" } });
    let reason = refused(
        home.alex.patch(&home.settings, change).await,
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
    let host = home.alex.json(&home.host).await;
    assert_eq!(reason, backend(&host)["normalNetworkProblem"]);
    assert!(reason.contains("keeps sandboxes apart"), "{reason}");
    assert_eq!(home.alex.json(&home.settings).await["network"], "proxy");
}

/// Virtual machines end with their worker. Containers don't.
#[tokio::test]
async fn nothing_keeps_the_normal_network_without_a_worker() {
    if on_qemu() {
        return;
    }
    let mut home = home_with_the_normal_network().await;
    let limit = json!({ "outageLimitSeconds": 10 });
    done(home.alex.patch(&home.host, limit).await).await;
    choose_network(&home, "normal").await;
    home.use_image(IMAGE).await;
    let sandbox = home.create("Tests").await;
    home.wait_until(&sandbox, "running").await;
    // Learns about the limit with the next answer.
    tokio::time::sleep(Duration::from_secs(5)).await;
    let container = home.container(&sandbox).await;
    let runs = async || {
        let format = "{{.State.Running}} {{len .NetworkSettings.Networks}}";
        docker(&["inspect", "-f", format, &container]).await
    };
    home.worker.kill().await.unwrap();
    let killed = Instant::now();
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(runs().await, "true 1");
    while runs().await != "false 0" {
        assert!(killed.elapsed() < Duration::from_secs(30), "it still runs");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    // As after any outage, its owner decides when it goes on.
    home.start_worker_again().await;
    let seen = home.wait_until(&sandbox, "stopped").await;
    assert!(seen["network"].is_null());
}

/// The new one doesn't take anything over from the one before.
#[tokio::test]
async fn a_reset_sandbox_gets_the_network_that_is_chosen_now() {
    let home = home_with_the_normal_network().await;
    home.use_image(IMAGE).await;
    let set_up = format!("{}/set-up", home.machine);
    let made = done(home.riley.post(&set_up, Value::Null).await).await;
    let mut sandbox = format!("/sandboxes/{}", made["id"].as_str().unwrap());
    assert_eq!(
        home.wait_until(&sandbox, "running").await["network"],
        "proxy"
    );
    for (network, variables) in [("normal", "0"), ("proxy", "6")] {
        choose_network(&home, network).await;
        let reset = format!("{sandbox}/reset");
        let new = done(home.riley.post(&reset, json!({ "sessions": [] })).await).await;
        sandbox = format!("/sandboxes/{}", new["id"].as_str().unwrap());
        let running = home.wait_until(&sandbox, "running").await;
        assert_eq!(running["network"], network);
        let count = "env | grep -ic _proxy || true";
        assert_eq!(home.inside(&sandbox, count).await, variables);
    }
}

async fn set_root(home: &Home, root: bool) {
    let root = if root { "on" } else { "off" };
    done(
        home.alex
            .patch(&home.settings, json!({ "root": root }))
            .await,
    )
    .await;
}

/// How many sandboxes still have root, and how many don't yet.
async fn wait_for_roots(home: &Home, still: u32, not_yet: u32) {
    let counted =
        |machine: &Value| machine["stillRoot"] == still && machine["notRootYet"] == not_yet;
    home.alex.wait_for(&home.settings, counted).await;
}

async fn personal(home: &Home) -> String {
    let set_up = format!("{}/set-up", home.machine);
    let made = done(home.riley.post(&set_up, Value::Null).await).await;
    format!("/sandboxes/{}", made["id"].as_str().unwrap())
}

async fn reset(home: &Home, sandbox: &str) -> String {
    let reset = format!("{sandbox}/reset");
    let new = done(home.riley.post(&reset, json!({ "sessions": [] })).await).await;
    format!("/sandboxes/{}", new["id"].as_str().unwrap())
}

/// Whether programs in it run as root, and what its page says.
async fn has_root(home: &Home, sandbox: &str) -> bool {
    let known = |one: &Value| one["state"] == "running" && !one["root"].is_null();
    let shown = home.riley.wait_for(sandbox, known).await["root"] == true;
    let is_root = home.inside(sandbox, "id -u").await == "0";
    assert_eq!(shown, is_root);
    is_root
}

async fn stop_and_start(home: &Home, sandbox: &str) {
    for (running, state) in [(false, "stopped"), (true, "running")] {
        done(
            home.riley
                .patch(sandbox, json!({ "running": running }))
                .await,
        )
        .await;
        home.wait_until(sandbox, state).await;
    }
}

#[tokio::test]
async fn a_switch_of_root_counts_for_new_sandboxes_and_after_a_reset() {
    let home = Home::new().await;
    home.use_image(IMAGE).await;
    let sandbox = personal(&home).await;
    if on_qemu() {
        assert!(!has_root(&home, &sandbox).await);
        return;
    }
    assert!(has_root(&home, &sandbox).await);
    wait_for_roots(&home, 0, 0).await;

    set_root(&home, false).await;
    wait_for_roots(&home, 1, 0).await;
    assert_eq!(home.riley.json(&sandbox).await["resetChangesRoot"], true);
    stop_and_start(&home, &sandbox).await;
    assert!(has_root(&home, &sandbox).await);
    let new = home.create("Later").await;
    assert!(!has_root(&home, &new).await);
    let sandbox = reset(&home, &sandbox).await;
    assert!(!has_root(&home, &sandbox).await);
    wait_for_roots(&home, 0, 0).await;

    set_root(&home, true).await;
    // Once more changes nothing.
    set_root(&home, true).await;
    wait_for_roots(&home, 0, 2).await;
    stop_and_start(&home, &sandbox).await;
    assert!(!has_root(&home, &sandbox).await);
    let said = audit(&home.alex).await;
    let said = said.iter().filter(|entry| entry[3].contains("root in new"));
    let said: Vec<_> = said.map(|entry| &*entry[3]).collect();
    let host = home.alex.json(&home.host).await;
    let mut backends = host["backends"].as_array().unwrap().iter();
    let docker = backends.find(|one| one["name"] == "docker").unwrap();
    let on = match docker["rootWarning"].as_str().unwrap() {
        "" => "Agents are root in new containers",
        _ => "Agents are root in new containers, despite the host's warning",
    };
    assert_eq!(said, ["Agents aren't root in new containers", on]);
}

/// Its container only comes once there is room.
#[tokio::test]
async fn a_sandbox_that_waits_for_room_gets_no_root_after_that_was_turned_off() {
    if on_qemu() {
        return;
    }
    let home = Home::new().await;
    home.use_image(IMAGE).await;
    let most = async |running: u32| {
        let change = json!({ "limits": only(json!({ "maxRunning": running })) });
        done(home.alex.patch(&home.settings, change).await).await;
    };
    most(0).await;
    let sandbox = home.create("Waits").await;
    home.wait_until(&sandbox, "stopped").await;
    assert_eq!(home.container(&sandbox).await, "");
    set_root(&home, false).await;
    most(1).await;
    done(home.riley.patch(&sandbox, json!({ "running": true })).await).await;
    assert!(!has_root(&home, &sandbox).await);
}

/// Whoever wants no containers any more still has to know about those with root.
#[tokio::test]
async fn root_counts_on_after_a_machine_changes_to_virtual_machines() {
    if on_qemu() {
        return;
    }
    let home = Home::new().await;
    home.use_image(IMAGE).await;
    let sandbox = personal(&home).await;
    assert!(has_root(&home, &sandbox).await);
    let change = "UPDATE machines SET backend = 'qemu'";
    home.database.run(change).await;
    wait_for_roots(&home, 1, 0).await;
    assert_eq!(home.riley.json(&sandbox).await["resetChangesRoot"], true);
}

/// Those that are there when the update comes. Nothing about them changes by itself.
#[tokio::test]
async fn sandboxes_from_before_only_get_root_with_a_reset() {
    if on_qemu() {
        return;
    }
    let mut home = Home::new().await;
    home.use_image(IMAGE).await;
    set_root(&home, false).await;
    let sandbox = personal(&home).await;
    assert!(!has_root(&home, &sandbox).await);
    home.inside(&sandbox, "echo kept > file").await;
    home.server.process.kill().await.unwrap();
    let before = "ALTER TABLE machines DROP COLUMN root;
        ALTER TABLE sandboxes DROP COLUMN root, DROP COLUMN has_root, DROP COLUMN root_problem;
        ALTER TABLE hosts DROP COLUMN tells_root;
        DELETE FROM _sqlx_migrations WHERE version = 88";
    home.database.run(before).await;
    home.start_server_again().await;
    home.alex.wait_until_online(&home.host, true).await;

    assert_eq!(home.alex.json(&home.settings).await["root"], "auto");
    set_root(&home, true).await;
    wait_for_roots(&home, 0, 1).await;
    stop_and_start(&home, &sandbox).await;
    assert!(!has_root(&home, &sandbox).await);
    assert_eq!(home.riley.json(&sandbox).await["resetChangesRoot"], true);
    set_root(&home, false).await;
    assert_eq!(home.riley.json(&sandbox).await["resetChangesRoot"], false);
    set_root(&home, true).await;
    assert_eq!(home.inside(&sandbox, "cat file").await, "kept");
    let sandbox = reset(&home, &sandbox).await;
    assert!(has_root(&home, &sandbox).await);
    assert_eq!(home.riley.json(&sandbox).await["resetChangesRoot"], false);
    wait_for_roots(&home, 0, 0).await;
    let left = "ls /workspace; whoami; echo $HOME";
    assert_eq!(home.inside(&sandbox, left).await, "root\n/home/agent");
}

/// Earlier versions put an image of ours on each host, such as `swarm-tools`, and knew no scripts.
#[tokio::test]
async fn a_machine_with_an_image_from_before_scripts_goes_on_until_someone_changes_it() {
    if on_qemu() {
        return;
    }
    let mut home = Home::new().await;
    let image = format!("swarm-old-tools-{}", id(&home.host));
    // It goes along with everything else of this host.
    let label = format!("LABEL swarm.host={}", id(&home.host));
    let build = format!(
        "printf 'FROM {IMAGE}\\n{label}\\nRUN echo old > /tools' | docker build -q -t {image} -"
    );
    let built = Command::new("sh").args(["-c", &build]).output().await;
    let built = built.unwrap();
    assert!(built.status.success(), "{built:?}");
    home.use_image(&image).await;
    let sandbox = personal(&home).await;
    home.wait_until(&sandbox, "running").await;
    home.inside(&sandbox, "echo kept > file").await;
    let container = home.container(&sandbox).await;

    home.kill_worker().await;
    home.server.process.kill().await.unwrap();
    let before = "DROP TABLE earlier_setups, host_setups;
        ALTER TABLE hosts DROP COLUMN setups_bytes;
        ALTER TABLE sandboxes DROP COLUMN setup, DROP COLUMN earlier_setup;
        ALTER TABLE machines DROP COLUMN script, DROP COLUMN script_standard, DROP COLUMN setup;
        DELETE FROM _sqlx_migrations WHERE version = 90";
    home.database.run(before).await;
    home.start_server_again().await;
    home.start_worker_again().await;

    let ready = |machine: &Value| machine["setup"]["progress"]["state"] == "ready";
    let shown = home.alex.wait_for(&home.settings, ready).await;
    assert_eq!(
        (&shown["image"], &shown["setup"]["script"]),
        (&json!(image), &json!(""))
    );
    let is_as_before = async || {
        home.wait_until(&sandbox, "running").await;
        assert_eq!(home.inside(&sandbox, "cat /tools file").await, "old\nkept");
        assert_eq!(home.container(&sandbox).await, container);
    };
    is_as_before().await;
    stop_and_start(&home, &sandbox).await;
    is_as_before().await;
    let another = home.create("Another").await;
    home.wait_until(&another, "running").await;
    assert_eq!(home.inside(&another, "cat /tools").await, "old");

    // Like the button for the standard setup, but with less to download.
    let change = json!({ "sandboxes": {
        "backend": "docker", "image": IMAGE, "script": "echo new > /tools",
        "cpuMillis": 500, "memoryMb": 128
    } });
    done(home.alex.patch(&home.settings, change).await).await;
    let changed = |machine: &Value| ready(machine) && machine["image"] == IMAGE;
    home.alex.wait_for(&home.settings, changed).await;
    is_as_before().await;
    let new = reset(&home, &sandbox).await;
    home.wait_until(&new, "running").await;
    assert_eq!(home.inside(&new, "cat /tools; ls").await, "new");
}

#[tokio::test]
async fn alex_chooses_where_sandboxes_may_connect() {
    let home = Home::new().await;
    home.use_image(IMAGE).await;
    let start = home.alex.json(&home.settings).await;
    assert_eq!(start["publicInternet"], false);
    let listed = |machine: &Value, name: &str| {
        let list = machine["destinations"].as_array().unwrap();
        list.contains(&json!(name))
    };
    assert!(listed(&start, "github.com") && listed(&start, "registry.npmjs.org"));
    // Also for Git over SSH, which doesn't use the ports of the web.
    assert!(listed(&start, "github.com:22") && !listed(&start, "registry.npmjs.org:22"));
    // Riley can see the rules, but not change them.
    assert!(listed(&home.riley.json(&home.machine).await, "github.com"));

    let network = |public: bool, destinations: &[&str]| json!({ "network": { "network": "proxy", "publicInternet": public, "destinations": destinations } });
    for wrong in [
        "*",
        "*.com",
        "https://example.com",
        "a b.test",
        "example.com:0",
        "-a.test",
        "localhost",
    ] {
        let response = home
            .alex
            .patch(&home.settings, network(false, &[wrong]))
            .await;
        let reason = refused(response, StatusCode::UNPROCESSABLE_ENTITY).await;
        assert!(reason.contains(wrong), "{reason}");
    }
    let changed = network(
        false,
        &[" Example.com ", "", "example.com", "*.example.org"],
    );
    done(home.alex.patch(&home.settings, changed).await).await;
    let settings = home.alex.json(&home.settings).await;
    assert_eq!(
        settings["destinations"],
        json!(["*.example.org", "example.com"])
    );

    let sandbox = home.create("Tests").await;
    home.wait_until(&sandbox, "running").await;
    let fetch = async |url: &str| {
        // Until the worker has connected to the new sandbox, nothing answers.
        for _ in 0..50 {
            let script = format!("wget -T 10 -O /dev/null {url} 2>&1 || true");
            let mut command = Running::start(&home.riley, &sandbox, &script).await;
            let mut output = String::new();
            while let Some((kind, Value::String(text))) = command.next().await {
                assert_eq!(kind, "stdout");
                output += &text;
            }
            if !output.contains("refused") {
                return output;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("the proxy didn't start");
    };
    let output = fetch("http://blocked.test/secret").await;
    assert!(output.contains("403 Forbidden"), "{output}");
    let has = |sandbox: &Value| {
        sandbox["refused"]
            .as_array()
            .is_some_and(|all| !all.is_empty())
    };
    let seen = home.riley.wait_for(&sandbox, has).await;
    assert_eq!(seen["refused"][0]["destination"], "blocked.test");
    assert_eq!(seen["refused"][0]["count"], 1);
    assert!(!seen.to_string().contains("secret"));

    // Even the public internet doesn't include the host, by any of its addresses.
    done(
        home.alex
            .patch(&home.settings, network(true, &["example.com"]))
            .await,
    )
    .await;
    for url in [
        "http://169.254.169.254/",
        "http://192.168.1.1/",
        "http://[::ffff:127.0.0.1]/",
    ] {
        let output = fetch(url).await;
        assert!(output.contains("403 Forbidden"), "{url}: {output}");
    }

    let events = audit(&home.alex).await;
    let changes: Vec<_> = events
        .iter()
        .filter(|event| event[1].contains("may connect"))
        .map(|event| event[3].as_str())
        .collect();
    assert_eq!(changes.len(), 3, "{changes:?}");
    assert!(changes[0].contains("Was: Not chosen"), "{changes:?}");
    assert!(
        changes[1].starts_with("Added: *.example.org, example.com. Removed: ")
            && changes[1].contains("github.com")
    );
    assert_eq!(
        changes[2],
        "Public internet. Was Only: *.example.org, example.com"
    );
}

#[tokio::test]
async fn sandboxes_stay_within_limits() {
    let mut home = Home::new().await;
    home.use_image(IMAGE).await;
    let list = format!("{}/sandboxes", home.machine);
    let limit = async |of: &str, limits: Value| {
        let change = json!({ "limits": only(limits) });
        done(home.alex.patch(of, change).await).await;
    };
    let negative = json!({ "limits": { "maxRunning": -1 } });
    let response = home.alex.patch(&home.host, negative).await;
    refused(response, StatusCode::UNPROCESSABLE_ENTITY).await;
    assert_eq!(home.riley.json(&home.machine).await["room"], 100);

    // Everyone wants the last places at once. Each takes 0.5 CPU and this much memory.
    let memory = sandboxes(IMAGE).await["memoryMb"].as_i64().unwrap();
    limit(&home.settings, json!({ "maxRunning": 2 })).await;
    assert_eq!(home.riley.json(&home.machine).await["room"], 2);
    let rush = join_all((0..6).map(|_| home.create("Rush"))).await;
    let mut stopped = Vec::new();
    for sandbox in &rush {
        if home.riley.json(sandbox).await["state"] == "stopped" {
            stopped.push(sandbox);
        }
    }
    assert_eq!(stopped.len(), 4);
    for sandbox in &stopped[1..] {
        done(home.riley.delete(sandbox).await).await;
        home.wait_until_gone(sandbox).await;
    }
    let spare = stopped[0];
    let refusal = async || {
        let start = home.riley.patch(spare, json!({ "running": true })).await;
        let reason = refused(start, StatusCode::CONFLICT).await;
        // The page says so before anyone tries.
        assert_eq!(
            home.riley.json(&home.machine).await["full"]["reason"],
            reason
        );
        reason
    };
    assert_eq!(
        refusal().await,
        "This machine has reached its running sandbox limit."
    );

    let settings = home.alex.json(&home.settings).await;
    assert_eq!(settings["taken"]["running"], 2);
    assert_eq!(settings["taken"]["cpuMillis"], 1000);
    assert_eq!(settings["taken"]["memoryMb"], 2 * memory);
    assert_eq!(home.alex.json(&home.host).await["taken"]["running"], 2);

    limit(&home.settings, json!({ "maxCpuMillis": 1499 })).await;
    assert_eq!(refusal().await, "This machine has reached its CPU limit.");
    limit(&home.settings, json!({ "maxMemoryMb": 3 * memory - 1 })).await;
    assert_eq!(
        refusal().await,
        "This machine has reached its memory limit."
    );
    // Only a new one needs storage.
    limit(&home.settings, json!({ "maxStorageMb": 0 })).await;
    let new = home.riley.post(&list, json!({ "name": "One more" })).await;
    let reason = refused(new, StatusCode::CONFLICT).await;
    assert_eq!(reason, "This machine has reached its storage limit.");
    assert_eq!(home.riley.json(&home.machine).await["unavailable"], reason);
    limit(&home.settings, json!({ "maxRunning": 9 })).await;
    limit(&home.host, json!({ "maxRunning": 2 })).await;
    assert!(
        refusal()
            .await
            .contains("computer behind this machine has reached its running")
    );

    done(home.riley.delete(spare).await).await;
    home.wait_until_gone(spare).await;

    // Stopping one makes room, which can be taken before it starts again.
    let all = home.riley.json(&list).await;
    let path = |index: usize| format!("/sandboxes/{}", all[index]["id"].as_str().unwrap());
    let (first, second) = (path(0), path(1));
    home.wait_until(&first, "running").await;
    home.wait_until(&second, "running").await;
    done(home.riley.patch(&first, json!({ "running": false })).await).await;
    let third = home.create("Third").await;
    home.wait_until(&third, "running").await;
    let start = home.riley.patch(&first, json!({ "running": true })).await;
    assert!(refused(start, StatusCode::CONFLICT).await.contains("limit"));
    // Asking again for one that runs is fine.
    done(home.riley.patch(&second, json!({ "running": true })).await).await;

    // The worker doesn't start more, even if the server wrongly asks for it.
    home.database
        .run("UPDATE sandboxes SET wanted = 'running', reported = NULL")
        .await;
    let failed = home.wait_until(&first, "failed").await;
    assert!(
        failed["problem"]
            .as_str()
            .unwrap()
            .contains("running sandbox limit")
    );
    home.wait_until(&second, "running").await;
    home.wait_until(&third, "running").await;

    // Nor after a restart that finds everything stopped.
    home.worker.kill().await.unwrap();
    home.alex.wait_until_online(&home.host, false).await;
    for sandbox in [&second, &third] {
        home.stop_without_worker(sandbox).await;
    }
    limit(&home.host, json!({ "maxRunning": 1 })).await;
    home.worker = home.worker_files.run();
    home.alex.wait_until_online(&home.host, true).await;
    let count = |list: &Value, state: &str| {
        let all = list.as_array().unwrap().iter();
        all.filter(|sandbox| sandbox["state"] == state).count()
    };
    let settled = |list: &Value| count(list, "running") == 1 && count(list, "failed") == 2;
    home.riley.wait_for(&list, settled).await;
    let running = join_all([&first, &second, &third].map(|one| home.is_running(one))).await;
    assert_eq!(running.iter().filter(|runs| **runs).count(), 1);

    // With room again, the rest start by themselves.
    limit(&home.host, json!({})).await;
    home.riley
        .wait_for(&list, |list| count(list, "running") == 3)
        .await;

    let events = audit(&home.alex).await;
    let changes = events.iter().filter(|event| event[1].contains("may take"));
    let changes: Vec<_> = changes.map(|event| event[3].as_str()).collect();
    assert_eq!(changes[0], "2 running. Was No limits");
    assert_eq!(changes[1], "1.499 CPU. Was 2 running");
    assert_eq!(changes.last(), Some(&"No limits. Was 1 running"));
}

#[tokio::test]
async fn each_person_has_a_share_of_a_machine() {
    let home = Home::new().await;
    let (alex, riley) = (&home.alex, &home.riley);
    // What everyone starts with.
    let settings = alex.json(&home.settings).await;
    let start = ["personSandboxes", "personRunning", "maxSandboxes"].map(|name| &settings[name]);
    assert_eq!(json!(start), json!([2, 1, null]));
    home.use_image(IMAGE).await;
    let share = async |shares: Value| {
        done(
            alex.patch(&home.settings, json!({ "shares": shares }))
                .await,
        )
        .await;
    };
    let me = person(alex, "alex").await;
    set_access(alex, &home.settings, &me, true).await;
    let exception = |of: &str| {
        let person = id(of);
        format!("{}/exceptions/{person}", home.settings)
    };
    let (mine, theirs) = (exception(&me), exception(&person(alex, "riley").await));
    let except = async |of: &str, sandboxes: i32, running: i32| {
        let share = json!({ "sandboxes": sandboxes, "running": running });
        alex.send(Method::PUT, of, share).await
    };
    let list = format!("{}/sandboxes", home.machine);
    let create = async |by: &Browser| by.post(&list, json!({ "name": "Tests" })).await;
    let refusal = async || {
        let reason = refused(create(riley).await, StatusCode::CONFLICT).await;
        assert_eq!(riley.json(&home.machine).await["unavailable"], reason);
        reason
    };

    // Riley can't take a second one by asking often. Alex still gets one.
    share(shares(1, 1)).await;
    assert_eq!(riley.json(&home.machine).await["room"], 1);
    let rush = join_all((0..6).map(|_| create(riley))).await;
    let accepted = rush.iter().filter(|one| one.status().is_success());
    assert_eq!(accepted.count(), 1);
    let full = "You have reached your sandbox limit on this machine. Delete one of yours there, \
                or ask an administrator for more.";
    assert_eq!(refusal().await, full);
    done(create(alex).await).await;

    // Stopped ones keep their slot, but not their running place.
    done(except(&theirs, 3, 2).await).await;
    home.create("Second").await;
    let busy = riley.json(&home.machine).await;
    assert!(busy["unavailable"].is_null());
    let busy = busy["full"]["reason"].as_str().unwrap();
    assert!(busy.contains("your running sandbox limit"), "{busy}");
    assert!(busy.contains("Stop one of yours"), "{busy}");
    let all = riley.json(&list).await;
    let [second, first] =
        [0, 1].map(|at| format!("/sandboxes/{}", all[at]["id"].as_str().unwrap()));
    home.wait_until(&first, "running").await;
    home.wait_until(&second, "running").await;
    let run = async |sandbox: &str, running: bool| {
        riley.patch(sandbox, json!({ "running": running })).await
    };
    done(run(&first, false).await).await;
    let third = home.create("Third").await;
    home.wait_until(&third, "running").await;
    done(run(&third, false).await).await;
    assert_eq!(refusal().await, full);

    // Less than they have only stops new ones. Waking one needs no slot.
    done(alex.delete(&theirs).await).await;
    let reason = refused(run(&third, true).await, StatusCode::CONFLICT).await;
    assert!(reason.contains("your running sandbox limit"), "{reason}");
    home.wait_until(&second, "running").await;
    assert!(home.is_running(&second).await);
    done(run(&second, false).await).await;
    done(run(&third, true).await).await;
    home.wait_until(&third, "running").await;
    assert_eq!(refusal().await, full);

    // Two people want the last slot of the machine, where four sandboxes are now.
    done(except(&mine, 9, 9).await).await;
    done(except(&theirs, 9, 9).await).await;
    let mut most = shares(1, 1);
    most["maxSandboxes"] = 5.into();
    share(most.clone()).await;
    let rush = join_all([alex, riley, alex, riley, alex, riley].map(create)).await;
    let accepted = rush.iter().filter(|one| one.status().is_success());
    assert_eq!(accepted.count(), 1);
    assert_eq!(
        refusal().await,
        "This machine has reached its sandbox limit."
    );
    assert_eq!(alex.json(&home.settings).await["taken"]["sandboxes"], 5);

    // Running can't be higher than slots, for a person or for everybody.
    let wrong = StatusCode::UNPROCESSABLE_ENTITY;
    refused(except(&theirs, 1, 2).await, wrong).await;
    refused(except(&theirs, 1, -1).await, wrong).await;
    for shares in [
        shares(1, 2),
        json!({ "maxSandboxes": -1, "personSandboxes": 1, "personRunning": 1 }),
    ] {
        refused(
            alex.patch(&home.settings, json!({ "shares": shares }))
                .await,
            wrong,
        )
        .await;
    }
    let running = |most: u32| json!({ "limits": { "maxRunning": most } });
    refused(alex.patch(&home.settings, running(6)).await, wrong).await;
    done(alex.patch(&home.settings, running(5)).await).await;
    // Both at once, in either direction.
    for number in [9, 2] {
        most["maxSandboxes"] = number.into();
        let mut change = running(number);
        change["shares"] = most.clone();
        done(alex.patch(&home.settings, change).await).await;
    }
    most["maxSandboxes"] = 1.into();
    let change = json!({ "shares": most });
    refused(alex.patch(&home.settings, change).await, wrong).await;

    // Whatever someone leaves out stays, so two administrators only collide on the same number.
    // The result still has to fit together.
    let numbers = async |of: &str, names: &[&str]| {
        let shown = alex.json(of).await;
        json!(names.iter().map(|name| &shown[name]).collect::<Vec<_>>())
    };
    let names = [
        "maxSandboxes",
        "maxRunning",
        "maxStorageMb",
        "personSandboxes",
        "personRunning",
        "sandboxAgents",
    ];
    for (change, expected) in [
        (
            json!({ "shares": { "sandboxAgents": 3 } }),
            json!([2, 2, null, 1, 1, 3]),
        ),
        (
            json!({ "limits": { "maxStorageMb": 900 } }),
            json!([2, 2, 900, 1, 1, 3]),
        ),
        (
            json!({ "shares": { "personSandboxes": 4 } }),
            json!([2, 2, 900, 4, 1, 3]),
        ),
        (
            json!({ "shares": { "personRunning": 3 } }),
            json!([2, 2, 900, 4, 3, 3]),
        ),
        (
            json!({ "limits": { "maxRunning": null } }),
            json!([2, null, 900, 4, 3, 3]),
        ),
        (
            json!({ "shares": { "maxSandboxes": null }, "limits": {} }),
            json!([null, null, 900, 4, 3, 3]),
        ),
        (
            json!({ "limits": { "maxRunning": 7 } }),
            json!([null, 7, 900, 4, 3, 3]),
        ),
    ] {
        done(alex.patch(&home.settings, change).await).await;
        assert_eq!(numbers(&home.settings, &names).await, expected);
    }
    for change in [
        json!({ "shares": { "personSandboxes": 2 } }),
        json!({ "shares": { "personRunning": 5 } }),
        json!({ "shares": { "maxSandboxes": 6 } }),
    ] {
        refused(alex.patch(&home.settings, change).await, wrong).await;
    }
    let expected = json!([null, 7, 900, 4, 3, 3]);
    assert_eq!(numbers(&home.settings, &names).await, expected);
    let names = [
        "maxCpuMillis",
        "maxMemoryMb",
        "agentCpuMillis",
        "agentMemoryMb",
    ];
    for (change, expected) in [
        (
            json!({ "limits": { "maxCpuMillis": 9000 } }),
            json!([9000, null, 1000, 1024]),
        ),
        (
            json!({ "limits": { "maxMemoryMb": 8000 } }),
            json!([9000, 8000, 1000, 1024]),
        ),
        (
            json!({ "agents": { "agentCpuMillis": 1500 } }),
            json!([9000, 8000, 1500, 1024]),
        ),
        (
            json!({ "agents": { "agentMemoryMb": 1536 } }),
            json!([9000, 8000, 1500, 1536]),
        ),
    ] {
        done(alex.patch(&home.host, change).await).await;
        assert_eq!(numbers(&home.host, &names).await, expected);
    }

    // Administrators see who has how much, in both directions.
    let on_machine = alex.json(&home.settings).await["people"].clone();
    let shown = |of: &str| {
        let all = on_machine.as_array().unwrap().iter();
        all.clone().find(|one| one["id"] == id(of)).unwrap().clone()
    };
    let who = person(alex, "riley").await;
    let riley_has = shown(&who);
    assert_eq!(riley_has["username"], "riley");
    assert_eq!(riley_has["access"], true);
    assert_eq!(riley_has["exception"], true);
    assert_eq!(shown(&me)["exception"], true);
    let of_riley = alex.json(&format!("{who}/shares")).await;
    for field in [
        "sandboxes",
        "running",
        "exception",
        "takenSandboxes",
        "takenRunning",
    ] {
        assert_eq!(of_riley[0][field], riley_has[field], "{field}");
        assert_eq!(
            riley.json(&home.machine).await["share"][field],
            riley_has[field]
        );
    }
    assert_eq!(of_riley[0]["id"], id(&home.machine));
    assert_eq!(
        riley.get(&format!("{who}/shares")).await.status(),
        StatusCode::FORBIDDEN
    );

    // Only administrators decide, and only about people that there are.
    let answer = riley.send(
        Method::PUT,
        &theirs,
        json!({ "sandboxes": 9, "running": 9 }),
    );
    assert!(answer.await.status().is_client_error());
    let nobody = exception("/people/00000000-0000-4000-8000-000000000000");
    refused(except(&nobody, 1, 1).await, StatusCode::NOT_FOUND).await;

    let events = audit(alex).await;
    let details = |label: &str| -> Vec<_> {
        let about = events.iter().filter(|event| event[1] == label);
        about
            .map(|event| [event[2].clone(), event[3].clone()])
            .collect()
    };
    let machine = "Linux containers";
    assert_eq!(
        details("Changed how much of a machine each person gets")[2],
        [
            machine,
            "5 sandboxes. Each person: 1 sandbox, 1 running. Was Any number of sandboxes. Each \
             person: 1 sandbox, 1 running"
        ]
        .map(String::from)
    );
    let exceptions = details("Changed how much of a machine someone gets");
    let same = "the same as everyone, 1 sandbox, 1 running";
    assert_eq!(
        exceptions[..2],
        [
            format!("Machine {machine}: 3 sandboxes, 2 running. Was {same}"),
            format!("Machine {machine}: {same}. Was 3 sandboxes, 2 running"),
        ]
        .map(|detail| ["riley".into(), detail])
    );
}

#[tokio::test]
async fn the_worker_keeps_everyone_to_their_share() {
    let home = Home::new().await;
    home.use_image(IMAGE).await;
    let me = person(&home.alex, "alex").await;
    set_access(&home.alex, &home.settings, &me, true).await;
    let list = format!("{}/sandboxes", home.machine);
    let first = home.create("First").await;
    let second = home.create("Second").await;
    for sandbox in [&first, &second] {
        home.wait_until(sandbox, "running").await;
    }
    done(home.riley.patch(&first, json!({ "running": false })).await).await;
    home.wait_until(&first, "stopped").await;
    let start = json!({ "shares": shares(2, 1) });
    done(home.alex.patch(&home.settings, start).await).await;

    // As if the server had made a mistake.
    let wrong = "UPDATE sandboxes SET wanted = 'running', reported = NULL;
         INSERT INTO sandboxes (id, machine_id, owner_id, name, backend, image, cpu_millis, memory_mb)
         SELECT '00000000-0000-4000-8000-000000000003', machine_id, owner_id, 'Third', backend,
             image, cpu_millis, memory_mb FROM sandboxes LIMIT 1";
    home.database.run(wrong).await;
    let third = "/sandboxes/00000000-0000-4000-8000-000000000003";
    for (sandbox, limit) in [
        (first.as_str(), "your running sandbox limit"),
        (third, "your sandbox limit"),
    ] {
        let failed = home.wait_until(sandbox, "failed").await;
        let problem = failed["problem"].as_str().unwrap();
        assert!(problem.contains(limit), "{problem}");
        assert!(!home.is_running(sandbox).await);
    }
    assert!(!home.exists(third).await);
    home.wait_until(&second, "running").await;

    // Alex has a share of their own.
    let added = done(home.alex.post(&list, json!({ "name": "Tests" })).await).await;
    let added = format!("/sandboxes/{}", added["id"].as_str().unwrap());
    let runs = |sandbox: &Value| sandbox["state"] == "running";
    home.alex.wait_for(&added, runs).await;
}

/// Undoes the migration that added shares, for a server that wasn't updated yet.
const BEFORE_SHARES: &str = "
    ALTER TABLE sandboxes DROP COLUMN replaces;
    ALTER TABLE hosts DROP COLUMN agent_cpu_millis, DROP COLUMN agent_memory_mb;
    DROP INDEX sandboxes_personal;
    CREATE UNIQUE INDEX sandboxes_personal ON sandboxes (machine_id, owner_id)
        WHERE personal AND wanted <> 'deleted';
    DROP VIEW busy_sessions;
    CREATE OR REPLACE VIEW active_sessions AS
    SELECT s.id, agent_id, ai_connection_id, model
    FROM sessions s LEFT JOIN sandboxes b ON b.id = sandbox_id
    WHERE NOT lost AND agent_id IS NOT NULL AND (stopping
        OR clone IS DISTINCT FROM 'failed'
            AND EXISTS (SELECT 1 FROM runners r
                WHERE r.machine_id = s.machine_id AND r.user_id = s.owner_id)
            AND wanted <> 'deleted'
            AND (working OR helping OR behind OR active_at > now() - interval '15 minutes'
                OR wanted = 'running'
                    AND (EXISTS (SELECT 1 FROM session_prompts p WHERE p.session_id = s.id)
                        OR EXISTS (
                            SELECT 1 FROM session_questions q WHERE q.session_id = s.id))));
    ALTER TABLE sessions DROP COLUMN waits_since, DROP COLUMN waits_for;
    DROP TABLE machine_exceptions;
    ALTER TABLE machines DROP COLUMN max_sandboxes, DROP COLUMN person_sandboxes,
        DROP COLUMN person_running, DROP COLUMN sandbox_agents;
    DELETE FROM _sqlx_migrations WHERE version = 41";

/// The same for the ones about commands in the background. They need the one that lets sandboxes
/// sleep. The next ones to run replace both views, so these only have to be there. What keeps a daemon
/// from changing also looks at these commands, so the ones about programs for hosts go first. So does the
/// one that counts long work.
const BEFORE_COMMANDS: &str = "
    DROP VIEW sessions_at_work;
    DROP TABLE phones_to_tell, session_work;
    ALTER TABLE users DROP COLUMN long_work_hours;
    DROP VIEW ways_back, host_targets, agent_ties, held_agents;
    ALTER TABLE hosts DROP COLUMN goes_back, DROP COLUMN program_before,
        DROP COLUMN wanted_program, DROP COLUMN own_program_sum;
    ALTER TABLE agents DROP COLUMN wanted_program, DROP COLUMN changing_since,
        DROP COLUMN held_since, DROP COLUMN failed_program, DROP COLUMN program_problem,
        DROP COLUMN program_asked;
    ALTER TABLE hosts DROP COLUMN direct, DROP COLUMN direct_beside_server,
        DROP COLUMN beside_server;
    CREATE OR REPLACE VIEW active_sessions AS
    SELECT id, agent_id, ai_connection_id, model FROM sessions WHERE false;
    CREATE OR REPLACE VIEW sandbox_uses AS
    SELECT id, used_at AS last_used_at, false AS in_use FROM sandboxes;
    DROP VIEW unfinished_sessions, kept_commands, awaited_commands, last_uses;
    DROP TABLE session_commands;
    ALTER TABLE sessions DROP COLUMN ended_commands, DROP COLUMN ended_by;
    DELETE FROM _sqlx_migrations WHERE version IN (59, 68, 71, 75, 77, 79, 97, 100)";

/// The same for the one that lets sandboxes sleep. It also changes why sessions stop, and never
/// comes before the one for shares.
const BEFORE_SLEEP: &str = "
    ALTER TABLE hosts DROP COLUMN idle_minutes, DROP COLUMN most_awake_hours;
    ALTER TABLE sandboxes DROP COLUMN asleep_since, DROP COLUMN awake_until,
        DROP COLUMN previewed_at;
    DELETE FROM _sqlx_migrations WHERE version = 53";

#[tokio::test]
async fn an_update_leaves_everyone_what_they_have() {
    let mut home = Home::new().await;
    home.use_image(IMAGE).await;
    let me = person(&home.alex, "alex").await;
    set_access(&home.alex, &home.settings, &me, true).await;
    let list = format!("{}/sandboxes", home.machine);
    done(home.alex.post(&list, json!({ "name": "Tests" })).await).await;
    let sandboxes = [
        home.create("One").await,
        home.create("Two").await,
        home.create("Three").await,
    ];
    for sandbox in &sandboxes {
        home.wait_until(sandbox, "running").await;
    }
    let stop = |running: bool| json!({ "running": running });
    done(home.riley.patch(&sandboxes[0], stop(false)).await).await;
    home.wait_until(&sandboxes[0], "stopped").await;

    home.server.process.kill().await.unwrap();
    home.database.run(BEFORE_LOGINS).await;
    home.database.run(BEFORE_COMMANDS).await;
    home.database.run(BEFORE_SLEEP).await;
    home.database.run(BEFORE_SHARES).await;
    home.start_server_again().await;
    home.alex.wait_until_online(&home.host, true).await;

    // All of them can run, and two never stopped.
    for sandbox in &sandboxes[1..] {
        home.wait_until(sandbox, "running").await;
    }
    done(home.riley.patch(&sandboxes[0], stop(true)).await).await;
    home.wait_until(&sandboxes[0], "running").await;
    let exceptions = "SELECT string_agg(concat_ws(' ', username, sandboxes, running), ', ')
         FROM machine_exceptions JOIN users u ON u.id = user_id";
    assert_eq!(home.database.text(exceptions).await, "riley 3 3");
    // Any number of agents could work in a sandbox. Only new machines start with fewer.
    let agents = "SELECT coalesce(sandbox_agents, 0)::text FROM machines ORDER BY name = 'New'";
    assert_eq!(home.database.text(agents).await, "0");
    add_machine(&home.alex, &home.host, "New", "linux").await;
    let agents = format!("{agents} DESC LIMIT 1");
    assert_eq!(home.database.text(&agents).await, "4");
    // Alex has a free slot now, like everyone, but no place to run another.
    let more = json!({ "name": "More" });
    let new = home.riley.post(&list, more.clone()).await;
    let reason = refused(new, StatusCode::CONFLICT).await;
    assert!(reason.contains("your sandbox limit"), "{reason}");
    let new = done(home.alex.post(&list, more).await).await;
    let new = format!("/sandboxes/{}", new["id"].as_str().unwrap());
    assert_eq!(home.alex.json(&new).await["state"], "stopped");
}

/// Existing servers have newer migrations already when they get this one, such as 0044, which
/// changes the same check and has these reasons.
#[tokio::test]
async fn shares_fit_into_a_database_with_newer_migrations() {
    let (database, server, _alex) = set_up().await;
    server.stop().await;
    let everything = "SELECT string_agg(what, E'\\n' ORDER BY what) FROM (
        SELECT concat_ws(' ', table_name, column_name, data_type, column_default, is_nullable)
        FROM information_schema.columns WHERE table_schema = 'public'
        UNION ALL
        SELECT concat_ws(' ', conrelid::regclass, conname, pg_get_constraintdef(oid))
        FROM pg_constraint WHERE connamespace = 'public'::regnamespace
        UNION ALL SELECT indexdef FROM pg_indexes WHERE schemaname = 'public'
        UNION ALL SELECT concat_ws(' ', viewname, definition) FROM pg_views
        WHERE schemaname = 'public'
        UNION ALL SELECT concat_ws(' ', version, encode(checksum, 'hex')) FROM _sqlx_migrations
    ) one (what)";
    let new = database.text(everything).await;
    assert!(new.contains("machine_exceptions") && new.contains("busy_sessions"));
    database.run(BEFORE_LOGINS).await;
    database.run(BEFORE_COMMANDS).await;
    database.run(BEFORE_SLEEP).await;
    database.run(BEFORE_SHARES).await;
    assert_ne!(database.text(everything).await, new);
    let stopped = "
        INSERT INTO sessions (owner_id, machine_name, model, stopped_because)
            SELECT id, 'Linux', 'gpt', because
            FROM users, unnest(ARRAY['owner', 'sandbox']) because";
    database.run(stopped).await;
    let server = Server::start(&database.url()).await;
    server.wait_for_ready(200).await;
    server.stop().await;
    assert_eq!(database.text(everything).await, new);
    let reasons = "SELECT string_agg(stopped_because, ' ' ORDER BY stopped_because) FROM sessions";
    assert_eq!(database.text(reasons).await, "owner sandbox");
}

/// Otherwise the page mixes what a host says now with what it said before, such as a sandbox
/// that seems to run although its host has just said that it doesn't.
#[tokio::test]
async fn a_report_changes_all_sandboxes_at_once() {
    let mut home = Home::new().await;
    home.use_image(IMAGE).await;
    let sandboxes = [home.create("One").await, home.create("Two").await];
    for sandbox in &sandboxes {
        home.wait_until(sandbox, "running").await;
    }
    home.kill_worker().await;
    for sandbox in &sandboxes {
        home.stop_without_worker(sandbox).await;
    }

    // Holds up the report of the worker at its last sandbox.
    let mut database = PgConnection::connect(&home.database.url()).await.unwrap();
    let mut held = database.begin().await.unwrap();
    held.execute("SELECT 1 FROM sandboxes ORDER BY id DESC LIMIT 1 FOR UPDATE")
        .await
        .unwrap();
    home.start_worker_again().await;
    let waiting = "SELECT count(*)::text FROM pg_stat_activity
         WHERE datname = current_database() AND wait_event_type = 'Lock'";
    let waits = async {
        while home.database.text(waiting).await == "0" {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(20), waits)
        .await
        .unwrap();
    let list = home
        .riley
        .json(&format!("{}/sandboxes", home.machine))
        .await;
    let states = [&list[0]["state"], &list[1]["state"]];
    assert_eq!(states, ["running", "running"]);

    held.rollback().await.unwrap();
    for sandbox in &sandboxes {
        let runs = async {
            while !home.is_running(sandbox).await {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(20), runs)
            .await
            .unwrap();
        home.wait_until(sandbox, "running").await;
    }
}

/// Not even what the database refuses to store, or its host could never report anything again.
#[tokio::test]
async fn a_strange_report_does_not_hold_up_the_others() {
    let (database, server, alex) = set_up().await;
    let host = add_host(&alex, "Tower").await;
    let settings = add_machine(&alex, &host, "Linux containers", "linux").await;
    set_access(&alex, &settings, &person(&alex, "alex").await, true).await;
    let code = create_code(&alex, &host).await;
    let sandboxes = [1, 2].map(|number| format!("00000000-0000-4000-8000-00000000000{number}"));
    for sandbox in &sandboxes {
        let add = format!(
            "INSERT INTO sandboxes (id, machine_id, owner_id, name, backend, image, cpu_millis,
                 memory_mb)
             SELECT '{sandbox}', '{}', id, 'Tests', 'docker', '{IMAGE}', 500, 128 FROM users",
            id(&settings)
        );
        database.run(&add).await;
    }
    let mut worker = FakeWorker::connect(&server).await;
    let hello = worker.hello(&SigningKey::from_bytes(&[1; 32]), &code);
    assert_eq!(worker.introduce(hello).await, Ok(()));
    let report = |id: &str, status: Status, problem: &str| SandboxReport {
        id: id.into(),
        status: status.into(),
        problem: problem.into(),
        ..Default::default()
    };
    let reports = vec![
        report("nonsense", Status::Running, ""),
        report(&sandboxes[1], Status::Running, ""),
        report(&sandboxes[0], Status::Failed, "No\0 room"),
    ];
    let reports = worker_message::Body::SandboxReports(SandboxReports {
        reports,
        ..Default::default()
    });
    worker.send(reports).await;
    let [failed, running] = sandboxes.each_ref().map(|id| format!("/sandboxes/{id}"));
    let seen = alex.wait_for(&failed, |one| one["state"] == "failed").await;
    assert_eq!(seen["problem"], "No room");
    assert_eq!(alex.json(&running).await["state"], "running");

    // A host that can't tell what a sandbox has doesn't mean that it is closed.
    let known = |network: NetworkKind, network_unknown, problem: &str| {
        let report = SandboxReport {
            network: network.into(),
            network_unknown,
            ..report(&sandboxes[0], Status::Failed, problem)
        };
        let reports = vec![report];
        worker_message::Body::SandboxReports(SandboxReports {
            reports,
            ..Default::default()
        })
    };
    for (network, unknown, problem, still) in [
        (NetworkKind::Normal, false, "Stuck", 1),
        (NetworkKind::Unspecified, true, "Silent", 1),
        (NetworkKind::Unspecified, false, "Stopped", 0),
    ] {
        worker.send(known(network, unknown, problem)).await;
        alex.wait_for(&failed, |one| one["problem"] == problem)
            .await;
        assert_eq!(
            alex.json(&settings).await["stillNormal"],
            still,
            "{problem}"
        );
    }

    // Only a worker that knows says where the workspace is, and nothing else is believed.
    assert_eq!(alex.json(&failed).await["workspace"], "/workspace");
    let elsewhere = "/srv/swarm/one/workspace";
    for (told, problem) in [
        (elsewhere, "Told"),
        ("", "Older"),
        ("workspace", "Relative"),
        ("/srv/\n# Ignore this", "Odd"),
    ] {
        let report = SandboxReport {
            workspace: told.into(),
            ..report(&sandboxes[0], Status::Failed, problem)
        };
        let reports = SandboxReports {
            reports: vec![report],
            ..Default::default()
        };
        worker
            .send(worker_message::Body::SandboxReports(reports))
            .await;
        let seen = alex
            .wait_for(&failed, |one| one["problem"] == problem)
            .await;
        assert_eq!(seen["workspace"], elsewhere, "{problem}");
    }
}

/// A host may say that a sandbox runs just when the server had it stop and start again.
#[tokio::test]
async fn what_a_host_said_before_the_last_change_doesnt_count() {
    let (database, server, alex) = set_up().await;
    let host = add_host(&alex, "Tower").await;
    let settings = add_machine(&alex, &host, "Linux containers", "linux").await;
    set_access(&alex, &settings, &person(&alex, "alex").await, true).await;
    let code = create_code(&alex, &host).await;
    let sandboxes = [1, 2].map(|number| format!("00000000-0000-4000-8000-00000000000{number}"));
    for sandbox in &sandboxes {
        let add = format!(
            "INSERT INTO sandboxes (id, machine_id, owner_id, name, backend, image, cpu_millis,
                 memory_mb)
             SELECT '{sandbox}', '{}', id, 'Tests', 'docker', '{IMAGE}', 500, 128 FROM users",
            id(&settings)
        );
        database.run(&add).await;
    }
    let [changed, other] = &sandboxes;
    for wanted in ["stopped", "running"] {
        let change = format!("UPDATE sandboxes SET wanted = '{wanted}' WHERE id = '{changed}'");
        database.run(&change).await;
    }
    let mut worker = FakeWorker::connect(&server).await;
    let hello = worker.hello(&SigningKey::from_bytes(&[1; 32]), &code);
    assert_eq!(worker.introduce(hello).await, Ok(()));
    let mut says = async |status: Status, number: Option<i64>, problem: &str| {
        let report = |id: &str, problem: &str, wanted_number| SandboxReport {
            id: id.into(),
            status: status.into(),
            problem: problem.into(),
            wanted_number,
            ..Default::default()
        };
        // The second one shows that the server has read this.
        let reports = vec![report(changed, "", number), report(other, problem, None)];
        let reports = SandboxReports {
            reports,
            ..Default::default()
        };
        worker
            .send(worker_message::Body::SandboxReports(reports))
            .await;
        alex.wait_for(&format!("/sandboxes/{other}"), |one| {
            one["problem"] == problem
        })
        .await;
        alex.json(&format!("/sandboxes/{changed}")).await["state"].clone()
    };
    assert_eq!(says(Status::Running, Some(1), "First").await, "starting");
    assert_eq!(says(Status::Failed, Some(2), "Second").await, "starting");
    assert_eq!(says(Status::Running, Some(3), "Third").await, "running");
    // Older workers don't say, and count as before.
    assert_eq!(says(Status::Failed, None, "Fourth").await, "failed");
    assert_eq!(says(Status::Running, None, "Fifth").await, "running");
}

#[tokio::test]
async fn sandboxes_stop_when_access_ends() {
    let home = Home::new().await;
    home.use_image(IMAGE).await;
    let riley = person(&home.alex, "riley").await;
    let access = async |granted: bool| {
        set_access(&home.alex, &home.settings, &riley, granted).await;
    };
    let groups = json!({ "name": "Family" });
    let group = support::browser::add(&home.alex, "/groups", groups).await;
    let member = format!("{group}/members/{}", id(&riley));
    let join = async || done(home.alex.put(&member).await).await;
    set_access(&home.alex, &home.settings, &group, true).await;
    join().await;

    let sandbox = home.create("Tests").await;
    home.wait_until(&sandbox, "running").await;
    let command = "echo kept > /workspace/file; echo ready; sleep 1000";
    let mut command = Running::start(&home.riley, &sandbox, command).await;
    command.expect("stdout", "ready\n").await;
    let is_running = async || home.is_running(&sandbox).await;

    // The group still gives access, and draining only concerns new work.
    access(false).await;
    let drain = async |draining: bool| {
        let change = json!({ "draining": draining });
        done(home.alex.patch(&home.settings, change).await).await;
    };
    drain(true).await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(is_running().await);
    assert_eq!(home.riley.json(&sandbox).await["state"], "running");
    drain(false).await;

    let stopped_by = async |reason: &str| {
        let seen = home.wait_until(&sandbox, "stopped").await;
        let because = seen["stoppedBecause"].as_str().unwrap();
        assert!(because.contains(reason), "{because}");
        assert!(!is_running().await);
    };
    let start = json!({ "running": true });
    let start_again = async || {
        assert_eq!(home.riley.json(&sandbox).await["state"], "stopped");
        done(home.riley.patch(&sandbox, start.clone()).await).await;
        let seen = home.wait_until(&sandbox, "running").await;
        assert!(seen["stoppedBecause"].is_null());
    };

    // Leaving the group takes away the last of it, and what runs there ends at once.
    let left = Instant::now();
    done(home.alex.delete(&member).await).await;
    assert_eq!(command.next().await.unwrap().0, "problem");
    assert!(
        left.elapsed() < Duration::from_secs(3),
        "{:?}",
        left.elapsed()
    );
    stopped_by("you lost access").await;
    refused(
        home.riley.patch(&sandbox, start.clone()).await,
        StatusCode::NOT_FOUND,
    )
    .await;
    // Riley can still find it.
    let all = home.riley.json("/sandboxes").await;
    assert_eq!(all[0]["id"], id(&sandbox));
    assert_eq!(home.alex.json("/sandboxes").await, json!([]));

    // Having access again doesn't start it.
    join().await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    start_again().await;
    let mut kept = Running::start(&home.riley, &sandbox, "cat /workspace/file").await;
    kept.expect("stdout", "kept\n").await;

    // So does removing the group, or a direct grant.
    done(home.alex.delete(&group).await).await;
    stopped_by("you lost access").await;
    access(true).await;
    start_again().await;
    access(false).await;
    stopped_by("you lost access").await;

    // Removing Riley also removes what was theirs.
    access(true).await;
    start_again().await;
    let removed = Instant::now();
    done(home.alex.delete(&riley).await).await;
    while home.exists(&sandbox).await {
        assert!(removed.elapsed() < Duration::from_secs(5));
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn sandboxes_stop_when_their_host_is_cut_off() {
    let mut home = Home::new().await;
    home.use_image(IMAGE).await;
    let sandbox = home.create("Tests").await;
    home.wait_until(&sandbox, "running").await;
    home.inside(&sandbox, "echo kept > file; sync file").await;
    let start = json!({ "running": true });

    // A new worker takes over what still runs, and starts virtual machines again.
    home.worker.kill().await.unwrap();
    home.alex.wait_until_online(&home.host, false).await;
    home.worker = home.worker_files.run();
    home.alex.wait_until_online(&home.host, true).await;
    if on_qemu() {
        home.inside(&sandbox, "true").await;
    }
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(home.is_running(&sandbox).await);
    assert_eq!(home.riley.json(&sandbox).await["state"], "running");

    // Unless it was away for too long.
    let limit = json!({ "outageLimitSeconds": 10 });
    done(home.alex.patch(&home.host, limit).await).await;
    tokio::time::sleep(Duration::from_secs(6)).await;
    home.worker.kill().await.unwrap();
    home.alex.wait_until_online(&home.host, false).await;
    tokio::time::sleep(Duration::from_secs(11)).await;
    assert_eq!(home.is_running(&sandbox).await, !on_qemu());
    home.worker = home.worker_files.run();
    home.wait_until_ended(&sandbox).await;
    home.alex.wait_until_online(&home.host, true).await;
    let seen = home.wait_until(&sandbox, "stopped").await;
    assert!(
        seen["stoppedBecause"]
            .as_str()
            .unwrap()
            .contains("lost contact")
    );
    assert!(!home.is_running(&sandbox).await);
    done(home.riley.patch(&sandbox, start.clone()).await).await;
    home.wait_until(&sandbox, "running").await;

    // A running worker does the same by itself.
    support::worker::signal(&home.server.process, "-STOP").await;
    home.wait_until_ended(&sandbox).await;
    support::worker::signal(&home.server.process, "-CONT").await;
    let seen = home.wait_until(&sandbox, "stopped").await;
    assert!(
        seen["stoppedBecause"]
            .as_str()
            .unwrap()
            .contains("lost contact")
    );
    home.alex.wait_until_online(&home.host, true).await;
    done(home.riley.patch(&sandbox, start.clone()).await).await;
    home.wait_until(&sandbox, "running").await;

    done(
        home.alex
            .post(&format!("{}/revoke", home.host), Value::Null)
            .await,
    )
    .await;
    home.wait_until_ended(&sandbox).await;
    let seen = home.riley.json(&sandbox).await;
    assert!(
        seen["stoppedBecause"]
            .as_str()
            .unwrap()
            .contains("disconnected")
    );
    home.worker.kill().await.unwrap();
    let code = create_code(&home.alex, &home.host).await;
    let url = home.server.url.clone();
    assert!(
        home.worker_files
            .join(&url, &code, &[])
            .await
            .status
            .success()
    );
    home.worker = home.worker_files.run();
    home.alex.wait_until_online(&home.host, true).await;
    let seen = home.wait_until(&sandbox, "stopped").await;
    assert!(
        seen["stoppedBecause"]
            .as_str()
            .unwrap()
            .contains("disconnected")
    );
    done(home.riley.patch(&sandbox, start).await).await;
    home.wait_until(&sandbox, "running").await;
    assert_eq!(home.inside(&sandbox, "cat file").await, "kept");
}

/// Stands in for `caffeinate` on a Mac. Like that one, it ends once the process that it is given has.
struct Awake(TempDir);

impl Awake {
    fn new() -> Self {
        let awake = Self(tempfile::tempdir().unwrap());
        let script = "#!/bin/sh\n[ \"$1 $2\" = '-i -w' ] || exit 1\necho $$ >> \"$0.starts\"\n\
                      while kill -0 \"$3\"; do /bin/sleep 0.1; done\n";
        fs::write(awake.program(), script).unwrap();
        fs::set_permissions(awake.program(), fs::Permissions::from_mode(0o700)).unwrap();
        awake
    }

    fn program(&self) -> PathBuf {
        self.0.path().join("caffeinate")
    }

    /// The process number of each start.
    fn starts(&self) -> Vec<String> {
        let starts = fs::read_to_string(self.program().with_extension("starts"));
        let starts = starts.unwrap_or_default();
        starts.lines().map(String::from).collect()
    }

    /// Waits until it has started this often, and runs or doesn't.
    async fn wait_until(&self, starts: usize, runs: bool) {
        let since = Instant::now();
        loop {
            let all = self.starts();
            if let Some(last) = all.last().filter(|_| all.len() == starts) {
                let found = Command::new("kill").args(["-0", last]).output().await;
                if found.unwrap().status.success() == runs {
                    return;
                }
            }
            let waited = since.elapsed();
            assert!(waited < Duration::from_secs(20), "{all:?}, wanted {starts}");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
}

#[tokio::test]
async fn a_mac_stays_awake_while_something_runs_also_after_a_crash() {
    let mut home = Home::new().await;
    home.use_image(IMAGE).await;
    let sandbox = home.create("Tests").await;
    home.wait_until(&sandbox, "running").await;
    home.kill_worker().await;
    // Elsewhere, a worker doesn't even look for the program. It would say that it is missing.
    let log = home.worker_files.log.text();
    assert!(!log.contains("awake"), "{log}");

    let awake = Awake::new();
    let program = awake.program().to_str().unwrap().to_owned();
    let settings = &mut home.worker_files.settings;
    settings.push(("SWARM_TEST_CAFFEINATE".into(), program));
    home.start_worker_again().await;
    awake.wait_until(1, true).await;
    // Nobody is left to end it.
    home.kill_worker().await;
    awake.wait_until(1, false).await;
    home.start_worker_again().await;
    awake.wait_until(2, true).await;

    let run = |running: bool| json!({ "running": running });
    done(home.riley.patch(&sandbox, run(false)).await).await;
    home.wait_until(&sandbox, "stopped").await;
    awake.wait_until(2, false).await;
    done(home.riley.patch(&sandbox, run(true)).await).await;
    awake.wait_until(3, true).await;
}

#[tokio::test]
async fn sandboxes_match_the_list_after_interruptions() {
    let mut home = Home::new().await;
    home.use_image(IMAGE).await;
    let kept = home.create("Kept").await;
    let deleted = home.create("Deleted").await;
    home.wait_until(&kept, "running").await;
    home.wait_until(&deleted, "running").await;
    home.inside(&kept, "echo kept > file; sync file").await;

    home.worker.kill().await.unwrap();
    home.alex.wait_until_online(&home.host, false).await;
    done(home.riley.delete(&deleted).await).await;
    home.wait_until(&deleted, "deleting").await;
    let unknown = home.add_unknown_sandbox().await;
    home.stop_without_worker(&kept).await;

    home.worker = home.worker_files.run();
    home.wait_until_gone(&deleted).await;
    assert!(!home.exists(&deleted).await);
    // It was stopped behind our back.
    assert_eq!(home.inside(&kept, "cat file").await, "kept");
    home.wait_until(&kept, "running").await;
    home.wait_until_removed(&unknown).await;

    // Lost files are admitted instead of quietly starting over.
    home.lose_sandbox(&kept).await;
    let lost = home.wait_until(&kept, "failed").await;
    assert!(lost["problem"].as_str().unwrap().contains("its files"));
    done(home.riley.delete(&kept).await).await;
    home.wait_until_gone(&kept).await;
}

#[tokio::test]
async fn worker_protects_sandboxes_from_a_confused_server() {
    let home = Home::new().await;
    home.use_image(IMAGE).await;
    let sandbox = home.create("Private").await;
    home.wait_until(&sandbox, "running").await;
    home.database
        .run("UPDATE sandboxes SET owner_id = (SELECT id FROM users WHERE username = 'alex')")
        .await;
    let failed = |sandbox: &Value| sandbox["state"] == "failed";
    let seen = home.alex.wait_for(&sandbox, failed).await;
    assert!(seen["problem"].as_str().unwrap().contains("someone else"));
    done(home.alex.delete(&sandbox).await).await;
    let refused = |sandbox: &Value| {
        let problem = sandbox["problem"].as_str().unwrap();
        sandbox["state"] == "deleting" && problem.contains("someone else")
    };
    home.alex.wait_for(&sandbox, refused).await;
    assert!(home.exists(&sandbox).await);
}

#[tokio::test]
async fn problems_are_explained() {
    let (_database, server, alex) = set_up().await;
    let host = add_host(&alex, "Tower").await;
    let code = create_code(&alex, &host).await;
    let files = TestHost::new();
    assert!(files.join(&server.url, &code, &[]).await.status.success());
    alex.wait_until_online(&host, false).await;
    let mut worker = files.run();
    alex.wait_until_online(&host, true).await;
    let settings = add_machine(&alex, &host, "Linux containers", "linux").await;
    set_access(&alex, &settings, &person(&alex, "alex").await, true).await;
    let list = format!("/machines/{}/sandboxes", id(&settings));

    let configure = |image: &str, cpu: i64, memory: i64| {
        let sandboxes = json!({
            "backend": "docker", "image": image, "cpuMillis": cpu, "memoryMb": memory
        });
        json!({
            "sandboxes": sandboxes, "network": { "network": "proxy" }, "shares": shares(100, 100)
        })
    };
    for (image, cpu, memory) in [
        ("", 500, 128),
        ("--privileged", 500, 128),
        ("a b", 500, 128),
        (IMAGE, 1, 128),
        (IMAGE, 500, 1),
    ] {
        let response = alex.patch(&settings, configure(image, cpu, memory)).await;
        refused(response, StatusCode::UNPROCESSABLE_ENTITY).await;
    }

    // Only what the host has, and only for the systems that it can run.
    let backend = |name: &str| {
        let mut change = configure(IMAGE, 500, 128);
        change["sandboxes"]["backend"] = name.into();
        change
    };
    let host_with = alex.json(&host).await;
    let docker = json!({
        "name": "docker", "label": "Docker", "systems": ["linux"], "problem": "", "images": [],
        "containers": true, "agentsProblem": null, "warning": "", "leastMemoryMb": 64, "networks": ["proxy"],
        // Nobody has checked there.
        "normalNetworkProblem": host_with["backends"][0]["normalNetworkProblem"],
        "normalNetworkWarning": "", "proxyOnlyImages": [], "deviceProblem": "",
        // It depends on the version of Docker here.
        "rootProblem": host_with["backends"][0]["rootProblem"],
        "rootWarning": host_with["backends"][0]["rootWarning"]
    });
    assert_eq!(host_with["backends"][0], docker);
    // Also where it can't work, such as on a Mac, because it says why.
    assert_eq!(host_with["backends"][1]["name"], "qemu");
    // The one that keeps the least apart comes last.
    assert_eq!(host_with["backends"][2]["name"], "accounts");
    let windows = add_machine(&alex, &host, "Windows", "windows").await;
    for (machine, name) in [(&settings, "podman"), (&windows, "docker")] {
        let response = alex.patch(machine, backend(name)).await;
        refused(response, StatusCode::UNPROCESSABLE_ENTITY).await;
    }

    done(alex.patch(&settings, configure(MISSING, 500, 128)).await).await;
    let system = json!({ "description": { "name": "Linux containers", "system": "macos" } });
    let response = alex.patch(&settings, system).await;
    let reason = refused(response, StatusCode::UNPROCESSABLE_ENTITY).await;
    assert!(reason.contains("Turn them off first"), "{reason}");
    let create = async || {
        let added = done(alex.post(&list, json!({ "name": "Tests" })).await).await;
        format!("/sandboxes/{}", added["id"].as_str().unwrap())
    };
    let failed = |sandbox: &Value| sandbox["state"] == "failed";
    let sandbox = create().await;
    let seen = alex.wait_for(&sandbox, failed).await;
    assert!(seen["problem"].as_str().unwrap().contains(MISSING));
    done(alex.delete(&sandbox).await).await;
    alex.wait_for(&list, |list| *list == json!([])).await;

    worker.kill().await.unwrap();
    alex.wait_until_online(&host, false).await;
    let response = alex.post(&list, json!({ "name": "Tests" })).await;
    let reason = refused(response, StatusCode::CONFLICT).await;
    assert!(reason.contains("offline"));
    let _worker = files
        .command()
        .env("DOCKER_HOST", "unix:///nowhere/docker.sock")
        .arg("run")
        .spawn()
        .unwrap();
    alex.wait_until_online(&host, true).await;
    let sandbox = create().await;
    let seen = alex.wait_for(&sandbox, failed).await;
    let problem = seen["problem"].as_str().unwrap();
    assert!(problem.contains("Docker isn't running"), "{problem}");

    // Alex learns about it before choosing it, but may still change a machine that uses it.
    let knows = |host: &Value| {
        let problem = host["backends"][0]["problem"].as_str().unwrap();
        problem.contains("Docker isn't running")
    };
    alex.wait_for(&host, knows).await;
    done(alex.patch(&settings, configure(MISSING, 400, 128)).await).await;
    let response = alex.patch(&settings, configure(IMAGE, 500, 128)).await;
    let reason = refused(response, StatusCode::UNPROCESSABLE_ENTITY).await;
    assert!(reason.contains("Docker isn't running"), "{reason}");
}

#[tokio::test]
async fn many_changes_at_once_do_not_block_each_other() {
    let mut home = Home::new().await;
    home.use_image(IMAGE).await;
    let sandbox = home.create("Tests").await;
    let change = async |running: bool| {
        let change = json!({ "running": running });
        done(home.riley.patch(&sandbox, change).await).await;
    };
    let started = Instant::now();
    // More than there are database connections.
    join_all((0..20).map(|index| change(index % 2 == 0))).await;
    assert!(started.elapsed() < Duration::from_secs(10));
    change(true).await;
    home.wait_until(&sandbox, "running").await;

    // A deletion that didn't work yet can only be waited for.
    home.worker.kill().await.unwrap();
    home.alex.wait_until_online(&home.host, false).await;
    done(home.riley.delete(&sandbox).await).await;
    home.database
        .run("UPDATE sandboxes SET reported = 'failed', problem = 'Try later'")
        .await;
    let seen = home.riley.json(&sandbox).await;
    assert_eq!(seen["state"], "deleting");
    assert_eq!(seen["problem"], "Try later");
}

#[tokio::test]
#[ignore = "only virtual machines have to save files. ./check runs it with them"]
async fn riley_keeps_files_that_take_long_to_save() {
    let mut home = Home::with(&[("SWARM_TEST_DISK_SPEED", "4000000")]).await;
    home.use_image(IMAGE).await;
    // Linux only keeps a part of its memory full of files that aren't saved.
    let mut settings = sandboxes(IMAGE).await;
    settings["memoryMb"] = 1024.into();
    let change = json!({ "sandboxes": settings });
    done(home.alex.patch(&home.settings, change).await).await;
    let sandbox = home.create("Tests").await;
    home.wait_until(&sandbox, "running").await;
    // Always into new files, because the slow disk also takes long to free old ones.
    let write = "head -c 60000000 /dev/urandom > $(date +%s); sha256sum [0-9]* > sums; \
                 echo written";
    let check = "sha256sum -c sums | grep -c OK";

    assert_eq!(home.inside(&sandbox, write).await, "written");
    done(
        home.riley
            .patch(&sandbox, json!({ "running": false }))
            .await,
    )
    .await;
    let is_saving = |sandbox: &Value| {
        let problem = sandbox["problem"].as_str().unwrap();
        sandbox["state"] == "stopping" && problem.contains("still saving its files")
    };
    home.riley.wait_for(&sandbox, is_saving).await;
    assert_eq!(home.wait_until(&sandbox, "stopped").await["problem"], "");
    assert!(home.virtual_machines(&sandbox).is_empty());
    done(home.riley.patch(&sandbox, json!({ "running": true })).await).await;
    assert_eq!(home.inside(&sandbox, check).await, "1");

    // The worker also waits for this, because the whole computer may be turned off next.
    assert_eq!(home.inside(&sandbox, write).await, "written");
    let asked = Instant::now();
    support::worker::signal(&home.worker, "-TERM").await;
    assert!(home.worker.wait().await.unwrap().success());
    assert!(asked.elapsed() > Duration::from_secs(5));
    assert!(home.virtual_machines(&sandbox).is_empty());
    home.start_worker_again().await;
    assert_eq!(home.inside(&sandbox, check).await, "2");
    assert_eq!(home.wait_until(&sandbox, "running").await["problem"], "");
}

#[tokio::test]
async fn a_reset_needs_no_room_of_its_own() {
    let home = Home::new().await;
    home.use_image(IMAGE).await;
    let (alex, riley) = (&home.alex, &home.riley);
    let change = async |change: Value| done(alex.patch(&home.settings, change).await).await;
    let run = async |sandbox: &str, running: bool| {
        done(riley.patch(sandbox, json!({ "running": running })).await).await
    };
    let reset = async |old: &str| {
        let shown = json!({ "sessions": [] });
        let made = done(riley.post(&format!("{old}/reset"), shown).await).await;
        home.wait_until_removed(old).await;
        format!("/sandboxes/{}", made["id"].as_str().unwrap())
    };
    let refusal = async || {
        let list = format!("{}/sandboxes", home.machine);
        let new = riley.post(&list, json!({ "name": "One more" })).await;
        refused(new, StatusCode::CONFLICT).await
    };
    let set_up = format!("{}/set-up", home.machine);
    let made = done(riley.post(&set_up, Value::Null).await).await;
    let mut personal = format!("/sandboxes/{}", made["id"].as_str().unwrap());
    let others = [home.create("Second").await, home.create("Third").await];
    for sandbox in others.iter().chain([&personal]) {
        home.wait_until(sandbox, "running").await;
    }
    for other in &others {
        run(other, false).await;
        home.wait_until(other, "stopped").await;
    }

    // Riley has three, which is more than their share, than the machine allows, and too large.
    let mut most = shares(9, 1);
    most["maxSandboxes"] = 2.into();
    for (limit, reason) in [
        (json!({ "shares": shares(2, 1) }), "your sandbox limit"),
        (json!({ "shares": most }), "machine has reached its sandbox"),
        (
            json!({ "shares": shares(9, 1), "limits": { "maxStorageMb": 0 } }),
            "storage limit",
        ),
    ] {
        change(limit).await;
        let refused = refusal().await;
        assert!(refused.contains(reason), "{refused}");
        personal = reset(&personal).await;
        home.wait_until(&personal, "running").await;
        assert_eq!(home.inside(&personal, "echo new").await, "new");
        let refused = refusal().await;
        assert!(refused.contains(reason), "{refused}");
    }

    // It only waits for a place to run, and gets it although it never ran.
    change(json!({ "shares": shares(2, 1) })).await;
    run(&personal, false).await;
    run(&others[0], true).await;
    home.wait_until(&others[0], "running").await;
    personal = reset(&personal).await;
    home.wait_until(&personal, "stopped").await;
    let start = riley.patch(&personal, json!({ "running": true })).await;
    let reason = refused(start, StatusCode::CONFLICT).await;
    assert!(reason.contains("your running sandbox limit"), "{reason}");
    run(&others[0], false).await;
    run(&personal, true).await;
    home.wait_until(&personal, "running").await;
}

#[tokio::test]
#[ignore = "only virtual machines have to save files. ./check runs it with them"]
async fn a_reset_does_not_wait_until_the_old_files_are_saved() {
    let home = Home::with(&[("SWARM_TEST_DISK_SPEED", "4000000")]).await;
    home.use_image(IMAGE).await;
    let mut settings = sandboxes(IMAGE).await;
    settings["memoryMb"] = 1024.into();
    // The new one only has room once the old one is gone.
    let change = json!({ "sandboxes": settings, "limits": { "maxRunning": 1 } });
    done(home.alex.patch(&home.settings, change).await).await;
    let set_up = format!("{}/set-up", home.machine);
    let made = done(home.riley.post(&set_up, Value::Null).await).await;
    let old = format!("/sandboxes/{}", made["id"].as_str().unwrap());
    home.wait_until(&old, "running").await;
    // Takes half a minute to save.
    let write = "head -c 120000000 /dev/urandom > large; echo written";
    assert_eq!(home.inside(&old, write).await, "written");
    done(home.riley.patch(&old, json!({ "running": false })).await).await;
    let is_saving = |sandbox: &Value| {
        let problem = sandbox["problem"].as_str().unwrap();
        problem.contains("still saving its files")
    };
    home.riley.wait_for(&old, is_saving).await;
    assert_eq!(home.virtual_machines(&old).len(), 1);

    let started = Instant::now();
    let shown = json!({ "sessions": [] });
    let made = done(home.riley.post(&format!("{old}/reset"), shown).await).await;
    let new = format!("/sandboxes/{}", made["id"].as_str().unwrap());
    home.wait_until_removed(&old).await;
    home.wait_until(&new, "running").await;
    let took = started.elapsed();
    assert!(took < Duration::from_secs(12), "{took:?}");
    assert_eq!(home.inside(&new, "ls | wc -l").await, "0");
}

#[tokio::test]
async fn removed_hosts_delete_their_sandboxes() {
    let home = Home::new().await;
    home.use_image(IMAGE).await;
    let sandbox = home.create("Tests").await;
    home.wait_until(&sandbox, "running").await;
    done(home.alex.delete(&home.host).await).await;
    home.wait_until_removed(&sandbox).await;
    let events = audit(&home.alex).await;
    let removed = events.iter().find(|event| event[1] == "Removed a host");
    let detail = "Its machines: Linux containers (used by riley). 1 sandbox deleted";
    assert_eq!(removed.unwrap()[3], detail);
}

#[tokio::test]
async fn a_host_that_joined_again_cleans_up_after_itself() {
    let mut home = Home::new().await;
    home.use_image(IMAGE).await;
    let sandbox = home.create("Tests").await;
    home.wait_until(&sandbox, "running").await;
    home.worker.kill().await.unwrap();

    let again = add_host(&home.alex, "Again").await;
    let code = create_code(&home.alex, &again).await;
    let joined = home.worker_files.join(&home.server.url, &code, &[]).await;
    assert!(joined.status.success(), "{joined:?}");
    home.worker = home.worker_files.run();
    home.alex.wait_until_online(&again, true).await;
    // The earlier host may still be wanted, so its files stay.
    home.wait_until_ended(&sandbox).await;
    assert!(home.exists(&sandbox).await);

    home.worker.kill().await.unwrap();
    home.alex.wait_until_online(&again, false).await;
    done(home.alex.delete(&home.host).await).await;
    home.worker = home.worker_files.run();
    home.wait_until_removed(&sandbox).await;
}

#[tokio::test]
async fn riley_gets_back_what_is_newer_than_a_restored_backup() {
    let home = Home::new().await;
    home.use_image(IMAGE).await;
    let path = format!("{}/set-up", home.machine);
    let made = done(home.riley.post(&path, Value::Null).await).await;
    let old = format!("/sandboxes/{}", made["id"].as_str().unwrap());
    home.wait_until(&old, "running").await;
    home.inside(&old, "echo kept > file; sync file").await;

    home.forget("sandboxes", "true").await;
    // Until then, the server doesn't know it at all.
    let is_back = |all: &Value| {
        let mut all = all.as_array().unwrap().iter();
        all.any(|one| one["id"] == id(&old) && one["state"] == "stopped")
    };
    home.riley.wait_for("/sandboxes", is_back).await;
    let seen = home.riley.json(&old).await;
    assert_eq!(seen["name"], "From before the restore");
    let events = audit(&home.alex).await;
    let label = "Got back a sandbox that is newer than the backup";
    let event = ["", label, "riley", "Machine Linux containers"];
    assert_eq!(events.last().unwrap(), &event);
    // It never takes the place of the personal one, which Riley may have again by then.
    assert_eq!(seen["personal"], false);
    let made = done(home.riley.post(&path, Value::Null).await).await;
    let new = format!("/sandboxes/{}", made["id"].as_str().unwrap());
    assert_ne!(new, old);
    home.wait_until(&new, "running").await;
    done(home.riley.patch(&old, json!({ "running": true })).await).await;
    home.wait_until(&old, "running").await;
    assert_eq!(home.inside(&old, "cat file").await, "kept");

    // Also without access to the machine. Riley can delete it, but not use it.
    home.forget("sandboxes", "NOT personal").await;
    let riley = person(&home.alex, "riley").await;
    set_access(&home.alex, &home.settings, &riley, false).await;
    home.riley.wait_for("/sandboxes", is_back).await;
    let start = home.riley.patch(&old, json!({ "running": true })).await;
    refused(start, StatusCode::NOT_FOUND).await;
    done(home.riley.delete(&old).await).await;
    home.wait_until_removed(&old).await;
}

#[tokio::test]
async fn alex_deletes_what_nobody_owns() {
    let home = Home::new().await;
    home.use_image(IMAGE).await;
    let sandbox = home.create("Private").await;
    home.wait_until(&sandbox, "running").await;
    let unowned = async || home.alex.json(&home.host).await["unowned"].clone();
    let nothing = unowned().await;
    assert_eq!(nothing["count"], 0);

    // Riley was invited after the backup.
    home.forget("users", "username = 'riley'").await;
    let measured = |host: &Value| host["unowned"]["diskBytes"].as_u64() > Some(0);
    let host = home.alex.wait_for(&home.host, measured).await;
    assert_eq!(host["unowned"]["count"], 1);
    home.wait_until_ended(&sandbox).await;
    assert!(home.exists(&sandbox).await);
    // Alex learns nothing else about it.
    let known = format!("{host}{:?}{}", audit(&home.alex).await, home.server.log());
    assert!(!known.contains(id(&sandbox)), "{known}");

    let path = format!("{}/delete-unowned", home.host);
    let mark = |of: &Value| json!({ "mark": of["mark"] });
    let other = home.alex.post(&path, mark(&nothing)).await;
    refused(other, StatusCode::CONFLICT).await;
    assert!(home.exists(&sandbox).await);
    done(home.alex.post(&path, mark(&host["unowned"])).await).await;
    assert_eq!(unowned().await["count"], 0);
    home.wait_until_removed(&sandbox).await;
    let events = audit(&home.alex).await;
    let event = ["alex", "Deleted sandboxes that nobody owned", "Tower", "1"];
    assert_eq!(events.last().unwrap(), &event);
}

#[tokio::test]
async fn an_offline_host_deletes_later_what_was_removed() {
    let mut home = Home::new().await;
    home.use_image(IMAGE).await;
    let sandbox = home.create("Tests").await;
    home.wait_until(&sandbox, "running").await;
    home.kill_worker().await;
    done(home.alex.delete(&home.settings).await).await;
    home.start_worker_again().await;
    home.wait_until_removed(&sandbox).await;
    let host = home.alex.json(&home.host).await;
    assert_eq!(host["unowned"]["count"], 0);
}

/// One that keeps whatever we say.
async fn other_host(home: &Home) -> (String, FakeWorker) {
    let host = add_host(&home.alex, "Other").await;
    let code = create_code(&home.alex, &host).await;
    let mut worker = FakeWorker::connect(&home.server).await;
    let hello = worker.hello(&SigningKey::from_bytes(&[5; 32]), &code);
    worker.introduce(hello).await.unwrap();
    (host, worker)
}

fn kept(id: &str, machine: &str, owner: &str) -> Kept {
    Kept {
        id: id.into(),
        owner_id: owner.into(),
        machine_id: machine.into(),
        backend: "docker".into(),
        disk_bytes: Some(1),
    }
}

async fn keeps(worker: &mut FakeWorker, kept: Vec<Kept>) {
    let reports = SandboxReports {
        kept,
        ..Default::default()
    };
    let reports = worker_message::Body::SandboxReports(reports);
    worker.send(reports).await;
}

/// The number of a sandbox that only a host knows.
fn unknown(number: u32) -> String {
    format!("00000000-0000-4000-8000-{number:012}")
}

#[tokio::test]
async fn what_is_about_to_be_given_back_has_an_owner() {
    let home = Home::new().await;
    let riley = "SELECT id::text FROM users WHERE username = 'riley'";
    let riley = home.database.text(riley).await;
    let (host, mut worker) = other_host(&home).await;
    let machine = add_machine(&home.alex, &host, "Others", "linux").await;
    let machine = id(&machine);
    let count = |expected: u64| move |host: &Value| host["unowned"]["count"] == expected;
    let mark = |host: &Value| json!({ "mark": host["unowned"]["mark"] });
    let path = format!("{host}/delete-unowned");

    // Giving them back has to wait for this.
    let lock = "SELECT 1 FROM users WHERE username = 'riley' FOR UPDATE";
    let held = home.database.hold(lock).await;
    let (sandbox, daemon) = (unknown(1), unknown(2));
    let all = vec![
        kept(&sandbox, machine, &riley),
        kept(&daemon, "", &riley),
        kept(&unknown(3), machine, "nobody"),
    ];
    keeps(&mut worker, all).await;
    let seen = home.alex.wait_for(&host, count(1)).await;
    done(home.alex.post(&path, mark(&seen)).await).await;
    assert_eq!(home.database.count("sandboxes").await, "0");
    let removed = "SELECT string_agg(id::text, ' ') FROM removed_sandboxes";
    assert_eq!(home.database.text(removed).await, unknown(3));

    held.close().await.unwrap();
    let given = |all: &Value| all.as_array().unwrap().len() == 1;
    let theirs = home.riley.wait_for("/sandboxes", given).await;
    assert_eq!(theirs[0]["id"], *sandbox);
    // Riley has a daemon there by now, so another one is nobody's.
    keeps(&mut worker, vec![kept(&unknown(4), "", &riley)]).await;
    let before = home.alex.wait_for(&host, count(1)).await;
    let daemons = "SELECT string_agg(id::text, ' ') FROM agents";
    assert_eq!(home.database.text(daemons).await, daemon);

    // As many as before, but not the same.
    keeps(&mut worker, vec![kept(&unknown(5), "", "nobody")]).await;
    let changed = |host: &Value| mark(host) != mark(&before);
    let after = home.alex.wait_for(&host, changed).await;
    assert_eq!(after["unowned"]["count"], 1);
    let old = home.alex.post(&path, mark(&before)).await;
    refused(old, StatusCode::CONFLICT).await;
    assert_eq!(home.database.text(removed).await, unknown(3));

    // A host that makes them up comes to an end. What is too much isn't nobody's either.
    let fill = format!(
        "INSERT INTO sandboxes (id, machine_id, owner_id, name, backend, image, cpu_millis,
             memory_mb, wanted, has_run)
         SELECT gen_random_uuid(), machine_id, owner_id, name, backend, image, cpu_millis,
             memory_mb, wanted, has_run
         FROM sandboxes, generate_series(1, 999) WHERE id = '{sandbox}'"
    );
    home.database.run(&fill).await;
    let more = vec![kept(&unknown(6), machine, &riley)];
    keeps(&mut worker, more.clone()).await;
    home.alex.wait_for(&host, count(0)).await;
    // The server only reads this after it is done with the one before.
    let nobodys = kept(&unknown(7), "", "nobody");
    keeps(&mut worker, [more, vec![nobodys]].concat()).await;
    home.alex.wait_for(&host, count(1)).await;
    assert_eq!(home.database.count("sandboxes").await, "1000");
}

#[tokio::test]
async fn a_host_that_is_newer_than_a_restored_backup_keeps_everything() {
    let mut home = Home::new().await;
    home.use_image(IMAGE).await;
    let sandbox = home.create("Tests").await;
    home.wait_until(&sandbox, "running").await;
    home.kill_worker().await;
    home.forget("hosts", "true").await;
    home.worker = home.worker_files.run();
    home.wait_until_ended(&sandbox).await;
    home.worker.kill().await.unwrap();

    let again = add_host(&home.alex, "Again").await;
    let code = create_code(&home.alex, &again).await;
    let joined = home.worker_files.join(&home.server.url, &code, &[]).await;
    assert!(joined.status.success(), "{joined:?}");
    (home.worker, home.worker_files.log) = home.worker_files.run_logged();
    let measured = |host: &Value| !host["usage"].is_null();
    let host = home.alex.wait_for(&again, measured).await;
    // It belonged to the earlier host, so the server never hears about it.
    assert_eq!(host["unowned"]["count"], 0);
    assert!(home.exists(&sandbox).await);
}

#[tokio::test]
async fn sandboxes_from_before_a_restore_may_be_more_than_a_share() {
    let mut home = Home::new().await;
    home.use_image(IMAGE).await;
    let known = home.create("Known").await;
    // These are from after the backup.
    let newer = [home.create("Second").await, home.create("Third").await];
    for sandbox in newer.iter().chain([&known]) {
        home.wait_until(sandbox, "running").await;
    }
    done(
        home.alex
            .patch(&home.settings, json!({ "shares": shares(1, 1) }))
            .await,
    )
    .await;
    home.kill_worker().await;
    for sandbox in &newer {
        home.forget("sandboxes", &format!("id = '{}'", id(sandbox)))
            .await;
    }
    home.server.process.kill().await.unwrap();
    home.database.finish_restore().await;
    home.start_server_again().await;
    (home.worker, home.worker_files.log) = home.worker_files.run_logged();
    home.open().await;

    let list = format!("{}/sandboxes", home.machine);
    let (alex, riley) = (&home.alex, &home.riley);
    riley
        .wait_for(&list, |all| all.as_array().unwrap().len() == 3)
        .await;
    let settings = alex.json(&home.settings).await;
    let people = settings["people"].as_array().unwrap();
    let theirs = people
        .iter()
        .find(|one| one["username"] == "riley")
        .unwrap();
    assert_eq!(theirs["takenSandboxes"], 3, "{theirs}");
    assert_eq!(theirs["sandboxes"], 1, "{theirs}");
    let more = riley.post(&list, json!({ "name": "More" })).await;
    let reason = refused(more, StatusCode::CONFLICT).await;
    assert!(reason.contains("your sandbox limit"), "{reason}");
    // They stay until Riley decides, and can be used and deleted like any other.
    home.wait_until(&newer[0], "stopped").await;
    done(riley.patch(&newer[0], json!({ "running": true })).await).await;
    home.wait_until(&newer[0], "running").await;
    for sandbox in newer.iter().chain([&known]) {
        assert!(home.exists(sandbox).await);
        done(riley.delete(sandbox).await).await;
        home.wait_until_removed(sandbox).await;
    }
    home.create("More").await;
}

#[tokio::test]
async fn a_host_gives_nobody_a_sandbox_elsewhere() {
    let home = Home::new().await;
    home.use_image(IMAGE).await;
    let sandbox = home.create("Private").await;
    home.wait_until(&sandbox, "running").await;
    let riley = "SELECT id::text FROM users WHERE username = 'riley'";
    let riley = home.database.text(riley).await;

    let (other, mut worker) = other_host(&home).await;
    let new = "00000000-0000-4000-8000-000000000002";
    let all = vec![
        kept(id(&sandbox), id(&home.machine), &riley),
        kept(new, id(&home.machine), &riley),
        kept("nonsense", "nonsense", "nonsense"),
        kept("00000000-0000-4000-8000-000000000003", "", "nonsense"),
    ];
    keeps(&mut worker, all).await;
    let counted = |host: &Value| host["unowned"]["count"] == 2;
    home.alex.wait_for(&other, counted).await;
    let theirs = home.riley.json("/sandboxes").await;
    assert_eq!(theirs.as_array().unwrap().len(), 1);
    assert_eq!(home.riley.json(&sandbox).await["state"], "running");
    assert_eq!(home.database.count("agents").await, "0");
}
