//! Sessions that work without asking. Their daemons ask as always, and the server answers.

use super::{personal::latest_in, shared::Laptop, *};

/// As if its owner had chosen it.
async fn set(place: &Place, session: &str, without_asking: bool) {
    let change = format!(
        "UPDATE sessions SET without_asking = {without_asking} WHERE id = '{}'",
        id(session)
    );
    place.home.database.run(&change).await;
}

#[tokio::test]
async fn an_agent_works_without_asking_until_that_is_undone() {
    let place = Place::new().await;
    let riley = &place.home.riley;
    // Only there, leaving its folder is a question too.
    let sandbox = place.home.set_up_machine().await;
    let session = place.start_in(&sandbox, "say: Ready", json!({})).await;
    let ready = turn(&place, &session, 0).await;
    assert_eq!(riley.json(&session).await["withoutAsking"], false);
    let other = place.start_in(&sandbox, "shell: touch never", json!({}));
    let other = other.await;
    asks(&place, &other, 0).await;

    set(&place, &session, true).await;
    assert_eq!(riley.json(&session).await["withoutAsking"], true);
    let prompt = [
        "shell: echo one > a.txt",
        "subagent: shell: echo two > b.txt; say: Helped",
        "read: /etc/hostname",
        "say: Done",
    ];
    place.prompt(&session, &prompt.join("\n")).await;
    let after = last_number(&ready);
    // The subagent may be done sooner or later than the agent.
    let entries = until(&place, &session, after, |entries| {
        of(entries, "unasked").len() == 3 && !of(entries, "ended").is_empty()
    });
    let entries = entries.await;
    place.wait_for_state(&session, "idle").await;
    let there = async |script: &str| {
        let script = format!("cd /workspace/{} && {script}", id(&session));
        place.home.inside(&sandbox, &script).await
    };
    let made = there("cat a.txt b.txt").await;
    assert_eq!(made, "one\ntwo");
    for kind in ["asks", "settled"] {
        assert!(of(&entries, kind).is_empty(), "{entries:?}");
    }
    let tools = of(&entries, "tool");
    let unasked = of(&entries, "unasked");
    let (helpers, own): (Vec<&Value>, Vec<&Value>) = unasked
        .iter()
        .copied()
        .partition(|one| one["subagent"] == true);
    // Nothing else says what a subagent ran.
    assert_eq!(helpers.len(), 1, "{unasked:?}");
    assert_eq!(helpers[0]["input"]["command"], "echo two > b.txt");
    for (one, name) in own.iter().zip(["shell", "read"]) {
        let tool = tools.iter().find(|tool| tool["id"] == one["tool"]);
        assert_eq!(tool.unwrap()["name"], name, "{unasked:?}");
        assert!(one["input"].is_null(), "{one}");
    }
    let waited = format!(
        "SELECT coalesce(sum(waited), 0)::text FROM usage_activity WHERE session_id = '{}'",
        id(&session)
    );
    assert_eq!(place.home.database.text(&waited).await, "0");
    let left = "SELECT count(*)::text FROM session_questions WHERE NOT shown";
    assert_eq!(place.home.database.text(left).await, "0");

    // It counts for nothing else.
    let shown = riley.json(&other).await;
    assert_eq!(shown["state"], "asking", "{shown}");
    assert_eq!(shown["withoutAsking"], false);

    // And from the next command on, it asks again.
    set(&place, &session, false).await;
    let after = latest_in(&place, &session).await;
    place
        .prompt(&session, "shell: touch c.txt\nsay: Done")
        .await;
    asks(&place, &session, after).await;
    place.wait_for_state(&session, "asking").await;
    assert_eq!(there("ls").await, "a.txt\nb.txt");
}

/// Asks for that, and returns the parts that their owner still has to read.
async fn choose(place: &Place, session: &str, on: bool, read: Value) -> Vec<Value> {
    let path = format!("{session}/without-asking");
    let body = json!({ "withoutAsking": on, "read": read });
    let told = done(place.home.riley.post(&path, body).await).await;
    told["unread"].as_array().unwrap().clone()
}

fn parts(unread: &[Value]) -> Vec<&str> {
    let parts = unread.iter();
    parts.map(|one| one["part"].as_str().unwrap()).collect()
}

/// Every version of the text that is newest now.
fn as_read(unread: &[Value]) -> Value {
    let read = unread.iter();
    read.map(|one| json!({ "part": one["part"], "version": one["version"] }))
        .collect()
}

#[tokio::test]
async fn choosing_it_answers_what_is_open_and_needs_the_text_once() {
    let place = Place::new().await;
    let riley = &place.home.riley;
    let sandbox = place.home.set_up_machine().await;
    let prompt = "subagent: shell: touch b; say: Helped\nshell: touch a\nsay: Done";
    let session = place.start_in(&sandbox, prompt, json!({})).await;
    let open = until(&place, &session, 0, |entries| {
        of(entries, "asks").len() == 2
    });
    let open = last_number(&open.await);
    let means = "It runs every command by itself";
    assert_eq!(riley.json(&session).await["withoutAskingMeans"], means);

    // Nothing changes before they have read what it means, in its newest version.
    let unread = choose(&place, &session, true, json!([])).await;
    assert_eq!(parts(&unread), ["general"]);
    assert!(unread[0]["text"].as_str().unwrap().contains("any command"));
    let earlier = json!([{ "part": "general", "version": 0 }]);
    assert_eq!(choose(&place, &session, true, earlier).await, unread);
    let shown = riley.json(&session).await;
    assert_eq!(shown["withoutAsking"], false);
    assert_eq!(shown["state"], "asking");

    let left = choose(&place, &session, true, as_read(&unread)).await;
    assert!(left.is_empty(), "{left:?}");
    let entries = until(&place, &session, 0, |entries| {
        of(entries, "settled").len() == 2 && !of(entries, "ended").is_empty()
    });
    let entries = entries.await;
    // What the subagent said wakes the agent once more.
    place.until_asked(&session, "</background-result>").await;
    for settled in of(&entries, "settled") {
        assert_eq!(settled["answer"], "once", "{settled}");
        assert_eq!(settled["bySetting"], true, "{settled}");
    }
    assert!(of(&entries, "unasked").is_empty(), "{entries:?}");
    let change = of(&entries, "without-asking");
    assert_eq!(change.len(), 1);
    assert_eq!(
        (&change[0]["on"], &change[0]["by"]),
        (&json!(true), &json!("owner"))
    );
    assert!(change[0]["device"].is_null() && change[0]["at"].is_string());
    assert!(change[0]["number"].as_i64().unwrap() > open);
    let made = format!("cd /workspace/{} && ls", id(&session));
    assert_eq!(place.home.inside(&sandbox, &made).await, "a\nb");

    // Once is enough, also on a device. Saying it again changes nothing.
    let after = latest_in(&place, &session).await;
    let laptop = Laptop::new(&place, riley, "Laptop").await;
    let turn_off = json!({ "withoutAsking": false });
    let path = format!("{session}/without-asking");
    for _ in 0..2 {
        let told = done(laptop.post(&path, turn_off.clone()).await).await;
        assert_eq!(told["unread"], json!([]));
    }
    place.prompt(&session, "shell: touch c\nsay: Done").await;
    let question = asks(&place, &session, after).await;
    let told = done(laptop.post(&path, json!({ "withoutAsking": true })).await).await;
    assert_eq!(told["unread"], json!([]));
    let entries = turn(&place, &session, after).await;
    let changes = of(&entries, "without-asking");
    let changes: Vec<_> = changes
        .iter()
        .map(|one| (one["on"] == true, one["device"].as_str().unwrap()))
        .collect();
    assert_eq!(changes, [(false, "Laptop"), (true, "Laptop")]);
    assert_eq!(of(&entries, "settled")[0]["id"], question["id"]);

    // A tool on a device still needs its person.
    laptop.share().await;
    let after = last_number(&entries);
    let prompt = "shell: touch d\nshared_browser_shot: {}\nsay: Done";
    place.prompt(&session, prompt).await;
    let question = laptop.asks(&place, &session, after).await;
    assert_eq!(question["kind"], "shared", "{question}");
    for on in [false, true] {
        assert!(choose(&place, &session, on, json!([])).await.is_empty());
    }
    let quiet = timeout(Duration::from_secs(2), laptop.next(&[])).await;
    assert!(quiet.is_err(), "{quiet:?}");
    assert_eq!(riley.json(&session).await["state"], "asking");

    // Where it reaches more, only that part is new. So is one whose text says something else now.
    let database = &place.home.database;
    // It counts before the sandbox starts again with that, too.
    database.run("UPDATE machines SET network = 'normal'").await;
    let means = "It runs every command by itself, and reaches your home network";
    assert_eq!(riley.json(&session).await["withoutAskingMeans"], means);
    let unread = choose(&place, &session, true, json!([])).await;
    assert_eq!(parts(&unread), ["network"]);
    database.run("UPDATE read_warnings SET version = 0").await;
    let unread = choose(&place, &session, true, as_read(&unread)).await;
    assert_eq!(parts(&unread), ["general"]);
    // Neither asks anyone again whose sessions work like this already.
    assert_eq!(riley.json(&session).await["withoutAsking"], true);
}
