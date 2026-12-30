//! Sessions that work without asking. Their daemons ask as always, and the server answers.

use super::*;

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
    let latest = "SELECT max(number)::text FROM session_entries WHERE session_id = ";
    let latest = format!("{latest}'{}'", id(&session));
    let after = place.home.database.text(&latest).await.parse().unwrap();
    place
        .prompt(&session, "shell: touch c.txt\nsay: Done")
        .await;
    asks(&place, &session, after).await;
    place.wait_for_state(&session, "asking").await;
    assert_eq!(there("ls").await, "a.txt\nb.txt");
}
