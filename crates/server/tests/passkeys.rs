//! Signing in with passkeys, and changing the ways to sign in.

mod support;

use reqwest::StatusCode;
use serde_json::{Value, json};
use support::{
    browser::{Browser, PASSWORD, WRONG, audit, done, invite, refused, set_up, set_up_with},
    passkey::Passkey,
};

/// As if someone proved this long ago who they are.
const LONG_AGO: &str = "UPDATE sign_ins SET confirmed_at = now() - interval '11 minutes'";

async fn names(browser: &Browser) -> Vec<String> {
    let ways = browser.json("/ways-to-sign-in").await;
    let passkeys = ways["passkeys"].as_array().unwrap().iter();
    passkeys
        .map(|passkey| passkey["name"].as_str().unwrap().to_owned())
        .collect()
}

async fn path(browser: &Browser, name: &str) -> String {
    let ways = browser.json("/ways-to-sign-in").await;
    let mut passkeys = ways["passkeys"].as_array().unwrap().iter();
    let passkey = passkeys.find(|passkey| passkey["name"] == name).unwrap();
    format!("/passkeys/{}", passkey["id"].as_str().unwrap())
}

#[tokio::test]
async fn people_add_name_and_remove_several_passkeys() {
    let (_database, server, alex) = set_up().await;
    let (_, riley) = invite(&server, &alex, "riley").await;
    let laptop = alex.add_passkey("Laptop").await;
    alex.add_passkey("  Security   key ").await;
    assert_eq!(names(&alex).await, ["Laptop", "Security key"]);
    let ways = alex.json("/ways-to-sign-in").await;
    assert_eq!(ways["password"], true);
    assert_eq!(ways["passkeys"][0]["works"], true);
    assert_eq!(ways["passkeys"][0]["serverName"], "localhost");
    assert_eq!(ways["passkeys"][0]["lastUsedAt"], Value::Null);

    // Nobody else can see, change or have them.
    assert!(names(&riley).await.is_empty());
    let laptop_path = path(&alex, "Laptop").await;
    let renamed = json!({ "name": "Mine" });
    let others = riley.patch(&laptop_path, renamed.clone()).await;
    refused(others, StatusCode::NOT_FOUND).await;
    refused(riley.delete(&laptop_path).await, StatusCode::NOT_FOUND).await;
    let mut copy = laptop;
    refused(
        riley.try_adding(&mut copy, "Copy").await,
        StatusCode::CONFLICT,
    )
    .await;

    let empty = alex.patch(&laptop_path, json!({ "name": " " })).await;
    refused(empty, StatusCode::UNPROCESSABLE_ENTITY).await;
    done(alex.patch(&laptop_path, renamed).await).await;
    done(alex.delete(&path(&alex, "Security key").await).await).await;
    assert_eq!(names(&alex).await, ["Mine"]);
    done(alex.delete(&laptop_path).await).await;
    refused(alex.delete(&laptop_path).await, StatusCode::NOT_FOUND).await;

    let events = audit(&alex).await;
    let labels = events[6..].iter().map(|[by, label, ..]| (&**by, &**label));
    let labels: Vec<_> = labels.collect();
    assert_eq!(
        labels,
        [
            ("alex", "Added a passkey"),
            ("alex", "Added a passkey"),
            ("alex", "Renamed a passkey"),
            ("alex", "Removed a passkey"),
            ("alex", "Removed a passkey"),
        ]
    );
}

#[tokio::test]
async fn nobody_has_passkeys_without_end() {
    let (database, _server, alex) = set_up().await;
    alex.add_passkey("Laptop").await;
    database
        .run(
            "INSERT INTO passkeys (user_id, name, server_name, credential_id, credential)
             SELECT user_id, n::text, server_name, int4send(n), credential
             FROM passkeys, generate_series(1, 19) n",
        )
        .await;
    let start = alex.post("/passkeys/start", Value::Null).await;
    let reason = refused(start, StatusCode::CONFLICT).await;
    assert!(reason.contains("at most 20"), "{reason}");
}

#[tokio::test]
async fn changes_need_a_recent_sign_in() {
    let (database, _server, alex) = set_up().await;
    alex.add_passkey("Laptop").await;
    let laptop = path(&alex, "Laptop").await;
    database.run(LONG_AGO).await;
    assert_eq!(alex.json("/ways-to-sign-in").await["confirmed"], false);
    for answer in [
        alex.post("/passkeys/start", Value::Null).await,
        alex.patch(&laptop, json!({ "name": "Mine" })).await,
        alex.delete(&laptop).await,
    ] {
        refused(answer, StatusCode::FORBIDDEN).await;
    }

    let confirm = async |password: &str| {
        let proof = json!({ "password": password });
        alex.post("/confirm", proof).await
    };
    refused(confirm(WRONG).await, StatusCode::UNPROCESSABLE_ENTITY).await;
    assert_eq!(alex.json("/ways-to-sign-in").await["confirmed"], false);
    done(confirm(PASSWORD).await).await;
    assert_eq!(alex.json("/ways-to-sign-in").await["confirmed"], true);
    done(alex.delete(&laptop).await).await;

    let [.., failed, confirmed, _] = &audit(&alex).await[..] else {
        panic!("entries are missing");
    };
    assert_eq!(failed, &["", "Failed to sign in", "alex", ""]);
    assert_eq!(confirmed, &["alex", "Confirmed who they are", "", ""]);

    // Guessing here is as slow as on the page for signing in, and they count together.
    for _ in 0..5 {
        refused(confirm(WRONG).await, StatusCode::UNPROCESSABLE_ENTITY).await;
    }
    refused(confirm(PASSWORD).await, StatusCode::TOO_MANY_REQUESTS).await;
    let elsewhere = alex.sign_in("alex", PASSWORD).await;
    refused(elsewhere, StatusCode::TOO_MANY_REQUESTS).await;
}

#[tokio::test]
async fn new_passkeys_are_checked() {
    let (database, server, alex) = set_up().await;
    let wrong: [fn(&mut Passkey); 4] = [
        // Another program on the same computer.
        |passkey| passkey.address = "http://localhost:3000".into(),
        |passkey| passkey.address = "https://swarm.example".into(),
        |passkey| passkey.name = "swarm.example".into(),
        // Anyone who finds the device could use it.
        |passkey| passkey.unlocked = false,
    ];
    for change in wrong {
        let mut passkey = Passkey::new();
        change(&mut passkey);
        let added = alex.try_adding(&mut passkey, "Laptop").await;
        refused(added, StatusCode::UNPROCESSABLE_ENTITY).await;
    }

    // An answer to another question.
    let mut passkey = Passkey::new();
    let first = alex.ask("/passkeys/start").await;
    let new = json!({ "name": "Laptop", "credential": passkey.create(&first) });
    alex.ask("/passkeys/start").await;
    let answer = alex.post("/passkeys", new.clone()).await;
    refused(answer, StatusCode::UNPROCESSABLE_ENTITY).await;
    // That used up the second question too.
    let again = alex.post("/passkeys", new.clone()).await;
    refused(again, StatusCode::CONFLICT).await;

    // Another browser, also of the same person.
    let phone = Browser::new(&server, "Alex's phone");
    done(phone.sign_in("alex", PASSWORD).await).await;
    let options = alex.ask("/passkeys/start").await;
    let new = json!({ "name": "Laptop", "credential": passkey.create(&options) });
    refused(
        phone.post("/passkeys", new.clone()).await,
        StatusCode::CONFLICT,
    )
    .await;
    let late = "UPDATE passkey_questions SET expires_at = now()";
    database.run(late).await;
    refused(
        alex.post("/passkeys", new.clone()).await,
        StatusCode::CONFLICT,
    )
    .await;
    assert!(names(&alex).await.is_empty());

    // The same device works once everything is right.
    done(alex.try_adding(&mut passkey, "Laptop").await).await;
    assert_eq!(names(&alex).await, ["Laptop"]);
}

#[tokio::test]
async fn a_bare_address_allows_no_passkeys() {
    let (_database, _server, alex) = set_up_with(&[("SWARM_URL", "http://127.0.0.1:8080")]).await;
    assert_eq!(alex.json("/status").await["passkeysAt"], Value::Null);
    let start = alex.post("/passkeys/start", Value::Null).await;
    let reason = refused(start, StatusCode::CONFLICT).await;
    assert!(reason.contains("need a name"), "{reason}");
}
