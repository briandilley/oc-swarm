//! What a bot answers with: models that people share, and its owner's own plans of AI services.

use reqwest::Method;

use super::{
    bots::Bot,
    shared_models::{MODEL_KEY, Model},
    *,
};
use support::slack::{DIRECT, GENERAL, RILEY};

const CANT: &str = "I can't work right now. My owner can see why on my page.";
const CANT_BEGIN: &str = "I can't begin with this. My owner can see why on my page.";

impl Bot {
    async fn connections(&self) -> Value {
        self.riley().json(&self.path("/ai-connections")).await
    }

    async fn chooses(&self, model: &Model) {
        let shared = self.connections().await["shared"]["id"].clone();
        let shared = if shared.is_null() {
            let of_bot = format!(
                "SELECT id::text FROM ai_connections WHERE owner_id = '{}' AND provider = 'shared'",
                self.id()
            );
            json!(self.place.home.database.text(&of_bot).await)
        } else {
            shared
        };
        let model = json!({ "aiConnectionId": shared, "name": model.id() });
        self.change(json!({ "model": model })).await;
    }

    async fn for_bots(&self, model: &Model, may: bool) {
        let path = format!("{}/for-bots", model.path());
        let alex = &self.place.home.alex;
        done(if may {
            alex.put(&path).await
        } else {
            alex.delete(&path).await
        })
        .await;
    }
}

#[tokio::test]
async fn a_shared_model_works_for_bots_once_whoever_shares_it_says_so() {
    let bot = Bot::new().await;
    let (place, slack) = (&bot.place, &bot.slack);
    let tower = place.model_server(&place.service).await;
    let coder = place.publish(&tower, "Coder", true).await;
    let page = bot.connections().await;
    assert_eq!(page["shared"], Value::Null);
    let why = "It is only shared with people, not with their bots. Ask alex, who shares it.";
    assert_eq!(page["notForBot"], json!([{ "name": "Coder", "why": why }]));
    // Riley can, and whoever goes around the page gets no further.
    let own = place.start_on(&coder, "say: For Riley").await;
    turn(place, &own, 0).await;
    bot.chooses(&coder).await;
    let thread = bot.asks("say: Hello");
    slack.wait_for_state(GENERAL, &thread, CANT_BEGIN).await;

    bot.for_bots(&coder, true).await;
    let page = bot.connections().await;
    assert_eq!(page["notForBot"], json!([]));
    let shared = page["shared"]["id"].as_str().unwrap();
    let models = bot.path(&format!("/ai-connections/{shared}/models"));
    let expected = json!([{ "id": coder.id(), "name": "Coder" }]);
    assert_eq!(bot.riley().json(&models).await, expected);
    let thread = bot.asks("say: Hello");
    assert_eq!(bot.answers(&thread, 1).await, ["Hello"]);

    // What it asks counts with what Riley asks.
    let riley = person(&place.home.alex, "riley").await;
    let riley = riley.replace("/people/", "person-");
    let limits = format!("{}/limits/{riley}", coder.path());
    let one = json!({ "atOnce": 1, "perMinute": null });
    done(place.home.alex.send(Method::PUT, &limits, one).await).await;
    place.asked.hold(true);
    let own = place.start_on(&coder, "say: Half |an answer").await;
    being_written(place, &own, "Half ").await;
    let thread = bot.asks("say: Later");
    slack.wait_for_state(GENERAL, &thread, "Working").await;
    sleep(Duration::from_secs(5)).await;
    assert!(!place.last_question().contains("Later"));
    place.asked.hold(false);
    turn(place, &own, 0).await;
    assert_eq!(bot.answers(&thread, 1).await, ["Later"]);

    // Turned off, it ends in the middle of an answer. Riley goes on.
    place.asked.hold(true);
    let thread = bot.asks("say: Half |of it");
    slack
        .wait_for("half of it", |_| {
            place.last_question().contains("Half |of it").then_some(())
        })
        .await;
    bot.for_bots(&coder, false).await;
    // People there hear nothing about models.
    let says = "Stopped. My owner can see why on my page.";
    slack.wait_for_state(GENERAL, &thread, says).await;
    bot.trouble("You can't use this shared model any more.")
        .await;
    place.asked.hold(false);
    let thread = bot.asks("say: Hello");
    slack.wait_for_state(GENERAL, &thread, CANT_BEGIN).await;
    let own = place.start_on(&coder, "say: For Riley").await;
    turn(place, &own, 0).await;

    // One of Riley's own needs no switch, but Riley has to be allowed to use it.
    let may = json!({ "mayAddModels": true });
    let riley = person(&place.home.alex, "riley").await;
    done(place.home.alex.patch(&riley, may).await).await;
    let theirs = json!({
        "name": "Mine", "address": format!("http://{}", place.service), "key": MODEL_KEY,
        "mostRequests": 4, "hostId": null,
    });
    let theirs = support::browser::add(bot.riley(), "/model-servers", theirs).await;
    let new = json!({
        "model": "real-own", "name": "Own", "protocol": "chat-completions", "context": 65536,
        "longestAnswer": 8192, "tools": true, "pictures": false, "mostRequests": null,
        "everyone": false,
    });
    let own = support::browser::add(bot.riley(), &format!("{theirs}/models"), new).await;
    bot.chooses(&Model::at(own)).await;
    let thread = bot.asks("say: With my own");
    assert_eq!(bot.answers(&thread, 1).await, ["With my own"]);
}

#[tokio::test]
async fn an_own_plan_only_works_while_nobody_else_may_talk_to_the_bot() {
    let bot = Bot::new().await;
    bot.is_rileys().await;
    let (slack, database) = (&bot.slack, &bot.place.home.database);
    // The bot has its agent daemon after that.
    let thread = bot.asks("say: Hello");
    bot.answers(&thread, 1).await;
    // Signing in needs the real service, and only the row matters here.
    let plan = Uuid::new_v4();
    let signed_in = format!(
        "BEGIN; INSERT INTO ai_connections (id, owner_id, name, provider)
             VALUES ('{plan}', '{of}', 'Claude', 'claude-plan');
         INSERT INTO plan_logins (id, plan_id, agent_id, own_folder, login)
             SELECT gen_random_uuid(), '{plan}', id, false, false FROM agents
             WHERE owner_id = '{of}'; COMMIT",
        of = bot.id()
    );
    database.run(&signed_in).await;
    let plans = bot.riley().json(&bot.path("/claude-plans")).await;
    assert_eq!(plans[0]["id"], json!(plan));
    assert_eq!(bot.riley().json("/claude-plans").await, json!([]));

    let choose = json!({ "model": { "aiConnectionId": plan, "name": "sonnet" } });
    let answer = bot.riley().patch(&bot.path(""), choose.clone()).await;
    let why = refused(answer, StatusCode::UNPROCESSABLE_ENTITY).await;
    assert!(why.contains("are only for you"), "{why}");
    bot.remove("channel", GENERAL).await;
    bot.change(choose).await;
    for (kind, who) in [("person", support::slack::ALEX), ("channel", GENERAL)] {
        let guest = format!("/guests/{kind}/{who}");
        let why = refused(
            bot.put(&guest, json!({})).await,
            StatusCode::UNPROCESSABLE_ENTITY,
        )
        .await;
        assert!(why.starts_with("Choose another AI connection"), "{why}");
    }
    // Whatever a restored backup says, nobody else gets answers from it.
    let guest = format!(
        "INSERT INTO bot_guests (bot, kind, id, name) VALUES ('{}', 'person', 'UX', 'X')",
        bot.id()
    );
    database.run(&guest).await;
    let thread = slack.write(RILEY, DIRECT, None, "say: Hello");
    slack.wait_for_state(DIRECT, &thread, CANT).await;
    bot.trouble("are only for you").await;
}
