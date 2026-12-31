//! How long agents work without their owners, and who hears of it.

use super::{personal::latest_in, shared::Laptop, *};

pub use super::support::home::COUNTS as SETTING;

impl Place {
    async fn counting(each: &str) -> Self {
        Self::with_both("", &[], &[(SETTING, each)]).await
    }

    pub(super) async fn set_worked(&self, session: &str, seconds: i64) {
        let set = format!(
            "UPDATE session_work SET seconds = {seconds} WHERE session_id = '{}'",
            id(session)
        );
        self.home.database.run(&set).await;
    }

    /// Has an agent on its owner's computer write to it, and waits until it is at work again.
    pub(super) async fn wake(&self, laptop: &Laptop, session: &str, steps: &str) -> Vec<Value> {
        let after = latest_in(self, session).await;
        let prompt = json!({ "id": Uuid::new_v4(), "text": steps, "byAgent": true });
        done(laptop.post(&format!("{session}/prompts"), prompt).await).await;
        let half = |entries: &[Value]| written(entries).is_some_and(|text| text == "Half ");
        until(self, session, after, half).await
    }

    async fn hold(&self, session: &str, change: &str) {
        let change = format!("UPDATE sessions SET {change} WHERE id = '{}'", id(session));
        self.home.database.run(&change).await;
    }
}

#[tokio::test]
async fn only_the_time_that_an_agent_works_counts() {
    let mut place = Place::counting("1").await;
    place.asked.hold(true);
    let session = place.start("say: Half |way").await;
    being_written(&place, &session, "Half ").await;
    place.home.counts(&session, "an agent at work").await;

    // Its subagents may go on alone.
    place
        .hold(&session, "working = false, helping = true")
        .await;
    place.home.counts(&session, "subagents").await;
    // Its daemon would hear of a stop and end it, so nobody else sees this one.
    let stops = format!(
        "BEGIN; UPDATE sessions SET stopping = true WHERE id = '{0}';
         CREATE TABLE while_stopping AS SELECT * FROM sessions_at_work;
         UPDATE sessions SET stopping = false WHERE id = '{0}'; COMMIT",
        id(&session)
    );
    assert_eq!(place.home.database.count("sessions_at_work").await, "1");
    place.home.database.run(&stops).await;
    assert_eq!(place.home.database.count("while_stopping").await, "0");
    let back = "working = true, helping = false";
    place.hold(&session, back).await;
    place.home.counts(&session, "an agent that goes on").await;

    // Nobody knows what goes on while its host is away.
    place.home.kill_worker().await;
    place.home.rests(&session, "a host that is offline").await;
    place.home.start_worker_again().await;
    place.home.counts(&session, "a host that is back").await;
    place.asked.hold(false);
    turn(&place, &session, 0).await;
    place.wait_for_state(&session, "idle").await;
    place.home.rests(&session, "an agent that is done").await;

    // It waits for its owner, and then for its command.
    let after = latest_in(&place, &session).await;
    place
        .prompt(&session, "slow: sleep 4246\nsay: Waiting")
        .await;
    let question = asks(&place, &session, after).await;
    place.wait_for_state(&session, "asking").await;
    place.home.rests(&session, "a question").await;
    allow(&place, &session, &question).await;
    turn(&place, &session, after).await;
    let waits = |one: &Value| one["background"].is_string();
    place.home.riley.wait_for(&session, waits).await;
    place
        .home
        .counts(&session, "a command that it waits for")
        .await;
    let meant = "UPDATE session_commands SET on_purpose = true";
    place.home.database.run(meant).await;
    place
        .home
        .rests(&session, "a command that it left there on purpose")
        .await;

    // A stopped sandbox does nothing.
    place
        .home
        .database
        .run("UPDATE session_commands SET on_purpose = false")
        .await;
    let sandbox = place.sandbox(&session).await;
    place.run(&sandbox, false).await;
    place.home.rests(&session, "a stopped sandbox").await;
}

/// The tests of Claude and ChatGPT plans have the limits of those.
#[tokio::test]
async fn a_key_at_its_limit_counts_nothing() {
    let place = Place::counting("1").await;
    place.asked.hold(true);
    let refuses = [AT_LIMIT, LATE_TITLES].map(String::from);
    place.asked.3.lock().unwrap().extend(refuses);
    let session = place.start("limited: Half |way").await;
    let tries = async |count: usize| {
        let enough = |all: &[Value]| of(all, "retry").len() >= count;
        until(&place, &session, 0, enough).await;
    };
    tries(1).await;
    // Also not while OpenCode asks again.
    place.home.rests(&session, "a key at its limit").await;
    // Other things can happen in a pause, such as that the session gets its title.
    tries(3).await;
    place.asked.hold(false);
    let is_named = |one: &Value| one["title"] == "A fitting title";
    place.home.riley.wait_for(&session, is_named).await;
    place.asked.hold(true);
    place
        .home
        .rests(&session, "a session with a new title")
        .await;
    // Its subagents may go on meanwhile.
    place.hold(&session, "helping = true").await;
    place.home.counts(&session, "its subagents").await;
    place.hold(&session, "helping = false").await;

    // Of subagents, the server only knows that they aren't done.
    let steps = "subagent: limited: Helped\nsay: It works on that";
    let helped = place.start(steps).await;
    turn(&place, &helped, 0).await;
    place.home.counts(&helped, "a subagent at a limit").await;

    let writes = place.start("limited: write: long.txt Half |of it").await;
    let is_limited = |all: &[Value]| !of(all, "retry").is_empty();
    until(&place, &writes, 0, is_limited).await;
    place.home.rests(&writes, "a key at its limit").await;
    place.asked.3.lock().unwrap().clear();
    // A file counts as soon as the agent begins to write it.
    let begins = |all: &[Value]| !of(all, "tool").is_empty();
    let entries = until(&place, &writes, 0, begins).await;
    assert!(of(&entries, "input").is_empty(), "{entries:?}");
    place
        .home
        .counts(&writes, "an agent that writes a file")
        .await;
    // It counts from the first word on, not only once the agent is done with something.
    being_written(&place, &session, "Half ").await;
    place.home.counts(&session, "an agent that goes on").await;
}

/// OpenCode keeps the part that it has as a text of its own, and begins a new one for the next try.
#[tokio::test]
async fn half_an_answer_counts_nothing_while_its_agent_waits() {
    let place = Place::counting("1").await;
    place.asked.hold(true);
    place.asked.3.lock().unwrap().push(AT_LIMIT.into());
    let session = place.start("broken: Half |way").await;
    being_written(&place, &session, "Half ").await;
    place.home.counts(&session, "an agent at work").await;

    // The connection breaks, and then the key is at its limit.
    place.asked.hold(false);
    let is_limited = |all: &[Value]| of(all, "retry").len() >= 2;
    let entries = until(&place, &session, 0, is_limited).await;
    let said = |entries: &[Value]| -> Vec<String> {
        let texts = of(entries, "text").into_iter();
        texts
            .map(|one| one["text"].as_str().unwrap().into())
            .collect()
    };
    assert_eq!(said(&entries), ["Half "], "{entries:?}");
    // It isn't unfinished any more.
    being_written(&place, &session, "").await;
    place.home.rests(&session, "a part that is over").await;

    place.asked.hold(true);
    place.asked.3.lock().unwrap().clear();
    being_written(&place, &session, "Half ").await;
    place.home.counts(&session, "an agent that goes on").await;
    place.asked.hold(false);
    let entries = turn(&place, &session, 0).await;
    assert_eq!(said(&entries), ["Half ", "Half way"], "{entries:?}");
}

#[tokio::test]
async fn a_prompt_that_waits_for_a_place_or_a_model_counts_nothing() {
    let place = Place::counting("1").await;
    let server = place.model_server(&place.service).await;
    done(
        place
            .home
            .alex
            .patch(
                &server,
                json!({ "name": "Tower", "address": format!("http://{}", place.service),
                    "mostRequests": 1, "hostId": null }),
            )
            .await,
    )
    .await;
    let coder = place.publish(&server, "Coder", true).await;
    place.asked.hold(true);
    let first = place.start_on(&coder, "say: Half |an answer").await;
    being_written(&place, &first, "Half ").await;
    let second = place.start_on(&coder, "say: Mine").await;
    until(&place, &second, 0, |all| {
        let last = all.iter().rev().find_map(|one| one["place"].as_i64());
        last == Some(1)
    })
    .await;
    place.home.counts(&first, "the one whose turn it is").await;
    place.home.rests(&second, "a place in line").await;
    place.asked.hold(false);
    turn(&place, &second, 0).await;

    place.share(100, 2).await;
    let third = place.start("say: Later").await;
    place.has_to_wait(&third).await;
    place.home.rests(&third, "a full machine").await;
    assert_eq!(place.home.worked(&third).await, 0);
}

#[tokio::test]
async fn only_its_owner_starts_the_time_anew() {
    // Nothing counts here, so whatever changes was set back.
    let place = Place::counting("0").await;
    let riley = &place.home.riley;
    let laptop = Laptop::new(&place, riley, "Laptop").await;
    let session = place.start("say: Ready").await;
    turn(&place, &session, 0).await;
    let had_worked = || place.set_worked(&session, 5000);

    // Not an agent on their computer.
    had_worked().await;
    let after = latest_in(&place, &session).await;
    let prompt = json!({ "id": Uuid::new_v4(), "text": "shell: true\nsay: Done", "byAgent": true });
    done(laptop.post(&format!("{session}/prompts"), prompt).await).await;
    let question = asks(&place, &session, after).await;
    assert_eq!(place.home.worked(&session).await, 5000);
    // But their own answer, whatever it is.
    let refuse = json!({ "answer": "refuse", "reason": "No" });
    done(laptop.post(&path(&session, &question), refuse).await).await;
    assert_eq!(place.home.worked(&session).await, 0);
    turn(&place, &session, after).await;

    had_worked().await;
    let after = latest_in(&place, &session).await;
    let own = Uuid::new_v4();
    let prompt = json!({ "id": own, "text": "shell: true\nsay: Done" });
    done(
        laptop
            .post(&format!("{session}/prompts"), prompt.clone())
            .await,
    )
    .await;
    assert_eq!(place.home.worked(&session).await, 0);
    asks(&place, &session, after).await;
    // One that arrives again isn't a new one.
    had_worked().await;
    done(laptop.post(&format!("{session}/prompts"), prompt).await).await;
    assert_eq!(place.home.worked(&session).await, 5000);
    // Choosing that it works without asking answers this one.
    let read = json!([{ "part": "general", "version": 1 }]);
    let on = json!({ "withoutAsking": true, "read": read });
    done(riley.post(&format!("{session}/without-asking"), on).await).await;
    assert_eq!(place.home.worked(&session).await, 0);
    turn(&place, &session, after).await;

    // From then on, the server answers. That isn't the owner.
    had_worked().await;
    let after = latest_in(&place, &session).await;
    let prompt = json!({ "id": Uuid::new_v4(), "text": "shell: true\nsay: Done", "byAgent": true });
    done(laptop.post(&format!("{session}/prompts"), prompt).await).await;
    let entries = turn(&place, &session, after).await;
    assert_eq!(of(&entries, "unasked").len(), 1, "{entries:?}");
    assert_eq!(place.home.worked(&session).await, 5000);

    // Neither is another agent of its plan.
    let tasks = json!([
        place.task("Fix it", "say: Ready"),
        place.task("Test it", "say: Ready")
    ]);
    let (_, sessions) = place.team(&laptop, tasks, 5).await;
    place.set_worked(&sessions[1], 5000).await;
    let after = latest_in(&place, &sessions[1]).await;
    let message = json!({ "agent": 2, "message": "say: Heard" });
    let steps = format!("team_send: {message}\nsay: Done");
    place.prompt(&sessions[0], &steps).await;
    turn(&place, &sessions[1], after).await;
    assert_eq!(place.home.worked(&sessions[1]).await, 5000);
}

impl Place {
    /// Waits until the owner of a session hears that its agent goes on, and returns when that was.
    async fn heard_of(&self, laptop: &Laptop, session: &str, hours: i64) -> Value {
        let is = |one: &Value| one["workedHours"] == hours;
        let shown = self.home.riley.wait_for(session, is).await;
        let all = laptop.json("/long-work").await;
        let mut found = all[0].clone();
        assert_eq!(all.as_array().unwrap().len(), 1, "{all}");
        let at = found["toldAt"].take();
        let expected = json!({ "sessionId": id(session), "title": shown["title"],
            "machineName": shown["machineName"], "hours": hours, "toldAt": null });
        assert_eq!(found, expected);
        at
    }
}

#[tokio::test]
async fn its_owner_hears_of_it_again_after_as_many_hours() {
    let mut place = Place::counting("1").await;
    let laptop = Laptop::new(&place, &place.home.riley, "Laptop").await;
    let alexs = Laptop::new(&place, &place.home.alex, "Alex's laptop").await;
    place.asked.hold(true);
    let session = place.start("say: Half |way").await;
    being_written(&place, &session, "Half ").await;
    // Nobody hears of it a moment before.
    place.set_worked(&session, 4 * 3600 - 60).await;
    place.home.counts(&session, "an agent at work").await;
    assert!(place.home.riley.json(&session).await["workedHours"].is_null());
    assert_eq!(laptop.json("/long-work").await, json!([]));

    place.set_worked(&session, 4 * 3600 - 2).await;
    let first = place.heard_of(&laptop, &session, 4).await;
    assert_eq!(alexs.json("/long-work").await, json!([]));
    place.home.restart_server().await;
    place.home.counts(&session, "after a restart").await;
    assert_eq!(place.heard_of(&laptop, &session, 4).await, first);
    // From a server that ends right before.
    place.home.server.process.kill().await.unwrap();
    place.set_worked(&session, 8 * 3600).await;
    place.home.start_server_again().await;
    let second = place.heard_of(&laptop, &session, 8).await;
    assert_ne!(first, second);

    // The next prompt starts it anew, for an agent that is still at work.
    place.prompt(&session, "say: More").await;
    assert!(place.home.riley.json(&session).await["workedHours"].is_null());
    assert_eq!(laptop.json("/long-work").await, json!([]));
    place.set_worked(&session, 4 * 3600).await;
    let third = place.heard_of(&laptop, &session, 4).await;

    // It ends, and then its daemon does too. When another agent has it work again, its owner hears nothing
    // twice. It doesn't ask any more, and they hear of that one too.
    let is_done = |one: &Value| one["state"] == "idle" && one["waiting"] == json!([]);
    place.asked.hold(false);
    place.home.riley.wait_for(&session, is_done).await;
    assert_eq!(laptop.json("/long-work").await, json!([]));
    docker(&["kill", &place.daemon().await]).await;
    let read = json!([{ "part": "general", "version": 1 }]);
    let on = json!({ "withoutAsking": true, "read": read });
    let path = format!("{session}/without-asking");
    done(place.home.riley.post(&path, on).await).await;
    place.asked.hold(true);
    let steps = "shell: true\nsay: Half |way";
    let entries = place.wake(&laptop, &session, steps).await;
    assert_eq!(of(&entries, "unasked").len(), 1, "{entries:?}");
    place.home.counts(&session, "after its daemon ended").await;
    assert_eq!(place.heard_of(&laptop, &session, 4).await, third);
    place.set_worked(&session, 8 * 3600).await;
    assert_ne!(place.heard_of(&laptop, &session, 8).await, third);

    // If its daemon ends while it works, the time stays, and only its owner can have it go on.
    let before = place.home.worked(&session).await;
    docker(&["kill", &place.daemon().await]).await;
    stopped_because(&place, &session).await;
    assert!(place.home.worked(&session).await >= before);
    assert!(place.home.riley.json(&session).await["workedHours"].is_null());
    assert_eq!(laptop.json("/long-work").await, json!([]));
    let prompt = json!({ "id": Uuid::new_v4(), "text": "say: More", "byAgent": true });
    let answer = laptop.post(&format!("{session}/prompts"), prompt).await;
    refused(answer, StatusCode::CONFLICT).await;

    // Nothing of it stays without its session.
    done(place.home.riley.delete(&session).await).await;
    assert_eq!(place.home.database.count("session_work").await, "0");
}

#[tokio::test]
async fn people_choose_after_how_many_hours_they_hear_of_it() {
    let place = Place::counting("1").await;
    let Home { alex, riley, .. } = &place.home;
    let path = "/long-work-hours";
    let laptop = Laptop::new(&place, riley, "Laptop").await;
    assert_eq!(riley.json(path).await, json!({ "hours": 4 }));
    for hours in [0, 25, -1] {
        let answer = riley.post(path, json!({ "hours": hours })).await;
        assert_eq!(answer.status(), StatusCode::UNPROCESSABLE_ENTITY, "{hours}");
    }
    place.asked.hold(true);
    let session = place.start("say: Half |way").await;
    being_written(&place, &session, "Half ").await;
    done(riley.post(path, json!({ "hours": null })).await).await;
    assert_eq!(riley.json(path).await, json!({ "hours": null }));
    assert_eq!(alex.json(path).await, json!({ "hours": 4 }));
    place.set_worked(&session, 30 * 3600).await;
    place
        .home
        .counts(&session, "although nobody hears of it")
        .await;
    assert_eq!(laptop.json("/long-work").await, json!([]));

    // It also counts for agents that are at work.
    place.set_worked(&session, 3700).await;
    done(riley.post(path, json!({ "hours": 24 })).await).await;
    place.home.counts(&session, "for longer").await;
    assert_eq!(laptop.json("/long-work").await, json!([]));
    done(riley.post(path, json!({ "hours": 1 })).await).await;
    place.heard_of(&laptop, &session, 1).await;

    // Never also counts for what they have heard of already.
    done(riley.post(path, json!({ "hours": null })).await).await;
    assert_eq!(laptop.json("/long-work").await, json!([]));
    assert!(riley.json(&session).await["workedHours"].is_null());
}
