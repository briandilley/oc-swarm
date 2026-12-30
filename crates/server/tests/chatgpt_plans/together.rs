//! ChatGPT plans on a host that changes to another program for its agents, and back.

use super::*;
use crate::support::programs::{
    Program, SETTING, all_run, go_back, is_back, is_ready, is_updated, update,
};

/// With each renewal, OpenAI ends the login before. So a daemon must never go on with an old one.
#[tokio::test]
async fn a_chatgpt_plan_goes_on_after_an_update_and_after_going_back() {
    let (own, newer) = (Program::own(), Program::newer());
    let place = Place::with(&[(SETTING, newer.file())]).await;
    let Home { alex, riley, .. } = &place.home;
    let (host, database) = (&place.home.host, &place.home.database);
    let (plan, _) = place.sign_in(riley, "Mine", "riley").await;
    let session = place.start(riley, &plan, "Remember the penguins").await;
    place.hears(riley, &session, "riley heard: Remember").await;
    is_ready(alex, host).await;
    // Someone who has just signed in gets some time, in which nothing changes.
    let over = "UPDATE plan_logins SET signing_in_until = NULL";
    database.run(over).await;

    let goes_on = async |prompt: &str| {
        place
            .plan(riley, &plan, |plan| plan["usable"] == true)
            .await;
        place.prompt(riley, &session, prompt).await;
        let heard = format!("riley heard: {prompt}");
        place.hears(riley, &session, &heard).await;
        let seen = place.openai.seen().await;
        let last = seen["requests"].as_array().unwrap().iter().rfind(|one| {
            one["path"] == "/v1/responses" && one["body"].as_str().unwrap().contains(prompt)
        });
        let body = last.unwrap()["body"].as_str().unwrap();
        assert!(body.contains("Remember the penguins"), "{body}");
        assert_eq!(seen["open"], json!(["riley"]));
    };
    update(alex).await;
    is_updated(alex, host).await;
    goes_on("After the update").await;
    all_run(database, host, &newer).await;
    go_back(alex).await;
    is_back(alex, host).await;
    goes_on("After going back").await;
    all_run(database, host, &own).await;
}
