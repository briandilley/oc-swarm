//! Files that people add to a prompt, until its agent gets them. What the agent does with them
//! is in `sessions/files.rs`.

mod support;

use std::{io, time::Duration};

use axum::body::Bytes;
use futures_util::{StreamExt, stream};
use http_body_util::StreamBody;
use hyper::body::Frame;
use reqwest::{Body, StatusCode, header};
use serde_json::{Value, json};
use support::{
    Server,
    browser::{Browser, audit, done, person, refused, send_file, sent_file, set_access},
    command,
    home::{Home, id},
};
use tempfile::NamedTempFile;
use tokio::{sync::oneshot, time::sleep};
use uuid::Uuid;

const KEY: &str = "sk-planted-0123456789";
const MB: usize = 1 << 20;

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
        sent_file(riley, "planted name.log", contents.clone()).await,
        sent_file(riley, "empty", "").await,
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

    let file = sent_file(riley, "planted name.log", contents).await;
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
    let (whole, lost) = (sent_file(riley, "whole", "whole").await, Uuid::new_v4());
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
    done(send_file(riley, lost, "found", vec![2; MB + 1]).await).await;
    prompt["files"] = json!([whole, lost]);
    let create = async || done(riley.post("/sessions", prompt.clone()).await).await;
    let started = tokio::join!(create(), create(), create());
    assert!(started.0 == started.1 && started.1 == started.2);
    assert_eq!(create().await, started.0);
    assert_eq!(riley.json("/sessions").await.as_array().unwrap().len(), 1);
    assert_eq!(waiting(&home).await, count("2", "3"));

    // Only the last attempt counts, even if one from before still goes on.
    let (file, (go_on, wait)) = (Uuid::new_v4(), oneshot::channel::<()>());
    let parts =
        stream::once(async { Ok(Frame::data(Bytes::from("sl"))) }).chain(stream::once(async {
            wait.await.unwrap();
            io::Result::Ok(Frame::data(Bytes::from("ow")))
        }));
    let url = format!("{}/api/prompt-files/{file}?name=slow", riley.url);
    let slow = riley.client.put(url);
    let slow = slow
        .header("sec-fetch-site", "same-origin")
        .header(header::CONTENT_LENGTH, 4)
        .body(Body::wrap(StreamBody::new(Box::pin(parts))));
    let slow = tokio::spawn(slow.send());
    let begun = "SELECT count(*)::text FROM prompt_files WHERE name = 'slow'";
    while home.database.text(begun).await == "0" {
        sleep(Duration::from_millis(10)).await;
    }
    done(send_file(riley, file, "fast", "fast").await).await;
    go_on.send(()).unwrap();
    let reason = refused(slow.await.unwrap().unwrap(), StatusCode::CONFLICT).await;
    assert_eq!(reason, "This file was sent again.");
    let kept = "SELECT name FROM prompt_files WHERE complete AND prompt_id IS NULL";
    assert_eq!(home.database.text(kept).await, "fast");

    // A file belongs to one prompt, and stays as it was sent.
    let session = format!("/sessions/{}/prompts", started.0["id"].as_str().unwrap());
    let again = json!({ "text": "Again", "files": [whole] });
    refused(riley.post(&session, again).await, StatusCode::CONFLICT).await;
    let changed = send_file(riley, whole, "whole", "other").await;
    assert_eq!(
        refused(changed, StatusCode::CONFLICT).await,
        "This file was sent already."
    );

    // Nobody can use or replace a file of someone else.
    let alex = &home.alex;
    set_access(alex, &home.settings, &person(alex, "alex").await, true).await;
    let theirs = new_session(&home, alex).await;
    let file = sent_file(riley, "mine", "mine").await;
    let taken = alex.post("/sessions", with(&theirs, &[file])).await;
    refused(taken, StatusCode::CONFLICT).await;
    // Two people's pages may choose the same ID. Each of them has a file of their own then.
    let sent = send_file(alex, file, "x", "x").await;
    assert_eq!(sent.status(), StatusCode::NO_CONTENT);
    done(alex.post("/sessions", with(&theirs, &[file])).await).await;
    let added = riley.post(&session, json!({ "text": "Mine", "files": [file] }));
    done(added.await).await;
    let names = "SELECT string_agg(name, ', ' ORDER BY name) FROM prompt_files
        WHERE prompt_id IS NOT NULL AND name IN ('mine', 'x')";
    assert_eq!(home.database.text(names).await, "mine, x");
}

#[tokio::test]
async fn files_have_limits() {
    let home = home().await;
    let riley = &home.riley;
    let new = new_session(&home, riley).await;
    let large = send_file(riley, Uuid::new_v4(), "large", vec![0; 20 * MB + 1]).await;
    let reason = refused(large, StatusCode::PAYLOAD_TOO_LARGE).await;
    assert!(reason.contains("20 MB together"), "{reason}");
    for name in ["", "nul\0", &"x".repeat(256)] {
        let wrong = send_file(riley, Uuid::new_v4(), name, "x").await;
        refused(wrong, StatusCode::UNPROCESSABLE_ENTITY).await;
    }
    let unknown = in_parts([Ok(Bytes::from("x"))]);
    let unknown = send_file(riley, Uuid::new_v4(), "unknown", unknown).await;
    refused(unknown, StatusCode::UNPROCESSABLE_ENTITY).await;

    // Each fits, but not both.
    let half = vec![0; 10 * MB + 1];
    let two = [
        sent_file(riley, "one", half.clone()).await,
        sent_file(riley, "two", half.clone()).await,
    ];
    let mut many = Vec::new();
    for number in 0..11 {
        many.push(sent_file(riley, &number.to_string(), "x").await);
    }
    for (files, limit) in [(&two[..], "20 MB together"), (&many, "up to 10 files")] {
        let refusal = riley.post("/sessions", with(&new, files)).await;
        let reason = refused(refusal, StatusCode::CONFLICT).await;
        assert!(reason.contains(limit), "{reason}");
    }
    done(riley.post("/sessions", with(&new, &many[1..])).await).await;

    for number in 0..7 {
        sent_file(riley, &number.to_string(), half.clone()).await;
    }
    let full = send_file(riley, Uuid::new_v4(), "more", half).await;
    let reason = refused(full, StatusCode::CONFLICT).await;
    assert!(reason.starts_with("Up to 100 MB"), "{reason}");
    // Those that no prompt came for make room after an hour.
    let earlier = "UPDATE prompt_files SET created_at = now() - interval '61 minutes'";
    home.database.run(earlier).await;
    sent_file(riley, "more", "x").await;
    assert_eq!(waiting(&home).await, count("11", "11"));
}

/// Without the key, nobody can read them any more, and a prompt says little without its files.
#[tokio::test]
async fn a_new_encryption_key_drops_prompts_with_files() {
    let mut home = home().await;
    let riley = &home.riley;
    let new = new_session(&home, riley).await;
    let file = sent_file(riley, "photo.png", "x").await;
    sent_file(riley, "never used", "x").await;
    let added = done(riley.post("/sessions", with(&new, &[file])).await).await;
    let session = format!("/sessions/{}", added["id"].as_str().unwrap());
    let prompts = format!("{session}/prompts");
    done(riley.post(&prompts, json!({ "text": "Only text" })).await).await;
    // This one waits for a connection that goes too, and must not reach the one from before.
    let added = done(riley.post("/sessions", new.clone()).await).await;
    let other = format!("/sessions/{}", added["id"].as_str().unwrap());
    let choose = format!(
        "INSERT INTO next_models SELECT id, ai_connection_id, 'other' FROM sessions WHERE id = '{}'",
        id(&other)
    );
    home.database.run(&choose).await;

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
    for session in [&session, &other] {
        let dropped = format!(
            "SELECT string_agg(entry->>'type', ' ' ORDER BY number) FROM session_entries
             WHERE session_id = '{}'",
            id(session)
        );
        assert_eq!(home.database.text(&dropped).await, "prompt dropped");
    }
    assert_eq!(home.riley.json(&other).await["waiting"], json!([]));
    let events = audit(&home.alex).await;
    let replaced = events.iter().find(|event| event[3].contains("with files"));
    assert_eq!(
        replaced.unwrap()[3],
        "All saved AI and Git connections, the keys of model servers, the client secret of the sign-in provider, and the tokens and GitHub key of the Slack bot were deleted, and prompts that waited with files were dropped"
    );
}
