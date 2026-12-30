//! Phones of a swarm without a domain, which have to trust a certificate that the server made.

use std::{process::Stdio, time::Duration};

use base64::{Engine, prelude::BASE64_STANDARD};
use reqwest::{Certificate, Client, Method, StatusCode, redirect::Policy, tls::TlsInfo};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::{
    process::Command,
    time::{sleep, timeout},
};

use crate::support::{
    Server, TestDatabase,
    browser::{
        Browser, PASSWORD, add, audit, choice, create_link, done, refused, setup_path,
        sign_in_device,
    },
    command,
    keeper::Keeper,
    notify::Pair,
    phone::{Phone, code},
};

/// What an administrator keeps: the database, and the key of the usual certificate.
struct Home {
    database: TestDatabase,
    key: tempfile::NamedTempFile,
    keeper: Keeper,
}

impl Home {
    async fn new() -> Self {
        let key = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(key.path(), "a1".repeat(32)).unwrap();
        Self {
            database: TestDatabase::new().await,
            key,
            keeper: Keeper::start(),
        }
    }

    /// The first name is the address that people usually open.
    async fn start(&self, names: &str) -> Server {
        self.start_offering(names, "").await
    }

    /// Phones get these addresses with a code, or all if it is empty.
    async fn start_offering(&self, names: &str, addresses: &str) -> Server {
        let usual = names.split(',').next().unwrap();
        let mut command = command(&self.database.url());
        command
            .env("SWARM_URL", format!("https://{usual}:8080"))
            .env("SWARM_CERTIFICATE_NAMES", format!("localhost,{names}"))
            .env("SWARM_CERTIFICATE_KEY_FILE", self.key.path())
            .env("SWARM_PHONES", self.keeper.socket())
            .env("SWARM_PHONES_PORT", "0")
            .env("SWARM_PHONES_ADDRESSES", addresses);
        let mut server = Server::run(command).await;
        server.wait_for_line("database is ready").await;
        server.url = server.url.replace("http:", "https:");
        server
    }
}

/// Someone who went on after the browser's warning.
fn browser(server: &Server) -> Browser {
    let client = Client::builder()
        .cookie_store(true)
        .redirect(Policy::none())
        .tls_danger_accept_invalid_certs(true)
        .tls_info(true);
    Browser {
        client: client.build().unwrap(),
        url: server.url.clone(),
    }
}

async fn sign_in(server: &Server) -> Browser {
    let alex = browser(server);
    done(alex.sign_in("alex", PASSWORD).await).await;
    alex
}

/// What the page shows once the certificate is there.
async fn certificate(by: &Browser) -> Value {
    let state = by.wait_for("/phones", |state| !state["certificate"].is_null());
    state.await["certificate"].clone()
}

async fn authority(shown: &Value) -> Vec<u8> {
    let page = shown["page"].as_str().unwrap();
    let file = Client::new().get(format!("{page}opencode-swarm.crt"));
    let file = file.send().await.unwrap();
    assert_eq!(
        file.headers()["content-type"],
        "application/x-x509-ca-cert",
        "phones only offer to install this type"
    );
    file.bytes().await.unwrap().to_vec()
}

/// A phone that trusts nothing but this.
fn phone(url: &str, trusts: &[u8]) -> Phone {
    let trusts = Certificate::from_der(trusts).unwrap();
    let client = Client::builder()
        .user_agent("OpenCode/1 CFNetwork/3860 Darwin/25.6.0")
        .tls_certs_only([trusts]);
    Phone {
        client: client.build().unwrap(),
        url: url.to_owned(),
        token: String::new(),
    }
}

async fn openssl(arguments: &[&str], input: &str) -> String {
    let mut openssl = Command::new("openssl");
    let piped = openssl.args(arguments).stdin(Stdio::piped());
    let mut running = piped.stdout(Stdio::piped()).spawn().unwrap();
    let mut to = running.stdin.take().unwrap();
    tokio::io::AsyncWriteExt::write_all(&mut to, input.as_bytes())
        .await
        .unwrap();
    drop(to);
    let output = running.wait_with_output().await.unwrap();
    assert!(output.status.success());
    String::from_utf8(output.stdout).unwrap()
}

const NAMES: &str = "127.0.0.1,home-server.local";

#[tokio::test]
async fn a_phone_that_trusts_our_certificate_gets_in_and_others_dont() {
    let home = Home::new().await;
    let server = home.start(NAMES).await;
    let alex = browser(&server);
    let path = setup_path(&server).await;
    done(alex.post(&path, choice("alex", PASSWORD)).await).await;
    let shown = certificate(&alex).await;
    let page = shown["page"].as_str().unwrap().to_owned();
    let name = shown["name"].as_str().unwrap();
    assert!(page.starts_with("http://127.0.0.1:"), "{page}");
    assert_eq!(shown["isNew"], false);
    let authority = authority(&shown).await;
    let hash = Sha256::digest(&authority);
    let hash: Vec<_> = hash.iter().map(|byte| format!("{byte:02X}")).collect();
    assert_eq!(shown["fingerprint"], hash.join(" "));

    // The switch has exactly this name on an iPhone.
    let text = Client::new().get(&page).send().await.unwrap();
    assert_eq!(text.headers()["x-content-type-options"], "nosniff");
    let text = text.text().await.unwrap();
    assert!(text.contains("Certificate Trust Settings") && text.contains(name));

    // It can only vouch for this server.
    let pem = BASE64_STANDARD.encode(&authority);
    let pem = format!("-----BEGIN CERTIFICATE-----\n{pem}\n-----END CERTIFICATE-----\n");
    let text = openssl(&["x509", "-noout", "-text"], &pem).await;
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(text.contains(name));
    assert!(text.contains("X509v3 Basic Constraints: critical CA:TRUE, pathlen:0"));
    let only = "X509v3 Name Constraints: critical Permitted: IP:127.0.0.1/255.255.255.255 \
                DNS:home-server.local";
    assert!(text.contains(only), "{text}");

    let made = code(&alex, false).await;
    let secure = page.replace("http:", "https:");
    let secure = secure.trim_end_matches('/');
    let port = secure.rsplit(':').next().unwrap();
    let urls = json!([secure, format!("https://home-server.local:{port}")]);
    assert_eq!(made["urls"], urls);
    let waits = alex.json("/phones/code").await;
    assert_eq!(waits["refusedCertificate"], false);

    // As before the person turned on the switch. Browsers go on with the usual certificate.
    let usual = alex.client.get(format!("{}/live", server.url)).send();
    let usual = usual.await.unwrap();
    let usual: &TlsInfo = usual.extensions().get().unwrap();
    let usual = usual.peer_certificate().unwrap().to_vec();
    let link = format!("/auth/connect/{}", made["code"].as_str().unwrap());
    let stranger = phone(secure, &usual);
    let refused = stranger.client.get(format!("{secure}{link}")).send().await;
    assert!(refused.unwrap_err().is_connect());
    let refused = |shown: &Value| shown["refusedCertificate"] == true;
    let waits = alex.wait_for("/phones/code", refused).await;
    assert_eq!(waits["state"], "unused");

    // Neither does our authority vouch for the usual one.
    let mut trusts = phone(secure, &authority);
    let elsewhere = trusts.client.get(format!("{}/live", server.url));
    assert!(elsewhere.send().await.unwrap_err().is_connect());

    let given = trusts.connect(&code(&alex, true).await).await;
    trusts.token = done(given).await["token"].as_str().unwrap().to_owned();
    assert_eq!(trusts.json("/api/info").await["urls"], urls);
    code(&alex, false).await;
    let later = stranger.client.get(format!("{secure}{link}")).send().await;
    assert!(later.is_err());
    // A phone at this address got through, so this says nothing any more.
    let shown = alex.json("/phones/code").await;
    assert_eq!(shown["refusedCertificate"], false);

    // The port has nothing for anyone else, whoever they are elsewhere.
    let device = sign_in_device(&alex, "Laptop").await;
    for path in ["/", "/api/status", "/api/sessions", "/sign-in", "/live"] {
        let asks = trusts.client.get(format!("{secure}{path}"));
        for asks in [
            asks.try_clone().unwrap(),
            asks.try_clone().unwrap().bearer_auth(&device),
            asks.header("cookie", "__Host-sign-in=x"),
        ] {
            let answer = asks.send().await.unwrap();
            assert_eq!(answer.status(), StatusCode::NOT_FOUND, "{path}");
            assert!(!answer.headers().contains_key("set-cookie"));
            assert!(!answer.text().await.unwrap().contains("<html"), "{path}");
        }
    }
    // Without encryption, there is only the certificate, also for a phone that is signed in. A code that
    // comes like that is used up.
    let page = page.trim_end_matches('/');
    for path in [
        "/api/info",
        "/api/session",
        "/api/status",
        "/sign-in",
        &link,
    ] {
        let asks = Client::new().get(format!("{page}{path}"));
        let asks = asks.header("accept", "application/json");
        let known = asks.try_clone().unwrap();
        let known = known.basic_auth("opencode", Some(&trusts.token));
        let answer = known.send().await.unwrap();
        assert_eq!(answer.status(), StatusCode::UNAUTHORIZED, "{path}");
        let expected = if path == link {
            StatusCode::UNAUTHORIZED
        } else {
            StatusCode::NOT_FOUND
        };
        assert_eq!(asks.send().await.unwrap().status(), expected, "{path}");
    }
}

const UNENCRYPTED: &str = "/phones/unencrypted";

async fn turn(by: &Browser, on: bool) -> StatusCode {
    by.patch(UNENCRYPTED, json!({ "on": on })).await.status()
}

/// Adds a phone the way that a page on the phone itself does.
async fn add_unencrypted(by: &Browser) -> Phone {
    let made = done(by.post("/phones/code", wanted()).await).await;
    let urls = made["urls"].as_array().unwrap();
    assert_eq!(urls.len(), 1, "names can lead anywhere: {urls:?}");
    let url = urls[0].as_str().unwrap();
    assert!(url.starts_with("http://127.0.0.1:"), "{url}");
    let mut phone = Phone {
        client: Client::new(),
        url: url.to_owned(),
        token: String::new(),
    };
    let given = done(phone.connect(&made).await).await;
    phone.token = given["token"].as_str().unwrap().to_owned();
    phone
}

fn wanted() -> Value {
    json!({ "onThisPhone": true, "unencrypted": true })
}

/// One that trusts the certificate.
async fn add_encrypted(by: &Browser) -> Phone {
    let shown = certificate(by).await;
    let made = code(by, true).await;
    let url = made["urls"][0].as_str().unwrap();
    let mut phone = phone(url, &authority(&shown).await);
    let given = done(phone.connect(&made).await).await;
    phone.token = given["token"].as_str().unwrap().to_owned();
    phone
}

#[tokio::test]
async fn phones_without_encryption_only_get_in_if_an_administrator_allows_them() {
    let home = Home::new().await;
    let server = home.start(NAMES).await;
    let alex = browser(&server);
    let path = setup_path(&server).await;
    done(alex.post(&path, choice("alex", PASSWORD)).await).await;
    let riley_path = add(&alex, "/people", json!({ "username": "riley" })).await;
    let riley = browser(&server);
    let link = create_link(&alex, &riley_path).await;
    done(riley.post(&link, choice("", PASSWORD)).await).await;

    // It is off until an administrator wants it.
    let shown = json!({ "on": false, "phones": 0 });
    assert_eq!(alex.json(UNENCRYPTED).await, shown);
    assert_eq!(riley.json("/phones").await["unencrypted"], false);
    let refused = riley.post("/phones/code", wanted()).await;
    assert_eq!(refused.status(), StatusCode::CONFLICT);
    assert_eq!(turn(&riley, true).await, StatusCode::FORBIDDEN);
    assert_eq!(riley.get(UNENCRYPTED).await.status(), StatusCode::FORBIDDEN);

    assert_eq!(turn(&alex, true).await, StatusCode::NO_CONTENT);
    assert_eq!(riley.json("/phones").await["unencrypted"], true);
    let open = add_unencrypted(&riley).await;
    let safe = add_encrypted(&riley).await;
    for phone in [&open, &safe] {
        assert_eq!(phone.status().await, StatusCode::OK);
        // The app tries all addresses with the same token, so these are of one kind.
        let info = phone.json("/api/info").await;
        let urls = info["urls"].as_array().unwrap().iter();
        let scheme = phone.url.split("//").next().unwrap();
        for url in urls {
            assert!(url.as_str().unwrap().starts_with(scheme), "{info}");
        }
    }
    let list = riley.json("/sign-ins").await;
    let open_ones = list.as_array().unwrap().iter();
    assert_eq!(
        open_ones.filter(|one| one["unencrypted"] == true).count(),
        1
    );
    assert_eq!(alex.json(UNENCRYPTED).await["phones"], 1);

    // Not even if it asks, because the key for notifications would cross the network in the open.
    let pair = Pair::new();
    let notifies = async |phone: &Phone| {
        let all = phone.json("/api/plugin").await["data"].to_string();
        all.contains("opencode-notify-callback")
    };
    assert!(notifies(&safe).await && !notifies(&open).await);
    let kept = Pair::with(&safe).await;
    for wanted in [pair.wanted(), kept.wanted()] {
        let answer = pair.ask(&open, &wanted).await;
        assert_eq!(answer.status(), StatusCode::NOT_FOUND);
        assert!(!answer.text().await.unwrap().contains("publicKey"));
    }
    // Android asks in another way, and shows whether there are any.
    let on_android = pair.wanted_on_android("all");
    let answer = pair.ask_on_android(&open, &on_android).await;
    assert_eq!(answer.status(), StatusCode::NOT_FOUND);
    for (phone, status) in [(&open, StatusCode::NOT_FOUND), (&safe, StatusCode::OK)] {
        let shown = phone.get("/api/experimental/push").await;
        assert_eq!(shown.status(), status);
    }
    // What the phone with encryption has stays.
    let saved = "SELECT string_agg((NOT unencrypted)::text, ',') FROM phone_notifications
                 JOIN sign_ins ON id = sign_in_id";
    assert_eq!(home.database.text(saved).await, "true");

    // Neither kind of token works in the other way, and a code from there is used up.
    let swapped = |of: &Phone, at: &Phone| Phone {
        token: of.token.clone(),
        ..at.clone()
    };
    for (of, at) in [(&open, &safe), (&safe, &open)] {
        let status = swapped(of, at).status().await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }
    for (body, right, wrong) in [
        (wanted(), &open, &safe),
        (json!({ "onThisPhone": true }), &safe, &open),
    ] {
        let made = done(riley.post("/phones/code", body).await).await;
        for phone in [wrong, right] {
            assert_eq!(
                phone.connect(&made).await.status(),
                StatusCode::UNAUTHORIZED
            );
        }
    }

    // Nothing else of the server is here, for nobody.
    let device = sign_in_device(&alex, "Laptop").await;
    for path in ["/api/status", "/api/sign-ins", "/api/device/me", "/sign-in"] {
        let asks = Client::new().get(format!("{}{path}", open.url));
        let answers = [
            asks.try_clone().unwrap(),
            asks.try_clone().unwrap().bearer_auth(&device),
            asks.header("cookie", "__Host-sign-in=x"),
        ];
        for asks in answers {
            let answer = asks.send().await.unwrap();
            assert_eq!(answer.status(), StatusCode::NOT_FOUND, "{path}");
            assert!(!answer.headers().contains_key("set-cookie"));
        }
    }
    // Only an address of a private network will do.
    for host in ["203.0.113.7:28088", "home-server.local:28088", "localhost"] {
        let asks = open.request(Method::GET, "/api/session");
        let answer = asks.header("host", host).send().await.unwrap();
        assert_eq!(answer.status(), StatusCode::MISDIRECTED_REQUEST, "{host}");
    }
    server.stop().await;

    // A restart changes nothing about it.
    let server = home.start(NAMES).await;
    let alex = sign_in(&server).await;
    let riley = browser(&server);
    done(riley.sign_in("riley", PASSWORD).await).await;
    let again = add_unencrypted(&riley).await;
    let open = Phone {
        url: again.url.clone(),
        ..open
    };
    assert_eq!(open.status().await, StatusCode::OK);
    let safe = Phone {
        url: again.url.replace("http:", "https:"),
        ..safe
    };
    let mut events = open.get("/api/event").await;
    let mut others = safe.get("/api/event").await;
    for events in [&mut events, &mut others] {
        assert_eq!(events.chunk().await.unwrap().unwrap(), "data: {}\n\n");
    }
    let late = done(riley.post("/phones/code", wanted()).await).await;

    // Turned off, all of them end at once, and nobody else does.
    assert_eq!(turn(&alex, false).await, StatusCode::NO_CONTENT);
    let ended = timeout(Duration::from_secs(2), events.chunk()).await;
    assert!(ended.unwrap().is_err(), "it has to break off");
    for phone in [&open, &again] {
        assert_eq!(phone.status().await, StatusCode::UNAUTHORIZED);
    }
    assert_eq!(open.connect(&late).await.status(), StatusCode::UNAUTHORIZED);
    let more = timeout(Duration::from_secs(1), others.chunk()).await;
    assert!(more.is_err(), "this one goes on");
    assert_eq!(safe.status().await, StatusCode::OK);
    assert_eq!(alex.json(UNENCRYPTED).await, shown);

    // Twice is the same as once.
    assert_eq!(turn(&alex, false).await, StatusCode::NO_CONTENT);
    let noted = audit(&alex).await;
    let noted = |label: &str| noted.iter().filter(|one| one[1] == label).count();
    assert_eq!(noted("Allowed phones without encryption"), 1);
    assert_eq!(noted("Stopped phones without encryption"), 1);
}

#[tokio::test]
async fn a_public_address_or_a_domain_needs_encryption() {
    let home = Home::new().await;
    let server = home.start("203.0.113.7").await;
    let alex = browser(&server);
    let path = setup_path(&server).await;
    done(alex.post(&path, choice("alex", PASSWORD)).await).await;
    let answer = alex.patch(UNENCRYPTED, json!({ "on": true })).await;
    let why = refused(answer, StatusCode::CONFLICT).await;
    assert!(why.contains("private network"), "{why}");
    server.stop().await;

    let server = home.start(NAMES).await;
    let alex = sign_in(&server).await;
    assert_eq!(turn(&alex, true).await, StatusCode::NO_CONTENT);
    add_unencrypted(&alex).await;
    server.stop().await;

    // Without that address, nobody can add one, but an administrator can still sign out the others.
    let server = home.start("203.0.113.7").await;
    let alex = sign_in(&server).await;
    assert_eq!(alex.json("/phones").await["unencrypted"], false);
    let answer = alex.post("/phones/code", wanted()).await;
    assert_eq!(answer.status(), StatusCode::CONFLICT);
    let shown = json!({ "on": true, "phones": 1 });
    assert_eq!(alex.json(UNENCRYPTED).await, shown);
    server.stop().await;

    // Behind a proxy, which has the certificate.
    let mut command = command(&home.database.url());
    command
        .env("SWARM_PHONES", home.keeper.socket())
        .env("SWARM_URL", "https://swarm.example");
    let server = Server::run(command).await;
    server.wait_for_ready(200).await;
    let left = "SELECT (SELECT count(*) FROM sign_ins WHERE unencrypted)::text
                || allows_unencrypted_phones FROM installation";
    let ended = async {
        while home.database.text(left).await != "0false" {
            sleep(Duration::from_millis(50)).await;
        }
    };
    timeout(Duration::from_secs(20), ended).await.unwrap();
}

#[tokio::test]
async fn phones_only_need_another_certificate_if_the_usual_address_changes() {
    let home = Home::new().await;
    let server = home.start(NAMES).await;
    let alex = browser(&server);
    let path = setup_path(&server).await;
    done(alex.post(&path, choice("alex", PASSWORD)).await).await;
    let known = alex.json("/status").await["fingerprint"].clone();
    let first = certificate(&alex).await;
    let installed = authority(&first).await;
    let phones = first["page"].as_str().unwrap().replace("http:", "https:");
    let mut own = phone(phones.trim_end_matches('/'), &installed);
    let given = own.connect(&code(&alex, true).await).await;
    own.token = done(given).await["token"].as_str().unwrap().to_owned();
    assert_eq!(own.status().await, StatusCode::OK);
    server.stop().await;

    // One more address, such as that of a VPN, isn't worth it.
    let server = home.start(&format!("{NAMES},127.0.0.7")).await;
    let alex = sign_in(&server).await;
    let same = certificate(&alex).await;
    assert_eq!(same["fingerprint"], first["fingerprint"]);
    assert_eq!(same["isNew"], false);
    let made = code(&alex, true).await;
    let urls = made["urls"].as_array().unwrap();
    assert_eq!(
        urls.len(),
        2,
        "the certificate isn't for the new one: {urls:?}"
    );
    let phones = urls[0].as_str().unwrap();
    own.url = phones.to_owned();
    assert_eq!(own.status().await, StatusCode::OK);
    server.stop().await;

    let server = home.start("127.0.0.7,home-server.local").await;
    let alex = sign_in(&server).await;
    let new = certificate(&alex).await;
    assert_ne!(new["fingerprint"], first["fingerprint"]);
    assert_ne!(new["name"], first["name"]);
    assert!(
        new["page"]
            .as_str()
            .unwrap()
            .starts_with("http://127.0.0.7:")
    );
    assert_eq!(new["isNew"], true, "the page says that phones need it");
    // Hosts, devices and browsers don't notice any of this.
    assert_eq!(alex.json("/status").await["fingerprint"], known);
    let one = home
        .database
        .text("SELECT count(*)::text FROM phone_certificate");
    assert_eq!(one.await, "1");
}

/// The app tries all addresses of a code at once. So those of sandboxes that a certificate still has from before, and more
/// of one network than a phone needs, aren't in there.
#[tokio::test]
async fn a_code_has_fewer_addresses_after_an_update_with_the_same_certificate() {
    let home = Home::new().await;
    let before = "127.0.0.1,127.0.0.9,home-server.local";
    let server = home.start(before).await;
    let alex = browser(&server);
    let path = setup_path(&server).await;
    done(alex.post(&path, choice("alex", PASSWORD)).await).await;
    let first = certificate(&alex).await;
    let urls = async |alex: &Browser| {
        let urls = code(alex, true).await["urls"].clone();
        let urls: Vec<String> = serde_json::from_value(urls).unwrap();
        let hosts = urls.iter().map(|one| {
            let (host, _) = one
                .strip_prefix("https://")
                .unwrap()
                .split_once(':')
                .unwrap();
            host.to_owned()
        });
        hosts.collect::<Vec<_>>()
    };
    assert_eq!(
        urls(&alex).await,
        ["127.0.0.1", "127.0.0.9", "home-server.local"]
    );
    server.stop().await;

    for (names, addresses) in [
        // The server doesn't count it as its own any more.
        (NAMES, ""),
        // It does, and it isn't one for phones.
        (before, "127.0.0.1"),
    ] {
        let server = home.start_offering(names, addresses).await;
        let alex = sign_in(&server).await;
        // There are no codes before the certificate is there again.
        let same = certificate(&alex).await;
        assert_eq!(urls(&alex).await, ["127.0.0.1", "home-server.local"]);
        assert_eq!(same["fingerprint"], first["fingerprint"]);
        assert_eq!(same["isNew"], false);
        server.stop().await;
    }
}

#[tokio::test]
async fn with_a_domain_phones_need_no_port() {
    let home = Home::new().await;
    // As behind a proxy, which has the certificate.
    let mut command = command(&home.database.url());
    command
        .env("SWARM_PHONES", home.keeper.socket())
        .env("SWARM_URL", "https://swarm.example");
    let server = Server::run(command).await;
    server.wait_for_ready(200).await;
    assert!(!server.output().contains("certificate for phones"));
    assert_eq!(home.database.count("phone_certificate").await, "0");
}
