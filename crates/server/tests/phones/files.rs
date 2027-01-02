//! Files that the app sends before the prompt they belong to. No OpenCode ever gets them.

use std::io;

use axum::body::Bytes;
use futures_util::{StreamExt, stream};
use http_body_util::StreamBody;
use hyper::body::Frame;
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use reqwest::{Body, header};
use tokio::sync::oneshot;

use super::*;
use crate::support::{
    browser::{send_file, zeros},
    home::{Home, id},
};

const WRITE: &str = "/api/experimental/fs/write";
const LARGEST: usize = 200 << 20;

fn path(id: Uuid, name: &str) -> String {
    format!("/tmp/uploads/{id}/{name}")
}

/// The way the app does it. It also names a folder, which can be any.
fn upload(phone: &Phone, path: &str) -> reqwest::RequestBuilder {
    let path = utf8_percent_encode(path, NON_ALPHANUMERIC);
    let route = format!("{WRITE}?location%5Bdirectory%5D=%2Fpeople&path={path}");
    let request = phone.request(Method::POST, &route);
    request.header("content-type", "application/octet-stream")
}

async fn sent(phone: &Phone, id: Uuid, name: &str, contents: &str) -> Response {
    let request = upload(phone, &path(id, name)).body(contents.to_owned());
    request.send().await.unwrap()
}

/// One that says it has so many bytes, and stops after the first until the other end of this says
/// something or is gone.
fn slow(request: reqwest::RequestBuilder, bytes: usize) -> (oneshot::Sender<()>, Waits) {
    let (go_on, wait) = oneshot::channel::<()>();
    let first = stream::once(async { io::Result::Ok(Frame::data(Bytes::from("x"))) });
    let rest = stream::once(async move {
        let _ = wait.await;
        io::Result::Ok(Frame::data(Bytes::from(vec![b'x'; bytes - 1])))
    });
    let body = Body::wrap(StreamBody::new(Box::pin(first.chain(rest))));
    let request = request.header(header::CONTENT_LENGTH, bytes).body(body);
    (go_on, tokio::spawn(request.send()))
}

type Waits = tokio::task::JoinHandle<reqwest::Result<Response>>;

/// Name and size of all files, and whose they are.
async fn kept(swarm: &Swarm) -> String {
    let all = "SELECT coalesce(string_agg(concat_ws(' ', username, name, bytes, complete), ', '
             ORDER BY username, name), '')
         FROM prompt_files JOIN users u ON u.id = owner_id";
    swarm.database.text(all).await
}

async fn wait_for(swarm: &Swarm, expected: &str) {
    let mut now = kept(swarm).await;
    let settled = async {
        while now != expected {
            sleep(Duration::from_millis(20)).await;
            now = kept(swarm).await;
        }
    };
    let settled = timeout(PATIENCE, settled).await.is_ok();
    assert!(settled, "{now:?} instead of {expected:?}");
}

#[tokio::test]
async fn a_file_from_a_phone_waits_on_the_server_for_its_prompt() {
    let swarm = Swarm::new().await;
    let phone = Phone::added(&swarm.server, &swarm.riley).await;
    let id = Uuid::new_v4();
    // Again after an answer that got lost, which starts over.
    for contents in ["planted", "planted contents"] {
        let answer = done(sent(&phone, id, "clip 1.mov", contents).await).await;
        assert_eq!(
            answer,
            json!({ "data": { "path": path(id, "clip 1.mov") } })
        );
    }
    assert_eq!(kept(&swarm).await, "riley clip 1.mov 16 t");
    let folder = swarm.database.waiting_files();
    for file in std::fs::read_dir(folder).unwrap() {
        let contents = std::fs::read(file.unwrap().path()).unwrap();
        assert!(!contents.windows(7).any(|part| part == b"planted"));
    }

    // Someone else's phone has files of its own, also with the same ID.
    let alexs = Phone::added(&swarm.server, &swarm.alex).await;
    done(sent(&alexs, id, "x", "x").await).await;
    // The same rules as for files from the web page, whatever a phone calls them.
    done(sent(&phone, Uuid::new_v4(), "..", "x").await).await;
    done(send_file(&swarm.riley, Uuid::new_v4(), "web", "x").await).await;
    let all = "alex x 1 t, riley .. 1 t, riley clip 1.mov 16 t, riley web 1 t";
    assert_eq!(kept(&swarm).await, all);

    // Nothing was ever written there, and no OpenCode heard of any of it.
    assert!(!std::path::Path::new(&format!("/tmp/uploads/{id}")).exists());
    assert_eq!(swarm.keeper.heard(), []);
    assert!(!swarm.server.log().contains("planted") && !swarm.server.log().contains("clip"));
}

/// Someone's phone, with a machine whose sandboxes work. Also returns what a new session there needs.
async fn with_a_machine(keeper: &Keeper) -> (Home, Phone, Value) {
    let home = Home::with_both(&[], &[("SWARM_PHONES", &keeper.socket())]).await;
    home.use_image("alpine:3.20").await;
    let phone = Phone::added(&home.server, &home.riley).await;
    let connection = json!({
        "name": "Work", "provider": "compatible", "address": "https://model.test/v1", "key": "sk-x"
    });
    let connection = done(home.riley.post("/ai-connections", connection).await).await;
    let new = json!({
        "machineId": id(&home.machine), "aiConnectionId": connection["id"], "model": "m",
        "text": "Look",
    });
    (home, phone, new)
}

#[tokio::test]
async fn a_prompt_from_a_phone_gets_the_files_that_it_names() {
    let keeper = Keeper::start();
    let (home, phone, new) = with_a_machine(&keeper).await;
    let riley = person(&home.alex, "riley").await;
    let riley: Uuid = id(&riley).parse().unwrap();
    let alexs = Phone::added(&home.server, &home.alex).await;
    let ids = [Uuid::new_v4(), Uuid::new_v4()];
    done(sent(&phone, ids[0], "clip.mov", "x").await).await;
    // This is Alex's, so nothing that Riley's phone says changes it.
    done(sent(&alexs, ids[1], "alexs", "x").await).await;
    let hours = async |name: &str| {
        let left = format!(
            "SELECT round(extract(epoch FROM waits_until - now()) / 3600)::text FROM prompt_files
             WHERE name = '{name}'"
        );
        home.database.text(&left).await
    };
    assert_eq!(hours("clip.mov").await, "1");
    let attached = ids.map(|id| json!({ "name": "x", "mime": "x", "path": path(id, "x") }));
    let prompt = json!({ "text": "Look", "metadata": { "attachments": attached } });
    let route = "/api/session/ses_1/prompt";
    done(phone.send(Method::POST, route, &prompt).await).await;
    // It may wait there until the agent is done.
    assert_eq!(hours("clip.mov").await, "24");
    assert_eq!(hours("alexs").await, "1");
    assert_eq!(keeper.heard().len(), 1);

    // What the plugin asks for once it is its turn.
    let start = async |files: &[Uuid], prompt: Uuid| {
        let mut new = new.clone();
        new["files"] = json!(files);
        new["promptId"] = json!(prompt);
        keeper.send_server(riley, "POST", "/sessions", &new).await
    };
    let (status, answer) = start(&ids, Uuid::new_v4()).await;
    assert_eq!(status, 409, "{answer}");
    assert!(answer.contains("Attach them again"), "{answer}");
    // The app sends them again under other IDs, so these would only take up room.
    assert_eq!(hours("clip.mov").await, "1");
    // Once, also if it asks again because the answer got lost.
    let prompt = Uuid::new_v4();
    for _ in 0..2 {
        let (status, answer) = start(&ids[..1], prompt).await;
        assert_eq!(status, 200, "{answer}");
    }
    let given = "SELECT string_agg(name, ', ') FROM prompt_files WHERE prompt_id IS NOT NULL";
    assert_eq!(home.database.text(given).await, "clip.mov");
    assert_eq!(
        home.riley.json("/sessions").await.as_array().unwrap().len(),
        1
    );
    let (status, answer) = start(&ids[..1], Uuid::new_v4()).await;
    assert_eq!(status, 409, "{answer}");
}

/// The app takes "not found" for a server without files, and then sends no more until someone
/// opens it again.
#[tokio::test]
async fn a_phone_cannot_send_every_file() {
    let swarm = Swarm::new().await;
    let phone = Phone::added(&swarm.server, &swarm.riley).await;
    let id = Uuid::new_v4();
    for wrong in [
        "/etc/passwd".to_owned(),
        format!("/tmp/uploads/{id}/../../../etc/passwd"),
        path(id, "a/b"),
        path(id, ""),
        path(id, "nul\0"),
        path(id, &"x".repeat(256)),
        "/tmp/uploads/x/a".to_owned(),
    ] {
        let answer = upload(&phone, &wrong).body("x").send().await.unwrap();
        assert_eq!(answer.status(), StatusCode::BAD_REQUEST, "{wrong}");
    }
    let unknown = stream::iter([io::Result::Ok(Frame::data(Bytes::from("x")))]);
    let unknown = upload(&phone, &path(id, "unknown")).body(Body::wrap(StreamBody::new(unknown)));
    let answer = unknown.send().await.unwrap();
    assert_eq!(answer.status(), StatusCode::BAD_REQUEST);

    let large = |bytes| {
        let request = upload(&phone, &path(Uuid::new_v4(), "clip.mov"));
        let request = request.header(header::CONTENT_LENGTH, bytes);
        request.body(zeros(bytes)).send()
    };
    let answer = large(LARGEST + 1).await.unwrap();
    assert_eq!(answer.status(), StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(kept(&swarm).await, "");
    for _ in 0..2 {
        done(large(LARGEST).await.unwrap()).await;
    }
    // No more can wait, and trying again soon wouldn't help.
    let answer = sent(&phone, id, "more", "x").await;
    assert_eq!(answer.status(), StatusCode::CONFLICT);
    assert!(!answer.headers().contains_key("retry-after"));
    assert_eq!(swarm.keeper.heard(), []);
}

/// The app only says that it couldn't upload the file, and to which machine it would have gone.
#[tokio::test]
async fn a_session_says_why_a_file_from_a_phone_is_missing() {
    let keeper = Keeper::start();
    let (home, phone, new) = with_a_machine(&keeper).await;
    let riley = &home.riley;
    let begin = async || {
        let added = done(riley.post("/sessions", new.clone()).await).await;
        format!("/sessions/{}", added["id"].as_str().unwrap())
    };
    let session = begin().await;
    let shown = async || riley.json(&session).await["phoneFile"].clone();
    let send = async |machine: &str, bytes: usize| {
        let folder = utf8_percent_encode(machine, NON_ALPHANUMERIC);
        let file = path(Uuid::new_v4(), "my%20\u{202e}clip.mov");
        let route = format!("{WRITE}?location%5Bdirectory%5D=%2Fpeople%2Fx%2F{folder}&path={file}");
        let request = phone.request(Method::POST, &route);
        let request = request.header(header::CONTENT_LENGTH, bytes);
        request.body(zeros(bytes)).send().await.unwrap().status()
    };
    assert_eq!(shown().await, Value::Null);
    let too_large = StatusCode::PAYLOAD_TOO_LARGE;
    assert_eq!(send("Windows VMs", LARGEST + 1).await, too_large);
    assert_eq!(shown().await, Value::Null);
    assert_eq!(send("Linux containers", LARGEST + 1).await, too_large);
    let why = shown().await;
    let start = "my [U+202E]clip.mov from your phone wasn't sent. The files of a prompt can have";
    assert!(why.as_str().unwrap().starts_with(start), "{why}");
    // One that began after that has nothing to do with it.
    let later = riley.json(&begin().await).await;
    assert!(later["phoneFile"].is_null() && later["phoneFileId"].is_null());

    // The app sends all files of a prompt at once, so this one may belong to the same.
    assert_eq!(send("Linux containers", 1).await, StatusCode::OK);
    assert_eq!(shown().await, why);
    sleep(Duration::from_secs(10)).await;
    assert_eq!(send("Linux containers", 1).await, StatusCode::OK);
    assert_eq!(shown().await, Value::Null);

    // Or until its person has read it. Nobody else can close it, and a page that still shows the one
    // before doesn't close this.
    let note = async || {
        assert_eq!(send("Linux containers", LARGEST + 1).await, too_large);
        let id = riley.json(&session).await["phoneFileId"].clone();
        format!("/phones/files/{}", id.as_str().unwrap())
    };
    let (before, now) = (note().await, note().await);
    for (by, path) in [(riley, &before), (&home.alex, &now)] {
        done(by.delete(path).await).await;
        assert!(!shown().await.is_null(), "{path}");
    }
    // Twice, as from two browsers.
    for _ in 0..2 {
        done(riley.delete(&now).await).await;
        assert_eq!(shown().await, Value::Null);
    }
}

/// Such as in a tunnel. The app only tries again by itself if it hears that it can.
#[tokio::test]
async fn a_phone_can_send_a_file_again_after_it_got_stuck() {
    let swarm = Swarm::new().await;
    let phone = Phone::added(&swarm.server, &swarm.riley).await;
    let file = Uuid::new_v4();
    let (_go_on, stuck) = slow(upload(&phone, &path(file, "clip.mov")), 3);
    // It may stand still for 30 seconds.
    let answer = timeout(PATIENCE * 3, stuck).await.unwrap();
    let answer = answer.unwrap().unwrap();
    assert_eq!(answer.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(answer.headers()["retry-after"], "2");
    wait_for(&swarm, "").await;
    done(sent(&phone, file, "clip.mov", "all").await).await;
    assert_eq!(kept(&swarm).await, "riley clip.mov 3 t");
}

#[tokio::test]
async fn a_phone_sends_a_few_files_at_once_and_none_once_it_is_signed_out() {
    let swarm = Swarm::new().await;
    let phone = Phone::added(&swarm.server, &swarm.riley).await;
    let mut going = Vec::new();
    for name in ["a", "b", "c"] {
        going.push(slow(upload(&phone, &path(Uuid::new_v4(), name)), 3));
    }
    wait_for(&swarm, "riley a 3 f, riley b 3 f, riley c 3 f").await;
    // The app tries this again by itself.
    let next = Uuid::new_v4();
    let answer = sent(&phone, next, "d", "x").await;
    assert_eq!(answer.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(answer.headers()["retry-after"], "2");
    let (go_on, first) = going.remove(0);
    go_on.send(()).unwrap();
    done(first.await.unwrap().unwrap()).await;
    done(sent(&phone, next, "d", "x").await).await;

    let all = swarm.riley.json("/sign-ins").await;
    let all = all.as_array().unwrap();
    let phone_there = all.iter().find(|one| one["phone"] == true).unwrap();
    let sign_in = format!("/sign-ins/{}", phone_there["id"].as_str().unwrap());
    done(swarm.riley.delete(&sign_in).await).await;
    for (_go_on, one) in going {
        // The answer may not get through, because the rest of the file never comes.
        let answer = timeout(PATIENCE, one).await.unwrap().unwrap();
        assert!(answer.is_err() || answer.unwrap().status() == StatusCode::UNAUTHORIZED);
    }
    // What arrived of them is gone, and what was complete can still go with a prompt.
    wait_for(&swarm, "riley a 3 t, riley d 1 t").await;
    let answer = sent(&phone, Uuid::new_v4(), "e", "x").await;
    assert_eq!(answer.status(), StatusCode::UNAUTHORIZED);
}
