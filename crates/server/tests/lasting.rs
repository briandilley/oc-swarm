//! Answers that go on for long end as soon as their person may not see the rest.

mod support;

use std::time::Duration;

use base64::{Engine, engine::general_purpose::STANDARD};
use reqwest::{Client, Response, StatusCode};
use serde_json::{Value, json};
use support::{
    TestDatabase,
    browser::{
        Browser, PASSWORD, choice, create_link, done, person, set_access, set_up_on, sign_in_device,
    },
    home::{Home, id},
    link::Link,
};
use tokio::time::{Instant, sleep, timeout};

/// Quicker than any check that only happens now and then.
const AT_ONCE: Duration = Duration::from_secs(2);

/// Waits until an answer ends, and returns what it still says.
async fn ends(mut answer: Response, since: Instant) -> String {
    let mut said = Vec::new();
    let rest = async {
        while let Ok(Some(more)) = answer.chunk().await {
            said.extend(more);
        }
    };
    timeout(AT_ONCE, rest).await.expect("it goes on");
    assert!(since.elapsed() < AT_ONCE);
    String::from_utf8(said).unwrap()
}

/// Something that prints and would never end.
async fn command(by: &Browser, sandbox: &str) -> Response {
    let script = "echo ready; while sleep 0.2; do echo more; done";
    let path = format!("{sandbox}/commands");
    let mut answer = by.post(&path, json!({ "command": script })).await;
    assert_eq!(answer.status(), StatusCode::OK);
    assert!(answer.chunk().await.unwrap().is_some());
    answer
}

async fn ready(home: &Home, name: &str) -> String {
    let sandbox = home.create(name).await;
    home.wait_until(&sandbox, "running").await;
    home.inside(&sandbox, "echo ready").await;
    sandbox
}

async fn sign_in(home: &Home, name: &str) -> Browser {
    let browser = Browser::new(&home.server, name);
    done(browser.sign_in("riley", PASSWORD).await).await;
    browser
}

#[tokio::test]
async fn commands_end_with_the_right_to_run_them() {
    let home = Home::new().await;
    home.use_image("alpine:3.20").await;
    let sandbox = ready(&home, "Tests").await;
    let riley = &home.riley;
    let account = person(&home.alex, "riley").await;

    let laptop = sign_in(&home, "laptop").await;
    let mut unharmed = command(riley, &sandbox).await;
    let one = command(&laptop, &sandbox).await;
    let since = Instant::now();
    done(laptop.post("/sign-out", Value::Null).await).await;
    let said = ends(one, since).await;
    assert!(!said.contains("problem"), "{said}");
    // It really ended, and Riley's own goes on.
    sleep(Duration::from_secs(1)).await;
    let count = "ps -o args | grep -c '[e]cho ready; while'";
    assert_eq!(home.inside(&sandbox, count).await, "2");
    assert!(unharmed.chunk().await.unwrap().is_some());
    drop(unharmed);

    let one = command(riley, &sandbox).await;
    let since = Instant::now();
    set_access(&home.alex, &home.settings, &account, false).await;
    let said = ends(one, since).await;
    assert!(
        said.contains("You can't use this machine any more."),
        "{said}"
    );
    home.wait_until(&sandbox, "stopped").await;
    set_access(&home.alex, &home.settings, &account, true).await;
    done(riley.patch(&sandbox, json!({ "running": true })).await).await;
    home.wait_until(&sandbox, "running").await;
    home.inside(&sandbox, "echo ready").await;

    let one = command(riley, &sandbox).await;
    let since = Instant::now();
    done(riley.patch(&sandbox, json!({ "running": false })).await).await;
    assert!(ends(one, since).await.contains("problem"));

    let deleted = ready(&home, "Deleted").await;
    let one = command(riley, &deleted).await;
    let since = Instant::now();
    done(riley.delete(&deleted).await).await;
    assert!(ends(one, since).await.contains("problem"));

    let last = ready(&home, "Last").await;
    let one = command(riley, &last).await;
    let since = Instant::now();
    done(home.alex.delete(&account).await).await;
    ends(one, since).await;
}

/// Checks more often than usual, so that a page is stuck for longer than the server waits for one.
const CHECKS: (&str, &str) = ("SWARM_TEST_ACCESS_CHECKS", "5");
const STUCK: Duration = Duration::from_secs(20);
/// More than fits between the command and a page that doesn't read.
const NUMBERS: usize = 3_000_000;

/// A page that is stuck after the first lines of a long output.
async fn stuck(home: &Home, by: &Browser, sandbox: &str) -> Response {
    let script = format!("seq 1 {NUMBERS}");
    let path = format!("{sandbox}/commands");
    let mut answer = by.post(&path, json!({ "command": script })).await;
    assert_eq!(answer.status(), StatusCode::OK);
    assert!(answer.chunk().await.unwrap().is_some());
    sleep(Duration::from_secs(1)).await;
    assert!(runs(home, sandbox).await, "all of it fits on the way");
    answer
}

/// Whether the long command still runs.
async fn runs(home: &Home, sandbox: &str) -> bool {
    let count = "ps -o args | grep -c '[s]eq 1 ' || true";
    home.inside(sandbox, count).await.trim() != "0"
}

async fn wait_until_ended(home: &Home, sandbox: &str) {
    let ended = async {
        while runs(home, sandbox).await {
            sleep(Duration::from_millis(100)).await;
        }
    };
    let ended = timeout(Duration::from_secs(5), ended).await;
    ended.expect("the command goes on without anyone");
}

#[tokio::test]
async fn a_stuck_page_gets_all_of_an_output_and_only_while_it_may() {
    let home = Home::with_both(&[], &[CHECKS]).await;
    home.use_image("alpine:3.20").await;
    let sandbox = ready(&home, "Tests").await;
    let riley = &home.riley;

    let answer = stuck(&home, riley, &sandbox).await;
    sleep(STUCK).await;
    assert!(runs(&home, &sandbox).await);
    // The first line went to `stuck`, which can have been in the middle of one.
    let rest = answer.text().await.unwrap();
    let mut numbers = Vec::new();
    let mut lines = rest.lines().peekable();
    if serde_json::from_str::<Value>(lines.peek().unwrap()).is_err() {
        lines.next();
    }
    let mut last = Value::Null;
    for line in lines {
        last = serde_json::from_str(line).unwrap();
        if let Some(output) = last["stdout"].as_str() {
            numbers.extend(STANDARD.decode(output).unwrap());
        }
    }
    assert_eq!(last, json!({ "exit": 0 }));
    let numbers = String::from_utf8(numbers).unwrap();
    // Without the first one, which may be only the end of a number.
    let mut numbers = numbers.lines().skip(1).map(|one| one.parse().unwrap());
    let first: usize = numbers.next().unwrap();
    assert!(first < NUMBERS / 2, "{first}");
    assert!(numbers.eq(first + 1..=NUMBERS), "there is a gap");

    // Nobody has to read for the command to end.
    let laptop = sign_in(&home, "laptop").await;
    let answer = stuck(&home, &laptop, &sandbox).await;
    done(laptop.post("/sign-out", Value::Null).await).await;
    wait_until_ended(&home, &sandbox).await;
    let said = ends(answer, Instant::now()).await;
    assert!(!said.contains("exit") && !said.contains("problem"));

    // Nor does it stay if the browser just goes away.
    drop(stuck(&home, riley, &sandbox).await);
    wait_until_ended(&home, &sandbox).await;
}

#[tokio::test]
async fn commands_go_on_while_the_database_restarts() {
    let database = TestDatabase::new().await;
    let link = Link::new(true).await;
    let (server, alex) = set_up_on(&database.url_through(&link.address)).await;
    let home = Home::on((database, server, alex), &[]).await;
    home.use_image("alpine:3.20").await;
    let sandbox = ready(&home, "Tests").await;
    let account = person(&home.alex, "riley").await;

    let other = ready(&home, "Other").await;
    let mut one = command(&home.riley, &sandbox).await;
    let database = &home.database;
    let restart = async {
        // The check after 10 seconds finds no database.
        sleep(Duration::from_secs(7)).await;
        link.up.send(false).unwrap();
        sleep(Duration::from_secs(1)).await;
        // The host can't hear of this before the database is back.
        let stop = "UPDATE sandboxes SET wanted = 'stopped' WHERE name = 'Other'";
        database.run(stop).await;
        sleep(Duration::from_secs(4)).await;
        link.up.send(true).unwrap();
        home.server.wait_for_ready(200).await;
        home.wait_until(&other, "stopped").await;
    };
    let goes_on = async {
        loop {
            // Nor does it have to wait.
            let more = timeout(AT_ONCE, one.chunk()).await.expect("it paused");
            assert!(more.unwrap().is_some(), "it ended");
        }
    };
    tokio::select! {
        () = restart => {}
        () = goes_on => {}
    }
    let log = home.worker_files.log.text();
    assert_eq!(log.matches("online host").count(), 1, "{log}");

    let since = Instant::now();
    set_access(&home.alex, &home.settings, &account, false).await;
    let said = ends(one, since).await;
    assert!(
        said.contains("You can't use this machine any more."),
        "{said}"
    );
}

#[tokio::test]
async fn sessions_close_when_someone_is_signed_out() {
    let home = Home::new().await;
    home.use_image("alpine:3.20").await;
    let riley = &home.riley;
    let new = json!({
        "name": "Work", "provider": "compatible", "address": "https://model.test/v1",
        "key": "sk-planted-0123456789"
    });
    let connection = done(riley.post("/ai-connections", new).await).await;
    let new = json!({
        "machineId": id(&home.machine), "aiConnectionId": connection["id"],
        "model": "test-model", "text": "Look around"
    });
    let session = done(riley.post("/sessions", new).await).await;
    let entries = format!("/sessions/{}/entries", session["id"].as_str().unwrap());
    let follow = async |by: &Browser| {
        let mut answer = by.get(&entries).await;
        assert_eq!(answer.status(), StatusCode::OK);
        assert!(answer.chunk().await.unwrap().is_some());
        answer
    };

    let laptop = sign_in(&home, "laptop").await;
    let mut kept = follow(riley).await;
    let one = follow(&laptop).await;
    let since = Instant::now();
    done(laptop.post("/sign-out", Value::Null).await).await;
    ends(one, since).await;

    // A device, which its owner signs out in the browser.
    let client = Client::new();
    let url = format!("{}/api/device", home.server.url);
    let token = sign_in_device(riley, "OpenCode").await;
    let answer = client.get(format!("{url}{entries}")).bearer_auth(token);
    let mut answer = answer.send().await.unwrap();
    assert_eq!(answer.status(), StatusCode::OK);
    assert!(answer.chunk().await.unwrap().is_some());
    let all = riley.json("/sign-ins").await;
    let mut all = all.as_array().unwrap().iter();
    let device = all.find(|one| one["device"] == "OpenCode").unwrap();
    let device = format!("/sign-ins/{}", device["id"].as_str().unwrap());
    let since = Instant::now();
    done(riley.delete(&device).await).await;
    ends(answer, since).await;

    // None of that was about this one.
    let quiet = timeout(Duration::from_secs(1), kept.chunk()).await;
    assert!(quiet.is_err() || quiet.unwrap().unwrap().is_some());
    let account = person(&home.alex, "riley").await;
    let link = create_link(&home.alex, &account).await;
    let new = Browser::new(&home.server, "new");
    let since = Instant::now();
    done(new.post(&link, choice("", PASSWORD)).await).await;
    ends(kept, since).await;
    let one = follow(&new).await;
    let since = Instant::now();
    done(home.alex.delete(&account).await).await;
    ends(one, since).await;
}
