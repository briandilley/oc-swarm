mod support;

use reqwest::{Client, StatusCode, header};
use serde_json::{Value, json};
use support::{
    Server, TestDatabase,
    browser::{
        Browser, PASSWORD, WRONG, audit, choice, cookie, done, invite, refused, set_up, setup_path,
    },
    command,
};

#[tokio::test]
async fn setup_link_works_once_and_only_on_a_new_server() {
    let database = TestDatabase::new().await;
    let server = Server::start(&database.url()).await;
    server.wait_for_ready(200).await;
    let path = setup_path(&server).await;
    let browser = Browser::new(&server, "");
    assert_eq!(
        browser.json("/status").await,
        json!({
            "setUp": false, "fingerprint": null, "passkeysAt": "http://localhost:8080",
            "signInProvider": null, "closed": false, "backupMadeAt": null, "user": null
        })
    );
    assert_eq!(browser.json(&path).await["username"], Value::Null);

    // Mistakes don't use up the link.
    let long_name = "a".repeat(33);
    for (username, password) in [
        ("", PASSWORD),
        ("alex smith", PASSWORD),
        ("1alex", PASSWORD),
        (long_name.as_str(), PASSWORD),
        ("alex", "too short"),
    ] {
        let response = browser.post(&path, choice(username, password)).await;
        refused(response, StatusCode::UNPROCESSABLE_ENTITY).await;
    }
    let guess = browser.post("/setup/guess", choice("alex", PASSWORD)).await;
    refused(guess, StatusCode::NOT_FOUND).await;

    // Of several people racing for the link, one wins.
    let other = Browser::new(&server, "");
    let (one, two) = tokio::join!(
        browser.post(&path, choice("alex", PASSWORD)),
        other.post(&path, choice("alex", PASSWORD))
    );
    let mut statuses = [one.status().as_u16(), two.status().as_u16()];
    statuses.sort();
    assert_eq!(statuses, [204, 404]);
    refused(browser.get(&path).await, StatusCode::NOT_FOUND).await;
    assert_eq!(browser.json("/status").await["setUp"], true);
    server.stop().await;

    let server = Server::start(&database.url()).await;
    server.wait_for_ready(200).await;
    assert!(!server.output().contains("/setup/"));
}

#[tokio::test]
async fn setup_link_expires_and_a_restart_replaces_it() {
    let database = TestDatabase::new().await;
    let server = Server::start(&database.url()).await;
    server.wait_for_ready(200).await;
    let expired = setup_path(&server).await;
    database
        .run("UPDATE setup_links SET expires_at = expires_at - interval '1 hour'")
        .await;
    let browser = Browser::new(&server, "");
    refused(browser.get(&expired).await, StatusCode::NOT_FOUND).await;
    let response = browser.post(&expired, choice("alex", PASSWORD)).await;
    refused(response, StatusCode::NOT_FOUND).await;
    server.stop().await;

    let server = Server::start(&database.url()).await;
    server.wait_for_ready(200).await;
    let replaced = setup_path(&server).await;
    server.stop().await;

    let server = Server::start(&database.url()).await;
    server.wait_for_ready(200).await;
    let browser = Browser::new(&server, "");
    let response = browser.post(&replaced, choice("alex", PASSWORD)).await;
    refused(response, StatusCode::NOT_FOUND).await;
    let current = setup_path(&server).await;
    done(browser.post(&current, choice("alex", PASSWORD)).await).await;
}

#[tokio::test]
async fn ended_sign_ins_stop_working_at_once() {
    let (_database, server, laptop) = set_up().await;
    let phone = Browser::new(&server, "Alex's phone");
    done(phone.sign_in(" ALEX ", PASSWORD).await).await;

    let sign_ins = laptop.json("/sign-ins").await;
    let find = |agent: &str| {
        let mut all = sign_ins.as_array().unwrap().iter();
        all.find(|one| one["userAgent"] == agent).unwrap().clone()
    };
    assert_eq!(find("Alex's laptop")["current"], true);
    assert_eq!(find("Alex's phone")["current"], false);
    let phone_path = format!("/sign-ins/{}", find("Alex's phone")["id"].as_str().unwrap());

    // Another person can't end it, even knowing its address.
    let (_, riley) = invite(&server, &laptop, "riley").await;
    done(riley.delete(&phone_path).await).await;
    assert!(phone.is_signed_in().await);

    done(laptop.delete(&phone_path).await).await;
    assert!(!phone.is_signed_in().await);
    assert!(laptop.is_signed_in().await);

    // Signing out ends the sign-in itself, not just the browser's copy.
    let signed_in = phone.sign_in("alex", PASSWORD).await;
    let cookie = cookie(&signed_in);
    let cookie = cookie.split(';').next().unwrap();
    let copy = Client::new();
    let url = format!("{}/api/sign-ins", server.url);
    let request = || copy.get(&url).header(header::COOKIE, cookie).send();
    assert_eq!(request().await.unwrap().status(), StatusCode::OK);
    done(phone.post("/sign-out", Value::Null).await).await;
    assert!(!phone.is_signed_in().await);
    assert_eq!(request().await.unwrap().status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn unused_and_old_sign_ins_expire() {
    let (database, _server, browser) = set_up().await;
    database
        .run("UPDATE sign_ins SET last_used_at = now() - interval '8 days'")
        .await;
    assert!(!browser.is_signed_in().await);

    browser.sign_in("alex", PASSWORD).await;
    database
        .run("UPDATE sign_ins SET created_at = now() - interval '31 days'")
        .await;
    assert!(!browser.is_signed_in().await);
}

#[tokio::test]
async fn wrong_passwords_reveal_nothing_and_are_slowed() {
    let (database, server, _) = set_up().await;
    let browser = Browser::new(&server, "");
    for attempt in 1..=6 {
        let mut answers = Vec::new();
        for username in ["alex", "nobody"] {
            let response = browser.sign_in(username, WRONG).await;
            answers.push((response.status(), response.text().await.unwrap()));
        }
        assert_eq!(answers[0], answers[1], "attempt {attempt}");
        let expected = if attempt <= 5 {
            StatusCode::UNAUTHORIZED
        } else {
            StatusCode::TOO_MANY_REQUESTS
        };
        assert_eq!(answers[0].0, expected, "attempt {attempt}");
    }
    // Even the right password has to wait.
    let early = browser.sign_in("alex", PASSWORD).await;
    assert_eq!(early.status(), StatusCode::TOO_MANY_REQUESTS);

    let wait_over = "UPDATE sign_in_attempts SET retry_at = now()";
    let wait = "SELECT extract(epoch FROM retry_at - last_at)::int::text
                FROM sign_in_attempts WHERE username = 'alex'";
    for seconds in ["16", "32", "60", "60"] {
        database.run(wait_over).await;
        browser.sign_in("alex", WRONG).await;
        assert_eq!(database.text(wait).await, seconds);
    }
    database.run(wait_over).await;
    done(browser.sign_in("alex", PASSWORD).await).await;

    // Signing in clears the count.
    let next = browser.sign_in("alex", WRONG).await;
    assert_eq!(next.status(), StatusCode::UNAUTHORIZED);
    done(browser.sign_in("alex", PASSWORD).await).await;
}

#[tokio::test]
async fn simultaneous_guesses_are_slowed_too() {
    let (_database, server, _) = set_up().await;
    let mut guesses = tokio::task::JoinSet::new();
    for _ in 0..20 {
        let browser = Browser::new(&server, "");
        guesses.spawn(async move { browser.sign_in("alex", WRONG).await.status() });
    }
    let answers = guesses.join_all().await;
    let checked = answers
        .iter()
        .filter(|status| **status == StatusCode::UNAUTHORIZED);
    assert_eq!(checked.count(), 5);
}

#[tokio::test]
async fn audit_log_is_complete_and_private() {
    let (database, server, alex) = set_up().await;
    let phone = Browser::new(&server, "Alex's phone");
    phone.sign_in("alex", WRONG).await;
    phone.sign_in("my-secret-typed-here", WRONG).await;
    phone.sign_in("not@valid", WRONG).await;
    database
        .run("UPDATE sign_in_attempts SET retry_at = now() + interval '1 minute'")
        .await;
    phone.sign_in("alex", WRONG).await;
    database.run("DELETE FROM sign_in_attempts").await;
    phone.sign_in("alex", PASSWORD).await;
    let sign_ins = alex.json("/sign-ins").await;
    let mut others = sign_ins.as_array().unwrap().iter();
    let other = others.find(|one| one["current"] == false).unwrap();
    alex.delete(&format!("/sign-ins/{}", other["id"].as_str().unwrap()))
        .await;
    alex.post("/sign-out", Value::Null).await;
    alex.sign_in("alex", PASSWORD).await;

    let expected = [
        ["alex", "Set up the server", "", ""],
        ["alex", "Signed in", "", ""],
        ["", "Failed to sign in", "alex", ""],
        // Both unknown names, recorded once.
        ["", "Failed to sign in", "", "Unknown username"],
        ["", "Failed to sign in", "alex", "Too many attempts"],
        ["alex", "Signed in", "", ""],
        ["alex", "Signed out another browser", "", ""],
        ["alex", "Signed out", "", ""],
        ["alex", "Signed in", "", ""],
    ];
    assert_eq!(audit(&alex).await, expected);

    let stranger = Browser::new(&server, "");
    refused(stranger.get("/audit").await, StatusCode::UNAUTHORIZED).await;
    database.run("UPDATE users SET administrator = false").await;
    refused(alex.get("/audit").await, StatusCode::FORBIDDEN).await;
}

#[tokio::test]
async fn audit_log_continues_on_older_pages() {
    let (database, _server, alex) = set_up().await;
    database
        .run("INSERT INTO audit_events (action) SELECT 'n' || n FROM generate_series(1, 150) n")
        .await;
    let labels = |page: &Value| -> Vec<String> {
        let events = page["events"].as_array().unwrap().iter();
        events
            .map(|event| event["label"].as_str().unwrap().to_owned())
            .collect()
    };
    let newest = alex.json("/audit").await;
    let shown = labels(&newest);
    assert_eq!((shown.len(), &*shown[0], &*shown[99]), (100, "n150", "n51"));
    assert_eq!(newest["more"], true);
    let older = alex
        .json(&format!("/audit?before={}", newest["events"][99]["id"]))
        .await;
    let shown = labels(&older);
    assert_eq!((shown.len(), &*shown[0]), (52, "n50"));
    assert_eq!(older["more"], false);
}

#[tokio::test]
async fn secrets_stay_out_of_the_log_and_database() {
    let (database, server, browser) = set_up().await;
    browser.sign_in("alex", WRONG).await;
    let output = server.output();
    assert!(!output.contains(PASSWORD) && !output.contains(WRONG));
    assert_eq!(output.matches("/setup/").count(), 1);

    let hash = database.text("SELECT password_hash FROM users").await;
    assert!(
        hash.starts_with("$argon2id$v=19$m=19456,t=2,p=1$"),
        "{hash}"
    );
}

#[tokio::test]
async fn refuses_changes_sent_by_other_sites() {
    let (_database, server, alex) = set_up().await;
    let host = server.url.strip_prefix("http://").unwrap();
    let same = format!("http://{host}");
    for (headers, allowed) in [
        (vec![("sec-fetch-site", "cross-site")], false),
        (vec![("sec-fetch-site", "same-site")], false),
        (vec![("origin", "https://elsewhere.example")], false),
        (vec![("origin", "null")], false),
        (vec![], false),
        (vec![("origin", same.as_str())], true),
    ] {
        let mut request = alex.client.post(format!("{}/api/sign-out", server.url));
        for (name, value) in &headers {
            request = request.header(*name, *value);
        }
        let status = request.send().await.unwrap().status();
        let expected = if allowed {
            StatusCode::NO_CONTENT
        } else {
            StatusCode::FORBIDDEN
        };
        assert_eq!(status, expected, "{headers:?}");
        assert_eq!(alex.is_signed_in().await, !allowed);
    }
}

#[tokio::test]
async fn plain_http_works_only_on_this_computer() {
    let (_database, server, alex) = set_up().await;
    for (host, status) in [
        ("192.168.1.20:8080", StatusCode::MISDIRECTED_REQUEST),
        ("swarm.example", StatusCode::MISDIRECTED_REQUEST),
        ("localhost.evil.example", StatusCode::MISDIRECTED_REQUEST),
        ("localhost:8080", StatusCode::OK),
        ("[::1]:8080", StatusCode::OK),
    ] {
        let request = alex.client.get(format!("{}/api/status", server.url));
        let response = request.header(header::HOST, host).send().await.unwrap();
        assert_eq!(response.status(), status, "{host}");
    }
}

#[tokio::test]
async fn protects_the_sign_in_cookie() {
    let database = TestDatabase::new().await;
    for (url, start, secure) in [
        ("http://localhost:8080", "sign-in=", false),
        ("https://swarm.example", "__Host-sign-in=", true),
    ] {
        database.run("DROP SCHEMA public CASCADE").await;
        database.run("CREATE SCHEMA public").await;
        let mut command = command(&database.url());
        command.env("SWARM_URL", url);
        let server = Server::run(command).await;
        server.wait_for_ready(200).await;
        let path = setup_path(&server).await;
        let browser = Browser::new(&server, "");
        let answer = browser.post(&path, choice("alex", PASSWORD)).await;
        let cookie = cookie(&answer);
        assert!(cookie.starts_with(start), "{cookie}");
        assert!(cookie.contains("HttpOnly") && cookie.contains("SameSite=Lax"));
        assert_eq!(cookie.contains("Secure"), secure, "{cookie}");
        server.stop().await;
    }
}

#[tokio::test]
async fn serves_the_web_pages_with_a_strict_policy() {
    let (_database, server, alex) = set_up().await;
    let get = async |path: &str| {
        let request = alex.client.get(format!("{}{path}", server.url));
        request.send().await.unwrap()
    };
    let mut pages = Vec::new();
    for path in ["/", "/hosts/anything", "/setup/anything"] {
        let response = get(path).await;
        assert_eq!(response.status(), StatusCode::OK);
        let policy = response.headers()[header::CONTENT_SECURITY_POLICY].clone();
        let policy = policy.to_str().unwrap();
        assert!(policy.contains("script-src 'self';") && policy.contains("frame-ancestors 'none'"));
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-cache");
        pages.push(response.text().await.unwrap());
    }
    assert!(pages.iter().all(|page| *page == pages[0]));

    let (_, script) = pages[0].split_once("src=\"").unwrap();
    let script = get(script.split('"').next().unwrap()).await;
    assert_eq!(script.headers()[header::CONTENT_TYPE], "text/javascript");
    for missing in ["/assets/missing.js", "/api/missing"] {
        assert_eq!(get(missing).await.status(), StatusCode::NOT_FOUND);
    }
    let private = get("/api/status").await;
    assert_eq!(private.headers()[header::CACHE_CONTROL], "no-store");
}
