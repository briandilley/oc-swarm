//! Signing in with passkeys, and changing the ways to sign in.

mod support;

use reqwest::StatusCode;
use serde_json::{Value, json};
use support::{
    TestDatabase,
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
async fn a_passkey_signs_in_without_a_username() {
    let (_database, server, alex) = set_up().await;
    let mut laptop = alex.add_passkey("Laptop").await;
    let browser = Browser::new(&server, "Alex's phone");
    let options = browser.ask("/sign-in/passkey/start").await;
    // Nothing here says who has a passkey.
    assert_eq!(options["allowCredentials"], json!([]));
    assert_eq!(options["userVerification"], "required");
    assert_eq!(options["rpId"], "localhost");

    // Whoever guesses Alex's password can't keep them out.
    for _ in 0..6 {
        browser.sign_in("alex", WRONG).await;
    }
    let password = browser.sign_in("alex", PASSWORD).await;
    refused(password, StatusCode::TOO_MANY_REQUESTS).await;
    for _ in 0..7 {
        done(browser.try_signing_in_with(&mut laptop).await).await;
    }
    let status = browser.json("/status").await;
    assert_eq!(
        status["user"],
        json!({ "username": "alex", "administrator": true })
    );
    let ways = browser.json("/ways-to-sign-in").await;
    assert_eq!(ways["confirmed"], true);
    assert_ne!(ways["passkeys"][0]["lastUsedAt"], Value::Null);
    let last = audit(&alex).await.pop().unwrap();
    assert_eq!(last, ["alex", "Signed in", "", ""]);
}

#[tokio::test]
async fn wrong_passkeys_reveal_nothing_and_are_slowed() {
    let (database, server, alex) = set_up().await;
    let browser = Browser::new(&server, "");
    let mut laptop = alex.add_passkey("Laptop").await;
    let mut unknown = Passkey::new();
    let refusal = refused(
        browser.try_signing_in_with(&mut unknown).await,
        StatusCode::UNAUTHORIZED,
    )
    .await;
    // Another key that claims to be this passkey.
    let mut forged = laptop.with_another_key();
    let forgery = browser.try_signing_in_with(&mut forged).await;
    assert_eq!(refused(forgery, StatusCode::UNAUTHORIZED).await, refusal);
    let wrong: [fn(&mut Passkey); 3] = [
        |passkey| passkey.address = "http://localhost:3000".into(),
        |passkey| passkey.name = "swarm.example".into(),
        |passkey| passkey.unlocked = false,
    ];
    for change in wrong {
        let mut passkey = laptop.clone();
        change(&mut passkey);
        let answer = browser.try_signing_in_with(&mut passkey).await;
        assert_eq!(refused(answer, StatusCode::UNAUTHORIZED).await, refusal);
    }
    // One more try, and then even the right one has to wait.
    let mut forged = laptop.with_another_key();
    browser.try_signing_in_with(&mut forged).await;
    let early = browser.try_signing_in_with(&mut laptop).await;
    refused(early, StatusCode::TOO_MANY_REQUESTS).await;
    assert!(!browser.is_signed_in().await);
    done(browser.sign_in("alex", PASSWORD).await).await;
    done(browser.post("/sign-out", Value::Null).await).await;
    let wait_over = "UPDATE sign_in_attempts SET retry_at = now()";
    database.run(wait_over).await;
    done(browser.try_signing_in_with(&mut laptop).await).await;

    // Strangers can't fill the log, and it still says what was wrong.
    let output = server.output();
    assert!(!output.contains("ERROR"), "{output}");
    assert_eq!(output.matches("refused a passkey").count(), 5, "{output}");

    let events = audit(&alex).await;
    let failed = |detail: &str| {
        let events = events.iter();
        events
            .filter(|event| event[1] == "Failed to sign in" && event[3] == detail)
            .map(|event| event[2].as_str())
            .collect::<Vec<_>>()
    };
    assert_eq!(failed("Unknown passkey"), [""]);
    assert_eq!(failed("With a passkey"), ["alex"; 5]);
    assert_eq!(failed("Too many attempts"), ["alex"]);
}

#[tokio::test]
async fn an_answer_counts_once_and_only_for_its_question() {
    let (database, server, alex) = set_up().await;
    let mut laptop = alex.add_passkey("Laptop").await;
    let browser = Browser::new(&server, "");
    let nobody = browser.post("/sign-in/passkey", laptop.sign(&Value::Null));
    refused(nobody.await, StatusCode::CONFLICT).await;

    // Someone who sees an answer can't use it, neither before nor after its own browser.
    let options = browser.ask("/sign-in/passkey/start").await;
    let answer = laptop.sign(&options);
    let thief = Browser::new(&server, "");
    thief.ask("/sign-in/passkey/start").await;
    refused(
        thief.post("/sign-in/passkey", answer.clone()).await,
        StatusCode::UNAUTHORIZED,
    )
    .await;
    done(browser.post("/sign-in/passkey", answer.clone()).await).await;
    refused(
        browser.post("/sign-in/passkey", answer).await,
        StatusCode::CONFLICT,
    )
    .await;

    // What someone signed to sign in confirms nothing, or the other way around.
    let options = alex.ask("/sign-in/passkey/start").await;
    let answer = alex.post("/confirm/passkey", laptop.sign(&options)).await;
    refused(answer, StatusCode::CONFLICT).await;
    let options = alex.ask("/confirm/passkey/start").await;
    let answer = alex.post("/sign-in/passkey", laptop.sign(&options)).await;
    refused(answer, StatusCode::CONFLICT).await;

    let options = browser.ask("/sign-in/passkey/start").await;
    let late = "UPDATE passkey_questions SET expires_at = now()";
    database.run(late).await;
    let answer = browser
        .post("/sign-in/passkey", laptop.sign(&options))
        .await;
    refused(answer, StatusCode::CONFLICT).await;
}

#[tokio::test]
async fn a_copied_passkey_is_noticed() {
    let (_database, server, alex) = set_up().await;
    let mut laptop = alex.add_passkey("Laptop").await;
    let mut copy = laptop.clone();
    let browser = Browser::new(&server, "");
    done(browser.try_signing_in_with(&mut laptop).await).await;
    done(browser.post("/sign-out", Value::Null).await).await;
    // The copy doesn't know that the other one was used.
    let answer = browser.try_signing_in_with(&mut copy).await;
    refused(answer, StatusCode::UNAUTHORIZED).await;
    let last = audit(&alex).await.pop().unwrap();
    assert_eq!(
        last,
        [
            "",
            "Failed to sign in",
            "alex",
            "Someone may have a copy of their passkey"
        ]
    );
}

#[tokio::test]
async fn a_removed_passkey_stops_working() {
    let (_database, server, alex) = set_up().await;
    let mut laptop = alex.add_passkey("Laptop").await;
    let browser = Browser::new(&server, "");
    let options = browser.ask("/sign-in/passkey/start").await;
    done(alex.delete(&path(&alex, "Laptop").await).await).await;
    let answer = browser
        .post("/sign-in/passkey", laptop.sign(&options))
        .await;
    refused(answer, StatusCode::UNAUTHORIZED).await;
}

#[tokio::test]
async fn people_confirm_with_their_own_passkey() {
    let (database, server, alex) = set_up().await;
    let (_, riley) = invite(&server, &alex, "riley").await;
    let mut laptop = alex.add_passkey("Laptop").await;
    let mut other = riley.add_passkey("Laptop").await;
    database.run(LONG_AGO).await;
    let options = alex.ask("/confirm/passkey/start").await;
    assert_eq!(options["allowCredentials"].as_array().unwrap().len(), 1);
    let answer = alex.post("/confirm/passkey", other.sign(&options)).await;
    refused(answer, StatusCode::UNPROCESSABLE_ENTITY).await;
    let start = alex.post("/passkeys/start", Value::Null).await;
    refused(start, StatusCode::FORBIDDEN).await;

    let options = alex.ask("/confirm/passkey/start").await;
    done(alex.post("/confirm/passkey", laptop.sign(&options)).await).await;
    alex.ask("/passkeys/start").await;
    // Only in this browser.
    let start = riley.post("/passkeys/start", Value::Null).await;
    refused(start, StatusCode::FORBIDDEN).await;
}

#[tokio::test]
async fn a_restored_server_lets_in_only_the_passkeys_of_administrators() {
    let (database, mut server, alex) = set_up().await;
    let (_, riley) = invite(&server, &alex, "riley").await;
    let mut laptop = alex.add_passkey("Laptop").await;
    alex.add_passkey("Lost phone").await;
    let mut other = riley.add_passkey("Laptop").await;
    let asked_before = alex.ask("/sign-in/passkey/start").await;
    server.process.kill().await.unwrap();
    database.finish_restore().await;
    server.start_again(&database, &[]).await;

    let answer = alex.post("/sign-in/passkey", laptop.sign(&asked_before));
    refused(answer.await, StatusCode::CONFLICT).await;
    let answer = riley.try_signing_in_with(&mut other).await;
    let reason = refused(answer, StatusCode::FORBIDDEN).await;
    assert!(
        reason.contains("until an administrator opens it"),
        "{reason}"
    );
    assert!(!riley.is_signed_in().await);
    done(alex.try_signing_in_with(&mut laptop).await).await;
    // What was removed after the backup is back.
    done(alex.delete(&path(&alex, "Lost phone").await).await).await;
    done(alex.post("/open", Value::Null).await).await;
    done(riley.try_signing_in_with(&mut other).await).await;
}

#[tokio::test]
async fn a_flood_of_questions_takes_little_room() {
    let (database, server, alex) = set_up().await;
    let mut laptop = alex.add_passkey("Laptop").await;
    let adding = alex.ask("/passkeys/start").await;
    let flood = async |database: &TestDatabase| {
        database
            .run(
                "INSERT INTO passkey_questions (token_hash, purpose, state, expires_at)
                 SELECT decode(md5(random()::text), 'hex'), 'sign-in', '{}', now() + interval '1 hour'
                 FROM generate_series(1, 1500)",
            )
            .await;
    };
    flood(&database).await;
    let browser = Browser::new(&server, "");
    done(browser.try_signing_in_with(&mut laptop).await).await;
    let asked = "passkey_questions WHERE purpose = 'sign-in'";
    assert_eq!(database.count(asked).await, "999");
    // Whoever is signed in keeps their question.
    let new = json!({ "name": "Phone", "credential": Passkey::new().create(&adding) });
    done(alex.post("/passkeys", new).await).await;
}

#[tokio::test]
async fn a_bare_address_allows_no_passkeys() {
    let (_database, _server, alex) = set_up_with(&[("SWARM_URL", "http://127.0.0.1:8080")]).await;
    assert_eq!(alex.json("/status").await["passkeysAt"], Value::Null);
    for path in ["/passkeys/start", "/sign-in/passkey/start"] {
        let start = alex.post(path, Value::Null).await;
        let reason = refused(start, StatusCode::CONFLICT).await;
        assert!(reason.contains("need a name"), "{reason}");
    }
}
