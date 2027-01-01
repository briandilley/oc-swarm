//! Owners who read and write in the sessions of their bots, and everyone else, who can't.

use reqwest::Method;

use super::{
    bots::Bot,
    lost_stops::stop_again,
    personal::latest_in,
    shared::Laptop,
    support::{
        keeper::Keeper,
        slack::{ALEX, DIRECT, GENERAL, RILEY},
    },
    *,
};

const FROM_BROWSER: &str = "**Riley wrote on the swarm's web page:**\n\n";
const FROM_OPENCODE: &str = "**Riley wrote from OpenCode:**\n\n";
const OWNER_READS: &str = "My owner can read this conversation, and write in it.";

/// What an owner can do, with what follows the path of a session.
const OPEN: &[(&str, &str, &str)] = &[
    ("GET", "", ""),
    ("GET", "/entries", ""),
    ("POST", "/prompts", r#"{"text":"say: Never"}"#),
    ("POST", "/questions/none", r#"{"answer":"once"}"#),
    ("POST", "/stop", "{}"),
];
/// What nobody can, because the bot's page is there for that, or the thread.
const CLOSED: &[(&str, &str, &str)] = &[
    ("DELETE", "", ""),
    ("GET", "/told", ""),
    ("POST", "/changes", "{}"),
    ("POST", "/clone", "{}"),
    (
        "POST",
        "/ai-connection",
        r#"{"aiConnectionId":"3b6ff0d2-5d3c-4b9e-9f0e-0c9c56e8a111","model":"mine"}"#,
    ),
    ("POST", "/without-asking", r#"{"withoutAsking":true}"#),
];

impl Bot {
    /// Riley is who they are in Slack, by name.
    pub(super) async fn is_known(&self) {
        self.is_rileys().await;
        let name = "UPDATE bots SET owner_account_name = 'Riley'";
        self.place.home.database.run(name).await;
    }

    /// The path of the only session.
    pub(super) async fn session(&self) -> String {
        let all = self.riley().json("/bots/sessions").await;
        let all = all["sessions"].as_array().unwrap().clone();
        assert_eq!(all.len(), 1, "{all:?}");
        format!("/sessions/{}", all[0]["id"].as_str().unwrap())
    }

    pub(super) async fn writes(&self, session: &str, text: &str) {
        let prompt = json!({ "text": text });
        done(
            self.riley()
                .post(&format!("{session}/prompts"), prompt)
                .await,
        )
        .await;
    }

    /// What someone gets for each of these.
    async fn all_missing(&self, by: &Browser, session: &str, routes: &[(&str, &str, &str)]) {
        for (method, below, body) in routes {
            let body = serde_json::from_str(body).unwrap_or(Value::Null);
            let method: Method = method.parse().unwrap();
            let path = format!("{session}{below}");
            let status = by.send(method.clone(), &path, body).await.status();
            assert_eq!(status, StatusCode::NOT_FOUND, "{method} {below}");
        }
    }
}

/// A device whose person has read that it can do this.
async fn approved(bot: &Bot) -> Laptop {
    let laptop = Laptop::new(&bot.place, bot.riley(), "laptop").await;
    let read = "UPDATE sign_ins SET agreed_to = 11 WHERE device = 'laptop'";
    bot.place.home.database.run(read).await;
    laptop
}

#[tokio::test]
async fn an_owner_writes_in_a_thread_from_the_swarm() {
    let bot = Bot::new().await;
    bot.is_known().await;
    let thread = bot.asks("shell: echo kept > notes.txt\nsay: Hello");
    bot.is_done(&thread).await;
    let (riley, alex) = (bot.riley(), &bot.place.home.alex);
    let session = bot.session().await;
    // Apart from their own, so that nothing older takes them for those.
    assert_eq!(riley.json("/sessions").await, json!([]));
    let listed = riley.json("/bots/sessions").await;
    let about = json!({ "id": bot.id(), "name": "Fern", "service": "Slack", "direct": false });
    assert_eq!(listed["sessions"][0]["bot"], about);
    let of_one = format!("/bots/sessions?bot={}", bot.id());
    assert_eq!(riley.json(&of_one).await["sessions"], listed["sessions"]);
    let of_another = format!("/bots/sessions?bot={}", Uuid::new_v4());
    assert_eq!(riley.json(&of_another).await["sessions"], json!([]));
    assert_eq!(alex.json(&of_one).await["sessions"], json!([]));
    assert_eq!(riley.json(&session).await["bot"], about);

    let prompt = json!({
        "id": Uuid::new_v4(), "text": "shell: cat notes.txt\nsay: Again *there*",
    });
    let path = format!("{session}/prompts");
    // The answer may get lost, so it can come twice.
    for _ in 0..2 {
        done(riley.post(&path, prompt.clone()).await).await;
    }
    let all = bot.answers(&thread, 3).await;
    let text = prompt["text"].as_str().unwrap();
    let expected = [
        "Hello".to_owned(),
        format!("{FROM_BROWSER}{text}"),
        "Again *there*".into(),
    ];
    assert_eq!(all, expected);
    bot.is_done(&thread).await;
    let question = bot.place.last_question();
    assert!(question.contains("[Riley wrote]") && question.contains("kept"));

    // One that was approved before knows nothing of them.
    let old = Laptop::new(&bot.place, riley, "old").await;
    let hidden = json!({ "mayUse": false, "hasBots": true, "sessions": [] });
    assert_eq!(old.json("/bots/sessions").await, hidden);
    let said = json!({ "text": "say: Never" });
    let answer = old.post(&path, said.clone()).await;
    assert_eq!(answer.status(), StatusCode::NOT_FOUND);
    let laptop = approved(&bot).await;
    let listed = laptop.json("/bots/sessions").await;
    assert_eq!(listed["sessions"].as_array().unwrap().len(), 1);
    // Only the person, and nothing that the thread can't see.
    let by_agent = json!({ "text": "say: Never", "byAgent": true });
    let answer = laptop.post(&path, by_agent).await;
    assert_eq!(answer.status(), StatusCode::NOT_FOUND);
    let stop = format!("{session}/stop");
    let answer = laptop.post(&stop, json!({ "byAgent": true })).await;
    assert_eq!(answer.status(), StatusCode::NOT_FOUND);
    let with_file = json!({ "text": "say: Never", "files": [Uuid::new_v4()] });
    let answer = laptop.post(&path, with_file).await;
    let reason = refused(answer, StatusCode::UNPROCESSABLE_ENTITY).await;
    assert!(reason.contains("Send them there"), "{reason}");
    let long = json!({ "text": "x".repeat(10_001) });
    let reason = refused(laptop.post(&path, long).await, StatusCode::CONFLICT).await;
    assert!(reason.contains("too long for the thread"), "{reason}");
    let prompt = json!({ "id": Uuid::new_v4(), "text": "say: Third" });
    done(laptop.post(&path, prompt.clone()).await).await;
    let all = bot.answers(&thread, 5).await;
    let expected = [format!("{FROM_OPENCODE}say: Third"), "Third".into()];
    assert_eq!(all[3..], expected);
    bot.is_done(&thread).await;
    let asks = format!("/prompts/{}", prompt["id"].as_str().unwrap());
    let arrived = laptop.json(&asks).await;
    assert_eq!(arrived["sessionId"], super::id(&session));

    // The thread goes on as before.
    bot.slack
        .write(RILEY, GENERAL, Some(&thread), "say: Fourth");
    assert_eq!(bot.answers(&thread, 6).await[5], "Fourth");
    bot.is_done(&thread).await;
    assert_eq!(bot.sessions().await, "1");

    // Nobody else, also no administrator. And nobody has the rest.
    bot.all_missing(alex, &session, OPEN).await;
    bot.all_missing(alex, &session, CLOSED).await;
    bot.all_missing(riley, &session, CLOSED).await;
    let nothing = json!({ "mayUse": true, "hasBots": false, "sessions": [] });
    assert_eq!(alex.json("/bots/sessions").await, nothing);
    let of_alex = Laptop::new(&bot.place, alex, "laptop of alex").await;
    let read = "UPDATE sign_ins SET agreed_to = 11 WHERE device IS NOT NULL";
    bot.place.home.database.run(read).await;
    let answer = of_alex.post(&path, said.clone()).await;
    assert_eq!(answer.status(), StatusCode::NOT_FOUND);
    let answer = of_alex.get(&asks).await;
    assert_eq!(answer.status(), StatusCode::NOT_FOUND);
    let kept = "SELECT coalesce(string_agg(text, ''), '') FROM bot_written";
    assert_eq!(bot.place.home.database.text(kept).await, "");

    // Its limit counts here too.
    bot.change(json!({ "dailyTokens": 1 })).await;
    let reason = refused(riley.post(&path, said).await, StatusCode::CONFLICT).await;
    assert!(reason.contains("used up its tokens for today"), "{reason}");
    assert!(!bot.slack.has("Never"));
}

#[tokio::test]
async fn only_the_owner_hears_that_a_thread_slept() {
    let looks = [("SWARM_TEST_SLEEP_LOOKS", "1")];
    let bot = Bot::unconnected(&looks).await.set_up().await;
    bot.is_known().await;
    let thread = bot.asks("shell: nohup sleep 98765 >/dev/null 2>&1 &\nsay: One");
    bot.answers(&thread, 1).await;
    bot.is_done(&thread).await;
    let session = bot.session().await;
    let falls_asleep = async || {
        bot.place.an_hour_passes().await;
        let asleep =
            "SELECT (asleep_since IS NOT NULL AND reported IS NOT DISTINCT FROM 'stopped')::text
             FROM sandboxes";
        let sleeps = async {
            while bot.place.home.database.text(asleep).await != "true" {
                sleep(Duration::from_millis(200)).await;
            }
        };
        timeout(Duration::from_secs(40), sleeps).await.unwrap();
    };

    // Someone in the thread wakes it up, and then its owner from the swarm.
    for count in [2, 3] {
        falls_asleep().await;
        if count == 2 {
            bot.slack.write(ALEX, GENERAL, Some(&thread), "say: Two");
        } else {
            bot.writes(&session, "say: Three").await;
        }
        let entries = turns(&bot.place, &session, 0, count).await;
        let woke = of(&entries, "woke");
        assert_eq!(woke.len(), count - 1, "{entries:?}");
        let ended = "These ended when it fell asleep: sleep.";
        assert_eq!(woke[0]["ended"], ended);
        // It comes before the prompt, and is no turn of its own.
        let number = |entry: &Value| entry["number"].as_i64().unwrap();
        let prompts = of(&entries, "prompt");
        assert_eq!(prompts.len(), count, "{entries:?}");
        assert!(number(woke[count - 2]) > number(prompts[count - 2]));
        assert!(number(woke[count - 2]) < number(prompts[count - 1]));
        bot.slack
            .wait_for("the end", |slack| {
                let states = slack.states(GENERAL, &thread);
                (states.len() == count && states.iter().all(|one| one.starts_with("Done.")))
                    .then_some(())
            })
            .await;
    }
    // A state and an answer for each turn, what its owner wrote, and nothing else.
    sleep(Duration::from_secs(4)).await;
    let posts = bot.slack.posts(GENERAL, &thread);
    assert_eq!(posts.len(), 7, "{posts:#?}");
    let said = json!(posts).to_string();
    assert!(
        !said.contains("asleep") && !said.contains("98765"),
        "{said}"
    );
}

#[tokio::test]
async fn a_refused_text_of_an_owner_leaves_the_work_with_whoever_asked_for_it() {
    let mut bot = Bot::new().await;
    bot.is_known().await;
    let thread = bot.asks("say: Hello");
    bot.is_done(&thread).await;
    let session = bot.session().await;
    let guest = "UPDATE bot_threads SET let_in_by = 'person', let_in_id = 'UGUEST'";
    bot.place.home.database.run(guest).await;
    let home = &mut bot.place.home;
    home.kill_worker().await;
    home.alex.wait_until_online(&home.host, false).await;
    let said = json!({ "text": "say: Never" });
    let answer = home.riley.post(&format!("{session}/prompts"), said).await;
    let reason = refused(answer, StatusCode::CONFLICT).await;
    assert!(reason.contains("offline"), "{reason}");
    let still = "bot_threads WHERE let_in_by = 'person' AND let_in_id = 'UGUEST'";
    assert_eq!(home.database.count(still).await, "1");
    assert!(!bot.slack.has("Never"));
}

#[tokio::test]
async fn phones_of_an_owner_have_nothing_of_their_bots() {
    let keeper = Keeper::start();
    let socket = keeper.socket();
    let server = [("SWARM_PHONES", &*socket)];
    let bot = Bot::with(&[], &server).await.set_up().await;
    bot.is_known().await;
    let thread = bot.asks("say: Hello");
    bot.is_done(&thread).await;
    let session = bot.session().await;
    let prompt = json!({ "id": Uuid::new_v4(), "text": "say: Again" });
    let path = format!("{session}/prompts");
    done(bot.riley().post(&path, prompt.clone()).await).await;
    bot.answers(&thread, 3).await;

    Phone::added(&bot.place.home.server, bot.riley()).await;
    let riley = person(&bot.place.home.alex, "riley").await;
    let riley: Uuid = id(&riley).parse().unwrap();
    let (status, _) = keeper.ask_server(riley, "GET", "/sessions").await;
    assert_eq!(status, 200);
    let arrived = format!("/prompts/{}", prompt["id"].as_str().unwrap());
    let opened = OPEN.iter().map(|(method, below, body)| {
        let body = serde_json::from_str(body).unwrap_or(Value::Null);
        (*method, format!("{session}{below}"), body)
    });
    let others = ["/bots/sessions".to_owned(), arrived];
    let others = others.map(|path| ("GET", path, Value::Null));
    for (method, path, body) in opened.chain(others) {
        let (status, answer) = keeper.send_server(riley, method, &path, &body).await;
        assert_eq!(status, 404, "{method} {path}: {answer}");
    }
    assert!(!bot.slack.has("Never"));
}

#[tokio::test]
async fn an_owner_answers_and_stops_like_someone_in_the_thread() {
    let bot = Bot::new().await;
    bot.is_known().await;
    bot.change(json!({ "commands": "always" })).await;
    let thread = bot.asks("shell: echo one\nsay: One");
    let asked = async |count: usize| {
        // The thread has it too, and only then a session for sure.
        bot.slack
            .wait_for("a question", |slack| {
                let posts = slack.posts(GENERAL, &thread).into_iter();
                let with = posts.filter(|one| one["blocks"].to_string().contains("Refuse"));
                (with.count() == 1).then_some(())
            })
            .await;
        let session = bot.session().await;
        let enough = |entries: &[Value]| of(entries, "asks").len() == count;
        let entries = until_by(&bot.place, bot.riley(), &session, 0, enough).await;
        let question = of(&entries, "asks")[count - 1].clone();
        (session.clone(), path(&session, &question))
    };
    let (session, question) = asked(1).await;
    let answer = json!({ "answer": "once" });
    done(bot.riley().post(&question, answer.clone()).await).await;
    // Only the first one counts.
    let answer = bot.riley().post(&question, answer).await;
    let reason = refused(answer, StatusCode::CONFLICT).await;
    assert!(reason.contains("already answered"), "{reason}");
    assert_eq!(bot.answers(&thread, 1).await, ["One"]);
    bot.is_done_after_questions(&thread, 1).await;
    let says = |text: &str| {
        let text = text.to_owned();
        move |slack: &support::slack::Slack| slack.has(&text).then_some(())
    };
    bot.slack
        .wait_for("who allowed it", says("Allowed once by <@URILEY>."))
        .await;

    bot.writes(&session, "shell: echo two\nsay: Two").await;
    let (_, question) = asked(2).await;
    let refuse = json!({ "answer": "refuse", "reason": "Not now" });
    done(bot.riley().post(&question, refuse).await).await;
    bot.slack
        .wait_for("who refused it", says("Refused by <@URILEY>."))
        .await;
    bot.is_done_after_questions(&thread, 2).await;
    assert!(bot.place.last_question().contains("Not now"));

    bot.change(json!({ "commands": "never" })).await;
    bot.writes(&session, "shell: sleep 600\nsay: Never").await;
    bot.slack.wait_for_state(GENERAL, &thread, "1 step").await;
    let stop = format!("{session}/stop");
    done(bot.riley().post(&stop, json!({})).await).await;
    let stopped = "Stopped by <@URILEY>. Write here to go on.";
    bot.slack.wait_for_state(GENERAL, &thread, stopped).await;
    // It isn't about what comes later.
    done(bot.riley().post(&stop, json!({})).await).await;
    bot.writes(&session, "say: Back").await;
    bot.slack
        .wait_for("the answer", |slack| {
            let all = slack.answers(GENERAL, &thread);
            (all.last()? == "Back").then_some(())
        })
        .await;
    bot.is_done_after_questions(&thread, 3).await;
}

/// The stop of an owner got lost, and someone went on in the thread before it came again.
#[tokio::test]
async fn a_repeated_stop_leaves_what_the_thread_began_since() {
    let bot = Bot::new().await;
    bot.is_known().await;
    let thread = bot.asks("say: Hello");
    bot.is_done(&thread).await;
    let session = bot.session().await;
    let seen = latest_in(&bot.place, &session).await;
    bot.slack.write(
        RILEY,
        GENERAL,
        Some(&thread),
        "shell: sleep 600\nsay: Never",
    );
    bot.slack.wait_for_state(GENERAL, &thread, "1 step").await;
    assert!(stop_again(bot.riley(), &session, seen).await);
    sleep(Duration::from_secs(2)).await;
    assert!(!bot.slack.has("Stopped by"));
    bot.slack.wait_for_state(GENERAL, &thread, "1 step").await;

    let seen = latest_in(&bot.place, &session).await;
    assert!(!stop_again(bot.riley(), &session, seen).await);
    let stopped = "Stopped by <@URILEY>. Write here to go on.";
    bot.slack.wait_for_state(GENERAL, &thread, stopped).await;
}

#[tokio::test]
async fn an_owner_loses_the_sessions_along_with_the_bot() {
    let bot = Bot::new().await;
    bot.is_known().await;
    let thread = bot.asks("say: Hello");
    bot.is_done(&thread).await;
    let session = bot.session().await;
    let (riley, home) = (bot.riley(), &bot.place.home);
    let alex = &home.alex;
    let none = json!({ "mayUse": true, "hasBots": true, "sessions": [] });
    let rileys = person(alex, "riley").await;
    let stopped = format!("/all-bots/{}/stopped", bot.id());
    let stop = async |on: bool| {
        let on = json!({ "stopped": on });
        done(alex.send(Method::PUT, &stopped, on).await).await;
    };
    for what in ["an administrator", "the permission", "the machine"] {
        // An open page ends too, much sooner than the server looks by itself.
        let page = riley.get(&format!("{session}/entries")).await;
        assert_eq!(page.status(), StatusCode::OK, "{what}");
        let change = async |has: bool| match what {
            "an administrator" => stop(!has).await,
            "the permission" => bot.may_have_bots(has).await,
            _ => set_access(alex, &home.settings, &rileys, has).await,
        };
        change(false).await;
        let ends = timeout(Duration::from_secs(5), page.text()).await;
        assert!(ends.is_ok(), "{what}: the page goes on");
        bot.all_missing(riley, &session, OPEN).await;
        assert_eq!(riley.json("/bots/sessions").await, none, "{what}");
        change(true).await;
        assert_eq!(riley.get(&session).await.status(), StatusCode::OK);
    }
    // Not without knowing who they are in Slack, because nobody could say whose text it is.
    bot.is_owned_by("NULL").await;
    let prompt = json!({ "text": "say: Never" });
    let answer = riley.post(&format!("{session}/prompts"), prompt).await;
    let reason = refused(answer, StatusCode::CONFLICT).await;
    assert!(reason.contains("who you are in Slack"), "{reason}");
    done(riley.delete(&bot.path("")).await).await;
    bot.all_missing(riley, &session, OPEN).await;
    let gone = json!({ "mayUse": true, "hasBots": false, "sessions": [] });
    assert_eq!(riley.json("/bots/sessions").await, gone);
    assert_eq!(home.database.count("bot_written").await, "0");
}

#[tokio::test]
async fn someone_in_a_direct_message_hears_first_that_the_owner_reads_along() {
    let bot = Bot::new().await;
    // The owner is someone else than who writes there.
    let slack = &bot.slack;
    bot.guest("person", RILEY, json!({})).await;
    let name = "UPDATE bots SET owner_account_name = 'Ash'";
    bot.place.home.database.run(name).await;
    let first = slack.write(RILEY, DIRECT, None, "say: Hello");
    slack.wait_for_state(DIRECT, &first, "Done.").await;
    let posts = slack.posts(DIRECT, &first);
    assert_eq!(posts[0]["text"], OWNER_READS);
    // Once is enough.
    let second = slack.write(RILEY, DIRECT, None, "say: Bye");
    slack.wait_for_state(DIRECT, &second, "Done.").await;
    let told = |thread: &str| {
        let states = slack.states(DIRECT, thread).into_iter();
        states.filter(|one| one == OWNER_READS).count()
    };
    assert_eq!((told(&first), told(&second)), (1, 0));

    let all = bot.riley().json("/bots/sessions").await;
    let all = all["sessions"].as_array().unwrap();
    assert_eq!(all.len(), 2);
    assert_eq!(all[0]["bot"]["direct"], true);
    let session = format!("/sessions/{}", all[0]["id"].as_str().unwrap());
    bot.writes(&session, "say: From the owner").await;
    slack
        .wait_for("the answer", |slack| {
            let all = slack.answers(DIRECT, &second);
            let owners = "**Ash wrote on the swarm's web page:**\n\nsay: From the owner";
            (all == ["Bye", owners, "From the owner"]).then_some(())
        })
        .await;

    // Nobody has to tell the owner themselves.
    let other = "DELETE FROM bot_told_of_owner";
    bot.place.home.database.run(other).await;
    bot.is_known().await;
    let own = slack.write(RILEY, DIRECT, None, "say: Mine");
    slack.wait_for_state(DIRECT, &own, "Done.").await;
    assert_eq!(told(&own), 0);
}

#[tokio::test]
async fn an_owner_sees_for_how_many_hours_a_bot_has_worked() {
    let server = [(super::long_work::SETTING, "1")];
    let bot = Bot::with(&[], &server).await.set_up().await;
    bot.is_known().await;
    let (place, riley) = (&bot.place, bot.riley());
    place.asked.hold(true);
    let thread = bot.asks("say: Half |way");
    bot.slack.wait_for_state(GENERAL, &thread, "Working").await;
    let session = bot.session().await;
    being_written(place, &session, "Half ").await;
    let hours = |hours: Value| move |session: &Value| session["workedHours"] == hours;
    let choose = async |hours: Value| {
        let chosen = json!({ "hours": hours });
        done(riley.post("/long-work-hours", chosen).await).await;
    };
    // Four hours are too few for them.
    choose(json!(5)).await;
    place.set_worked(&session, 4 * 3600).await;
    sleep(Duration::from_secs(3)).await;
    assert_eq!(riley.json(&session).await["workedHours"], Value::Null);
    place.set_worked(&session, 5 * 3600 - 2).await;
    riley.wait_for(&session, hours(json!(5))).await;
    let listed = riley.json("/bots/sessions").await;
    assert_eq!(listed["sessions"][0]["workedHours"], 5);
    // Their devices hear of it too, if they may use these sessions and know what those are.
    let with_bots = "/long-work?bots=true";
    let old = Laptop::new(place, riley, "old").await;
    let github = "UPDATE sign_ins SET agreed_to = 10 WHERE device = 'old'";
    place.home.database.run(github).await;
    assert_eq!(old.json(with_bots).await, json!([]));
    let laptop = approved(&bot).await;
    assert_eq!(laptop.json("/long-work").await, json!([]));
    let all = laptop.json(with_bots).await;
    assert_eq!(all.as_array().unwrap().len(), 1, "{all}");
    assert_eq!(all[0]["sessionId"], super::id(&session));
    assert_eq!(all[0]["hours"], 5);
    let about = json!({ "id": bot.id(), "name": "Fern", "service": "Slack", "direct": false });
    assert_eq!(all[0]["bot"], about);
    // Nobody else does, also no administrator.
    let alexs = Laptop::new(place, &place.home.alex, "laptop of alex").await;
    let read = "UPDATE sign_ins SET agreed_to = 11 WHERE device = 'laptop of alex'";
    place.home.database.run(read).await;
    assert_eq!(alexs.json(with_bots).await, json!([]));
    choose(Value::Null).await;
    assert_eq!(laptop.json(with_bots).await, json!([]));
    assert_eq!(riley.json(&session).await["workedHours"], Value::Null);

    // Whoever writes in the thread starts it anew.
    choose(json!(5)).await;
    riley.wait_for(&session, hours(json!(5))).await;
    bot.slack.write(RILEY, GENERAL, Some(&thread), "say: More");
    riley.wait_for(&session, hours(Value::Null)).await;
    place.asked.hold(false);
}

/// OpenCode tries again there. As with sessions of people, only what the agent writes says that it goes on.
#[tokio::test]
async fn an_agent_of_a_bot_that_waits_at_a_limit_counts_nothing() {
    let server = [(super::long_work::SETTING, "1")];
    let bot = Bot::with(&[], &server).await.set_up().await;
    bot.is_known().await;
    let (place, riley) = (&bot.place, bot.riley());
    let laptop = approved(&bot).await;
    place.asked.hold(true);
    place.asked.3.lock().unwrap().push(AT_LIMIT.into());
    bot.asks("limited: Half |way");
    let begins = |all: &Value| all["sessions"][0].is_object();
    riley.wait_for("/bots/sessions", begins).await;
    let session = bot.session().await;
    let is_limited = |all: &[Value]| !of(all, "retry").is_empty();
    until(place, &session, 0, is_limited).await;
    place.home.rests(&session, "a bot at a limit").await;
    // Also if its owner heard of it before.
    let told = "UPDATE session_work SET seconds = 14400, told = 14400, told_at = now()";
    place.home.database.run(told).await;
    let with_bots = "/long-work?bots=true";
    assert_eq!(laptop.json(with_bots).await, json!([]));

    place.asked.3.lock().unwrap().clear();
    being_written(place, &session, "Half ").await;
    place
        .home
        .counts(&session, "a bot's agent that goes on")
        .await;
    let all = laptop.json(with_bots).await;
    assert_eq!(all[0]["sessionId"], super::id(&session), "{all}");
    place.asked.hold(false);
}

/// Riley stops a session that is done already, and its title only comes then. With `note`, as if the stop had ended
/// something after all.
pub(super) async fn stopped_before_its_title(place: &Place, session: &str, note: Option<&str>) {
    let stop = async || {
        let stop = format!("{session}/stop");
        done(place.home.riley.post(&stop, json!({})).await).await;
        if let Some(note) = note {
            let note = json!([{ "text": note }]);
            let id = super::id(session);
            let note = format!("UPDATE bot_threads SET note = '{note}' WHERE session_id = '{id}'");
            place.home.database.run(&note).await;
        }
    };
    stops_before_its_title(place, session, stop).await;
}

/// The title of a session only comes after `stop`. The thread has looked at all of that, and at the end of the stop,
/// once this returns.
async fn stops_before_its_title(place: &Place, session: &str, stop: impl AsyncFnOnce()) {
    let database = &place.home.database;
    let id = super::id(session);
    let has_all = async || {
        let all = format!(
            "SELECT (NOT stopping AND status IS NULL AND posted = (SELECT max(number) FROM session_entries
                 WHERE session_id = '{id}' HAVING bool_or(entry->>'type' = 'title')))::text
             FROM bot_threads JOIN sessions s ON s.id = session_id WHERE s.id = '{id}'"
        );
        let all = format!("SELECT coalesce(({all}), 'false')");
        while database.text(&all).await != "true" {
            sleep(Duration::from_millis(100)).await;
        }
    };
    timeout(Duration::from_secs(30), has_all()).await.unwrap();
    // It can't confirm the stop meanwhile.
    let daemon = place.daemon().await;
    docker(&["pause", &daemon]).await;
    stop().await;
    let title = format!(
        "INSERT INTO session_entries (session_id, number, entry)
         SELECT session_id, max(number) + 1, '{{\"type\":\"title\",\"title\":\"Late\"}}'
         FROM session_entries WHERE session_id = '{id}' GROUP BY session_id"
    );
    database.run(&title).await;
    // Threads are looked at every three seconds.
    sleep(Duration::from_secs(7)).await;
    let stops = format!("SELECT stopping::text FROM sessions WHERE id = '{id}'");
    assert_eq!(database.text(&stops).await, "true");
    docker(&["unpause", &daemon]).await;
    timeout(Duration::from_secs(30), has_all()).await.unwrap();
}

#[tokio::test]
async fn a_thread_hears_only_once_that_its_agent_is_done() {
    let bot = Bot::new().await;
    bot.is_known().await;
    let thread = bot.asks("say: Hello");
    bot.is_done(&thread).await;
    let session = bot.session().await;
    stopped_before_its_title(&bot.place, &session, None).await;
    assert_eq!(bot.slack.states(GENERAL, &thread), ["Done."]);
    // Work that had no message of its own yet.
    let stopped = "Stopped by Riley.";
    stopped_before_its_title(&bot.place, &session, Some(stopped)).await;
    assert_eq!(bot.slack.states(GENERAL, &thread), ["Done.", stopped]);
}

/// Here the bot loses its AI connection.
#[tokio::test]
async fn a_thread_hears_of_a_stop_by_the_swarm_only_if_that_ended_something() {
    for waits in [false, true] {
        let bot = Bot::new().await;
        bot.is_known().await;
        let thread = bot.asks("say: Hello");
        bot.is_done(&thread).await;
        let session = bot.session().await;
        let database = &bot.place.home.database;
        let connection = database.text("SELECT ai_connection_id::text FROM sessions");
        let connection = connection.await;
        let stop = async || {
            // The server heard only after the end of the turn that the agent goes on once this has ended.
            let command = "INSERT INTO session_commands (session_id, id, command, on_purpose)
                 SELECT id, 'sh_1', 'sleep 600', false FROM sessions";
            if waits {
                database.run(command).await;
            }
            let gone = bot.path(&format!("/ai-connections/{connection}"));
            done(bot.riley().delete(&gone).await).await;
            database.run("DELETE FROM session_commands").await;
        };
        stops_before_its_title(&bot.place, &session, stop).await;
        let says = "Stopped. My owner can see why on my page. Write here to go on.";
        let all = if waits {
            &["Done.", says][..]
        } else {
            &["Done."]
        };
        assert_eq!(bot.slack.states(GENERAL, &thread), all, "waits: {waits}");
    }
}
