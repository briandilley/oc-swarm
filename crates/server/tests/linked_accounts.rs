//! Linking one's own account at a sign-in provider, and answers that must not count.

mod support;

use reqwest::StatusCode;
use serde_json::{Value, json};
use support::{
    Server, TestDatabase,
    browser::{Browser, PASSWORD, audit, cookie, done, invite, refused, set_up},
    provider::{CLIENT_ID, CLIENT_SECRET, ITS_WORDS, Provider, Signs},
};
use time::OffsetDateTime;

const START: &str = "/linked-account/start";
const ACCOUNT: &str = "/linked-account";
const FOUND: &str = "/ways-to-sign-in?account=found";
const EXPIRED: &str = "/ways-to-sign-in?problem=expired";
const WRONG: &str = "/ways-to-sign-in?problem=wrong";
const SILENT: &str = "/ways-to-sign-in?problem=silent";

struct Home {
    database: TestDatabase,
    server: Server,
    provider: Provider,
    alex: Browser,
    riley: Browser,
}

async fn home() -> Home {
    let (database, server, alex) = set_up().await;
    let (_, riley) = invite(&server, &alex, "riley").await;
    let provider = Provider::start().await;
    done(alex.post("/sign-in-provider", provider.settings()).await).await;
    provider.asked();
    Home {
        database,
        server,
        provider,
        alex,
        riley,
    }
}

/// Where the server sends someone.
async fn start(by: &Browser) -> String {
    let sent = done(by.post(START, Value::Null).await).await;
    let address = sent["address"].as_str().unwrap();
    assert!(Provider::asks_again(address));
    address.to_owned()
}

async fn agree(by: &Browser) -> reqwest::Response {
    by.post(ACCOUNT, Value::Null).await
}

impl Home {
    /// Riley signs in at the provider. Returns where they end up here.
    async fn returns(&self) -> String {
        let back = self.provider.sign_in(&start(&self.riley).await, "riley-1");
        self.riley.open(&back).await
    }

    /// Why someone couldn't come through it last, for Alex.
    async fn last_problem(&self) -> String {
        let shown = self.alex.json("/sign-in-provider").await;
        let problem = shown["provider"]["lastProblem"].as_str();
        problem.unwrap_or_default().to_owned()
    }

    async fn nothing_came_of_it(&self) {
        let usable = "found_accounts WHERE expires_at > now()";
        assert_eq!(self.database.count(usable).await, "0");
        assert_eq!(self.database.count("linked_accounts").await, "0");
        refused(agree(&self.riley).await, StatusCode::CONFLICT).await;
    }
}

#[tokio::test]
async fn riley_links_an_account_and_unlinks_it() {
    let home = home().await;
    let Home {
        database,
        provider,
        riley,
        ..
    } = &home;
    let account = async || riley.json("/ways-to-sign-in").await["account"].clone();
    let own = |linked: bool, name: Value| json!({ "provider": "Authentik", "works": true, "linked": linked, "name": name });
    assert_eq!(account().await, own(false, Value::Null));

    // Only shortly after they proved who they are.
    let recent = "UPDATE sign_ins SET confirmed_at = now() - interval";
    database.run(&format!("{recent} '11 minutes'")).await;
    refused(riley.post(START, Value::Null).await, StatusCode::FORBIDDEN).await;
    done(
        riley
            .post("/confirm", json!({ "password": PASSWORD }))
            .await,
    )
    .await;

    let sent = riley.post(START, Value::Null).await;
    let kept = cookie(&sent);
    assert!(kept.contains("HttpOnly") && kept.contains("SameSite=Lax"));
    let sent = done(sent).await;
    assert!(!sent.to_string().contains(CLIENT_SECRET));
    // A name that would change the page, and what gives no rights here.
    provider.claims(json!({
        "preferred_username": "ri\u{202e}ley\u{200b}\n", "email": "alex@home.example",
        "groups": ["administrators"], "admin": true,
    }));
    let back = provider.sign_in(sent["address"].as_str().unwrap(), "riley-1");
    assert_eq!(riley.open(&back).await, FOUND);
    // Not before they agree.
    assert_eq!(account().await, own(false, Value::Null));
    let found = json!({ "provider": "Authentik", "name": "riley" });
    assert_eq!(riley.json(ACCOUNT).await, found);
    done(agree(riley).await).await;
    refused(agree(riley).await, StatusCode::CONFLICT).await;
    assert_eq!(account().await, own(true, json!("riley")));
    let subject = "SELECT subject FROM linked_accounts";
    assert_eq!(database.text(subject).await, "riley-1");
    assert_eq!(riley.json("/status").await["user"]["administrator"], false);

    // It's a way in like the others.
    done(riley.delete("/password").await).await;
    let reason = refused(riley.delete(ACCOUNT).await, StatusCode::CONFLICT).await;
    assert!(reason.contains("couldn't sign in here"), "{reason}");
    done(riley.choose_password(PASSWORD).await).await;

    // Ends what came through it, but not where they do this.
    let phone = Browser::new(&home.server, "Riley's phone");
    let tablet = Browser::new(&home.server, "Riley's tablet");
    for browser in [&phone, &tablet] {
        done(browser.sign_in("riley", PASSWORD).await).await;
    }
    let came = "UPDATE sign_ins SET provider_id = p.id FROM sign_in_provider p
        WHERE user_agent IN ('riley', 'Riley''s phone')";
    database.run(came).await;
    done(riley.delete(ACCOUNT).await).await;
    assert_eq!(account().await, own(false, Value::Null));
    assert!(!phone.is_signed_in().await);
    assert!(tablet.is_signed_in().await && riley.is_signed_in().await);
    refused(riley.delete(ACCOUNT).await, StatusCode::NOT_FOUND).await;

    let events = audit(&home.alex).await;
    for (label, detail) in [
        (
            "Linked their account at the sign-in provider",
            "At Authentik",
        ),
        ("Unlinked their account at the sign-in provider", ""),
    ] {
        let expected = ["riley", label, "", detail];
        assert!(events.iter().any(|event| event == &expected), "{events:?}");
    }
}

#[tokio::test]
async fn an_account_belongs_to_one_person() {
    let home = home().await;
    let (_, sam) = invite(&home.server, &home.alex, "sam").await;
    assert_eq!(home.returns().await, FOUND);
    done(agree(&home.riley).await).await;

    let link = async |subject: &str| {
        let back = home.provider.sign_in(&start(&sam).await, subject);
        assert_eq!(sam.open(&back).await, FOUND);
        agree(&sam).await
    };
    let reason = refused(link("riley-1").await, StatusCode::CONFLICT).await;
    assert!(reason.contains("Someone else here"), "{reason}");
    // The same letters in another size are another account.
    done(link("Riley-1").await).await;
    let reason = refused(link("sam-1").await, StatusCode::CONFLICT).await;
    assert!(reason.contains("already linked"), "{reason}");
    assert_eq!(home.database.count("linked_accounts").await, "2");
}

#[tokio::test]
async fn a_forged_answer_does_not_count() {
    let home = home().await;
    for (how, reason) in [
        (Signs::WithAnotherKey, "key that it doesn't list"),
        (Signs::WithTheSecret, "signing key"),
        (Signs::WithThePublicKey, "signing key"),
        (Signs::Not, "OpenID Connect"),
    ] {
        home.provider.signs(how);
        assert_eq!(home.returns().await, WRONG, "{how:?}");
        let problem = home.last_problem().await;
        assert!(problem.contains(reason), "{how:?}: {problem}");
    }
    home.provider.signs(Signs::Well);

    let now = OffsetDateTime::now_utc().unix_timestamp();
    let another = "https://auth.example/";
    for (claims, reason) in [
        (json!({ "iss": another }), "another one"),
        (json!({ "iss": [home.provider.address, another] }), ""),
        (json!({ "aud": "wiki" }), "another application"),
        (json!({ "aud": ["wiki", CLIENT_ID] }), "another application"),
        (
            json!({ "aud": ["wiki", CLIENT_ID], "azp": "wiki" }),
            "another application",
        ),
        (json!({ "azp": "wiki" }), "another application"),
        (json!({ "nonce": "another" }), "another question"),
        (json!({ "exp": now - 180 }), "already ended"),
        (json!({ "iat": now + 180 }), "from the future"),
        (json!({ "nbf": now + 180 }), "from the future"),
        (json!({ "sub": "" }), "which account"),
        (json!({ "sub": "a".repeat(256) }), "which account"),
        (json!({ "sub": 1 }), ""),
        (json!({ "exp": "soon" }), ""),
        (json!({ "iss": null }), ""),
        (json!({ "aud": null }), ""),
        (json!({ "sub": null }), ""),
        (json!({ "exp": null }), ""),
        (json!({ "iat": null }), ""),
        (json!({ "nonce": null }), ""),
    ] {
        home.provider.claims(claims.clone());
        assert_eq!(home.returns().await, WRONG, "{claims}");
        let problem = home.last_problem().await;
        assert!(
            !problem.is_empty() && problem.contains(reason),
            "{claims}: {problem}"
        );
        assert!(!problem.contains("wiki") && !problem.contains("auth.example"));
    }
    home.nothing_came_of_it().await;

    // Clocks differ a little, and some providers sign for several applications.
    for claims in [
        json!({ "iat": now + 60, "nbf": now + 60, "exp": now - 60 }),
        json!({ "aud": ["wiki", CLIENT_ID], "azp": CLIENT_ID }),
        json!({ "aud": [CLIENT_ID] }),
        json!({ "sub": "a".repeat(255), "preferred_username": ["riley"] }),
    ] {
        home.provider.claims(claims.clone());
        assert_eq!(home.returns().await, FOUND, "{claims}");
    }
}

#[tokio::test]
async fn an_answer_counts_once_and_only_where_someone_asked() {
    let home = home().await;
    let Home {
        database,
        provider,
        riley,
        ..
    } = &home;
    let (_, sam) = invite(&home.server, &home.alex, "sam").await;
    let back = provider.sign_in(&start(riley).await, "riley-1");
    let state = back.split_once("&state=").unwrap().1;

    // Another person, another browser of the same one, and a page that makes up an answer.
    let phone = Browser::new(&home.server, "Riley's phone");
    assert_eq!(phone.open(&back).await, "/sign-in?problem=expired");
    done(phone.sign_in("riley", PASSWORD).await).await;
    start(&sam).await;
    provider.asked();
    for browser in [&phone, &sam] {
        assert_eq!(browser.open(&back).await, EXPIRED);
    }
    for made_up in [
        "",
        "?code=code-0",
        "?code=code-0&state=made-up",
        "?state=a&state=b",
    ] {
        let made_up = format!("/sign-in/provider{made_up}");
        assert_eq!(riley.open(&made_up).await, EXPIRED);
    }
    assert!(provider.asked().is_empty(), "it was asked anyway");
    // None of that took Riley's away, and two at once use it only once.
    let both = tokio::join!(riley.open(&back), riley.open(&back));
    let mut both = [both.0, both.1];
    both.sort();
    assert_eq!(both, [FOUND, EXPIRED]);
    assert_eq!(riley.open(&back).await, EXPIRED);
    refused(sam.get(ACCOUNT).await, StatusCode::CONFLICT).await;
    refused(agree(&sam).await, StatusCode::CONFLICT).await;
    // Too late to agree.
    let late = "UPDATE found_accounts SET expires_at = now()";
    database.run(late).await;
    refused(agree(riley).await, StatusCode::CONFLICT).await;

    // Too late to come back.
    let back = provider.sign_in(&start(riley).await, "riley-1");
    let late = "UPDATE provider_questions SET expires_at = now()";
    database.run(late).await;
    assert_eq!(riley.open(&back).await, EXPIRED);
    // An old code with a new question. The provider notices that itself.
    let address = start(riley).await;
    let new = provider.sign_in(&address, "riley-1");
    let (_, new_state) = new.split_once("&state=").unwrap();
    assert_ne!(new_state, state);
    let mixed = back.replace(back.split_once("&state=").unwrap().1, new_state);
    assert_eq!(riley.open(&mixed).await, SILENT);
    assert!(home.last_problem().await.contains("own code"));
    assert_eq!(riley.open(&new).await, EXPIRED);
    home.nothing_came_of_it().await;

    // Whoever leaves at the provider for longer than a sign-in lasts here has to begin again.
    let back = provider.sign_in(&start(riley).await, "riley-1");
    done(riley.sign_in("riley", PASSWORD).await).await;
    assert_eq!(riley.open(&back).await, EXPIRED);
}

#[tokio::test]
async fn the_providers_own_words_are_never_shown() {
    let home = home().await;
    let Home {
        provider, riley, ..
    } = &home;
    let refuses = async |answer: &str| {
        let back = provider.sign_in(&start(riley).await, "riley-1");
        let state = back.split_once("&state=").unwrap().1;
        let words = ITS_WORDS.replace(' ', "+");
        let answer = format!("?{answer}&error_description={words}&state={state}");
        riley.open(&format!("/sign-in/provider{answer}")).await
    };
    let canceled = refuses("error=access_denied").await;
    assert_eq!(canceled, "/ways-to-sign-in?problem=canceled");
    assert_eq!(home.last_problem().await, "");
    assert_eq!(refuses("error=server_error").await, SILENT);
    assert!(home.last_problem().await.contains("\"server_error\""));
    assert_eq!(refuses("error=Call-555-0100").await, SILENT);
    let problem = home.last_problem().await;
    assert!(problem.contains("no reason") && !problem.contains("555"));
    assert_eq!(refuses("nothing=1").await, WRONG);
    assert!(home.last_problem().await.contains("without a code"));

    // Another provider's answer, for one that says who it is.
    assert_eq!(
        refuses("code=code-0&iss=https://auth.example/").await,
        WRONG
    );
    let field = "authorization_response_iss_parameter_supported";
    provider.says(field, json!(true));
    assert_eq!(home.returns().await, WRONG);
    assert!(
        home.last_problem()
            .await
            .contains("wasn't from the provider")
    );
    let back = provider.sign_in(&start(riley).await, "riley-1");
    let back = format!("{back}&iss={}", provider.address);
    assert_eq!(riley.open(&back).await, FOUND);
    provider.says_the_usual();

    // The client secret goes into the form for those who want that.
    let ways = "token_endpoint_auth_methods_supported";
    provider.says(ways, json!(["client_secret_post"]));
    assert_eq!(home.returns().await, FOUND);
    let mut wrong = provider.settings();
    wrong["clientSecret"] = "provider-OTHER-0123456789".into();
    done(home.alex.patch("/sign-in-provider", wrong).await).await;
    assert_eq!(home.last_problem().await, "");
    assert_eq!(home.returns().await, SILENT);
    assert!(home.last_problem().await.contains("client ID and secret"));

    // Now it is another one, at the same address.
    provider.says("issuer", json!("https://auth.example/"));
    let answer = riley.post(START, Value::Null).await;
    let reason = refused(answer, StatusCode::BAD_GATEWAY).await;
    assert!(reason.contains("doesn't answer as it should"), "{reason}");

    let log = home.server.log();
    let saved = home
        .database
        .text("SELECT row_to_json(p)::text FROM sign_in_provider p")
        .await;
    for text in [log, saved, format!("{:?}", audit(&home.alex).await)] {
        for never in ["555-0100", "auth.example", CLIENT_SECRET, "provider-OTHER"] {
            assert!(!text.contains(never), "{never}: {text}");
        }
    }
}
