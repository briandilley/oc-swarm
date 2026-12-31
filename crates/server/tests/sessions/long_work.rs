//! How long agents work without their owners, and who hears of it.

use super::{personal::latest_in, shared::Laptop, *};

/// Has the server look every second. Each look counts for so many seconds.
pub const SETTING: &str = "SWARM_TEST_LONG_WORK";

impl Place {
    async fn counting(each: &str) -> Self {
        Self::with_both("", &[], &[(SETTING, each)]).await
    }

    /// How long the agent of a session has worked, in seconds.
    async fn worked(&self, session: &str) -> i64 {
        let query = format!(
            "SELECT seconds::text FROM session_work WHERE session_id = '{}'",
            id(session)
        );
        self.home.database.text(&query).await.parse().unwrap()
    }

    pub(super) async fn set_worked(&self, session: &str, seconds: i64) {
        let set = format!(
            "UPDATE session_work SET seconds = {seconds} WHERE session_id = '{}'",
            id(session)
        );
        self.home.database.run(&set).await;
    }

    async fn counts(&self, session: &str, why: &str) {
        let before = self.worked(session).await;
        let more = async {
            while self.worked(session).await < before + 2 {
                sleep(Duration::from_millis(200)).await;
            }
        };
        let more = timeout(Duration::from_secs(15), more).await;
        assert!(more.is_ok(), "it doesn't count {why}");
    }

    async fn rests(&self, session: &str, why: &str) {
        // One look may have begun before.
        sleep(Duration::from_millis(1500)).await;
        let before = self.worked(session).await;
        sleep(Duration::from_secs(4)).await;
        assert_eq!(self.worked(session).await, before, "it counts {why}");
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
    place.counts(&session, "an agent at work").await;

    // OpenCode says that it tries again, such as at the limit of a key.
    let retry = format!(
        "INSERT INTO session_entries (session_id, number, source, entry)
         SELECT session_id, max(number) + 1, max(source) + 1, '{{\"type\":\"retry\"}}'
         FROM session_entries WHERE session_id = '{}' GROUP BY 1",
        id(&session)
    );
    place.home.database.run(&retry).await;
    place
        .rests(&session, "an agent that waits to try again")
        .await;
    // Its subagents may go on meanwhile, or alone.
    place
        .hold(&session, "working = false, helping = true")
        .await;
    place.counts(&session, "subagents").await;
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
    let delete = "DELETE FROM session_entries WHERE entry->>'type' = 'retry'";
    place.home.database.run(delete).await;
    place.counts(&session, "an agent that goes on").await;

    // Nobody knows what goes on while its host is away.
    place.home.kill_worker().await;
    place.rests(&session, "a host that is offline").await;
    place.home.start_worker_again().await;
    place.counts(&session, "a host that is back").await;
    place.asked.hold(false);
    turn(&place, &session, 0).await;
    place.wait_for_state(&session, "idle").await;
    place.rests(&session, "an agent that is done").await;

    // It waits for its owner, and then for its command.
    let after = latest_in(&place, &session).await;
    place
        .prompt(&session, "slow: sleep 4246\nsay: Waiting")
        .await;
    let question = asks(&place, &session, after).await;
    place.wait_for_state(&session, "asking").await;
    place.rests(&session, "a question").await;
    allow(&place, &session, &question).await;
    turn(&place, &session, after).await;
    let waits = |one: &Value| one["background"].is_string();
    place.home.riley.wait_for(&session, waits).await;
    place.counts(&session, "a command that it waits for").await;
    let meant = "UPDATE session_commands SET on_purpose = true";
    place.home.database.run(meant).await;
    place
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
    place.rests(&session, "a stopped sandbox").await;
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
    place.counts(&first, "the one whose turn it is").await;
    place.rests(&second, "a place in line").await;
    place.asked.hold(false);
    turn(&place, &second, 0).await;

    place.share(100, 2).await;
    let third = place.start("say: Later").await;
    place.has_to_wait(&third).await;
    place.rests(&third, "a full machine").await;
    assert_eq!(place.worked(&third).await, 0);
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
    assert_eq!(place.worked(&session).await, 5000);
    // But their own answer, whatever it is.
    let refuse = json!({ "answer": "refuse", "reason": "No" });
    done(laptop.post(&path(&session, &question), refuse).await).await;
    assert_eq!(place.worked(&session).await, 0);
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
    assert_eq!(place.worked(&session).await, 0);
    asks(&place, &session, after).await;
    // One that arrives again isn't a new one.
    had_worked().await;
    done(laptop.post(&format!("{session}/prompts"), prompt).await).await;
    assert_eq!(place.worked(&session).await, 5000);
    // Choosing that it works without asking answers this one.
    let read = json!([{ "part": "general", "version": 1 }]);
    let on = json!({ "withoutAsking": true, "read": read });
    done(riley.post(&format!("{session}/without-asking"), on).await).await;
    assert_eq!(place.worked(&session).await, 0);
    turn(&place, &session, after).await;

    // From then on, the server answers. That isn't the owner.
    had_worked().await;
    let after = latest_in(&place, &session).await;
    let prompt = json!({ "id": Uuid::new_v4(), "text": "shell: true\nsay: Done", "byAgent": true });
    done(laptop.post(&format!("{session}/prompts"), prompt).await).await;
    let entries = turn(&place, &session, after).await;
    assert_eq!(of(&entries, "unasked").len(), 1, "{entries:?}");
    assert_eq!(place.worked(&session).await, 5000);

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
    assert_eq!(place.worked(&sessions[1]).await, 5000);
}
