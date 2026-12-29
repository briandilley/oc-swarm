//! Commands that go on in the background after the turn that started them.

use super::{sleeping::said, *};

const RESTARTED: &str = "Command cancelled because the server restarted";
const CANCELLED: &str = "Command cancelled";

/// Goes on in the background until there is a file `go`. Without spaces after the semicolons, which
/// would separate the steps of a subagent.
const WAITS: &str = "until [ -e go ];do sleep 0.1;done;rm go";

impl Place {
    /// What the server has of commands in the background, in order.
    async fn commands(&self) -> String {
        let all =
            "SELECT coalesce(string_agg(command || ' ' || on_purpose, E'\\n' ORDER BY id), '')
             FROM session_commands";
        self.home.database.text(all).await
    }

    /// Stops an agent, and waits until its daemon has done that.
    async fn stop(&self, session: &str) {
        done(
            self.home
                .riley
                .post(&format!("{session}/stop"), json!({}))
                .await,
        )
        .await;
        let stopped = async {
            let stopping = "SELECT count(*)::text FROM sessions WHERE stopping";
            while self.home.database.text(stopping).await != "0" {
                sleep(Duration::from_millis(100)).await;
            }
        };
        timeout(Duration::from_secs(30), stopped).await.unwrap();
    }

    /// Has the host let people keep a sandbox running for so many hours.
    async fn keeps_for(&self, hours: i32) {
        let times = json!({ "sleep": { "idleMinutes": 30, "mostAwakeHours": hours } });
        done(self.home.alex.patch(&self.home.host, times).await).await;
    }

    /// Waits until a session shows this about its commands.
    async fn shows_commands(&self, session: &str, state: &str, background: &str) {
        let is = |shown: &Value| shown["state"] == state && shown["background"] == background;
        self.home.riley.wait_for(session, is).await;
    }

    /// Waits until a session that isn't stopped shows this.
    async fn says_what_ended(&self, session: &str, ended: &str) {
        let is = |shown: &Value| shown["endedPrograms"] == ended && shown["state"] == "idle";
        let shown = self.home.riley.wait_within(RESTART, session, is).await;
        assert_eq!(shown["stoppedBecause"], Value::Null);
        assert_eq!(shown["background"], Value::Null);
    }

    async fn daemon_runs(&self) -> bool {
        let daemon = self.daemon().await;
        docker(&["inspect", "-f", "{{.State.Running}}", &daemon]).await == "true"
    }

    pub(super) async fn wait_for_commands(&self, count: usize) {
        let has = async {
            while self.commands().await.lines().count() != count {
                sleep(Duration::from_millis(100)).await;
            }
        };
        let waited = timeout(Duration::from_secs(30), has).await;
        assert!(waited.is_ok(), "{}", self.commands().await);
    }

    /// Starts a session whose subagent leaves a command running and says so. Returns the last entry.
    async fn helped(&self, command: &str) -> (String, i64) {
        let work = format!("subagent: slow: {command}; say: Helped\nsay: Waiting");
        let session = self.start(&work).await;
        let of_subagent = |all: &[Value]| {
            let asks = of(all, "asks").into_iter().cloned();
            asks.into_iter().find(|one| one["subagent"] == true)
        };
        let entries = until(self, &session, 0, |all| of_subagent(all).is_some()).await;
        allow(self, &session, &of_subagent(&entries).unwrap()).await;
        self.wait_for_commands(1).await;
        // The agent reads the report in a turn of its own.
        let entries = until(self, &session, 0, |all| {
            let read = all.iter().position(|entry| entry["text"] == "Nothing left");
            read.is_some_and(|at| !of(&all[at..], "ended").is_empty())
        });
        let entries = entries.await;
        assert!(
            self.last_question()
                .contains("Background work still running")
        );
        let waits = format!("Waits for a command to end: {command}");
        self.shows_commands(&session, "working", &waits).await;
        (session, last_number(&entries))
    }

    /// Has the agent do something else, and returns how often it read this by then.
    async fn read(&self, session: &str, after: i64, text: &str) -> (usize, i64) {
        self.prompt(session, "say: Back").await;
        self.has_read(session, after, text).await
    }

    async fn has_read(&self, session: &str, after: i64, text: &str) -> (usize, i64) {
        // The whole turn, or what follows could take its end for that of the next one.
        let entries = until(self, session, after, |all| {
            let back = all.iter().position(|entry| entry["text"] == "Back");
            back.is_some_and(|at| !of(&all[at..], "ended").is_empty())
        });
        let entries = entries.await;
        let question = self.last_question();
        let count = question.matches(&format!("\\\\n{text}\\\\n")).count()
            + question.matches(&format!("\\n{text}\\n")).count();
        self.wait_for_state(session, "idle").await;
        (count, last_number(&entries))
    }
}

/// OpenCode moves what takes too long to the background, and tells the agent once it ends.
#[tokio::test]
async fn an_agent_hears_of_a_command_that_took_long() {
    let place = Place::new().await;
    let work = "write: word say: Went on
        slow: until [ -e go ]; do sleep 0.1; done; rm go; cat word
        say: Waiting";
    let work: Vec<_> = work.lines().map(str::trim).collect();
    let session = place.start(&work.join("\n")).await;
    let sandbox = place.sandbox(&session).await;
    let entries = allowed_turn(&place, &session, 0).await;
    assert_eq!(said(&entries), ["Waiting"]);
    let after = last_number(&entries);
    place.home.inside(&sandbox, "touch /workspace/go").await;
    let entries = turn(&place, &session, after).await;
    assert_eq!(said(&entries), ["Went on"]);
    let command = "until [ -e go ]; do sleep 0.1; done; rm go; cat word";
    assert_eq!(of(&entries, "started")[0]["after"], json!([command]));
    let after = last_number(&entries);

    // Nobody does anything for longer than a daemon stays without work.
    let work = work[1..].join("\n");
    place.prompt(&session, &work).await;
    let entries = allowed_turn(&place, &session, after).await;
    let after = last_number(&entries);
    let idle = "UPDATE sessions SET active_at = now() - interval '20 minutes'";
    place.home.database.run(idle).await;
    for _ in 0..25 {
        let daemon = place.daemon().await;
        let runs = docker(&["inspect", "-f", "{{.State.Running}}", &daemon]).await;
        assert_eq!(runs, "true", "its daemon stopped, and ended the command");
        sleep(Duration::from_secs(1)).await;
    }
    place.home.inside(&sandbox, "touch /workspace/go").await;
    let entries = turn(&place, &session, after).await;
    assert_eq!(said(&entries), ["Went on"]);
}

#[tokio::test]
async fn a_sandbox_stays_awake_for_a_command_that_its_agent_waits_for() {
    let mut place = Place::sleepy().await;
    let sandbox = place.home.set_up_machine().await;
    // Then one on purpose keeps nothing awake.
    place.keeps_for(0).await;
    let work = format!("slow: {WAITS}\nbackground: sleep 4246\nsay: Waiting");
    let session = place.start_in(&sandbox, &work, json!({})).await;
    let after = last_number(&allowed_turn(&place, &session, 0).await);
    place.wait_for_commands(2).await;
    let commands = format!("{WAITS} false\nsleep 4246 true");
    assert_eq!(place.commands().await, commands);

    place.an_hour_passes().await;
    place.stays(&sandbox, "running").await;
    // It still belongs to the same daemon, which says it again.
    let since = "SELECT string_agg(since::text, ' ' ORDER BY id) FROM session_commands";
    let before = place.home.database.text(since).await;
    // This one can't be there, as after a restore.
    let stale = "INSERT INTO session_commands (session_id, id, command, on_purpose)
        SELECT id, 'sh_0', 'sleep 1', false FROM sessions";
    place.home.database.run(stale).await;
    place.home.restart_server().await;
    done(place.home.riley.sign_in("riley", PASSWORD).await).await;
    let waits = format!("Waits for a command to end: {WAITS}");
    place.shows_commands(&session, "working", &waits).await;
    place.an_hour_passes().await;
    place.stays(&sandbox, "running").await;
    assert_eq!(place.commands().await, commands);
    assert_eq!(place.home.database.text(since).await, before);

    // The agent goes on without anyone there.
    let shown = place.home.riley.json(&session).await;
    let go = format!("touch {}/go", shown["folder"].as_str().unwrap());
    place.home.inside(&sandbox, &go).await;
    turn(&place, &session, after).await;
    place.wait_for_commands(1).await;
    let after = last_number(&until(&place, &session, 0, |all| of(all, "ended").len() == 2).await);
    let left = "Still runs in the background: sleep 4246";
    place.shows_commands(&session, "idle", left).await;
    // The administrator's time begins now, and not an hour ago.
    assert_eq!(place.uses(&sandbox).await, (false, true));
    let asked = place.asked.all().len();
    place.falls_asleep(&sandbox).await;
    place.wait_for_commands(0).await;

    // That neither wakes the agent nor counts as use, and the agent hears of it with its next prompt.
    place.stays(&sandbox, "asleep").await;
    assert_eq!(place.uses(&sandbox).await, (false, false));
    assert_eq!(place.asked.all().len(), asked);
    let (count, _) = place.read(&session, after, CANCELLED).await;
    assert_eq!(count, 1, "{}", place.last_question());
}

/// The end of the command wakes the agent, before it hears that it has to stop.
#[tokio::test]
async fn a_command_that_ends_with_its_sandbox_isnt_use() {
    let daemon = usage::changed_daemon(SLOW_TO_HEAR);
    let folder = [("SWARM_HELPER_DIR", daemon.path().to_str().unwrap())];
    let place = Place::with_both("", &folder, &[("SWARM_TEST_SLEEP_LOOKS", "1")]).await;
    let sandbox = place.home.set_up_machine().await;
    let times = json!({ "sleep": { "idleMinutes": 5, "mostAwakeHours": 0 } });
    done(place.home.alex.patch(&place.home.host, times).await).await;
    let work = "background: sleep 4246\nsay: Started";
    let session = place.start_in(&sandbox, work, json!({})).await;
    allowed_turn(&place, &session, 0).await;
    place.wait_for_commands(1).await;
    let asked = place.asked.all().len();
    // Long enough for the sandbox and not for the daemon. If that stopped first, nothing would wake the agent.
    for (table, at) in [("sandboxes", "used_at"), ("sessions", "active_at")] {
        let change = format!("UPDATE {table} SET {at} = {at} - interval '10 minutes'");
        place.home.database.run(&change).await;
    }
    let unused = "SELECT (NOT in_use AND last_used_at < now() - interval '8 minutes')::text FROM sandbox_uses";
    let sleeps = |shown: &Value| shown["state"] == "asleep";
    place.home.riley.wait_for(&sandbox, sleeps).await;
    let wakes = |all: &[Value]| of(all, "started").len() == 2;
    until(&place, &session, 0, wakes).await;
    assert_eq!(place.home.database.text(unused).await, "true");

    let daemon = place.daemon().await;
    docker(&["exec", &daemon, "touch", "/tmp/tell"]).await;
    let has_stopped = |shown: &Value| shown["state"] == "idle" && shown["stopping"] == false;
    place.home.riley.wait_for(&session, has_stopped).await;
    assert_eq!(place.home.database.text(unused).await, "true");
    assert_eq!(place.home.riley.json(&sandbox).await["state"], "asleep");
    let more = place.asked.all().split_off(asked);
    let more: Vec<_> = more
        .iter()
        .filter(|(_, one)| one["tools"].is_array())
        .collect();
    assert!(more.is_empty(), "{more:?}");

    // The turn that this woke has OpenCode's notice already, which took the command for completed.
    let after = latest_entry(&place).await;
    let (count, _) = place.read(&session, after, CANCELLED).await;
    let question = place.last_question();
    assert_eq!(count, 1, "{question}");
    assert!(!question.contains("state=\\\"completed"), "{question}");
}

#[tokio::test]
async fn an_agent_hears_of_a_command_of_its_subagent() {
    let place = Place::new().await;
    let (session, after) = place.helped(WAITS).await;
    let sandbox = place.sandbox(&session).await;
    let daemon = place.daemon().await;
    let idle = "UPDATE sessions SET active_at = now() - interval '20 minutes'";
    place.home.database.run(idle).await;
    sleep(Duration::from_secs(10)).await;
    let runs = docker(&["inspect", "-f", "{{.State.Running}}", &daemon]).await;
    assert_eq!(runs, "true");
    // The subagent goes on, and its next report has nothing that still runs.
    place.home.inside(&sandbox, "touch /workspace/go").await;
    turn(&place, &session, after).await;
    let question: Value = serde_json::from_str(&place.last_question()).unwrap();
    // The descriptions of tools explain what these look like.
    let messages = question["messages"].to_string();
    let (_, last) = messages.rsplit_once("<background-result").unwrap();
    assert!(last.contains("completed"), "{last}");
    assert!(!last.contains("still running"), "{last}");
    place.wait_for_commands(0).await;
}

/// Whoever ended it. OpenCode says it to the subagent only.
#[tokio::test]
async fn an_agent_hears_once_that_a_command_of_its_subagent_was_cancelled() {
    let place = Place::new().await;
    let (session, after) = place.helped("sleep 4246").await;
    docker(&["kill", &place.daemon().await]).await;
    place.wait_for_commands(0).await;
    // This prompt comes from another device.
    let laptop = shared::Laptop::new(&place, &place.home.riley, "Laptop").await;
    let prompt = json!({ "text": "say: Back" });
    done(laptop.post(&format!("{session}/prompts"), prompt).await).await;
    let (count, after) = place.has_read(&session, after, RESTARTED).await;
    assert_eq!(count, 1, "{}", place.last_question());
    // Neither the next prompt nor the next daemon says it again.
    place.puts_daemon_to_sleep().await;
    let (count, _) = place.read(&session, after, RESTARTED).await;
    assert_eq!(count, 1, "{}", place.last_question());
}

#[tokio::test]
async fn an_agent_hears_that_its_owner_ended_commands() {
    let place = Place::new().await;
    let (session, _) = place.helped("sleep 4246").await;
    let work = "slow: sleep 4247\nsay: Waiting";
    place.prompt(&session, work).await;
    let waits = |all: &[Value]| said(all).iter().filter(|text| **text == "Waiting").count() == 2;
    let entries = until(&place, &session, 0, |all| {
        of(all, "asks").len() == 2 || waits(all)
    });
    let entries = entries.await;
    allow(&place, &session, of(&entries, "asks").last().unwrap()).await;
    let after = last_number(&until(&place, &session, 0, waits).await);
    place.wait_for_commands(2).await;

    let waits = "Waits for commands to end: sleep 4246 and 1 more";
    place.shows_commands(&session, "working", waits).await;
    // The second time, it hasn't read about the first yet.
    let stop = format!("{session}/stop");
    let stopped = done(place.home.riley.post(&stop, json!({})).await).await;
    assert_eq!(stopped["ends"], "sleep 4246 and 1 more");
    place.stop(&session).await;
    place.wait_for_commands(0).await;
    let shown = place.wait_for_state(&session, "idle").await;
    assert_eq!(shown["stoppedBecause"], Value::Null);
    let note = shown["stoppedNote"].as_str().unwrap();
    assert!(note.starts_with("You stopped this agent."), "{note}");
    assert_eq!(shown["stoppedBySwarm"], false);
    // Another daemon doesn't put it down to its own start.
    place.puts_daemon_to_sleep().await;
    let (count, _) = place.read(&session, after, CANCELLED).await;
    let question = place.last_question();
    assert_eq!(count, 2, "{question}");
    assert!(!question.contains(RESTARTED), "{question}");
}

/// A daemon that can't save what it wants to say about a command, for as long as there is a file.
const SPEECHLESS: &str = r#"
{
    const { existsSync } = process.getBuiltinModule("node:fs")
    const { stringify } = JSON
    JSON.stringify = (...given) => {
        const text = stringify(...given)
        if (text?.includes('"waits":true') && existsSync("/tmp/speechless")) throw new Error("speechless")
        return text
    }
}
"#;

#[tokio::test]
async fn an_agent_stops_and_goes_on_even_if_it_cannot_hear_of_its_command() {
    let daemon = usage::changed_daemon(SPEECHLESS);
    let folder = daemon.path().to_str().unwrap();
    let place = Place::with("", &[("SWARM_HELPER_DIR", folder)]).await;
    let session = place.start("slow: sleep 4246\nsay: Waiting").await;
    let after = last_number(&allowed_turn(&place, &session, 0).await);
    place.wait_for_commands(1).await;
    let sandbox = place.sandbox(&session).await;
    let count = "ps -o args | grep -c '[s]leep 4246' || true";
    assert_ne!(place.home.inside(&sandbox, count).await, "0");

    let daemon = place.daemon().await;
    docker(&["exec", &daemon, "touch", "/tmp/speechless"]).await;
    place.stop(&session).await;
    assert_eq!(place.home.inside(&sandbox, count).await, "0");
    let log = place.home.worker_files.log.text();
    assert!(log.contains("can't say how a command ended"), "{log}");
    let (count, after) = place.read(&session, after, CANCELLED).await;
    assert_eq!(count, 0, "{}", place.last_question());

    // It hears of it as soon as that works again.
    docker(&["exec", &daemon, "rm", "/tmp/speechless"]).await;
    let (count, _) = place.read(&session, after, CANCELLED).await;
    assert_eq!(count, 1, "{}", place.last_question());
}

#[tokio::test]
async fn nobody_keeps_a_key_in_a_command() {
    let place = Place::new().await;
    // The key begins before the place where this is cut, and ends after it.
    let command = format!("sleep 4246 # {} {KEY}", "x".repeat(180));
    let session = place.start(&format!("slow: {command}\nsay: Waiting")).await;
    allowed_turn(&place, &session, 0).await;
    place.wait_for_commands(1).await;
    let kept = place
        .home
        .database
        .text("SELECT command FROM session_commands")
        .await;
    assert!(kept.starts_with("sleep 4246 # xxx"), "{kept}");
    assert!(kept.chars().count() <= 200, "{kept}");
    assert!(!kept.contains(&KEY[..5]), "{kept}");
}

/// Such as a development server. As long as people can keep a sandbox running themselves.
#[tokio::test]
async fn a_command_on_purpose_keeps_its_sandbox_for_some_hours_after_the_last_use() {
    let place = Place::sleepy().await;
    let sandbox = place.home.set_up_machine().await;
    place.keeps_for(3).await;
    let work = "background: sleep 4246\nsay: Started";
    let session = place.start_in(&sandbox, work, json!({})).await;
    allowed_turn(&place, &session, 0).await;
    place.wait_for_commands(1).await;
    place.wait_for_state(&session, "idle").await;

    place.an_hour_passes().await;
    place.an_hour_passes().await;
    place.stays(&sandbox, "running").await;
    // Longer than the server takes to stop a daemon that nothing needs.
    sleep(Duration::from_secs(20)).await;
    assert!(place.daemon_runs().await);
    place.falls_asleep(&sandbox).await;
    // The time of the daemon is over at the same moment. If it stops first, the sandbox has no program left to name. The
    // session names the command either way, and once.
    let is_named = |shown: &Value| {
        let ended = shown["endedPrograms"].as_str().unwrap_or_default();
        let names = ended.rsplit_once(": ").map_or("", |(_, names)| names);
        names.contains("sleep") && ended.matches("These ended").count() == 1
    };
    let shown = place.home.riley.wait_for(&session, is_named).await;
    assert!(shown["stoppedBecause"].is_null(), "{shown}");
    place.wait_for_commands(0).await;
}

/// A sandbox that never sleeps doesn't keep the daemon for ever.
#[tokio::test]
async fn a_command_that_ended_with_its_daemon_does_not_start_it_again() {
    let place = Place::new().await;
    let session = place.start("background: sleep 4246\nsay: Started").await;
    let after = last_number(&allowed_turn(&place, &session, 0).await);
    place.wait_for_commands(1).await;
    let sandbox = place.sandbox(&session).await;
    for _ in 0..9 {
        place.an_hour_passes().await;
    }
    let stops = async {
        while place.daemon_runs().await {
            sleep(Duration::from_millis(200)).await;
        }
    };
    timeout(Duration::from_secs(60), stops).await.unwrap();
    let ended = "These ended after a while without use: sleep 4246.";
    place.says_what_ended(&session, ended).await;
    place.wait_for_commands(0).await;

    // Someone uses the sandbox again.
    place
        .home
        .riley
        .json(&format!("{sandbox}/files?path="))
        .await;
    assert!(place.uses(&sandbox).await.1);
    sleep(Duration::from_secs(20)).await;
    assert!(!place.daemon_runs().await);
    place.says_what_ended(&session, ended).await;
    let (count, _) = place.read(&session, after, RESTARTED).await;
    assert_eq!(count, 1, "{}", place.last_question());
    let shown = place.home.riley.json(&session).await;
    assert_eq!(shown["endedPrograms"], Value::Null);
}

#[tokio::test]
async fn a_command_without_an_end_is_ended_after_a_day() {
    let place = Place::sleepy().await;
    let sandbox = place.home.set_up_machine().await;
    let work = "slow: sleep 4246\nsay: Waiting";
    let session = place.start_in(&sandbox, work, json!({})).await;
    let after = last_number(&allowed_turn(&place, &session, 0).await);
    place.wait_for_commands(1).await;
    let a_day_passes = "UPDATE session_commands SET since = since - interval '1 day'";
    let why = async || {
        let shown = place.home.riley.json(&session).await;
        shown["stoppedBecause"].as_str().map(String::from)
    };

    // An agent at work goes first.
    place.prompt(&session, "shell: echo hello\nsay: Done").await;
    let asks = |all: &[Value]| !of(all, "asks").is_empty();
    let entries = until(&place, &session, after, asks).await;
    place.home.database.run(a_day_passes).await;
    sleep(Duration::from_secs(5)).await;
    assert_eq!(why().await, None);
    allow(&place, &session, of(&entries, "asks")[0]).await;
    let entries = until(&place, &session, after, |all| said(all).contains(&"Done")).await;
    let after = last_number(&entries);
    let expected = "A command ran for a day without an end, so it was ended: sleep 4246. Send a \
                    prompt to continue.";
    assert_eq!(stopped_because(&place, &session).await, expected);
    place.wait_for_commands(0).await;
    let count = "ps -o args | grep -c '[s]leep 4246' || true";
    assert_eq!(place.home.inside(&sandbox, count).await, "0");

    let (count, after) = place.read(&session, after, CANCELLED).await;
    assert_eq!(count, 1, "{}", place.last_question());
    assert_eq!(why().await, None);

    // One that isn't that old may still end, so everything stays until then.
    let work = "slow: sleep 4246\nbackground: sleep 4247\nsay: Again";
    place.prompt(&session, work).await;
    allowed_turn(&place, &session, after).await;
    place.wait_for_commands(2).await;
    // First, because the server looks all the time.
    let younger = "INSERT INTO session_commands (session_id, id, command, on_purpose)
        SELECT id, 'sh_z', 'sleep 1', false FROM sessions";
    place.home.database.run(younger).await;
    let others = format!("{a_day_passes} WHERE id <> 'sh_z'");
    place.home.database.run(&others).await;
    sleep(Duration::from_secs(5)).await;
    assert_eq!(why().await, None);
    let ended = "DELETE FROM session_commands WHERE id = 'sh_z'";
    place.home.database.run(ended).await;
    let why = stopped_because(&place, &session).await;
    assert!(why.contains("was ended: sleep 4246 and 1 more."), "{why}");
}

/// An agent that only waits for a command isn't at work, so nothing else says that this ended.
#[tokio::test]
async fn a_session_names_the_commands_that_ended_with_its_daemon() {
    let place = Place::new().await;
    // It is done, and anyone may go on with it, so this is no reason to stop.
    let session = place.start("background: sleep 4247\nsay: Started").await;
    let after = last_number(&allowed_turn(&place, &session, 0).await);
    place.wait_for_commands(1).await;
    docker(&["kill", &place.daemon().await]).await;
    let ended = "These ended when the agent had to be started again: sleep 4247.";
    place.says_what_ended(&session, ended).await;

    let work = "background: sleep 4247\nslow: sleep 4246\nsay: Waiting";
    place.prompt(&session, work).await;
    allowed_turn(&place, &session, after).await;
    place.wait_for_commands(2).await;
    let waits = "Waits for a command to end: sleep 4246";
    place.shows_commands(&session, "working", waits).await;
    docker(&["kill", &place.daemon().await]).await;
    let expected = "The agent was interrupted and had to be started again. Nothing it was doing \
                    goes on by itself. Commands in the background were ended: sleep 4246 and 1 \
                    more. Send a prompt to continue.";
    assert_eq!(stopped_because(&place, &session).await, expected);
    let by_swarm = async || place.home.riley.json(&session).await["stoppedBySwarm"].clone();
    assert_eq!(by_swarm().await, true);
    place.wait_for_commands(0).await;
    let after = latest_entry(&place).await;
    let (_, after) = place.read(&session, after, RESTARTED).await;
    let shown = place.home.riley.json(&session).await;
    assert_eq!(shown["stoppedBecause"], Value::Null);

    // The same goes for its sandbox.
    place
        .prompt(&session, "slow: sleep 4246\nsay: Waiting")
        .await;
    allowed_turn(&place, &session, after).await;
    place.shows_commands(&session, "working", waits).await;
    let sandbox = place.sandbox(&session).await;
    let stop = json!({ "running": false });
    done(place.home.riley.patch(&sandbox, stop).await).await;
    let expected = "The agent stopped because you stopped its sandbox. A command in the \
                    background was ended: sleep 4246. Your next prompt starts it again.";
    assert_eq!(stopped_because(&place, &session).await, expected);
    assert_eq!(by_swarm().await, false);
    place.wait_for_commands(0).await;
}

#[tokio::test]
async fn a_long_outage_only_names_commands_that_it_ended() {
    let mut place = Place::new().await;
    let limit = json!({ "outageLimitSeconds": 10 });
    done(place.home.alex.patch(&place.home.host, limit).await).await;
    let ends = place.start("slow: sleep 4246\nsay: Waiting").await;
    allowed_turn(&place, &ends, 0).await;
    let goes_on = place.start(&format!("slow: {WAITS}\nsay: Waiting")).await;
    allowed_turn(&place, &goes_on, 0).await;
    let done_before = place.start("background: sleep 4247\nsay: Started").await;
    allowed_turn(&place, &done_before, 0).await;
    place.wait_for_commands(3).await;
    let sandbox = place.sandbox(&goes_on).await;
    // Long enough for a heartbeat to bring the new limit.
    sleep(Duration::from_secs(6)).await;

    // The second one ends by itself, while nobody can tell the server.
    let container = (!on_qemu()).then_some(place.home.container(&sandbox).await);
    place.home.server.process.kill().await.unwrap();
    if let Some(container) = &container {
        docker(&["exec", container, "touch", "/workspace/go"]).await;
    }
    let log = place.home.worker_files.log.clone();
    log.wait_for_line(" locked").await;
    place.home.wait_until_nothing_runs().await;
    place.home.start_server_again().await;

    let expected = "The agent stopped because its machine lost contact with the server or \
                    restarted. A command in the background was ended: sleep 4246. Send a prompt \
                    to continue.";
    assert_eq!(stopped_because(&place, &ends).await, expected);
    let ended =
        "These ended when the machine lost contact with the server or restarted: sleep 4247.";
    place.says_what_ended(&done_before, ended).await;
    place.wait_for_commands(0).await;
    if container.is_none() {
        return;
    }
    // Until the host said that, nobody may take the outage for certain.
    let is_over = |shown: &Value| {
        let is_certain = shown["offline"] == false && shown["behind"] == false;
        assert!(!(is_certain && shown["stoppedBySwarm"] == true), "{shown}");
        let why = shown["stoppedBecause"].as_str().unwrap_or_default();
        shown["state"] == "idle" && shown["behind"] == false && !why.contains("in the background")
    };
    let riley = &place.home.riley;
    riley.wait_within(RESTART, &goes_on, is_over).await;
    // Neither may it come back.
    sleep(Duration::from_secs(5)).await;
    let shown = riley.json(&goes_on).await;
    assert!(is_over(&shown), "{shown}");
}
