//! Phones of a swarm without a domain, which have to trust a certificate that the server made.

use std::process::Stdio;

use base64::{Engine, prelude::BASE64_STANDARD};
use reqwest::{Certificate, Client, StatusCode, redirect::Policy, tls::TlsInfo};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::process::Command;

use crate::support::{
    Server, TestDatabase,
    browser::{Browser, PASSWORD, choice, done, setup_path, sign_in_device},
    command,
    keeper::Keeper,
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
        let usual = names.split(',').next().unwrap();
        let mut command = command(&self.database.url());
        command
            .env("SWARM_URL", format!("https://{usual}:8080"))
            .env("SWARM_CERTIFICATE_NAMES", format!("localhost,{names}"))
            .env("SWARM_CERTIFICATE_KEY_FILE", self.key.path())
            .env("SWARM_PHONES", self.keeper.socket())
            .env("SWARM_PHONES_PORT", "0");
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
    // Without encryption, there is only the certificate, also for a phone that is signed in.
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
        let asks = asks.basic_auth("opencode", Some(&trusts.token));
        let answer = asks.send().await.unwrap();
        assert_eq!(answer.status(), StatusCode::NOT_FOUND, "{path}");
    }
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
