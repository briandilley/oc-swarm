//! What administrators and the share of its owner allow a bot.

use reqwest::Method;

use super::{
    bots::Bot,
    support::slack::{GENERAL, RILEY},
    *,
};

const OFF: &str = "I'm turned off.";

impl Bot {
    /// Whether Riley may.
    pub(super) async fn may_have_bots(&self, may: bool) {
        let alex = &self.place.home.alex;
        let change = json!({ "mayHaveBots": may });
        done(alex.patch(&person(alex, "riley").await, change).await).await;
    }

    /// Once its work ended, it says that it is turned off and nothing else.
    async fn is_off(&self, thread: &str, why: &str) {
        let says = "Stopped, because I'm turned off.";
        self.slack.wait_for_state(GENERAL, thread, says).await;
        let refused = self.asks("say: Never");
        self.slack.wait_for_state(GENERAL, &refused, OFF).await;
        assert_eq!(self.page().await["turnedOff"], why);
        assert_eq!(
            self.riley().json("/bots").await["bots"][0]["turnedOff"],
            why
        );
        let running = format!(
            "sandboxes WHERE wanted = 'running' AND owner_id = '{}'",
            self.id()
        );
        assert_eq!(self.place.home.database.count(&running).await, "0");
        assert_eq!(self.slack.answers(GENERAL, thread), [""; 0]);
    }
}

#[tokio::test]
async fn a_bot_only_works_while_administrators_let_it() {
    let bot = Bot::new().await;
    let (riley, home) = (bot.riley(), &bot.place.home);
    let thread = bot.asks("shell: echo kept > notes.txt && sleep 600\nsay: Never");
    bot.slack.wait_for_state(GENERAL, &thread, "1 step").await;
    bot.may_have_bots(false).await;
    let why = "You may not have bots any more. Ask an administrator.";
    bot.is_off(&thread, why).await;
    // It stays, with all that it has.
    let new = json!({ "name": "Moss", "service": "slack" });
    let answer = riley.post("/bots", new).await;
    let status = answer.status();
    let reason = refused(answer, status).await;
    assert!(reason.contains("Ask an administrator"), "{reason}");
    bot.change(json!({ "instructions": "Be brief." })).await;
    bot.may_have_bots(true).await;
    // Nothing goes on by itself.
    sleep(Duration::from_secs(4)).await;
    assert_eq!(bot.page().await["turnedOff"], Value::Null);
    assert_eq!(bot.slack.answers(GENERAL, &thread), [""; 0]);
    let again = "shell: cat notes.txt\nshell: sleep 600\nsay: Never";
    bot.slack.write(RILEY, GENERAL, Some(&thread), again);
    bot.slack.wait_for_state(GENERAL, &thread, "2 steps").await;
    assert!(bot.place.last_question().contains("kept"));

    // Only this bot.
    let path = format!("/all-bots/{}/stopped", bot.id());
    let stop = async |by: &Browser, stopped: bool| {
        let stopped = json!({ "stopped": stopped });
        by.send(Method::PUT, &path, stopped).await
    };
    assert_eq!(stop(riley, true).await.status(), StatusCode::FORBIDDEN);
    done(stop(&home.alex, true).await).await;
    bot.is_off(&thread, "An administrator stopped this bot.")
        .await;
    // Its owner may still have others.
    assert_eq!(riley.json("/bots").await["mayHaveBots"], true);
    done(stop(&home.alex, false).await).await;
    bot.slack.write(RILEY, GENERAL, Some(&thread), "say: Back");
    assert_eq!(bot.answers(&thread, 1).await, ["Back"]);
    bot.is_done(&thread).await;
    let log = home.alex.json("/audit").await.to_string();
    for says in [
        "bots.allowed",
        "bots.not_allowed",
        "bot.stopped",
        "bot.allowed",
    ] {
        assert!(log.contains(says), "{says}: {log}");
    }

    // Without its owner, nobody can have it work again.
    let working = bot.asks("shell: sleep 600\nsay: Never");
    bot.slack.wait_for_state(GENERAL, &working, "1 step").await;
    let gone = person(&home.alex, "riley").await;
    done(home.alex.delete(&gone).await).await;
    let says = "Stopped, because I'm turned off.";
    bot.slack.wait_for_state(GENERAL, &working, says).await;
    let left = "users WHERE username LIKE 'Fern (bot without an owner, %'";
    assert_eq!(home.database.count(left).await, "1");
}

#[tokio::test]
async fn a_bot_takes_from_the_share_of_its_owner() {
    let bot = Bot::new().await;
    let home = &bot.place.home;
    let change = json!({ "shares": { "personSandboxes": 2, "personRunning": 1 } });
    done(home.alex.patch(&home.settings, change).await).await;
    let own = home.create("own").await;
    home.wait_until(&own, "running").await;
    let thread = bot.asks("say: Hello");
    // The thread hears nothing about the swarm.
    let says = "Waiting. My owner can see why on my page.";
    bot.slack.wait_for_state(GENERAL, &thread, says).await;
    let machine = async || home.riley.json(&home.machine).await;
    let share = machine().await["share"].clone();
    assert_eq!(
        (&share["takenSandboxes"], &share["botSandboxes"]),
        (&json!(2), &json!(1))
    );
    // Nor can its owner have more now.
    let sandboxes = format!("{}/sandboxes", home.machine);
    let new = json!({ "name": "more" });
    let answer = home.riley.post(&sandboxes, new).await;
    let status = answer.status();
    let reason = refused(answer, status).await;
    assert!(reason.contains("limit on this machine"), "{reason}");
    assert!(reason.contains("One of them is your bots'"), "{reason}");
    // Administrators see one person there, with everything.
    let people = home.alex.json(&home.settings).await["people"].clone();
    let people = people.as_array().unwrap();
    let names: Vec<_> = people.iter().map(|one| &one["username"]).collect();
    assert_eq!(names, ["riley"]);
    assert_eq!(people[0]["takenSandboxes"], 2);

    done(home.riley.patch(&own, json!({ "running": false })).await).await;
    assert_eq!(bot.answers(&thread, 1).await, ["Hello"]);
    bot.is_done(&thread).await;
    // More for its owner is more for the bot, also where the worker counts.
    let riley = people[0]["id"].as_str().unwrap();
    let path = format!("{}/exceptions/{riley}", home.settings);
    let more = json!({ "sandboxes": 5, "running": 5 });
    done(home.alex.send(Method::PUT, &path, more).await).await;
    let more = ["One", "Two", "Three"].map(|word| bot.asks(&format!("say: {word}")));
    for thread in &more {
        bot.is_done(thread).await;
    }
    // Nobody can give a bot more than that by its own ID.
    for path in [
        format!("{}/exceptions/{}", home.settings, bot.id()),
        format!("{}/access/person-{}", home.settings, bot.id()),
    ] {
        home.alex
            .send(Method::PUT, &path, json!({ "sandboxes": 9, "running": 9 }))
            .await;
    }
    let given = format!(
        "(SELECT user_id FROM runner_grants UNION ALL SELECT user_id FROM machine_exceptions) x
         WHERE user_id = '{}'",
        bot.id()
    );
    assert_eq!(home.database.count(&given).await, "0");
}
