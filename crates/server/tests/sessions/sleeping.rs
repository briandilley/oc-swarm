//! What counts as use of a sandbox.

use axum::body::Bytes;
use futures_util::stream::pending;
use http_body_util::StreamBody;
use hyper::body::Frame;

use super::*;
use crate::support::{
    commands::Running,
    terminals::{Page, start},
};

impl Place {
    /// Whether anything goes on in a sandbox, and whether something did a moment ago.
    async fn uses(&self, sandbox: &str) -> (bool, bool) {
        let uses = format!(
            "SELECT in_use || ' ' || (last_used_at > now() - interval '50 minutes')
             FROM sandbox_uses WHERE id = '{}'",
            id(sandbox)
        );
        let uses = self.home.database.text(&uses).await;
        let (now, lately) = uses.split_once(' ').unwrap();
        (now == "true", lately == "true")
    }

    /// As if the last hour had passed without anything.
    async fn an_hour_passes(&self) {
        for (table, at) in [
            ("sandboxes", "used_at"),
            ("sessions", "active_at"),
            ("session_questions", "asked_at"),
        ] {
            let change = format!("UPDATE {table} SET {at} = {at} - interval '1 hour'");
            self.home.database.run(&change).await;
        }
    }

    /// Waits until a sandbox was used again after an hour without use.
    async fn is_used_again(&self, sandbox: &str) {
        self.an_hour_passes().await;
        let used = async {
            while !self.uses(sandbox).await.1 {
                sleep(Duration::from_millis(200)).await;
            }
        };
        timeout(Duration::from_secs(30), used).await.unwrap();
    }
}

#[tokio::test]
async fn what_people_do_in_a_sandbox_counts_as_use() {
    let place = Place::new().await;
    let riley = &place.home.riley;
    let sandbox = place.home.set_up_machine().await;
    assert_eq!(place.uses(&sandbox).await, (false, true));

    // What an open page asks for by itself doesn't.
    let (terminal, page) = Page::new(riley, &sandbox).await;
    place.an_hour_passes().await;
    for path in ["/sessions", &*place.home.machine, &*sandbox] {
        riley.json(path).await;
    }
    riley.json(&format!("{sandbox}/terminals")).await;
    // Longer than it takes to check again whether Riley may still see the terminal.
    sleep(Duration::from_secs(12)).await;
    assert_eq!(place.uses(&sandbox).await, (false, false));
    drop(page);
    drop(Page::open(riley, &terminal, support::terminals::show("page")).await);
    assert_eq!(place.uses(&sandbox).await, (false, false));

    let list = format!("{sandbox}/files?path=");
    riley.json(&list).await;
    assert_eq!(place.uses(&sandbox).await, (false, true));
    place.an_hour_passes().await;
    // Only its owner can use it.
    let others = place.home.alex.get(&list).await;
    assert_eq!(others.status(), StatusCode::NOT_FOUND);
    assert_eq!(place.uses(&sandbox).await, (false, false));
    start(riley, &sandbox, "").await;
    assert_eq!(place.uses(&sandbox).await, (false, true));

    // These count for as long as they go on.
    let command = Running::start(riley, &sandbox, "sleep 300").await;
    place.is_used_again(&sandbox).await;
    drop(command);
    let half = async {
        let start = iter([Ok::<_, Infallible>(Frame::data(Bytes::from("half")))]);
        let body = reqwest::Body::wrap(StreamBody::new(start.chain(pending())));
        let url = format!("{}/api{sandbox}/files?path=&name=half", riley.url);
        let request = riley
            .client
            .post(url)
            .header("sec-fetch-site", "same-origin");
        request.body(body).send().await
    };
    tokio::select! {
        _ = half => panic!("it can't end"),
        () = async {
            // The command's last check may still be on its way.
            sleep(Duration::from_secs(2)).await;
            place.is_used_again(&sandbox).await;
        } => {}
    }

    // One that starts again begins anew.
    let run = async |running: bool| {
        done(riley.patch(&sandbox, json!({ "running": running })).await).await;
    };
    run(false).await;
    place.home.wait_until(&sandbox, "stopped").await;
    place.an_hour_passes().await;
    assert_eq!(place.uses(&sandbox).await, (false, false));
    run(true).await;
    assert_eq!(place.uses(&sandbox).await, (false, true));
}

#[tokio::test]
async fn an_agent_uses_its_sandbox_until_it_has_nothing_to_do() {
    let place = Place::new().await;
    let riley = &place.home.riley;
    let sandbox = place.home.set_up_machine().await;
    let run = async |running: bool| {
        done(riley.patch(&sandbox, json!({ "running": running })).await).await;
    };

    // It works.
    place.asked.hold(true);
    let session = place.start_in(&sandbox, "say: One|two", json!({})).await;
    place.wait_for_state(&session, "working").await;
    place.an_hour_passes().await;
    assert!(place.uses(&sandbox).await.0);
    // The end of its turn counts, and nothing after that.
    place.asked.hold(false);
    let after = last_number(&turn(&place, &session, 0).await);
    assert_eq!(place.uses(&sandbox).await, (false, true));
    place.an_hour_passes().await;
    assert_eq!(place.uses(&sandbox).await, (false, false));

    // It waits for an answer, but not for ever.
    place.prompt(&session, "shell: echo Hello").await;
    until(&place, &session, after, |all| !of(all, "asks").is_empty()).await;
    place.an_hour_passes().await;
    assert!(place.uses(&sandbox).await.0);
    let old = "UPDATE session_questions SET asked_at = now() - interval '25 hours'";
    place.home.database.run(old).await;
    assert_eq!(place.uses(&sandbox).await, (false, false));
    done(riley.post(&format!("{session}/stop"), json!({})).await).await;
    place.wait_for_state(&session, "idle").await;

    // Two states that pass too quickly to see. Neither is there for anyone else.
    for state in [
        "behind = true",
        "repository = 'https://git.test/one', clone = 'waiting'",
    ] {
        let look = format!(
            "DO $$ BEGIN
                 UPDATE sessions SET active_at = now() - interval '1 hour', {state};
                 ASSERT (SELECT in_use FROM sandbox_uses WHERE id = '{}');
                 RAISE EXCEPTION 'undo';
             EXCEPTION WHEN raise_exception THEN NULL;
             END $$",
            id(&sandbox)
        );
        place.home.database.run(&look).await;
    }

    // A prompt waits for a place.
    run(false).await;
    place.home.wait_until(&sandbox, "stopped").await;
    let limits = json!({ "limits": support::home::only(json!({ "maxRunning": 0 })) });
    done(place.home.alex.patch(&place.home.host, limits).await).await;
    place.prompt(&session, "say: Three").await;
    riley
        .wait_for(&session, |session| session["waits"].is_object())
        .await;
    place.an_hour_passes().await;
    assert!(place.uses(&sandbox).await.0);
}
