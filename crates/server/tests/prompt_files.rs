//! Files that people add to a prompt, until its agent gets them. What the agent does with them
//! is in `sessions/files.rs`.

mod support;

use std::io;

use axum::body::Bytes;
use futures_util::stream;
use http_body_util::StreamBody;
use hyper::body::Frame;
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use reqwest::{Body, Response, StatusCode, header};
use serde_json::{Value, json};
use support::{
    Server,
    browser::{Browser, audit, done, person, refused, set_access},
    command,
    home::{Home, id},
};
use tempfile::NamedTempFile;
use uuid::Uuid;

const KEY: &str = "sk-planted-0123456789";
const MB: usize = 1 << 20;

/// Sends a file the way a page does.
async fn send(by: &Browser, file: Uuid, name: &str, contents: impl Into<Body>) -> Response {
    let name = utf8_percent_encode(name, NON_ALPHANUMERIC);
    let url = format!("{}/api/prompt-files/{file}?name={name}", by.url);
    let request = by.client.put(url);
    let request = request.header("sec-fetch-site", "same-origin");
    request.body(contents).send().await.unwrap()
}

async fn sent(by: &Browser, name: &str, contents: impl Into<Body>) -> Uuid {
    let file = Uuid::new_v4();
    done(send(by, file, name, contents).await).await;
    file
}

/// A file that arrives in parts, until one of them fails.
fn in_parts<const N: usize>(parts: [io::Result<Bytes>; N]) -> Body {
    let parts = parts.map(|part| part.map(Frame::data));
    Body::wrap(StreamBody::new(stream::iter(parts)))
}

/// What a session in Riley's machine starts with. Its agent never gets it here, because the
/// tests' worker has none.
async fn new_session(home: &Home, by: &Browser) -> Value {
    let connection = json!({
        "name": "Work", "provider": "compatible", "address": "https://model.test/v1", "key": KEY
    });
    let added = done(by.post("/ai-connections", connection).await).await;
    json!({
        "machineId": id(&home.machine), "aiConnectionId": added["id"], "model": "test-model",
        "text": "Look at this"
    })
}

fn with(new: &Value, files: &[Uuid]) -> Value {
    let mut new = new.clone();
    new["files"] = json!(files);
    new
}

async fn home() -> Home {
    let home = Home::new().await;
    home.use_image("alpine:3.20").await;
    home
}

async fn waiting(home: &Home) -> (String, String) {
    let database = &home.database;
    let files = database.count("prompt_files").await;
    (files, database.count("prompt_file_parts").await)
}

fn count(files: &str, parts: &str) -> (String, String) {
    (files.into(), parts.into())
}

#[tokio::test]
async fn files_wait_encrypted_and_go_with_their_prompt() {
    let home = home().await;
    let riley = &home.riley;
    let new = new_session(&home, riley).await;
    let contents = "planted ".repeat(5 * MB / 16);
    let files = [
        sent(riley, "planted name.log", contents.clone()).await,
        sent(riley, "empty", "").await,
    ];
    assert_eq!(waiting(&home).await, count("2", "3"));
    let readable = "SELECT count(*)::text FROM prompt_file_parts
         WHERE position('planted '::bytea IN contents) > 0";
    assert_eq!(home.database.text(readable).await, "0");

    let added = done(riley.post("/sessions", with(&new, &files)).await).await;
    let session = format!("/sessions/{}", added["id"].as_str().unwrap());
    let kept = "SELECT string_agg(name, ', ' ORDER BY position) FROM prompt_files
         WHERE prompt_id IS NOT NULL";
    assert_eq!(home.database.text(kept).await, "planted name.log, empty");
    // Taking back the prompt also takes back its files.
    done(riley.post(&format!("{session}/stop"), json!({})).await).await;
    assert_eq!(waiting(&home).await, count("0", "0"));

    let file = sent(riley, "planted name.log", contents).await;
    let prompt = json!({ "text": "And this", "files": [file] });
    done(riley.post(&format!("{session}/prompts"), prompt).await).await;
    assert_eq!(waiting(&home).await, count("1", "3"));
    done(riley.delete(&session).await).await;
    assert_eq!(waiting(&home).await, count("0", "0"));
    let events = format!("{:?}", audit(&home.alex).await);
    assert!(!events.contains("planted") && !home.server.log().contains("planted"));
}

#[tokio::test]
async fn a_prompt_arrives_with_all_of_its_files_or_not_at_all() {
    let home = home().await;
    let riley = &home.riley;
    let new = new_session(&home, riley).await;
    let (whole, lost) = (sent(riley, "whole", "whole").await, Uuid::new_v4());
    // The connection ends in the middle of the second one.
    let url = format!("{}/api/prompt-files/{lost}?name=lost", riley.url);
    let parts = [
        Ok(Bytes::from(vec![1; MB])),
        Err(io::Error::other("cut off")),
    ];
    let cut_off = riley.client.put(url);
    let cut_off = cut_off
        .header("sec-fetch-site", "same-origin")
        .header(header::CONTENT_LENGTH, 2 * MB)
        .body(in_parts(parts));
    assert!(cut_off.send().await.is_err());

    let mut prompt = with(&new, &[whole, lost]);
    prompt["promptId"] = json!(Uuid::new_v4());
    for files in [
        vec![whole, lost],
        vec![whole, Uuid::new_v4()],
        vec![whole, whole],
    ] {
        prompt["files"] = json!(files);
        let reason = refused(
            riley.post("/sessions", prompt.clone()).await,
            StatusCode::CONFLICT,
        );
        assert!(reason.await.contains("so it wasn't sent"));
    }
    assert_eq!(riley.json("/sessions").await, json!([]));

    // Sending it again starts over, also with other contents.
    done(send(riley, lost, "found", vec![2; MB + 1]).await).await;
    prompt["files"] = json!([whole, lost]);
    let create = async || done(riley.post("/sessions", prompt.clone()).await).await;
    let started = tokio::join!(create(), create(), create());
    assert!(started.0 == started.1 && started.1 == started.2);
    assert_eq!(create().await, started.0);
    assert_eq!(riley.json("/sessions").await.as_array().unwrap().len(), 1);
    assert_eq!(waiting(&home).await, count("2", "3"));

    // A file belongs to one prompt, and stays as it was sent.
    let session = format!("/sessions/{}/prompts", started.0["id"].as_str().unwrap());
    let again = json!({ "text": "Again", "files": [whole] });
    refused(riley.post(&session, again).await, StatusCode::CONFLICT).await;
    let changed = send(riley, whole, "whole", "other").await;
    assert_eq!(
        refused(changed, StatusCode::CONFLICT).await,
        "This file was sent already."
    );

    // Nobody can use or replace a file of someone else.
    let alex = &home.alex;
    set_access(alex, &home.settings, &person(alex, "alex").await, true).await;
    let theirs = new_session(&home, alex).await;
    let file = sent(riley, "mine", "mine").await;
    let taken = alex.post("/sessions", with(&theirs, &[file])).await;
    refused(taken, StatusCode::CONFLICT).await;
    refused(send(alex, file, "x", "x").await, StatusCode::CONFLICT).await;
    let added = riley.post(&session, json!({ "text": "Mine", "files": [file] }));
    done(added.await).await;
}

#[tokio::test]
async fn files_have_limits() {
    let home = home().await;
    let riley = &home.riley;
    let new = new_session(&home, riley).await;
    let large = send(riley, Uuid::new_v4(), "large", vec![0; 20 * MB + 1]).await;
    let reason = refused(large, StatusCode::PAYLOAD_TOO_LARGE).await;
    assert!(reason.contains("20 MB together"), "{reason}");
    for name in ["", "nul\0", &"x".repeat(256)] {
        let wrong = send(riley, Uuid::new_v4(), name, "x").await;
        refused(wrong, StatusCode::UNPROCESSABLE_ENTITY).await;
    }
    let unknown = in_parts([Ok(Bytes::from("x"))]);
    let unknown = send(riley, Uuid::new_v4(), "unknown", unknown).await;
    refused(unknown, StatusCode::UNPROCESSABLE_ENTITY).await;

    // Each fits, but not both.
    let half = vec![0; 10 * MB + 1];
    let two = [
        sent(riley, "one", half.clone()).await,
        sent(riley, "two", half.clone()).await,
    ];
    let mut many = Vec::new();
    for number in 0..11 {
        many.push(sent(riley, &number.to_string(), "x").await);
    }
    for files in [&two[..], &many] {
        let refusal = riley.post("/sessions", with(&new, files)).await;
        refused(refusal, StatusCode::CONFLICT).await;
    }
    done(riley.post("/sessions", with(&new, &many[1..])).await).await;

    for number in 0..7 {
        sent(riley, &number.to_string(), half.clone()).await;
    }
    let full = send(riley, Uuid::new_v4(), "more", half).await;
    let reason = refused(full, StatusCode::CONFLICT).await;
    assert!(reason.starts_with("Up to 100 MB"), "{reason}");
    // Those that no prompt came for make room after an hour.
    let earlier = "UPDATE prompt_files SET created_at = now() - interval '61 minutes'";
    home.database.run(earlier).await;
    sent(riley, "more", "x").await;
    assert_eq!(waiting(&home).await, count("11", "11"));
}

/// Without the key, nobody can read them any more, and a prompt says little without its files.
#[tokio::test]
async fn a_new_encryption_key_drops_prompts_with_files() {
    let mut home = home().await;
    let riley = &home.riley;
    let new = new_session(&home, riley).await;
    let file = sent(riley, "photo.png", "x").await;
    sent(riley, "never used", "x").await;
    let added = done(riley.post("/sessions", with(&new, &[file])).await).await;
    let session = format!("/sessions/{}", added["id"].as_str().unwrap());
    let prompts = format!("{session}/prompts");
    done(riley.post(&prompts, json!({ "text": "Only text" })).await).await;

    home.server.process.kill().await.unwrap();
    let key = NamedTempFile::new().unwrap();
    std::fs::write(key.path(), "cd".repeat(32)).unwrap();
    let with_key = || {
        let mut command = command(&home.database.url());
        command.env("SWARM_ENCRYPTION_KEY_FILE", key.path());
        command
    };
    let replaced = with_key().arg("--replace-encryption-key").output().await;
    assert!(replaced.unwrap().status.success());
    let mut again = with_key();
    again.env("SWARM_LISTEN", home.server.url.replace("http://", ""));
    home.server = Server::run(again).await;
    home.server.wait_for_ready(200).await;

    assert_eq!(waiting(&home).await, count("0", "0"));
    let shown = home.riley.json(&session).await;
    let texts: Vec<_> = shown["waiting"].as_array().unwrap().iter().collect();
    assert!(
        texts.len() == 1 && texts[0]["text"] == "Only text",
        "{shown}"
    );
    let dropped = "SELECT string_agg(entry->>'type', ' ' ORDER BY number) FROM session_entries";
    assert_eq!(home.database.text(dropped).await, "prompt dropped");
    let events = audit(&home.alex).await;
    let replaced = events.iter().find(|event| event[3].contains("files"));
    assert_eq!(
        replaced.unwrap()[3],
        "All saved AI and Git connections were deleted, and prompts that waited with files were dropped"
    );
}
