//! Signing in through a sign-in provider, and proving there again who someone is.

mod support;

use std::time::Duration;

use reqwest::{Response, StatusCode};
use serde_json::{Value, json};
use support::{
    PATIENCE, Server, TestDatabase,
    browser::{
        Browser, PASSWORD, add, audit, choice, cookie, create_link, done, invite, person, refused,
        set_up,
    },
    command,
    provider::{Does, Provider, Signs},
};
use time::OffsetDateTime;
use tokio::{
    task::JoinSet,
    time::{sleep, timeout},
};

const START: &str = "/sign-in/provider/start";
const CONFIRM: &str = "/confirm/provider/start";
const ACCOUNT: &str = "/setup-account";
const FOUND: &str = "/setup?account=found";
const EXPIRED: &str = "/sign-in?problem=expired";
const UNKNOWN: &str = "/sign-in?problem=unknown";
const CONFIRMED: &str = "/ways-to-sign-in?account=confirmed";
const NOT_AGAIN: &str = "/ways-to-sign-in?problem=not-again";

struct Home {
    database: TestDatabase,
    server: Server,
    provider: Provider,
    alex: Browser,
    riley: Browser,
    riley_path: String,
}

/// Alex and Riley have linked accounts, which the provider calls `alex-1` and `riley-1`.
async fn home() -> Home {
    let (database, server, alex) = set_up().await;
    let (riley_path, riley) = invite(&server, &alex, "riley").await;
    let provider = Provider::start().await;
    done(alex.post("/sign-in-provider", provider.settings()).await).await;
    let linked = "INSERT INTO linked_accounts (provider_id, subject, user_id)
        SELECT p.id, username || '-1', u.id FROM users u, sign_in_provider p";
    database.run(linked).await;
    provider.asked();
    Home {
        database,
        server,
        provider,
        alex,
        riley,
        riley_path,
    }
}

/// Where the server sends someone.
async fn leave(by: &Browser, to: &str) -> String {
    let sent = done(by.post(to, Value::Null).await).await;
    sent["address"].as_str().unwrap().to_owned()
}

impl Home {
    fn stranger(&self) -> Browser {
        Browser::new(&self.server, "a phone")
    }

    /// Someone signs in with this account at the provider. Returns where they end up here.
    async fn come(&self, by: &Browser, account: &str) -> String {
        let back = self.provider.sign_in(&leave(by, START).await, account);
        by.open(&back).await
    }

    async fn confirm(&self, account: &str) -> String {
        let address = leave(&self.riley, CONFIRM).await;
        assert!(Provider::asks_again(&address));
        let back = self.provider.sign_in(&address, account);
        self.riley.open(&back).await
    }

    /// Someone uses a sign-in link with this account at the provider. They still have to agree.
    async fn use_link(&self, by: &Browser, link: &str, account: &str) -> String {
        let address = leave(by, &format!("{link}/provider/start")).await;
        assert!(Provider::asks_again(&address));
        by.open(&self.provider.sign_in(&address, account)).await
    }

    async fn last_problem(&self) -> String {
        let shown = self.alex.json("/sign-in-provider").await;
        let problem = shown["provider"]["lastProblem"].as_str();
        problem.unwrap_or_default().to_owned()
    }
}

async fn is_confirmed(by: &Browser) -> bool {
    by.json("/ways-to-sign-in").await["confirmed"] == true
}

fn now() -> i64 {
    OffsetDateTime::now_utc().unix_timestamp()
}

#[tokio::test]
async fn riley_signs_in_through_the_provider() {
    let home = home().await;
    let phone = home.stranger();
    let status = phone.json("/status").await;
    let offered = json!({ "name": "Authentik", "at": "http://localhost:8080" });
    assert_eq!(status["signInProvider"], offered);

    let sent = phone.post(START, Value::Null).await;
    let kept = cookie(&sent);
    assert!(kept.contains("HttpOnly") && kept.contains("SameSite=Lax"));
    let sent = done(sent).await;
    let address = sent["address"].as_str().unwrap();
    // It may still know them. That's what people want from it.
    assert!(!Provider::asks_again(address));
    // Other people have Riley's old name now, and nothing here comes from the provider.
    home.provider.claims(json!({
        "preferred_username": "alex", "email": "alex@home.example",
        "groups": ["administrators"], "roles": ["admin"], "admin": true,
    }));
    let back = home.provider.sign_in(address, "riley-1");
    assert_eq!(phone.open(&back).await, "/");
    let user = &phone.json("/status").await["user"];
    assert_eq!(user["username"], "riley");
    assert_eq!(user["administrator"], false);
    refused(phone.get("/people").await, StatusCode::FORBIDDEN).await;
    assert!(is_confirmed(&phone).await);

    let signed_in = ["riley", "Signed in", "", "Through Authentik"];
    let events = audit(&home.alex).await;
    assert!(events.iter().any(|event| event == &signed_in), "{events:?}");
    // It ends with the link, like every sign-in that came through it.
    done(home.riley.delete("/linked-account").await).await;
    assert!(!phone.is_signed_in().await);
    assert_eq!(home.come(&phone, "riley-1").await, UNKNOWN);

    // Without its client secret, it isn't offered.
    let lost = "UPDATE sign_in_provider SET client_secret = NULL";
    home.database.run(lost).await;
    assert!(phone.json("/status").await["signInProvider"].is_null());
    refused(phone.post(START, Value::Null).await, StatusCode::NOT_FOUND).await;
}

#[tokio::test]
async fn an_unknown_account_makes_nobody() {
    let home = home().await;
    let phone = home.stranger();
    // Like Riley in everything except the ID.
    home.provider.claims(json!({
        "preferred_username": "riley", "name": "riley", "email": "riley@home.example",
        "email_verified": true,
    }));
    for account in ["riley", "Riley-1", "riley-1 ", "riley-2"] {
        assert_eq!(home.come(&phone, account).await, UNKNOWN, "{account}");
    }
    assert_eq!(home.database.count("users").await, "2");
    done(home.alex.delete(&home.riley_path).await).await;
    assert_eq!(home.come(&phone, "riley-1").await, UNKNOWN);
    assert_eq!(home.database.count("users").await, "1");
    assert!(!phone.is_signed_in().await);

    // Strangers can't fill the log.
    let events = audit(&home.alex).await;
    let failed = events
        .iter()
        .filter(|event| event[1] == "Failed to sign in");
    let failed: Vec<_> = failed.map(|event| &*event[3]).collect();
    assert_eq!(failed, ["Unknown account at the sign-in provider"]);

    let back = home.provider.sign_in(&leave(&phone, START).await, "x");
    let state = back.split_once("&state=").unwrap().1;
    let canceled = format!("/sign-in/provider?error=access_denied&state={state}");
    assert_eq!(phone.open(&canceled).await, "/sign-in?problem=canceled");
    home.provider.signs(Signs::WithAnotherKey);
    let forged = home.come(&phone, "alex-1").await;
    assert_eq!(forged, "/sign-in?problem=wrong");
    assert!(!phone.is_signed_in().await);
}

#[tokio::test]
async fn only_a_new_sign_in_there_confirms_who_someone_is() {
    let home = home().await;
    let Home {
        provider,
        riley,
        database,
        ..
    } = &home;
    // The provider knew them for an hour, or doesn't say how long.
    for since in [json!(now() - 3600), Value::Null, json!(now() * 1000)] {
        provider.claims(json!({ "auth_time": since }));
        assert_eq!(home.come(riley, "riley-1").await, "/", "{since}");
        assert!(!is_confirmed(riley).await, "{since}");
        refused(riley.delete("/password").await, StatusCode::FORBIDDEN).await;
        assert_eq!(home.confirm("riley-1").await, NOT_AGAIN, "{since}");
        assert!(!is_confirmed(riley).await, "{since}");
    }

    // It counts from when they did it there.
    provider.claims(json!({ "auth_time": now() - 9 * 60 }));
    assert_eq!(home.confirm("riley-1").await, CONFIRMED);
    assert!(is_confirmed(riley).await);
    let lately = "sign_ins WHERE confirmed_at > now() - interval '8 minutes' AND provider_id";
    assert_eq!(database.count(&format!("{lately} IS NOT NULL")).await, "0");
    let long_ago = "UPDATE sign_ins SET confirmed_at = now() - interval '11 minutes'";
    database.run(long_ago).await;
    provider.claims(json!({}));
    // Someone else's account there, whether or not they are here too.
    for account in ["alex-1", "sam-1"] {
        let another = home.confirm(account).await;
        assert_eq!(another, "/ways-to-sign-in?problem=another");
        assert!(!is_confirmed(riley).await);
    }
    assert_eq!(home.confirm("riley-1").await, CONFIRMED);
    let events = audit(&home.alex).await;
    let confirmed = ["riley", "Confirmed who they are", "", "Through Authentik"];
    assert_eq!(events.last().unwrap(), &confirmed);
    done(riley.delete("/password").await).await;

    // One that lasts longer already stays.
    provider.claims(json!({ "auth_time": now() - 9 * 60 }));
    assert_eq!(home.confirm("riley-1").await, CONFIRMED);
    assert_ne!(database.count(&format!("{lately} IS NOT NULL")).await, "0");

    let unlinked = "DELETE FROM linked_accounts USING users WHERE id = user_id
        AND username = 'alex'";
    database.run(unlinked).await;
    let answer = home.alex.post(CONFIRM, Value::Null).await;
    refused(answer, StatusCode::NOT_FOUND).await;
}

#[tokio::test]
async fn an_answer_only_counts_for_what_someone_asked() {
    let home = home().await;
    let Home {
        provider, riley, ..
    } = &home;
    // Two at once sign in once.
    let phone = home.stranger();
    let back = provider.sign_in(&leave(&phone, START).await, "riley-1");
    let both = tokio::join!(phone.open(&back), phone.open(&back));
    let mut both = [both.0, both.1];
    both.sort();
    assert_eq!(both[0], "/");
    assert!(both[1].ends_with("?problem=expired"), "{both:?}");
    let came = "sign_ins WHERE provider_id IS NOT NULL";
    assert_eq!(home.database.count(came).await, "1");
    let again = phone.open(&back).await;
    assert_eq!(again, "/ways-to-sign-in?problem=expired");

    // Another browser has another cookie, or none.
    let tablet = home.stranger();
    let back = provider.sign_in(&leave(&tablet, START).await, "riley-1");
    let other = home.stranger();
    assert_eq!(other.open(&back).await, "/sign-in?problem=expired");
    leave(&other, START).await;
    assert_eq!(other.open(&back).await, "/sign-in?problem=expired");
    assert!(!other.is_signed_in().await);

    // One to confirm doesn't sign anyone in, and doesn't count after signing out.
    let back = provider.sign_in(&leave(riley, CONFIRM).await, "riley-1");
    done(riley.post("/sign-out", Value::Null).await).await;
    assert_eq!(riley.open(&back).await, "/sign-in?problem=expired");
    assert!(!riley.is_signed_in().await);
    done(riley.sign_in("riley", PASSWORD).await).await;
    assert_eq!(riley.open(&back).await, "/ways-to-sign-in?problem=expired");
    // One to sign in confirms nothing for whoever is there already.
    let long_ago = "UPDATE sign_ins SET confirmed_at = now() - interval '11 minutes'";
    home.database.run(long_ago).await;
    let back = provider.sign_in(&leave(riley, START).await, "alex-1");
    assert_eq!(riley.open(&back).await, "/");
    let user = &riley.json("/status").await["user"];
    assert_eq!(user["username"], "alex");
}

#[tokio::test]
async fn nobody_waits_for_strangers_or_for_a_provider_that_is_away() {
    let home = home().await;
    let Home {
        provider, riley, ..
    } = &home;
    // More strangers than there are places.
    let mut strangers = JoinSet::new();
    let mut ready = Vec::new();
    for _ in 0..12 {
        let stranger = home.stranger();
        let back = provider.sign_in(&leave(&stranger, START).await, "nobody");
        ready.push((stranger, back));
    }
    provider.asked();
    provider.does(Does::HoldsCodes);
    for (stranger, back) in ready {
        strangers.spawn(async move { stranger.open(&back).await });
    }
    let codes = || async {
        let mut asked = 0;
        while asked < 4 {
            let new = provider.asked();
            asked += new.iter().filter(|one| one.starts_with("POST")).count();
            sleep(Duration::from_millis(10)).await;
        }
    };
    timeout(PATIENCE, codes()).await.unwrap();

    // Their places are all taken now, and everyone else goes on.
    let soon = Duration::from_secs(3);
    let others = async {
        provider.does(Does::Well);
        assert_eq!(home.confirm("riley-1").await, CONFIRMED);
        leave(&home.alex, "/linked-account/start").await;
        done(
            home.alex
                .patch("/sign-in-provider", provider.settings())
                .await,
        )
        .await;
    };
    timeout(soon, others).await.expect("they waited");
    // Nobody holds a place for long, so another stranger gets one after them.
    assert_eq!(home.come(&home.stranger(), "riley-1").await, "/");
    // The first four never got an answer, and the others did once it was their turn.
    let mut ends = Vec::new();
    while let Some(ended) = strangers.join_next().await {
        ends.push(ended.unwrap());
    }
    ends.sort();
    assert_eq!(ends[..4], ["/sign-in?problem=silent"; 4]);
    assert_eq!(ends[4..], [UNKNOWN; 8]);

    // Saving the settings makes the server ask again where it answers what.
    done(
        home.alex
            .patch("/sign-in-provider", provider.settings())
            .await,
    )
    .await;
    provider.does(Does::Nothing);
    let others = async {
        let phone = home.stranger();
        assert_eq!(
            phone.json("/status").await["signInProvider"]["name"],
            "Authentik"
        );
        done(phone.sign_in("riley", PASSWORD).await).await;
    };
    timeout(soon, others).await.expect("they waited");
    // It is asked once, however many want to go there, and also right after that.
    provider.asked();
    let start = async || -> Response { home.stranger().post(START, Value::Null).await };
    let many = tokio::join!(start(), start(), start(), start(), start(), start());
    for answer in [
        many.0,
        many.1,
        many.2,
        many.3,
        many.4,
        many.5,
        start().await,
    ] {
        let reason = refused(answer, StatusCode::BAD_GATEWAY).await;
        assert!(reason.contains("doesn't answer as it should"), "{reason}");
    }
    assert_eq!(provider.asked().len(), 1);
    assert!(home.last_problem().await.contains("can't reach"));
    assert!(riley.is_signed_in().await);
}

#[tokio::test]
async fn made_up_answers_keep_nobody_out() {
    let home = home().await;
    let Home { provider, .. } = &home;
    provider.signs(Signs::WithTheSecret);
    let wrong = home.come(&home.stranger(), "riley-1").await;
    assert_eq!(wrong, "/sign-in?problem=wrong");
    provider.signs(Signs::Well);
    let real = home.last_problem().await;
    assert!(real.contains("signing key"), "{real}");
    provider.asked();

    for _ in 0..60 {
        let stranger = home.stranger();
        let back = provider.sign_in(&leave(&stranger, START).await, "riley-1");
        let state = back.split_once("&state=").unwrap().1;
        let made_up = format!("/sign-in/provider?code=made-up&state={state}");
        assert_eq!(stranger.open(&made_up).await, "/sign-in?problem=silent");
    }
    // Right after that, Riley gets in.
    assert_eq!(home.come(&home.stranger(), "riley-1").await, "/");
    // It said earlier where it answers what, and that counts for all of them.
    let asked = provider.asked();
    assert!(!asked.iter().any(|one| one.contains("well-known")));
    // Alex still sees what matters.
    assert_eq!(home.last_problem().await, real);
    let events = audit(&home.alex).await;
    let failed = events
        .iter()
        .filter(|event| event[1] == "Failed to sign in");
    let failed: Vec<_> = failed.map(|event| &*event[3]).collect();
    assert_eq!(failed, ["Wrong answer from the sign-in provider"]);
}

#[tokio::test]
async fn nobody_learns_who_had_an_account_here() {
    let home = home().await;
    done(home.alex.delete(&home.riley_path).await).await;
    // Nothing here knows Riley's account any more. So the server looks for it like for one that
    // nobody ever had, finds as little, and can't answer sooner or later.
    for table in ["linked_accounts", "found_accounts"] {
        let known = format!("{table} WHERE subject = 'riley-1'");
        assert_eq!(home.database.count(&known).await, "0", "{table}");
    }
    let phone = home.stranger();
    for account in ["riley-1", "nobody-1"] {
        assert_eq!(home.come(&phone, account).await, UNKNOWN, "{account}");
    }
    let failed = "audit_events WHERE action = 'sign_in.failed'";
    assert_eq!(home.database.count(failed).await, "1");
}

#[tokio::test]
async fn whoever_has_only_the_provider_can_confirm_there() {
    let home = home().await;
    let Home {
        provider, riley, ..
    } = &home;
    let says_when =
        async || home.alex.json("/sign-in-provider").await["provider"]["saysWhen"].clone();
    assert!(says_when().await.is_null());
    provider.claims(json!({ "auth_time": null }));
    // Nobody asked it for the time.
    assert_eq!(home.come(&home.stranger(), "riley-1").await, "/");
    assert!(says_when().await.is_null());
    let long_ago = "UPDATE sign_ins SET confirmed_at = now() - interval '11 minutes'";
    home.database.run(long_ago).await;
    // They still have a password, which proves more.
    assert_eq!(home.confirm("riley-1").await, NOT_AGAIN);
    assert_eq!(says_when().await, false);
    let only = "UPDATE users SET password_hash = NULL WHERE username = 'riley'";
    home.database.run(only).await;
    assert_eq!(home.come(riley, "riley-1").await, "/");
    assert!(!is_confirmed(riley).await);
    let another = home.confirm("alex-1").await;
    assert_eq!(another, "/ways-to-sign-in?problem=another");
    // It says that it didn't ask them now, or something that can't be right.
    for since in [json!(now() - 3600), json!(now() * 1000), json!("now")] {
        provider.claims(json!({ "auth_time": since }));
        assert_eq!(home.confirm("riley-1").await, NOT_AGAIN, "{since}");
        assert!(!is_confirmed(riley).await, "{since}");
    }

    assert_eq!(says_when().await, true);
    provider.claims(json!({ "auth_time": null }));
    assert_eq!(home.confirm("riley-1").await, CONFIRMED);
    assert!(is_confirmed(riley).await);
    done(riley.choose_password(PASSWORD).await).await;
}

#[tokio::test]
async fn only_administrators_come_through_it_after_a_restore() {
    let mut home = home().await;
    home.server.process.kill().await.unwrap();
    let backup = home.database.back_up().await;
    home.database.restore(backup).await;
    home.server.start_again(&home.database, &[]).await;
    let phone = home.stranger();
    let closed = home.come(&phone, "riley-1").await;
    assert_eq!(closed, "/sign-in?problem=closed");
    assert!(!phone.is_signed_in().await);
    assert_eq!(home.come(&phone, "alex-1").await, "/");
    let status = phone.json("/status").await;
    assert_eq!(status["closed"], true);
    assert_eq!(status["user"]["username"], "alex");
    // A new sign-in link works, but lets Riley in only once the server is open, like for a password.
    let link = create_link(&phone, &home.riley_path).await;
    let riley = home.stranger();
    assert_eq!(home.use_link(&riley, &link, "riley-1").await, FOUND);
    done(riley.post(ACCOUNT, Value::Null).await).await;
    assert!(!riley.is_signed_in().await);
    done(phone.post("/open", Value::Null).await).await;
    assert!(riley.is_signed_in().await);
}

#[tokio::test]
async fn riley_starts_with_a_sign_in_link_and_the_provider() {
    let home = home().await;
    // Alex invites Riley anew.
    done(home.alex.delete(&home.riley_path).await).await;
    let riley = add(&home.alex, "/people", json!({ "username": "riley" })).await;
    let link = create_link(&home.alex, &riley).await;
    let phone = home.stranger();
    home.provider
        .claims(json!({ "name": "Alex", "preferred_username": "riley.home" }));
    assert_eq!(home.use_link(&phone, &link, "riley-1").await, FOUND);
    let found = phone.json(ACCOUNT).await;
    assert_eq!(
        found,
        json!({
            "username": "riley", "startsOver": false,
            "provider": "Authentik", "name": "riley.home"
        })
    );

    // Not before they agree, and only in this browser.
    let linked = "linked_accounts WHERE subject = 'riley-1'";
    assert_eq!(home.database.count(linked).await, "0");
    assert!(!phone.is_signed_in().await);
    let other = home.stranger();
    assert!(!other.get(ACCOUNT).await.status().is_success());
    assert!(!other.post(ACCOUNT, Value::Null).await.status().is_success());
    // What came back for a link can't be linked by someone who is signed in.
    done(phone.sign_in("alex", PASSWORD).await).await;
    let mine = phone.post("/linked-account", Value::Null).await;
    refused(mine, StatusCode::CONFLICT).await;

    done(phone.post(ACCOUNT, Value::Null).await).await;
    let user = &phone.json("/status").await["user"];
    assert_eq!(user["username"], "riley");
    assert_eq!(user["administrator"], false);
    assert_eq!(home.database.count(linked).await, "1");
    // The link is used up, and proved as much as for a new password.
    refused(phone.get(&link).await, StatusCode::NOT_FOUND).await;
    assert!(!phone.post(ACCOUNT, Value::Null).await.status().is_success());
    assert!(is_confirmed(&phone).await);
    assert_eq!(home.come(&other, "riley-1").await, "/");

    let events = audit(&home.alex).await;
    let label = "Linked their account at the sign-in provider";
    let expected = ["riley", label, "", "At Authentik"];
    assert!(events.iter().any(|event| event == &expected), "{events:?}");
    // It came through the provider, so it ends together with the link. The password signs out the
    // other browser, which has to come back first.
    done(phone.choose_password(PASSWORD).await).await;
    assert_eq!(home.come(&other, "riley-1").await, "/");
    done(other.delete("/linked-account").await).await;
    assert!(!phone.is_signed_in().await);
}

#[tokio::test]
async fn a_sign_in_link_with_the_provider_ends_everything_from_before() {
    let home = home().await;
    // The same account as before, and then another.
    for account in ["riley-1", "riley-2"] {
        let before = home.stranger();
        let password = "UPDATE users SET password_hash =
            (SELECT password_hash FROM users WHERE username = 'alex') WHERE username = 'riley'";
        home.database.run(password).await;
        done(before.sign_in("riley", PASSWORD).await).await;

        let link = create_link(&home.alex, &home.riley_path).await;
        let phone = home.stranger();
        assert_eq!(home.use_link(&phone, &link, account).await, FOUND);
        assert_eq!(phone.json(ACCOUNT).await["startsOver"], true);
        assert!(before.is_signed_in().await);
        done(phone.post(ACCOUNT, Value::Null).await).await;

        assert!(phone.is_signed_in().await);
        assert!(!before.is_signed_in().await);
        let old = home.stranger().sign_in("riley", PASSWORD).await;
        assert!(!old.status().is_success());
        let theirs = "SELECT string_agg(subject, ',') FROM linked_accounts
            JOIN users u ON u.id = user_id WHERE username = 'riley'";
        assert_eq!(home.database.text(theirs).await, account);
    }
    assert_eq!(home.come(&home.stranger(), "riley-1").await, UNKNOWN);
    let events = audit(&home.alex).await;
    let ended = events.iter().find(|event| event[3].contains("earlier"));
    let detail = &ended.expect("nothing about what ended")[3];
    assert!(detail.starts_with("At Authentik. Ended their earlier: "));
    assert!(detail.contains("password") && detail.contains("linked account"));
}

#[tokio::test]
async fn a_sign_in_link_stays_until_it_worked() {
    let home = home().await;
    let Home {
        provider,
        alex,
        riley,
        riley_path,
        ..
    } = &home;
    let phone = home.stranger();
    let wrong = phone.post("/setup/wrong/provider/start", Value::Null).await;
    refused(wrong, StatusCode::NOT_FOUND).await;

    let link = create_link(alex, riley_path).await;
    let start = format!("{link}/provider/start");
    let back = provider.sign_in(&leave(&phone, &start).await, "riley-1");
    let state = back.split_once("&state=").unwrap().1;
    let canceled = format!("/sign-in/provider?error=access_denied&state={state}");
    assert_eq!(phone.open(&canceled).await, "/setup?problem=canceled");
    provider.signs(Signs::WithTheSecret);
    let forged = home.use_link(&phone, &link, "riley-1").await;
    assert_eq!(forged, "/setup?problem=wrong");
    provider.signs(Signs::Well);
    // An account of someone else here.
    assert_eq!(home.use_link(&phone, &link, "alex-1").await, FOUND);
    let taken = phone.post(ACCOUNT, Value::Null).await;
    let reason = refused(taken, StatusCode::CONFLICT).await;
    assert!(reason.contains("Someone else here"), "{reason}");
    // Nothing ended by that.
    assert!(riley.is_signed_in().await);
    done(home.stranger().sign_in("riley", PASSWORD).await).await;
    assert_eq!(home.come(&home.stranger(), "riley-1").await, "/");

    // A new link ends the one before, also for someone who is already back.
    assert_eq!(home.use_link(&phone, &link, "riley-2").await, FOUND);
    let new = create_link(alex, riley_path).await;
    refused(phone.get(ACCOUNT).await, StatusCode::NOT_FOUND).await;
    let old = phone.post(ACCOUNT, Value::Null).await;
    refused(old, StatusCode::NOT_FOUND).await;
    // The same if someone used it for something else meanwhile.
    assert_eq!(home.use_link(&phone, &new, "riley-2").await, FOUND);
    done(riley.post(&new, choice("", PASSWORD)).await).await;
    let used = phone.post(ACCOUNT, Value::Null).await;
    refused(used, StatusCode::NOT_FOUND).await;
    assert!(!phone.is_signed_in().await);
}

#[tokio::test]
async fn the_last_password_of_an_administrator_stays() {
    let home = home().await;
    let me = person(&home.alex, "alex").await;
    let link = create_link(&home.alex, &me).await;
    let phone = home.stranger();
    assert_eq!(home.use_link(&phone, &link, "alex-1").await, FOUND);
    let only = phone.post(ACCOUNT, Value::Null).await;
    let reason = refused(only, StatusCode::CONFLICT).await;
    assert!(reason.contains("password or passkey"), "{reason}");
    assert!(home.alex.is_signed_in().await);
    done(home.stranger().sign_in("alex", PASSWORD).await).await;

    // It works as soon as Riley can step in, without going to the provider again.
    let role = json!({ "administrator": true });
    done(home.alex.patch(&home.riley_path, role).await).await;
    done(phone.post(ACCOUNT, Value::Null).await).await;
    assert!(phone.is_signed_in().await && !home.alex.is_signed_in().await);
}

/// Browsers that were on their way when something ended that.
struct OnTheWay {
    /// Each with the address that the provider sends it back to.
    away: Vec<(Browser, String)>,
    /// Came back with a sign-in link, and didn't agree yet.
    back: Browser,
    link: String,
}

impl Home {
    /// Someone signs in, Alex confirms, Riley links an account, and two others have Riley's link.
    async fn on_the_way(&self) -> OnTheWay {
        done(self.riley.delete("/linked-account").await).await;
        let link = create_link(&self.alex, &self.riley_path).await;
        let back = self.stranger();
        assert_eq!(self.use_link(&back, &link, "riley-1").await, FOUND);
        let with_link = format!("{link}/provider/start");
        let mut away = Vec::new();
        for (by, to, account) in [
            (self.stranger(), START, "alex-1"),
            (self.alex.clone(), CONFIRM, "alex-1"),
            (self.riley.clone(), "/linked-account/start", "riley-1"),
            (self.stranger(), &with_link, "riley-1"),
        ] {
            let address = self.provider.sign_in(&leave(&by, to).await, account);
            away.push((by, address));
        }
        assert_eq!(self.database.count("provider_questions").await, "4");
        assert_eq!(self.database.count("found_accounts").await, "1");
        self.provider.asked();
        OnTheWay { away, back, link }
    }

    /// Nobody goes on, and the provider doesn't even hear of them.
    async fn all_start_again(&self, on_the_way: &OnTheWay) {
        for table in ["provider_questions", "found_accounts"] {
            assert_eq!(self.database.count(table).await, "0", "{table}");
        }
        for (by, address) in &on_the_way.away {
            let ended = by.open(address).await;
            assert!(ended.ends_with("?problem=expired"), "{ended}");
        }
        let back = &on_the_way.back;
        refused(back.get(ACCOUNT).await, StatusCode::CONFLICT).await;
        let agreed = back.post(ACCOUNT, Value::Null).await;
        refused(agreed, StatusCode::CONFLICT).await;
        assert!(!back.is_signed_in().await);
        assert_eq!(self.provider.asked(), [""; 0]);
    }
}

#[tokio::test]
async fn nobody_goes_on_after_a_restore() {
    let mut home = home().await;
    let on_the_way = home.on_the_way().await;
    home.server.process.kill().await.unwrap();
    let backup = home.database.back_up().await;
    home.database.restore(backup).await;
    home.server.start_again(&home.database, &[]).await;

    home.all_start_again(&on_the_way).await;
    for (by, address) in &on_the_way.away {
        // They aren't signed in any more either.
        assert_eq!(by.open(address).await, EXPIRED);
        assert!(!by.is_signed_in().await);
    }
    // The old link does nothing, whatever someone chooses.
    let link = &on_the_way.link;
    let stranger = home.stranger();
    refused(stranger.get(link).await, StatusCode::NOT_FOUND).await;
    let password = stranger.post(link, choice("", PASSWORD)).await;
    refused(password, StatusCode::NOT_FOUND).await;
    let start = format!("{link}/provider/start");
    let account = stranger.post(&start, Value::Null).await;
    refused(account, StatusCode::NOT_FOUND).await;
    assert_eq!(home.provider.asked(), [""; 0]);
}

#[tokio::test]
async fn what_was_unlinked_since_the_backup_can_end_before_the_server_opens() {
    let mut home = home().await;
    home.server.process.kill().await.unwrap();
    let backup = home.database.back_up().await;
    home.server.start_again(&home.database, &[]).await;
    done(home.alex.delete("/linked-account").await).await;
    assert_eq!(home.come(&home.stranger(), "alex-1").await, UNKNOWN);
    home.server.process.kill().await.unwrap();
    home.database.restore(backup).await;
    home.server.start_again(&home.database, &[]).await;

    // It's back, as the backup has it.
    let phone = home.stranger();
    assert_eq!(home.come(&phone, "alex-1").await, "/");
    let more = phone.post("/linked-account/start", Value::Null).await;
    let reason = refused(more, StatusCode::CONFLICT).await;
    assert!(reason.contains("closed"), "{reason}");
    done(phone.delete("/linked-account").await).await;
    assert_eq!(home.come(&home.stranger(), "alex-1").await, UNKNOWN);
    assert_eq!(phone.json("/status").await["closed"], true);
}

#[tokio::test]
async fn a_lost_key_ends_the_way_through_the_provider_until_its_secret_is_back() {
    let mut home = home().await;
    let on_the_way = home.on_the_way().await;
    home.server.process.kill().await.unwrap();
    let key = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(key.path(), "cd".repeat(32)).unwrap();
    let key = key.path().to_str().unwrap().to_owned();
    let new_key = [("SWARM_ENCRYPTION_KEY_FILE".to_owned(), key)];
    let mut replace = command(&home.database.url());
    replace
        .envs(new_key.clone())
        .arg("--replace-encryption-key");
    let replaced = replace.output().await.unwrap();
    assert!(replaced.status.success(), "{replaced:?}");
    home.server.start_again(&home.database, &new_key).await;

    home.all_start_again(&on_the_way).await;
    let phone = home.stranger();
    assert!(phone.json("/status").await["signInProvider"].is_null());
    let start = format!("{}/provider/start", on_the_way.link);
    for start in [START, &start] {
        let sent = phone.post(start, Value::Null).await;
        refused(sent, StatusCode::NOT_FOUND).await;
    }
    // Everyone goes on with what they have here, and the links stay.
    done(phone.sign_in("alex", PASSWORD).await).await;
    assert_eq!(home.database.count("linked_accounts").await, "1");
    let settings = home.provider.settings();
    done(phone.patch("/sign-in-provider", settings).await).await;
    assert_eq!(home.come(&home.stranger(), "alex-1").await, "/");
}
