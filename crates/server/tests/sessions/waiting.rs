//! Prompts that wait for a place on their machine, and go on by themselves.

use futures_util::future::join_all;

use super::*;
use crate::support::{backend::sandboxes, home::only};

impl Place {
    /// How many sandboxes each person may have on the machine, and run at once.
    pub(super) async fn share(&self, sandboxes: u32, running: u32) {
        let change = json!({ "shares": shares(sandboxes, running) });
        let settings = &self.home.settings;
        done(self.home.alex.patch(settings, change).await).await;
    }

    async fn limit(&self, of: &str, limits: Value) {
        let change = json!({ "limits": only(limits) });
        done(self.home.alex.patch(of, change).await).await;
    }

    pub(super) async fn run(&self, sandbox: &str, running: bool) {
        let change = json!({ "running": running });
        done(self.home.riley.patch(sandbox, change).await).await;
    }

    /// Waits until a session waits for a place, and returns why.
    pub(super) async fn has_to_wait(&self, session: &str) -> String {
        let waits = |session: &Value| session["waits"].is_object();
        let shown = self.home.riley.wait_for(session, waits).await;
        assert_eq!(shown["state"], "starting", "{shown}");
        let why = shown["problem"].as_str().unwrap();
        // It costs money later, when nobody looks.
        assert!(why.ends_with("To take it back, stop the session."), "{why}");
        why.to_owned()
    }

    /// Long enough for the server to look again a few times.
    pub(super) async fn stays_stopped(&self, sandbox: &str) {
        for _ in 0..30 {
            let shown = self.home.riley.json(sandbox).await;
            let state = shown["state"].as_str().unwrap();
            assert!(["stopping", "stopped"].contains(&state), "{shown}");
            sleep(Duration::from_millis(400)).await;
        }
    }
}

fn texts(entries: &[Value]) -> Vec<&str> {
    let texts = of(entries, "text").into_iter();
    texts.map(|entry| entry["text"].as_str().unwrap()).collect()
}

#[tokio::test]
async fn a_prompt_waits_until_its_owner_has_a_place() {
    let place = Place::new().await;
    let riley = &place.home.riley;
    place.share(3, 1).await;
    let personal = place.home.set_up_machine().await;
    let first = place.start_in(&personal, "say: One", json!({})).await;
    let after = last_number(&turn(&place, &first, 0).await);

    // The page can offer to stop what is in the way.
    let second = place.start("say: Two").await;
    let why = place.has_to_wait(&second).await;
    assert!(
        why.contains("as many sandboxes on this machine as you may"),
        "{why}"
    );
    let shown = riley.json(&second).await;
    assert_eq!(shown["waits"]["for"], "share");
    let machine = riley.json(&place.home.machine).await;
    assert_eq!(machine["full"]["for"], "share");
    let own = place.sandbox(&second).await;
    assert_eq!(riley.json(&own).await["state"], "stopped");
    // Another prompt keeps its place in the line.
    place.prompt(&second, "say: Three").await;
    let again = riley.json(&second).await;
    assert_eq!(again["waits"]["since"], shown["waits"]["since"]);
    assert_eq!(again["waiting"].as_array().unwrap().len(), 2);
    // Their own sandbox runs already, so this needs no other place.
    place.prompt(&first, "say: Four").await;
    let after = last_number(&turn(&place, &first, after).await);

    place.run(&personal, false).await;
    let entries = until(&place, &second, 0, |all| texts(all).len() == 2).await;
    assert_eq!(texts(&entries), ["Two", "Three"]);
    assert!(riley.json(&second).await["waits"].is_null());

    // Riley takes one back, and nothing starts it later.
    place.prompt(&first, "say: Never").await;
    place.has_to_wait(&first).await;
    done(riley.post(&format!("{first}/stop"), json!({})).await).await;
    let entries = until(&place, &first, after, |all| !of(all, "dropped").is_empty()).await;
    assert_eq!(of(&entries, "prompt")[0]["text"], "say: Never");
    let shown = place.wait_for_state(&first, "idle").await;
    assert!(shown["waits"].is_null(), "{shown}");
    place.run(&own, false).await;
    place.stays_stopped(&personal).await;
}

#[tokio::test]
async fn whoever_waits_longest_comes_first() {
    let place = Place::new().await;
    let riley = &place.home.riley;
    place
        .limit(&place.home.settings, json!({ "maxRunning": 1 }))
        .await;
    // Only one of them can have the last place.
    let prompts = ["say: One", "say: Two", "say: Three", "say: Four"];
    let sessions = join_all(prompts.map(|prompt| place.start(prompt))).await;
    let order = "SELECT string_agg(id::text, ' ' ORDER BY waits_since NULLS FIRST) FROM sessions";
    let order = place.home.database.text(order).await;
    let order: Vec<_> = order
        .split(' ')
        .map(|id| format!("/sessions/{id}"))
        .collect();
    assert_eq!(order.len(), sessions.len());
    turn(&place, &order[0], 0).await;
    for waiting in &order[1..] {
        let why = place.has_to_wait(waiting).await;
        assert!(why.starts_with("This machine is full right now."), "{why}");
        assert_eq!(riley.json(waiting).await["waits"]["for"], "room");
    }

    // A new sandbox is made, but doesn't go ahead. Neither does the start button.
    let own = place.home.create("Own").await;
    assert_eq!(riley.json(&own).await["state"], "stopped");
    for [done_with, next] in [[0, 1], [1, 2]] {
        let before = place.sandbox(&order[done_with]).await;
        place.run(&before, false).await;
        let start = riley.patch(&own, json!({ "running": true })).await;
        refused(start, StatusCode::CONFLICT).await;
        turn(&place, &order[next], 0).await;
        assert!(riley.json(&order[3]).await["waits"].is_object());
    }
}

/// A smaller sandbox on another machine may go ahead of a larger one, but not for ever.
#[tokio::test]
async fn a_large_sandbox_gets_its_place_in_the_end() {
    let place = Place::new().await;
    let (alex, riley) = (&place.home.alex, &place.home.riley);
    let mut large = sandboxes(IMAGE).await;
    let small = large["memoryMb"].as_u64().unwrap();
    large["memoryMb"] = (4 * small).into();
    let settings = add_machine(alex, &place.home.host, "Large", "linux").await;
    set_access(alex, &settings, &person(alex, "riley").await, true).await;
    let change = json!({
        "sandboxes": large, "network": { "network": "proxy" }, "shares": shares(9, 9)
    });
    done(alex.patch(&settings, change).await).await;
    // Beside the agent daemon.
    let memory = async |megabytes: u64| {
        let limits = json!({ "maxMemoryMb": 1024 + megabytes });
        place.limit(&place.home.host, limits).await;
    };
    memory(3 * small).await;
    turn(&place, &place.start("say: One").await, 0).await;

    let mut new = place.new_session("say: Large");
    new["machineId"] = id(&settings).into();
    let added = done(riley.post("/sessions", new).await).await;
    let waiting = format!("/sessions/{}", added["id"].as_str().unwrap());
    place.has_to_wait(&waiting).await;
    turn(&place, &place.start("say: Two").await, 0).await;

    let long = format!(
        "UPDATE sessions SET waits_since = now() - interval '31 minutes' WHERE id = '{}'",
        id(&waiting)
    );
    place.home.database.run(&long).await;
    // There is still room for this one.
    let behind = place.start("say: Three").await;
    place.has_to_wait(&behind).await;
    memory(6 * small).await;
    turn(&place, &waiting, 0).await;
    place.has_to_wait(&behind).await;
    memory(7 * small).await;
    turn(&place, &behind, 0).await;
}

#[tokio::test]
async fn nothing_goes_on_that_was_stopped() {
    let place = Place::new().await;
    let (alex, riley) = (&place.home.alex, &place.home.riley);
    let personal = place.home.set_up_machine().await;
    let session = place.start_in(&personal, "say: One", json!({})).await;
    let after = last_number(&turn(&place, &session, 0).await);
    place.run(&personal, false).await;
    place.home.wait_until(&personal, "stopped").await;
    let room = async |there_is: bool| {
        let limits = json!({ "maxRunning": if there_is { 9 } else { 0 } });
        place.limit(&place.home.host, limits).await;
    };

    // A draining machine takes nothing, and goes on where it was once that ends.
    room(false).await;
    place.prompt(&session, "say: Two").await;
    let drain = async |draining: bool| {
        let change = json!({ "draining": draining });
        done(alex.patch(&place.home.settings, change).await).await;
    };
    drain(true).await;
    room(true).await;
    let draining = |session: &Value| {
        let why = session["problem"].as_str().unwrap_or_default();
        why.contains("draining")
    };
    riley.wait_for(&session, draining).await;
    place.stays_stopped(&personal).await;
    drain(false).await;
    let after = last_number(&turn(&place, &session, after).await);

    // Alex takes Riley's access away while a prompt waits. It doesn't go on when Riley gets it
    // back, and says that it needs them.
    place.run(&personal, false).await;
    room(false).await;
    place.prompt(&session, "say: Three").await;
    place.has_to_wait(&session).await;
    let person = person(alex, "riley").await;
    set_access(alex, &place.home.settings, &person, false).await;
    assert!(riley.json(&session).await["waits"].is_null());
    room(true).await;
    set_access(alex, &place.home.settings, &person, true).await;
    place.stays_stopped(&personal).await;
    let shown = riley.json(&session).await;
    assert!(shown["waits"].is_null(), "{shown}");
    let why = shown["problem"].as_str().unwrap();
    assert!(why.contains("was stopped, so your prompt waits"), "{why}");
    place.prompt(&session, "say: Four").await;
    let entries = until(&place, &session, after, |all| texts(all).len() == 2).await;
    assert_eq!(texts(&entries), ["Three", "Four"]);

    // Riley stops the sandbox while the agent daemon has no room beside it.
    place.wait_for_state(&session, "idle").await;
    let daemon = place.daemon().await;
    let idle = "UPDATE sessions SET active_at = now() - interval '20 minutes'";
    place.home.database.run(idle).await;
    place
        .limit(&place.home.host, json!({ "maxMemoryMb": 200 }))
        .await;
    let sleeps = async {
        while docker(&["inspect", "-f", "{{.State.Running}}", &daemon]).await == "true" {
            sleep(Duration::from_millis(200)).await;
        }
    };
    timeout(Duration::from_secs(40), sleeps).await.unwrap();
    place.prompt(&session, "say: Five").await;
    place.has_to_wait(&session).await;
    // Why the agent stopped before says nothing about this prompt.
    let says_one_thing = async |what: &str| {
        for because in ["owner", "sandbox"] {
            let set = format!("UPDATE sessions SET stopped_because = '{because}'");
            place.home.database.run(&set).await;
            let shown = riley.json(&session).await;
            let why = shown["problem"].as_str().unwrap();
            assert!(why.contains(what), "{why}");
            assert!(shown["stoppedBecause"].is_null(), "{shown}");
        }
    };
    says_one_thing("Your prompt starts by itself").await;
    place.run(&personal, false).await;
    place.home.wait_until(&personal, "stopped").await;
    room(true).await;
    place.stays_stopped(&personal).await;
    assert!(riley.json(&session).await["waits"].is_null());
    says_one_thing("so your prompt waits").await;

    // Neither does anything after Alex disconnects the host.
    room(false).await;
    place.prompt(&session, "say: Six").await;
    place.has_to_wait(&session).await;
    done(
        alex.post(&format!("{}/revoke", place.home.host), json!({}))
            .await,
    )
    .await;
    assert!(riley.json(&session).await["waits"].is_null());
}

#[tokio::test]
async fn a_prompt_waits_for_a_day_at_most() {
    let place = Place::new().await;
    let riley = &place.home.riley;
    place
        .limit(&place.home.host, json!({ "maxRunning": 0 }))
        .await;
    let session = place.start("say: Late").await;
    place.has_to_wait(&session).await;
    let late = "UPDATE sessions SET waits_since = now() - interval '23 hours'";
    place.home.database.run(late).await;
    sleep(Duration::from_secs(12)).await;
    place.has_to_wait(&session).await;

    let late = "UPDATE sessions SET waits_since = now() - interval '25 hours'";
    place.home.database.run(late).await;
    // The server looks for prompts first, so this can still be there at the moment when it stops.
    let is_over = |one: &Value| one["state"] == "idle" && one["waiting"] == json!([]);
    let shown = riley.wait_for(&session, is_over).await;
    let why = shown["stoppedBecause"].as_str().unwrap();
    assert!(
        why.contains("waited a day") && why.contains("Send it again"),
        "{why}"
    );
    assert!(shown["waits"].is_null());
    // Riley can still read it.
    let entries = until(&place, &session, 0, |all| !of(all, "dropped").is_empty()).await;
    assert_eq!(of(&entries, "prompt")[0]["text"], "say: Late");

    place.limit(&place.home.host, json!({})).await;
    place.stays_stopped(&place.sandbox(&session).await).await;
    place.prompt(&session, "say: Now").await;
    let after = last_number(&entries);
    assert_eq!(texts(&turn(&place, &session, after).await), ["Now"]);
    assert!(riley.json(&session).await["stoppedBecause"].is_null());
}

#[tokio::test]
async fn waiting_prompts_keep_their_place_over_a_restore() {
    let mut place = Place::new().await;
    place.share(3, 1).await;
    let personal = place.home.set_up_machine().await;
    let first = place.start_in(&personal, "say: One", json!({})).await;
    turn(&place, &first, 0).await;
    let riley = &place.home.riley;
    let old = place.start("say: Too old").await;
    place.has_to_wait(&old).await;
    let file = sent_file(riley, "notes.txt", "Read this").await;
    let mut new = place.new_session("say: At last");
    new["files"] = json!([file]);
    let added = done(riley.post("/sessions", new).await).await;
    let waiting = format!("/sessions/{}", added["id"].as_str().unwrap());
    place.has_to_wait(&waiting).await;
    let since = format!(
        "SELECT waits_since::text FROM sessions WHERE id = '{}'",
        id(&waiting)
    );
    let before = place.home.database.text(&since).await;

    place.home.server.process.kill().await.unwrap();
    let late = format!(
        "UPDATE sessions SET waits_since = now() - interval '25 hours' WHERE id = '{}'",
        id(&old)
    );
    place.home.database.run(&late).await;
    // Newer backups have no files, and then a restore takes such a prompt back.
    place.home.database.keep_files_inside().await;
    place.home.database.finish_restore().await;
    let asked = place.asked.all().len();
    place.home.start_server_again().await;
    let alex = &place.home.alex;
    done(alex.sign_in("alex", PASSWORD).await).await;
    alex.wait_until_online(&place.home.host, true).await;
    // There is room now, but the server is closed.
    sleep(Duration::from_secs(12)).await;
    let still = "sessions WHERE waits_since IS NOT NULL";
    assert_eq!(place.home.database.count(still).await, "2");
    let starts = "sandboxes WHERE wanted = 'running'";
    assert_eq!(place.home.database.count(starts).await, "0");
    assert_eq!(place.asked.all().len(), asked);

    // It counts from when Riley sent it, not from the restore.
    assert_eq!(place.home.database.text(&since).await, before);

    let riley = &place.home.riley;
    place.home.open().await;
    let entries = turn(&place, &waiting, 0).await;
    assert_eq!(texts(&entries), ["At last"]);
    assert_eq!(
        of(&entries, "prompt")[0]["files"],
        json!([{ "name": "notes.txt", "bytes": 9 }])
    );
    let shown = riley.json(&waiting).await;
    assert!(shown["stoppedBecause"].is_null(), "{shown}");

    let shown = place.wait_for_state(&old, "idle").await;
    let why = shown["stoppedBecause"].as_str().unwrap();
    assert!(why.contains("waited a day"), "{why}");
    let entries = until(&place, &old, 0, |all| !of(all, "dropped").is_empty()).await;
    assert_eq!(of(&entries, "prompt")[0]["text"], "say: Too old");
    place.stays_stopped(&place.sandbox(&old).await).await;
    // Nothing else goes on.
    assert_eq!(riley.json(&personal).await["state"], "stopped");
}

#[tokio::test]
async fn only_some_agents_work_in_a_sandbox_at_once() {
    let place = Place::new().await;
    let riley = &place.home.riley;
    let personal = place.home.set_up_machine().await;
    let mut one = shares(9, 9);
    one["sandboxAgents"] = 1.into();
    let change = json!({ "shares": one });
    done(place.home.alex.patch(&place.home.settings, change).await).await;
    place.asked.hold(true);
    let first = place.start_in(&personal, "say: One|!", json!({})).await;
    place.wait_for_state(&first, "working").await;
    let second = place.start_in(&personal, "say: Two|!", json!({})).await;
    let third = place.start_in(&personal, "say: Three", json!({})).await;
    for waiting in [&second, &third] {
        let why = place.has_to_wait(waiting).await;
        assert!(why.starts_with("As many agents as possible"), "{why}");
    }
    let machine = riley.json(&place.home.machine).await;
    assert_eq!(machine["personal"][0]["full"]["for"], "agents");
    // The one at work takes more. So does another sandbox.
    place.prompt(&first, "say: More").await;
    assert!(riley.json(&first).await["waits"].is_null());
    turn(&place, &place.start("say: Elsewhere").await, 0).await;

    done(riley.post(&format!("{first}/stop"), json!({})).await).await;
    place.wait_for_state(&second, "working").await;
    place.has_to_wait(&third).await;
    place.asked.hold(false);
    turn(&place, &second, 0).await;
    turn(&place, &third, 0).await;

    // One that waits for Riley makes place for another. Both may work once it has its answer.
    let asks = place.start_in(&personal, "shell: echo hi\nsay: Done", json!({}));
    let asks = asks.await;
    let shown = place.wait_for_state(&asks, "asking").await;
    assert!(shown["waits"].is_null());
    place.asked.hold(true);
    let fourth = place.start_in(&personal, "say: Four|!", json!({})).await;
    place.wait_for_state(&fourth, "working").await;
    allowed_turn(&place, &asks, 0).await;
    place.asked.hold(false);
    turn(&place, &fourth, 0).await;
}

/// Its worker refuses to start it again, so the agent would wait for nothing.
#[tokio::test]
async fn an_agent_stops_if_there_is_no_place_for_its_sandbox_any_more() {
    let place = Place::new().await;
    let riley = &place.home.riley;
    place.share(3, 2).await;
    let other = place.sandbox(&place.start("say: Other").await).await;
    place.home.wait_until(&other, "running").await;
    let session = place.start("shell: sleep 4246\nsay: Never said").await;
    let question = asks(&place, &session, 0).await;
    allow(&place, &session, &question).await;
    let sandbox = place.sandbox(&session).await;
    wait_for_sleeping(&place, &sandbox, "1").await;
    // Without questions for a title. The other session may ask for its own again, because OpenCode
    // drops one that comes in a bad moment.
    let by_agents = || {
        let asked = place.asked.all().into_iter();
        asked.filter(|(_, one)| one["tools"].is_array()).count()
    };
    let asked = by_agents();

    // Both go on with a smaller share, until one of them ends by itself.
    place.share(3, 1).await;
    place.home.kill_sandbox(&sandbox).await;
    let reason = timeout(Duration::from_secs(60), stopped_because(&place, &session));
    let reason = reason.await.expect("the agent waits for its sandbox");
    assert!(reason.contains("your running sandbox limit"), "{reason}");
    let entries = turn(&place, &session, 0).await;
    assert!(of(&entries, "text").is_empty(), "{entries:?}");
    assert_eq!(by_agents(), asked);

    // The next prompt waits for the same, and goes on once there is a place.
    place.prompt(&session, "say: Back").await;
    let shown = place.wait_for_state(&session, "starting").await;
    let why = shown["problem"].as_str().unwrap();
    assert!(why.contains("your running sandbox limit"), "{why}");
    assert!(shown["stoppedBecause"].is_null(), "{shown}");
    place.run(&other, false).await;
    let entries = turn(&place, &session, last_number(&entries)).await;
    assert_eq!(texts(&entries), ["Back"]);
    assert!(riley.json(&session).await["stoppedBecause"].is_null());
}

/// With a new encryption key, the server deletes the saved keys. Nobody disconnected anything, so
/// the prompt stays, but it can't take a place from anyone until it has an AI connection.
#[tokio::test]
async fn a_prompt_without_an_ai_connection_takes_no_place() {
    let place = Place::new().await;
    let riley = &place.home.riley;
    let room = async |there_is: bool| {
        let limits = json!({ "maxRunning": if there_is { 9 } else { 0 } });
        place.limit(&place.home.host, limits).await;
    };
    room(false).await;
    let session = place.start("say: Later").await;
    place.has_to_wait(&session).await;
    let since = "SELECT waits_since::text FROM sessions";
    let before = place.home.database.text(since).await;
    // Like the server does it when it gets the new key.
    let lose = "DELETE FROM ai_connections WHERE api_key IS NOT NULL";
    place.home.database.run(lose).await;
    room(true).await;
    place.stays_stopped(&place.sandbox(&session).await).await;
    let shown = riley.json(&session).await;
    assert_eq!(shown["waiting"][0]["text"], "say: Later");
    for nothing in ["waits", "problem"] {
        assert!(shown[nothing].is_null(), "{shown}");
    }
    let why = shown["stoppedBecause"].as_str().unwrap();
    assert!(why.contains("Choose another one"), "{why}");
    assert_eq!(place.home.database.text(since).await, before);

    // With another one, it goes on where it was in the line.
    let second = place.connect("Second").await;
    let chosen = json!({ "aiConnectionId": second, "model": "test-model" });
    done(
        riley
            .post(&format!("{session}/ai-connection"), chosen)
            .await,
    )
    .await;
    assert_eq!(texts(&turn(&place, &session, 0).await), ["Later"]);
}
