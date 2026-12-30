//! Claude plans on a host that changes to another program for its agents, and back.

use super::*;
use crate::support::programs::{
    Program, SETTING, all_run, go_back, is_back, is_ready, is_updated, update,
};

#[tokio::test]
async fn a_claude_plan_goes_on_after_an_update_and_after_going_back() {
    let (own, newer) = (Program::own(), Program::newer());
    let place = Place::with(&[(SETTING, newer.file())]).await;
    let Home { alex, host, .. } = &place.home;
    let database = &place.home.database;
    let plan = place.sign_in_as("Your Claude plan", "alex").await;
    let session = place.start(&plan, "Remember the penguins").await;
    place.said(&session, 1).await;
    is_ready(alex, host).await;
    // Someone who has just signed in gets some time, in which nothing changes.
    let over = "UPDATE plan_logins SET signing_in_until = NULL";
    database.run(over).await;

    let recalls = async |turns: usize| {
        let usable = |plan: &Value| plan["signedIn"] == true && plan["usable"] == true;
        place.plan(usable).await;
        place.prompt(&session, "claude: RECALL").await;
        let said = place.said(&session, turns).await;
        assert!(said.starts_with("Earlier: "), "{said}");
        assert!(said.contains("Remember the penguins"), "{said}");
        let config = place.config(&plan).await;
        let modes = format!("stat -c %a {config} {config}/.credentials.json");
        assert_eq!(place.in_daemon(&modes).await, "700\n600");
    };
    update(alex).await;
    is_updated(alex, host).await;
    recalls(2).await;
    all_run(database, host, &newer).await;
    go_back(alex).await;
    is_back(alex, host).await;
    recalls(3).await;
    all_run(database, host, &own).await;
    // The host still has Claude Code.
    assert_eq!(place.download.count(), 1);
}
