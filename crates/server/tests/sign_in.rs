mod support;

use reqwest::{Client, Response, StatusCode, header, redirect::Policy};
use support::{Server, TestDatabase, command};

const PASSWORD: &str = "correct horse battery";
const WRONG: &str = "wrong horse battery";

/// One person's browser, which keeps its cookies and shows redirects.
struct Browser {
    client: Client,
    url: String,
}

impl Browser {
    fn new(server: &Server, name: &str) -> Self {
        let client = Client::builder()
            .cookie_store(true)
            .redirect(Policy::none())
            .user_agent(name)
            .build()
            .unwrap();
        Self {
            client,
            url: server.url.clone(),
        }
    }

    async fn get(&self, path: &str) -> Response {
        let request = self.client.get(format!("{}{path}", self.url));
        request.send().await.unwrap()
    }

    async fn text(&self, path: &str) -> String {
        let response = self.get(path).await;
        assert_eq!(response.status(), StatusCode::OK, "{path}");
        response.text().await.unwrap()
    }

    async fn post(&self, path: &str, form: &[(&str, &str)]) -> Response {
        let request = self
            .client
            .post(format!("{}{path}", self.url))
            .header("sec-fetch-site", "same-origin")
            .form(form);
        request.send().await.unwrap()
    }

    async fn sign_in(&self, username: &str, password: &str) -> Response {
        let form = [("username", username), ("password", password)];
        self.post("/sign-in", &form).await
    }

    async fn is_signed_in(&self) -> bool {
        self.get("/").await.status() == StatusCode::OK
    }
}

fn setup_form<'a>(username: &'a str, password: &'a str) -> [(&'a str, &'a str); 3] {
    [
        ("username", username),
        ("password", password),
        ("repeated", password),
    ]
}

fn redirect(response: &Response) -> &str {
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    response.headers()[header::LOCATION].to_str().unwrap()
}

async fn setup_path(server: &Server) -> String {
    let line = server.wait_for_line("/setup/").await;
    line[line.find("/setup/").unwrap()..].to_owned()
}

/// A server where Alex is the administrator and `browser` is signed in.
async fn set_up() -> (TestDatabase, Server, Browser) {
    let database = TestDatabase::new().await;
    let server = Server::start(&database.url()).await;
    server.wait_for_ready(200).await;
    let browser = Browser::new(&server, "Firefox/1 (Mac OS X)");
    let path = setup_path(&server).await;
    let done = browser.post(&path, &setup_form("Alex", PASSWORD)).await;
    assert_eq!(redirect(&done), "/");
    (database, server, browser)
}

/// The parts of each audit entry that a person reads, oldest first.
async fn audit(browser: &Browser) -> Vec<[String; 3]> {
    let page = browser.text("/audit").await;
    let (_, body) = page.split_once("<tbody>").unwrap();
    let mut entries: Vec<_> = body
        .split("<tr>")
        .skip(1)
        .map(|row| {
            let cells: Vec<_> = row
                .split("<td>")
                .skip(2)
                .map(|cell| cell.split("</td>").next().unwrap().to_owned())
                .collect();
            cells.try_into().unwrap()
        })
        .collect();
    entries.reverse();
    entries
}

#[tokio::test]
async fn setup_link_works_once_and_only_on_a_new_server() {
    let database = TestDatabase::new().await;
    let server = Server::start(&database.url()).await;
    server.wait_for_ready(200).await;
    let path = setup_path(&server).await;
    let browser = Browser::new(&server, "");
    assert_eq!(redirect(&browser.get("/").await), "/sign-in");
    assert!(browser.text("/sign-in").await.contains("set up yet"));

    // Mistakes don't use up the link.
    let long_name = "a".repeat(33);
    for (username, password) in [
        ("", PASSWORD),
        ("alex smith", PASSWORD),
        ("1alex", PASSWORD),
        (long_name.as_str(), PASSWORD),
        ("alex", "too short"),
    ] {
        let response = browser.post(&path, &setup_form(username, password)).await;
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    }
    let mut different = setup_form("alex", PASSWORD);
    different[2].1 = WRONG;
    let response = browser.post(&path, &different).await;
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let guess = browser
        .post("/setup/guess", &setup_form("alex", PASSWORD))
        .await;
    assert_eq!(guess.status(), StatusCode::NOT_FOUND);

    // Of several people racing for the link, one wins.
    let form = setup_form("alex", PASSWORD);
    let other = Browser::new(&server, "");
    let (one, two) = tokio::join!(browser.post(&path, &form), other.post(&path, &form));
    let mut statuses = [one.status().as_u16(), two.status().as_u16()];
    statuses.sort();
    assert_eq!(statuses, [303, 404]);
    assert_eq!(browser.get(&path).await.status(), StatusCode::NOT_FOUND);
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
    let form = setup_form("alex", PASSWORD);
    assert_eq!(browser.get(&expired).await.status(), StatusCode::NOT_FOUND);
    let response = browser.post(&expired, &form).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    server.stop().await;

    let server = Server::start(&database.url()).await;
    server.wait_for_ready(200).await;
    let replaced = setup_path(&server).await;
    server.stop().await;

    let server = Server::start(&database.url()).await;
    server.wait_for_ready(200).await;
    let browser = Browser::new(&server, "");
    let response = browser.post(&replaced, &form).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let response = browser.post(&setup_path(&server).await, &form).await;
    assert_eq!(redirect(&response), "/");
}

#[tokio::test]
async fn ended_sign_ins_stop_working_at_once() {
    let (database, server, laptop) = set_up().await;
    let phone = Browser::new(&server, "Safari/1 (iPhone)");
    assert_eq!(redirect(&phone.sign_in(" ALEX ", PASSWORD).await), "/");

    let page = laptop.text("/sign-ins").await;
    assert!(page.contains("Firefox on macOS") && page.contains("Safari on iPhone"));
    let (_, end) = page.split_once("action=\"/sign-ins/").unwrap();
    let end = format!("/sign-ins/{}", end.split('"').next().unwrap());

    // Another person can't end it, even knowing its address.
    database
        .run(
            "INSERT INTO users (username, administrator, password_hash)
             SELECT 'riley', false, password_hash FROM users",
        )
        .await;
    let riley = Browser::new(&server, "");
    riley.sign_in("riley", PASSWORD).await;
    riley.post(&end, &[]).await;
    assert!(phone.is_signed_in().await);
    assert!(!riley.text("/sign-ins").await.contains("iPhone"));

    assert_eq!(redirect(&laptop.post(&end, &[]).await), "/sign-ins");
    assert!(!phone.is_signed_in().await);
    assert!(laptop.is_signed_in().await);

    // Signing out ends the sign-in itself, not just the browser's copy.
    let copy = Client::builder().redirect(Policy::none()).build().unwrap();
    let signed_in = phone.sign_in("alex", PASSWORD).await;
    let cookie = signed_in.headers()[header::SET_COOKIE].to_str().unwrap();
    let cookie = cookie.split(';').next().unwrap().to_owned();
    let request = || copy.get(&server.url).header(header::COOKIE, &cookie).send();
    assert_eq!(request().await.unwrap().status(), StatusCode::OK);
    assert_eq!(redirect(&phone.post("/sign-out", &[]).await), "/sign-in");
    assert_eq!(request().await.unwrap().status(), StatusCode::SEE_OTHER);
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
            let status = response.status();
            let page = response.text().await.unwrap().replace(username, "");
            answers.push((status, page));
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
    assert_eq!(redirect(&browser.sign_in("alex", PASSWORD).await), "/");

    // Signing in clears the count.
    let next = browser.sign_in("alex", WRONG).await;
    assert_eq!(next.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(redirect(&browser.sign_in("alex", PASSWORD).await), "/");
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
    let phone = Browser::new(&server, "");
    phone.sign_in("alex", WRONG).await;
    phone.sign_in("my-secret-typed-here", WRONG).await;
    phone.sign_in("not@valid", WRONG).await;
    database
        .run("UPDATE sign_in_attempts SET retry_at = now() + interval '1 minute'")
        .await;
    phone.sign_in("alex", WRONG).await;
    database.run("DELETE FROM sign_in_attempts").await;
    phone.sign_in("alex", PASSWORD).await;
    let page = alex.text("/sign-ins").await;
    let (_, end) = page.split_once("action=\"/sign-ins/").unwrap();
    let end = format!("/sign-ins/{}", end.split('"').next().unwrap());
    alex.post(&end, &[]).await;
    alex.post("/sign-out", &[]).await;
    alex.sign_in("alex", PASSWORD).await;

    let expected = [
        ["alex", "Set up the server", ""],
        ["alex", "Signed in", ""],
        ["Not signed in", "Failed to sign in", "alex"],
        ["Not signed in", "Failed to sign in", ""],
        ["Not signed in", "Failed to sign in", ""],
        ["Not signed in", "Failed to sign in", "alex"],
        ["alex", "Signed in", ""],
        ["alex", "Signed out another browser", ""],
        ["alex", "Signed out", ""],
        ["alex", "Signed in", ""],
    ];
    assert_eq!(audit(&alex).await, expected);

    let stranger = Browser::new(&server, "");
    assert_eq!(redirect(&stranger.get("/audit").await), "/sign-in");
    database.run("UPDATE users SET administrator = false").await;
    assert_eq!(alex.get("/audit").await.status(), StatusCode::FORBIDDEN);
    assert!(!alex.text("/").await.contains("/audit"));
}

#[tokio::test]
async fn audit_log_continues_on_older_pages() {
    let (database, _server, alex) = set_up().await;
    database
        .run("INSERT INTO audit_events (action) SELECT 'n' || n FROM generate_series(1, 150) n")
        .await;
    let newest = alex.text("/audit").await;
    assert!(newest.contains(">n150<") && !newest.contains(">n50<"));
    let (_, older) = newest.split_once("href=\"/audit?").unwrap();
    let older = format!("/audit?{}", older.split('"').next().unwrap());
    let older = alex.text(&older).await;
    assert!(older.contains(">n50<") && !older.contains(">n51<"));
    assert!(older.contains("Set up the server") && !older.contains("Older events"));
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
        let mut request = alex.client.post(format!("{}/sign-out", server.url));
        for (name, value) in &headers {
            request = request.header(*name, *value);
        }
        let status = request.send().await.unwrap().status();
        let expected = if allowed {
            StatusCode::SEE_OTHER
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
        let request = alex.client.get(&server.url).header(header::HOST, host);
        assert_eq!(request.send().await.unwrap().status(), status, "{host}");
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
        let done = browser.post(&path, &setup_form("alex", PASSWORD)).await;
        let cookie = done.headers()[header::SET_COOKIE].to_str().unwrap();
        assert!(cookie.starts_with(start), "{cookie}");
        assert!(cookie.contains("HttpOnly") && cookie.contains("SameSite=Lax"));
        assert_eq!(cookie.contains("Secure"), secure, "{cookie}");
        server.stop().await;
    }
}
