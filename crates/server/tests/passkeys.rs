//! Signing in with passkeys, and changing the ways to sign in.

mod support;

use reqwest::StatusCode;
use serde_json::{Value, json};
use support::{
    Server, TestDatabase,
    browser::{
        Browser, PASSWORD, WRONG, add, audit, choice, create_link, done, invite, refused, set_up,
        set_up_with, setup_path,
    },
    command,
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
        json!({ "username": "alex", "administrator": true, "mayAddModels": true, "bots": false })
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

/// Whoever finds a device could use it otherwise. Browsers ask the device to check, but only the
/// server can insist on it.
#[tokio::test]
async fn the_server_insists_that_the_device_checked_the_person() {
    let (database, server, alex) = set_up().await;
    let person = add(&alex, "/people", json!({ "username": "riley" })).await;
    let link = create_link(&alex, &person).await;
    let mut laptop = alex.add_passkey("Laptop").await;
    database.run(LONG_AGO).await;
    let browser = Browser::new(&server, "");

    laptop.unlocked = false;
    let answer = browser.try_signing_in_with(&mut laptop).await;
    refused(answer, StatusCode::UNAUTHORIZED).await;
    assert!(!browser.is_signed_in().await);
    let confirm = async |laptop: &mut Passkey| {
        let options = alex.ask("/confirm/passkey/start").await;
        assert_eq!(options["userVerification"], "required");
        alex.post("/confirm/passkey", laptop.sign(&options)).await
    };
    let answer = confirm(&mut laptop).await;
    refused(answer, StatusCode::UNPROCESSABLE_ENTITY).await;
    assert_eq!(alex.json("/ways-to-sign-in").await["confirmed"], false);

    // The same passkey is right once its device has checked.
    laptop.unlocked = true;
    done(confirm(&mut laptop).await).await;
    done(browser.try_signing_in_with(&mut laptop).await).await;

    // Neither can anyone add one like that, on the page or with a link.
    let mut found = Passkey::new();
    found.unlocked = false;
    let answer = alex.try_adding(&mut found, "Found").await;
    refused(answer, StatusCode::UNPROCESSABLE_ENTITY).await;
    let riley = Browser::new(&server, "");
    let answer = riley.try_setting_up_with(&link, "", &mut found).await;
    refused(answer, StatusCode::UNPROCESSABLE_ENTITY).await;
    found.unlocked = true;
    done(alex.try_adding(&mut found, "Found").await).await;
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
async fn a_server_can_do_without_any_password() {
    let database = TestDatabase::new().await;
    let mut server = Server::start(&database.url()).await;
    server.wait_for_ready(200).await;
    let link = setup_path(&server).await;
    let alex = Browser::new(&server, "Alex's laptop");
    let start = format!("{link}/passkey/start");
    let bad = alex.post(&start, json!({ "username": "a b" })).await;
    refused(bad, StatusCode::UNPROCESSABLE_ENTITY).await;
    let options = done(alex.post(&start, json!({ "username": "Alex" })).await).await;
    assert_eq!(options["user"]["name"], "alex");
    let mut laptop = Passkey::new();
    done(alex.try_setting_up_with(&link, "Alex", &mut laptop).await).await;
    let status = alex.json("/status").await;
    assert_eq!(
        status["user"],
        json!({ "username": "alex", "administrator": true, "mayAddModels": true, "bots": false })
    );
    assert_eq!(alex.json("/ways-to-sign-in").await["password"], false);
    refused(
        alex.post(&start, json!({ "username": "eve" })).await,
        StatusCode::NOT_FOUND,
    )
    .await;

    // An invited person does the same.
    let person = add(&alex, "/people", json!({ "username": "riley" })).await;
    let link = create_link(&alex, &person).await;
    let invited = alex.json(&link).await;
    assert_eq!(invited, json!({ "username": "riley", "startsOver": false }));
    let riley = Browser::new(&server, "Riley's phone");
    let mut phone = Passkey::new();
    // The username that is sent can't redirect the link to someone else.
    done(riley.try_setting_up_with(&link, "alex", &mut phone).await).await;
    assert_eq!(riley.json("/status").await["user"]["username"], "riley");
    let people = alex.json("/people").await;
    let people = people.as_array().unwrap();
    assert!(people.iter().all(|person| person["active"] == true));

    let events = audit(&alex).await;
    let labels = events.iter().map(|[by, label, ..]| (&**by, &**label));
    let labels: Vec<_> = labels.collect();
    assert_eq!(
        labels[..3],
        [
            ("alex", "Set up the server"),
            ("alex", "Added a passkey"),
            ("alex", "Signed in")
        ]
    );

    // Still set up after a restart, and a password is never right.
    server.process.kill().await.unwrap();
    server.start_again(&database, &[]).await;
    assert_eq!(alex.json("/status").await["setUp"], true);
    let password = Browser::new(&server, "").sign_in("alex", PASSWORD).await;
    refused(password, StatusCode::UNAUTHORIZED).await;
    done(alex.try_signing_in_with(&mut laptop).await).await;
}

#[tokio::test]
async fn a_new_link_replaces_every_way_to_sign_in() {
    let (_database, server, alex) = set_up().await;
    let (person, riley) = invite(&server, &alex, "riley").await;
    let mut lost = riley.add_passkey("Lost phone").await;
    let link = create_link(&alex, &person).await;
    assert_eq!(alex.json(&link).await["startsOver"], true);
    // Nothing ends before the link is used.
    done(riley.try_signing_in_with(&mut lost).await).await;

    let new_phone = Browser::new(&server, "Riley's new phone");
    // A passkey for the wrong address doesn't use up the link.
    let mut wrong = Passkey::new();
    wrong.address = "https://swarm.example".into();
    refused(
        new_phone.try_setting_up_with(&link, "", &mut wrong).await,
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
    let mut found = Passkey::new();
    done(new_phone.try_setting_up_with(&link, "", &mut found).await).await;
    assert!(!riley.is_signed_in().await);
    let stranger = Browser::new(&server, "");
    refused(
        stranger.try_signing_in_with(&mut lost).await,
        StatusCode::UNAUTHORIZED,
    )
    .await;
    refused(
        stranger.sign_in("riley", PASSWORD).await,
        StatusCode::UNAUTHORIZED,
    )
    .await;
    assert_eq!(names(&new_phone).await, ["Laptop"]);
    let events = audit(&alex).await;
    let replaced = events
        .iter()
        .rev()
        .find(|event| event[1] == "Added a passkey");
    assert_eq!(
        replaced.unwrap()[3],
        "Ended their earlier: password, passkeys"
    );

    // And back to a password.
    let link = create_link(&alex, &person).await;
    done(new_phone.post(&link, choice("", PASSWORD)).await).await;
    assert!(names(&new_phone).await.is_empty());
    refused(
        stranger.try_signing_in_with(&mut found).await,
        StatusCode::UNAUTHORIZED,
    )
    .await;
    done(stranger.sign_in("riley", PASSWORD).await).await;
}

#[tokio::test]
async fn an_answer_for_one_link_is_nothing_for_another() {
    let (_database, server, alex) = set_up().await;
    let riley = add(&alex, "/people", json!({ "username": "riley" })).await;
    let sam = add(&alex, "/people", json!({ "username": "sam" })).await;
    let (first, second) = (
        create_link(&alex, &riley).await,
        create_link(&alex, &sam).await,
    );
    let browser = Browser::new(&server, "");
    let options = browser
        .post(&format!("{first}/passkey/start"), json!({}))
        .await;
    let answer = Passkey::new().create(&done(options).await);
    let new = json!({ "name": "Laptop", "credential": answer });
    refused(
        browser.post(&format!("{second}/passkey"), new).await,
        StatusCode::CONFLICT,
    )
    .await;
}

#[tokio::test]
async fn the_last_way_to_sign_in_stays() {
    let (_database, _server, alex) = set_up().await;
    let removed = alex.delete("/password").await;
    let reason = refused(removed, StatusCode::CONFLICT).await;
    assert!(reason.contains("Add another passkey first"), "{reason}");

    alex.add_passkey("Laptop").await;
    done(alex.delete("/password").await).await;
    refused(alex.delete("/password").await, StatusCode::NOT_FOUND).await;
    let last = audit(&alex).await.pop().unwrap();
    assert_eq!(last, ["alex", "Removed their password", "", ""]);
    // Removing the password doesn't end this sign-in, but the last passkey has to stay now.
    let laptop = path(&alex, "Laptop").await;
    refused(alex.delete(&laptop).await, StatusCode::CONFLICT).await;
    alex.add_passkey("Phone").await;
    let phone = path(&alex, "Phone").await;
    // Of two that go at the same time, one stays.
    let (one, other) = tokio::join!(alex.delete(&laptop), alex.delete(&phone));
    let mut answers = [one.status(), other.status()];
    answers.sort();
    assert_eq!(answers, [StatusCode::NO_CONTENT, StatusCode::CONFLICT]);
    assert_eq!(names(&alex).await.len(), 1);
}

#[tokio::test]
async fn people_choose_a_new_password_themselves() {
    let (database, server, alex) = set_up().await;
    let (_, riley) = invite(&server, &alex, "riley").await;
    let mut key = riley.add_passkey("Security key").await;
    let other = Browser::new(&server, "Someone who knew the password");
    done(other.sign_in("riley", PASSWORD).await).await;
    let forgotten = other.ask("/passkeys/start").await;

    let short = riley.choose_password("too short").await;
    refused(short, StatusCode::UNPROCESSABLE_ENTITY).await;
    database.run(LONG_AGO).await;
    let late = riley.choose_password(WRONG).await;
    refused(late, StatusCode::FORBIDDEN).await;
    assert!(other.is_signed_in().await);
    let options = riley.ask("/confirm/passkey/start").await;
    done(riley.post("/confirm/passkey", key.sign(&options)).await).await;
    done(riley.choose_password(WRONG).await).await;

    // Only this browser stays, and nobody else's end.
    assert!(riley.is_signed_in().await && alex.is_signed_in().await);
    assert!(!other.is_signed_in().await);
    let new = json!({ "name": "Mine", "credential": Passkey::new().create(&forgotten) });
    refused(other.post("/passkeys", new).await, StatusCode::UNAUTHORIZED).await;
    refused(
        other.sign_in("riley", PASSWORD).await,
        StatusCode::UNAUTHORIZED,
    )
    .await;
    done(other.sign_in("riley", WRONG).await).await;
    assert_eq!(names(&riley).await, ["Security key"]);
    let events = audit(&alex).await;
    let chosen = [
        "riley",
        "Chose a password",
        "",
        "Signed out their other browsers",
    ];
    assert!(events.iter().any(|event| event == &chosen), "{events:?}");

    // Also someone who has only passkeys, who can lose them all after that.
    done(riley.delete("/password").await).await;
    done(riley.choose_password(PASSWORD).await).await;
    done(riley.delete(&path(&riley, "Security key").await).await).await;
    done(other.sign_in("riley", PASSWORD).await).await;
}

#[tokio::test]
async fn administrators_choose_a_new_password_on_a_restored_server() {
    let (database, mut server, alex) = set_up().await;
    server.process.kill().await.unwrap();
    database.finish_restore().await;
    server.start_again(&database, &[]).await;
    done(alex.sign_in("alex", PASSWORD).await).await;
    done(alex.choose_password(WRONG).await).await;
    assert_eq!(alex.json("/status").await["closed"], true);
    let browser = Browser::new(&server, "");
    done(browser.sign_in("alex", WRONG).await).await;
}

/// As after a move, or a restore on another computer.
#[tokio::test]
async fn a_server_with_another_name_has_a_way_back() {
    let (database, mut server, alex) = set_up().await;
    let (_, riley) = invite(&server, &alex, "riley").await;
    let mut laptop = alex.add_passkey("Laptop").await;
    riley.add_passkey("Phone").await;
    done(riley.delete("/password").await).await;
    let moved = [("SWARM_URL".to_owned(), "https://swarm.example".to_owned())];
    let restart = async |server: &mut Server| {
        server.process.kill().await.unwrap();
        server.start_again(&database, &moved).await;
    };
    restart(&mut server).await;

    let status = alex.json("/status").await;
    assert_eq!(status["passkeysAt"], "https://swarm.example");
    // An administrator with a password sees who needs a new link.
    let alex = Browser::new(&server, "Alex's laptop");
    done(alex.sign_in("alex", PASSWORD).await).await;
    let people = alex.json("/people").await;
    let active = |name: &str| {
        let mut people = people.as_array().unwrap().iter();
        people.find(|person| person["username"] == name).unwrap()["active"].clone()
    };
    assert_eq!(
        (active("alex"), active("riley")),
        (json!(true), json!(false))
    );
    let ways = alex.json("/ways-to-sign-in").await;
    assert_eq!(ways["passkeys"][0]["works"], false);
    assert_eq!(ways["passkeys"][0]["serverName"], "localhost");
    // Even a browser that would offer it doesn't get in.
    laptop.address = "https://swarm.example".into();
    refused(
        alex.try_signing_in_with(&mut laptop).await,
        StatusCode::UNAUTHORIZED,
    )
    .await;
    // One that doesn't work here is no way to sign in.
    refused(alex.delete("/password").await, StatusCode::CONFLICT).await;

    // Without any password, nobody can manage it, and the server says what to do.
    database.run("UPDATE users SET password_hash = NULL").await;
    restart(&mut server).await;
    server
        .wait_for_line("No administrator can sign in at https://swarm.example")
        .await;
    assert!(!server.output().contains("/setup/"));
    let link = link_from_server(&database, "alex").await.unwrap();
    let browser = Browser::new(&server, "Alex's laptop");
    let mut new = Passkey::new();
    new.address = "https://swarm.example".into();
    new.name = "swarm.example".into();
    done(browser.try_setting_up_with(&link, "", &mut new).await).await;
    assert!(!alex.is_signed_in().await);
    let events = audit(&browser).await;
    let made = events
        .iter()
        .find(|event| event[3] == "On the server itself");
    let made = made.unwrap();
    assert_eq!(made[..3], ["", "Created a sign-in link", "alex"]);
    assert!(link_from_server(&database, "nobody").await.is_none());

    restart(&mut server).await;
    done(browser.try_signing_in_with(&mut new).await).await;
    assert!(!server.output().contains("No administrator"));
}

/// The path of the link that `swarm-server sign-in-link` prints.
async fn link_from_server(database: &TestDatabase, username: &str) -> Option<String> {
    let mut command = command(&database.url());
    command.args(["sign-in-link", username]);
    let output = command.output().await.unwrap();
    let text = String::from_utf8(output.stdout).unwrap();
    assert_eq!(output.status.success(), text.contains("/setup/"));
    let start = text.find("/setup/")?;
    Some(text[start..].lines().next().unwrap().to_owned())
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
