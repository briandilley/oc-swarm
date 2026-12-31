//! Bots in Discord. Everything is real except for Discord and the AI service.

use reqwest::Method;

use super::{
    support::discord::{self, APP, BOT, DIRECT, Discord, GENERAL, HOME, RILEY, TOKEN},
    *,
};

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

    async fn is_connected(&self) {
        let knows = |page: &Value| page["connected"] == true && page["problem"].is_null();
        self.riley().wait_for(&self.path(""), knows).await;
    }

    /// Waits until the server saved that many messages for the bot.
    async fn heard(&self, count: &str) {
        let all = async || self.place.home.database.count("bot_messages").await;
        let late = tokio::time::Instant::now() + Duration::from_secs(60);
        while all().await != count {
            assert!(tokio::time::Instant::now() < late, "it has {}", all().await);
            sleep(Duration::from_millis(100)).await;
        }
    }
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
    discord.set_reads(false);
    discord.disconnect(4014);
    bot.problem("Message Content Intent").await;
    discord.set_reads(true);
    bot.is_connected().await;
    // Nobody else can stop it by adding it to their server.
    discord.set_homes(&[("7", "Other", all), (HOME, "Example", all)]);
    discord.forget();
    bot.problem("other servers too").await;
    discord.wait_until_connected().await;
}

#[tokio::test]
async fn a_refused_token_ends_all_tries() {
    let bot = Fern::new().await;
    let discord = &bot.discord;
    discord.revoke(TOKEN, true);
    discord.disconnect(4000);
    bot.problem("doesn't accept this token").await;
    let asked = discord.asked();
    sleep(Duration::from_secs(8)).await;
    assert_eq!(discord.asked(), asked);
    // What someone wrote meanwhile arrives once the owner enters the token again, also the same one.
    bot.asks("say: Hello");
    discord.revoke(TOKEN, false);
    sleep(Duration::from_secs(6)).await;
    assert_eq!(discord.asked(), asked);
    done(bot.put("/secrets", token(TOKEN)).await).await;
    bot.is_connected().await;
    bot.heard("1").await;
}

#[tokio::test]
async fn nothing_gets_lost_while_discord_is_away() {
    let mut bot = Fern::new().await;
    let first = bot.asks("say: One");
    bot.heard("1").await;
    // Discord may say it twice.
    bot.discord.tell(GENERAL, &first);

    // For a short while. Discord sends it once the session goes on.
    bot.discord.disconnect(4000);
    bot.asks("say: Two");
    bot.heard("2").await;
    assert_eq!(bot.discord.sessions(), (1, 1));

    // For so long that the session is over.
    bot.discord.forget();
    bot.asks("say: Three");
    bot.discord.write(RILEY, GENERAL, "Not for the bot");
    bot.heard("3").await;
    assert_eq!(bot.discord.sessions().0, 2);

    // While the server itself is away.
    bot.place.home.server.process.kill().await.unwrap();
    bot.asks("say: Four");
    bot.place.home.start_server_again().await;
    bot.heard("4").await;
    assert_eq!(bot.discord.sessions().0, 2);
    bot.place.home.server.process.kill().await.unwrap();
    bot.discord.forget();
    bot.asks("say: Five");
    bot.place.home.start_server_again().await;
    bot.heard("5").await;
    bot.is_connected().await;

    // Nothing arrives twice, and nobody asked for what the bot can't see.
    sleep(Duration::from_secs(3)).await;
    bot.heard("5").await;
    assert_eq!(bot.discord.counted(), 0);
    _ = DIRECT;
}
