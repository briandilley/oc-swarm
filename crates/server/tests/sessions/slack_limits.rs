//! What a channel in Slack may use in a day, its own settings, and files that people attach.

use super::{
    slack::{BOT, Bot},
    support::slack::{ALEX, GENERAL, OTHERS, RILEY},
    *,
};

impl Bot {
    async fn limit(&self, tokens: Option<i64>) {
        done(self.put("limit", json!({ "dailyTokens": tokens })).await).await;
    }

    /// How many tokens the channel used today, once its agents have said so.
    async fn used(&self) -> i64 {
        let used = async || {
            let rows = "(SELECT generate_series(1, tokens) FROM slack_today) AS used";
            let count = self.place.home.database.count(rows).await;
            count.parse::<i64>().unwrap()
        };
        let mut before = used().await;
        loop {
            sleep(Duration::from_secs(2)).await;
            let now = used().await;
            if now == before && now > 0 {
                return now;
            }
            before = now;
        }
    }

    /// What administrators see of that.
    async fn shown(&self) -> i64 {
        let page = self.alex().json(BOT).await;
        let shown = &page["bot"]["channels"][0]["chosen"]["tokens"];
        shown.as_i64().unwrap()
    }

    async fn hears(&self, thread: &str, says: &str) {
        self.slack
            .wait_for(says, |slack| {
                let states = slack.states(GENERAL, thread);
                states.iter().any(|one| one.contains(says)).then_some(())
            })
            .await;
    }

    async fn settings(&self, channel: &str, body: Value) -> reqwest::Response {
        self.put(&format!("channels/{channel}/settings"), body)
            .await
    }
}

#[tokio::test]
async fn a_channel_stops_when_it_used_its_tokens_for_the_day() {
    let mut bot = Bot::new().await;
    let thread = bot.asks("say: One");
    bot.answers(&thread, 1).await;
    bot.is_done(&thread).await;
    let used = bot.used().await;
    // Or administrators would see when people work.
    assert_eq!(bot.shown().await, 0);
    let answer = bot.put("limit", json!({ "dailyTokens": 0 })).await;
    refused(answer, StatusCode::UNPROCESSABLE_ENTITY).await;

    // Each warning comes once.
    bot.limit(Some(used * 100 / 80)).await;
    bot.hears(&thread, "more than 75% of its").await;
    bot.limit(Some(used * 100 / 95)).await;
    bot.hears(&thread, "more than 90% of its").await;
    sleep(Duration::from_secs(7)).await;
    let count = |says: &str| {
        let states = bot.slack.states(GENERAL, &thread);
        states.iter().filter(|one| one.contains(says)).count()
    };
    assert_eq!((count("75%"), count("90%")), (1, 1));

    // An agent ends the answer that goes over it, and then stops.
    bot.limit(Some(used + 100)).await;
    let steps = "shell: echo first\nshell: sleep 20\nsay: Never";
    let working = bot.asks(steps);
    let says = "Stopped, because this channel has used its tokens for today";
    bot.slack.wait_for_state(GENERAL, &working, says).await;
    let refused = bot.asks("say: Neither");
    let says = "I can't work on this, because this channel has used its tokens for today";
    bot.slack.wait_for_state(GENERAL, &refused, says).await;
    assert!(!bot.slack.has("*Never") && bot.slack.answers(GENERAL, &working).is_empty());

    // Deleting a session gives nothing back.
    let used = bot.used().await;
    let pass = "UPDATE sessions SET active_at = active_at - interval '9 days';
        UPDATE slack_threads SET used_at = now() - interval '9 days',
        warned_at = now() - interval '2 days'";
    bot.place.home.database.run(pass).await;
    bot.place.home.restart_server().await;
    let sessions = "sessions WHERE owner_id = (SELECT user_id FROM slack_bot)";
    while bot.place.home.database.count(sessions).await != "0" {
        sleep(Duration::from_millis(200)).await;
    }
    assert_eq!(bot.used().await, used);
    bot.slack.wait_until_connected(2).await;

    // The next day.
    let pass = "UPDATE slack_spent SET day = (now() AT TIME ZONE 'Etc/GMT+12')::date - 1";
    bot.place.home.database.run(pass).await;
    assert_eq!(bot.shown().await, used);
    bot.slack
        .write(RILEY, GENERAL, Some(&refused), "<@UBOT> say: Now");
    bot.answers(&refused, 1).await;
}

#[tokio::test]
async fn a_channel_can_have_settings_of_its_own() {
    let bot = Bot::new().await;
    bot.turn_on(OTHERS).await;
    let bots = bot.alex().json(BOT).await["bot"]["aiConnectionId"].clone();
    bot.choose_model("other-model").await;
    let own = json!({
        "commands": "always", "allowedCommands": [], "workFor": null, "allowFor": [ALEX],
        "code": "read", "dailyTokens": 5_000_000
    });
    let model = json!({ "aiConnectionId": bots, "model": "test-model" });
    let new = json!({ "settings": own, "model": model });
    done(bot.settings(GENERAL, new.clone()).await).await;
    let page = bot.alex().json(BOT).await;
    let channels = &page["bot"]["channels"];
    assert_eq!(channels[0]["chosen"]["settings"], own, "{channels}");
    assert_eq!(channels[0]["chosen"]["model"], "test-model");
    assert_eq!(channels[1]["chosen"]["settings"], Value::Null);

    let steps = "<@UBOT> shell: echo hello\nsay: Done here";
    let asks = bot.slack.write(RILEY, GENERAL, None, steps);
    let free = bot.slack.write(RILEY, OTHERS, None, steps);
    bot.slack
        .wait_for("an answer elsewhere", |slack| {
            (!slack.answers(OTHERS, &free).is_empty()).then_some(())
        })
        .await;
    let question = bot
        .slack
        .wait_for("a question", |slack| {
            let mut posts = slack.posts(GENERAL, &asks).into_iter();
            posts.find(|one| one.to_string().contains("swarm-allow"))
        })
        .await;
    bot.slack.choose(RILEY, GENERAL, &question, "Allow once");
    bot.slack.wait_for_whisper(RILEY, "Only people whom").await;
    // They stay while the channel is off.
    let path = format!("{BOT}/channels/{OTHERS}");
    let kept = json!({ "settings": own, "model": null });
    done(bot.settings(OTHERS, kept).await).await;
    done(bot.alex().delete(&path).await).await;
    bot.turn_on(OTHERS).await;
    let page = bot.alex().json(BOT).await;
    assert_eq!(page["bot"]["channels"][1]["chosen"]["settings"], own);
    // The bot's own settings count again, and there it needs nobody.
    let nothing = json!({ "settings": null, "model": null });
    done(bot.settings(GENERAL, nothing).await).await;
    bot.answers(&asks, 1).await;
    assert!(bot.slack.has("Model: test-model") && bot.slack.has("Model: other-model"));

    for (change, reason) in [
        (
            json!({ "allowedCommands": ["a; b"] }),
            "can't be on the list",
        ),
        (json!({ "workFor": [] }), "at least one person"),
        (
            json!({ "workFor": ["UNOBODY"] }),
            "doesn't know one of these people",
        ),
        (json!({ "dailyTokens": -1 }), "Enter a number of tokens"),
    ] {
        let mut settings = own.clone();
        for (name, value) in change.as_object().unwrap() {
            settings[name] = value.clone();
        }
        let answer = bot
            .settings(GENERAL, json!({ "settings": settings, "model": null }))
            .await;
        let why = refused(answer, StatusCode::UNPROCESSABLE_ENTITY).await;
        assert!(why.contains(reason), "{why}");
    }
    // Without its own connection it doesn't take the bot's model, which could be anywhere.
    let database = &bot.place.home.database;
    let gone = json!({ "settings": null, "model": { "aiConnectionId": bots, "model": "own" } });
    done(bot.settings(OTHERS, gone).await).await;
    let lost = "UPDATE slack_settings SET ai_connection_id = NULL WHERE model = 'own'";
    database.run(lost).await;
    let asks = bot.slack.write(RILEY, OTHERS, None, "<@UBOT> say: Hi");
    let says = "not set up yet";
    bot.slack.wait_for_state(OTHERS, &asks, says).await;
    // Not with someone else's key.
    let model = json!({ "aiConnectionId": bot.place.connection, "model": "test-model" });
    let answer = bot
        .settings(GENERAL, json!({ "settings": null, "model": model }))
        .await;
    refused(answer, StatusCode::UNPROCESSABLE_ENTITY).await;
    let answer = bot.settings("CNOWHERE", new).await;
    refused(answer, StatusCode::NOT_FOUND).await;
}

#[tokio::test]
async fn an_agent_gets_the_files_of_its_thread() {
    let bot = Bot::new().await;
    let early = bot.slack.upload("early.txt", "before the bot");
    let thread = bot
        .slack
        .attach(ALEX, GENERAL, None, "Look at this", &[early]);
    let log = bot.slack.upload("error.log", "PLANTED-IN-LOG");
    let mut elsewhere = log.clone();
    elsewhere["name"] = "elsewhere.txt".into();
    // Nobody but Slack may get the token.
    elsewhere["url_private_download"] = "http://127.0.0.1:9/files/error.log".into();
    let mut linked = log.clone();
    linked["name"] = "linked.txt".into();
    linked["mode"] = "external".into();
    let mut gone = log.clone();
    gone["name"] = "gone.txt".into();
    gone["url_private_download"] = json!(format!(
        "{}/x",
        log["url_private_download"].as_str().unwrap()
    ));
    let text = "<@UBOT> shell: cat .swarm-files/*/*\nsay: Read";
    let broken = bot.slack.upload("broken.txt", "never arrives");
    let second = bot.slack.upload("second.txt", "the second one");
    let files = [log, elsewhere, linked, gone, broken, second];
    bot.slack
        .attach(RILEY, GENERAL, Some(&thread), text, &files);
    assert_eq!(bot.answers(&thread, 1).await, ["Read"]);
    let heard = bot.place.last_question();
    for part in [
        "PLANTED-IN-LOG",
        "before the bot",
        "With the file early.txt.",
        "With the file error.log.",
        "broken.txt, which you don't get: Slack didn't give it",
        "elsewhere.txt, which you don't get: Slack didn't give it",
        "gone.txt, which you don't get: Slack didn't give it",
        "linked.txt, which you don't get: it isn't in Slack itself",
    ] {
        assert!(heard.contains(part), "{part}: {heard}");
    }

    // In the order of the thread, and then of the message.
    let places = ["early.txt", "error.log", "second.txt"]
        .map(|name| heard.find(&format!("/{name}\\n")).expect(name));
    assert!(places.is_sorted(), "{places:?} {heard}");

    let more = bot.slack.upload("more.txt", "SECOND");
    let text = "shell: cat .swarm-files/*/more.txt\nsay: More";
    bot.slack
        .attach(RILEY, GENERAL, Some(&thread), text, &[more]);
    bot.answers(&thread, 2).await;
    assert!(bot.place.last_question().contains("SECOND"));
    let kept = "SELECT coalesce(string_agg(files::text, ''), '') FROM slack_messages";
    let kept = bot.place.home.database.text(kept).await;
    assert!(!kept.contains("error.log"), "{kept}");
}
