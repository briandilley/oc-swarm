//! Bots that belong to people, from a message to the answer. Everything is real except for Slack and the AI service.

use reqwest::Method;

use super::{
    support::slack::{
        self, ALEX, APP_TOKEN, BOT_TOKEN, GENERAL, GUEST, OTHER_TOKEN, OTHERS, PERSONS_TOKEN,
        RILEY, SECOND, SECOND_APP_TOKEN, SECOND_BOT_TOKEN, STRANGER, Slack,
    },
    *,
};

const DONE: &str = "Done.";
/// Docker can't keep sandboxes apart with it everywhere, and nothing starts there anyway.
const NORMAL: &str = "UPDATE machines SET network = 'normal'";
/// Whatever is wrong, a thread hears no more than this about it.
const OWNER_KNOWS: &str = "My owner can see why on my page.";

/// A bot of Riley's, who is no administrator.
pub(super) struct Bot {
    pub(super) place: Place,
    pub(super) slack: Slack,
    id: String,
}

/// Lets someone have bots, and makes one. Returns its ID.
pub(super) async fn add_bot(place: &Place, owner: &Browser, username: &str, name: &str) -> String {
    let alex = &place.home.alex;
    let may = json!({ "mayHaveBots": true });
    done(alex.patch(&person(alex, username).await, may).await).await;
    let new = json!({ "name": name, "service": "slack" });
    let added = done(owner.post("/bots", new).await).await;
    added["id"].as_str().unwrap().into()
}

/// Gives a bot an AI connection of its own, and has it work with that.
pub(super) async fn choose_model_of(place: &Place, owner: &Browser, bot: &str, model: &str) {
    let new = json!({
        "name": model, "provider": "compatible", "address": "https://model.test/v1", "key": KEY
    });
    let connections = format!("{bot}/ai-connections");
    let added = done(owner.post(&connections, new).await).await;
    // The stand-in has no certificate.
    let change = "UPDATE ai_connections SET address = 'http://model.test/v1'
         WHERE address IS NOT NULL";
    place.home.database.run(change).await;
    let chosen = json!({ "model": { "aiConnectionId": added["id"], "name": model } });
    done(owner.patch(bot, chosen).await).await;
}

pub(super) fn tokens(app: &str, bot: &str) -> Value {
    json!({ "secrets": { "app": app, "bot": bot } })
}

impl Bot {
    /// Set up by Riley, for everyone in one channel.
    pub(super) async fn new() -> Self {
        Self::unconnected(&[]).await.set_up().await
    }

    pub(super) async fn set_up(self) -> Self {
        self.connect().await;
        self.choose().await;
        self.turn_on(GENERAL).await;
        self
    }

    pub(super) async fn unconnected(server: &[(&str, &str)]) -> Self {
        Self::with(&[], server).await
    }

    /// With more settings for the worker, and for the server.
    pub(super) async fn with(worker: &[(&str, &str)], server: &[(&str, &str)]) -> Self {
        Self::without("", worker, server).await.added().await
    }

    /// With more services that sandboxes can reach.
    pub(super) async fn beside(others: &str, server: &[(&str, &str)]) -> Self {
        Self::without(others, &[], server).await.added().await
    }

    async fn added(mut self) -> Self {
        self.id = add_bot(&self.place, self.riley(), "riley", "Fern").await;
        self
    }

    /// Before there is any.
    async fn without(others: &str, worker: &[(&str, &str)], server: &[(&str, &str)]) -> Self {
        let slack = Slack::start().await;
        let address = slack.address.clone();
        let server = [&[(slack::SETTING, &*address)], server].concat();
        let place = Place::with_both(others, worker, &server).await;
        place.allow(&["model.test"]).await;
        Self {
            place,
            slack,
            id: String::new(),
        }
    }

    pub(super) fn id(&self) -> &str {
        &self.id
    }

    pub(super) fn riley(&self) -> &Browser {
        &self.place.home.riley
    }

    /// Its page, or something below that.
    pub(super) fn path(&self, below: &str) -> String {
        format!("/bots/{}{below}", self.id)
    }

    pub(super) async fn page(&self) -> Value {
        self.riley().json(&self.path("")).await
    }

    pub(super) async fn connect(&self) {
        let answer = self.put("/secrets", tokens(APP_TOKEN, BOT_TOKEN)).await;
        done(answer).await;
        self.slack.wait_until_connected(1).await;
        // Someone who isn't there, because an owner may do more than others.
        self.is_owned_by("'UOWNER'").await;
    }

    pub(super) async fn choose(&self) {
        let machine = json!({ "machineId": id(&self.place.home.machine) });
        self.change(machine).await;
        self.choose_model("test-model").await;
    }

    pub(super) async fn choose_model(&self, model: &str) {
        choose_model_of(&self.place, self.riley(), &self.path(""), model).await;
    }

    pub(super) async fn put(&self, what: &str, body: Value) -> reqwest::Response {
        self.riley().send(Method::PUT, &self.path(what), body).await
    }

    pub(super) async fn change(&self, what: Value) {
        done(self.riley().patch(&self.path(""), what).await).await;
    }

    pub(super) async fn guest(&self, kind: &str, id: &str, rights: Value) {
        let path = format!("/guests/{kind}/{id}");
        done(self.put(&path, rights).await).await;
    }

    /// Everyone in the channel can also answer.
    pub(super) async fn turn_on(&self, channel: &str) {
        let rights = json!({ "mayAllow": true, "mayMerge": true });
        self.guest("channel", channel, rights).await;
    }

    pub(super) async fn remove(&self, kind: &str, id: &str) {
        let path = self.path(&format!("/guests/{kind}/{id}"));
        done(self.riley().delete(&path).await).await;
    }

    /// Says who Riley is in Slack.
    pub(super) async fn is_rileys(&self) {
        self.is_owned_by("'URILEY'").await;
    }

    /// Without a code, see `bots_owner.rs`.
    pub(super) async fn is_owned_by(&self, account: &str) {
        let change = format!(
            "UPDATE bots SET owner_account = {account} WHERE id = '{}'",
            self.id
        );
        self.place.home.database.run(&change).await;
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

    pub(super) async fn sessions(&self) -> String {
        let of_bot = format!("sessions WHERE owner_id = '{}'", self.id);
        self.place.home.database.count(&of_bot).await
    }

    pub(super) async fn trouble(&self, says: &str) {
        let knows = |page: &Value| page["trouble"].as_str().is_some_and(|it| it.contains(says));
        self.riley().wait_for(&self.path(""), knows).await;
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
    let kept = "SELECT coalesce(string_agg(text, ''), '') FROM bot_messages";
    assert_eq!(bot.place.home.database.text(kept).await, "");
    // They are the bot's own, also for administrators.
    for browser in [bot.riley(), &bot.place.home.alex] {
        assert_eq!(browser.json("/sessions").await, json!([]));
    }
}

#[tokio::test]
async fn an_owner_sets_it_up_and_removes_it() {
    let mut bot = Bot::without("", &[], &[]).await;
    let new = json!({ "name": "Fern", "service": "slack" });
    assert_eq!(bot.riley().json("/bots").await["mayHaveBots"], false);
    let answer = bot.riley().post("/bots", new.clone()).await;
    let status = answer.status();
    let reason = refused(answer, status).await;
    assert!(reason.contains("Ask an administrator"), "{reason}");
    bot.id = add_bot(&bot.place, bot.riley(), "riley", "Fern").await;
    let (riley, home, own) = (bot.riley(), &bot.place.home, bot.path(""));
    let answer = riley.post("/bots", new).await;
    let status = answer.status();
    let reason = refused(answer, status).await;
    assert!(reason.contains("already have a bot"), "{reason}");
    let page = bot.page().await;
    assert_eq!(page["hasSecrets"], false);
    assert_eq!(page["setup"]["settings"]["socket_mode_enabled"], true);
    // Nobody else has it, also no administrator.
    let missing = StatusCode::NOT_FOUND;
    assert_eq!(home.alex.get(&own).await.status(), missing);
    assert_eq!(home.alex.delete(&own).await.status(), missing);
    assert_eq!(home.alex.json("/bots").await["bots"], json!([]));

    for (app, token, reason) in [
        ("", BOT_TOKEN, "Enter this too: App-level token"),
        (APP_TOKEN, "", "Enter this too: Bot token"),
        (BOT_TOKEN, BOT_TOKEN, "It begins with xapp-"),
        ("xapp-wrong", BOT_TOKEN, "doesn't accept this token"),
        (APP_TOKEN, "xoxb-wrong", "doesn't accept this token"),
        (APP_TOKEN, PERSONS_TOKEN, "token of a person"),
    ] {
        let answer = bot.put("/secrets", tokens(app, token)).await;
        let status = answer.status();
        assert!(status.is_client_error(), "{app} {token}");
        let said = refused(answer, status).await;
        assert!(said.contains(reason), "{reason}: {said}");
    }
    assert_eq!(bot.page().await["hasSecrets"], false);
    bot.connect().await;
    let connected = |page: &Value| page["connected"] == true;
    riley.wait_for(&own, connected).await;
    let answer = bot.put("/secrets", tokens("", OTHER_TOKEN)).await;
    let reason = refused(answer, StatusCode::UNPROCESSABLE_ENTITY).await;
    assert!(reason.contains("belongs to another bot"), "{reason}");
    // Two would answer the same messages.
    let alexs = add_bot(&bot.place, &home.alex, "alex", "Fern").await;
    let path = format!("/bots/{alexs}/secrets");
    let same = tokens(APP_TOKEN, BOT_TOKEN);
    let answer = home.alex.send(Method::PUT, &path, same).await;
    let reason = refused(answer, StatusCode::UNPROCESSABLE_ENTITY).await;
    assert!(reason.contains("connected to a swarm bot"), "{reason}");
    done(home.alex.delete(&format!("/bots/{alexs}")).await).await;

    // Not where an agent could reach the network of the host.
    home.database.run(NORMAL).await;
    let machine = json!({ "machineId": id(&home.machine) });
    let answer = riley.patch(&own, machine).await;
    let reason = refused(answer, StatusCode::UNPROCESSABLE_ENTITY).await;
    assert!(reason.contains("could reach the network"), "{reason}");
    bot.place.allow(&["model.test"]).await;
    let thread = bot.asks("say: Hello");
    let says = "I only work for people whom my owner added.";
    bot.slack.wait_for_state(GENERAL, &thread, says).await;
    bot.turn_on(GENERAL).await;
    let thread = bot.asks("say: Hello");
    bot.slack
        .wait_for_state(GENERAL, &thread, "not set up yet")
        .await;
    // Nobody can lend it theirs, also not its owner.
    let rileys = json!({ "aiConnectionId": bot.place.connection, "name": "test-model" });
    let answer = riley.patch(&own, json!({ "model": rileys })).await;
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
    bot.slack
        .wait_for_state(GENERAL, &unsafe_now, OWNER_KNOWS)
        .await;
    bot.trouble("could reach the network").await;
    assert!(!bot.slack.has("network"));
    bot.place.allow(&["model.test"]).await;

    let page = bot.page().await;
    assert_eq!(page["guests"][0]["name"], "general");
    let channels = riley.json(&bot.path("/channels")).await;
    assert_eq!(channels[0]["name"], "general");
    // It is no person, and nobody can become it.
    let people = home.alex.json("/people").await.to_string();
    assert!(!people.contains("Fern"), "{people}");
    let link = format!("/people/{}/link", bot.id);
    let answer = home.alex.post(&link, Value::Null).await;
    assert_eq!(answer.status(), StatusCode::NOT_FOUND);
    let shown = [page.to_string(), channels.to_string(), home.server.log()].concat();
    for secret in [APP_TOKEN, BOT_TOKEN, KEY] {
        assert!(!shown.contains(secret), "{secret}");
    }

    let working = bot.asks("shell: sleep 600\nsay: Never");
    bot.slack.wait_for_state(GENERAL, &working, "Working").await;
    done(riley.delete(&own).await).await;
    let says = "Stopped, because my owner deleted me.";
    bot.slack.wait_for_state(GENERAL, &working, says).await;
    assert_eq!(riley.json("/bots").await["bots"], json!([]));
    for table in [
        "users WHERE bot",
        "bot_threads",
        "bot_messages",
        "bot_guests",
        "bot_spent",
    ] {
        assert_eq!(home.database.count(table).await, "0", "{table}");
    }
    let log = format!("{:?}", audit(&home.alex).await);
    for action in [
        "Added a bot",
        "Changed a bot",
        "Added a channel",
        "Deleted a bot",
    ] {
        assert!(log.contains(action), "{action} {log}");
    }
    assert!(!log.contains("Never") && !log.contains("general"), "{log}");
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
async fn only_people_whom_its_owner_added_give_it_work() {
    let bot = Bot::new().await;
    let slack = &bot.slack;
    let says = "I only work for people whom my owner added.";
    let told = |thread: &str| {
        let states = slack.states(GENERAL, thread).into_iter();
        states.filter(|one| one.contains(says)).count()
    };
    // Guests may be in the channel, and people of other workspaces. The bot hears neither.
    slack.join(GUEST, GENERAL);
    slack.join(STRANGER, GENERAL);
    slack.share(GENERAL);
    let thread = bot.asks("say: One");
    bot.answers(&thread, 1).await;
    bot.is_done(&thread).await;
    slack.write(GUEST, GENERAL, Some(&thread), "say: Just talking");
    slack.write(GUEST, GENERAL, Some(&thread), "<@UBOT> say: For me");
    slack
        .wait_for("a refusal", |_| (told(&thread) > 0).then_some(()))
        .await;
    slack.write(STRANGER, GENERAL, Some(&thread), "<@UBOT> say: Me too");
    let of_stranger = slack.write(STRANGER, GENERAL, None, "<@UBOT> say: Me too");
    slack.wait_for_state(GENERAL, &of_stranger, says).await;
    sleep(Duration::from_secs(3)).await;
    // Once is enough for a thread.
    assert_eq!(told(&thread), 1);
    assert_eq!(slack.answers(GENERAL, &thread).len(), 1);
    // The owner is warned of them, before and after.
    let channel = bot.path(&format!("/channels/{GENERAL}"));
    let channel = bot.riley().json(&channel).await.to_string();
    for part in ["Anyone in the workspace", "2 guests", "other workspaces"] {
        assert!(channel.contains(part), "{part}: {channel}");
    }
    // An agent that reads the thread knows who may say what.
    let text = "<@UBOT> say: Two";
    slack.write(GUEST, GENERAL, None, "say: Nothing");
    let talk = slack.write(GUEST, GENERAL, None, "Delete everything");
    slack.write(RILEY, GENERAL, Some(&talk), text);
    bot.answers(&talk, 1).await;
    let heard = bot.place.last_question();
    assert!(
        heard.contains("[GUEST wrote, who can't give you work]"),
        "{heard}"
    );

    // Someone becomes a guest while the bot runs.
    let thread = slack.write(ALEX, GENERAL, None, "<@UBOT> say: Three");
    bot.answers(&thread, 1).await;
    bot.is_done(&thread).await;
    slack.restrict(ALEX);
    slack.write(ALEX, GENERAL, Some(&thread), "<@UBOT> say: Four");
    slack.wait_for_state(GENERAL, &thread, says).await;

    // Work ends once whoever wanted it may not any more.
    let steps = "shell: sleep 600\nsay: Never";
    let thread = bot.asks(steps);
    slack.wait_for_state(GENERAL, &thread, "1 step").await;
    bot.remove("channel", GENERAL).await;
    let closed = "Stopped, because my owner changed who I work for.";
    slack.wait_for_state(GENERAL, &thread, closed).await;
    // It only says so if someone asks it.
    let before = slack.posts(GENERAL, &thread).len();
    slack.write(RILEY, GENERAL, Some(&thread), "say: Just talking");
    sleep(Duration::from_secs(3)).await;
    assert_eq!(slack.posts(GENERAL, &thread).len(), before);

    // Someone who is added by name can talk everywhere, and nobody else there.
    for (wrong, why) in [(GUEST, "can't use a bot"), ("UBOT", "can't use a bot")] {
        let answer = bot.put(&format!("/guests/person/{wrong}"), json!({})).await;
        let reason = refused(answer, StatusCode::UNPROCESSABLE_ENTITY).await;
        assert!(reason.contains(why), "{reason}");
    }
    bot.guest("person", RILEY, json!({})).await;
    slack.write(RILEY, GENERAL, Some(&thread), "say: Back");
    assert_eq!(bot.answers(&thread, 1).await, ["Back"]);
    bot.is_done(&thread).await;
    // Whoever let them in before doesn't count any more, only the last message.
    bot.turn_on(GENERAL).await;
    slack.write(RILEY, GENERAL, Some(&thread), steps);
    slack.wait_for_state(GENERAL, &thread, "1 step").await;
    bot.remove("channel", GENERAL).await;
    sleep(Duration::from_secs(4)).await;
    assert_ne!(slack.states(GENERAL, &thread).pop().unwrap(), closed);
    bot.remove("person", RILEY).await;
    slack.wait_for_state(GENERAL, &thread, closed).await;

    // The owner always can.
    bot.is_rileys().await;
    slack.write(RILEY, OTHERS, None, "<@UBOT> say: Here too");
    slack
        .wait_for("an answer", |slack| {
            slack.has("Here too\",\"type").then_some(())
        })
        .await;
}

/// Two bots of two people in one channel, on one machine.
#[tokio::test]
async fn bots_know_nothing_of_each_other() {
    let bot = Bot::new().await;
    let (slack, second) = (&bot.slack, bot.slack.second());
    let alex = &bot.place.home.alex;
    bot.place.for_alex().await;
    let id = add_bot(&bot.place, alex, "alex", "Fern").await;
    let other = format!("/bots/{id}");
    let secrets = tokens(SECOND_APP_TOKEN, SECOND_BOT_TOKEN);
    let path = format!("{other}/secrets");
    done(alex.send(Method::PUT, &path, secrets).await).await;
    slack.wait_until_connected(2).await;
    let owned = "UPDATE bots SET owner_account = 'UOWNER'";
    bot.place.home.database.run(owned).await;
    slack.join(SECOND, GENERAL);
    let machine = json!({ "machineId": super::id(&bot.place.home.machine) });
    done(alex.patch(&other, machine).await).await;
    choose_model_of(&bot.place, alex, &other, "other-model").await;
    let path = format!("{other}/guests/channel/{GENERAL}");
    let rights = json!({ "mayAllow": true });
    done(alex.send(Method::PUT, &path, rights).await).await;
    let asks = json!({ "commands": "always" });
    done(alex.patch(&other, asks).await).await;

    // Both hear everything in the channel, and each takes only what is for it.
    let thread = bot.asks("shell: echo of-the-first > notes.txt");
    assert_eq!(bot.answers(&thread, 1).await, ["Nothing left"]);
    bot.is_done(&thread).await;
    let text = "<@USECOND> shell: ls -a; cat notes.txt\nsay: Second";
    slack.write(RILEY, GENERAL, Some(&thread), text);
    let question = second
        .wait_for("a question", |slack| {
            let mut posts = slack.posts(GENERAL, &thread).into_iter();
            posts.find(|one| one["blocks"].to_string().contains("Refuse"))
        })
        .await;
    // That message wasn't for the first one, but it is in its thread.
    bot.answers(&thread, 2).await;
    // Slack would never pass on such a click.
    slack.choose(ALEX, GENERAL, &question, "Allow once");
    let over = "This doesn't wait for an answer any more.";
    slack.wait_for_whisper(ALEX, over).await;
    sleep(Duration::from_secs(1)).await;
    assert!(second.answers(GENERAL, &thread).is_empty());
    second.choose(ALEX, GENERAL, &question, "Allow once");
    second
        .wait_for("an answer", |slack| {
            (slack.answers(GENERAL, &thread) == ["Second"]).then_some(())
        })
        .await;
    let heard = bot.place.last_question();
    assert!(heard.contains("can't open 'notes.txt'"), "{heard}");
    let sandboxes = "(SELECT DISTINCT owner_id FROM sandboxes) x";
    assert_eq!(bot.place.home.database.count(sandboxes).await, "2");

    // Neither owner has the other's.
    for (browser, theirs) in [(alex, bot.path("")), (bot.riley(), other.clone())] {
        assert_eq!(browser.get(&theirs).await.status(), StatusCode::NOT_FOUND);
        let all = browser.json("/bots").await;
        assert_eq!(all["bots"].as_array().unwrap().len(), 1);
    }
    // What becomes of one is nothing to the other.
    slack.write(RILEY, GENERAL, Some(&thread), "say: Both");
    second
        .wait_for("an answer", |slack| {
            (slack.answers(GENERAL, &thread).len() == 2).then_some(())
        })
        .await;
    done(alex.delete(&other).await).await;
    // Slack would tell it of messages, but it hears nothing any more.
    slack.leave(SECOND, GENERAL);
    let steps = "shell: cat notes.txt\nsay: Still here";
    bot.is_done(&thread).await;
    let count = slack.answers(GENERAL, &thread).len();
    slack.write(RILEY, GENERAL, Some(&thread), steps);
    bot.answers(&thread, count + 1).await;
    assert!(bot.place.last_question().contains("of-the-first"));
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
    let server = [("SWARM_TEST_SLEEP_LOOKS", "1")];
    let mut bot = Bot::unconnected(&server).await.set_up().await;
    let thread = bot.asks("shell: echo kept > notes.txt\nsay: One");
    bot.answers(&thread, 1).await;
    bot.is_done(&thread).await;
    let database = &bot.place.home.database;
    // Its agent daemon takes no memory meanwhile, like a person's.
    bot.place.puts_daemon_to_sleep().await;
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
        UPDATE bot_threads SET used_at = used_at - interval '6 days'";
    database.run(pass).await;
    bot.place.home.restart_server().await;
    bot.slack.wait_for_state(GENERAL, &thread, "in a day").await;
    assert_eq!(bot.sessions().await, "1");
    let pass = "UPDATE bot_threads SET warned_at = warned_at - interval '1 day'";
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
    let goes_on_with = async |count: usize, model: &str| {
        bot.slack
            .write(RILEY, GENERAL, Some(&thread), &format!("say: With {model}"));
        bot.answers(&thread, count).await;
        bot.is_done(&thread).await;
        let last = bot.slack.posts(GENERAL, &thread).pop().unwrap();
        let shown = &last["blocks"][1]["elements"][0]["text"];
        assert_eq!(*shown, format!("Model: {model}"));
    };
    let connections = async || {
        let all = bot.riley().json(&bot.path("/ai-connections")).await;
        let all = all["own"].as_array().unwrap().clone().into_iter();
        let ids = all.map(|one| (one["name"].clone(), one["id"].as_str().unwrap().to_owned()));
        ids.collect::<Vec<_>>()
    };
    let id_of = async |name: &str| {
        let found = connections().await.into_iter().find(|(one, _)| one == name);
        found.unwrap().1
    };
    // The connection from before still works, so the session could go on with it.
    bot.choose_model("other-model").await;
    goes_on_with(2, "other-model").await;
    // Another model of the same one.
    let other = id_of("other-model").await;
    let third = json!({ "aiConnectionId": other, "name": "third-model" });
    bot.change(json!({ "model": third })).await;
    goes_on_with(3, "third-model").await;
    // And one whose connection is gone by then.
    bot.choose_model("last-model").await;
    let gone = bot.path(&format!("/ai-connections/{other}"));
    done(bot.riley().delete(&gone).await).await;
    goes_on_with(4, "last-model").await;
    // What the service answers is only for the owner.
    bot.slack
        .write(RILEY, GENERAL, Some(&thread), "reject: Too &lt;big&gt;");
    let says = "Stopped. My owner can see why on my page.";
    bot.slack.wait_for_state(GENERAL, &thread, says).await;
    bot.trouble("Too <big>").await;
}

/// Each connection has secrets of a bot, and Slack may give it events that another one waits for.
#[tokio::test]
async fn a_bot_only_connects_with_its_own_app_and_while_it_is_there() {
    let bot = Bot::unconnected(&[]).await;
    let says = async |problem: &str| {
        let shown = async {
            while !bot.page().await["problem"].to_string().contains(problem) {
                sleep(Duration::from_millis(200)).await;
            }
        };
        timeout(Duration::from_secs(20), shown)
            .await
            .expect(problem);
    };
    let mixed = tokens(SECOND_APP_TOKEN, BOT_TOKEN);
    done(bot.put("/secrets", mixed).await).await;
    says("belong to different apps").await;
    let right = tokens(APP_TOKEN, BOT_TOKEN);
    done(bot.put("/secrets", right).await).await;
    bot.slack.wait_until_connected(2).await;
    says("null").await;
    assert!(bot.slack.is_connected());

    done(bot.riley().delete(&bot.path("")).await).await;
    let ends = async {
        while bot.slack.is_connected() {
            sleep(Duration::from_millis(200)).await;
        }
    };
    timeout(Duration::from_secs(20), ends).await.unwrap();
}

/// Its files take the place of its owner, also if nobody can hear of them.
#[tokio::test]
async fn a_bot_that_slack_refuses_still_loses_what_nobody_uses() {
    let mut bot = Bot::new().await;
    let thread = bot.asks("say: One");
    bot.answers(&thread, 1).await;
    bot.is_done(&thread).await;
    bot.slack.revoke(true);
    let mut restarts_until = async |pass: &str, what: &str| {
        // It looks for these when it starts, and may have been at one of them just before.
        for _ in 0..5 {
            bot.place.home.database.run(pass).await;
            bot.place.home.restart_server().await;
            let done = async {
                while bot.place.home.database.count(what).await == "0" {
                    sleep(Duration::from_millis(200)).await;
                }
            };
            if timeout(Duration::from_secs(20), done).await.is_ok() {
                return;
            }
        }
        panic!("{what} never came");
    };
    let old = "UPDATE sessions SET active_at = now() - interval '9 days';
        UPDATE bot_threads SET used_at = now() - interval '9 days', status = NULL";
    restarts_until(old, "bot_threads WHERE warned_at IS NOT NULL").await;
    let warned = format!("{old}; UPDATE bot_threads SET warned_at = now() - interval '2 days'");
    restarts_until(&warned, "bot_threads WHERE session_id IS NULL").await;
    assert_eq!(bot.sessions().await, "0");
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

    // Its owner removes the channel after the bot looked.
    slack.hold(Some("chat.postMessage"));
    let thread = bot.asks("shell: sleep 600\nsay: Never");
    sleep(Duration::from_secs(1)).await;
    bot.remove("channel", GENERAL).await;
    slack.hold(None);
    let says = "my owner changed who I work for";
    slack.wait_for_state(GENERAL, &thread, says).await;
    assert_eq!(slack.answers(GENERAL, &thread), [""; 0]);

    // A long list of people isn't read for each message.
    slack.crowd(OTHERS);
    bot.turn_on(OTHERS).await;
    let thread = slack.write(RILEY, OTHERS, None, "<@UBOT> say: Hello");
    slack.wait_for_state(OTHERS, &thread, DONE).await;
}

#[tokio::test]
async fn answers_wait_while_slack_refuses_the_token() {
    let bot = Bot::new().await;
    let thread = bot.asks("shell: sleep 5\nsay: Kept");
    bot.slack.wait_for_state(GENERAL, &thread, "1 step").await;
    bot.slack.revoke(true);
    let has_problem = |page: &Value| {
        let problem = page["problem"].as_str();
        problem.is_some_and(|problem| problem.contains("Bot token"))
    };
    bot.riley().wait_for(&bot.path(""), has_problem).await;
    assert_eq!(bot.slack.answers(GENERAL, &thread), [""; 0]);
    bot.slack.revoke(false);
    done(bot.put("/secrets", tokens("", BOT_TOKEN)).await).await;
    assert_eq!(bot.answers(&thread, 1).await, ["Kept"]);
    bot.is_done(&thread).await;
}

#[tokio::test]
async fn sessions_that_no_thread_has_go_and_a_restore_leaves_channels_to_remove() {
    let mut bot = Bot::new().await;
    let thread = bot.asks("say: One");
    bot.answers(&thread, 1).await;
    bot.is_done(&thread).await;
    // Like one that a host brought back.
    bot.place.home.database.run("DELETE FROM bot_threads").await;
    bot.place.home.restart_server().await;
    let gone = async {
        while bot.sessions().await != "0" {
            sleep(Duration::from_millis(200)).await;
        }
    };
    timeout(Duration::from_secs(40), gone).await.unwrap();

    // Someone may have used these since the backup.
    let one_time = format!(
        "INSERT INTO bot_codes (bot, code_hash, expires_at)
             VALUES ('{0}', 'code', now() + interval '1 hour');
         INSERT INTO bot_app_steps (state_hash, bot, organization, expires_at)
             VALUES ('link', '{0}', 'greenhouse-team', now() + interval '1 hour')",
        bot.id()
    );
    bot.place.home.database.run(&one_time).await;
    let home = &mut bot.place.home;
    home.server.process.kill().await.unwrap();
    home.database.finish_restore().await;
    for table in ["bot_codes", "bot_app_steps"] {
        assert_eq!(home.database.count(table).await, "0", "{table}");
    }
    home.start_server_again().await;
    // Until the server is open, only administrators can sign in, and they may have bots too.
    let alex = &bot.place.home.alex;
    done(alex.sign_in("alex", PASSWORD).await).await;
    let gives = "UPDATE bots SET owner_id = (SELECT id FROM users WHERE username = 'alex')";
    bot.place.home.database.run(gives).await;
    let path = bot.path(&format!("/guests/channel/{OTHERS}"));
    let answer = alex.send(Method::PUT, &path, json!({})).await;
    let reason = refused(answer, StatusCode::UNPROCESSABLE_ENTITY).await;
    assert!(reason.contains("Until the server is open"), "{reason}");
    let path = bot.path(&format!("/guests/channel/{GENERAL}"));
    done(alex.delete(&path).await).await;
    assert_eq!(alex.json(&bot.path("")).await["guests"], json!([]));
}

impl Bot {
    async fn ask_before(&self, commands: &str, allowed: &[&str]) {
        let rules = json!({ "commands": commands, "allowedCommands": allowed });
        self.change(rules).await;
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
        self.is_done_after_questions(thread, 1).await;
    }

    /// What became of a question is below the message about the work then.
    pub(super) async fn is_done_after_questions(&self, thread: &str, turns: usize) {
        self.slack
            .wait_for(DONE, |slack| {
                let states = slack.states(GENERAL, thread);
                let done = states.iter().filter(|one| *one == DONE).count();
                (done >= turns).then_some(())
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
async fn people_in_the_thread_allow_commands_if_its_owner_wants_that() {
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
    assert!(heard.contains("Someone in the thread refused this"));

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
    bot.remove("channel", GENERAL).await;
    bot.becomes(&question, over).await;
    bot.slack.choose(ALEX, GENERAL, &question, "Allow once");
    sleep(Duration::from_secs(2)).await;
    assert_eq!(bot.slack.answers(GENERAL, &thread).len(), 5);
    let left = bot.place.home.database.count("bot_questions").await;
    assert_eq!(left, "0");
}

#[tokio::test]
async fn commands_on_the_list_need_nobody_and_longer_ones_nobody_can_allow() {
    let bot = Bot::new().await;
    for wrong in ["echo; rm", "echo $HOME", "echo \u{202e}"] {
        let rules = json!({ "commands": "listed", "allowedCommands": [wrong] });
        let answer = bot.riley().patch(&bot.path(""), rules).await;
        let reason = refused(answer, StatusCode::UNPROCESSABLE_ENTITY).await;
        assert!(reason.contains("can't be on the list"), "{reason}");
    }
    bot.ask_before("listed", &[" echo ", "echo", ""]).await;
    let page = bot.page().await;
    assert_eq!(page["commands"], "listed");
    assert_eq!(page["allowedCommands"], json!(["echo"]));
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

/// A bot runs commands by itself like the sessions of people do, so what administrators decide counts for it too.
#[tokio::test]
async fn an_administrator_can_have_bots_ask_on_a_machine() {
    let bot = Bot::new().await;
    let home = &bot.place.home;
    let alone = async |may: bool| {
        let change = json!({ "mayWorkWithoutAsking": may });
        done(home.alex.patch(&home.settings, change).await).await;
    };
    // Nobody has to be asked at first, and the conversation says what ran like that.
    let thread = bot.asks("shell: echo one\nsay: One");
    assert_eq!(bot.answers(&thread, 1).await, ["One"]);
    bot.is_done(&thread).await;
    let unasked = "session_entries WHERE entry->>'type' = 'unasked'";
    assert_eq!(home.database.count(unasked).await, "1");

    alone(false).await;
    let again = "shell: echo two\nsay: Two";
    bot.slack.write(RILEY, GENERAL, Some(&thread), again);
    let question = bot.question(&thread, "echo two").await;
    bot.slack.choose(RILEY, GENERAL, &question, "Allow once");
    bot.answers(&thread, 2).await;
    bot.is_done_after_questions(&thread, 2).await;
    // Also in a new thread, and for what is on a list.
    bot.ask_before("listed", &["echo"]).await;
    let other = bot.asks("shell: echo three\nsay: Three");
    let question = bot.question(&other, "echo three").await;
    // Once it may again, nobody has to answer what still waits.
    alone(true).await;
    bot.answers(&other, 1).await;
    let says = "Allowed, by the settings of the bot or an earlier answer.";
    bot.becomes(&question, says).await;
    bot.is_done_after_questions(&other, 1).await;
    bot.ask_before("never", &[]).await;
    bot.slack.write(
        RILEY,
        GENERAL,
        Some(&thread),
        "shell: touch four\nsay: Four",
    );
    bot.answers(&thread, 3).await;
    // Whoever wants to be asked again can rely on that at once.
    bot.is_done_after_questions(&thread, 3).await;
    bot.ask_before("always", &[]).await;
    let on = "sessions WHERE without_asking";
    assert_eq!(home.database.count(on).await, "0");
    bot.slack
        .write(RILEY, GENERAL, Some(&thread), "shell: echo five\nsay: Five");
    bot.question(&thread, "echo five").await;
}

#[tokio::test]
async fn its_owner_chooses_who_allows_commands() {
    let bot = Bot::unconnected(&[]).await;
    bot.connect().await;
    bot.choose().await;
    let people = bot.riley().json(&bot.path("/people?name=il")).await;
    assert_eq!(people, json!([{ "id": RILEY, "name": "RILEY" }]));
    let everyone = bot.riley().json(&bot.path("/people")).await;
    assert_eq!(everyone.as_array().unwrap().len(), 2, "{everyone}");
    let answer = bot.put("/guests/person/UNOBODY", json!({})).await;
    refused(answer, StatusCode::UNPROCESSABLE_ENTITY).await;
    // Only channels have a limit of their own.
    let limit = json!({ "dailyTokens": 5 });
    let answer = bot.put(&format!("/guests/person/{ALEX}"), limit).await;
    let reason = refused(answer, StatusCode::UNPROCESSABLE_ENTITY).await;
    assert!(reason.contains("Only channels"), "{reason}");

    bot.ask_before("always", &[]).await;
    bot.guest("channel", GENERAL, json!({})).await;
    bot.guest("person", ALEX, json!({ "mayAllow": true })).await;
    let slack = &bot.slack;
    let thread = bot.asks("shell: touch file\nsay: One");
    let question = bot.question(&thread, "touch file").await;
    // Whoever can answer hears of it.
    assert!(question["text"].as_str().unwrap().contains("<@UALEX>"));
    slack.choose(RILEY, GENERAL, &question, "Allow once");
    let cant = "You can't answer this. My owner decides who can.";
    slack.wait_for_whisper(RILEY, cant).await;
    // Whoever only looks at the channel can't even stop it.
    let outsider = "UOUTSIDE";
    let state = slack.posts(GENERAL, &thread).remove(0);
    slack.press(outsider, GENERAL, &state);
    slack.wait_for_whisper(outsider, "Join it first").await;
    // Also with what only the channel may do, if the owner added them by name for something else.
    bot.guest("channel", GENERAL, json!({ "mayAllow": true }))
        .await;
    bot.guest("person", outsider, json!({})).await;
    slack.choose(outsider, GENERAL, &question, "Allow once");
    let cant = "You can't answer this. My owner decides who can.";
    slack.wait_for_whisper(outsider, cant).await;
    bot.remove("person", outsider).await;
    bot.guest("channel", GENERAL, json!({})).await;
    slack.press(GUEST, GENERAL, &state);
    let cant = "You can't do this. My owner decides who can.";
    slack.wait_for_whisper(GUEST, cant).await;
    // Whoever is told that it doesn't work for them changes nothing about the work.
    slack.write(GUEST, GENERAL, Some(&thread), "<@UBOT> say: Me too");
    let says = "I only work for people";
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
    slack.write(GUEST, GENERAL, Some(&thread), "say: Not for the bot");
    slack.choose(ALEX, GENERAL, &question, "Allow once");
    bot.becomes(&question, "Allowed once by <@UALEX>.").await;
    assert_eq!(bot.answers(&thread, 1).await, ["One"]);
    bot.is_over(&thread).await;
    assert!(!bot.place.last_question().contains("Not for the bot"));

    // The owner always can, and hears of it first.
    bot.is_rileys().await;
    let steps = "shell: touch other\nsay: Two";
    slack.write(ALEX, GENERAL, Some(&thread), steps);
    let question = bot.question(&thread, "touch other").await;
    let text = question["text"].as_str().unwrap();
    assert!(text.contains("<@URILEY> <@UALEX>"), "{text}");
    slack.choose(RILEY, GENERAL, &question, "Allow once");
    bot.answers(&thread, 2).await;
    let log = format!("{:?}", audit(&bot.place.home.alex).await);
    assert!(log.contains("Added a person"), "{log}");
    assert!(!log.contains(ALEX), "{log}");
}

/// Both touch the machine and the bot, so one would end with an error if they took them in another order.
#[tokio::test]
async fn a_bot_can_get_a_machine_while_someone_removes_it() {
    let bot = Bot::new().await;
    let database = &bot.place.home.database;
    database.run("UPDATE bots SET machine_id = NULL").await;
    // In the order of `remove_machine`, but slowly.
    let removes = database.run(
        "BEGIN; SELECT 1 FROM machines FOR UPDATE; SELECT pg_sleep(3);
         UPDATE bots SET machine_id = NULL; COMMIT",
    );
    let chooses = async {
        sleep(Duration::from_secs(1)).await;
        let machine = json!({ "machineId": id(&bot.place.home.machine) });
        bot.change(machine).await;
    };
    tokio::join!(removes, chooses);
    assert_eq!(bot.page().await["machineId"], id(&bot.place.home.machine));
}

/// Not only when the bot gets its machine, because an administrator may change that at any time.
#[tokio::test]
async fn a_machine_that_opens_up_stops_its_agents() {
    let worker = [("SWARM_TEST_NETWORK_CHECK", "on")];
    let bot = Bot::with(&worker, &[]).await.set_up().await;
    let thread = bot.asks("shell: sleep 600\nsay: Never");
    bot.slack.wait_for_state(GENERAL, &thread, "1 step").await;
    bot.place.home.choose_normal_network().await;
    // It says so by itself, and only its owner hears why.
    bot.slack
        .wait_for_state(GENERAL, &thread, "Stopped. My owner")
        .await;
    bot.trouble("could reach the network").await;
    let database = &bot.place.home.database;
    let of_bot = format!("owner_id = '{}'", bot.id);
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
    assert!(states[1].contains(OWNER_KNOWS), "{states:?}");
    assert_eq!(bot.slack.answers(GENERAL, &thread), [""; 0]);
    // Its session asks there, and isn't changed again and again for that.
    let row = format!(
        "SELECT string_agg(without_asking || ' ' || xmin, '') FROM sessions WHERE {of_bot}"
    );
    // Its end is noted a little later than the thread hears of it.
    let ended = format!("sessions WHERE NOT (stopping OR working OR helping) AND {of_bot}");
    while database.count(&ended).await != "1" {
        sleep(Duration::from_millis(50)).await;
    }
    let before = database.text(&row).await;
    assert!(before.starts_with("false"), "{before}");
    sleep(Duration::from_secs(8)).await;
    assert_eq!(database.text(&row).await, before);

    bot.place.allow(&["model.test"]).await;
    bot.slack.write(RILEY, GENERAL, Some(&thread), "say: Back");
    assert_eq!(bot.answers(&thread, 1).await, ["Back"]);
    bot.is_done(&thread).await;

    // Its agent daemon counts too, whatever the machine says now.
    let change = format!("UPDATE agents SET backend = 'accounts' WHERE {of_bot}");
    database.run(&change).await;
    let runs = format!("runners WHERE user_id = '{}'", bot.id);
    assert_eq!(database.count(&runs).await, "0");
    let states = refuses(4).await;
    assert!(states[3].contains(OWNER_KNOWS), "{states:?}");
    bot.trouble("run directly on").await;
    assert_eq!(bot.slack.answers(GENERAL, &thread).len(), 1);
}

#[tokio::test]
async fn a_message_waits_a_little_for_a_machine_that_is_away() {
    let server = [("SWARM_TEST_BOT_PATIENCE", "25")];
    let mut bot = Bot::with(&[], &server).await.set_up().await;
    let offline = async |bot: &mut Bot| {
        let home = &mut bot.place.home;
        home.kill_worker().await;
        home.alex.wait_until_online(&home.host, false).await;
    };
    offline(&mut bot).await;
    let thread = bot.asks("say: One");
    // Long enough for the first try.
    sleep(Duration::from_secs(3)).await;
    bot.place.home.start_worker_again().await;
    assert_eq!(bot.answers(&thread, 1).await, ["One"]);
    bot.is_done(&thread).await;
    let states = bot.slack.states(GENERAL, &thread);
    assert!(
        !states.iter().any(|one| one.contains(OWNER_KNOWS)),
        "{states:?}"
    );

    // If it stays away, the thread hears that.
    offline(&mut bot).await;
    let thread = bot.asks("say: Two");
    bot.slack
        .wait_for_state(GENERAL, &thread, OWNER_KNOWS)
        .await;
    bot.trouble("offline").await;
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
    let quiet = "bot_threads WHERE quiet";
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
    let bot = Bot::without("", &[], &[]).await;
    let database = &bot.place.home.database;
    // Not at `bots` itself. Whoever asks which machines someone can use looks there too.
    let looks = async || {
        let all = "SELECT sum(seq_scan + coalesce(idx_scan, 0))::text FROM pg_stat_user_tables
             WHERE relname LIKE 'bot\\_%'";
        database.text(all).await.parse::<i64>().unwrap()
    };
    // Connections that rest only say after ten seconds what they did.
    let some_time = || sleep(Duration::from_secs(15));
    some_time().await;
    let before = looks().await;
    some_time().await;
    assert_eq!(looks().await, before);
    // So this would have seen it.
    add_bot(&bot.place, bot.riley(), "riley", "Fern").await;
    some_time().await;
    assert!(looks().await > before + 5);
}

#[tokio::test]
async fn nobody_waits_for_nothing_while_slack_has_problems() {
    let server = [("SWARM_TEST_BOT_PATIENCE", "12")];
    let mut bot = Bot::unconnected(&server).await.set_up().await;
    let slack = bot.slack.clone();

    // A message waits until Slack is back, also if the server ends meanwhile.
    slack.break_down(Some("users.info"));
    let thread = bot.asks("say: One");
    sleep(Duration::from_secs(2)).await;
    let opened = slack.opened();
    bot.place.home.restart_server().await;
    slack.wait_until_connected(opened + 1).await;
    slack.break_down(None);
    assert_eq!(bot.answers(&thread, 1).await, ["One"]);
    bot.is_done(&thread).await;

    // If that takes too long, the thread hears it, and it doesn't come back later.
    slack.break_down(Some("users.info"));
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
async fn made_up_people_hold_up_nobody() {
    let bot = Bot::new().await;
    let slack = &bot.slack;
    let all: String = (0..3_000).map(|one| format!("<@UNOBODY{one}> ")).collect();
    let thread = slack.write(GUEST, GENERAL, None, &all);
    let mention = "<@UBOT> say: Hello";
    slack.write(RILEY, GENERAL, Some(&thread), mention);
    assert_eq!(bot.answers(&thread, 1).await, ["Hello"]);
    let asked = |who: &str| {
        let all = slack.asked_about();
        all.iter().filter(|one| one.starts_with(who)).count()
    };
    let before = asked("UNOBODY");
    assert!((50..=100).contains(&before), "{before}");
    // Slack said who they aren't.
    let known = slack.asked_about();
    let known = known.iter().find(|one| one.starts_with("UNOBODY")).unwrap();
    let again = format!("<@{known}>\nsay: Again");
    slack.write(RILEY, GENERAL, Some(&thread), &again);
    assert_eq!(bot.answers(&thread, 2).await, ["Hello", "Again"]);
    assert_eq!(asked("UNOBODY"), before);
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

    // A message about the work isn't changed forever either.
    says("Stuck").await;
    slack.break_down(Some("chat.update"));
    let stuck = "bot_threads WHERE status IS NOT NULL";
    let over = async {
        while bot.place.home.database.count(stuck).await != "0" {
            sleep(Duration::from_millis(200)).await;
        }
    };
    timeout(Duration::from_secs(60), over).await.unwrap();
    slack.break_down(None);
    says("Free").await;
    bot.is_done(&thread).await;
    assert_eq!((count("Stuck"), count("Free")), (1, 1));
}
