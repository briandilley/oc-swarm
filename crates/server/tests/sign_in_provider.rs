//! Connecting a service that people can sign in through.

mod support;

use std::{cell::Cell, time::Duration};

use reqwest::{Method, Response, StatusCode};
use serde_json::{Value, json};
use sqlx::Connection;
use support::{
    PATIENCE, TestDatabase,
    browser::{
        Browser, PASSWORD, add, audit, choice, create_link, done, invite, person, refused, set_up,
    },
    home::id,
    provider::{CLIENT_ID, CLIENT_SECRET, Certificate, Does, Provider},
};
use tokio::time::{sleep, timeout};

const PATH: &str = "/sign-in-provider";

/// The settings with something else in them.
fn with(settings: &Value, field: &str, value: impl Into<Value>) -> Value {
    let mut settings = settings.clone();
    settings[field] = value.into();
    settings
}

/// Connecting has to fail, and says why.
async fn says(alex: &Browser, settings: &Value) -> String {
    let answer = alex.post(PATH, settings.clone()).await;
    refused(answer, StatusCode::UNPROCESSABLE_ENTITY).await
}

async fn remove(by: &Browser, losing: &[&str]) -> Response {
    by.send(Method::DELETE, PATH, json!({ "losing": losing }))
        .await
}

#[tokio::test]
async fn alex_connects_a_provider_and_changes_it() {
    let (database, server, alex) = set_up().await;
    let (_, riley) = invite(&server, &alex, "riley").await;
    let provider = Provider::start().await;
    let settings = provider.settings();
    // Follows from SWARM_URL, and not from the address that Alex uses.
    let returns_to = "http://localhost:8080/sign-in/provider";
    let nothing = alex.json(PATH).await;
    assert!(nothing["provider"].is_null());

    refused(riley.get(PATH).await, StatusCode::FORBIDDEN).await;
    for method in [Method::POST, Method::PATCH] {
        let answer = riley.send(method, PATH, settings.clone()).await;
        refused(answer, StatusCode::FORBIDDEN).await;
    }
    refused(remove(&riley, &[]).await, StatusCode::FORBIDDEN).await;
    let none = alex.patch(PATH, settings.clone()).await;
    refused(none, StatusCode::NOT_FOUND).await;
    assert!(provider.asked().is_empty());

    // Many providers show the whole address of their description.
    let copied = format!("{}.well-known/openid-configuration", provider.address);
    done(alex.post(PATH, with(&settings, "address", copied)).await).await;
    let folder = "GET /application/o/swarm";
    assert_eq!(
        provider.asked(),
        [
            format!("{folder}/.well-known/openid-configuration"),
            format!("{folder}/jwks"),
        ]
    );
    let shown = alex.json(PATH).await;
    let one = &shown["provider"];
    assert_eq!(one["name"], "Authentik");
    assert_eq!(one["address"], provider.address);
    assert_eq!(one["clientId"], CLIENT_ID);
    assert_eq!(one["hasSecret"], true);
    assert!(one["certificateEnds"].is_string());
    assert_eq!(one["onlyWayFor"], json!([]));
    assert!(says(&alex, &settings).await.contains("already is"));

    // Only what is entered changes.
    let mut change = with(&settings, "name", " Home  login ");
    for kept in ["clientSecret", "certificate"] {
        change.as_object_mut().unwrap().remove(kept);
    }
    let encrypted = "SELECT encode(client_secret, 'hex') FROM sign_in_provider";
    let before = database.text(encrypted).await;
    done(alex.patch(PATH, change.clone()).await).await;
    assert_eq!(database.text(encrypted).await, before);
    done(alex.patch(PATH, change.clone()).await).await;
    done(
        alex.patch(PATH, with(&change, "clientSecret", CLIENT_SECRET))
            .await,
    )
    .await;
    assert_ne!(database.text(encrypted).await, before);
    // Without its certificate, nobody knows it.
    let answer = alex.patch(PATH, with(&change, "certificate", "")).await;
    let reason = refused(answer, StatusCode::UNPROCESSABLE_ENTITY).await;
    assert!(reason.contains("who made the certificate"), "{reason}");
    let other = Provider::start().await;
    let elsewhere = alex
        .patch(PATH, with(&change, "address", &*other.address))
        .await;
    let reason = refused(elsewhere, StatusCode::UNPROCESSABLE_ENTITY).await;
    assert!(reason.contains("Remove Home login first"), "{reason}");
    assert!(other.asked().is_empty());

    // The server's address was another one when Alex entered it there.
    let moved = "UPDATE sign_in_provider SET returns_to = 'https://old.example/sign-in/provider'";
    database.run(moved).await;
    let shown = alex.json(PATH).await;
    assert_eq!(shown["returnsTo"], returns_to);
    assert_eq!(
        shown["provider"]["returnedTo"],
        "https://old.example/sign-in/provider"
    );
    done(alex.patch(PATH, change.clone()).await).await;
    let shown = alex.json(PATH).await;
    assert!(shown["provider"]["returnedTo"].is_null());

    // After a new encryption key.
    let lost = "UPDATE sign_in_provider SET client_secret = NULL";
    database.run(lost).await;
    assert_eq!(alex.json(PATH).await["provider"]["hasSecret"], false);
    let answer = alex.patch(PATH, change).await;
    let reason = refused(answer, StatusCode::UNPROCESSABLE_ENTITY).await;
    assert!(reason.contains("client secret"), "{reason}");

    let saved = "SELECT row_to_json(p)::text FROM sign_in_provider p";
    let events = audit(&alex).await;
    let about: Vec<_> = events
        .iter()
        .filter(|event| event[1].contains("sign-in provider"))
        .map(|[_, label, subject, detail]| format!("{label}: {subject}. {detail}"))
        .collect();
    let at = &provider.address;
    assert_eq!(
        about,
        [
            format!("Connected a sign-in provider: Authentik. At {at}"),
            "Changed the sign-in provider: Home login. Was Authentik".into(),
            "Changed the sign-in provider: Home login. Changed: client secret".into(),
        ]
    );
    for text in [
        shown.to_string(),
        format!("{events:?}"),
        server.log(),
        database.text(saved).await,
    ] {
        assert!(!text.contains(CLIENT_SECRET), "{text}");
    }
}

#[tokio::test]
async fn only_a_provider_that_fits_is_connected() {
    let (database, _server, alex) = set_up().await;
    let provider = Provider::start().await;
    let settings = provider.settings();
    let at = |place: &str| format!("https://{place}/token");
    let database_at = support::postgres();
    for (field, value, reason) in [
        ("issuer", json!("https://auth.example/"), "another one"),
        ("issuer", json!(["a"]), "isn't a provider"),
        ("jwks_uri", Value::Null, "isn't a provider"),
        ("response_types_supported", json!(["id_token"]), "code"),
        (
            "id_token_signing_alg_values_supported",
            json!(["HS256", "none"]),
            "signing key",
        ),
        (
            "token_endpoint_auth_methods_supported",
            json!(["private_key_jwt"]),
            "client secret",
        ),
        (
            "authorization_endpoint",
            json!("http://auth.example/"),
            "https://",
        ),
        (
            "authorization_endpoint",
            json!("javascript:alert(1)"),
            "https://",
        ),
        ("token_endpoint", json!("http://127.0.0.1/"), "https://"),
        ("token_endpoint", json!(at("169.254.169.254")), "can't be"),
        ("jwks_uri", json!(at("[fd00:ec2::254]")), "can't be"),
        ("jwks_uri", json!(at(&database_at)), "can't be"),
    ] {
        provider.says(field, value.clone());
        let told = says(&alex, &settings).await;
        assert!(told.contains(reason), "{field} {value}: {told}");
        // It may not put its own words on our page.
        assert!(!told.contains("alert") && !told.contains("auth.example"));
        provider.says_the_usual();
    }
    provider.has_keys(json!([]));
    assert!(says(&alex, &settings).await.contains("signing key"));
    provider.asked();

    for (does, reason) in [
        (Does::Moves, "points to another address"),
        (Does::Prints, "isn't a provider"),
        (Does::TooMuch, "isn't a provider"),
        (Does::Nothing, "can't reach"),
    ] {
        provider.does(does);
        let told = says(&alex, &settings).await;
        assert!(told.contains(reason), "{told}");
        assert_eq!(provider.asked().len(), 1);
    }
    for (field, value, reason) in [
        ("name", "", "name"),
        ("address", "http://auth.example", "https://"),
        ("address", "https://169.254.169.254", "can't be"),
        ("address", "https://127.0.0.1:1", "same computer"),
        ("clientId", " ", "client ID"),
        ("clientId", "a\u{e9}", "client ID"),
        ("clientSecret", "", "client secret"),
        ("clientSecret", "a\nb", "client secret"),
    ] {
        let told = says(&alex, &with(&settings, field, value)).await;
        assert!(told.contains(reason), "{field} {value}: {told}");
    }
    assert!(provider.asked().is_empty());
    assert_eq!(database.count("sign_in_provider").await, "0");
}

#[tokio::test]
async fn a_certificate_of_their_own_counts_for_as_long_as_it_lasts() {
    let (_database, _server, alex) = set_up().await;
    let own = Provider::with(Certificate::Own).await;
    let settings = own.settings();
    let told = says(&alex, &with(&settings, "certificate", "")).await;
    assert!(told.contains("who made the certificate"), "{told}");
    let other = Provider::with(Certificate::Own).await;
    let told = says(&alex, &with(&settings, "certificate", &*other.certificate)).await;
    assert!(told.contains("certificate of 127.0.0.1"), "{told}");
    assert!(own.asked().is_empty(), "it was asked anyway");

    let ended = Provider::with(Certificate::Ended).await;
    let told = says(&alex, &ended.settings()).await;
    assert!(told.contains("has ended"), "{told}");
    assert!(ended.asked().is_empty());

    let key = "-----BEGIN PRIVATE KEY-----\nAAAA\n-----END PRIVATE KEY-----\n";
    let broken = "-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n";
    for (text, reason) in [
        (format!("{}{key}", own.certificate), "private key"),
        (own.certificate.replace("END", "AND"), "whole certificate"),
        ("authentik.internal".into(), "whole certificate"),
        (broken.into(), "can't read that certificate"),
        (own.certificate.repeat(9), "too many"),
    ] {
        let told = says(&alex, &with(&settings, "certificate", text)).await;
        assert!(told.contains(reason), "{told}");
    }

    done(alex.post(PATH, settings).await).await;
    assert_eq!(own.asked().len(), 2);
}

/// Connects a provider where everyone has an account.
const ALL_LINKED: &str = "
    INSERT INTO sign_in_provider
            (id, name, issuer, client_id, client_secret, certificates, returns_to)
        VALUES (gen_random_uuid(), 'Authentik', '', '', '', '{}', '');
    INSERT INTO linked_accounts (provider_id, subject, user_id)
        SELECT p.id, username, u.id FROM users u, sign_in_provider p";

#[tokio::test]
async fn one_administrator_always_has_a_password_or_passkey() {
    let (database, mut server, alex) = set_up().await;
    let (riley_path, riley) = invite(&server, &alex, "riley").await;
    let (sam_path, sam) = invite(&server, &alex, "sam").await;
    database.run(ALL_LINKED).await;
    let me = person(&alex, "alex").await;
    let role = |administrator: bool| json!({ "administrator": administrator });

    // Sam manages nothing, so the provider is enough.
    done(sam.delete("/password").await).await;
    assert_eq!(alex.json(&sam_path).await["active"], true);
    let reason = refused(alex.delete("/password").await, StatusCode::CONFLICT).await;
    assert!(reason.contains("One administrator always"), "{reason}");
    done(alex.patch(&sam_path, role(true)).await).await;
    refused(alex.delete("/password").await, StatusCode::CONFLICT).await;
    for answer in [alex.patch(&me, role(false)).await, alex.delete(&me).await] {
        let reason = refused(answer, StatusCode::UNPROCESSABLE_ENTITY).await;
        assert!(reason.contains("only administrator"), "{reason}");
    }

    // Of two that go at the same time, one stays.
    done(alex.patch(&riley_path, role(true)).await).await;
    let (one, other) = tokio::join!(alex.delete("/password"), riley.delete("/password"));
    let mut answers = [one.status(), other.status()];
    answers.sort();
    assert_eq!(answers, [StatusCode::NO_CONTENT, StatusCode::CONFLICT]);

    // Not even without any does a stranger get to set up the server again.
    let none = "UPDATE users SET password_hash = NULL";
    database.run(none).await;
    server.process.kill().await.unwrap();
    server.start_again(&database, &[]).await;
    server.wait_for_line("sign-in-link <username>").await;
    assert!(!server.log().contains("/setup/"));
    // Whoever comes through the provider can still manage the rest.
    let guest = add(&alex, "/people", json!({ "username": "guest" })).await;
    done(alex.patch(&guest, role(true)).await).await;
    done(alex.delete(&sam_path).await).await;
    done(alex.patch(&riley_path, role(false)).await).await;
    // The guest can't sign in yet, so Alex is the last one.
    for answer in [alex.patch(&me, role(false)).await, alex.delete(&me).await] {
        refused(answer, StatusCode::UNPROCESSABLE_ENTITY).await;
    }
}

/// Returns once this many changes wait for others, or earlier if it is so.
async fn until_waiting(database: &TestDatabase, changes: usize, or: impl Fn() -> bool) {
    let waiting = "SELECT count(*)::text FROM pg_stat_activity
         WHERE datname = current_database() AND wait_event_type = 'Lock'";
    let waits = async {
        while !or() && database.text(waiting).await != changes.to_string() {
            sleep(Duration::from_millis(20)).await;
        }
    };
    timeout(PATIENCE, waits).await.unwrap();
}

#[tokio::test]
async fn nobody_loses_their_only_way_in_unseen() {
    let (database, server, alex) = set_up().await;
    let (riley_path, riley) = invite(&server, &alex, "riley").await;
    database.run(ALL_LINKED).await;
    // Stops the removal after it has seen that everyone has another way in.
    let held = "SELECT 1 FROM linked_accounts FOR UPDATE";
    let held = database.hold(held).await;
    let answered = Cell::new(false);
    let give_up_password = async {
        until_waiting(&database, 1, || false).await;
        let answer = riley.delete("/password").await;
        answered.set(true);
        answer
    };
    let go_on = async {
        until_waiting(&database, 1, || false).await;
        until_waiting(&database, 2, || answered.get()).await;
        held.close().await.unwrap();
    };
    let (removed, password, ()) = tokio::join!(remove(&alex, &[]), give_up_password, go_on);
    done(removed).await;
    let reason = refused(password, StatusCode::CONFLICT).await;
    assert!(reason.contains("couldn't sign in here"), "{reason}");
    assert_eq!(alex.json(&riley_path).await["active"], true);
}

#[tokio::test]
async fn a_linked_account_is_no_way_in_without_the_client_secret() {
    let (database, server, alex) = set_up().await;
    let (riley_path, riley) = invite(&server, &alex, "riley").await;
    let (sam_path, sam) = invite(&server, &alex, "sam").await;
    database.run(ALL_LINKED).await;
    done(sam.delete("/password").await).await;
    // As after a new encryption key.
    let lost = "UPDATE sign_in_provider SET client_secret = NULL";
    database.run(lost).await;
    let reason = refused(riley.delete("/password").await, StatusCode::CONFLICT).await;
    assert!(reason.contains("couldn't sign in here"), "{reason}");
    assert_eq!(alex.json(&riley_path).await["active"], true);
    assert_eq!(alex.json(&sam_path).await["active"], false);
    // Sam's would work again with a new secret, and not after this.
    let shown = alex.json(PATH).await;
    assert_eq!(shown["provider"]["onlyWayFor"][0]["username"], "sam");
    refused(remove(&alex, &[]).await, StatusCode::CONFLICT).await;

    database
        .run("UPDATE sign_in_provider SET client_secret = ''")
        .await;
    assert_eq!(alex.json(&sam_path).await["active"], true);
    done(riley.delete("/password").await).await;
}

#[tokio::test]
async fn a_sign_in_link_also_ends_the_link_to_an_account() {
    let (database, server, alex) = set_up().await;
    let (riley_path, riley) = invite(&server, &alex, "riley").await;
    database.run(ALL_LINKED).await;
    done(riley.delete("/password").await).await;
    let link = create_link(&alex, &riley_path).await;
    let phone = Browser::new(&server, "Riley's phone");
    assert_eq!(phone.json(&link).await["startsOver"], true);
    done(phone.post(&link, choice("", PASSWORD)).await).await;
    assert!(!riley.is_signed_in().await);
    let linked = "linked_accounts JOIN users ON id = user_id WHERE username = 'riley'";
    assert_eq!(database.count(linked).await, "0");
    let events = audit(&alex).await;
    let chose = [
        "riley",
        "Chose a password",
        "",
        "Ended their earlier: linked account",
    ];
    assert!(events.iter().any(|event| event == &chose), "{events:?}");
}

#[tokio::test]
async fn removing_it_ends_what_came_through_it() {
    let (database, mut server, alex) = set_up().await;
    let (riley_path, riley) = invite(&server, &alex, "riley").await;
    let (sam_path, sam) = invite(&server, &alex, "sam").await;
    let provider = Provider::start().await;
    done(alex.post(PATH, provider.settings()).await).await;
    // Riley has nothing else, and Sam came with a password this time.
    database
        .run(
            "INSERT INTO linked_accounts (provider_id, subject, user_id)
                 SELECT p.id, username, u.id FROM users u, sign_in_provider p
                 WHERE username <> 'alex';
             UPDATE users SET password_hash = NULL WHERE username = 'riley';
             UPDATE sign_ins SET provider_id = p.id FROM users u, sign_in_provider p
                 WHERE u.id = user_id AND username = 'riley'",
        )
        .await;
    assert_eq!(alex.json(&riley_path).await["active"], true);
    let shown = alex.json(PATH).await;
    assert_eq!(
        shown["provider"]["onlyWayFor"],
        json!([{ "id": id(&riley_path), "username": "riley" }])
    );
    for seen in [&[][..], &[id(&riley_path), id(&sam_path)], &[id(&sam_path)]] {
        let reason = refused(remove(&alex, seen).await, StatusCode::CONFLICT).await;
        assert!(reason.contains("Look again"), "{reason}");
    }
    assert!(riley.is_signed_in().await);

    // A backup brings back one that was removed, so this works before anyone opens the server.
    server.process.kill().await.unwrap();
    let backup = database.back_up().await;
    server.start_again(&database, &[]).await;
    done(remove(&alex, &[id(&riley_path)]).await).await;
    assert!(!riley.is_signed_in().await);
    assert!(sam.is_signed_in().await && alex.is_signed_in().await);
    assert_eq!(alex.json(&riley_path).await["active"], false);
    refused(remove(&alex, &[]).await, StatusCode::NOT_FOUND).await;
    let events = audit(&alex).await;
    assert_eq!(
        events.last().unwrap()[1..],
        [
            "Removed the sign-in provider",
            "Authentik",
            "Need a link to sign in again: riley",
        ]
    );

    server.process.kill().await.unwrap();
    database.restore(backup).await;
    server.start_again(&database, &[]).await;
    done(alex.sign_in("alex", PASSWORD).await).await;
    assert_eq!(alex.json("/status").await["closed"], true);
    assert_eq!(alex.json(PATH).await["provider"]["name"], "Authentik");
    done(remove(&alex, &[id(&riley_path)]).await).await;
    assert!(alex.json(PATH).await["provider"].is_null());
}
