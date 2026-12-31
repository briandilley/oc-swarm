//! The bot in Slack, from a message to the answer. Everything is real except for Slack and the AI
//! service.

use reqwest::Method;

use super::{
    support::slack::{
        self, ALEX, APP_TOKEN, BOT_TOKEN, GENERAL, GUEST, OTHER_TOKEN, OTHERS, PERSONS_TOKEN,
        RILEY, Slack,
    },
    *,
};

pub(super) const BOT: &str = "/slack-bot";
const DONE: &str = "Done.";
/// Docker can't keep sandboxes apart with it everywhere, and nothing starts there anyway.
const NORMAL: &str = "UPDATE machines SET network = 'normal'";

pub(super) struct Bot {
    pub(super) place: Place,
    pub(super) slack: Slack,
}

impl Bot {
    /// Set up by an administrator, and turned on in one channel.
    pub(super) async fn new() -> Self {
        Self::unconnected(&[]).await.set_up().await
    }

    async fn set_up(self) -> Self {
        self.connect().await;
        self.choose().await;
        self.turn_on(GENERAL).await;
        self
    }

    pub(super) async fn unconnected(server: &[(&str, &str)]) -> Self {
        Self::with(&[], server).await
    }

    /// With more settings for the worker, and for the server.
    async fn with(worker: &[(&str, &str)], server: &[(&str, &str)]) -> Self {
        let slack = Slack::start().await;
        let address = slack.address.clone();
        let server = [&[(slack::SETTING, &*address)], server].concat();
        let place = Place::with_both("", worker, &server).await;
        place.allow(&["model.test"]).await;
        Self { place, slack }
    }

    pub(super) fn alex(&self) -> &Browser {
        &self.place.home.alex
    }

    pub(super) async fn connect(&self) {
        let tokens = json!({ "appToken": APP_TOKEN, "botToken": BOT_TOKEN });
        done(self.alex().post(BOT, tokens).await).await;
        self.slack.wait_until_connected(1).await;
    }

    pub(super) async fn choose(&self) {
        let machine = json!({ "machineId": id(&self.place.home.machine) });
        done(self.put("machine", machine).await).await;
        self.choose_model("test-model").await;
    }

    pub(super) async fn choose_model(&self, model: &str) {
        let new = json!({
            "name": model, "provider": "compatible", "address": "https://model.test/v1",
            "key": KEY
        });
        let connections = format!("{BOT}/ai-connections");
        let added = done(self.alex().post(&connections, new).await).await;
        // The stand-in has no certificate.
        let change = "UPDATE ai_connections SET address = 'http://model.test/v1'
             WHERE address IS NOT NULL";
        self.place.home.database.run(change).await;
        let chosen = json!({ "aiConnectionId": added["id"], "model": model });
        done(self.put("model", chosen).await).await;
    }

    pub(super) async fn put(&self, what: &str, body: Value) -> reqwest::Response {
        let path = format!("{BOT}/{what}");
        self.alex().send(Method::PUT, &path, body).await
    }

    pub(super) async fn turn_on(&self, channel: &str) {
        let path = format!("{BOT}/channels/{channel}");
        done(self.alex().put(&path).await).await;
    }

    /// Riley mentions the bot in a new thread.
    pub(super) fn asks(&self, text: &str) -> String {
        self.slack
            .write(RILEY, GENERAL, None, &format!("<@UBOT> {text}"))
    }

    pub(super) async fn is_done(&self, thread: &str) {
        self.slack.wait_for_state(GENERAL, thread, DONE).await;
    }

    pub(super) async fn answers(&self, thread: &str, count: usize) -> Vec<String> {
        self.slack
            .wait_for("an answer", |slack| {
                let all = slack.answers(GENERAL, thread);
                (all.len() >= count).then_some(all)
            })
            .await
    }

    async fn sessions(&self) -> String {
        let of_bot = "sessions WHERE owner_id = (SELECT user_id FROM slack_bot)";
        self.place.home.database.count(of_bot).await
    }
}

#[tokio::test]
async fn a_thread_gets_an_agent_that_answers_and_goes_on() {
    let bot = Bot::new().await;
    // Nobody has to allow the command.
    let thread = bot.asks("please\nshell: echo from-slack > notes.txt\nsay: Hello *there*");
    let first = bot.answers(&thread, 1).await;
    assert_eq!(first, ["Hello *there*"]);
    bot.is_done(&thread).await;
    let posts = bot.slack.posts(GENERAL, &thread);
    assert_eq!(posts.len(), 2, "{posts:#?}");
    // The state comes first, and has no button any more.
    assert_eq!(posts[0]["blocks"].as_array().unwrap().len(), 1);
    assert_eq!(
        posts[1]["blocks"][1]["elements"][0]["text"],
        "Model: test-model"
    );
    let question = bot.place.last_question();
    assert!(question.contains("[RILEY wrote]"), "{question}");
    assert!(
        question.contains("#general") && !question.contains("UBOT"),
        "{question}"
    );

    // A reply needs no mention, and has the same files. Slack may say it twice.
    let reply = "shell: cat notes.txt\nsay: Again";
    let reply = bot.slack.write(ALEX, GENERAL, Some(&thread), reply);
    bot.slack.tell(GENERAL, &reply);
    assert_eq!(bot.answers(&thread, 2).await[1], "Again");
    bot.is_done(&thread).await;
    let question = bot.place.last_question();
    assert!(question.contains("from-slack") && question.contains("[ALEX wrote]"));
    assert_eq!(bot.sessions().await, "1");

    // Others in the channel talk among themselves.
    let talk = bot
        .slack
        .write(RILEY, GENERAL, None, "say: Not for the bot");
    bot.slack.write(ALEX, GENERAL, Some(&talk), "say: Neither");
    // In the middle of a thread, it reads what came before.
    bot.slack
        .write(ALEX, GENERAL, Some(&talk), "<@UBOT> say: Now it is");
    assert_eq!(bot.answers(&talk, 1).await, ["Not for the bot"]);
    bot.is_done(&talk).await;
    let question = bot.place.last_question();
    let position = |text: &str| question.find(text).unwrap_or_else(|| panic!("no {text}"));
    assert!(position("Not for the bot") < position("Neither"));
    assert!(position("Neither") < position("Now it is"));
    assert_eq!(bot.sessions().await, "2");

    // Slack heard of each, and nothing was said twice.
    sleep(Duration::from_secs(4)).await;
    assert_eq!(bot.slack.answers(GENERAL, &thread).len(), 2);
    assert_eq!(bot.slack.acknowledged(), 6);
    let kept = "SELECT coalesce(string_agg(text, ''), '') FROM slack_messages";
    assert_eq!(bot.place.home.database.text(kept).await, "");
    // Only the owner sees sessions, and that is nobody.
    assert_eq!(bot.alex().json("/sessions").await, json!([]));
}

#[tokio::test]
async fn an_administrator_sets_it_up_and_removes_it() {
    let bot = Bot::unconnected(&[]).await;
    let (alex, home) = (bot.alex(), &bot.place.home);
    let page = alex.json(BOT).await;
    assert_eq!(page["bot"], Value::Null);
    assert_eq!(page["manifest"]["settings"]["socket_mode_enabled"], true);
    assert_eq!(home.riley.get(BOT).await.status(), StatusCode::FORBIDDEN);
    for (app, token, reason) in [
        ("", BOT_TOKEN, "Enter the app-level token"),
        (APP_TOKEN, "", "Enter the bot token"),
        (BOT_TOKEN, BOT_TOKEN, "isn't the app-level token"),
        ("xapp-wrong", BOT_TOKEN, "doesn't accept this token"),
        (APP_TOKEN, "xoxb-wrong", "doesn't accept this token"),
        (APP_TOKEN, PERSONS_TOKEN, "token of a person"),
    ] {
        let tokens = json!({ "appToken": app, "botToken": token });
        let answer = alex.post(BOT, tokens).await;
        let status = answer.status();
        assert!(status.is_client_error(), "{app} {token}");
        assert!(refused(answer, status).await.contains(reason), "{reason}");
    }
    assert_eq!(home.database.count("users WHERE bot").await, "0");
    bot.connect().await;
    let connected = |page: &Value| page["bot"]["state"]["connected"] == true;
    alex.wait_for(BOT, connected).await;
    let answer = alex.patch(BOT, json!({ "botToken": OTHER_TOKEN })).await;
    let reason = refused(answer, StatusCode::UNPROCESSABLE_ENTITY).await;
    assert!(reason.contains("another Slack workspace"), "{reason}");

    // Not where an agent could reach the network of the host.
    let machine = json!({ "machineId": id(&home.machine) });
    home.database.run(NORMAL).await;
    let answer = bot.put("machine", machine).await;
    let reason = refused(answer, StatusCode::UNPROCESSABLE_ENTITY).await;
    assert!(reason.contains("your own network"), "{reason}");
    let thread = bot.asks("say: Hello");
    bot.slack
        .wait_for_state(GENERAL, &thread, "not turned on")
        .await;
    bot.place.allow(&["model.test"]).await;
    bot.turn_on(GENERAL).await;
    let thread = bot.asks("say: Hello");
    bot.slack
        .wait_for_state(GENERAL, &thread, "not set up yet")
        .await;
    // Nobody can lend it theirs.
    let rileys = json!({ "aiConnectionId": bot.place.connection, "model": "test-model" });
    let answer = bot.put("model", rileys).await;
    assert_eq!(answer.status(), StatusCode::NOT_FOUND);
    bot.choose().await;
    // The thread has no agent yet, so only a mention is for the bot.
    bot.slack
        .write(RILEY, GENERAL, Some(&thread), "<@UBOT> say: Now");
    bot.answers(&thread, 1).await;
    bot.is_done(&thread).await;
    // It was chosen before, and isn't safe any more.
    home.database.run(NORMAL).await;
    let unsafe_now = bot.asks("say: Hello");
    let says = "could reach your own network";
    bot.slack.wait_for_state(GENERAL, &unsafe_now, says).await;
    bot.place.allow(&["model.test"]).await;

    let page = alex.json(BOT).await;
    assert_eq!(page["bot"]["channels"][0]["name"], "general");
    let channels = alex.json(&format!("{BOT}/channels")).await;
    assert_eq!(channels[0]["on"], true);
    assert_eq!(channels[1]["on"], false);
    // It is no person, and nobody can become it.
    let people = alex.json("/people").await.to_string();
    assert!(!people.contains("Slack bot"), "{people}");
    let user = page["bot"]["userId"].as_str().unwrap();
    let link = format!("/people/{user}/link");
    assert_eq!(
        alex.post(&link, Value::Null).await.status(),
        StatusCode::NOT_FOUND
    );
    let shown = [page.to_string(), channels.to_string(), home.server.log()].concat();
    for secret in [APP_TOKEN, BOT_TOKEN, KEY] {
        assert!(!shown.contains(secret), "{secret}");
    }

    let working = bot.asks("shell: sleep 600\nsay: Never");
    bot.slack.wait_for_state(GENERAL, &working, "Working").await;
    done(alex.delete(BOT).await).await;
    let says = "an administrator removed the bot";
    bot.slack.wait_for_state(GENERAL, &working, says).await;
    assert_eq!(alex.json(BOT).await["bot"], Value::Null);
    for table in [
        "users WHERE bot",
        "slack_threads",
        "slack_messages",
        "slack_channels",
        "slack_settings",
    ] {
        assert_eq!(home.database.count(table).await, "0", "{table}");
    }
    let log = audit(alex).await;
    let log = format!("{log:?}");
    for action in [
        "Connected the Slack bot",
        "Changed the Slack bot",
        "Turned on the Slack bot in a channel",
        "Removed the Slack bot",
    ] {
        assert!(log.contains(action), "{action} {log}");
    }
    assert!(!log.contains("Never"), "{log}");
}

#[tokio::test]
async fn everyone_in_the_channel_can_stop_its_agent() {
    let bot = Bot::new().await;
    let thread = bot.asks("shell: sleep 600\nsay: Never");
    let working = bot.slack.wait_for_state(GENERAL, &thread, "1 step").await;
    // From elsewhere, it doesn't count.
    let button = &working["blocks"][1]["elements"][0];
    bot.slack.press_as(ALEX, OTHERS, button);
    sleep(Duration::from_secs(2)).await;
    assert!(!bot.slack.has("Stopped"));
    bot.slack.press(ALEX, GENERAL, &working);
    let says = "Stopped by <@UALEX>";
    let stopped = bot.slack.wait_for_state(GENERAL, &thread, says).await;
    assert_eq!(stopped["blocks"].as_array().unwrap().len(), 1);
    assert_eq!(bot.slack.answers(GENERAL, &thread), [""; 0]);
    // It goes on in the same sandbox.
    bot.slack.write(RILEY, GENERAL, Some(&thread), "say: Back");
    assert_eq!(bot.answers(&thread, 1).await, ["Back"]);
    bot.is_done(&thread).await;
    assert_eq!(bot.sessions().await, "1");
}

#[tokio::test]
async fn it_leaves_where_a_guest_or_another_workspace_comes_in() {
    let bot = Bot::new().await;
    let slack = &bot.slack;
    let thread = bot.asks("shell: sleep 600\nsay: Never");
    slack.wait_for_state(GENERAL, &thread, "1 step").await;
    slack.join(GUEST, GENERAL);
    slack
        .wait_for_state(GENERAL, &thread, "Stopped. This channel has guests")
        .await;
    slack.write(GUEST, GENERAL, Some(&thread), "say: For me");
    slack
        .wait_for_state(GENERAL, &thread, "can't work here")
        .await;
    let other = format!("{BOT}/channels/{OTHERS}");
    slack.join(GUEST, OTHERS);
    let reason = refused(
        bot.alex().put(&other).await,
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
    assert!(reason.contains("guests"), "{reason}");
    slack.leave(GUEST, GENERAL);
    slack.write(RILEY, GENERAL, Some(&thread), "say: Back");
    assert_eq!(bot.answers(&thread, 1).await, ["Back"]);
    bot.is_done(&thread).await;

    slack.write(
        RILEY,
        GENERAL,
        Some(&thread),
        "shell: sleep 600\nsay: Never",
    );
    slack.wait_for_state(GENERAL, &thread, "1 step").await;
    slack.share(GENERAL);
    slack.happens(json!({ "type": "channel_shared", "channel": GENERAL }));
    slack
        .wait_for_state(GENERAL, &thread, "shared with others")
        .await;

    // Where it is turned off, it only says so if someone asks it.
    let path = format!("{BOT}/channels/{GENERAL}");
    done(bot.alex().delete(&path).await).await;
    let before = slack.posts(GENERAL, &thread).len();
    slack.write(RILEY, GENERAL, Some(&thread), "say: Just talking");
    sleep(Duration::from_secs(3)).await;
    assert_eq!(slack.posts(GENERAL, &thread).len(), before);
    slack.write(RILEY, GENERAL, Some(&thread), "<@UBOT> say: Hello");
    slack
        .wait_for_state(GENERAL, &thread, "not turned on")
        .await;
}

#[tokio::test]
async fn nothing_gets_lost_or_said_twice_when_a_connection_ends() {
    let mut bot = Bot::new().await;
    let thread = bot.asks("say: One");
    bot.answers(&thread, 1).await;
    // Until then, the next message belongs to the same work.
    bot.is_done(&thread).await;
    bot.slack.renew().await;
    bot.slack.write(RILEY, GENERAL, Some(&thread), "say: Two");
    bot.answers(&thread, 2).await;
    // Slack may be too busy for the answer.
    bot.is_done(&thread).await;
    bot.slack.be_busy(1);
    bot.slack.write(RILEY, GENERAL, Some(&thread), "say: Three");
    bot.answers(&thread, 3).await;
    bot.is_done(&thread).await;

    bot.slack
        .write(RILEY, GENERAL, Some(&thread), "shell: sleep 8\nsay: Four");
    bot.slack.wait_for_state(GENERAL, &thread, "1 step").await;
    let opened = bot.slack.opened();
    bot.place.home.restart_server().await;
    bot.slack.wait_until_connected(opened + 1).await;
    bot.answers(&thread, 4).await;
    bot.is_done(&thread).await;
    sleep(Duration::from_secs(4)).await;
    let all = bot.slack.answers(GENERAL, &thread);
    assert_eq!(all, ["One", "Two", "Three", "Four"]);
    let states = bot.slack.states(GENERAL, &thread);
    assert_eq!(states, [DONE; 4]);
}

#[tokio::test]
async fn a_thread_that_nobody_uses_sleeps_and_then_loses_its_files() {
    let mut bot = Bot::unconnected(&[("SWARM_TEST_SLEEP_LOOKS", "1")]).await;
    bot.connect().await;
    bot.choose().await;
    bot.turn_on(GENERAL).await;
    let thread = bot.asks("shell: echo kept > notes.txt\nsay: One");
    bot.answers(&thread, 1).await;
    bot.is_done(&thread).await;
    let database = &bot.place.home.database;
    bot.place.an_hour_passes().await;
    let asleep = "SELECT (asleep_since IS NOT NULL)::text FROM sandboxes";
    let sleeps = async {
        while database.text(asleep).await != "true" {
            sleep(Duration::from_millis(200)).await;
        }
    };
    timeout(Duration::from_secs(40), sleeps).await.unwrap();
    let text = "shell: cat notes.txt\nsay: Two";
    bot.slack.write(RILEY, GENERAL, Some(&thread), text);
    bot.answers(&thread, 2).await;
    bot.is_done(&thread).await;
    assert!(bot.place.last_question().contains("kept"));

    // The warning comes once, and a day later the files go.
    let pass = "UPDATE sessions SET active_at = active_at - interval '6 days';
        UPDATE slack_threads SET used_at = used_at - interval '6 days'";
    database.run(pass).await;
    bot.place.home.restart_server().await;
    bot.slack.wait_for_state(GENERAL, &thread, "in a day").await;
    assert_eq!(bot.sessions().await, "1");
    let pass = "UPDATE slack_threads SET warned_at = warned_at - interval '1 day'";
    bot.place.home.database.run(pass).await;
    let opened = bot.slack.opened();
    bot.place.home.restart_server().await;
    let gone = async {
        while bot.sessions().await != "0" {
            sleep(Duration::from_millis(200)).await;
        }
    };
    timeout(Duration::from_secs(40), gone).await.unwrap();
    bot.slack.wait_until_connected(opened + 1).await;

    // Whoever writes again gets an agent that reads the thread, and knows that its files are gone.
    bot.slack.write(RILEY, GENERAL, Some(&thread), "say: Three");
    bot.answers(&thread, 3).await;
    bot.is_done(&thread).await;
    let question = bot.place.last_question();
    assert!(question.contains("your files from then are deleted"));
    assert!(question.contains("[You answered]") && !question.contains("in a day"));
}

#[tokio::test]
async fn another_model_counts_for_threads_that_go_on() {
    let bot = Bot::new().await;
    let thread = bot.asks("say: One");
    bot.answers(&thread, 1).await;
    bot.is_done(&thread).await;
    bot.choose_model("other-model").await;
    let one = bot.alex().json(&format!("{BOT}/ai-connections")).await;
    let names = one["own"].as_array().unwrap().iter();
    let old = names
        .clone()
        .find(|one| one["name"] == "test-model")
        .unwrap();
    let old = format!("{BOT}/ai-connections/{}", old["id"].as_str().unwrap());
    done(bot.alex().delete(&old).await).await;
    bot.slack.write(RILEY, GENERAL, Some(&thread), "say: Two");
    bot.answers(&thread, 2).await;
    bot.is_done(&thread).await;
    let last = bot.slack.posts(GENERAL, &thread).pop().unwrap();
    assert_eq!(
        last["blocks"][1]["elements"][0]["text"],
        "Model: other-model"
    );
    // An error of the service is said too.
    bot.slack
        .write(RILEY, GENERAL, Some(&thread), "reject: Too &lt;big&gt;");
    let says = "Too &lt;big&gt;";
    bot.slack.wait_for_state(GENERAL, &thread, says).await;
}

#[tokio::test]
async fn what_happens_while_slack_is_slow_counts_too() {
    let bot = Bot::new().await;
    let slack = &bot.slack;
    // The second message comes before the thread has an agent.
    slack.hold(Some("chat.postMessage"));
    let thread = bot.asks("say: One");
    slack.write(RILEY, GENERAL, Some(&thread), "say: Two");
    sleep(Duration::from_secs(1)).await;
    slack.hold(None);
    // The agent may read both at once.
    let answered = |slack: &Slack| slack.answers(GENERAL, &thread).contains(&"Two".into());
    slack
        .wait_for("an answer", |slack| answered(slack).then_some(()))
        .await;
    bot.is_done(&thread).await;
    assert!(bot.place.last_question().contains("say: One"));
    assert_eq!(bot.sessions().await, "1");

    // A guest joins, and then an administrator turns it off, both after the bot looked.
    slack.hold(Some("chat.postMessage"));
    let thread = bot.asks("shell: sleep 600\nsay: Never");
    sleep(Duration::from_secs(1)).await;
    slack.join(GUEST, GENERAL);
    sleep(Duration::from_secs(1)).await;
    slack.hold(None);
    slack.wait_for_state(GENERAL, &thread, "has guests").await;
    slack.leave(GUEST, GENERAL);
    slack.hold(Some("chat.postMessage"));
    let thread = bot.asks("shell: sleep 600\nsay: Never");
    sleep(Duration::from_secs(1)).await;
    let path = format!("{BOT}/channels/{GENERAL}");
    done(bot.alex().delete(&path).await).await;
    slack.hold(None);
    let says = "turned the bot off";
    slack.wait_for_state(GENERAL, &thread, says).await;
    assert_eq!(slack.answers(GENERAL, &thread), [""; 0]);

    // One stuck thread doesn't hold up another channel's.
    slack.crowd(OTHERS);
    bot.turn_on(OTHERS).await;
    slack.join(GUEST, OTHERS);
    let thread = slack.write(RILEY, OTHERS, None, "<@UBOT> say: Hello");
    slack.wait_for_state(OTHERS, &thread, "has guests").await;
}

#[tokio::test]
async fn answers_wait_while_slack_refuses_the_token() {
    let bot = Bot::new().await;
    let thread = bot.asks("shell: sleep 5\nsay: Kept");
    bot.slack.wait_for_state(GENERAL, &thread, "1 step").await;
    bot.slack.revoke(true);
    let has_problem = |page: &Value| {
        let problem = page["bot"]["state"]["problem"].as_str();
        problem.is_some_and(|problem| problem.contains("Bot token"))
    };
    bot.alex().wait_for(BOT, has_problem).await;
    assert_eq!(bot.slack.answers(GENERAL, &thread), [""; 0]);
    bot.slack.revoke(false);
    let token = json!({ "botToken": BOT_TOKEN });
    done(bot.alex().patch(BOT, token).await).await;
    assert_eq!(bot.answers(&thread, 1).await, ["Kept"]);
    bot.is_done(&thread).await;
}

#[tokio::test]
async fn sessions_that_no_thread_has_go_and_a_restore_leaves_channels_to_turn_off() {
    let mut bot = Bot::new().await;
    let thread = bot.asks("say: One");
    bot.answers(&thread, 1).await;
    bot.is_done(&thread).await;
    // Like one that a host brought back.
    bot.place
        .home
        .database
        .run("DELETE FROM slack_threads")
        .await;
    bot.place.home.restart_server().await;
    let gone = async {
        while bot.sessions().await != "0" {
            sleep(Duration::from_millis(200)).await;
        }
    };
    timeout(Duration::from_secs(40), gone).await.unwrap();

    let home = &mut bot.place.home;
    home.server.process.kill().await.unwrap();
    home.database.finish_restore().await;
    home.start_server_again().await;
    let alex = bot.alex();
    done(alex.sign_in("alex", PASSWORD).await).await;
    let path = format!("{BOT}/channels/{GENERAL}");
    let refused_on = alex.put(&path).await.status();
    assert!(refused_on.is_client_error(), "{refused_on}");
    done(alex.delete(&path).await).await;
    assert_eq!(alex.json(BOT).await["bot"]["channels"], json!([]));
}

impl Bot {
    async fn ask_before(&self, commands: &str, allowed: &[&str]) {
        let rules = json!({ "commands": commands, "allowedCommands": allowed });
        done(self.put("commands", rules).await).await;
    }

    /// The question that waits in a thread, about this command.
    async fn question(&self, thread: &str, command: &str) -> Value {
        let what = format!("a question about {command}");
        self.slack
            .wait_for(&what, |slack| {
                let posts = slack.posts(GENERAL, thread).into_iter();
                let mut asks = posts.filter(|one| one["blocks"].to_string().contains("Refuse"));
                asks.find(|one| shown(one) == command)
            })
            .await
    }

    /// Waits until a message says this instead.
    async fn becomes(&self, message: &Value, says: &str) -> Value {
        let at = message["ts"].as_str().unwrap();
        let thread = message["thread_ts"].as_str().unwrap();
        self.slack
            .wait_for(says, |slack| {
                let posts = slack.posts(GENERAL, thread).into_iter();
                let mut same = posts.filter(|one| one["ts"] == at);
                same.find(|one| one["text"] == says)
            })
            .await
    }

    async fn is_over(&self, thread: &str) {
        self.slack
            .wait_for(DONE, |slack| {
                let states = slack.states(GENERAL, thread);
                states.iter().any(|one| one == DONE).then_some(())
            })
            .await;
    }
}

/// What a question is about, exactly as people see it.
fn shown(question: &Value) -> &str {
    question["blocks"][1]["elements"][0]["elements"][0]["text"]
        .as_str()
        .unwrap()
}

#[tokio::test]
async fn people_in_the_thread_allow_commands_if_an_administrator_wants_that() {
    let mut bot = Bot::new().await;
    bot.ask_before("always", &[]).await;
    let thread = bot.asks("shell: echo ``` &lt;!channel&gt; &gt; one.txt\nsay: One");
    let command = "echo ``` <!channel> > one.txt";
    let question = bot.question(&thread, command).await;
    // The message about the work says so too.
    let waits = |slack: &Slack| {
        let states = slack.states(GENERAL, &thread);
        states[0].contains("until someone answers").then_some(())
    };
    bot.slack.wait_for("that it waits", waits).await;
    // It still waits after a restart, and isn't asked again.
    let opened = bot.slack.opened();
    bot.place.home.restart_server().await;
    bot.slack.wait_until_connected(opened + 1).await;
    // From elsewhere, it doesn't count.
    let button = question["blocks"].as_array().unwrap().last().unwrap()["elements"][0].clone();
    bot.slack.press_as(RILEY, OTHERS, &button);
    sleep(Duration::from_secs(1)).await;
    bot.slack.choose(ALEX, GENERAL, &question, "Allow once");
    let ended = bot.becomes(&question, "Allowed once by <@UALEX>.").await;
    // Someone may still have the buttons on their screen.
    bot.slack.choose(RILEY, GENERAL, &question, "Refuse");
    assert_eq!(shown(&ended), command);
    assert_eq!(ended["blocks"].as_array().unwrap().len(), 2);
    assert_eq!(bot.answers(&thread, 1).await, ["One"]);
    bot.is_over(&thread).await;
    assert_eq!(bot.slack.posts(GENERAL, &thread).len(), 3);

    // Once for the whole thread.
    let again = "shell: touch two.txt\nsay: Two";
    bot.slack.write(RILEY, GENERAL, Some(&thread), again);
    let question = bot.question(&thread, "touch two.txt").await;
    bot.slack
        .choose(RILEY, GENERAL, &question, "Allow for this thread");
    let says = "Allowed for this thread by <@URILEY>.";
    bot.becomes(&question, says).await;
    bot.answers(&thread, 2).await;
    let again = "shell: touch three.txt\nsay: Three";
    bot.slack.write(RILEY, GENERAL, Some(&thread), again);
    bot.answers(&thread, 3).await;
    assert!(!bot.slack.has("three.txt\",\"type"));

    // A refusal doesn't end the work.
    let again = "shell: rm one.txt\nsay: Four";
    bot.slack.write(RILEY, GENERAL, Some(&thread), again);
    let question = bot.question(&thread, "rm one.txt").await;
    bot.slack.choose(ALEX, GENERAL, &question, "Refuse");
    bot.becomes(&question, "Refused by <@UALEX>.").await;
    bot.answers(&thread, 4).await;
    let heard = bot.place.last_question();
    assert!(heard.contains("Someone in the Slack thread refused this"));

    // Nobody answers for a day, or someone stops it.
    let again = "shell: rm two.txt\nsay: Five";
    bot.slack.write(RILEY, GENERAL, Some(&thread), again);
    let question = bot.question(&thread, "rm two.txt").await;
    let pass = "UPDATE session_questions SET asked_at = asked_at - interval '1 day'";
    bot.place.home.database.run(pass).await;
    let over = "This doesn't wait for an answer any more.";
    bot.becomes(&question, over).await;
    bot.answers(&thread, 5).await;
    let again = "shell: rm three.txt\nsay: Never";
    bot.slack.write(RILEY, GENERAL, Some(&thread), again);
    let question = bot.question(&thread, "rm three.txt").await;
    let path = format!("{BOT}/channels/{GENERAL}");
    done(bot.alex().delete(&path).await).await;
    bot.becomes(&question, over).await;
    bot.slack.choose(ALEX, GENERAL, &question, "Allow once");
    sleep(Duration::from_secs(2)).await;
    assert_eq!(bot.slack.answers(GENERAL, &thread).len(), 5);
    let left = bot.place.home.database.count("slack_questions").await;
    assert_eq!(left, "0");
}

#[tokio::test]
async fn commands_on_the_list_need_nobody_and_longer_ones_nobody_can_allow() {
    let bot = Bot::new().await;
    for wrong in ["echo; rm", "echo $HOME", "echo \u{202e}"] {
        let rules = json!({ "commands": "listed", "allowedCommands": [wrong] });
        let answer = bot.put("commands", rules).await;
        let reason = refused(answer, StatusCode::UNPROCESSABLE_ENTITY).await;
        assert!(reason.contains("can't be on the list"), "{reason}");
    }
    bot.ask_before("listed", &[" echo ", "echo", ""]).await;
    let page = bot.alex().json(BOT).await;
    assert_eq!(page["bot"]["commands"], "listed");
    assert_eq!(page["bot"]["allowedCommands"], json!(["echo"]));
    let thread = bot.asks("shell: echo free\nsay: One");
    assert_eq!(bot.answers(&thread, 1).await, ["One"]);
    bot.is_done(&thread).await;
    let long = "x".repeat(3_000);
    let text = format!("shell: ls {long}\nsay: Two");
    bot.slack.write(RILEY, GENERAL, Some(&thread), &text);
    bot.answers(&thread, 2).await;
    assert!(bot.place.last_question().contains("too long for a person"));
    bot.is_done(&thread).await;
    let text = "shell: echo free; ls\nsay: Three";
    bot.slack.write(RILEY, GENERAL, Some(&thread), text);
    // What waits goes on once nobody has to allow it.
    let question = bot.question(&thread, "echo free; ls").await;
    bot.ask_before("never", &[]).await;
    bot.answers(&thread, 3).await;
    let says = "Allowed, by the settings of the bot or an earlier answer.";
    bot.becomes(&question, says).await;
    // Too late, so it isn't Riley who decided.
    bot.slack.choose(RILEY, GENERAL, &question, "Refuse");
    let over = "This doesn't wait for an answer any more.";
    bot.slack.wait_for_whisper(RILEY, over).await;
}

#[tokio::test]
async fn an_administrator_chooses_who_gives_it_work_and_who_allows_commands() {
    let bot = Bot::new().await;
    let people = bot.alex().json(&format!("{BOT}/people")).await;
    let names = json!([{ "id": ALEX, "name": "ALEX" }, { "id": RILEY, "name": "RILEY" }]);
    assert_eq!(people, names);
    for (wrong, says) in [
        (json!([]), "at least one"),
        (json!(["UNOBODY"]), "doesn't know"),
        (json!([GUEST]), "doesn't know"),
    ] {
        let rules = json!({ "workFor": wrong, "allowFor": null });
        let answer = bot.put("people", rules).await;
        let reason = refused(answer, StatusCode::UNPROCESSABLE_ENTITY).await;
        assert!(reason.contains(says), "{reason}");
    }
    bot.ask_before("always", &[]).await;
    let rules = json!({ "workFor": [RILEY], "allowFor": [ALEX] });
    done(bot.put("people", rules).await).await;
    let page = bot.alex().json(BOT).await;
    assert_eq!(page["bot"]["workFor"], json!([RILEY]));
    assert_eq!(page["bot"]["allowFor"], json!([ALEX]));

    let slack = &bot.slack;
    let thread = slack.write(ALEX, GENERAL, None, "<@UBOT> say: Hello");
    let says = "only work for people";
    slack.wait_for_state(GENERAL, &thread, says).await;
    let thread = bot.asks("shell: touch file\nsay: One");
    let question = bot.question(&thread, "touch file").await;
    assert!(question["text"].as_str().unwrap().contains("<@UALEX>"));
    slack.choose(RILEY, GENERAL, &question, "Allow once");
    slack.wait_for_whisper(RILEY, "can answer this").await;
    let state = slack.posts(GENERAL, &thread).remove(0);
    slack.press(ALEX, GENERAL, &state);
    slack.wait_for_whisper(ALEX, "can stop this").await;
    // Nor can someone who only looks at the channel, and a click elsewhere finds nothing.
    let outsider = "UOUTSIDE";
    let rules = json!({ "workFor": [RILEY], "allowFor": null });
    done(bot.put("people", rules).await).await;
    slack.choose(outsider, GENERAL, &question, "Allow once");
    slack.wait_for_whisper(outsider, "Join it first").await;
    // Whoever is told that it doesn't work for them changes nothing about the work.
    slack.write(ALEX, GENERAL, Some(&thread), "<@UBOT> say: Me too");
    let told = |slack: &Slack| {
        let mut posts = slack.posts(GENERAL, &thread).into_iter();
        posts.find(|one| one["text"].as_str().unwrap().contains(says))
    };
    slack.wait_for("a refusal", told).await;
    let still_waits = |slack: &Slack| {
        let state = slack.posts(GENERAL, &thread).remove(0);
        let waits = state["text"] == "Waiting until someone answers below.";
        (waits && state["blocks"].to_string().contains("Stop")).then_some(())
    };
    slack.wait_for("the state with Stop", still_waits).await;
    // Others can talk in the thread, and the agent hears nothing of it.
    slack.write(ALEX, GENERAL, Some(&thread), "say: Not for the bot");
    slack.choose(ALEX, GENERAL, &question, "Allow once");
    bot.becomes(&question, "Allowed once by <@UALEX>.").await;
    assert_eq!(bot.answers(&thread, 1).await, ["One"]);
    bot.is_over(&thread).await;
    assert!(!bot.place.last_question().contains("Not for the bot"));
    let log = format!("{:?}", audit(bot.alex()).await);
    assert!(log.contains("Work for 1 person"), "{log}");
    assert!(!log.contains(RILEY), "{log}");
}

/// Not only when the bot gets its machine, because an administrator may change that at any time.
#[tokio::test]
async fn a_machine_that_opens_up_stops_its_agents() {
    let worker = [("SWARM_TEST_NETWORK_CHECK", "on")];
    let bot = Bot::with(&worker, &[]).await.set_up().await;
    let thread = bot.asks("shell: sleep 600\nsay: Never");
    bot.slack.wait_for_state(GENERAL, &thread, "1 step").await;
    bot.place.home.choose_normal_network().await;
    // It says so by itself.
    let says = "could reach your own network";
    bot.slack.wait_for_state(GENERAL, &thread, says).await;
    let database = &bot.place.home.database;
    let of_bot = "owner_id = (SELECT user_id FROM slack_bot)";
    let running = format!("sandboxes WHERE wanted = 'running' AND {of_bot}");
    assert_eq!(database.count(&running).await, "0");
    let refuses = async |count: usize| {
        bot.slack.write(RILEY, GENERAL, Some(&thread), "say: Again");
        let states = |slack: &Slack| {
            let states = slack.states(GENERAL, &thread);
            (states.len() >= count).then_some(states)
        };
        bot.slack.wait_for("one more state", states).await
    };
    let states = refuses(2).await;
    assert!(states[1].contains(says), "{states:?}");
    assert_eq!(bot.slack.answers(GENERAL, &thread), [""; 0]);

    bot.place.allow(&["model.test"]).await;
    bot.slack.write(RILEY, GENERAL, Some(&thread), "say: Back");
    assert_eq!(bot.answers(&thread, 1).await, ["Back"]);
    bot.is_done(&thread).await;

    // Its agent daemon counts too, whatever the machine says now.
    let change = format!("UPDATE agents SET backend = 'accounts' WHERE {of_bot}");
    database.run(&change).await;
    let runs = "runners WHERE user_id = (SELECT user_id FROM slack_bot)";
    assert_eq!(database.count(runs).await, "0");
    let states = refuses(4).await;
    assert!(states[3].contains("run directly on"), "{states:?}");
    assert_eq!(bot.slack.answers(GENERAL, &thread).len(), 1);
}

#[tokio::test]
async fn a_restore_repeats_nothing_in_a_thread() {
    let mut bot = Bot::new().await;
    bot.ask_before("always", &[]).await;
    let thread = bot.asks("say: One");
    bot.answers(&thread, 1).await;
    bot.is_done(&thread).await;
    let opened = bot.slack.opened();
    let backup = bot.place.back_up().await;
    bot.place.home.start_server_again().await;
    bot.slack.wait_until_connected(opened + 1).await;
    let home = &bot.place.home;
    home.alex.wait_until_online(&home.host, true).await;

    // An answer and a question that the backup knows nothing of.
    let text = "shell: touch two.txt\nsay: Two";
    bot.slack.write(RILEY, GENERAL, Some(&thread), text);
    let question = bot.question(&thread, "touch two.txt").await;
    bot.slack.choose(ALEX, GENERAL, &question, "Allow once");
    bot.answers(&thread, 2).await;
    let ended = |slack: &Slack, count: usize| {
        let states = slack.states(GENERAL, &thread);
        (states.iter().filter(|one| *one == DONE).count() == count).then_some(())
    };
    let both = |slack: &Slack| ended(slack, 2);
    bot.slack.wait_for("the end of both", both).await;
    let before = bot.slack.posts(GENERAL, &thread);

    bot.place.restore(backup).await;
    bot.place.home.open().await;
    bot.place.all_is_back().await;
    let quiet = "slack_threads WHERE quiet";
    let database = &bot.place.home.database;
    let known = async {
        while database.count(quiet).await != "0" {
            sleep(Duration::from_millis(100)).await;
        }
    };
    timeout(Duration::from_secs(60), known).await.unwrap();
    // Time for several looks.
    sleep(Duration::from_secs(8)).await;
    assert_eq!(bot.slack.posts(GENERAL, &thread), before);

    // It heard of all that, and goes on after it.
    bot.slack.write(RILEY, GENERAL, Some(&thread), "say: Three");
    let all = bot.answers(&thread, 3).await;
    assert_eq!(all, ["One", "Two", "Three"]);
    assert!(bot.place.last_question().contains("two.txt"));
    let all = |slack: &Slack| ended(slack, 3);
    bot.slack.wait_for("the end of all", all).await;
}

#[tokio::test]
async fn a_server_without_a_bot_does_nothing_for_it() {
    let bot = Bot::unconnected(&[]).await;
    let database = &bot.place.home.database;
    let looks = async || {
        let all = "SELECT sum(seq_scan + coalesce(idx_scan, 0))::text FROM pg_stat_user_tables
             WHERE relname LIKE 'slack%'";
        database.text(all).await.parse::<i64>().unwrap()
    };
    // Connections that rest only say after ten seconds what they did.
    let some_time = || sleep(Duration::from_secs(15));
    some_time().await;
    let before = looks().await;
    some_time().await;
    assert_eq!(looks().await, before);
    // So this would have seen it.
    bot.connect().await;
    some_time().await;
    assert!(looks().await > before + 5);
}

#[tokio::test]
async fn nobody_waits_for_nothing_while_slack_has_problems() {
    let mut bot = Bot::unconnected(&[("SWARM_TEST_SLACK_PATIENCE", "12")]).await;
    bot.connect().await;
    bot.choose().await;
    bot.turn_on(GENERAL).await;
    let slack = bot.slack.clone();

    // A message waits until Slack is back, also if the server ends meanwhile.
    slack.break_down(Some("conversations.info"));
    let thread = bot.asks("say: One");
    sleep(Duration::from_secs(2)).await;
    let opened = slack.opened();
    bot.place.home.restart_server().await;
    slack.wait_until_connected(opened + 1).await;
    slack.break_down(None);
    assert_eq!(bot.answers(&thread, 1).await, ["One"]);
    bot.is_done(&thread).await;

    // If that takes too long, the thread hears it, and it doesn't come back later.
    slack.break_down(Some("conversations.info"));
    slack.write(RILEY, GENERAL, Some(&thread), "say: Lost");
    slack
        .wait_for_state(GENERAL, &thread, "Write here again to try once more")
        .await;
    slack.break_down(None);
    slack.write(RILEY, GENERAL, Some(&thread), "say: Two");
    assert_eq!(bot.answers(&thread, 2).await, ["One", "Two"]);
    bot.is_done(&thread).await;
}

#[tokio::test]
async fn an_answer_that_slack_refuses_or_loses_is_not_said_forever() {
    let bot = Bot::new().await;
    let slack = &bot.slack;
    let thread = bot.asks("say: One");
    bot.answers(&thread, 1).await;
    bot.is_done(&thread).await;
    let says = async |text: &str| {
        let text = format!("shell: sleep 4\nsay: {text}");
        let before = slack.states(GENERAL, &thread).len();
        slack.write(RILEY, GENERAL, Some(&thread), &text);
        let begins = |slack: &Slack| (slack.states(GENERAL, &thread).len() > before).then_some(());
        slack.wait_for("one more state", begins).await;
    };
    let count = |text: &str| {
        let answers = slack.answers(GENERAL, &thread).into_iter();
        answers.filter(|answer| answer == text).count()
    };

    // It surely isn't there after that, so the thread gets it once.
    says("Late").await;
    slack.be_unclear(2, false);
    bot.is_done(&thread).await;
    assert_eq!((slack.still_unclear(), count("Late")), (0, 1));

    // Slack posts it, and never says so. Nobody can know that.
    says("Again").await;
    slack.be_unclear(100, true);
    let unsure = "didn't say whether it took my answer";
    slack.wait_for_state(GENERAL, &thread, unsure).await;
    slack.be_unclear(0, true);
    assert_eq!(count("Again"), 3);

    // Without its form, Slack takes it.
    says("Plain **words**").await;
    slack.dislike(Some("\"type\":\"markdown\""));
    bot.is_done(&thread).await;
    let last = slack.posts(GENERAL, &thread).pop().unwrap();
    assert_eq!(last["blocks"][0]["text"]["text"], "Plain **words**");

    // Or not at all, and the next answer comes again.
    says("Unwanted").await;
    slack.dislike(Some("Unwanted"));
    let refused = "didn't take my answer";
    slack.wait_for_state(GENERAL, &thread, refused).await;
    says("Welcome").await;
    bot.is_done(&thread).await;
    assert_eq!((count("Unwanted"), count("Welcome")), (0, 1));
}
