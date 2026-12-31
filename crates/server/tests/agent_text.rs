//! What agents are told about where they work, as administrators change it. `sessions/told.rs` has what
//! agents get of it.

mod support;

use reqwest::{Method, StatusCode};
use serde_json::{Value, json};
use support::{
    browser::{Browser, add_machine, audit, done, invite, refused, set_up},
    worker::add_host,
};

const SWARM: &str = "/agent-text";

async fn set(alex: &Browser, path: &str, text: Option<&str>) {
    done(alex.send(Method::PUT, path, json!({ "text": text })).await).await;
}

#[tokio::test]
async fn alex_changes_the_text_for_everyone_and_for_one_machine() {
    let (database, _server, alex) = set_up().await;
    let host = add_host(&alex, "Tower").await;
    let workshop = add_machine(&alex, &host, "Workshop", "linux").await;
    let den = add_machine(&alex, &host, "Den", "linux").await;
    let [workshop, den] = [workshop, den].map(|machine| format!("{machine}/agent-text"));
    let state = async |path: &str| {
        let shown = alex.json(path).await;
        let text = shown["text"].as_str().unwrap().to_owned();
        (text, shown["own"] == true, shown["standardChanged"] == true)
    };

    let first = alex.json(SWARM).await;
    let standard = first["standard"].as_str().unwrap();
    assert!(standard.starts_with("You're working in OpenCode Swarm, on the machine {machine}."));
    for path in [SWARM, &workshop, &den] {
        assert_eq!(state(path).await, (standard.into(), false, false));
    }

    // Machines have it at once, except those with their own.
    set(&alex, SWARM, Some(" Be quick on {machine}.\r\nThanks. ")).await;
    let everyone = "Be quick on {machine}.\nThanks.";
    assert_eq!(state(&den).await, (everyone.into(), false, false));
    set(&alex, &workshop, Some("Be slow.")).await;
    set(&alex, SWARM, Some("Be kind.")).await;
    assert_eq!(state(&workshop).await, ("Be slow.".into(), true, false));
    assert_eq!(state(&den).await, ("Be kind.".into(), false, false));
    assert_eq!(alex.json(&workshop).await["swarm"], "Be kind.");
    let own = alex.json(SWARM).await["machines"].take();
    assert_eq!(own.as_array().unwrap().len(), 1, "{own}");
    assert_eq!(own[0]["name"], "Workshop");
    assert_eq!(
        host,
        format!("/hosts/{}", own[0]["hostId"].as_str().unwrap())
    );

    // A new version of the swarm brings another standard text. Nothing that Alex wrote changes.
    database
        .run("UPDATE installation SET agent_text_standard = 'old'; UPDATE machines SET agent_text_standard = 'old' WHERE agent_text IS NOT NULL")
        .await;
    assert_eq!(state(SWARM).await, ("Be kind.".into(), true, true));
    assert_eq!(state(&workshop).await, ("Be slow.".into(), true, true));
    // Whoever saves theirs again has seen it.
    set(&alex, SWARM, Some("Be kind.")).await;
    assert_eq!(state(SWARM).await, ("Be kind.".into(), true, false));

    set(&alex, &workshop, None).await;
    assert_eq!(state(&workshop).await, ("Be kind.".into(), false, false));
    // The standard one as it is doesn't count as changed, so the next one replaces it.
    set(&alex, SWARM, Some(standard)).await;
    assert_eq!(state(SWARM).await, (standard.into(), false, false));

    let events = audit(&alex).await;
    let events: Vec<_> = events
        .iter()
        .filter(|event| event[1].contains("told"))
        .map(|event| [&event[0], &event[1], &event[2], &event[3]].map(String::as_str))
        .collect();
    let [swarm, machine] = [
        "Changed what agents are told",
        "Changed what agents on a machine are told",
    ];
    let own = |new: &str, old: &str| format!("{new}. Was: {old}");
    let written = |length| format!("A text of its own with {length} characters");
    let [standard, shared] = ["The standard text", "The text of the swarm"];
    let details = [
        own(&written(30), standard),
        own(&written(8), shared),
        own(&written(8), &written(30)),
        own(shared, &written(8)),
        own(standard, &written(8)),
    ];
    let expected = [
        ["alex", swarm, "", &details[0]],
        ["alex", machine, "Workshop", &details[1]],
        ["alex", swarm, "", &details[2]],
        ["alex", machine, "Workshop", &details[3]],
        ["alex", swarm, "", &details[4]],
    ];
    assert_eq!(events, expected);
}

#[tokio::test]
async fn nobody_saves_a_text_with_a_mistake() {
    let (_database, server, alex) = set_up().await;
    let host = add_host(&alex, "Tower").await;
    let machine = add_machine(&alex, &host, "Workshop {folder}", "linux").await;
    let settings = alex.json(&machine).await;
    let tried = async |text: &str, machine: &Value| {
        let body = json!({ "text": text, "machineId": machine });
        done(alex.post("/agent-text/preview", body).await).await
    };
    let shown = tried("On {machine}: {network} {{machine}}", &settings["id"]).await;
    // A name stays a name. Nobody has chosen a network there.
    let told = shown["told"].as_str().unwrap();
    assert!(
        told.starts_with("On Workshop {folder}: You only reach approved sites."),
        "{told}"
    );
    assert!(told.ends_with(" {machine}"), "{told}");
    assert_eq!(shown["problem"], Value::Null);

    let long = "x".repeat(8001);
    for (text, why) in [
        ("On {machin}", "The swarm doesn't know {machin}."),
        (" ", "Enter a text"),
        (&long, "too long"),
    ] {
        let problem = tried(text, &Value::Null).await["problem"].take();
        assert!(problem.as_str().unwrap().contains(why), "{problem}");
        for path in [SWARM, &format!("{machine}/agent-text")] {
            let answer = alex.send(Method::PUT, path, json!({ "text": text })).await;
            let reason = refused(answer, StatusCode::UNPROCESSABLE_ENTITY).await;
            assert_eq!(reason, problem.as_str().unwrap());
        }
    }
    assert_eq!(alex.json(SWARM).await["own"], false);

    // A machine that is on another host isn't there.
    let other = add_host(&alex, "Blade").await;
    let id = settings["id"].as_str().unwrap();
    let path = format!("{other}/machines/{id}/agent-text");
    refused(alex.get(&path).await, StatusCode::NOT_FOUND).await;

    let (_, riley) = invite(&server, &alex, "riley").await;
    for path in [SWARM, &format!("{machine}/agent-text")] {
        refused(riley.get(path).await, StatusCode::FORBIDDEN).await;
        let change = riley.send(Method::PUT, path, json!({ "text": "Mine" }));
        refused(change.await, StatusCode::FORBIDDEN).await;
    }
}
