//! Owners who read and write in the sessions of their bots in Discord. What doesn't depend on the service is shown with
//! Slack.

use super::{
    bots_discord::{Fern, with_roles},
    bots_owned::stopped_before_its_title,
    shared::Laptop,
    support::discord::{ALEX, BOT, DIRECT, GENERAL, RILEY, TEAM},
    *,
};

const FROM_BROWSER: &str = "**Riley wrote on the swarm's web page:**\n\n";
const FROM_OPENCODE: &str = "**Riley wrote from OpenCode:**\n\n";
const OWNER_READS: &str = "-# My owner can read this conversation, and write in it.";

impl Fern {
    /// The account of whoever owns the bot in the swarm, which is Riley there.
    async fn is_known_as(&self, account: &str, name: &str) {
        self.is_owned_by(account).await;
        let name = format!("UPDATE bots SET owner_account_name = '{name}'");
        self.place.home.database.run(&name).await;
    }

    /// The path of the only session that its owner can open.
    async fn session(&self) -> String {
        let all = self.riley().json("/bots/sessions").await;
        let all = all["sessions"].as_array().unwrap();
        assert_eq!(all.len(), 1, "{all:?}");
        assert_eq!(all[0]["bot"]["service"], "Discord");
        format!("/sessions/{}", all[0]["id"].as_str().unwrap())
    }

    async fn writes(&self, by: &Browser, session: &str, text: &str) {
        let prompt = json!({ "text": text });
        done(by.post(&format!("{session}/prompts"), prompt).await).await;
    }
}

#[tokio::test]
async fn an_owner_writes_in_a_thread_of_discord_from_the_swarm() {
    let bot = Fern::new().await;
    bot.is_known_as(RILEY, "Riley").await;
    let discord = &bot.discord;
    let thread = bot.asks("shell: echo kept > notes.txt\nsay: Hello");
    bot.answers(&thread, 1).await;
    bot.is_done(&thread).await;
    let session = bot.session().await;
    let laptop = Laptop::new(&bot.place, bot.riley(), "laptop").await;
    let read = "UPDATE sign_ins SET agreed_to = 11 WHERE device = 'laptop'";
    bot.place.home.database.run(read).await;

    // The thread has what they wrote before the answer, and nobody gets called by it.
    let first = format!("shell: cat notes.txt\nsay: Again *there* @everyone <@{ALEX}>");
    bot.writes(bot.riley(), &session, &first).await;
    bot.answers(&thread, 3).await;
    bot.is_done(&thread).await;
    let question = bot.place.last_question();
    assert!(question.contains("[Riley wrote]") && question.contains("kept"));
    let second = json!({ "text": "say: Bye" });
    let path = format!("{session}/prompts");
    done(laptop.post(&path, second).await).await;
    let all = bot.answers(&thread, 5).await;
    let expected = [
        "Hello".to_owned(),
        format!("{FROM_BROWSER}{first}"),
        format!("Again *there* @everyone <@{ALEX}>"),
        format!("{FROM_OPENCODE}say: Bye"),
        "Bye".into(),
    ];
    assert_eq!(all, expected);
    bot.is_done(&thread).await;
    assert_eq!(discord.called(), [""; 0]);

    // The longest text that the server takes comes with all of it as a file.
    let text = format!("say: Long\n{}", "words and more ".repeat(660));
    assert!((9_900..=10_000).contains(&text.len()));
    bot.writes(bot.riley(), &session, &text).await;
    bot.answers(&thread, 7).await;
    let posts = discord.posts(&thread).into_iter();
    let files = posts.map(|mut one| one["file"].take());
    let files: Vec<Value> = files.filter(Value::is_object).collect();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0]["contents"], format!("{FROM_BROWSER}{text}"));
    bot.is_done(&thread).await;

    // Someone who writes there again goes on with all of that.
    discord.write(RILEY, &thread, "say: Back");
    bot.answers(&thread, 8).await;
    assert_eq!(bot.count("sessions").await, "1");
}

#[tokio::test]
async fn an_owner_answers_and_stops_in_discord_from_the_swarm() {
    let bot = Fern::new().await;
    bot.is_known_as(RILEY, "Riley").await;
    let discord = &bot.discord;
    bot.change(json!({ "commands": "always" })).await;
    let thread = bot.asks("shell: echo one\nsay: One");
    let asked = bot.question(&thread, "echo one").await;
    let session = bot.session().await;
    let enough = |entries: &[Value]| of(entries, "asks").len() == 1;
    let entries = until_by(&bot.place, bot.riley(), &session, 0, enough).await;
    let question = path(&session, of(&entries, "asks")[0]);
    let answer = json!({ "answer": "once" });
    done(bot.riley().post(&question, answer).await).await;
    bot.becomes(&asked, &format!("Allowed once by <@{RILEY}>."))
        .await;
    bot.answers(&thread, 1).await;

    bot.change(json!({ "commands": "never" })).await;
    let says = |what: String| {
        let thread = thread.clone();
        move |discord: &support::discord::Discord| {
            let mut states = discord.states(&thread).into_iter();
            states.any(|one| one.contains(&what)).then_some(())
        }
    };
    bot.writes(bot.riley(), &session, "shell: sleep 600\nsay: Never")
        .await;
    discord.wait_for("some work", says("1 step".into())).await;
    done(
        bot.riley()
            .post(&format!("{session}/stop"), json!({}))
            .await,
    )
    .await;
    let stopped = format!("Stopped by <@{RILEY}>. Write here to go on.");
    discord.wait_for("who stopped it", says(stopped)).await;
}

#[tokio::test]
async fn work_that_the_owner_takes_over_needs_no_role() {
    let bot = with_roles(&[]).await;
    bot.is_known_as(RILEY, "Riley").await;
    bot.discord.give_role(ALEX, TEAM);
    let text = format!("<@{BOT}> say: Hello");
    let thread = bot.discord.write(ALEX, GENERAL, &text);
    bot.answers(&thread, 1).await;
    bot.is_done(&thread).await;
    let session = bot.session().await;
    let text = "shell: sleep 600\nsay: Never";
    bot.writes(bot.riley(), &session, text).await;
    bot.discord.wait_for_state(&thread, "1 step").await;
    bot.discord.take_role(ALEX, TEAM);
    bot.still_works(&thread).await;
}

#[tokio::test]
async fn only_the_owner_hears_that_a_thread_of_discord_slept() {
    let bot = Fern::with(&[("SWARM_TEST_SLEEP_LOOKS", "1")]).await;
    let bot = bot.set_up().await;
    bot.is_known_as(RILEY, "Riley").await;
    let discord = &bot.discord;
    let thread = bot.asks("shell: nohup sleep 98765 >/dev/null 2>&1 &\nsay: One");
    bot.answers(&thread, 1).await;
    bot.is_done(&thread).await;
    let session = bot.session().await;

    // Someone in the thread wakes it up, and then its owner from the swarm.
    for count in [2, 3] {
        bot.place.an_hour_passes().await;
        let asleep = "sandboxes WHERE asleep_since IS NOT NULL AND reported = 'stopped'";
        let sleeps = async {
            while bot.count(asleep).await != "1" {
                sleep(Duration::from_millis(200)).await;
            }
        };
        timeout(Duration::from_secs(40), sleeps).await.unwrap();
        if count == 2 {
            discord.write(RILEY, &thread, "say: Two");
        } else {
            bot.writes(bot.riley(), &session, "say: Three").await;
        }
        let is_there = |entries: &[Value]| of(entries, "ended").len() == count;
        let entries = until_by(&bot.place, bot.riley(), &session, 0, is_there).await;
        let woke = of(&entries, "woke");
        assert_eq!(woke.len(), count - 1, "{entries:?}");
        assert_eq!(woke[0]["ended"], "These ended when it fell asleep: sleep.");
        discord
            .wait_for("the end", |discord| {
                let states = discord.states(&thread);
                let are_done = states.iter().all(|one| one == "-# Done.");
                (states.len() == count && are_done).then_some(())
            })
            .await;
    }
    // A state and an answer for each turn, what its owner wrote, and nothing else.
    sleep(Duration::from_secs(4)).await;
    let posts = discord.posts(&thread);
    assert_eq!(posts.len(), 7, "{posts:#?}");
    let said = json!(posts).to_string();
    assert!(
        !said.contains("asleep") && !said.contains("98765"),
        "{said}"
    );
}

#[tokio::test]
async fn a_refused_text_of_an_owner_leaves_the_work_with_the_role() {
    let mut bot = with_roles(&[]).await;
    bot.is_known_as(RILEY, "Riley").await;
    bot.discord.give_role(ALEX, TEAM);
    let text = format!("<@{BOT}> say: Hello");
    let thread = bot.discord.write(ALEX, GENERAL, &text);
    bot.answers(&thread, 1).await;
    bot.is_done(&thread).await;
    let session = bot.session().await;
    let home = &mut bot.place.home;
    home.kill_worker().await;
    home.alex.wait_until_online(&home.host, false).await;
    let said = json!({ "text": "say: Never" });
    let answer = home.riley.post(&format!("{session}/prompts"), said).await;
    let reason = refused(answer, StatusCode::CONFLICT).await;
    assert!(reason.contains("offline"), "{reason}");
    let still = format!("bot_threads WHERE let_in_by = 'role' AND asked_by = '{ALEX}'");
    assert_eq!(bot.count(&still).await, "1");
    assert_eq!(bot.answers(&thread, 1).await, ["Hello"]);
}

#[tokio::test]
async fn someone_in_a_direct_message_in_discord_hears_first_that_the_owner_reads_along() {
    let bot = Fern::new().await;
    let discord = &bot.discord;
    // The owner is someone else than who writes there.
    bot.is_known_as(ALEX, "Ash").await;
    bot.guest("person", RILEY, json!({})).await;
    discord.write(RILEY, DIRECT, "say: Hello");
    bot.answers(DIRECT, 1).await;
    bot.is_done(DIRECT).await;
    assert_eq!(discord.posts(DIRECT)[0]["content"], OWNER_READS);
    let session = bot.session().await;
    bot.writes(bot.riley(), &session, "say: From the owner")
        .await;
    bot.answers(DIRECT, 3).await;
    bot.is_done(DIRECT).await;

    // Another conversation is no reason to say it again. The owner can't go on with the one before, because the answer
    // would come in the middle of this one.
    discord.write(RILEY, DIRECT, "new");
    discord
        .wait_for_state(DIRECT, "This is a new conversation.")
        .await;
    let path = format!("{session}/prompts");
    let prompt = json!({ "text": "say: Never" });
    let answer = bot.riley().post(&path, prompt).await;
    assert_eq!(answer.status(), StatusCode::NOT_FOUND);
    let left = bot.riley().json("/bots/sessions").await;
    assert_eq!(left["sessions"], json!([]));
    discord.write(RILEY, DIRECT, "say: Bye");
    bot.answers(DIRECT, 4).await;
    bot.is_done(DIRECT).await;
    assert_ne!(bot.session().await, session);
    let owners = "**Ash wrote on the swarm's web page:**\n\nsay: From the owner";
    let expected = ["Hello", owners, "From the owner", "Bye"];
    assert_eq!(discord.answers(DIRECT), expected);
    let told = discord.states(DIRECT).into_iter();
    assert_eq!(told.filter(|one| one == OWNER_READS).count(), 1);
}

#[tokio::test]
async fn a_thread_of_discord_hears_only_once_that_its_agent_is_done() {
    let bot = Fern::new().await;
    bot.is_known_as(RILEY, "Riley").await;
    let thread = bot.asks("say: Hello");
    bot.is_done(&thread).await;
    stopped_before_its_title(&bot.place, &bot.session().await, None).await;
    assert_eq!(bot.discord.states(&thread), ["-# Done."]);
}
