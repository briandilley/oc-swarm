//! Accounts at the sign-in provider. Which one someone came back with goes by a cookie that only
//! their own browser has. Here Riley has a copy of Alex's.

use super::*;
use crate::support::{
    browser::{cookie, create_link},
    provider::Provider,
};

const START: &str = "/linked-account/start";
const FOUND: &str = "/ways-to-sign-in?account=found";

/// The name and the value of the cookie that came with an answer.
fn sent_cookie(answer: &Response) -> String {
    let cookie = cookie(answer);
    cookie.split(';').next().unwrap().to_owned()
}

/// Leaves for the provider. Returns the cookie for that, and where they come back to.
async fn leave(by: &Browser, provider: &Provider, account: &str) -> (String, String) {
    let answer = by.post(START, Value::Null).await;
    let cookie = sent_cookie(&answer);
    let address = done(answer).await["address"].as_str().unwrap().to_owned();
    (cookie, provider.sign_in(&address, account))
}

#[tokio::test]
async fn nobody_links_or_sees_the_account_that_someone_else_came_back_with() {
    let (_database, server, alex) = set_up_with(&[]).await;
    let (path, riley) = invite(&server, &alex, "riley").await;
    let provider = Provider::start().await;
    done(alex.post("/sign-in-provider", provider.settings()).await).await;
    let rileys = Browser::new(&server, "Riley's phone");
    let rileys = sent_cookie(&rileys.sign_in("riley", PASSWORD).await);
    // Redirects are answers too.
    let client = Client::builder().redirect(Policy::none()).build().unwrap();
    let ask = async |method: &str, path: &str, sent: &str| {
        let request = client.request(method.parse().unwrap(), format!("{}{path}", server.url));
        let request = request.header("sec-fetch-site", "same-origin");
        let request = request.header("cookie", format!("{rileys}; {sent}"));
        told(request.send().await.unwrap()).await
    };

    provider.claims(json!({ "preferred_username": ALEX }));
    let (alexs, back) = leave(&alex, &provider, "alex-1").await;
    let (name, _) = alexs.split_once('=').unwrap();
    let nobodys = format!("{name}=made-up");
    let same = async |method: &str, path: &str| {
        let answer = ask(method, path, &alexs).await;
        assert_eq!(answer, ask(method, path, &nobodys).await, "{method} {path}");
        assert!(!format!("{answer:?}").contains(ALEX), "{answer:?}");
        answer
    };
    // Coming back in the place of Alex, which doesn't use up the answer either.
    let (status, headers, _) = same("GET", &back).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(headers["location"], "/ways-to-sign-in?problem=expired");
    assert_eq!(alex.open(&back).await, FOUND);
    // And then agreeing in the place of Alex.
    // Or as if Alex had come with a sign-in link.
    for path in ["/api/linked-account", "/api/setup-account"] {
        for method in ["GET", "POST"] {
            let (status, ..) = same(method, path).await;
            assert_eq!(status, StatusCode::CONFLICT);
        }
    }
    let found = alex.json("/linked-account").await;
    assert_eq!(found["name"], ALEX);
    done(alex.post("/linked-account", Value::Null).await).await;

    // The same cookies do work for Riley's own.
    provider.claims(json!({ "preferred_username": RILEY }));
    let answer = ask("POST", &format!("/api{START}"), &nobodys).await;
    assert_eq!(answer.0, StatusCode::OK);
    let (own, own_back) = {
        let cookie = answer.1["set-cookie"].to_str().unwrap();
        let address: Value = serde_json::from_str(&answer.2).unwrap();
        let address = address["address"].as_str().unwrap();
        (
            cookie.split(';').next().unwrap().to_owned(),
            provider.sign_in(address, "riley-1"),
        )
    };
    let (_, headers, _) = ask("GET", &own_back, &own).await;
    assert_eq!(headers["location"], FOUND);
    let (_, _, text) = ask("GET", "/api/linked-account", &own).await;
    assert!(text.contains(RILEY), "{text}");
    let (status, ..) = ask("POST", "/api/linked-account", &own).await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    // Everyone sees their own, and takes away nothing else.
    let ways = async |by: &Browser| by.json("/ways-to-sign-in").await["account"].clone();
    assert_eq!(ways(&alex).await["name"], ALEX);
    assert_eq!(ways(&riley).await["name"], RILEY);
    done(
        riley
            .post("/confirm", json!({ "password": PASSWORD }))
            .await,
    )
    .await;
    done(riley.delete("/linked-account").await).await;
    assert_eq!(ways(&riley).await["linked"], false);
    let still = ways(&alex).await;
    assert!(still["linked"] == true && still["name"] == ALEX, "{still}");

    // A sign-in link is for one person, and nobody can take an account along that is another's.
    for (account, status) in [
        ("alex-1", StatusCode::CONFLICT),
        ("riley-1", StatusCode::NO_CONTENT),
    ] {
        let link = create_link(&alex, &path).await;
        let phone = Browser::new(&server, "a phone");
        let sent = done(
            phone
                .post(&format!("{link}/provider/start"), Value::Null)
                .await,
        )
        .await;
        let back = provider.sign_in(sent["address"].as_str().unwrap(), account);
        assert_eq!(phone.open(&back).await, "/setup?account=found");
        assert_eq!(phone.json("/setup-account").await["username"], "riley");
        // Whoever only has the cookie of an account that Alex wanted to link finds nothing there.
        same("GET", "/api/setup-account").await;
        let answer = phone.post("/setup-account", Value::Null).await;
        assert_eq!(answer.status(), status, "{account}");
        assert_eq!(phone.is_signed_in().await, status.is_success());
    }
    let user = &alex.json("/status").await["user"];
    assert_eq!(user["username"], "alex");
    assert_eq!(ways(&alex).await["linked"], true);
}
