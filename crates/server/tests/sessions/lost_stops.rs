//! Stops that got lost with the connection, and that a device sends once more.

use super::{personal::latest_in, *};

/// Sends a stop once more, and returns whether it was too late.
pub(super) async fn stop_again(by: &Browser, session: &str, seen: i64) -> bool {
    let body = json!({ "ifNothingAfter": { "seen": seen, "prompts": [] } });
    let answer = done(by.post(&format!("{session}/stop"), body).await).await;
    answer["late"].as_bool().unwrap()
}

/// Has the agent run something that takes long, and returns the last entry after that began.
async fn works(place: &Place, session: &str, after: i64) -> i64 {
    let question = asks(place, session, after).await;
    allow(place, session, &question).await;
    let sandbox = place.sandbox(session).await;
    wait_for_sleeping(place, &sandbox, "1").await;
    latest_in(place, session).await
}

#[tokio::test]
async fn a_repeated_stop_ends_only_what_was_there_before_it() {
    let place = Place::new().await;
    let riley = &place.home.riley;
    let session = place.start("shell: sleep 4242\nsay: Never said").await;
    let seen = works(&place, &session, 0).await;
    assert!(!stop_again(riley, &session, seen).await);
    is_over(&place, &session).await;
    let entries = turn(&place, &session, 0).await;
    assert_eq!(of(&entries, "ended")[0]["stopped"], true);

    // It arrived, and only its answer got lost.
    let ended = latest_in(&place, &session).await;
    let shown = riley.json(&session).await;
    assert!(!stop_again(riley, &session, seen).await);
    sleep(Duration::from_secs(1)).await;
    assert_eq!(latest_in(&place, &session).await, ended);
    assert_eq!(riley.json(&session).await, shown);

    // Riley went on, and the agent has read that.
    place.prompt(&session, "shell: sleep 4243\nsay: Said").await;
    let latest = works(&place, &session, ended).await;
    for seen in [seen, ended, -1, latest + 1_000, i64::MAX] {
        assert!(stop_again(riley, &session, seen).await, "{seen}");
    }
    let sandbox = place.sandbox(&session).await;
    assert_eq!(sleeping(&place, &sandbox).await, "1");
    assert_eq!(riley.json(&session).await["state"], "working");

    // A stop from after that still ends it.
    assert!(!stop_again(riley, &session, latest).await);
    is_over(&place, &session).await;
    wait_for_sleeping(&place, &sandbox, "0").await;
}
