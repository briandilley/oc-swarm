//! Changing the model or the AI connection of a session that goes on.

use std::{fs, path::Path};

use reqwest::Response;
use swarm_protocol::OLDEST_WORKER;

use super::{personal::latest_in, shared::Laptop, *};

/// Like the plugin does it. `seen` is how many choices the device knows of.
pub async fn choose(
    device: &Laptop,
    session: &str,
    connection: &str,
    model: &str,
    seen: i32,
) -> Response {
    let chosen = json!({ "aiConnectionId": connection, "model": model, "choices": seen });
    let path = format!("{session}/ai-connection");
    device.post(&path, chosen).await
}

impl Asked {
    /// The key and the model of every question from an agent, but not the ones for titles.
    pub fn by_agents(&self) -> Vec<(String, String)> {
        let all = self.all().into_iter();
        let all = all.filter(|(_, question)| question["tools"].is_array());
        all.map(|(key, question)| {
            let model = question["model"].as_str().unwrap().into();
            (key.replace("Bearer ", ""), model)
        })
        .collect()
    }
}

fn place_of(entries: &[Value], kind: &str) -> usize {
    let mut kinds = entries.iter().map(|entry| &entry["type"]);
    kinds.position(|one| one == kind).unwrap()
}

fn pair(key: &str, model: &str) -> (String, String) {
    (key.into(), model.into())
}

#[tokio::test]
async fn a_new_model_counts_from_the_next_prompt() {
    let mut place = Place::new().await;
    let second = place.connect("Second").await;
    let laptop = Laptop::new(&place, &place.home.riley, "Laptop").await;
    let session = place.start("shell: echo penguins\nsay: As it began").await;
    let question = asks(&place, &session, 0).await;
    done(choose(&laptop, &session, &second, "other-model", 0).await).await;
    let shown = place.home.riley.json(&session).await;
    assert_eq!(shown["model"], "test-model");
    assert_eq!(shown["aiConnectionId"], place.connection.as_str());
    assert_eq!(
        shown["next"],
        json!({
            "aiConnectionId": second, "connection": "Second",
            "model": "other-model", "modelName": "other-model",
        })
    );

    // The agent isn't done, so this waits, also while the server restarts.
    place.prompt(&session, "say: With the new one").await;
    place.home.restart_server().await;
    let caught_up = |session: &Value| session["behind"] == false;
    place.home.riley.wait_for(&session, caught_up).await;
    sleep(Duration::from_secs(5)).await;
    let shown = place.home.riley.json(&session).await;
    assert_eq!(shown["waiting"][0]["text"], "say: With the new one");
    assert_eq!(place.asked.by_agents(), [pair(KEY, "test-model")]);

    // The rest of the turn uses the model that it began with.
    allow(&place, &session, &question).await;
    let all = turns(&place, &session, 0, 2).await;
    assert_eq!(
        place.asked.by_agents(),
        [
            pair(KEY, "test-model"),
            pair(KEY, "test-model"),
            pair(NEW_KEY, "other-model")
        ]
    );
    let heard = place.last_question();
    assert!(heard.contains("echo penguins") && heard.contains("As it began"));
    let texts = of(&all, "text");
    let texts: Vec<_> = texts.iter().map(|text| &text["text"]).collect();
    assert_eq!(texts, ["As it began", "With the new one"]);

    // Its history says where that was: after the first turn, and before the next prompt.
    let place_of = |kind: &str, nth: usize| {
        let mut places = (0..all.len()).filter(|at| all[*at]["type"] == kind);
        places.nth(nth).unwrap()
    };
    let changed = place_of("model", 0);
    assert!(place_of("ended", 0) < changed && changed < place_of("prompt", 1));
    assert_eq!(all[changed]["model"], "other-model");
    assert_eq!(all[changed]["connection"], "Second");
    assert_eq!(of(&all, "model").len(), 1);
    let shown = place.wait_for_state(&session, "idle").await;
    assert_eq!(shown["model"], "other-model");
    assert_eq!(shown["aiConnectionId"], second.as_str());
    assert_eq!(shown["next"], Value::Null);
}

#[tokio::test]
async fn a_choice_counts_once_and_only_from_its_owners_devices() {
    let place = Place::new().await;
    let (alex, riley) = (&place.home.alex, &place.home.riley);
    let second = place.connect("Second").await;
    let laptop = Laptop::new(&place, riley, "Laptop").await;
    let phone = Laptop::new(&place, riley, "Phone").await;
    let session = place.start("say: Hello").await;
    turn(&place, &session, 0).await;

    // Browsers can't, whatever they say.
    let chosen = json!({ "aiConnectionId": second, "model": "other-model", "choices": 0 });
    let path = format!("{session}/ai-connection");
    refused(riley.post(&path, chosen).await, StatusCode::CONFLICT).await;
    // Someone else's session, connection, and one that never existed look the same.
    let new = json!({
        "name": "Alex's", "provider": "compatible", "address": "https://model.test/v1", "key": NEW_KEY
    });
    let theirs = done(alex.post("/ai-connections", new).await).await;
    let theirs = theirs["id"].as_str().unwrap();
    let others = Laptop::new(&place, alex, "Other").await;
    let nothing = uuid::Uuid::new_v4().to_string();
    let mut answers = Vec::new();
    for (device, connection) in [(&others, theirs), (&laptop, theirs), (&laptop, &nothing)] {
        let answer = choose(device, &session, connection, "other-model", 0).await;
        answers.push(refused(answer, StatusCode::NOT_FOUND).await);
    }
    assert!(answers.iter().all(|one| *one == answers[0]), "{answers:?}");
    let shown = riley.json(&session).await;
    assert_eq!(
        [&shown["next"], &shown["choices"]],
        [&json!(null), &json!(0)]
    );

    // The answer may get lost, so the device asks again. Both arrive at the same time.
    let same = || choose(&laptop, &session, &second, "other-model", 0);
    let (one, other) = tokio::join!(same(), same());
    done(one).await;
    done(other).await;
    assert_eq!(riley.json(&session).await["choices"], 1);
    // Another device doesn't know that yet.
    let late = choose(&phone, &session, &place.connection, "third-model", 0).await;
    let late = refused(late, StatusCode::CONFLICT).await;
    assert!(late.contains("in the meantime"), "{late}");
    let shown = riley.json(&session).await;
    assert_eq!(shown["next"]["model"], "other-model");
    // Now it does.
    let last = choose(&phone, &session, &place.connection, "third-model", 1).await;
    done(last).await;
    let shown = riley.json(&session).await;
    assert_eq!(shown["next"]["model"], "third-model");
    // Back to what it was changes nothing.
    done(choose(&phone, &session, &place.connection, "test-model", 2).await).await;
    let shown = riley.json(&session).await;
    assert_eq!(
        [&shown["next"], &shown["choices"]],
        [&json!(null), &json!(3)]
    );
    let before = latest_in(&place, &session).await;
    place.prompt(&session, "say: The same as before").await;
    let next = turn(&place, &session, before).await;
    assert!(of(&next, "model").is_empty());
    assert_eq!(place.asked.by_agents(), vec![pair(KEY, "test-model"); 2]);
}

#[tokio::test]
async fn a_prompt_for_a_connection_that_is_gone_reaches_no_other() {
    let mut place = Place::new().await;
    let second = place.connect("Second").await;
    let laptop = Laptop::new(&place, &place.home.riley, "Laptop").await;
    let session = place.start("shell: true\nsay: Undisturbed").await;
    let question = asks(&place, &session, 0).await;
    done(choose(&laptop, &session, &second, "other-model", 0).await).await;
    place.prompt(&session, "say: Only for the second").await;
    assert_eq!(place.disconnect(&second).await, json!([]));
    allow(&place, &session, &question).await;
    let all = turn(&place, &session, 0).await;
    let dropped = of(&all, "dropped")[0]["problem"].as_str().unwrap();
    assert!(dropped.contains("disconnected"), "{dropped}");
    assert_eq!(of(&all, "text")[0]["text"], "Undisturbed");
    let shown = place.wait_for_state(&session, "idle").await;
    assert_eq!(
        [&shown["next"], &shown["waiting"]],
        [&json!(null), &json!([])]
    );
    assert_eq!(shown["needsConnection"], false);

    // The other way round, the session has what was chosen for it. Its host may be away.
    let third = place.connect("Third").await;
    place.home.kill_worker().await;
    done(choose(&laptop, &session, &third, "third-model", 1).await).await;
    place.disconnect(&place.connection).await;
    let shown = place.home.riley.json(&session).await;
    assert_eq!(shown["aiConnectionId"], third.as_str());
    assert_eq!(shown["model"], "third-model");
    assert_eq!(shown["needsConnection"], false);
    place.home.start_worker_again().await;
    let is_idle = |session: &Value| session["state"] == "idle" && session["stopping"] == false;
    place
        .home
        .riley
        .wait_within(RESTART, &session, is_idle)
        .await;
    let (before, asked) = (latest_in(&place, &session).await, place.asked.all().len());
    place.prompt(&session, "say: I do").await;
    let next = turn(&place, &session, before).await;
    assert_eq!(of(&next, "text")[0]["text"], "I do");
    assert_eq!(of(&next, "model")[0]["connection"], "Third");
    assert_eq!(place.keys_since(asked), [format!("Bearer {NEW_KEY}")]);
    let everything = format!("{:?}", place.asked.all());
    assert!(!everything.contains("Only for the second"));
}

#[tokio::test]
async fn a_conversation_that_is_too_long_can_go_on_with_another_model() {
    let place = Place::new().await;
    let laptop = Laptop::new(&place, &place.home.riley, "Laptop").await;
    let session = place.start("say: Remember the penguins").await;
    turn(&place, &session, 0).await;
    done(choose(&laptop, &session, &place.connection, "tiny-model", 0).await).await;
    let before = latest_in(&place, &session).await;
    place.prompt(&session, "say: Too much").await;
    let failed = turn(&place, &session, before).await;
    let problem = of(&failed, "ended")[0]["problem"].as_str().unwrap();
    assert!(
        problem.contains("too long for this model") && problem.contains("Choose another model"),
        "{problem}"
    );
    // It isn't stuck, and nothing is missing.
    done(choose(&laptop, &session, &place.connection, "other-model", 1).await).await;
    let before = latest_in(&place, &session).await;
    place.prompt(&session, "say: That fits").await;
    let next = turn(&place, &session, before).await;
    assert_eq!(of(&next, "text")[0]["text"], "That fits");
    assert!(place.last_question().contains("Remember the penguins"));
}

#[tokio::test]
async fn a_prompt_waits_for_the_end_of_a_disconnect() {
    let place = Place::new().await;
    let second = place.connect("Second").await;
    let laptop = Laptop::new(&place, &place.home.riley, "Laptop").await;
    let session = place.start("say: Hello").await;
    turn(&place, &session, 0).await;
    done(choose(&laptop, &session, &second, "other-model", 0).await).await;
    // Like the server does it, but slowly.
    let which = id(&session);
    let remove = format!(
        "BEGIN; SELECT 1 FROM sessions WHERE id = '{which}' FOR UPDATE; SELECT pg_sleep(3);
         DELETE FROM next_models WHERE session_id = '{which}';
         UPDATE sessions SET ai_connection_id = NULL WHERE id = '{which}'; COMMIT"
    );
    let prompt = async {
        sleep(Duration::from_secs(1)).await;
        let prompt = json!({ "text": "say: Only for the second" });
        let path = format!("{session}/prompts");
        place.home.riley.post(&path, prompt).await
    };
    let ((), answer) = tokio::join!(place.home.database.run(&remove), prompt);
    refused(answer, StatusCode::CONFLICT).await;
}

/// Other limits, and other reasons why OpenCode can't sum up a conversation, need other advice.
#[tokio::test]
async fn only_a_conversation_that_is_too_long_is_called_that() {
    let place = Place::new().await;
    let laptop = Laptop::new(&place, &place.home.riley, "Laptop").await;
    let session = place.start("say: Hello").await;
    let mut before = last_number(&turn(&place, &session, 0).await);
    for reason in [
        "Too many tokens, please wait before trying again.",
        "You reached the token limit per minute of this model.",
    ] {
        place.prompt(&session, &format!("reject: {reason}")).await;
        let failed = turn(&place, &session, before).await;
        let problem = of(&failed, "ended")[0]["problem"].as_str().unwrap();
        assert!(problem.contains(reason), "{problem}");
        assert!(!problem.contains("too long"), "{problem}");
        before = last_number(&failed);
    }
    done(choose(&laptop, &session, &place.connection, "refusing-model", 0).await).await;
    place.prompt(&session, "say: Too much").await;
    let failed = turn(&place, &session, before).await;
    let problem = of(&failed, "ended")[0]["problem"].as_str().unwrap();
    assert!(problem.contains("Incorrect API key"), "{problem}");
    assert!(!problem.contains("couldn't shorten"), "{problem}");
}

/// "Read" and "started" are two entries, and other sessions get their prompts in between.
#[tokio::test]
async fn an_agent_that_read_a_prompt_counts_as_working_before_it_starts() {
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    let stand_in = format!("../protocol/oldest/{OLDEST_WORKER}/agent-daemon.mjs");
    let stand_in = fs::read_to_string(here.join(stand_in)).unwrap();
    let starts = r#"    this.add({ type: "started" })
"#;
    assert_eq!(stand_in.matches(starts).count(), 1);
    let late = format!(
        r#"    if (text !== "start late") return this.start(id, text, connection, model)
    setTimeout(() => this.start(id, text, connection, model), 6000)
  }}

  start(id, text, connection, model) {{
{starts}"#
    );
    let daemon = usage::daemon(|_| stand_in.replace(starts, &late));
    let folder = daemon.path().to_str().unwrap();
    let place = Place::with("", &[("SWARM_HELPER_DIR", folder)]).await;
    let laptop = Laptop::new(&place, &place.home.riley, "Laptop").await;
    let session = place.start("ls").await;
    let question = asks(&place, &session, 0).await;
    allow(&place, &session, &question).await;
    let before = last_number(&turn(&place, &session, 0).await);

    place.prompt(&session, "start late").await;
    let has_read = |entries: &[Value]| !of(entries, "prompt").is_empty();
    let read = until(&place, &session, before, has_read).await;
    assert!(of(&read, "started").is_empty());
    // It has its place among those at work, so nobody else gets that.
    assert_eq!(place.home.database.count("busy_sessions").await, "1");
    assert_eq!(place.home.riley.json(&session).await["state"], "working");
    done(choose(&laptop, &session, &place.connection, "other-model", 0).await).await;
    place.prompt(&session, "ls after that").await;
    let question = asks(&place, &session, before).await;
    let shown = place.home.riley.json(&session).await;
    assert_eq!(shown["model"], "test-model");
    assert_eq!(shown["next"]["model"], "other-model");
    allow(&place, &session, &question).await;
    let prompted = |entries: &[Value]| of(entries, "prompt").len() == 2;
    let all = until(&place, &session, before, prompted).await;
    let place_of = |kind: &str| all.iter().position(|entry| entry["type"] == kind).unwrap();
    assert!(place_of("started") < place_of("ended") && place_of("ended") < place_of("model"));
    let last = all
        .iter()
        .rposition(|entry| entry["type"] == "prompt")
        .unwrap();
    assert!(place_of("model") < last);

    // Someone who stops an agent before it starts never hears that a turn ended.
    let question = asks(&place, &session, last_number(&all)).await;
    allow(&place, &session, &question).await;
    let before = last_number(&turn(&place, &session, last_number(&all)).await);
    place.prompt(&session, "start late").await;
    until(&place, &session, before, has_read).await;
    done(
        place
            .home
            .riley
            .post(&format!("{session}/stop"), json!({}))
            .await,
    )
    .await;
    let is_idle = |session: &Value| session["state"] == "idle" && session["stopping"] == false;
    place.home.riley.wait_within(5, &session, is_idle).await;
}

/// Everyone locks an AI connection before its sessions. In another order, a disconnect and a new
/// model can wait for each other, and PostgreSQL ends one of them.
#[tokio::test]
async fn a_new_model_and_a_disconnect_wait_for_each_other_in_order() {
    let place = Place::new().await;
    let second = place.connect("Second").await;
    let laptop = Laptop::new(&place, &place.home.riley, "Laptop").await;
    let session = place.start("say: Hello").await;
    let before = last_number(&turn(&place, &session, 0).await);
    // The change of the model takes its time, once it has the session.
    let slowly = "
        CREATE FUNCTION slowly() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN
            PERFORM pg_sleep(2);
            RETURN NEW;
        END $$;
        CREATE TRIGGER slowly BEFORE UPDATE OF ai_connection_id ON sessions
            FOR EACH ROW WHEN (NEW.ai_connection_id IS NOT NULL) EXECUTE FUNCTION slowly()";
    place.home.database.run(slowly).await;
    done(choose(&laptop, &session, &second, "other-model", 0).await).await;
    place.prompt(&session, "say: In between").await;
    let changes = "SELECT count(*)::text FROM pg_stat_activity
         WHERE datname = current_database() AND wait_event = 'PgSleep'";
    let has_begun = async {
        while place.home.database.text(changes).await == "0" {
            sleep(Duration::from_millis(50)).await;
        }
    };
    timeout(Duration::from_secs(30), has_begun).await.unwrap();
    let answer = place
        .home
        .riley
        .delete(&format!("/ai-connections/{second}"))
        .await;
    // Whichever of the two PostgreSQL would have ended.
    sleep(Duration::from_secs(2)).await;
    let deadlocks = "SELECT deadlocks::text FROM pg_stat_database
         WHERE datname = current_database()";
    assert_eq!(place.home.database.text(deadlocks).await, "0");
    done(answer).await;
    stopped_because(&place, &session).await;
    let changed = until(&place, &session, before, |all| !of(all, "ready").is_empty()).await;
    assert_eq!(of(&changed, "model").len(), 1);
}

/// Its result has the agent start again. That turn still belongs to the model from before.
#[tokio::test]
async fn a_new_model_waits_for_what_a_subagent_starts() {
    let place = Place::new().await;
    let second = place.connect("Second").await;
    let laptop = Laptop::new(&place, &place.home.riley, "Laptop").await;
    let work = "subagent: shell: true; say: Helped\nsay: Went on";
    let session = place.start(work).await;
    let first = turn(&place, &session, 0).await;
    let question = asks(&place, &session, 0).await;
    done(choose(&laptop, &session, &second, "other-model", 0).await).await;
    place.prompt(&session, "say: With the new one").await;
    allow(&place, &session, &question).await;
    let all = turns(&place, &session, last_number(&first), 2).await;
    let kinds: Vec<_> = all
        .iter()
        .map(|entry| entry["type"].as_str().unwrap())
        .collect();
    let at = |kind: &str| kinds.iter().position(|one| *one == kind).unwrap();
    assert!(
        at("ended") < at("model") && at("model") < at("prompt"),
        "{kinds:?}"
    );
    assert_eq!(of(&all, "text").last().unwrap()["text"], "With the new one");
    // Only the last question went to the second one: not the subagent's, nor its result.
    let asked = place.asked.by_agents();
    let (last, others) = asked.split_last().unwrap();
    assert_eq!(*last, pair(NEW_KEY, "other-model"));
    assert!(
        others.iter().all(|one| *one == pair(KEY, "test-model")),
        "{asked:?}"
    );
    assert!(others.len() >= 5, "{asked:?}");
}

async fn note_times(place: &Place) {
    let note = "
        CREATE TABLE times (type text, at timestamptz);
        CREATE FUNCTION note_time() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN
            INSERT INTO times VALUES (NEW.entry->>'type', clock_timestamp());
            RETURN NEW;
        END $$;
        CREATE TRIGGER note_time AFTER INSERT ON session_entries
            FOR EACH ROW EXECUTE FUNCTION note_time()";
    place.home.database.run(note).await;
}

/// How long after the end of the turn before it the last new model came, in milliseconds.
async fn waited_for_model(place: &Place) -> i64 {
    let time = "SELECT (extract(epoch FROM max(at) FILTER (WHERE type = 'model')
                 - max(at) FILTER (WHERE type = 'ended' AND at < (
                     SELECT max(at) FROM times WHERE type = 'model'))) * 1000)::int::text
             FROM times";
    place.home.database.text(time).await.parse().unwrap()
}

/// Whatever keeps a prompt for another model waiting also says when that is over. Without that, it
/// would wait up to two seconds more each time.
#[tokio::test]
async fn a_prompt_for_a_new_model_goes_on_at_once() {
    let place = Place::new().await;
    let laptop = Laptop::new(&place, &place.home.riley, "Laptop").await;
    let session = place.start("say: Hello").await;
    let mut before = last_number(&turn(&place, &session, 0).await);
    note_times(&place).await;
    let mut waited = Vec::new();
    for round in 0..5 {
        place.prompt(&session, "shell: true\nsay: Done").await;
        let question = asks(&place, &session, before).await;
        let model = format!("model-{round}");
        done(choose(&laptop, &session, &place.connection, &model, round).await).await;
        place.prompt(&session, "say: Next").await;
        allow(&place, &session, &question).await;
        before = last_number(&turns(&place, &session, before, 2).await);
        waited.push(waited_for_model(&place).await);
    }
    waited.sort();
    assert!(waited[2] < 1000, "{waited:?}");
}

/// While the server is away, the agent finishes. The server has to hear that first.
#[tokio::test]
async fn a_new_model_comes_after_what_the_server_missed() {
    let mut place = Place::new().await;
    let laptop = Laptop::new(&place, &place.home.riley, "Laptop").await;
    place.asked.hold(true);
    let session = place.start("say: Half |way").await;
    being_written(&place, &session, "Half ").await;
    done(choose(&laptop, &session, &place.connection, "other-model", 0).await).await;
    place.prompt(&session, "say: Next").await;
    place.home.server.process.kill().await.unwrap();
    place.asked.hold(false);
    sleep(Duration::from_secs(3)).await;
    place.home.start_server_again().await;
    let all = turns(&place, &session, 0, 2).await;
    assert_eq!(of(&all, "model").len(), 1);
    assert_eq!(of(&all, "text")[1]["text"], "Next");
    let place_of = |kind: &str| all.iter().position(|entry| entry["type"] == kind).unwrap();
    assert!(place_of("ended") < place_of("model"));
}

/// Someone can do something about a missing place, so the session says that first. What comes next
/// shows beside it.
#[tokio::test]
async fn a_prompt_waits_for_a_place_and_for_a_new_model() {
    let place = Place::new().await;
    let riley = &place.home.riley;
    let second = place.connect("Second").await;
    let laptop = Laptop::new(&place, riley, "Laptop").await;
    let personal = place.home.set_up_machine().await;
    let first = place.start_in(&personal, "say: One", json!({})).await;
    let before_first = last_number(&turn(&place, &first, 0).await);
    let other = place.start_in(&personal, "say: Two", json!({})).await;
    let before_other = last_number(&turn(&place, &other, 0).await);
    let mut one = crate::support::home::shares(9, 9);
    one["sandboxAgents"] = 1.into();
    let change = json!({ "shares": one });
    done(place.home.alex.patch(&place.home.settings, change).await).await;
    note_times(&place).await;
    let asked = place.asked.by_agents().len();

    // One waits for its own turn to end, and the other one for a place.
    place.asked.hold(true);
    place.prompt(&first, "say: Busy|!").await;
    being_written(&place, &first, "Busy").await;
    done(choose(&laptop, &first, &second, "first-model", 0).await).await;
    place.prompt(&first, "say: Goes on").await;
    done(choose(&laptop, &other, &second, "other-model", 0).await).await;
    place.prompt(&other, "say: At last").await;
    let why = place.has_to_wait(&other).await;
    assert!(why.starts_with("As many agents as possible"), "{why}");
    // Long enough for the server to look at both again.
    sleep(Duration::from_secs(4)).await;
    for (session, next, waits) in [
        (&first, "first-model", json!(null)),
        (&other, "other-model", json!("agents")),
    ] {
        let shown = riley.json(session).await;
        assert_eq!(shown["model"], "test-model");
        assert_eq!(shown["next"]["model"], next);
        assert_eq!(shown["waits"]["for"], waits, "{shown}");
    }

    // The first one keeps its place while its model changes.
    place.asked.hold(false);
    let all = turns(&place, &first, before_first, 2).await;
    assert_eq!(of(&all, "model").len(), 1);
    let all = turn(&place, &other, before_other).await;
    assert!(
        place_of(&all, "model") < place_of(&all, "prompt"),
        "{all:?}"
    );
    assert_eq!(of(&all, "text")[0]["text"], "At last");
    assert_eq!(
        place.asked.by_agents()[asked..],
        [
            pair(KEY, "test-model"),
            pair(NEW_KEY, "first-model"),
            pair(NEW_KEY, "other-model")
        ]
    );
    // The end of one had the other go on, and not the next regular look.
    let waited = waited_for_model(&place).await;
    assert!(waited < 5000, "{waited}");
}

#[tokio::test]
async fn a_sandbox_starts_for_a_prompt_with_a_new_model() {
    let place = Place::new().await;
    place.share(3, 1).await;
    let second = place.connect("Second").await;
    let laptop = Laptop::new(&place, &place.home.riley, "Laptop").await;
    let personal = place.home.set_up_machine().await;
    let session = place.start_in(&personal, "say: One", json!({})).await;
    let before = last_number(&turn(&place, &session, 0).await);
    place.run(&personal, false).await;
    place.home.wait_until(&personal, "stopped").await;
    let in_the_way = place.start("say: Two").await;
    turn(&place, &in_the_way, 0).await;
    let in_the_way = place.sandbox(&in_the_way).await;

    // Without its connection, the prompt goes, and so does its place in the line.
    done(choose(&laptop, &session, &second, "other-model", 0).await).await;
    place.prompt(&session, "say: Only for the second").await;
    place.has_to_wait(&session).await;
    place.disconnect(&second).await;
    let shown = place.home.riley.json(&session).await;
    for gone in ["waits", "next"] {
        assert_eq!(shown[gone], json!(null), "{shown}");
    }
    assert_eq!(shown["waiting"], json!([]));
    let entries = until(&place, &session, before, |all| {
        !of(all, "dropped").is_empty()
    })
    .await;
    let before = last_number(&entries);
    place.run(&in_the_way, false).await;
    place.stays_stopped(&personal).await;

    // With another one, the model changes once the sandbox runs, and before the prompt.
    place.run(&in_the_way, true).await;
    place.home.wait_until(&in_the_way, "running").await;
    let third = place.connect("Third").await;
    done(choose(&laptop, &session, &third, "third-model", 1).await).await;
    place.prompt(&session, "say: At last").await;
    place.has_to_wait(&session).await;
    let shown = place.home.riley.json(&session).await;
    assert_eq!(shown["waits"]["for"], "share");
    assert_eq!(shown["model"], "test-model");
    assert_eq!(shown["next"]["model"], "third-model");
    let asked = place.asked.by_agents().len();
    place.run(&in_the_way, false).await;
    let all = turn(&place, &session, before).await;
    assert!(
        place_of(&all, "model") < place_of(&all, "prompt"),
        "{all:?}"
    );
    assert_eq!(of(&all, "text")[0]["text"], "At last");
    assert_eq!(
        place.asked.by_agents()[asked..],
        [pair(NEW_KEY, "third-model")]
    );
    let everything = format!("{:?}", place.asked.all());
    assert!(!everything.contains("Only for the second"));
}

/// An agent asks for nothing while its sandbox is gone. That isn't the end of its turn.
#[tokio::test]
async fn a_new_model_waits_for_a_sandbox_that_is_gone() {
    let place = Place::new().await;
    let riley = &place.home.riley;
    let second = place.connect("Second").await;
    let laptop = Laptop::new(&place, riley, "Laptop").await;
    let session = place.start("shell: sleep 4247\nsay: Went on").await;
    let question = asks(&place, &session, 0).await;
    allow(&place, &session, &question).await;
    let sandbox = place.sandbox(&session).await;
    wait_for_sleeping(&place, &sandbox, "1").await;
    done(choose(&laptop, &session, &second, "other-model", 0).await).await;
    place
        .prompt(&session, "shell: sleep 4248\nsay: Never said")
        .await;

    // It crashes and starts again, and the turn ends with the model that it began with.
    place.home.kill_sandbox(&sandbox).await;
    let all = turn(&place, &session, 0).await;
    assert_eq!(of(&all, "text")[0]["text"], "Went on");
    let before = last_number(&all);
    let question = asks(&place, &session, before).await;
    let old = pair(KEY, "test-model");
    let new = pair(NEW_KEY, "other-model");
    assert_eq!(place.asked.by_agents(), [old.clone(), old, new]);

    // Riley stops it. The next prompt waits for it, and so does the next model.
    allow(&place, &session, &question).await;
    wait_for_sleeping(&place, &sandbox, "1").await;
    done(choose(&laptop, &session, &second, "third-model", 1).await).await;
    place.prompt(&session, "say: Back").await;
    let asked = place.asked.by_agents().len();
    place.run(&sandbox, false).await;
    place.home.wait_until(&sandbox, "stopped").await;
    let has_stopped = |session: &Value| session["stopping"] == false;
    riley.wait_within(RESTART, &session, has_stopped).await;
    sleep(Duration::from_secs(4)).await;
    let shown = riley.json(&session).await;
    assert_eq!(shown["model"], "other-model");
    assert_eq!(shown["next"]["model"], "third-model");
    assert_eq!(shown["waiting"][0]["text"], "say: Back");
    place.run(&sandbox, true).await;
    let all = turns(&place, &session, before, 2).await;
    assert_eq!(of(&all, "text").last().unwrap()["text"], "Back");
    assert_eq!(
        place.asked.by_agents()[asked..],
        [pair(NEW_KEY, "third-model")]
    );
}

/// The daemon lost the connection of a session that did nothing for a while, and never had the
/// new one. The prompt comes right after the server looked which ones it needs.
#[tokio::test]
async fn a_prompt_waits_until_its_agent_has_the_new_connection() {
    let place = Place::new().await;
    let laptop = Laptop::new(&place, &place.home.riley, "Laptop").await;
    let session = place.start("say: One").await;
    let first = until(&place, &session, 0, |all| {
        !of(all, "ended").is_empty() && !of(all, "title").is_empty()
    });
    let after = last_number(&first.await);
    let idle = "UPDATE sessions SET active_at = now() - interval '20 minutes'";
    place.home.database.run(idle).await;
    // This one keeps the daemon, with another connection.
    let mut other = place.new_session("say: Two");
    other["aiConnectionId"] = place.connect("Second").await.into();
    let other = done(place.home.riley.post("/sessions", other).await).await;
    let other = format!("/sessions/{}", other["id"].as_str().unwrap());
    turn(&place, &other, 0).await;
    let third = place.connect("Third").await;
    done(choose(&laptop, &session, &third, "other-model", 0).await).await;
    let asked = place.asked.by_agents().len();

    let hold = "DO $$ BEGIN
        LOCK TABLE prompt_files IN ACCESS EXCLUSIVE MODE;
        FOR i IN 1..300 LOOP
            EXIT WHEN EXISTS (SELECT 1 FROM session_prompts);
            PERFORM pg_sleep(0.1);
        END LOOP;
    END $$";
    let prompt = async {
        let looks = "SELECT count(*)::text FROM pg_locks WHERE relation = 'prompt_files'::regclass
            AND mode = 'AccessShareLock' AND NOT granted";
        let waits = async {
            while place.home.database.text(looks).await == "0" {
                sleep(Duration::from_millis(50)).await;
            }
        };
        timeout(Duration::from_secs(20), waits).await.unwrap();
        place.prompt(&session, "say: Three").await;
    };
    tokio::join!(place.home.database.run(hold), prompt);
    let all = turn(&place, &session, after).await;
    assert_eq!(of(&all, "model").len(), 1);
    assert!(
        place_of(&all, "model") < place_of(&all, "prompt"),
        "{all:?}"
    );
    assert_eq!(of(&all, "text")[0]["text"], "Three", "{all:?}");
    assert_eq!(
        place.asked.by_agents()[asked..],
        [pair(NEW_KEY, "other-model")]
    );
}

#[tokio::test]
async fn a_session_says_that_the_key_of_its_new_connection_cant_be_read() {
    let place = Place::new().await;
    let laptop = Laptop::new(&place, &place.home.riley, "Laptop").await;
    let session = place.start("say: One").await;
    let before = last_number(&turn(&place, &session, 0).await);
    let second = place.connect("Second").await;
    let damage = format!("UPDATE ai_connections SET api_key = '\\x00' WHERE id = '{second}'");
    place.home.database.run(&damage).await;
    done(choose(&laptop, &session, &second, "other-model", 0).await).await;
    place.prompt(&session, "say: Only for the second").await;
    let entries = until(&place, &session, before, |all| {
        !of(all, "dropped").is_empty()
    })
    .await;
    let problem = of(&entries, "dropped")[0]["problem"].as_str().unwrap();
    assert!(problem.contains("can't read the key"), "{problem}");

    // The one from before still works, but only once Riley chooses it again.
    done(choose(&laptop, &session, &place.connection, "test-model", 1).await).await;
    place.prompt(&session, "say: Back").await;
    let all = turn(&place, &session, last_number(&entries)).await;
    assert_eq!(of(&all, "text")[0]["text"], "Back", "{all:?}");
    let everything = format!("{:?}", place.asked.all());
    assert!(!everything.contains("Only for the second"));
}
