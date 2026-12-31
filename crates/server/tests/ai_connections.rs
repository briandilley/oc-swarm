//! Saving keys for AI services, and keeping them private.

mod support;

use reqwest::StatusCode;
use serde_json::{Value, json};
use support::{
    PATIENCE, Server, TestDatabase,
    browser::{Browser, add, audit, done, invite, refused, set_up},
    command,
};
use tokio::time::timeout;

const LIST: &str = "/ai-connections";
const KEY: &str = "sk-ant-SECRET-0123456789";

async fn connect(browser: &Browser, name: &str, provider: &str, address: &str) -> String {
    let new = json!({ "name": name, "provider": provider, "address": address, "key": KEY });
    add(browser, LIST, new).await
}

#[tokio::test]
async fn riley_manages_private_connections() {
    let (database, server, alex) = set_up().await;
    let (_, riley) = invite(&server, &alex, "riley").await;
    let before = audit(&alex).await;

    let work = connect(&riley, "Work", "anthropic", "").await;
    connect(&riley, "Personal", "anthropic", "").await;
    connect(&riley, "Router", "openrouter", "").await;
    connect(&riley, "GPT", "openai", "").await;
    let other = connect(&riley, "Other", "compatible", "https://127.0.0.1/v1").await;
    let names = async |browser: &Browser| {
        let list = browser.json(LIST).await;
        let names = list.as_array().unwrap().iter();
        let names = names.map(|one| one["name"].as_str().unwrap().to_owned());
        names.collect::<Vec<_>>()
    };
    let all = names(&riley).await;
    assert_eq!(all, ["GPT", "Other", "Personal", "Router", "Work"]);

    for (change, reason) in [
        (json!({ "name": "work" }), "already a connection"),
        (json!({ "name": " " }), "Enter a name"),
        (json!({ "key": "" }), "Enter the key"),
        (json!({ "key": "two words" }), "Copy it again"),
        (json!({ "key": "x".repeat(5000) }), "too long"),
        (json!({ "provider": "compatible" }), "full address"),
        (
            json!({ "provider": "compatible", "address": "http://a.test" }),
            "https://",
        ),
        (json!({ "provider": "unknown" }), "didn't understand"),
    ] {
        let mut new = json!({ "name": "New", "provider": "openai", "key": KEY });
        new.as_object_mut()
            .unwrap()
            .extend(change.as_object().unwrap().clone());
        let refusal = riley.post(LIST, new).await;
        let text = refused(refusal, StatusCode::UNPROCESSABLE_ENTITY).await;
        assert!(text.contains(reason), "{change}: {text}");
        assert!(!text.contains("SECRET"));
    }

    done(riley.patch(&work, json!({ "name": "Job" })).await).await;
    let taken = riley.patch(&work, json!({ "name": "gpt" })).await;
    refused(taken, StatusCode::UNPROCESSABLE_ENTITY).await;

    // Alex runs the server and still can't find any of it.
    assert_eq!(alex.json(LIST).await, json!([]));
    let missing = StatusCode::NOT_FOUND;
    refused(alex.patch(&work, json!({ "name": "Mine" })).await, missing).await;
    refused(
        alex.post(&format!("{work}/check"), Value::Null).await,
        missing,
    )
    .await;
    refused(alex.delete(&work).await, missing).await;
    assert_eq!(audit(&alex).await, before);
    // The same name is free for someone else.
    connect(&alex, "Job", "openai", "").await;

    // This address belongs to the server itself, which must not be reached.
    let list = riley.json(LIST).await;
    let checked = done(riley.post(&format!("{other}/check"), Value::Null).await).await;
    assert_eq!(checked["works"], false);
    assert!(
        checked["message"]
            .as_str()
            .unwrap()
            .contains("private network")
    );

    // The key is in no answer, log or readable part of the database.
    assert!(!list.to_string().contains("SECRET"));
    let rows = "SELECT string_agg(c::text || encode(api_key, 'escape'), ' ') FROM ai_connections c";
    let rows = database.text(rows).await;
    assert!(rows.contains("Personal") && !rows.contains("SECRET"));
    assert!(!server.output().contains("SECRET"));

    done(riley.delete(&work).await).await;
    refused(riley.delete(&work).await, missing).await;
    assert_eq!(names(&riley).await, ["GPT", "Other", "Personal", "Router"]);
    assert_eq!(names(&alex).await, ["Job"]);
}

#[tokio::test]
async fn a_service_can_need_no_key() {
    let (database, server, alex) = set_up().await;
    let (_, riley) = invite(&server, &alex, "riley").await;
    let address = "https://127.0.0.1/v1";
    let own = json!({
        "name": "Own", "provider": "compatible", "address": address, "key": "", "needsNoKey": true
    });
    let own = add(&riley, LIST, own).await;
    let has_key = async |name: &str| {
        let list = riley.json(LIST).await;
        let mut list = list.as_array().unwrap().iter();
        list.find(|one| one["name"] == name).unwrap()["hasKey"].clone()
    };
    assert_eq!(has_key("Own").await, false);
    done(riley.patch(&own, json!({ "name": "Ollama" })).await).await;
    done(riley.post(&format!("{own}/check"), Value::Null).await).await;
    done(riley.delete(&own).await).await;

    let mistake = StatusCode::UNPROCESSABLE_ENTITY;
    let always = "This service always needs a key.";
    let new = json!({ "name": "GPT", "provider": "openai", "key": "", "needsNoKey": true });
    assert_eq!(refused(riley.post(LIST, new).await, mistake).await, always);
    // Nobody forgets it by accident.
    let new = json!({ "name": "Own", "provider": "compatible", "address": address, "key": "" });
    refused(riley.post(LIST, new).await, mistake).await;

    // Riley can also find that out later.
    let later = connect(&riley, "Later", "compatible", address).await;
    let work = connect(&riley, "Work", "anthropic", "").await;
    assert_eq!(has_key("Later").await, true);
    let missing = StatusCode::NOT_FOUND;
    refused(alex.delete(&format!("{later}/key")).await, missing).await;
    let kept = riley.delete(&format!("{work}/key")).await;
    assert_eq!(refused(kept, mistake).await, always);
    for _ in 0..2 {
        done(riley.delete(&format!("{later}/key")).await).await;
        assert_eq!(has_key("Later").await, false);
    }
    assert_eq!(has_key("Work").await, true);
    let with_key = "ai_connections WHERE api_key IS NOT NULL";
    assert_eq!(database.count(with_key).await, "1");
}

#[tokio::test]
async fn the_server_needs_its_own_encryption_key() {
    let database = TestDatabase::new().await;
    let file = tempfile::NamedTempFile::new().unwrap();
    let with_key = |key: &str| {
        std::fs::write(file.path(), key).unwrap();
        let mut command = command(&database.url());
        command.env("SWARM_ENCRYPTION_KEY_FILE", file.path());
        command
    };
    let fails = async |mut command: tokio::process::Command, reason: &str| {
        let output = timeout(PATIENCE, command.output()).await.unwrap().unwrap();
        let text = String::from_utf8([output.stdout, output.stderr].concat()).unwrap();
        assert!(!output.status.success() && text.contains(reason), "{text}");
        assert!(!text.contains("abab"), "{text}");
    };
    let mut without = with_key("");
    without.env_remove("SWARM_ENCRYPTION_KEY_FILE");
    fails(without, "openssl rand -hex 32").await;
    for wrong in ["", "abab", &"xy".repeat(32), &"ab".repeat(33)] {
        fails(with_key(wrong), "64 hexadecimal digits").await;
    }
    let (good, other) = ("ab".repeat(32), "cd".repeat(32));
    let server = Server::run(with_key(&format!("{good}\n"))).await;
    server.wait_for_ready(200).await;
    server.stop().await;
    database
        .run(
            "WITH riley AS (INSERT INTO users (username, administrator) VALUES ('riley', false) RETURNING id)
             INSERT INTO ai_connections (id, owner_id, name, provider, api_key)
             SELECT gen_random_uuid(), id, 'Work', 'openai', '' FROM riley",
        )
        .await;
    // One that ended while an agent used it.
    database
        .run(
            "WITH host AS (INSERT INTO hosts (name) VALUES ('Tower') RETURNING id),
             agent AS (INSERT INTO agents (host_id, owner_id, backend)
                 SELECT host.id, users.id, 'docker' FROM host, users RETURNING id, owner_id)
             INSERT INTO ended_ai_keys SELECT gen_random_uuid(), id, owner_id, '' FROM agent",
        )
        .await;
    database
        .run(
            "INSERT INTO git_connections
                 (id, owner_id, provider, kind, name, app, server, client_id, client_secret,
                  personal)
             SELECT gen_random_uuid(), id, 'github', 'app', 'GitHub', '', '', '', '', true FROM users;
             INSERT INTO git_connections (id, owner_id, provider, kind, name, account, personal)
             SELECT gen_random_uuid(), id, 'github', 'gh', 'GitHub', 'riley-example', true FROM users",
        )
        .await;

    database
        .run(
            "INSERT INTO model_servers (id, name, address, api_key, most_requests)
             VALUES (gen_random_uuid(), 'Tower', 'http://tower/', '', 1)",
        )
        .await;
    database
        .run(
            "INSERT INTO sign_in_provider
                 (id, name, issuer, client_id, client_secret, certificates, returns_to)
             VALUES (gen_random_uuid(), 'Authentik', '', '', '', '{}', '')",
        )
        .await;

    fails(with_key(&other), "--replace-encryption-key").await;
    let with_key_there = "ai_connections WHERE api_key IS NOT NULL";
    assert_eq!(database.count(with_key_there).await, "1");
    // The original key still works after someone tried another.
    let server = Server::run(with_key(&good)).await;
    server.wait_for_ready(200).await;
    server.stop().await;

    let mut replace = with_key(&other);
    let replaced = replace
        .arg("--replace-encryption-key")
        .output()
        .await
        .unwrap();
    assert!(replaced.status.success(), "{replaced:?}");
    assert_eq!(database.count(with_key_there).await, "0");
    // The one for shared models has no key, so nothing is wrong with it.
    let shared = "ai_connections WHERE provider = 'shared'";
    assert_eq!(database.count(shared).await, "1");
    assert_eq!(database.count("ended_ai_keys").await, "0");
    assert_eq!(database.count("git_connections").await, "0");
    let without_key = "model_servers WHERE api_key IS NULL";
    assert_eq!(database.count(without_key).await, "1");
    let without_secret = "sign_in_provider WHERE client_secret IS NULL";
    assert_eq!(database.count(without_secret).await, "1");
    let server = Server::run(with_key(&other)).await;
    server.wait_for_ready(200).await;
    server.stop().await;
    fails(with_key(&good), "different key").await;
}
