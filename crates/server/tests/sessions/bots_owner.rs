//! What administrators and the share of its owner allow a bot, and how it gets to know its owner.

use reqwest::Method;

use super::{
    bots::Bot,
    support::slack::{ALEX, DIRECT, GENERAL, GUEST, RILEY},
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
async fn whoever_is_removed_with_a_bot_waits_for_its_sandbox_before_locking_anything_of_theirs() {
    let bot = Bot::new().await;
    let database = &bot.place.home.database;
    let own = bot.place.start("say: Own").await;
    turn(&bot.place, &own, 0).await;
    let thread = bot.asks("say: Hello");
    bot.is_done(&thread).await;
    let alex = &bot.place.home.alex;
    let riley = person(alex, "riley").await;
    let held = format!(
        "SELECT 1 FROM sandboxes WHERE owner_id = '{}' FOR UPDATE",
        bot.id()
    );
    let held = database.hold(&held).await;
    let looks = async {
        let waits = "pg_stat_activity WHERE wait_event_type = 'Lock'";
        while database.count(waits).await == "0" {
            sleep(Duration::from_millis(50)).await;
        }
        // Someone else may have these, and then wait for the sandbox.
        let free = format!(
            "(SELECT 1 FROM sessions WHERE owner_id = '{}' FOR UPDATE SKIP LOCKED) x",
            id(&riley)
        );
        assert_eq!(database.count(&free).await, "1");
        // An agent that goes on names the bot as its owner, and has the host already.
        let named = format!(
            "(SELECT 1 FROM users WHERE id = '{}' FOR KEY SHARE SKIP LOCKED) x",
            bot.id()
        );
        assert_eq!(database.count(&named).await, "1");
        drop(held);
    };
    let (removed, ()) = tokio::join!(alex.delete(&riley), looks);
    done(removed).await;
    assert_eq!(bot.sessions().await, "1");
    let running = format!(
        "sandboxes WHERE wanted = 'running' AND owner_id = '{}'",
        bot.id()
    );
    assert_eq!(database.count(&running).await, "0");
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

    // Administrators see that it's there, and nothing that its owner wrote.
    assert_eq!(riley.get("/all-bots").await.status(), StatusCode::FORBIDDEN);
    let all = home.alex.json("/all-bots").await;
    let shown = json!([{
        "id": bot.id(), "name": "Fern", "service": "slack", "owner": "riley",
        "machine": "Linux containers",
        // Nothing about today.
        "tokens": 0, "stopped": false, "allowed": true,
    }]);
    assert_eq!(all, shown);
    // The day before may not be over everywhere yet.
    let pass = "UPDATE usage SET day = day - 2";
    home.database.run(pass).await;
    let all = home.alex.json("/all-bots").await;
    let tokens = all[0]["tokens"].as_i64().unwrap();
    assert!(tokens > 0, "{all}");
    // And their owner sees that they do.
    let shown = riley.json("/usage/shown?days=30").await;
    let about = format!("{}/usage?days=30", person(&home.alex, "riley").await);
    assert_eq!(home.alex.json(&about).await, shown);
    let of_bot = &shown["bots"][0];
    assert_eq!(of_bot["name"], "Fern");
    let kinds = ["input", "output", "reasoning", "cacheRead", "cacheWrite"];
    let sum: i64 = kinds
        .iter()
        .map(|kind| of_bot[kind].as_i64().unwrap())
        .sum();
    assert_eq!(sum, tokens);

    // Without its owner, nobody can have it work again.
    let working = bot.asks("shell: sleep 600\nsay: Never");
    bot.slack.wait_for_state(GENERAL, &working, "1 step").await;
    let gone = person(&home.alex, "riley").await;
    done(home.alex.delete(&gone).await).await;
    let says = "Stopped, because I'm turned off.";
    bot.slack.wait_for_state(GENERAL, &working, says).await;
    let left = "users WHERE username LIKE 'Fern (bot without an owner, %'";
    assert_eq!(home.database.count(left).await, "1");
    let all = home.alex.json("/all-bots").await;
    assert_eq!(all[0]["owner"], Value::Null);
    assert_eq!(all[0]["allowed"], false);
    let path = format!("/all-bots/{}", bot.id());
    done(home.alex.delete(&path).await).await;
    assert_eq!(home.alex.json("/all-bots").await, json!([]));
    assert_eq!(home.database.count(left).await, "0");
    let again = home.alex.delete(&path).await;
    assert_eq!(again.status(), StatusCode::NOT_FOUND);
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

#[tokio::test]
async fn an_owner_shows_with_a_code_who_they_are() {
    let bot = Bot::new().await;
    let (riley, slack, own) = (bot.riley(), &bot.slack, bot.path(""));
    let database = &bot.place.home.database;
    bot.is_owned_by("NULL").await;
    // Whoever is added has to wait for that too, and only a direct message says so.
    let thread = bot.asks("say: Hello");
    let send = "First, send me the code from my page";
    let refuses = async |text: &str| {
        let thread = slack.write(RILEY, DIRECT, None, text);
        slack.wait_for_state(DIRECT, &thread, send).await;
    };
    refuses("say: Hello").await;
    assert!(slack.posts(GENERAL, &thread).is_empty());

    let new = async || {
        let new = done(riley.post(&bot.path("/code"), json!({})).await).await;
        let code = new["code"].as_str().unwrap().to_owned();
        assert_eq!(code.len(), 9, "{code}");
        code
    };
    // Someone else could have read it in a channel, also if it wasn't for the bot.
    for between in ["-", " "] {
        let code = new().await;
        let text = format!("It is {}, I think", code.replace('-', between));
        slack.write(ALEX, GENERAL, None, &text);
        bot.trouble("in a channel").await;
        refuses(&code).await;
    }
    // An earlier one, one that is too old, and that of another bot.
    let earlier = new().await;
    let code = new().await;
    refuses(&earlier).await;
    database
        .run("UPDATE bot_codes SET expires_at = now()")
        .await;
    refuses(&code).await;
    let code = new().await;
    let other = json!({ "name": "Moss", "service": "slack" });
    let other = done(riley.post("/bots", other).await).await;
    let other = other["id"].as_str().unwrap();
    let unconnected = riley.post(&format!("/bots/{other}/code"), json!({})).await;
    refused(unconnected, StatusCode::UNPROCESSABLE_ENTITY).await;
    let moves = format!("UPDATE bot_codes SET bot = '{other}'");
    database.run(&moves).await;
    refuses(&code).await;
    // Nobody can try for long, and doesn't hear when that ends.
    let code = new().await;
    for _ in 0..5 {
        refuses("BCDF-GHJK").await;
    }
    refuses(&code).await;
    assert_eq!(bot.page().await["claim"], Value::Null);

    // The right one, however it is written.
    let code = new().await;
    let text = code.to_lowercase().replace('-', " ");
    let sent = slack.write(RILEY, DIRECT, None, &text);
    slack.wait_for_state(DIRECT, &sent, "say on my page").await;
    slack.tell(DIRECT, &sent);
    sleep(Duration::from_secs(2)).await;
    assert_eq!(slack.states(DIRECT, &sent).len(), 1);
    assert_eq!(
        bot.page().await["claim"],
        json!({ "account": RILEY, "name": "RILEY" })
    );
    // Only for one account, and only once the owner says so.
    let late = slack.write(ALEX, DIRECT, None, &code);
    slack.wait_for_state(DIRECT, &late, send).await;
    refuses("say: Hello").await;
    let confirm = async |account: &str| {
        let account = json!({ "account": account });
        bot.put("/account", account).await
    };
    refused(confirm(ALEX).await, StatusCode::UNPROCESSABLE_ENTITY).await;
    done(confirm(RILEY).await).await;
    let page = bot.page().await;
    assert_eq!(
        (&page["claim"], &page["ownerAccount"]),
        (&Value::Null, &json!(RILEY))
    );
    let thread = slack.write(RILEY, DIRECT, None, "say: Hello");
    slack.wait_for_state(DIRECT, &thread, "Done.").await;
    assert_eq!(slack.answers(DIRECT, &thread), ["Hello"]);
    let why = refused(confirm(RILEY).await, StatusCode::UNPROCESSABLE_ENTITY).await;
    assert!(why.contains("didn't send the code"), "{why}");

    // Another account, which can't be one of a guest. What works for the one before stops then.
    let code = new().await;
    slack.write(GUEST, DIRECT, None, &code);
    let claimed = |page: &Value| page["claim"]["account"] == GUEST;
    riley.wait_for(&own, claimed).await;
    let reason = refused(confirm(GUEST).await, StatusCode::UNPROCESSABLE_ENTITY).await;
    assert!(reason.contains("can't use a bot"), "{reason}");
    done(riley.delete(&bot.path("/code")).await).await;
    assert_eq!(bot.page().await["claim"], Value::Null);
    let working = slack.write(RILEY, DIRECT, None, "shell: sleep 600\nsay: Never");
    slack.wait_for_state(DIRECT, &working, "1 step").await;
    let code = new().await;
    slack.write(ALEX, DIRECT, None, &code);
    riley
        .wait_for(&own, |page| page["claim"]["account"] == ALEX)
        .await;
    done(confirm(ALEX).await).await;
    let says = "Stopped, because my owner changed who I work for.";
    slack.wait_for_state(DIRECT, &working, says).await;
    let log = bot.place.home.alex.json("/audit").await.to_string();
    assert!(!log.contains(RILEY) && !log.contains(&code), "{log}");
    assert!(!bot.place.home.server.log().contains(&code));
}

#[tokio::test]
async fn direct_messages_are_only_for_people_added_by_name() {
    let bot = Bot::new().await;
    let slack = &bot.slack;
    let says = "I only work for people whom my owner added.";
    let first = slack.write(ALEX, DIRECT, None, "say: Hello");
    slack.wait_for_state(DIRECT, &first, says).await;
    // Everyone can begin threads there without end, and one answer is enough for a while.
    let second = slack.write(ALEX, DIRECT, None, "say: Hello");
    sleep(Duration::from_secs(4)).await;
    assert!(slack.posts(DIRECT, &second).is_empty());

    bot.guest("person", ALEX, json!({})).await;
    let thread = slack.write(ALEX, DIRECT, None, "say: For you");
    slack.wait_for_state(DIRECT, &thread, "Done.").await;
    assert_eq!(slack.answers(DIRECT, &thread), ["For you"]);
    let heard = bot.place.last_question();
    assert!(
        heard.contains("a direct message with one person in Slack"),
        "{heard}"
    );
    // A reply there goes on, and each message begins something of its own.
    slack.write(ALEX, DIRECT, Some(&thread), "say: Again");
    slack
        .wait_for("another answer", |slack| {
            (slack.answers(DIRECT, &thread).len() == 2).then_some(())
        })
        .await;
    slack.wait_for_state(DIRECT, &thread, "Done.").await;
    let working = slack.write(ALEX, DIRECT, None, "shell: sleep 600\nsay: Never");
    slack.wait_for_state(DIRECT, &working, "1 step").await;
    assert_eq!(bot.sessions().await, "2");
    bot.remove("person", ALEX).await;
    let closed = "Stopped, because my owner changed who I work for.";
    slack.wait_for_state(DIRECT, &working, closed).await;
    slack.write(ALEX, DIRECT, Some(&thread), "say: Still");
    sleep(Duration::from_secs(4)).await;
    assert_eq!(slack.answers(DIRECT, &thread).len(), 2);
}

#[tokio::test]
async fn an_answer_ends_where_the_bot_was_when_an_administrator_stopped_it() {
    let bot = Bot::new().await;
    let (slack, home) = (&bot.slack, &bot.place.home);
    // Slack gets this in two messages. The AI service takes a moment for each word, so these are long.
    let long = format!("{} ", "x".repeat(1500)).repeat(10);
    let thread = bot.asks(&format!("shell: sleep 5\nsay: {long}"));
    slack.wait_for_state(GENERAL, &thread, "1 step").await;
    slack.hold(Some("chat.postMessage"));
    let ended = "session_entries WHERE entry->>'type' = 'ended'";
    let is_over = async {
        while home.database.count(ended).await == "0" {
            sleep(Duration::from_millis(100)).await;
        }
    };
    timeout(Duration::from_secs(60), is_over).await.unwrap();
    // The first one is on its way, and waits.
    sleep(Duration::from_secs(3)).await;
    let path = format!("/all-bots/{}/stopped", bot.id());
    let stop = json!({ "stopped": true });
    done(home.alex.send(Method::PUT, &path, stop).await).await;
    slack.hold(None);
    let says = "Stopped, because I'm turned off.";
    slack.wait_for_state(GENERAL, &thread, says).await;
    assert_eq!(slack.answers(GENERAL, &thread).len(), 1);
}
