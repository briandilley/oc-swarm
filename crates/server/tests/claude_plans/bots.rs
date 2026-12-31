//! Bots that work with their owner's own plan, with a stand-in for Slack.

use super::{
    support::slack::{ALEX, APP_TOKEN, BOT_TOKEN, GENERAL, RILEY, SETTING, Slack},
    *,
};

/// Nobody else may get answers from someone's own plan, also not while its agent is still at work.
#[tokio::test]
async fn a_bot_leaves_its_owners_plan_before_anyone_else_gets_an_answer() {
    let slack = Slack::start().await;
    let mut place = Place::with(&[(SETTING, &*slack.address)]).await;
    let (alex, riley) = (&place.home.alex, &place.home.riley);
    let may = json!({ "mayHaveBots": true });
    done(alex.patch(&person(alex, "riley").await, may).await).await;
    let new = json!({ "name": "Fern", "service": "slack" });
    let bot = done(riley.post("/bots", new).await).await;
    let bot = bot["id"].as_str().unwrap().to_owned();
    let path = |below: &str| format!("/bots/{bot}{below}");
    let put = async |what: &str, body: Value| {
        done(riley.send(reqwest::Method::PUT, &path(what), body).await).await;
    };
    let tokens = json!({ "app": APP_TOKEN, "bot": BOT_TOKEN });
    put("/secrets", json!({ "secrets": tokens })).await;
    slack.wait_until_connected(1).await;
    let database = &place.home.database;
    database
        .run("UPDATE bots SET owner_account = 'URILEY'")
        .await;

    let machine = id(&place.home.machine).to_owned();
    done(
        riley
            .patch(&path(""), json!({ "machineId": machine }))
            .await,
    )
    .await;
    let new = json!({ "machineId": machine, "name": "Fern's plan" });
    let plan = done(riley.post(&path("/claude-plans"), new).await).await;
    let plan = plan["id"].as_str().unwrap().to_owned();
    let ready = |all: &Value| all[0]["canSignIn"] == true;
    let plans = path("/claude-plans");
    riley.wait_within(PATIENCE, &plans, ready).await;
    // It has a daemon of its own.
    place.riley = bot.clone();
    let login = place.login(&plan).await;
    let command = format!("node ~/.swarm-daemon.mjs claude-plan {login} auth login");
    place.daemon_says(&command, "Signed in.").await;
    let riley = &place.home.riley;
    let signed_in = |all: &Value| all[0]["signedIn"] == true;
    riley.wait_within(PATIENCE, &plans, signed_in).await;
    let model =
        |connection: &str| json!({ "model": { "aiConnectionId": connection, "name": "opus" } });
    done(riley.patch(&path(""), model(&plan)).await).await;

    let slow = json!({ "command": "sleep 20; echo slept" });
    let prompt = format!("<@UBOT> claude: TOOL shell {slow}");
    let thread = slack.write(RILEY, GENERAL, None, &prompt);
    slack.wait_for_state(GENERAL, &thread, "1 step").await;

    // Now with a key, for everyone.
    let new = json!({
        "name": "Key", "provider": "compatible", "address": "https://model.test/v1", "key": "sk-bot-key"
    });
    let key = done(riley.post(&path("/ai-connections"), new).await).await;
    let address =
        "UPDATE ai_connections SET address = 'http://model.test/v1' WHERE address IS NOT NULL";
    place.home.database.run(address).await;
    done(
        riley
            .patch(&path(""), model(key["id"].as_str().unwrap()))
            .await,
    )
    .await;
    let guest = path(&format!("/guests/person/{ALEX}"));
    done(riley.send(reqwest::Method::PUT, &guest, json!({})).await).await;
    slack.write(ALEX, GENERAL, Some(&thread), "What did Riley ask?");
    sleep(Duration::from_secs(3)).await;
    // The plan is still at work for Riley.
    assert_eq!(slack.answers(GENERAL, &thread), [""; 0]);

    let answers = slack
        .wait_for("both answers", |slack| {
            let all = slack.answers(GENERAL, &thread);
            (all.len() >= 2).then_some(all)
        })
        .await;
    assert!(answers[0].contains("slept"), "{answers:?}");
    assert_eq!(answers[1], "Not Claude");
    let asked = place.download.asked.lock().unwrap().clone();
    let last = asked.last().unwrap().to_string();
    assert!(last.contains("What did Riley ask?"), "{last}");
    // Claude Code writes down all that it hears.
    let find = format!(
        "grep -rl 'What did Riley' {}; true",
        place.config(&plan).await
    );
    assert_eq!(place.in_daemon(&find).await, "");
}
