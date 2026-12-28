//! What the OpenCode for someone's phones does with their sessions. This asks the server as our plugin
//! there does: over the container's socket, and without any token.

use tokio::io::AsyncReadExt;
use uuid::Uuid;

use super::{support::keeper::Keeper, *};

/// Adds a phone with the button on the phone itself, and returns whose it is.
async fn add_phone(place: &Place, by: &Browser, name: &str) -> Uuid {
    let code = by.post("/phones/code", json!({ "onThisPhone": true }));
    let code = done(code.await).await;
    let code = code["code"].as_str().unwrap();
    let url = format!("{}/auth/connect/{code}", place.home.server.url);
    let given = reqwest::Client::new().get(url);
    let given = given.header("accept", "application/json").send().await;
    done(given.unwrap()).await;
    id(&person(&place.home.alex, name).await).parse().unwrap()
}

#[tokio::test]
async fn a_persons_phones_work_with_their_sessions_and_no_others() {
    let keeper = Keeper::start();
    let socket = keeper.socket();
    let place = Place::with_both("", &[], &[("SWARM_PHONES", &socket)]).await;
    let riley = add_phone(&place, &place.home.riley, "riley").await;
    let alex = add_phone(&place, &place.home.alex, "alex").await;
    let sent = async |person: Uuid, method: &str, path: &str, body: Value| {
        let (status, answer) = keeper.send_server(person, method, path, &body).await;
        assert!((200..300).contains(&status), "{method} {path}: {answer}");
        let (_, text) = answer.split_once("\r\n\r\n").unwrap();
        serde_json::from_str::<Value>(text).unwrap_or_default()
    };

    // A new one, which asks before it runs a command.
    let new = place.new_session("shell: echo from-a-phone\nsay: Done");
    let made = sent(riley, "POST", "/sessions", new.clone()).await;
    let session = format!("/sessions/{}", made["id"].as_str().unwrap());
    let question = asks(&place, &session, 0).await;
    let waiting = sent(riley, "GET", "/questions", Value::Null).await;
    assert_eq!(waiting.as_array().unwrap().len(), 1, "{waiting}");

    // Alex is an administrator, and has a phone too.
    for path in ["/sessions", "/questions", "/ai-connections"] {
        assert_eq!(
            sent(alex, "GET", path, Value::Null).await,
            json!([]),
            "{path}"
        );
    }
    let once = json!({ "answer": "once" });
    let model = json!({ "aiConnectionId": place.connection, "model": "other-model" });
    let models = format!("/ai-connections/{}/models", place.connection);
    for (method, path, body) in [
        ("GET", session.clone(), json!({})),
        ("GET", format!("{session}/entries?after=0"), json!({})),
        (
            "POST",
            format!("{session}/prompts"),
            json!({ "text": "say: Mine" }),
        ),
        ("POST", path(&session, &question), once.clone()),
        ("POST", format!("{session}/ai-connection"), model),
        ("POST", format!("{session}/stop"), json!({})),
        ("GET", models, json!({})),
    ] {
        let (status, answer) = keeper.send_server(alex, method, &path, &body).await;
        assert_eq!(status, 404, "{method} {path}: {answer}");
    }
    // With Riley's AI connection on a machine that both may use.
    let (status, answer) = keeper.send_server(alex, "POST", "/sessions", &new).await;
    assert!((400..500).contains(&status), "{answer}");

    // Nothing of that arrived. Riley answers, and the agent goes on.
    sent(riley, "POST", &path(&session, &question), once).await;
    let entries = turn(&place, &session, 0).await;
    assert!(json!(entries).to_string().contains("from-a-phone"));
    let before = place.home.riley.json(&session).await;
    assert_eq!(
        (&before["state"], &before["model"]),
        (&json!("idle"), &json!("test-model"))
    );

    // One from the web page goes on in the same way, and stops.
    let web = place.start("say: Hello").await;
    let web_entries = turn(&place, &web, 0).await;
    let last = web_entries.last().unwrap()["number"].as_i64().unwrap();
    place.asked.hold(true);
    let prompt = json!({ "text": "say: Half|way", "id": Uuid::new_v4() });
    for _ in 0..2 {
        // The plugin sends it again if the answer got lost.
        sent(riley, "POST", &format!("{web}/prompts"), prompt.clone()).await;
    }
    place.wait_for_state(&web, "working").await;
    sent(riley, "POST", &format!("{web}/stop"), json!({})).await;
    place.wait_for_state(&web, "idle").await;
    place.asked.hold(false);
    let after = turn(&place, &web, last).await;
    let arrived = of(&after, "prompt");
    assert_eq!(arrived.len(), 1, "{after:?}");

    // Following ends with the last phone, although the agent could still say more.
    let entries = format!("{web}/entries?after=0");
    let mut follows = keeper.begin(riley, "GET", &entries, &Value::Null).await;
    let mut part = vec![0; 1 << 16];
    let read = timeout(Duration::from_secs(20), follows.read(&mut part)).await;
    assert!(read.unwrap().unwrap() > 0);
    let sign_ins = place.home.riley.json("/sign-ins").await;
    let mut phones = sign_ins.as_array().unwrap().iter();
    let phone = phones.find(|one| one["phone"] == true).unwrap();
    let phone = format!("/sign-ins/{}", phone["id"].as_str().unwrap());
    done(place.home.riley.delete(&phone).await).await;
    let ended = async { while follows.read(&mut part).await.is_ok_and(|read| read > 0) {} };
    timeout(Duration::from_secs(5), ended).await.unwrap();
    // The session itself stays, and so does everything of the web page.
    assert_eq!(place.home.riley.json(&web).await["state"], "idle");
}
