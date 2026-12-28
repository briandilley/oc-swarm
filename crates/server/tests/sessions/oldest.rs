//! The server with the oldest agent daemon that it lets in.

use std::{fs, path::Path};

use swarm_protocol::OLDEST_WORKER;

use super::{shared::Laptop, *};
use support::browser::sent_file;

#[tokio::test]
async fn the_oldest_agent_daemon_still_works() {
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    let stand_in = format!("../protocol/oldest/{OLDEST_WORKER}/agent-daemon.mjs");
    let stand_in = fs::read_to_string(here.join(stand_in)).unwrap();
    let daemon = usage::daemon(|_| stand_in);
    let folder = daemon.path().to_str().unwrap();
    let mut place = Place::with("", &[("SWARM_HELPER_DIR", folder)]).await;
    let session = place.start("ls").await;
    let question = asks(&place, &session, 0).await;
    allow(&place, &session, &question).await;
    let entries = turn(&place, &session, 0).await;
    assert_eq!(of(&entries, "text")[0]["text"], "Still here");
    let shown = place.wait_for_state(&session, "idle").await;
    assert_eq!(shown["title"], "The oldest");
    let riley = &place.home.riley;
    let counted = |session: &Value| session["used"]["input"] == 1000;
    riley.wait_for(&session, counted).await;
    let changes = format!("{session}/changes");
    let changes = done(riley.post(&changes, json!({})).await).await;
    assert_eq!(changes["files"].as_array().unwrap().len(), 2);
    assert_eq!(changes["ignored"], 2);

    // It takes another model with the next prompt, and needs no update for that.
    let second = place.connect("Second").await;
    let laptop = Laptop::new(&place, riley, "Laptop").await;
    done(models::choose(&laptop, &session, &second, "other-model", 0).await).await;
    let before = last_number(&entries);
    place.prompt(&session, "ls -a").await;
    let question = asks(&place, &session, before).await;
    allow(&place, &session, &question).await;
    let entries = turn(&place, &session, before).await;
    assert_eq!(of(&entries, "model")[0]["model"], "other-model");
    let counted = |session: &Value| session["used"]["input"] == 2000;
    riley.wait_for(&session, counted).await;
    let used = "SELECT string_agg(model || ' ' || input, ', ' ORDER BY model) FROM usage";
    let used = place.home.database.text(used).await;
    assert_eq!(used, "other-model 1000, test-model 1000");

    // It still knows what a new server has to hear.
    place.home.restart_server().await;
    let riley = &place.home.riley;
    let file = sent_file(riley, "notes.txt", "Read this").await;
    let prompt = json!({ "text": "ls again", "files": [file] });
    done(riley.post(&format!("{session}/prompts"), prompt).await).await;
    asks(&place, &session, last_number(&entries)).await;
    let is_there = |entries: &[Value]| !of(entries, "prompt").is_empty();
    let prompted = until(&place, &session, last_number(&entries), is_there).await;
    assert_eq!(
        of(&prompted, "prompt")[0]["files"],
        json!([{ "name": "notes.txt", "bytes": 9 }])
    );
    done(riley.post(&format!("{session}/stop"), json!({})).await).await;
    let is_idle = |session: &Value| session["state"] == "idle" && session["stopping"] == false;
    riley.wait_for(&session, is_idle).await;
    let before = personal::latest_in(&place, &session).await;
    place.prompt(&session, "use a shared tool").await;
    let shared = turn(&place, &session, before).await;
    let result = of(&shared, "result")[0];
    assert_eq!(result["failed"], true);
    assert_eq!(result["text"], "This tool isn't shared any more.");
    // It sleeps and wakes up like a newer one. The stand-in forgets its sessions then.
    place.puts_daemon_to_sleep().await;
    let next = place.start("ls").await;
    asks(&place, &next, 0).await;
    for session in [&session, &next] {
        done(riley.delete(session).await).await;
    }
    place.host_deleted_all().await;

    let log = place.home.worker_files.log.text();
    // Daemons come with their worker, so only here does a newer one ask this to save its logins.
    let mut wrong = log.lines().filter(|line| line.contains("wrong request"));
    assert!(wrong.all(|line| line.contains(": /end null")), "{log}");
    // Signing out of a Claude plan has no body that could change.
    for request in [
        "connections",
        "tools",
        "follow",
        "prompts",
        "prompts-with-files",
        "calls",
        "answers",
        "stop",
        "usage",
        "changes",
        "remove",
    ] {
        assert!(
            log.contains(&format!("understood {request}")),
            "{request}: {log}"
        );
    }
}

/// Those daemons give every session a title of their own.
#[tokio::test]
async fn an_older_daemon_cant_rename_an_agent_of_a_plan() {
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    let stand_in = format!("../protocol/oldest/{OLDEST_WORKER}/agent-daemon.mjs");
    let stand_in = fs::read_to_string(here.join(stand_in)).unwrap();
    let daemon = usage::daemon(|_| stand_in);
    let folder = daemon.path().to_str().unwrap();
    let place = Place::with("", &[("SWARM_HELPER_DIR", folder)]).await;
    let riley = &place.home.riley;
    let laptop = Laptop::new(&place, riley, "Laptop").await;
    let tasks = json!([place.task("Fix the parser", "ls")]);
    let plan = place.propose(&laptop, tasks).await;
    let approval = json!({ "version": 1, "hours": 4, "messages": 30 });
    done(riley.post(&format!("{plan}/approve"), approval).await).await;
    let session = place.started(&plan, 1).await.remove(0);
    let entries = until(&place, &session, 0, |all| !of(all, "title").is_empty()).await;
    // Open pages hear the same.
    assert_eq!(of(&entries, "title")[0]["title"], "Fix the parser");
    assert_eq!(riley.json(&session).await["title"], "Fix the parser");
}
