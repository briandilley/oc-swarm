//! Ports of programs in sandboxes: the real server, worker and sandboxes.

mod support;

use std::time::Duration;

use reqwest::StatusCode;
use serde_json::{Value, json};
use support::{
    browser::{Browser, done, person, refused, set_access},
    home::Home,
};
use tokio::time::timeout;

/// Riley's running sandbox.
async fn ready(home: &Home, name: &str) -> String {
    home.use_image("alpine:3.20").await;
    let sandbox = home.create(name).await;
    home.wait_until(&sandbox, "running").await;
    sandbox
}

/// Starts a program that listens there, and goes on without whoever started it.
async fn listen(home: &Home, sandbox: &str, port: u16) {
    let program = format!("setsid nc -lk -p {port} -e true </dev/null >/dev/null 2>&1 &");
    home.inside(sandbox, &program).await;
}

fn numbers(list: &Value) -> Vec<u64> {
    let ports = list["ports"].as_array().unwrap();
    let numbers = ports.iter().map(|port| port["number"].as_u64().unwrap());
    numbers.collect()
}

#[tokio::test]
async fn only_riley_sees_what_listens_in_a_sandbox() {
    let home = Home::new().await;
    let riley = &home.riley;
    let sandbox = ready(&home, "Tests").await;
    let other = ready(&home, "Other").await;
    let ports = format!("{sandbox}/ports");
    let none = json!({ "ports": [], "more": false });
    assert_eq!(riley.json(&ports).await, none);

    listen(&home, &sandbox, 5173).await;
    listen(&home, &sandbox, 3000).await;
    riley
        .wait_for(&ports, |list| numbers(list) == [3000, 5173])
        .await;
    let list = riley.json(&ports).await;
    assert_eq!(list["ports"][0]["command"], "nc -lk -p 3000 -e true");
    assert_eq!(riley.json(&format!("{other}/ports")).await, none);

    // This server has no ports of its own for them.
    let previews = json!({ "available": false, "open": [] });
    assert_eq!(riley.json("/previews").await, previews);
    let open = json!({ "port": 3000 });
    let open = riley.post(&format!("{sandbox}/previews"), open).await;
    let reason = refused(open, StatusCode::CONFLICT).await;
    assert_eq!(reason, "This server can't show previews.");

    // An administrator, a stranger, and Riley's own token as a device.
    let answer = home.alex.get(&ports).await;
    assert_eq!(answer.status(), StatusCode::NOT_FOUND);
    let answer = Browser::new(&home.server, "").get(&ports).await;
    assert_eq!(answer.status(), StatusCode::UNAUTHORIZED);
    let device = format!("{}/api/device{ports}", riley.url);
    let answer = riley.client.get(device).send().await.unwrap();
    assert!(!answer.status().is_success());

    // Like a command, this isn't for the audit log.
    let audit = home.alex.json("/audit").await.to_string();
    assert!(!audit.contains("3000") && !audit.contains("5173"));
}

#[tokio::test]
async fn nobody_sees_ports_without_access_or_a_running_sandbox() {
    let home = Home::new().await;
    let riley = &home.riley;
    let sandbox = ready(&home, "Tests").await;
    let ports = format!("{sandbox}/ports");
    listen(&home, &sandbox, 3000).await;
    riley.wait_for(&ports, |list| numbers(list) == [3000]).await;

    let account = person(&home.alex, "riley").await;
    set_access(&home.alex, &home.settings, &account, false).await;
    let reason = refused(riley.get(&ports).await, StatusCode::CONFLICT).await;
    assert_eq!(reason, "You can't use this machine any more.");
    set_access(&home.alex, &home.settings, &account, true).await;
    home.wait_until(&sandbox, "stopped").await;
    let reason = refused(riley.get(&ports).await, StatusCode::CONFLICT).await;
    assert_eq!(reason, "This sandbox isn't running.");

    done(riley.patch(&sandbox, json!({ "running": true })).await).await;
    home.wait_until(&sandbox, "running").await;
    let list = timeout(Duration::from_secs(20), riley.json(&ports)).await;
    assert_eq!(list.unwrap(), json!({ "ports": [], "more": false }));
}
