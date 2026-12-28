//! The server, a real worker and real virtual machines together.

mod support;

use std::{fs, time::Duration};

use axum::{Router, routing::get};
use reqwest::StatusCode;
use serde_json::{Value, json};
use support::{
    browser::{done, refused},
    commands::Running,
    home::{Home, shares},
};
use tokio::{net::TcpListener, task::JoinSet, time::sleep};

const IMAGE: &str = "alpine-3.25.1";

fn qemu(host: &Value) -> Value {
    let mut all = host["backends"].as_array().unwrap().iter();
    all.find(|one| one["name"] == "qemu").cloned().unwrap()
}

/// As on a computer whose Linux has neither of these layers.
#[tokio::test]
#[ignore = "needs QEMU and KVM. ./check runs it where it can"]
async fn alex_hears_what_a_host_cannot_prevent() {
    let warning = async |home: &Home| qemu(&home.alex.json(&home.host).await)["warning"].clone();
    // Every computer that runs the tests has at least one of them.
    assert_eq!(warning(&Home::new().await).await, "");

    let home = Home::with(&[("SWARM_TEST_WITHOUT", "rules namespaces")]).await;
    let warning = warning(&home).await;
    let warning = warning.as_str().unwrap();
    assert!(warning.contains("Landlock"), "{warning}");
}

#[tokio::test]
#[ignore = "needs QEMU and KVM. ./check runs it where it can"]
async fn riley_uses_a_virtual_machine() {
    let app = Router::new().route("/file", get(async || "downloaded"));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let stand_in = format!("files.test={}", listener.local_addr().unwrap());
    let mut service = JoinSet::new();
    service.spawn(async { axum::serve(listener, app).await.unwrap() });
    // Nothing here needs containers.
    let no_docker = ("DOCKER_HOST", "unix:///nowhere/docker.sock");
    let mut home = Home::with(&[("SWARM_TEST_SERVICE", &stand_in), no_docker]).await;
    let configure = |image: &str| {
        let sandboxes = json!({
            "backend": "qemu", "image": image, "cpuMillis": 500, "memoryMb": 192
        });
        let network = json!({ "network": "proxy", "destinations": ["files.test"] });
        json!({ "sandboxes": sandboxes, "network": network, "shares": shares(100, 100) })
    };

    // The host tells Alex what is missing, and notices once it is there.
    let problem = qemu(&home.alex.json(&home.host).await)["problem"].clone();
    assert!(
        problem.as_str().unwrap().contains("prepare-image"),
        "{problem}"
    );
    let response = home.alex.patch(&home.settings, configure(IMAGE)).await;
    let reason = refused(response, StatusCode::UNPROCESSABLE_ENTITY).await;
    assert_eq!(reason, problem);
    let mut prepare = home.worker_files.command();
    let downloads = concat!(env!("CARGO_MANIFEST_DIR"), "/../../target/downloads");
    fs::create_dir_all(downloads).unwrap();
    prepare.env("SWARM_TEST_DOWNLOADS", downloads);
    let prepared = prepare.arg("prepare-image").output().await.unwrap();
    assert!(prepared.status.success(), "{prepared:?}");
    let ready = |host: &Value| {
        let qemu = qemu(host);
        qemu["problem"] == "" && qemu["images"] == json!([IMAGE])
    };
    home.alex.wait_for(&home.host, ready).await;
    let response = home.alex.patch(&home.settings, configure("other")).await;
    let reason = refused(response, StatusCode::UNPROCESSABLE_ENTITY).await;
    assert!(reason.contains(IMAGE), "{reason}");
    let mut too_small = configure(IMAGE);
    too_small["sandboxes"]["memoryMb"] = 127.into();
    let response = home.alex.patch(&home.settings, too_small).await;
    let reason = refused(response, StatusCode::UNPROCESSABLE_ENTITY).await;
    assert!(reason.contains("at least 128 MB"), "{reason}");
    done(home.alex.patch(&home.settings, configure(IMAGE)).await).await;

    let sandbox = home.create("Tests").await;
    home.wait_until(&sandbox, "running").await;
    assert_eq!(home.all_virtual_machines().len(), 1);
    // Only agents need them.
    let shown = home.riley.json(&home.machine).await;
    let reason = shown["noAgents"].as_str().unwrap();
    assert!(reason.contains("can't run containers"), "{reason}");
    let run = async |script: &str| {
        let command = Running::start(&home.riley, &sandbox, script).await;
        command.output().await
    };
    assert_eq!(run("hostname; pwd").await, "sandbox\n/workspace\n");
    let large = Running::start(&home.riley, &sandbox, "seq 1 3000000").await;
    assert_eq!(large.rest().await, 22_888_896);

    let mut output = String::new();
    for _ in 0..50 {
        // Until the worker has connected to the new sandbox, nothing answers.
        output = run("wget -q -O - http://files.test/file 2>&1").await;
        if !output.contains("refused") {
            break;
        }
        sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(output, "downloaded");
    let output = run("wget -O - http://blocked.test/ 2>&1").await;
    assert!(output.contains("403 Forbidden"), "{output}");
    // Going around the proxy leads nowhere.
    let output = run("unset http_proxy; wget -T 3 -O - http://1.1.1.1/ 2>&1").await;
    assert!(output.contains("Connection refused"), "{output}");
    let has_refused = |sandbox: &Value| {
        let refused = sandbox["refused"].as_array().unwrap();
        let has = |name| refused.iter().any(|one| one["destination"] == name);
        has("blocked.test") && has("1.1.1.1")
    };
    home.riley.wait_for(&sandbox, has_refused).await;
    let is_measured = |sandbox: &Value| {
        let usage = &sandbox["usage"];
        usage["memoryBytes"].as_u64() > Some(20 << 20)
            && usage["memoryBytes"].as_u64() <= Some(192 << 20)
            && usage["diskBytes"].as_u64() > Some(0)
    };
    home.riley.wait_for(&sandbox, is_measured).await;

    // Virtual machines end with their worker, and their files stay.
    run("echo kept > file; sync").await;
    home.worker.kill().await.unwrap();
    for _ in 0..80 {
        if home.all_virtual_machines().is_empty() {
            break;
        }
        sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(home.all_virtual_machines().len(), 0);
    home.alex.wait_until_online(&home.host, false).await;
    home.worker = home.worker_files.run();
    home.alex.wait_until_online(&home.host, true).await;
    for _ in 0..200 {
        if home.all_virtual_machines().len() == 1 {
            break;
        }
        sleep(Duration::from_millis(100)).await;
    }
    home.wait_until(&sandbox, "running").await;
    let mut kept = String::new();
    for _ in 0..50 {
        let body = json!({ "command": "true" });
        let path = format!("{sandbox}/commands");
        if home.riley.post(&path, body).await.status() == StatusCode::OK {
            let command = Running::start(&home.riley, &sandbox, "cat file").await;
            kept = command.output().await;
            break;
        }
        sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(kept, "kept\n");

    done(
        home.riley
            .patch(&sandbox, json!({ "running": false }))
            .await,
    )
    .await;
    home.wait_until(&sandbox, "stopped").await;
    assert_eq!(home.all_virtual_machines().len(), 0);
    done(home.riley.patch(&sandbox, json!({ "running": true })).await).await;
    home.wait_until(&sandbox, "running").await;
    done(home.riley.delete(&sandbox).await).await;
    home.wait_until_gone(&sandbox).await;
    assert_eq!(home.all_virtual_machines().len(), 0);
    assert_eq!(fs::read_dir(home.all_files()).unwrap().count(), 0);
}
