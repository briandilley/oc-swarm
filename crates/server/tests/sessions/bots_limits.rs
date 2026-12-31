//! What a bot may use in a day, all in all and in a channel, and files that people attach.

use super::{
    bots::Bot,
    support::slack::{ALEX, GENERAL, OTHERS, RILEY},
    *,
};

impl Bot {
    /// Of the channel.
    async fn limit(&self, tokens: Option<i64>) {
        let rights = json!({ "mayAllow": true, "mayMerge": true, "dailyTokens": tokens });
        self.guest("channel", GENERAL, rights).await;
    }

    /// How many tokens the channel used today, once its agents have said so. The bot used the same.
    async fn used(&self) -> i64 {
        let used = async || {
            let page = self.page().await;
            let of_channel = page["guests"][0]["tokens"].as_i64().unwrap();
            (of_channel, page["tokens"].as_i64().unwrap())
        };
        let mut before = used().await;
        loop {
            sleep(Duration::from_secs(2)).await;
            let now = used().await;
            if now == before && now.0 > 0 {
                assert_eq!(now.0, now.1);
                return now.0;
            }
            before = now;
        }
    }

    async fn hears(&self, thread: &str, says: &str) {
        self.slack
            .wait_for(says, |slack| {
                let states = slack.states(GENERAL, thread);
                states.iter().any(|one| one.contains(says)).then_some(())
            })
            .await;
    }
}

#[tokio::test]
async fn a_channel_stops_when_it_used_its_tokens_for_the_day() {
    let mut bot = Bot::new().await;
    let thread = bot.asks("say: One");
    bot.answers(&thread, 1).await;
    bot.is_done(&thread).await;
    let used = bot.used().await;
    let path = format!("/guests/channel/{GENERAL}");
    let answer = bot.put(&path, json!({ "dailyTokens": 0 })).await;
    let reason = refused(answer, StatusCode::UNPROCESSABLE_ENTITY).await;
    assert!(reason.contains("Enter a number of tokens"), "{reason}");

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
    // The thread may also get a warning after that.
    let says = "Stopped, because this channel used up all tokens for today";
    bot.hears(&working, says).await;
    let refused = bot.asks("say: Neither");
    let says = "I can't work on this, because this channel used up all tokens for today";
    bot.slack.wait_for_state(GENERAL, &refused, says).await;
    assert!(!bot.slack.has("*Never") && bot.slack.answers(GENERAL, &working).is_empty());
    // Others still can.
    bot.turn_on(OTHERS).await;
    let other = bot.slack.write(RILEY, OTHERS, None, "<@UBOT> say: Free");
    bot.slack.wait_for_state(OTHERS, &other, "Done.").await;
    bot.remove("channel", OTHERS).await;

    // Deleting a session gives nothing back.
    let used = bot.page().await["guests"][0]["tokens"].clone();
    let pass = "UPDATE sessions SET active_at = active_at - interval '9 days';
        UPDATE bot_threads SET used_at = now() - interval '9 days',
        warned_at = now() - interval '2 days'";
    // The server looks for these when it starts. It may have been at one of them just before.
    for _ in 0..5 {
        bot.place.home.database.run(pass).await;
        bot.place.home.restart_server().await;
        let gone = async {
            while bot.sessions().await != "0" {
                sleep(Duration::from_millis(200)).await;
            }
        };
        if timeout(Duration::from_secs(20), gone).await.is_ok() {
            break;
        }
    }
    assert_eq!(bot.sessions().await, "0");
    assert_eq!(bot.page().await["guests"][0]["tokens"], used);
    bot.slack.wait_until_connected(2).await;

    // The next day.
    let pass = "UPDATE bot_spent SET day = day - 1";
    bot.place.home.database.run(pass).await;
    bot.slack
        .write(RILEY, GENERAL, Some(&refused), "<@UBOT> say: Now");
    bot.answers(&refused, 1).await;
}

#[tokio::test]
async fn a_bot_stops_everywhere_when_it_used_its_tokens_for_the_day() {
    let bot = Bot::new().await;
    bot.turn_on(OTHERS).await;
    let thread = bot.asks("say: One");
    bot.answers(&thread, 1).await;
    bot.is_done(&thread).await;
    let used = bot.used().await;
    let limit = async |tokens: i64| bot.change(json!({ "dailyTokens": tokens })).await;
    limit(used * 100 / 80).await;
    bot.hears(&thread, "I used more than 75% of my").await;
    // Whatever a channel may.
    limit(1).await;
    let other = bot.slack.write(RILEY, OTHERS, None, "<@UBOT> say: Here");
    let says = "I can't work on this, because I used up all tokens for today";
    bot.slack.wait_for_state(OTHERS, &other, says).await;
    // Nothing else changes with a change of something else.
    bot.change(json!({ "commands": "never" })).await;
    assert_eq!(bot.page().await["dailyTokens"], 1);
    bot.change(json!({ "dailyTokens": null })).await;
    bot.slack
        .write(RILEY, OTHERS, Some(&other), "<@UBOT> say: Here");
    bot.slack.wait_for_state(OTHERS, &other, "Done.").await;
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
        "broken.txt, which you don't get: its service didn't give it",
        "elsewhere.txt, which you don't get: its service didn't give it",
        "gone.txt, which you don't get: its service didn't give it",
        "linked.txt, which you don't get: it isn't in the message itself",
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
    let kept = "SELECT coalesce(string_agg(files::text, ''), '') FROM bot_messages";
    let kept = bot.place.home.database.text(kept).await;
    assert!(!kept.contains("error.log"), "{kept}");
}

/// A long thread can have hundreds that Slack doesn't give away any more.
#[tokio::test]
async fn a_message_stops_asking_for_files_that_slack_refuses() {
    let bot = Bot::new().await;
    let real = bot.slack.upload("real.txt", "here");
    let address = real["url_private_download"].as_str().unwrap();
    let deleted = (0..30).map(|number| {
        let mut file = real.clone();
        file["name"] = format!("deleted-{number}.txt").into();
        file["url_private_download"] = address.replace("real", &format!("deleted-{number}")).into();
        file
    });
    let deleted: Vec<Value> = deleted.collect();
    let text = "<@UBOT> say: Read";
    let thread = bot.slack.attach(RILEY, GENERAL, None, text, &deleted);
    assert_eq!(bot.answers(&thread, 1).await, ["Read"]);
    assert_eq!(bot.slack.asked_for_files(), 20);
    // The agent hears of the others too.
    let heard = bot.place.last_question();
    assert!(
        heard.contains("deleted-29.txt, which you don't get"),
        "{heard}"
    );
}
