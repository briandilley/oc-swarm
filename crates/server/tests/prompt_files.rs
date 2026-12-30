//! Files that people add to a prompt, until its agent gets them. What the agent does with them
//! is in `sessions/files.rs`.

mod support;

use std::{fs, io, os::unix::fs::MetadataExt, time::Duration};

use axum::body::Bytes;
use futures_util::{StreamExt, stream};
use http_body_util::StreamBody;
use hyper::body::Frame;
use reqwest::{Body, Response, StatusCode, header};
use serde_json::{Value, json};
use support::{
    PATIENCE, Peak, Server,
    browser::{Browser, audit, done, person, refused, send_file, sent_file, set_access},
    command,
    home::{Home, id},
};
use tempfile::NamedTempFile;
use tokio::{
    sync::oneshot,
    time::{sleep, timeout},
};
use uuid::Uuid;

const KEY: &str = "sk-planted-0123456789";
const MB: usize = 1 << 20;

/// A file that arrives in parts, until one of them fails.
fn in_parts<const N: usize>(parts: [io::Result<Bytes>; N]) -> Body {
    let parts = parts.map(|part| part.map(Frame::data));
    Body::wrap(StreamBody::new(stream::iter(parts)))
}

/// So many zeros, which are never in memory together.
fn zeros(bytes: usize) -> Body {
    let part = Bytes::from(vec![0; MB]);
    let parts = (0..bytes.div_ceil(MB)).map(move |number| {
        let left = bytes - number * MB;
        io::Result::Ok(Frame::data(part.slice(..left.min(MB))))
    });
    Body::wrap(StreamBody::new(stream::iter(parts)))
}

async fn send_zeros(by: &Browser, name: &str, bytes: usize) -> (Uuid, Response) {
    let file = Uuid::new_v4();
    let url = format!("{}/api/prompt-files/{file}?name={name}", by.url);
    let request = by.client.put(url).header("sec-fetch-site", "same-origin");
    let request = request.header(header::CONTENT_LENGTH, bytes);
    (file, request.body(zeros(bytes)).send().await.unwrap())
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

/// Waits until the server has so many files, and the contents of so many.
async fn has(home: &Home, files: usize, contents: usize) {
    let folder = home.database.waiting_files();
    let mut found = (String::new(), 0);
    let expected = (files.to_string(), contents);
    let settled = async {
        while found != expected {
            sleep(Duration::from_millis(20)).await;
            let files = home.database.count("prompt_files").await;
            found = (files, fs::read_dir(&folder).unwrap().count());
        }
    };
    let settled = timeout(PATIENCE, settled).await.is_ok();
    assert!(settled, "{found:?} instead of {expected:?}");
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
    has(&home, 2, 2).await;
    // Only the folder has them, and nobody can read them there.
    let mut sizes = Vec::new();
    for file in fs::read_dir(home.database.waiting_files()).unwrap() {
        let path = file.unwrap().path();
        assert_eq!(fs::metadata(&path).unwrap().mode() & 0o777, 0o600);
        let kept = fs::read(&path).unwrap();
        assert!(!kept.windows(8).any(|part| part == b"planted "));
        sizes.push(kept.len());
    }
    sizes.sort();
    // Three parts, which each get a little longer.
    assert_eq!(sizes, [0, contents.len() + 3 * 29]);
    assert_eq!(home.database.count("prompt_file_parts").await, "0");

    let added = done(riley.post("/sessions", with(&new, &files)).await).await;
    let session = format!("/sessions/{}", added["id"].as_str().unwrap());
    let kept = "SELECT string_agg(name, ', ' ORDER BY position) FROM prompt_files
         WHERE prompt_id IS NOT NULL";
    assert_eq!(home.database.text(kept).await, "planted name.log, empty");
    // Taking back the prompt also takes back its files. Their contents are gone before the next one.
    done(riley.post(&format!("{session}/stop"), json!({})).await).await;
    assert_eq!(home.database.count("prompt_files").await, "0");

    let file = sent_file(riley, "planted name.log", contents).await;
    has(&home, 1, 1).await;
    let prompt = json!({ "text": "And this", "files": [file] });
    done(riley.post(&format!("{session}/prompts"), prompt).await).await;
    done(riley.delete(&session).await).await;
    assert_eq!(home.database.count("prompt_files").await, "0");
    sent_file(riley, "planted", "").await;
    has(&home, 1, 1).await;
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
    // What arrived of it goes at once.
    has(&home, 1, 1).await;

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
    has(&home, 2, 2).await;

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
    let (_, large) = send_zeros(riley, "large", 200 * MB + 1).await;
    let reason = refused(large, StatusCode::PAYLOAD_TOO_LARGE).await;
    assert!(reason.contains("200 MB together"), "{reason}");
    for name in ["", "nul\0", &"x".repeat(256)] {
        let wrong = send_file(riley, Uuid::new_v4(), name, "x").await;
        refused(wrong, StatusCode::UNPROCESSABLE_ENTITY).await;
    }
    let unknown = in_parts([Ok(Bytes::from("x"))]);
    let unknown = send_file(riley, Uuid::new_v4(), "unknown", unknown).await;
    refused(unknown, StatusCode::UNPROCESSABLE_ENTITY).await;

    // Each fits, but not both.
    let half = 100 * MB + 1;
    let mut two = Vec::new();
    for name in ["one", "two"] {
        let (file, sent) = send_zeros(riley, name, half).await;
        done(sent).await;
        two.push(file);
    }
    let mut many = Vec::new();
    for number in 0..11 {
        many.push(sent_file(riley, &number.to_string(), "x").await);
    }
    for (files, limit) in [(&two[..], "200 MB together"), (&many, "up to 10 files")] {
        let refusal = riley.post("/sessions", with(&new, files)).await;
        let reason = refused(refusal, StatusCode::CONFLICT).await;
        assert!(reason.contains(limit), "{reason}");
    }
    done(riley.post("/sessions", with(&new, &many[1..])).await).await;

    done(send_zeros(riley, "three", half).await.1).await;
    let (_, full) = send_zeros(riley, "more", half).await;
    let reason = refused(full, StatusCode::CONFLICT).await;
    assert!(reason.starts_with("Up to 400 MB"), "{reason}");
    // Those that no prompt came for make room after an hour. The others stay as long as their prompt.
    let later = "UPDATE prompt_files SET waits_until = waits_until - interval '1 hour'";
    home.database.run(later).await;
    sent_file(riley, "more", "x").await;
    has(&home, 11, 11).await;
}

#[tokio::test]
async fn a_large_file_is_never_in_memory_as_a_whole() {
    let home = home().await;
    let riley = &home.riley;
    let new = new_session(&home, riley).await;
    sent_file(riley, "small", vec![0; MB]).await;
    let peak = Peak::of(&home.server.process);
    sleep(Duration::from_millis(500)).await;
    let before = peak.so_far();
    let (file, sent) = send_zeros(riley, "clip.mov", 200 * MB).await;
    done(sent).await;
    let more = peak.so_far() - before;
    assert!(
        before > 0 && more < 60 * MB as u64,
        "{before} and {more} more"
    );
    done(riley.post("/sessions", with(&new, &[file])).await).await;
}

/// The database is usually on the same disk, and would stop.
#[tokio::test]
async fn files_leave_room_on_the_disk() {
    let space = NamedTempFile::new().unwrap();
    let free = |bytes: usize| fs::write(space.path(), bytes.to_string()).unwrap();
    free(2048 * MB + 10);
    let server = [("SWARM_TEST_FREE_SPACE", space.path().to_str().unwrap())];
    let home = Home::with_both(&[], &server).await;
    home.use_image("alpine:3.20").await;
    let riley = &home.riley;
    let new = new_session(&home, riley).await;
    let fits = sent_file(riley, "fits", vec![1; 10]).await;
    let refusal = send_file(riley, Uuid::new_v4(), "too much", vec![1; 11]).await;
    let reason = refused(refusal, StatusCode::CONFLICT).await;
    assert!(
        reason.starts_with("The server's disk is nearly full"),
        "{reason}"
    );

    // Others can fill it while a file arrives.
    free(4096 * MB);
    let (go_on, wait) = oneshot::channel::<()>();
    let first = stream::once(async { io::Result::Ok(Frame::data(Bytes::from(vec![1; MB]))) });
    let rest = stream::once(async {
        wait.await.unwrap();
        io::Result::Ok(Frame::data(Bytes::from(vec![1; MB])))
    });
    let url = format!(
        "{}/api/prompt-files/{}?name=slow",
        riley.url,
        Uuid::new_v4()
    );
    let slow = riley.client.put(url);
    let slow = slow
        .header("sec-fetch-site", "same-origin")
        .header(header::CONTENT_LENGTH, 2 * MB)
        .body(Body::wrap(StreamBody::new(Box::pin(first.chain(rest)))));
    let slow = tokio::spawn(slow.send());
    has(&home, 2, 2).await;
    free(2048 * MB);
    go_on.send(()).unwrap();
    let reason = refused(slow.await.unwrap().unwrap(), StatusCode::CONFLICT).await;
    assert!(
        reason.starts_with("The server's disk is nearly full"),
        "{reason}"
    );
    // Nothing is left of it, and prompts still work.
    has(&home, 1, 1).await;
    done(riley.post("/sessions", with(&new, &[fits])).await).await;
}

/// How often a session says that a prompt was taken back, and whether it still waits for a place.
async fn taken_back(home: &Home, session: &str) -> String {
    let asked = format!(
        "SELECT (SELECT count(*) FROM session_entries WHERE session_id = s.id
                 AND entry->>'type' = 'dropped') || ' ' || (waits_since IS NOT NULL)
         FROM sessions s WHERE id = '{session}'"
    );
    home.database.text(&asked).await
}

/// Prompts that wait for a place go on after a restore. A backup has no files, except one from
/// when they were in the database.
#[tokio::test]
async fn a_restore_takes_back_prompts_whose_files_are_gone() {
    let mut home = home().await;
    let riley = &home.riley;
    let new = new_session(&home, riley).await;
    let mut sessions = Vec::new();
    for files in [&["gone"][..], &["inside"], &["empty"], &[]] {
        let mut sent = Vec::new();
        for name in files {
            let contents = if *name == "empty" { "" } else { "x" };
            sent.push(sent_file(riley, name, contents).await);
        }
        let added = done(riley.post("/sessions", with(&new, &sent)).await).await;
        sessions.push(added["id"].as_str().unwrap().to_owned());
    }
    home.server.process.kill().await.unwrap();
    let wait = "UPDATE sessions SET waits_since = now(), waits_for = 'draining'";
    home.database.run(wait).await;
    home.database.keep_files_inside().await;
    let gone =
        "DELETE FROM prompt_file_parts USING prompt_files WHERE id = file_id AND name = 'gone'";
    home.database.run(gone).await;
    home.database.finish_restore().await;
    for (session, expected) in sessions
        .iter()
        .zip(["1 false", "0 true", "0 true", "0 true"])
    {
        assert_eq!(taken_back(&home, session).await, expected);
    }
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

    has(&home, 0, 0).await;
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
        "All saved AI and Git connections, the keys of model servers and the client secret of the sign-in provider were deleted, and prompts that waited with files were dropped"
    );
}
