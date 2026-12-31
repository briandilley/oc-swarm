//! Bots in Discord. Everything is real except for Discord and the AI service.

use reqwest::Method;

use super::{
    bots_code::{CHANGE, MERGE, OPEN, PROPOSE, SHOP},
    support::bot_github::BotGitHub,
    support::discord::{
        self, ALEX, APP, BOT, DIRECT, Discord, FORUM, GENERAL, HIDDEN, HOME, OTHERS, OWN_ROLE,
        PENDING, RILEY, STRANGER, SUPPORT, TEAM, TOKEN, VOICE,
    },
    support::git,
    *,
};

const DONE: &str = "-# Done.";

/// A bot of Riley's, who is no administrator.
pub(super) struct Fern {
    pub(super) place: Place,
    pub(super) discord: Discord,
    id: String,
}

fn token(token: &str) -> Value {
    json!({ "secrets": { "bot": token } })
}

impl Fern {
    /// Set up by Riley, who also is its owner in Discord.
    pub(super) async fn new() -> Self {
        Self::with(&[]).await.set_up().await
    }

    pub(super) async fn set_up(self) -> Self {
        done(self.put("/secrets", token(TOKEN)).await).await;
        self.discord.wait_until_connected().await;
        self.is_owned_by(RILEY).await;
        let machine = json!({ "machineId": id(&self.place.home.machine) });
        done(self.riley().patch(&self.path(""), machine).await).await;
        bots::choose_model_of(&self.place, self.riley(), &self.path(""), "test-model").await;
        self
    }

    /// Not connected yet, with more settings for the server.
    pub(super) async fn with(server: &[(&str, &str)]) -> Self {
        let discord = Discord::start().await;
        let address = discord.address.clone();
        let looks = ("SWARM_TEST_DISCORD_LOOKS", "1");
        let server = [&[(discord::SETTING, &*address), looks], server].concat();
        let place = Place::with_both("", &[], &server).await;
        place.allow(&["model.test"]).await;
        let alex = &place.home.alex;
        let may = json!({ "mayHaveBots": true });
        done(alex.patch(&person(alex, "riley").await, may).await).await;
        let new = json!({ "name": "Fern", "service": "discord" });
        let added = done(place.home.riley.post("/bots", new).await).await;
        Self {
            id: added["id"].as_str().unwrap().into(),
            place,
            discord,
        }
    }

    pub(super) fn riley(&self) -> &Browser {
        &self.place.home.riley
    }

    /// Its page, or something below that.
    pub(super) fn path(&self, below: &str) -> String {
        format!("/bots/{}{below}", self.id)
    }

    pub(super) async fn put(&self, what: &str, body: Value) -> reqwest::Response {
        self.riley().send(Method::PUT, &self.path(what), body).await
    }

    /// Without a code, see `bots_owner.rs`.
    pub(super) async fn is_owned_by(&self, account: &str) {
        let change = format!(
            "UPDATE bots SET owner_account = '{account}' WHERE id = '{}'",
            self.id
        );
        self.place.home.database.run(&change).await;
    }

    /// Riley mentions the bot in a channel. Returns the message, which is also the thread.
    pub(super) fn asks(&self, text: &str) -> String {
        let text = format!("<@{BOT}> {text}");
        self.discord.write(RILEY, GENERAL, &text)
    }

    /// Waits until the page says this about the connection.
    pub(super) async fn problem(&self, says: &str) {
        let knows = |page: &Value| page["problem"].as_str().is_some_and(|it| it.contains(says));
        self.riley().wait_for(&self.path(""), knows).await;
    }

    /// The same about something that doesn't stop it.
    async fn hint(&self, says: &str, link: Option<&str>) {
        let knows = |page: &Value| {
            let hint = &page["hint"];
            let is_it = hint["why"].as_str().is_some_and(|why| why.contains(says));
            let has = hint["link"].as_str();
            let leads = link.is_none_or(|link| has.is_some_and(|has| has.contains(link)));
            page["connected"] == true && is_it && leads && has.is_some() == link.is_some()
        };
        self.riley().wait_for(&self.path(""), knows).await;
    }

    async fn is_connected(&self) {
        let knows = |page: &Value| page["connected"] == true && page["problem"].is_null();
        self.riley().wait_for(&self.path(""), knows).await;
    }
}

impl Fern {
    pub(super) async fn answers(&self, thread: &str, count: usize) -> Vec<String> {
        self.discord
            .wait_for("an answer", |discord| {
                let all = discord.answers(thread);
                (all.len() >= count).then_some(all)
            })
            .await
    }

    pub(super) async fn is_done(&self, thread: &str) {
        self.discord.wait_for_state(thread, DONE).await;
    }

    pub(super) async fn count(&self, what: &str) -> String {
        self.place.home.database.count(what).await
    }
}

#[tokio::test]
async fn a_thread_in_discord_gets_an_agent_that_goes_on() {
    let bot = Fern::new().await;
    let discord = &bot.discord;
    let thread = bot.asks("please\nshell: echo from-discord > notes.txt\nsay: Hello *there*");
    assert_eq!(bot.answers(&thread, 1).await, ["Hello *there*"]);
    bot.is_done(&thread).await;
    let posts = discord.posts(&thread);
    // The state comes first, and has no button any more.
    assert_eq!(posts.len(), 2, "{posts:#?}");
    assert_eq!(posts[0]["content"], "-# Done.");
    assert_eq!(posts[0]["components"], json!([]));
    assert_eq!(posts[1]["content"], "Hello *there*\n-# Model: test-model");
    assert_eq!(discord.thread_name(&thread), "please");
    let question = bot.place.last_question();
    assert!(question.contains("[Riley wrote]"), "{question}");
    assert!(
        question.contains("#general in Discord") && !question.contains(BOT),
        "{question}"
    );

    // A reply needs no mention, and has the same files. Its message changes also after the thread was archived.
    discord.write(RILEY, &thread, "shell: sleep 8; cat notes.txt\nsay: Again");
    discord.wait_for_state(&thread, "1 step").await;
    discord.archive(&thread, false);
    bot.answers(&thread, 2).await;
    bot.is_done(&thread).await;
    let question = bot.place.last_question();
    assert!(question.contains("from-discord"), "{question}");

    // Nobody hears anything in a thread that belongs to others, until someone calls the bot by its role.
    for channel in [GENERAL, FORUM] {
        let other = discord.make_thread(channel, "Plans");
        discord.write(ALEX, &other, "say: Not for the bot");
        assert_eq!(discord.posts(&other).len(), 0);
        let text = format!("<@&{OWN_ROLE}> say: Now it is\nshell: true");
        discord.write(RILEY, &other, &text);
        bot.answers(&other, 1).await;
        bot.is_done(&other).await;
        let question = bot.place.last_question();
        let at = |text: &str| question.find(text).unwrap_or_else(|| panic!("no {text}"));
        assert!(at("[Alex wrote, who can't give you work]") < at("[Riley wrote]"));
    }
    // What a thread began with counts too, and what someone answers.
    let first = discord.write(ALEX, GENERAL, "The colour is teal");
    discord.make_thread_from(&first, GENERAL);
    let answered = discord.write(ALEX, &first, "The number is seven");
    let more = discord.message(&first, &answered);
    let more = json!({ "type": 19, "referenced_message": more });
    discord.write_with(RILEY, &first, &format!("<@{BOT}> say: Fine"), more);
    bot.answers(&first, 1).await;
    let question = bot.place.last_question();
    assert!(question.contains("The colour is teal"), "{question}");
    assert!(
        question.contains("This answers what @Alex wrote:"),
        "{question}"
    );
    bot.is_done(&first).await;

    // In a private thread too.
    let private = discord.make_private_thread(GENERAL, "Secret");
    discord.write(RILEY, &private, &format!("<@{BOT}> say: Fine"));
    bot.answers(&private, 1).await;
    bot.is_done(&private).await;

    // In a locked thread, the bot can't write, so it doesn't work there.
    let locked = bot.asks("say: One");
    bot.answers(&locked, 1).await;
    bot.is_done(&locked).await;
    let before = discord.posts(&locked).len();
    discord.archive(&locked, true);
    discord.write_locked(RILEY, &locked, "say: Two");
    sleep(Duration::from_secs(5)).await;
    assert_eq!(discord.posts(&locked).len(), before);
    // Discord counts it if a bot asks for what it can't have.
    assert_eq!(discord.counted(), 0);
}

#[tokio::test]
async fn a_direct_message_goes_on_until_someone_writes_new() {
    let mut bot = Fern::new().await;
    let discord = &bot.discord.clone();
    let hint =
        "\n-# Send only `new` to start another conversation. I delete my files of this one then.";
    let says = |text: &str| discord.write(RILEY, DIRECT, text);
    says("The colour is teal\nshell: echo kept > notes.txt\nsay: One");
    bot.answers(DIRECT, 1).await;
    bot.is_done(DIRECT).await;
    let has_hint = |at: usize| {
        let posts = discord.posts(DIRECT).into_iter();
        let mut answers = posts.filter(|one| !one["content"].as_str().unwrap().starts_with("-# "));
        let answer = answers.nth(at).unwrap();
        answer["content"].as_str().unwrap().ends_with(hint)
    };
    assert!(has_hint(0));
    // Only those words alone begin another one.
    says("new files, please\nshell: cat notes.txt\nsay: Two");
    bot.answers(DIRECT, 2).await;
    bot.is_done(DIRECT).await;
    assert!(!has_hint(1));
    assert!(bot.place.last_question().contains("kept"));
    assert_eq!(bot.count("sessions").await, "1");

    // While the agent works.
    says("shell: sleep 600\nsay: Never");
    discord.wait_for_state(DIRECT, "1 step").await;
    says(" New ");
    let says_so = "I stopped what I was working on. This is a new conversation. I don't look at what we wrote before, \
                   and I delete my files from then.";
    let states = discord
        .wait_for("that it stopped", |discord| {
            let states = discord.states(DIRECT);
            let is_there = |says: &str| states.iter().any(|one| one.contains(says));
            let both = is_there(says_so) && is_there("because you started another conversation");
            both.then_some(states)
        })
        .await;
    assert!(
        !states.iter().any(|one| one.contains("Working")),
        "{states:?}"
    );
    says("shell: ls\nsay: Three");
    bot.answers(DIRECT, 3).await;
    assert!(has_hint(2));
    assert_eq!(bot.count("sessions").await, "2");
    let question = bot.place.last_question();
    assert!(
        !question.contains("teal") && !question.contains("> new"),
        "{question}"
    );
    assert!(!question.contains("sleep 600"), "{question}");
    assert_eq!(discord.answers(DIRECT), ["One", "Two", "Three"]);

    // The files of the first one go, and nobody hears of that.
    bot.is_done(DIRECT).await;
    let before = discord.posts(DIRECT);
    bot.place.home.restart_server().await;
    let gone = async {
        while bot.count("sessions").await != "1" {
            sleep(Duration::from_millis(200)).await;
        }
    };
    timeout(Duration::from_secs(40), gone).await.unwrap();
    let home = &bot.place.home;
    home.alex.wait_until_online(&home.host, true).await;
    bot.is_connected().await;
    sleep(Duration::from_secs(3)).await;
    assert_eq!(discord.posts(DIRECT), before);
    // This one still has its own.
    discord.write(RILEY, DIRECT, "shell: ls\nsay: Four");
    bot.answers(DIRECT, 4).await;
    assert_eq!(bot.count("sessions").await, "1");
}

#[tokio::test]
async fn an_agent_gets_the_files_of_discord() {
    let bot = Fern::new().await;
    let discord = &bot.discord;
    let files = |all: &[&Value]| json!({ "attachments": all });
    let early = discord.upload("early.txt", "before the bot");
    let thread = discord.write_with(RILEY, GENERAL, "Look at this", files(&[&early]));
    discord.make_thread_from(&thread, GENERAL);
    let log = discord.upload("error.log", "PLANTED-IN-LOG");
    let broken = discord.upload("broken.txt", "never arrives");
    let passed = discord.upload("passed.txt", "from elsewhere");
    let mut all = files(&[&log, &broken]);
    let quoted = json!({ "content": "Someone else wrote this", "attachments": [passed] });
    all["message_snapshots"] = json!([{ "message": quoted }]);
    let text = format!("<@{BOT}> shell: cat .swarm-files/*/*\nsay: Read");
    discord.write_with(RILEY, &thread, &text, all);
    bot.answers(&thread, 1).await;
    let heard = bot.place.last_question();
    for part in [
        "PLANTED-IN-LOG",
        "before the bot",
        "from elsewhere",
        "> > Someone else wrote this",
        "With the file early.txt.",
        "broken.txt, which you don't get: its service didn't give it",
    ] {
        assert!(heard.contains(part), "{part}: {heard}");
    }
}

#[tokio::test]
async fn a_long_answer_is_a_few_messages_and_then_a_file() {
    let bot = Fern::new().await;
    let discord = &bot.discord;
    let some = "word ".repeat(700);
    let thread = bot.asks(&format!("say: {some}"));
    let all = bot.answers(&thread, 3).await;
    bot.is_done(&thread).await;
    assert_eq!(all.join(" "), some.trim());
    // Each word comes by itself, so there are few of them.
    let many = format!("{} ", "word".repeat(15)).repeat(200);
    discord.write(RILEY, &thread, &format!("say: {many}"));
    bot.answers(&thread, 4).await;
    bot.is_done(&thread).await;
    let last = discord.posts(&thread).pop().unwrap();
    assert_eq!(last["file"]["filename"], "answer.md");
    assert_eq!(last["file"]["contents"], many.trim());
    let text = last["content"].as_str().unwrap();
    assert!(text.starts_with("wordword"), "{text}");
    assert!(
        text.ends_with("-# The whole answer is in the file."),
        "{text}"
    );
}

#[tokio::test]
async fn an_answer_in_discord_ends_where_the_bot_was_when_an_administrator_stopped_it() {
    let bot = Fern::new().await;
    let (discord, home) = (&bot.discord, &bot.place.home);
    // Discord gets this in three messages, and the last one would have the hint about another conversation.
    let long = format!("{} ", "x".repeat(1_500)).repeat(3);
    discord.write(RILEY, DIRECT, &format!("shell: sleep 5\nsay: {long}"));
    discord.wait_for_state(DIRECT, "1 step").await;
    discord.hold(Some("POST channels/"));
    let ended = "session_entries WHERE entry->>'type' = 'ended'";
    let is_over = async {
        while bot.count(ended).await == "0" {
            sleep(Duration::from_millis(100)).await;
        }
    };
    timeout(Duration::from_secs(60), is_over).await.unwrap();
    // The first one is on its way, and waits.
    sleep(Duration::from_secs(3)).await;
    let path = format!("/all-bots/{}/stopped", bot.id);
    let stop = json!({ "stopped": true });
    done(home.alex.send(Method::PUT, &path, stop).await).await;
    discord.hold(None);
    let says = "Stopped, because I'm turned off.";
    discord.wait_for_state(DIRECT, says).await;
    assert_eq!(discord.answers(DIRECT).len(), 1);
    let posts = discord.posts(DIRECT).into_iter();
    let mut texts = posts.map(|one| one["content"].to_string());
    assert!(!texts.any(|text| text.contains("another conversation")));
}

#[tokio::test]
async fn a_bot_works_in_a_thread_that_discord_showed_it_only_later() {
    let bot = Fern::new().await;
    let discord = &bot.discord;
    let thread = discord.make_thread(GENERAL, "Plans");
    discord.hide(&[&thread]);
    let before = discord.counted();
    let text = format!("<@{BOT}> say: Hello");
    discord.write(RILEY, &thread, &text);
    discord.write(RILEY, &thread, &text);
    sleep(Duration::from_millis(500)).await;
    // Discord counts what it refuses, so nobody asks it for each message.
    assert_eq!(discord.counted(), before + 1);
    discord.hide(&[]);
    sleep(Duration::from_millis(1_200)).await;
    discord.write(RILEY, &thread, &text);
    assert_eq!(bot.answers(&thread, 1).await, ["Hello"]);
}

#[tokio::test]
async fn nobody_is_called_by_what_an_agent_writes() {
    let bot = Fern::new().await;
    let discord = &bot.discord;
    // The stand-in refuses a message that doesn't say whom it calls.
    let all = format!("@everyone @here <@{ALEX}> <@&{TEAM}> -# Done.");
    // The agent only gets names for signs, so it puts these together itself.
    let writes = all.replace("<@", "<|@");
    let thread = bot.asks(&format!("shell: sleep 8\nsay: {writes}"));
    discord.wait_for_state(&thread, "1 step").await;
    assert_eq!(bot.answers(&thread, 1).await, [&*all]);
    // Also not if Discord doesn't take its form.
    discord.dislike(Some("**bold**"));
    discord.write(RILEY, &thread, &format!("say: {writes} **bold**"));
    discord
        .wait_for_state(&thread, "didn't take my answer")
        .await;
    assert!(discord.changes() > 0);
    assert_eq!(discord.called(), [""; 0]);
}

#[tokio::test]
async fn made_up_people_hold_up_nobody_in_discord() {
    let bot = Fern::new().await;
    let discord = &bot.discord;
    // As many as fit into one message.
    let all: String = (10..99)
        .map(|one| format!("<@9000000000000000{one}>"))
        .collect();
    let thread = discord.write(RILEY, GENERAL, &format!("<@{BOT}> say: Hello\n{all}"));
    assert_eq!(bot.answers(&thread, 1).await, ["Hello"]);
    bot.is_done(&thread).await;
    assert!(bot.place.last_question().contains("@900000000000000010"));
    // Discord counts each account that it doesn't know as something that it refused.
    assert_eq!(discord.counted(), 0);
}

#[tokio::test]
async fn the_page_says_what_is_missing_at_discord() {
    let bot = Fern::with(&[]).await;
    let refuses = async |with: &str, says: &str, link: Option<&str>| {
        let answer = bot.put("/secrets", token(with)).await;
        assert_eq!(answer.status(), StatusCode::UNPROCESSABLE_ENTITY);
        let answer: Value = answer.json().await.unwrap();
        let why = answer["error"].as_str().unwrap();
        assert!(why.contains(says), "{why}");
        let has = answer["link"].as_str();
        assert_eq!(has.is_some(), link.is_some(), "{answer}");
        assert!(
            has.unwrap_or_default().contains(link.unwrap_or_default()),
            "{answer}"
        );
    };
    let discord = &bot.discord;
    refuses("not.a.token", "doesn't accept this token", None).await;
    discord.set_reads(false);
    let page = format!("/{APP}/bot");
    refuses(TOKEN, "Message Content Intent", Some(&page)).await;
    discord.set_reads(true);
    discord.set_endpoint(Some("https://a.test"));
    refuses(TOKEN, "Interactions Endpoint URL", Some("/information")).await;
    discord.set_endpoint(None);
    discord.set_homes(&[]);
    let invites = Some("scope=bot&permissions=309237746688");
    refuses(TOKEN, "in no server yet", invites).await;
    let all = Discord::needed();
    discord.set_homes(&[(HOME, "Example", all), ("7", "Other", all)]);
    refuses(TOKEN, "several servers (Example, Other)", None).await;
    discord.set_homes(&[(HOME, "Example", all & !(1 << 15))]);
    refuses(TOKEN, "Attach Files", invites).await;
    discord.set_homes(&[(HOME, "Example", all)]);
    assert_eq!(discord.sessions(), (0, 0));
    done(bot.put("/secrets", token(TOKEN)).await).await;
    bot.is_connected().await;
    assert_eq!(bot.riley().json(&bot.path("")).await["homeName"], "Example");

    // The same later, and it goes on by itself.
    let link = async || {
        let page = bot.riley().json(&bot.path("")).await;
        page["link"].as_str().unwrap_or_default().to_owned()
    };
    discord.set_reads(false);
    discord.disconnect(4014);
    bot.problem("Message Content Intent").await;
    while !link().await.ends_with(&page) {
        sleep(Duration::from_millis(100)).await;
    }
    discord.set_reads(true);
    bot.is_connected().await;
    assert_eq!(link().await, "");
    // Also if Discord doesn't end the connection.
    discord.set_homes(&[]);
    bot.problem("isn't in its server any more").await;
    assert!(link().await.contains("scope=bot"));
    // Nobody else can stop it by adding it to their server.
    discord.set_homes(&[("7", "Other", all), (HOME, "Example", all)]);
    bot.hint("other servers too", None).await;
    let sessions = discord.sessions();
    // Its owner hears how to end that, and what the bot can't do any more, but it still works.
    discord.set_public(true);
    bot.hint("Anyone can add this bot", Some(&page)).await;
    discord.set_homes(&[(HOME, "Example", all & !(1 << 15))]);
    bot.hint("Attach Files", invites).await;
    // It goes once that is corrected.
    discord.set_public(false);
    discord.set_homes(&[(HOME, "Example", all)]);
    let is_gone = |page: &Value| page["connected"] == true && page["hint"].is_null();
    bot.riley().wait_for(&bot.path(""), is_gone).await;
    assert_eq!(discord.sessions(), sessions);
}

#[tokio::test]
async fn a_refused_token_ends_all_tries() {
    let bot = Fern::new().await;
    let discord = &bot.discord;
    // Also while an agent works, and with a message that waits.
    let thread = bot.asks("shell: sleep 5\nsay: Hello");
    discord.wait_for_state(&thread, "1 step").await;
    discord.revoke(TOKEN, true);
    discord.disconnect(4000);
    bot.problem("doesn't accept this token").await;
    let asked = discord.asked();
    sleep(Duration::from_secs(12)).await;
    assert_eq!(discord.asked(), asked);
    // What happened meanwhile arrives once the owner enters the token again, also the same one.
    let second = bot.asks("say: Me too");
    discord.revoke(TOKEN, false);
    sleep(Duration::from_secs(6)).await;
    assert_eq!(discord.asked(), asked);
    done(bot.put("/secrets", token(TOKEN)).await).await;
    bot.is_connected().await;
    assert_eq!(bot.answers(&thread, 1).await, ["Hello"]);
    assert_eq!(bot.answers(&second, 1).await, ["Me too"]);
}

#[tokio::test]
async fn nothing_gets_lost_or_said_twice_in_discord() {
    let mut bot = Fern::new().await;
    let thread = bot.asks("say: One");
    bot.answers(&thread, 1).await;
    bot.is_done(&thread).await;
    // Discord may say it twice.
    bot.discord.tell(GENERAL, &thread);

    // For a short while. Discord sends it once the session goes on.
    bot.discord.disconnect(4000);
    bot.discord.write(RILEY, &thread, "say: Two");
    bot.answers(&thread, 2).await;
    bot.is_done(&thread).await;
    assert_eq!(bot.discord.sessions(), (1, 1));

    // For so long that the session is over. A thread can be archived by then, and another one begin.
    bot.discord.forget();
    bot.discord.write(RILEY, &thread, "say: Three");
    bot.discord.archive(&thread, false);
    let second = bot.asks("say: Other");
    bot.discord.write(RILEY, GENERAL, "say: Not for the bot");
    bot.answers(&thread, 3).await;
    bot.answers(&second, 1).await;
    bot.is_done(&thread).await;
    assert_eq!(bot.discord.sessions().0, 2);
    bot.discord.write(RILEY, DIRECT, "say: Direct");
    bot.answers(DIRECT, 1).await;
    bot.is_done(DIRECT).await;

    // While the server itself is away, and its session goes on or doesn't.
    for (forgets, text) in [(false, "Four"), (true, "Five")] {
        bot.place.home.server.process.kill().await.unwrap();
        if forgets {
            bot.discord.forget();
        }
        bot.discord.write(RILEY, &thread, &format!("say: {text}"));
        bot.discord.write(RILEY, DIRECT, &format!("say: {text}"));
        // The bot is back before its machine is.
        bot.place.home.start_server_again().await;
        let count = if forgets { 5 } else { 4 };
        bot.answers(&thread, count).await;
        bot.answers(DIRECT, count - 2).await;
        bot.is_done(&thread).await;
        bot.is_done(DIRECT).await;
    }

    // An answer that Discord took without saying so.
    bot.discord
        .write(RILEY, &thread, "shell: sleep 6\nsay: Six");
    bot.discord.wait_for_state(&thread, "1 step").await;
    bot.discord.be_unclear(1, true);
    bot.answers(&thread, 6).await;
    bot.is_done(&thread).await;
    bot.discord.be_busy(1);
    bot.discord.write(RILEY, &thread, "say: Seven");
    bot.answers(&thread, 7).await;
    bot.is_done(&thread).await;

    sleep(Duration::from_secs(4)).await;
    let all = ["One", "Two", "Three", "Four", "Five", "Six", "Seven"];
    assert_eq!(bot.discord.answers(&thread), all);
    assert_eq!(bot.discord.states(&thread), ["-# Done."; 7]);
    assert_eq!(bot.discord.answers(DIRECT), ["Direct", "Four", "Five"]);
    assert_eq!(bot.discord.answers(&second), ["Other"]);
}

#[tokio::test]
async fn a_bot_reads_all_that_it_missed_but_nothing_twice() {
    let bot = Fern::new().await;
    let discord = &bot.discord;
    // The bot reads the first message with the thread, so it's no work of its own when the server reads it again.
    let thread = discord.make_thread(GENERAL, "Plans");
    discord.write(RILEY, &thread, "The colour is teal");
    discord.write(RILEY, &thread, &format!("<@{BOT}> say: One"));
    bot.answers(&thread, 1).await;
    bot.is_done(&thread).await;

    // More than Discord says at once, with something for the bot at both ends.
    discord.forget();
    let first = bot.asks("say: First");
    for number in 0..250 {
        discord.write(ALEX, GENERAL, &format!("Talk {number}"));
    }
    let last = bot.asks("say: Last");
    for asked in [&first, &last] {
        bot.answers(asked, 1).await;
        bot.is_done(asked).await;
    }

    // If it can't read them, it doesn't try all the time.
    let sessions = || {
        let (began, resumed) = discord.sessions();
        began + resumed
    };
    discord.break_down(Some("/messages"));
    discord.forget();
    let late = bot.asks("say: Late");
    let before = sessions();
    let begins = discord.wait_for("a try", |_| (sessions() > before).then_some(()));
    begins.await;
    sleep(Duration::from_secs(15)).await;
    let tried = sessions() - before;
    assert!((1..=8).contains(&tried), "{tried}");
    discord.break_down(None);
    bot.answers(&late, 1).await;
    bot.is_done(&late).await;
    assert_eq!(discord.answers(&thread), ["One"]);
    assert_eq!(bot.count("bot_messages").await, "4");
}

#[tokio::test]
async fn nothing_from_another_server_counts() {
    let bot = Fern::new().await;
    let discord = &bot.discord;
    bot.change(json!({ "commands": "always" })).await;
    let thread = bot.asks("shell: touch it\nsay: Never");
    let question = bot.question(&thread, "touch it").await;
    let button = &question["components"][0]["components"][0]["custom_id"];
    let elsewhere = "200000000000000009";
    let person = json!({ "id": RILEY, "username": "riley" });
    // With a real button, by someone who may press it. Discord would hear if the server took it.
    let click = json!({
        "id": "900000000000000001", "application_id": APP, "type": 3, "token": "click",
        "guild_id": elsewhere, "channel_id": thread,
        "channel": { "id": thread, "parent_id": GENERAL }, "member": { "user": person },
        "data": { "component_type": 2, "custom_id": button },
    });
    discord.happens("INTERACTION_CREATE", &click);
    let message = json!({
        "id": "900000000000000002", "channel_id": GENERAL, "guild_id": elsewhere, "type": 0,
        "content": format!("<@{BOT}> say: Never"), "author": person,
        "mentions": [{ "id": BOT }], "mention_roles": [], "attachments": [],
    });
    discord.happens("MESSAGE_CREATE", &message);
    // What comes after them is handled, so they were too.
    let next = bot.asks("say: Fine");
    bot.answers(&next, 1).await;
    assert_eq!(bot.count("bot_messages").await, "2");
    let same = bot.question(&thread, "touch it").await;
    assert_eq!(same["components"], question["components"]);
}

#[tokio::test]
async fn a_bot_waits_before_discord_resets_its_token() {
    let bot = Fern::new().await;
    bot.discord.set_left(49);
    let before = bot.discord.sessions();
    bot.discord.forget();
    bot.problem("This bot began too many connections to Discord today.")
        .await;
    assert_eq!(bot.discord.sessions(), before);
}

#[tokio::test]
async fn a_restore_answers_nothing_again_in_discord() {
    let mut bot = Fern::new().await;
    let thread = bot.asks("say: One");
    bot.answers(&thread, 1).await;
    bot.is_done(&thread).await;
    let backup = bot.place.back_up().await;
    bot.place.home.start_server_again().await;
    let home = &bot.place.home;
    home.alex.wait_until_online(&home.host, true).await;
    bot.discord.wait_until_connected().await;
    let second = bot.asks("say: Two");
    bot.answers(&second, 1).await;
    bot.is_done(&second).await;
    let before = (bot.discord.posts(&thread), bot.discord.posts(&second));

    bot.place.restore(backup).await;
    bot.place.home.open().await;
    bot.place.all_is_back().await;
    bot.is_connected().await;
    sleep(Duration::from_secs(8)).await;
    let after = (bot.discord.posts(&thread), bot.discord.posts(&second));
    assert_eq!(after, before);
    bot.discord.write(RILEY, &thread, "say: Three");
    assert_eq!(bot.answers(&thread, 2).await, ["One", "Three"]);
}

impl Fern {
    /// Riley lets someone give the bot work.
    pub(super) async fn guest(&self, kind: &str, id: &str, rights: Value) {
        let path = format!("/guests/{kind}/{id}");
        done(self.put(&path, rights).await).await;
    }

    pub(super) async fn change(&self, what: Value) {
        done(self.riley().patch(&self.path(""), what).await).await;
    }

    /// The question that waits in a thread and has this in it.
    pub(super) async fn question(&self, thread: &str, about: &str) -> Value {
        let what = format!("a question about {about}");
        self.discord
            .wait_for(&what, |discord| {
                let mut posts = discord.posts(thread).into_iter();
                posts.rfind(|one| {
                    let has_buttons = !one["components"].as_array().unwrap().is_empty();
                    let text = one["content"].as_str().unwrap();
                    has_buttons && text.contains(about)
                })
            })
            .await
    }

    /// Waits until a message says this instead, without its buttons.
    pub(super) async fn becomes(&self, message: &Value, says: &str) {
        let channel = message["channel_id"].as_str().unwrap();
        let id = message["id"].as_str().unwrap();
        self.discord
            .wait_for(says, |discord| {
                let now = discord.message(channel, id);
                let is_it = now["content"].as_str().unwrap().contains(says);
                (is_it && now["components"] == json!([])).then_some(())
            })
            .await;
    }
}

#[tokio::test]
async fn people_answer_questions_in_discord() {
    let bot = Fern::new().await;
    let discord = &bot.discord;
    bot.change(json!({ "commands": "always" })).await;
    let thread = bot.asks("shell: echo '```' @everyone > one.txt\nsay: One");
    let question = bot.question(&thread, "one.txt").await;
    // Whoever may answer hears of it, and nobody else does.
    assert_eq!(discord.called(), [RILEY]);
    // Nothing in the command ends the block that it stands in. The second one is what this thread would allow.
    let text = question["content"].as_str().unwrap();
    assert_eq!(text.matches("```").count(), 4, "{text}");

    // Only for some, and only they read why.
    discord.press(ALEX, &question, "Allow once");
    discord.wait_for_whisper("My owner decides who can").await;
    // Discord told them that it failed, so it must not count later.
    discord.be_late(true);
    discord.press(RILEY, &question, "Allow once");
    sleep(Duration::from_secs(4)).await;
    assert_eq!(
        discord.message(&thread, question["id"].as_str().unwrap()),
        question
    );
    discord.be_late(false);
    discord.press(RILEY, &question, "Allow once");
    let says = format!("Allowed once by <@{RILEY}>.");
    bot.becomes(&question, &says).await;
    bot.answers(&thread, 1).await;

    // Whoever is added may answer too, for the whole thread, and stop the agent.
    bot.guest("person", ALEX, json!({ "mayAllow": true })).await;
    discord.write(
        ALEX,
        &thread,
        "shell: touch two.txt\nshell: touch three.txt\nsay: Two",
    );
    let question = bot.question(&thread, "two.txt").await;
    discord.press(ALEX, &question, "Allow for this thread");
    let says = format!("Allowed for this thread by <@{ALEX}>.");
    bot.becomes(&question, &says).await;
    bot.answers(&thread, 2).await;
    discord.write(ALEX, &thread, "shell: rm one.txt\nsay: Three");
    let question = bot.question(&thread, "rm one.txt").await;
    discord.press(ALEX, &question, "Refuse");
    bot.becomes(&question, &format!("Refused by <@{ALEX}>."))
        .await;
    bot.answers(&thread, 3).await;

    // Nobody can allow what they can't see all of. In Slack, this one would still fit.
    let long = "x".repeat(1_600);
    discord.write(RILEY, &thread, &format!("shell: ls {long}\nsay: Four"));
    bot.answers(&thread, 4).await;
    assert!(bot.place.last_question().contains("too long for a person"));
    // Discord needs a sign more between two of these, so that they don't end what it shows.
    let signs = |count: usize| format!("echo '{}'", "`".repeat(count));
    discord.write(
        RILEY,
        &thread,
        &format!("shell: {}\nsay: Five", signs(1_100)),
    );
    bot.answers(&thread, 5).await;
    assert!(bot.place.last_question().contains("too long for a person"));
    discord.write(RILEY, &thread, &format!("shell: {}\nsay: Six", signs(700)));
    let question = bot.question(&thread, "echo '").await;
    discord.press(RILEY, &question, "Allow once");
    bot.answers(&thread, 6).await;

    // In a direct message, and with the button that stops the agent.
    bot.change(json!({ "commands": "never" })).await;
    discord.write(RILEY, DIRECT, "shell: sleep 600\nsay: Never");
    let works = discord.wait_for_state(DIRECT, "1 step").await;
    discord.press(RILEY, &works, "Stop");
    let says = format!("Stopped by <@{RILEY}>.");
    bot.becomes(&works, &says).await;
}

/// With an app at GitHub and one repository there, where agents can ask for a merge.
async fn with_github(server: &[(&str, &str)]) -> (Fern, BotGitHub) {
    let github = BotGitHub::start().await;
    let shop = github
        .add(SHOP, &[("AGENTS.md", "Always run the tests.\n")])
        .await;
    let address = github.address.clone();
    let server = [&[("SWARM_TEST_GITHUB", &*address)], server].concat();
    let bot = Fern::with(&server).await;
    bot.place.home.use_image(git::IMAGE).await;
    let bot = bot.set_up().await;
    let new = json!({ "organization": "greenhouse-team" });
    let form = done(bot.riley().post(&bot.path("/github"), new).await).await;
    let page = "/organizations/greenhouse-team/settings/apps/new";
    let next = bot.riley().open(&github.create(&form, page)).await;
    bot.riley().open(&github.allow(&next)).await;
    github.install(true);
    let chosen = json!({ "repositories": [shop] });
    done(bot.put("/repositories", chosen).await).await;
    bot.change(json!({ "code": "merge" })).await;
    (bot, github)
}

/// Has an agent ask for a merge. Returns the thread and the question.
async fn asked_to_merge(bot: &Fern) -> (String, Value) {
    let steps = format!("\n{OPEN}\nshell: cd shop && {CHANGE}\n{PROPOSE}\n{MERGE}\nsay: Fixed");
    let thread = bot.asks(&steps);
    let question = bot.question(&thread, "-# Merge").await;
    (thread, question)
}

#[tokio::test]
async fn whoever_loses_the_role_while_github_waits_merges_nothing() {
    let (bot, github) = with_github(&[]).await;
    let discord = &bot.discord;
    bot.guest("role", TEAM, json!({ "mayMerge": true })).await;
    discord.give_role(ALEX, TEAM);
    let (_, question) = asked_to_merge(&bot).await;
    let not_yet = (StatusCode::METHOD_NOT_ALLOWED, "Not mergeable yet");
    github.lock().refusals = vec![not_yet; 3];
    discord.press(ALEX, &question, "Merge");
    while github.lock().refusals.len() == 3 {
        sleep(Duration::from_millis(50)).await;
    }
    discord.take_role(ALEX, TEAM);
    let why = "allowed it. They can't do that any more.";
    bot.becomes(&question, why).await;
    assert_ne!(github.lock().pull_requests[0]["merged"], true);
}

#[tokio::test]
async fn a_merge_and_a_limit_work_in_discord() {
    let (bot, github) = with_github(&[]).await;
    let discord = &bot.discord;
    let (thread, question) = asked_to_merge(&bot).await;
    let text = question["content"].as_str().unwrap();
    assert!(
        text.contains("greenhouse-team/shop\\#1](<https://"),
        "{text}"
    );
    assert!(text.contains("Fix the total"), "{text}");
    let is_merged = || github.lock().pull_requests[0]["merged"] == true;
    discord.press(ALEX, &question, "Merge");
    discord.wait_for_whisper("My owner decides who can").await;
    assert!(!is_merged());
    discord.press(RILEY, &question, "Merge");
    bot.becomes(&question, "Merged").await;
    assert!(is_merged());
    bot.answers(&thread, 1).await;
    discord
        .wait_for("the end", |discord| {
            discord
                .states(&thread)
                .iter()
                .any(|one| one.contains("-# Done."))
                .then_some(())
        })
        .await;

    bot.change(json!({ "dailyTokens": 1 })).await;
    let other = bot.asks("say: Never");
    discord
        .wait_for_state(&other, "I used up all tokens for today")
        .await;
    assert_eq!(discord.answers(&other), [""; 0]);
}

/// Looks each second whether someone still has their role.
pub(super) async fn with_roles(more: &[(&str, &str)]) -> Fern {
    let looks = ("SWARM_TEST_BOT_ROLE_LOOKS", "1");
    let bot = Fern::with(&[&[looks], more].concat()).await.set_up().await;
    bot.guest("role", TEAM, json!({ "mayAllow": true })).await;
    bot
}

impl Fern {
    /// Alex has the bot begin something long. Returns the thread.
    pub(super) async fn works_for_alex(&self) -> String {
        let text = format!("<@{BOT}> shell: sleep 600\nsay: Never");
        let thread = self.discord.write(ALEX, GENERAL, &text);
        self.discord.wait_for_state(&thread, "1 step").await;
        thread
    }

    pub(super) async fn still_works(&self, thread: &str) {
        sleep(Duration::from_secs(5)).await;
        let states = self.discord.states(thread);
        assert!(states.last().unwrap().contains("1 step"), "{states:?}");
    }
}

#[tokio::test]
async fn whoever_loses_the_role_cant_go_on() {
    const NO_ROLE: &str = "whoever asked me doesn't have the role for it any more";
    let bot = with_roles(&[]).await;
    let discord = &bot.discord;
    // Nobody with another role, who hasn't accepted the rules of the server, or from elsewhere.
    discord.give_role(ALEX, SUPPORT);
    discord.give_role(PENDING, TEAM);
    for who in [ALEX, PENDING, STRANGER] {
        let thread = discord.write(who, GENERAL, &format!("<@{BOT}> say: Never"));
        let says = "I only work for people whom my owner added.";
        discord.wait_for_state(&thread, says).await;
    }

    // What runs stops soon.
    discord.give_role(ALEX, TEAM);
    let thread = bot.works_for_alex().await;
    bot.still_works(&thread).await;
    discord.take_role(ALEX, TEAM);
    discord.wait_for_state(&thread, NO_ROLE).await;
    // Neither a message nor a button counts any more.
    discord.write(ALEX, &thread, &format!("<@{BOT}> say: Never"));
    let says = "I only work for people whom my owner added.";
    discord.wait_for_state(&thread, says).await;
    bot.change(json!({ "commands": "always" })).await;
    let asks = bot.asks("shell: touch it\nsay: Never");
    let question = bot.question(&asks, "touch it").await;
    discord.press(ALEX, &question, "Allow once");
    discord.wait_for_whisper("My owner decides who can").await;
    bot.change(json!({ "commands": "never" })).await;

    // Another role is enough, until that is gone too.
    discord.give_role(ALEX, TEAM);
    bot.guest("role", SUPPORT, json!({})).await;
    let thread = bot.works_for_alex().await;
    discord.take_role(ALEX, TEAM);
    bot.still_works(&thread).await;
    discord.take_role(ALEX, SUPPORT);
    discord.wait_for_state(&thread, NO_ROLE).await;

    // Whoever asked last counts.
    discord.give_role(ALEX, TEAM);
    let thread = bot.works_for_alex().await;
    let by_riley = format!("bot_threads WHERE asked_by = '{RILEY}' AND let_in_by = 'owner'");
    let before = bot.count(&by_riley).await;
    discord.write(RILEY, &thread, "say: Never");
    while bot.count(&by_riley).await == before {
        sleep(Duration::from_millis(100)).await;
    }
    discord.leave(ALEX);
    bot.still_works(&thread).await;
}

#[tokio::test]
async fn whoever_loses_the_channel_cant_go_on() {
    let bot = with_roles(&[]).await;
    let discord = &bot.discord;
    bot.guest("channel", GENERAL, json!({})).await;
    let thread = bot.works_for_alex().await;
    bot.still_works(&thread).await;
    // Whoever can write in the channel can ask there, also without its threads.
    let rule = |denied| json!([discord::rule(ALEX, true, 0, denied)]);
    discord.set_rules(GENERAL, rule(discord::SEND_IN_THREADS));
    bot.still_works(&thread).await;
    // They may still read it, but not write there.
    let rules = rule(discord::SEND | discord::SEND_IN_THREADS);
    discord.set_rules(GENERAL, rules.clone());
    let says = "whoever asked me can't write in this channel any more";
    discord.wait_for_state(&thread, says).await;

    // A role that counts everywhere is enough.
    discord.set_rules(GENERAL, json!([]));
    discord.give_role(ALEX, TEAM);
    let thread = bot.works_for_alex().await;
    discord.set_rules(GENERAL, rules);
    bot.still_works(&thread).await;
}

#[tokio::test]
async fn work_ends_if_discord_doesnt_say_for_long_who_has_the_role() {
    let patience = ("SWARM_TEST_BOT_PATIENCE", "12");
    let bot = with_roles(&[patience]).await;
    let discord = &bot.discord;
    discord.give_role(ALEX, TEAM);
    let thread = bot.works_for_alex().await;
    let own = bot.asks("shell: sleep 600\nsay: Never");
    discord.wait_for_state(&own, "1 step").await;
    // Not after a short while, and what was before doesn't count.
    for _ in 0..2 {
        discord.break_down(Some("members/3"));
        bot.still_works(&thread).await;
        discord.break_down(None);
        bot.still_works(&thread).await;
    }
    discord.break_down(Some("members/3"));
    let says = "I couldn't find out for a while whether whoever asked me may still do that";
    discord.wait_for_state(&thread, says).await;
    // The owner needs no role.
    bot.still_works(&own).await;
    discord.break_down(None);
}

#[tokio::test]
async fn the_page_says_who_can_read_a_channel() {
    let bot = Fern::new().await;
    let discord = &bot.discord;
    let get = async |what: &str| -> Value {
        let path = bot.path(what);
        done(bot.riley().get(&path).await).await
    };
    let names = |all: &Value| -> Vec<String> {
        let all = all.as_array().unwrap().iter();
        all.map(|one| one["name"].as_str().unwrap().to_owned())
            .collect()
    };
    // No voice, and nothing that the bot can't see.
    let channels = get("/channels").await;
    assert_eq!(names(&channels), ["forum", "general", "others"]);
    let reads = async |id: &str| get(&format!("/channels/{id}")).await["warnings"].clone();
    let everyone = "Everyone in the server can read this channel, about 1,200 people.";
    assert_eq!(reads(GENERAL).await, json!([everyone]));
    let (view, send) = (discord::VIEW, discord::SEND);
    let rules = json!([
        discord::rule(HOME, false, 0, view),
        discord::rule(TEAM, false, view, 0),
        discord::rule(OWN_ROLE, false, view, send),
        discord::rule(RILEY, true, view, 0),
    ]);
    discord.set_rules(OTHERS, rules);
    let closed = json!([
        "These roles can read it: Team (12).",
        "1 person can read it by name.",
        "Administrators of the server can always read it.",
    ]);
    assert_eq!(reads(OTHERS).await, closed);
    // It also says what the bot lacks there, and doesn't add it.
    let lacks = "The bot lacks \"Send Messages\" in this channel.";
    let channel = get(&format!("/channels/{OTHERS}")).await;
    assert_eq!(channel["problem"], lacks);
    for (id, why) in [
        (OTHERS, lacks),
        (VOICE, "Bots can only work in"),
        (HIDDEN, ""),
    ] {
        let refused = bot.put(&format!("/guests/channel/{id}"), json!({})).await;
        assert!(!refused.status().is_success());
        let refused: Value = refused.json().await.unwrap();
        assert!(
            refused["error"].as_str().unwrap().contains(why),
            "{refused}"
        );
    }

    // Neither the role of a bot nor the one that everyone has.
    assert_eq!(names(&get("/roles").await), ["Support", "Team"]);
    for id in [HOME, OWN_ROLE] {
        let refused = bot.put(&format!("/guests/role/{id}"), json!({})).await;
        assert!(!refused.status().is_success());
    }
    // Discord finds people by how their name begins. Not bots, and not whoever hasn't accepted the rules.
    assert_eq!(names(&get("/people?name=al").await), ["Alex"]);
    for name in ["lex", "fern", "pend"] {
        let nobody: [&str; 0] = [];
        assert_eq!(names(&get(&format!("/people?name={name}")).await), nobody);
    }
}
