//! What counts as use of a sandbox, and how one that nobody uses sleeps and wakes up.

use axum::body::Bytes;
use futures_util::stream::pending;
use http_body_util::StreamBody;
use hyper::body::Frame;

use reqwest::Response;
use tokio::time::Instant;

use super::{programs::Program, *};
use crate::support::{
    backend::sandboxes,
    commands::Running,
    terminals::{Page, start},
};

/// How often the server looks for sandboxes that nobody uses, in seconds.
const LOOKS: &str = "1";

impl Place {
    /// Where sandboxes go to sleep soon after an hour without use.
    pub(super) async fn sleepy() -> Self {
        Self::with_both("", &[], &[("SWARM_TEST_SLEEP_LOOKS", LOOKS)]).await
    }

    /// Waits until a sandbox that nobody uses sleeps.
    pub(super) async fn falls_asleep(&self, sandbox: &str) -> Value {
        self.an_hour_passes().await;
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let shown = self.home.riley.json(sandbox).await;
            if shown["state"] == "asleep" {
                return shown;
            }
            if Instant::now() > deadline {
                let look = "SELECT concat_ws(E'\\n', now(),
                    (SELECT string_agg(row_to_json(u)::text, E'\\n') FROM sandbox_uses u),
                    (SELECT string_agg(row_to_json(s)::text, E'\\n') FROM sessions s),
                    (SELECT string_agg(row_to_json(e)::text, E'\\n') FROM session_entries e))";
                let uses = self.home.database.text(look).await;
                let log = self.home.server.log();
                panic!("it stayed awake: {shown}\n{uses}\nThe server's log:\n{log}");
            }
            sleep(Duration::from_millis(100)).await;
        }
    }

    /// Long enough for the server to look a few times.
    pub(super) async fn stays(&self, sandbox: &str, state: &str) {
        for _ in 0..20 {
            let shown = self.home.riley.json(sandbox).await;
            assert_eq!(shown["state"], state, "{shown}");
            sleep(Duration::from_millis(250)).await;
        }
    }

    /// Like the server does it when it gets a new encryption key, just before the agent gets this
    /// prompt.
    async fn lose_connection(&self, session: &str, prompt: &str, text: &str) {
        let lose = format!(
            "WITH lost AS (DELETE FROM ai_connections)
             INSERT INTO session_prompts (id, session_id, text)
             VALUES ('{prompt}', '{}', '{text}')",
            id(session)
        );
        self.home.database.run(&lose).await;
    }

    async fn choose(&self, session: &str, name: &str) {
        let chosen = json!({ "aiConnectionId": self.connect(name).await, "model": "test-model" });
        let path = format!("{session}/ai-connection");
        done(self.home.riley.post(&path, chosen).await).await;
    }

    /// Everything that waits for the host's row now does so for a while, in the order in which it
    /// came.
    pub(super) async fn hold_host(&self) {
        let hold = "DO $$ BEGIN PERFORM 1 FROM hosts FOR UPDATE; PERFORM pg_sleep(6); END $$";
        self.home.database.run(hold).await;
    }

    /// Writes down each change of what sandboxes should do and what their hosts say, because some
    /// pass too quickly to see.
    pub(super) async fn write_down_states(&self) {
        for step in [
            "CREATE TABLE seen (number serial, state text)",
            "CREATE FUNCTION see() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN
                 INSERT INTO seen (state) VALUES (concat_ws(' ', NEW.wanted,
                     coalesce(NEW.reported, 'unknown'),
                     CASE WHEN NEW.asleep_since IS NOT NULL THEN 'asleep' END));
                 RETURN NULL;
             END $$",
            "CREATE TRIGGER see AFTER UPDATE ON sandboxes FOR EACH ROW
                 WHEN ((OLD.wanted, OLD.reported, OLD.asleep_since)
                     IS DISTINCT FROM (NEW.wanted, NEW.reported, NEW.asleep_since))
                 EXECUTE FUNCTION see()",
        ] {
            self.home.database.run(step).await;
        }
    }

    /// What was written down, in order.
    pub(super) async fn states(&self) -> String {
        let all = "SELECT coalesce(string_agg(state, ', ' ORDER BY number), '') FROM seen";
        self.home.database.text(all).await
    }

    /// Whether Riley's sandbox runs.
    async fn run_it(&self, sandbox: &str, running: bool) {
        let change = json!({ "running": running });
        done(self.home.riley.patch(sandbox, change).await).await;
    }

    /// Changes how long someone keeps a sandbox running.
    pub(super) async fn keep(&self, sandbox: &str, hours: i32) -> Response {
        let change = json!({ "keepRunningHours": hours });
        self.home.riley.patch(sandbox, change).await
    }

    /// Whether Riley may use the machine.
    async fn give(&self, access: bool) {
        let (alex, settings) = (&self.home.alex, &self.home.settings);
        set_access(alex, settings, &person(alex, "riley").await, access).await;
    }

    /// Whether anything goes on in a sandbox, and whether something did a moment ago.
    pub(super) async fn uses(&self, sandbox: &str) -> (bool, bool) {
        let uses = format!(
            "SELECT in_use || ' ' || (last_used_at > now() - interval '50 minutes')
             FROM sandbox_uses WHERE id = '{}'",
            id(sandbox)
        );
        let uses = self.home.database.text(&uses).await;
        let (now, lately) = uses.split_once(' ').unwrap();
        (now == "true", lately == "true")
    }

    /// As if the last hour had passed without anything.
    pub(super) async fn an_hour_passes(&self) {
        self.minutes_pass(60).await;
    }

    pub(super) async fn minutes_pass(&self, minutes: u32) {
        for (table, at) in [
            ("sandboxes", "used_at"),
            ("sessions", "active_at"),
            ("session_questions", "asked_at"),
        ] {
            let change = format!("UPDATE {table} SET {at} = {at} - interval '{minutes} minutes'");
            self.home.database.run(&change).await;
        }
    }

    /// Waits until a sandbox was used again after an hour without use.
    async fn is_used_again(&self, sandbox: &str) {
        self.an_hour_passes().await;
        let used = async {
            while !self.uses(sandbox).await.1 {
                sleep(Duration::from_millis(200)).await;
            }
        };
        timeout(Duration::from_secs(30), used).await.unwrap();
    }
}

#[tokio::test]
async fn what_people_do_in_a_sandbox_counts_as_use() {
    let place = Place::new().await;
    let riley = &place.home.riley;
    let sandbox = place.home.set_up_machine().await;
    place.home.wait_until(&sandbox, "running").await;
    assert_eq!(place.uses(&sandbox).await, (false, true));

    // What an open page asks for by itself doesn't.
    let (terminal, page) = Page::new(riley, &sandbox).await;
    place.an_hour_passes().await;
    for path in ["/sessions", &*place.home.machine, &*sandbox] {
        riley.json(path).await;
    }
    riley.json(&format!("{sandbox}/terminals")).await;
    // Longer than it takes to check again whether Riley may still see the terminal.
    sleep(Duration::from_secs(12)).await;
    assert_eq!(place.uses(&sandbox).await, (false, false));
    drop(page);
    drop(Page::open(riley, &terminal, support::terminals::show("page")).await);
    assert_eq!(place.uses(&sandbox).await, (false, false));

    let list = format!("{sandbox}/files?path=");
    riley.json(&list).await;
    assert_eq!(place.uses(&sandbox).await, (false, true));
    place.an_hour_passes().await;
    // Only its owner can use it.
    let others = place.home.alex.get(&list).await;
    assert_eq!(others.status(), StatusCode::NOT_FOUND);
    assert_eq!(place.uses(&sandbox).await, (false, false));
    start(riley, &sandbox, "").await;
    assert_eq!(place.uses(&sandbox).await, (false, true));

    // These count for as long as they go on.
    let command = Running::start(riley, &sandbox, "sleep 300").await;
    place.is_used_again(&sandbox).await;
    drop(command);
    let half = async {
        let start = iter([Ok::<_, Infallible>(Frame::data(Bytes::from("half")))]);
        let body = reqwest::Body::wrap(StreamBody::new(start.chain(pending())));
        let url = format!("{}/api{sandbox}/files?path=&name=half", riley.url);
        let request = riley
            .client
            .post(url)
            .header("sec-fetch-site", "same-origin");
        request.body(body).send().await
    };
    tokio::select! {
        _ = half => panic!("it can't end"),
        () = async {
            // The command's last check may still be on its way.
            sleep(Duration::from_secs(2)).await;
            place.is_used_again(&sandbox).await;
        } => {}
    }

    // One that starts again begins anew.
    let run = async |running: bool| {
        done(riley.patch(&sandbox, json!({ "running": running })).await).await;
    };
    run(false).await;
    place.home.wait_until(&sandbox, "stopped").await;
    place.an_hour_passes().await;
    assert_eq!(place.uses(&sandbox).await, (false, false));
    run(true).await;
    assert_eq!(place.uses(&sandbox).await, (false, true));
}

#[tokio::test]
async fn an_agent_uses_its_sandbox_until_it_has_nothing_to_do() {
    let place = Place::new().await;
    let riley = &place.home.riley;
    let sandbox = place.home.set_up_machine().await;
    let run = async |running: bool| {
        done(riley.patch(&sandbox, json!({ "running": running })).await).await;
    };

    // It works.
    place.asked.hold(true);
    let session = place.start_in(&sandbox, "say: One|two", json!({})).await;
    place.wait_for_state(&session, "working").await;
    place.an_hour_passes().await;
    assert!(place.uses(&sandbox).await.0);
    // The end of its turn counts, and nothing after that.
    place.asked.hold(false);
    let after = last_number(&turn(&place, &session, 0).await);
    assert_eq!(place.uses(&sandbox).await, (false, true));
    place.an_hour_passes().await;
    assert_eq!(place.uses(&sandbox).await, (false, false));

    // It waits for an answer, but not for ever.
    place.prompt(&session, "shell: echo Hello").await;
    until(&place, &session, after, |all| !of(all, "asks").is_empty()).await;
    place.an_hour_passes().await;
    assert!(place.uses(&sandbox).await.0);
    let old = "UPDATE session_questions SET asked_at = now() - interval '25 hours'";
    place.home.database.run(old).await;
    assert_eq!(place.uses(&sandbox).await, (false, false));
    done(riley.post(&format!("{session}/stop"), json!({})).await).await;
    // It shows as idle at once, but its question only ends with the agent.
    until(&place, &session, after, |all| {
        !of(all, "settled").is_empty()
    })
    .await;
    let is_idle = |session: &Value| session["state"] == "idle" && session["stopping"] == false;
    riley.wait_for(&session, is_idle).await;

    // Two states that pass too quickly to see. Neither is there for anyone else.
    for state in [
        "behind = true",
        "repository = 'https://git.test/one', clone = 'waiting'",
    ] {
        let look = format!(
            "DO $$ BEGIN
                 UPDATE sessions SET active_at = now() - interval '1 hour', {state};
                 ASSERT (SELECT in_use FROM sandbox_uses WHERE id = '{}');
                 RAISE EXCEPTION 'undo';
             EXCEPTION WHEN raise_exception THEN NULL;
             END $$",
            id(&sandbox)
        );
        place.home.database.run(&look).await;
    }

    // A prompt waits for a place.
    run(false).await;
    place.home.wait_until(&sandbox, "stopped").await;
    let limits = json!({ "limits": support::home::only(json!({ "maxRunning": 0 })) });
    done(place.home.alex.patch(&place.home.host, limits).await).await;
    place.prompt(&session, "say: Three").await;
    riley
        .wait_for(&session, |session| session["waits"].is_object())
        .await;
    place.an_hour_passes().await;
    assert!(place.uses(&sandbox).await.0);
}

pub(super) fn said(entries: &[Value]) -> Vec<&str> {
    let texts = of(entries, "text").into_iter();
    texts.map(|entry| entry["text"].as_str().unwrap()).collect()
}

#[tokio::test]
async fn an_unused_sandbox_sleeps_until_the_next_prompt() {
    let mut place = Place::sleepy().await;
    let sandbox = place.home.set_up_machine().await;
    let other = place.home.create("Own").await;
    let session = place.start_in(&sandbox, "say: One", json!({})).await;
    let after = last_number(&turn(&place, &session, 0).await);
    place
        .home
        .inside(&sandbox, "echo kept > /workspace/kept")
        .await;
    let shown = place.home.riley.json(&session).await;
    assert!(shown["sandboxState"].is_null(), "{shown}");

    // Riley typed in a terminal just now, which only the sandbox knows.
    let riley = &place.home.riley;
    let (terminal, mut page) = Page::new(riley, &sandbox).await;
    page.run(riley, "echo typed").await;
    place.an_hour_passes().await;
    place.stays(&sandbox, "running").await;
    drop(page);
    support::terminals::end(riley, &terminal, false).await;

    // Its arguments may be secret, so nobody keeps them.
    let start = "sleep 98765 >/dev/null 2>&1 &";
    done(
        riley
            .post(&format!("{sandbox}/commands"), json!({ "command": start }))
            .await,
    )
    .await;
    let shown = place.falls_asleep(&sandbox).await;
    assert!(shown["stoppedBecause"].is_null(), "{shown}");
    let ended = "These ended when it fell asleep: sleep.";
    assert_eq!(shown["endedPrograms"], ended);
    place.home.wait_until_ended(&sandbox).await;
    let asleep = |session: &Value| session["sandboxState"] == "asleep";
    let shown = riley.wait_for(&session, asleep).await;
    assert_eq!(shown["state"], "idle");
    assert!(shown["stoppedBecause"].is_null(), "{shown}");
    assert_eq!(
        shown["sandboxNote"],
        "Your sandbox is asleep. Its files are safe. Your next prompt wakes it up."
    );
    assert_eq!(shown["endedPrograms"], ended);
    // Workers from before that don't name any.
    let unknown = "UPDATE sandboxes SET ended_programs = NULL";
    place.home.database.run(unknown).await;
    let shown = riley.json(&session).await;
    assert_eq!(
        shown["endedPrograms"],
        "Programs that ran in it have ended."
    );
    // Others only sleep if their owner needs the place.
    let shown = riley.json(&other).await;
    assert_eq!(shown["state"], "running");
    let awake = json!({ "mostAwakeHours": 8, "awakeUntil": null });
    assert_eq!(shown["makesRoom"], awake);
    // A page from before an update, which is still open, would show this.
    assert!(shown["sleeps"].is_null(), "{shown}");

    // The server was updated meanwhile, and hosts only say where a workspace is while it runs.
    let guessed = "UPDATE sandboxes SET workspace = '/guessed'";
    place.home.database.run(guessed).await;

    // It still does after the server restarted.
    place.home.restart_server().await;
    place.stays(&sandbox, "asleep").await;
    let shown = place.home.riley.json(&sandbox).await;
    assert_eq!(shown["workspace"], "/guessed");
    place.prompt(&session, "say: Two").await;
    let entries = turn(&place, &session, after).await;
    assert_eq!(said(&entries), ["Two"]);
    let shown = place.home.riley.json(&session).await;
    assert!(shown["sandboxState"].is_null(), "{shown}");
    assert!(shown["sandboxNote"].is_null(), "{shown}");
    assert!(shown["endedPrograms"].is_null(), "{shown}");
    let shown = place.home.riley.json(&sandbox).await;
    assert_eq!(shown["workspace"], "/workspace");
    let kept = place.home.inside(&sandbox, "cat /workspace/kept").await;
    assert_eq!(kept, "kept");
    place.stays(&sandbox, "running").await;
}

/// Asking later may be too late, because the sandbox can run again before that.
#[tokio::test]
async fn a_conversation_says_once_that_a_prompt_wakes_the_sandbox_and_what_ended() {
    let place = Place::sleepy().await;
    let riley = &place.home.riley;
    let sandbox = place.home.set_up_machine().await;
    let one = place.start_in(&sandbox, "say: One", json!({})).await;
    let entries = turn(&place, &one, 0).await;
    assert!(of(&entries, "woke").is_empty(), "{entries:?}");
    let after = last_number(&entries);
    let start = json!({ "command": "sleep 98765 >/dev/null 2>&1 &" });
    done(riley.post(&format!("{sandbox}/commands"), start).await).await;
    place.falls_asleep(&sandbox).await;
    place.home.wait_until_ended(&sandbox).await;

    // While there is no room, it stays asleep. More prompts come meanwhile, also the same one again.
    let limit = async |limits: Value| {
        let limits = json!({ "limits": support::home::only(limits) });
        done(place.home.alex.patch(&place.home.host, limits).await).await;
    };
    limit(json!({ "maxRunning": 0 })).await;
    let prompts = format!("{one}/prompts");
    let first = json!({ "text": "say: Two", "id": Uuid::new_v4() });
    let second = json!({ "text": "say: Three", "id": Uuid::new_v4() });
    for prompt in [&first, &first, &second, &first] {
        done(riley.post(&prompts, prompt.clone()).await).await;
    }
    let new = json!({ "promptId": Uuid::new_v4() });
    let other = place.start_in(&sandbox, "say: Four", new.clone()).await;
    let again = place.start_in(&sandbox, "say: Four", new).await;
    assert_eq!(again, other);
    let is_ready = |all: &[Value]| !of(all, "ready").is_empty();
    for (session, after) in [(&one, after), (&other, 0)] {
        let entries = until(&place, session, after, is_ready).await;
        let woke = of(&entries, "woke");
        assert_eq!(woke.len(), 1, "{entries:?}");
        let ended = "These ended when it fell asleep: sleep.";
        assert_eq!(woke[0]["ended"], ended);
        // Not even an administrator learns what ran there.
        for path in [session.clone(), format!("{session}/entries")] {
            let refused = place.home.alex.get(&path).await;
            assert_eq!(refused.status(), StatusCode::NOT_FOUND);
        }
    }

    // It is still there once the sandbox runs, above the prompts.
    limit(json!({})).await;
    let entries = until(&place, &one, after, |all| {
        said(all).contains(&"Three") && of(all, "ended").len() == of(all, "started").len()
    })
    .await;
    let first_of = |kind: &str| of(&entries, kind)[0]["number"].as_i64().unwrap();
    assert_eq!(of(&entries, "woke").len(), 1, "{entries:?}");
    assert!(first_of("woke") < first_of("prompt"), "{entries:?}");
    let entries = turn(&place, &other, 0).await;
    assert_eq!(said(&entries), ["Four"]);
    assert!(riley.json(&one).await["endedPrograms"].is_null());
    let after = last_number(&until(&place, &one, 0, is_ready).await);
    done(riley.post(&prompts, first).await).await;
    place.prompt(&one, "say: Five").await;
    let entries = turn(&place, &one, after).await;
    assert!(of(&entries, "woke").is_empty(), "{entries:?}");
    let after = last_number(&entries);

    // The next sleep is another one. Nothing ran there this time.
    place.falls_asleep(&sandbox).await;
    place.prompt(&one, "say: Six").await;
    let entries = turn(&place, &one, after).await;
    let woke = of(&entries, "woke");
    assert_eq!(woke.len(), 1, "{entries:?}");
    assert!(woke[0]["ended"].is_null(), "{entries:?}");
}

#[tokio::test]
async fn a_prompt_with_a_shared_model_wakes_its_sandbox() {
    let place = Place::sleepy().await;
    let tower = place.model_server(&place.service).await;
    let coder = place.publish(&tower, "Coder", true).await;
    let sandbox = place.home.set_up_machine().await;
    let model = json!({ "aiConnectionId": place.shared().await, "model": coder.id() });
    let session = place.start_in(&sandbox, "say: One", model).await;
    let entries = turn(&place, &session, 0).await;
    assert_eq!(said(&entries), ["One"]);
    place.falls_asleep(&sandbox).await;
    place.home.wait_until_ended(&sandbox).await;
    // Its daemon stopped long before that, as nobody had anything to do.
    place.puts_daemon_to_sleep().await;
    place.prompt(&session, "say: Two").await;
    let entries = turn(&place, &session, last_number(&entries)).await;
    assert_eq!(said(&entries), ["Two"]);
    assert_eq!(place.home.riley.json(&sandbox).await["state"], "running");
}

/// Whichever is first, the prompt is answered exactly once.
#[tokio::test]
async fn a_prompt_can_come_just_when_a_sandbox_falls_asleep() {
    let place = Place::sleepy().await;
    let sandbox = place.home.set_up_machine().await;
    let session = place.start_in(&sandbox, "say: One", json!({})).await;
    let after = last_number(&turn(&place, &session, 0).await);
    let soon = || sleep(Duration::from_secs(2));

    // The prompt is first, and the server has seen before that nobody uses the sandbox.
    let prompt = async {
        sleep(Duration::from_secs(1)).await;
        place.prompt(&session, "say: Two").await;
    };
    let sleeps = async {
        soon().await;
        place.an_hour_passes().await;
    };
    let runs = async {
        for _ in 0..40 {
            let shown = place.home.riley.json(&sandbox).await;
            assert_eq!(shown["state"], "running", "{shown}");
            sleep(Duration::from_millis(250)).await;
        }
    };
    tokio::join!(place.hold_host(), prompt, sleeps, runs);
    let entries = turn(&place, &session, after).await;
    assert_eq!(said(&entries), ["Two"]);
    let after = last_number(&entries);

    // It falls asleep first, and the prompt wakes it up before it has even stopped.
    let sleeps = async {
        sleep(Duration::from_secs(1)).await;
        place.an_hour_passes().await;
        soon().await;
        place.prompt(&session, "say: Three").await;
    };
    place.write_down_states().await;
    tokio::join!(place.hold_host(), sleeps);
    let entries = turn(&place, &session, after).await;
    assert_eq!(said(&entries), ["Three"]);
    // Whatever its host said before it heard of that doesn't count.
    let states = place.states().await;
    let woke = "stopped unknown asleep, running unknown asleep";
    let rest = states.strip_prefix(woke).expect(&states);
    assert_eq!(rest.matches("running running").count(), 1, "{states}");
    assert!(rest.ends_with(", running running"), "{states}");
    let shown = place.home.riley.json(&session).await;
    assert!(shown["stoppedBecause"].is_null(), "{shown}");
}

/// Its agent can't begin with it, so it would only hold the place.
#[tokio::test]
async fn a_prompt_without_an_ai_connection_keeps_no_sandbox_awake() {
    let place = Place::sleepy().await;
    let riley = &place.home.riley;
    let sandbox = place.home.set_up_machine().await;
    let session = place.start_in(&sandbox, "say: One", json!({})).await;
    let after = last_number(&turn(&place, &session, 0).await);
    place
        .lose_connection(&session, "msg_2bb68f8e80003dd08a547e4046", "say: Two")
        .await;
    // As after an outage. The prompt is new anyway.
    let outage = "UPDATE sessions SET active_at = now() - interval '1 day'";
    place.home.database.run(outage).await;
    place.falls_asleep(&sandbox).await;
    // Longer than it takes until the server looks for prompts that are too old.
    for _ in 0..3 {
        place.stays(&sandbox, "asleep").await;
    }
    let shown = riley.json(&session).await;
    assert_eq!(shown["waiting"][0]["text"], "say: Two", "{shown}");
    for nothing in ["waits", "problem"] {
        assert!(shown[nothing].is_null(), "{shown}");
    }
    let why = shown["stoppedBecause"].as_str().unwrap();
    assert!(why.contains("Choose another one"), "{why}");

    place.choose(&session, "Second").await;
    let entries = turn(&place, &session, after).await;
    assert_eq!(said(&entries), ["Two"]);
    let after = last_number(&entries);

    // After a day, it is taken back, and its owner can still read it.
    place
        .lose_connection(&session, "msg_2bb68f8e90003dd08a547e4046", "say: Three")
        .await;
    place.falls_asleep(&sandbox).await;
    let late = "UPDATE sessions SET waits_since = waits_since - interval '1 day'";
    place.home.database.run(late).await;
    let entries = until(&place, &session, after, |all| {
        !of(all, "dropped").is_empty()
    })
    .await;
    assert_eq!(of(&entries, "prompt")[0]["text"], "say: Three");
    let why = of(&entries, "dropped")[0]["problem"].as_str().unwrap();
    assert!(
        why.contains("waited a day") && why.contains("Send it again"),
        "{why}"
    );
    let shown = riley.json(&session).await;
    assert_eq!(shown["waiting"], json!([]));
    assert_eq!(shown["needsConnection"], true);
    place.choose(&session, "Third").await;
    place.stays(&sandbox, "asleep").await;
    let shown = riley.json(&session).await;
    let why = shown["stoppedBecause"].as_str().unwrap();
    assert!(why.contains("waited a day"), "{why}");
}

/// The host stopped everything, which says nothing about how long the prompt has waited.
#[tokio::test]
async fn an_outage_doesnt_use_up_the_day_of_a_prompt() {
    let mut place = Place::new().await;
    let sandbox = place.home.set_up_machine().await;
    let session = place.start_in(&sandbox, "say: One", json!({})).await;
    let after = last_number(&turn(&place, &session, 0).await);
    let short = json!({ "outageLimitSeconds": 10 });
    done(place.home.alex.patch(&place.home.host, short).await).await;
    // The worker hears of that.
    sleep(Duration::from_secs(6)).await;
    place
        .lose_connection(&session, "msg_2bb68f8e80003dd08a547e4046", "say: Two")
        .await;
    place.home.server.process.kill().await.unwrap();
    place.home.worker_files.log.wait_for_line(" locked").await;
    place.home.start_server_again().await;
    place
        .home
        .alex
        .wait_until_online(&place.home.host, true)
        .await;
    place.stays_stopped(&sandbox).await;
    let shown = place.home.riley.json(&session).await;
    assert_eq!(shown["waiting"][0]["text"], "say: Two", "{shown}");

    place.choose(&session, "Second").await;
    place.run_it(&sandbox, true).await;
    let entries = turn(&place, &session, after).await;
    assert_eq!(said(&entries), ["Two"]);
}

#[tokio::test]
async fn an_old_question_is_taken_back() {
    let place = Place::sleepy().await;
    let riley = &place.home.riley;
    let sandbox = place.home.set_up_machine().await;
    let session = place
        .start_in(&sandbox, "shell: echo Hello", json!({}))
        .await;
    let entries = until(&place, &session, 0, |all| !of(all, "asks").is_empty()).await;
    let after = last_number(&entries);
    place.an_hour_passes().await;
    place.stays(&sandbox, "running").await;

    let old = "UPDATE session_questions SET asked_at = now() - interval '25 hours'";
    place.home.database.run(old).await;
    place.home.wait_until(&sandbox, "asleep").await;
    let stopped = |session: &Value| session["state"] == "idle" && session["stopping"] == false;
    let shown = riley.wait_for(&session, stopped).await;
    assert_eq!(
        shown["stoppedBecause"],
        "The agent asked you something and got no answer for a day. The question was taken back, \
         and the sandbox went to sleep. Your next prompt wakes it up, and the agent goes on."
    );
    assert_eq!(place.home.database.count("session_questions").await, "0");
    place.prompt(&session, "say: Two").await;
    let entries = until(&place, &session, after, |all| said(all).contains(&"Two")).await;
    assert!(!entries.is_empty());
    let shown = place.wait_for_state(&session, "idle").await;
    assert!(shown["stoppedBecause"].is_null(), "{shown}");
}

#[tokio::test]
async fn nothing_wakes_a_sandbox_that_was_lost_or_stopped() {
    let place = Place::sleepy().await;
    let (alex, riley) = (&place.home.alex, &place.home.riley);
    let sandbox = place.home.set_up_machine().await;
    let session = place.start_in(&sandbox, "say: One", json!({})).await;
    let after = last_number(&turn(&place, &session, 0).await);

    place.falls_asleep(&sandbox).await;
    place.give(false).await;
    let shown = place.home.wait_until(&sandbox, "stopped").await;
    let why = "It was stopped because you lost access to its machine.";
    assert_eq!(shown["stoppedBecause"], why);
    let prompt = json!({ "text": "say: Never" });
    let refusal = riley.post(&format!("{session}/prompts"), prompt).await;
    assert_eq!(refusal.status(), StatusCode::CONFLICT);
    // Riley's own prompt still starts it later, like any other that stopped.
    place.give(true).await;
    place.stays(&sandbox, "stopped").await;
    place.prompt(&session, "say: Two").await;
    assert_eq!(said(&turn(&place, &session, after).await), ["Two"]);

    // Stopping one that sleeps leaves nothing to wake.
    place.falls_asleep(&sandbox).await;
    place.run_it(&sandbox, false).await;
    let shown = place.home.wait_until(&sandbox, "stopped").await;
    assert!(shown["stoppedBecause"].is_null(), "{shown}");

    place.run_it(&sandbox, true).await;
    place.home.wait_until(&sandbox, "running").await;
    place.falls_asleep(&sandbox).await;
    let revoke = format!("{}/revoke", place.home.host);
    done(alex.post(&revoke, Value::Null).await).await;
    let shown = riley.json(&sandbox).await;
    let why = "It was stopped because an administrator disconnected its machine.";
    assert_eq!(shown["stoppedBecause"], why);
}

#[tokio::test]
async fn a_sleeping_sandbox_leaves_its_place_to_others() {
    let place = Place::sleepy().await;
    let (alex, riley) = (&place.home.alex, &place.home.riley);
    let shares = json!({ "shares": support::home::shares(3, 1) });
    done(alex.patch(&place.home.settings, shares).await).await;
    let sandbox = place.home.set_up_machine().await;
    let first = place.start_in(&sandbox, "say: One", json!({})).await;
    let after = last_number(&turn(&place, &first, 0).await);

    let second = place.start("say: Two").await;
    let waits = |session: &Value| session["waits"].is_object();
    riley.wait_for(&second, waits).await;
    place.falls_asleep(&sandbox).await;
    turn(&place, &second, 0).await;

    // Waking it up needs a place like anything else.
    place.prompt(&first, "say: Three").await;
    let shown = riley.wait_for(&first, waits).await;
    assert_eq!(shown["waits"]["for"], "share");
    assert_eq!(shown["sandboxState"], "asleep");
    assert!(shown["sandboxNote"].is_null(), "{shown}");
    let own = place.sandbox(&second).await;
    place.run_it(&own, false).await;
    assert_eq!(said(&turn(&place, &first, after).await), ["Three"]);
}

#[tokio::test]
async fn people_and_administrators_choose_when_sandboxes_sleep() {
    let place = Place::sleepy().await;
    let (alex, riley) = (&place.home.alex, &place.home.riley);
    let sandbox = place.home.set_up_machine().await;
    place.home.wait_until(&sandbox, "running").await;
    let shown = riley.json(&sandbox).await;
    let usual = json!({ "idleMinutes": 30, "mostAwakeHours": 8, "awakeUntil": null });
    assert_eq!(shown["sleeps"], usual);
    assert!(shown["makesRoom"].is_null(), "{shown}");

    let set = async |by: &Browser, idle: i32, most: i32| {
        let times = json!({ "idleMinutes": idle, "mostAwakeHours": most });
        by.patch(&place.home.host, json!({ "sleep": times })).await
    };
    assert_eq!(set(riley, 5, 0).await.status(), StatusCode::FORBIDDEN);
    for (idle, most) in [(4, 8), (10_081, 8), (30, -1), (30, 169)] {
        refused(
            set(alex, idle, most).await,
            StatusCode::UNPROCESSABLE_ENTITY,
        )
        .await;
    }

    done(place.keep(&sandbox, 8).await).await;
    place.an_hour_passes().await;
    place.stays(&sandbox, "running").await;
    refused(place.keep(&sandbox, 9).await, StatusCode::CONFLICT).await;
    // Less than what Riley chose already.
    done(set(alex, 60, 2).await).await;
    let hours = "SELECT round(extract(epoch FROM awake_until - now()) / 3600)::text FROM sandboxes";
    assert_eq!(place.home.database.text(hours).await, "2");
    let log = audit(alex).await;
    let entry = log.iter().flatten().find(|text| text.contains("after 60"));
    assert_eq!(
        entry.unwrap(),
        "Asleep after 60 minutes, kept running for up to 2 hours. Was 30 minutes and 8 hours"
    );

    // Ending it counts as use, so it doesn't sleep at once.
    done(set(alex, 30, 2).await).await;
    done(place.keep(&sandbox, 0).await).await;
    place.stays(&sandbox, "running").await;
    place.falls_asleep(&sandbox).await;
    refused(place.keep(&sandbox, 1).await, StatusCode::CONFLICT).await;

    place.run_it(&sandbox, true).await;
    place.home.wait_until(&sandbox, "running").await;
    done(place.keep(&sandbox, 1).await).await;
    place.run_it(&sandbox, false).await;
    let shown = place.home.wait_until(&sandbox, "stopped").await;
    assert!(shown["sleeps"]["awakeUntil"].is_null(), "{shown}");
}

/// The server first has to hear what happened there.
#[tokio::test]
async fn nothing_falls_asleep_right_after_an_outage() {
    // As in its image. Without a program, the server never says what daemons should run, and a worker that
    // just started waits a while for that.
    let program = Program::own();
    let settings = [
        ("SWARM_TEST_SLEEP_LOOKS", "12"),
        (programs::SETTING, program.file()),
    ];
    let mut place = Place::with_both("", &[], &settings).await;
    let sandbox = place.home.set_up_machine().await;
    let session = place.start_in(&sandbox, "say: One", json!({})).await;
    turn(&place, &session, 0).await;
    place.home.kill_worker().await;
    place.an_hour_passes().await;
    place.home.start_worker_again().await;
    // Its agent daemon is still open, so the server catches up with it before anything else. That takes as long
    // as the daemon needs to start.
    let behind = "SELECT count(*)::text FROM sessions WHERE behind";
    for looks in 1.. {
        let has_all = place.home.database.text(behind).await == "0";
        let shown = place.home.riley.json(&sandbox).await;
        let state = shown["state"].as_str().unwrap();
        assert!(!["falling-asleep", "asleep"].contains(&state), "{shown}");
        if has_all && looks >= 20 {
            break;
        }
        sleep(Duration::from_millis(250)).await;
    }
    place.home.wait_until(&sandbox, "asleep").await;
}

#[tokio::test]
async fn whatever_people_do_wakes_their_sandbox() {
    let place = Place::sleepy().await;
    let (alex, riley) = (&place.home.alex, &place.home.riley);
    let sandbox = place.home.set_up_machine().await;
    let session = place.start_in(&sandbox, "say: One", json!({})).await;
    turn(&place, &session, 0).await;
    let (terminal, page) = Page::new(riley, &sandbox).await;
    drop(page);
    support::terminals::end(riley, &terminal, false).await;
    let files = format!("{sandbox}/files?path=");
    let terminals = format!("{sandbox}/terminals");

    // What pages ask for by themselves doesn't, and neither does anyone else.
    place.falls_asleep(&sandbox).await;
    let refusal = refused(riley.get(&terminals).await, StatusCode::CONFLICT).await;
    assert!(refusal.contains("went to sleep"), "{refusal}");
    let show = support::terminals::show("page");
    let shown = riley.post(&format!("{terminal}/show"), show).await;
    let refusal = refused(shown, StatusCode::CONFLICT).await;
    assert!(refusal.contains("went to sleep"), "{refusal}");
    refused(alex.get(&files).await, StatusCode::NOT_FOUND).await;
    place.stays(&sandbox, "asleep").await;

    let command = Running::start(riley, &sandbox, "echo awake").await;
    let (output, _, code) = command.ended().await;
    assert_eq!((output.trim(), code), ("awake", json!(0)));
    assert_eq!(riley.json(&sandbox).await["state"], "running");

    place.falls_asleep(&sandbox).await;
    let (list, again, terminal) = tokio::join!(
        riley.get(&files),
        riley.get(&files),
        start(riley, &sandbox, "")
    );
    assert_eq!(
        (list.status(), again.status()),
        (StatusCode::OK, StatusCode::OK)
    );
    support::terminals::end(riley, &terminal, false).await;

    place.falls_asleep(&sandbox).await;
    let changes = riley.post(&format!("{session}/changes"), Value::Null).await;
    assert_eq!(changes.status(), StatusCode::OK);

    // Someone comes back just when it falls asleep.
    let comes_back = async {
        sleep(Duration::from_secs(1)).await;
        place.an_hour_passes().await;
        sleep(Duration::from_secs(2)).await;
        start(riley, &sandbox, "").await
    };
    let ((), terminal) = tokio::join!(place.hold_host(), comes_back);
    let listed = riley.json(&terminals).await;
    assert_eq!(listed.as_array().unwrap().len(), 1, "{listed}");
    support::terminals::end(riley, &terminal, false).await;

    // Whoever stopped it has to start it.
    place.run_it(&sandbox, false).await;
    place.home.wait_until(&sandbox, "stopped").await;
    let refusal = refused(riley.get(&files).await, StatusCode::CONFLICT).await;
    assert_eq!(refusal, "This sandbox isn't running.");
    place.stays(&sandbox, "stopped").await;

    // Nobody waits in line for this, because they are there to try again.
    place.run_it(&sandbox, true).await;
    place.home.wait_until(&sandbox, "running").await;
    place.falls_asleep(&sandbox).await;
    let shares = json!({ "shares": support::home::shares(3, 1) });
    done(alex.patch(&place.home.settings, shares).await).await;
    place.home.create("Own").await;
    let refusal = refused(riley.get(&files).await, StatusCode::CONFLICT).await;
    assert!(refusal.contains("running sandbox limit"), "{refusal}");
    assert_eq!(riley.json(&sandbox).await["state"], "asleep");
}

#[tokio::test]
async fn a_title_that_comes_late_isnt_use() {
    let place = Place::new().await;
    let sandbox = place.home.set_up_machine().await;
    place.asked.3.lock().unwrap().push(LATE_TITLES.into());
    // After the turn, and while the agent waits for an answer.
    for (work, last) in [("say: One", "ended"), ("shell: echo Hello", "asks")] {
        place.asked.hold(true);
        let session = place.start_in(&sandbox, work, json!({})).await;
        let entries = until(&place, &session, 0, |all| !of(all, last).is_empty()).await;
        assert!(of(&entries, "title").is_empty(), "{entries:?}");
        // Not an hour, because its daemon ends a quarter of an hour after the turn.
        for (table, at) in [("sandboxes", "used_at"), ("sessions", "active_at")] {
            let change = format!("UPDATE {table} SET {at} = {at} - interval '10 minutes'");
            place.home.database.run(&change).await;
        }
        let lately = format!(
            "SELECT (last_used_at > now() - interval '5 minutes')::text
             FROM sandbox_uses WHERE id = '{}'",
            id(&sandbox)
        );
        assert_eq!(place.home.database.text(&lately).await, "false");
        place.asked.hold(false);
        until(&place, &session, 0, |all| !of(all, "title").is_empty()).await;
        // What it cost may come later.
        sleep(Duration::from_secs(2)).await;
        assert_eq!(place.home.database.text(&lately).await, "false", "{work}");
    }
}

/// The server hears little of them, but they may work for longer than a day.
#[tokio::test]
async fn subagents_at_work_keep_their_sandbox_awake() {
    let place = Place::new().await;
    let sandbox = place.home.set_up_machine().await;
    place.asked.hold(true);
    let work = "subagent: shell: echo Hello; say: Helped| well\nsay: Went on";
    let session = place.start_in(&sandbox, work, json!({})).await;
    let entries = until(&place, &session, 0, |all| {
        ["asks", "ended", "title"]
            .iter()
            .all(|kind| !of(all, kind).is_empty())
    });
    let question = of(&entries.await, "asks")[0].clone();
    let long_ago = "UPDATE sessions SET active_at = now() - interval '25 hours'";
    place.home.database.run(long_ago).await;
    let answer = json!({ "answer": "once" });
    let path = path(&session, &question);
    done(place.home.riley.post(&path, answer).await).await;
    // Its first step ends, and the second one goes on.
    let counts = async {
        while place.uses(&sandbox).await != (true, true) {
            sleep(Duration::from_millis(200)).await;
        }
    };
    timeout(Duration::from_secs(30), counts).await.unwrap();
}

/// Such as one whose daemon can't start.
#[tokio::test]
async fn an_agent_that_says_nothing_for_a_day_keeps_no_sandbox_awake() {
    let place = Place::sleepy().await;
    let riley = &place.home.riley;
    let sandbox = place.home.set_up_machine().await;
    let session = place.start_in(&sandbox, "say: One", json!({})).await;
    let after = last_number(&turn(&place, &session, 0).await);
    let hours_ago = async |hours: i32| {
        place.an_hour_passes().await;
        for (table, at) in [("sessions", "active_at"), ("session_prompts", "created_at")] {
            let change = format!("UPDATE {table} SET {at} = now() - interval '{hours} hours'");
            place.home.database.run(&change).await;
        }
    };

    place.asked.hold(true);
    place.prompt(&session, "say: Two|three").await;
    place.wait_for_state(&session, "working").await;
    // Its first words are there, so nothing else comes.
    sleep(Duration::from_secs(3)).await;
    hours_ago(23).await;
    place.stays(&sandbox, "running").await;
    hours_ago(25).await;
    place.home.wait_until(&sandbox, "asleep").await;
    let stopped = |session: &Value| session["state"] == "idle" && session["stopping"] == false;
    let shown = riley.wait_for(&session, stopped).await;
    assert_eq!(
        shown["stoppedBecause"],
        "Nothing was heard of the agent for a day, so its sandbox went to sleep. Your next prompt \
         wakes it up, and the agent goes on."
    );
    place.asked.hold(false);
    place.prompt(&session, "say: Four").await;
    let entries = until(&place, &session, after, |all| said(all).contains(&"Four")).await;
    let after = last_number(&entries);
    place.wait_for_state(&session, "idle").await;

    // A prompt that never gets to its agent.
    let never =
        "CREATE FUNCTION never() RETURNS trigger LANGUAGE plpgsql AS 'BEGIN RETURN NULL; END';
        CREATE TRIGGER never BEFORE UPDATE OF sent ON session_prompts
            FOR EACH ROW EXECUTE FUNCTION never()";
    place.home.database.run(never).await;
    place.prompt(&session, "say: Never").await;
    hours_ago(23).await;
    place.stays(&sandbox, "running").await;
    hours_ago(25).await;
    place.home.wait_until(&sandbox, "asleep").await;
    let entries = until(&place, &session, after, |all| {
        !of(all, "dropped").is_empty()
    })
    .await;
    let why = of(&entries, "dropped")[0]["problem"].as_str().unwrap();
    assert!(why.contains("waited a day"), "{why}");
}

#[tokio::test]
async fn previews_keep_a_sandbox_awake_for_some_hours() {
    let place = Place::sleepy().await;
    let sandbox = place.home.set_up_machine().await;
    place.home.wait_until(&sandbox, "running").await;
    let used = async |hours: i32| {
        let change = format!(
            "UPDATE sandboxes SET previewed_at = now(), used_at = now() - interval '{hours} hours'"
        );
        place.home.database.run(&change).await;
    };
    used(8).await;
    place.stays(&sandbox, "running").await;
    used(9).await;
    place.home.wait_until(&sandbox, "asleep").await;
}

/// With the real package servers of Debian. The other tests install a package of their own.
///   cargo test -p swarm-server --test sessions -- --ignored a_package_of_debian
#[tokio::test]
#[ignore = "downloads packages of Debian"]
async fn a_package_of_debian_is_still_there_after_its_sandbox_slept() {
    // `./check` runs all of these with virtual machines, which have no root.
    if on_qemu() {
        return;
    }
    let place = Place::sleepy().await;
    let home = &place.home;
    let mut sandboxes = sandboxes("debian:stable-slim").await;
    // Too little for `apt-get` in other tests.
    sandboxes["memoryMb"] = 1024.into();
    // Also with a Docker for which root isn't the default.
    let change = json!({
        "sandboxes": sandboxes, "shares": shares(100, 100), "network": { "network": "proxy" },
        "root": "on",
    });
    done(home.alex.patch(&home.settings, change).await).await;
    let sandbox = home.set_up_machine().await;
    home.wait_until(&sandbox, "running").await;
    assert_eq!(
        home.inside(&sandbox, "id -u; command -v jq || true").await,
        "0"
    );

    let install = "apt-get update -qq && apt-get install -y -qq jq 2>&1 && \
        dpkg-query -W -f '${Status} ${Maintainer}\\n' jq | tee /dev/stderr";
    let said = home.inside(&sandbox, install).await;
    assert!(said.contains("install ok installed"), "{said}");
    let uses = "jq --version >&2; printf '{\"kept\": [1, 2]}' | jq -c '.kept | add'";
    assert_eq!(home.inside(&sandbox, uses).await, "3");

    let before = home.container(&sandbox).await;
    place.falls_asleep(&sandbox).await;
    assert!(!home.is_running(&sandbox).await);
    // Whatever Riley does there wakes it up, in the same container.
    let (output, errors, code) = Running::start(&home.riley, &sandbox, uses)
        .await
        .ended()
        .await;
    assert_eq!((output.trim(), code), ("3", json!(0)), "{errors}");
    assert_eq!(home.container(&sandbox).await, before);
    assert_eq!(home.riley.json(&sandbox).await["state"], "running");
}
