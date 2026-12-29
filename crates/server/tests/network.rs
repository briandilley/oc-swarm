//! A server that other computers reach, with a certificate that it made itself.

mod support;

use std::{
    fs,
    path::PathBuf,
    time::{Duration, Instant},
};

use base64::{Engine, prelude::BASE64_STANDARD};
use reqwest::{Client, redirect::Policy, tls::TlsInfo};
use serde_json::{Value, json};
use support::{
    Server, TestDatabase,
    browser::{Browser, PASSWORD, choice, done, setup_path},
    command,
    commands::Running,
    home::Home,
    worker::{TestHost, add_host, create_code},
};
use tempfile::TempDir;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    process::Command,
    time::sleep,
};

const NAMES: &str = "localhost,home-server.local,127.0.0.1,192.168.1.20";

/// What someone keeps to run a server: its database, and its certificate's key.
struct Installation {
    database: TestDatabase,
    files: TempDir,
}

impl Installation {
    async fn new() -> Self {
        let new = Self {
            database: TestDatabase::new().await,
            files: tempfile::tempdir().unwrap(),
        };
        new.replace_key("a1");
        new
    }

    fn key(&self) -> PathBuf {
        self.files.path().join("certificate-key")
    }

    /// As if someone else ran the server from then on.
    fn replace_key(&self, byte: &str) {
        fs::write(self.key(), byte.repeat(32)).unwrap();
    }

    fn command(&self, names: &str, listen: &str) -> Command {
        let mut command = command(&self.database.url());
        command
            .env("SWARM_LISTEN", listen)
            .env("SWARM_URL", "https://192.168.1.20:8080")
            .env("SWARM_CERTIFICATE_NAMES", names)
            .env("SWARM_CERTIFICATE_KEY_FILE", self.key());
        command
    }

    async fn start(&self, names: &str, listen: &str) -> Server {
        started(self.command(names, listen)).await
    }
}

async fn started(command: Command) -> Server {
    let mut server = Server::run(command).await;
    server.wait_for_line("database is ready").await;
    server.url = format!("https://localhost:{}", port(&server));
    server
}

fn port(server: &Server) -> &str {
    server.url.rsplit(':').next().unwrap()
}

/// A person who went on after their browser's warning.
fn browser(server: &Server) -> Browser {
    let client = Client::builder()
        .cookie_store(true)
        .redirect(Policy::none())
        .tls_danger_accept_invalid_certs(true)
        .tls_info(true)
        .build()
        .unwrap();
    Browser {
        client,
        url: server.url.clone(),
    }
}

async fn set_up(server: &Server) -> Browser {
    let alex = browser(server);
    let path = setup_path(server).await;
    done(alex.post(&path, choice("alex", PASSWORD)).await).await;
    alex
}

/// The certificate that a client gets who looks for this name or address.
async fn certificate(server: &Server, name: &str) -> Vec<u8> {
    certificate_at(server, &format!("{name}:{}", port(server))).await
}

async fn certificate_at(server: &Server, host: &str) -> Vec<u8> {
    let url = format!("https://{host}/live");
    let answer = browser(server).client.get(url).send().await.unwrap();
    let info: &TlsInfo = answer.extensions().get().unwrap();
    info.peer_certificate().unwrap().to_vec()
}

/// Whether another program that trusts only this certificate accepts the server.
async fn trusts(server: &Server, certificate: &[u8], name: &str) -> bool {
    let file = tempfile::NamedTempFile::new().unwrap();
    let text = BASE64_STANDARD.encode(certificate);
    let lines: Vec<_> = text.as_bytes().chunks(64).collect();
    let lines = String::from_utf8(lines.join(&b'\n')).unwrap();
    let pem = format!("-----BEGIN CERTIFICATE-----\n{lines}\n-----END CERTIFICATE-----\n");
    fs::write(file.path(), pem).unwrap();
    let port = port(server);
    let curl = Command::new("curl")
        .args(["-sS", "--noproxy", "*", "--cacert"])
        .arg(file.path())
        .args(["--connect-to", &format!("::127.0.0.1:{port}")])
        .arg(format!("https://{name}:{port}/live"))
        .output();
    curl.await.unwrap().status.success()
}

async fn fingerprint_of(server: &Server) -> String {
    let status = browser(server).json("/status").await;
    status["fingerprint"].as_str().unwrap().to_owned()
}

fn text(output: &std::process::Output) -> String {
    String::from_utf8([&*output.stdout, &*output.stderr].concat()).unwrap()
}

#[tokio::test]
async fn makes_a_certificate_that_stays_the_same() {
    let home = Installation::new().await;
    let server = home.start(NAMES, "127.0.0.1:0").await;
    let by_name = certificate(&server, "localhost").await;
    let by_address = certificate(&server, "127.0.0.1").await;
    for (trusted, name, works) in [
        (&by_name, "localhost", true),
        (&by_name, "home-server.local", true),
        (&by_name, "other.local", false),
        (&by_address, "127.0.0.1", true),
        (&by_address, "192.168.1.20", true),
        (&by_address, "192.168.1.21", false),
    ] {
        assert_eq!(trusts(&server, trusted, name).await, works, "{name}");
    }
    let known = fingerprint_of(&server).await;
    server.stop().await;

    // Another address, after a restart.
    let moved = NAMES.replace(".20", ".21");
    let server = home.start(&moved, "127.0.0.1:0").await;
    assert_eq!(fingerprint_of(&server).await, known);
    assert_eq!(certificate(&server, "localhost").await, by_name);
    let new = certificate(&server, "127.0.0.1").await;
    assert_ne!(new, by_address);
    assert!(trusts(&server, &new, "192.168.1.21").await);
    server.stop().await;

    let server = home.start(NAMES, "127.0.0.1:0").await;
    assert_eq!(certificate(&server, "127.0.0.1").await, by_address);
    server.stop().await;

    home.replace_key("b2");
    let server = home.start(NAMES, "127.0.0.1:0").await;
    assert_ne!(fingerprint_of(&server).await, known);
}

#[tokio::test]
async fn hosts_join_with_the_shown_command_and_accept_no_other_server() {
    let home = Installation::new().await;
    let server = home.start(NAMES, "127.0.0.1:0").await;
    let listen = format!("127.0.0.1:{}", port(&server));
    let alex = set_up(&server).await;
    let page = add_host(&alex, "Studio").await;
    let shown = done(alex.post(&format!("{page}/code"), Value::Null).await).await;
    let known = fingerprint_of(&server).await;
    let whole = format!("https://192.168.1.20:8080 --fingerprint {known}");
    assert_eq!(shown["command"], format!("oc-swarm host {whole}"));
    assert_eq!(shown["fromSource"], format!("./deploy/host {whole}"));
    // Nobody published the server of a test.
    assert_eq!(shown["install"], Value::Null);
    assert_eq!(shown["byHand"], format!("swarm-worker join {whole}"));
    let code = shown["code"].as_str().unwrap();

    let host = TestHost::new();
    let output = host.join(&server.url, code, &[]).await;
    assert!(text(&output).contains("Run the whole command"));
    let other = "0".repeat(64);
    let output = host
        .join(&server.url, code, &["--fingerprint", &other])
        .await;
    assert!(!output.status.success());
    assert!(text(&output).contains("another server answers there"));
    let output = host
        .join(&server.url, code, &["--fingerprint", "12:34"])
        .await;
    assert!(text(&output).contains("copy the whole fingerprint"));
    // The code still works, because the host never sent it.
    let output = host
        .join(&server.url, code, &["--fingerprint", &known])
        .await;
    assert!(output.status.success(), "{}", text(&output));
    let (_worker, log) = host.run_logged();
    alex.wait_until_online(&page, true).await;
    server.stop().await;

    // Someone else has the address, with everything but the key.
    home.replace_key("b2");
    let server = home.start(NAMES, &listen).await;
    log.wait_for_line("another server answers there").await;
    let other = browser(&server);
    done(other.sign_in("alex", PASSWORD).await).await;
    assert_eq!(other.json(&page).await["online"], false);
    server.stop().await;

    // Names, addresses and certificates may all change if the key doesn't.
    home.replace_key("a1");
    let server = home.start("elsewhere.local,10.0.0.7", &listen).await;
    let alex = browser(&server);
    done(alex.sign_in("alex", PASSWORD).await).await;
    alex.wait_until_online(&page, true).await;
}

/// Sends plain HTTP and returns the whole answer.
async fn plain(server: &Server, request: &str) -> String {
    let address = format!("127.0.0.1:{}", port(server));
    let mut stream = TcpStream::connect(address).await.unwrap();
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).await.unwrap();
    answer
}

#[tokio::test]
async fn plain_http_only_leads_to_https() {
    let home = Installation::new().await;
    let server = home.start(NAMES, "127.0.0.1:0").await;
    let known = fingerprint_of(&server).await;
    let setup = setup_path(&server).await;
    let chosen = choice("mallory", PASSWORD).to_string();
    let sizes = format!(
        "Content-Type: application/json\r\nContent-Length: {}",
        chosen.len()
    );
    let same = format!("Sec-Fetch-Site: same-origin\r\n{sizes}\r\n\r\n{chosen}");
    let leads_to = |place: &str| {
        format!(
            "HTTP/1.1 303 See Other\r\nLocation: {place}\r\nswarm-fingerprint: {known}\r\n\
             Cache-Control: no-store\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        )
    };
    for host in [
        "192.168.1.20:8080",
        "home-server.local:8080",
        "localhost:8080",
    ] {
        for start in [
            "GET / HTTP/1.1",
            "GET /ready HTTP/1.1",
            "GET /api/status HTTP/1.1",
            "GET /worker HTTP/1.1",
            "GET /assets/../secrets HTTP/1.1",
            &format!("GET /api{setup} HTTP/1.1"),
        ] {
            let answer = plain(&server, &format!("{start}\r\nHost: {host}\r\n\r\n")).await;
            assert_eq!(answer, leads_to(&format!("https://{host}/")), "{start}");
        }
        for path in [&*setup, "/sign-in", "/device/start"] {
            let request = format!("POST /api{path} HTTP/1.1\r\nHost: {host}\r\n{same}");
            let answer = plain(&server, &request).await;
            assert_eq!(answer, leads_to(&format!("https://{host}/")), "{path}");
        }
    }
    let usual = plain(&server, "GET / HTTP/1.1\r\nHost: 192.168.1.20\r\n\r\n").await;
    assert_eq!(usual, leads_to("https://192.168.1.20:80/"));
    let nowhere = plain(&server, "GET / HTTP/1.0\r\n\r\n").await;
    assert_eq!(nowhere, leads_to("https://192.168.1.20:8080/"));
    for table in ["users", "sign_ins", "sign_in_attempts", "device_requests"] {
        assert_eq!(home.database.count(table).await, "0", "{table}");
    }
    // The link still works where it belongs.
    set_up(&server).await;
}

#[tokio::test]
async fn hosts_on_the_same_computer_follow_the_server_to_https() {
    let home = Installation::new().await;
    // As before this server made certificates.
    let before = command(&home.database.url());
    let mut server = Server::run(before).await;
    server.wait_for_line("database is ready").await;
    server.url = server.url.replace("127.0.0.1", "localhost");
    let listen = format!("127.0.0.1:{}", port(&server));
    let alex = Browser::new(&server, "");
    let path = setup_path(&server).await;
    done(alex.post(&path, choice("alex", PASSWORD)).await).await;
    let page = add_host(&alex, "This computer").await;
    let host = TestHost::new();
    let code = create_code(&alex, &page).await;
    assert!(host.join(&server.url, &code, &[]).await.status.success());
    let (mut worker, _) = host.run_logged();
    alex.wait_until_online(&page, true).await;
    server.stop().await;

    let server = home.start(NAMES, &listen).await;
    let alex = browser(&server);
    done(alex.sign_in("alex", PASSWORD).await).await;
    alex.wait_until_online(&page, true).await;
    // It remembers, so from now on nobody can pretend to be the server without its key.
    let settings = fs::read(host.state.path().join("worker/settings.json")).unwrap();
    let settings: Value = serde_json::from_slice(&settings).unwrap();
    assert_eq!(settings["server"], format!("{}/", server.url));
    assert_eq!(settings["fingerprint"], fingerprint_of(&server).await);
    worker.kill().await.unwrap();

    // Another host here can join with either address.
    let page = add_host(&alex, "Again").await;
    let code = create_code(&alex, &page).await;
    let again = TestHost::new();
    let address = server.url.replace("https", "http");
    assert!(again.join(&address, &code, &[]).await.status.success());
    let (_worker, _) = again.run_logged();
    alex.wait_until_online(&page, true).await;
}

#[tokio::test]
async fn limited_to_this_computer_it_takes_both() {
    let home = Installation::new().await;
    let mut local = home.command(NAMES, "127.0.0.1:0");
    local.env("SWARM_URL", "http://localhost:8080");
    let server = started(local).await;
    let alex = set_up(&server).await;
    // Whoever connected while the network could reach it stays connected.
    assert!(alex.is_signed_in().await);
    let mut here = Browser::new(&server, "");
    here.url = server.url.replace("https", "http");
    done(here.sign_in("alex", PASSWORD).await).await;
    assert!(here.is_signed_in().await);
    let request = "GET /api/status HTTP/1.1\r\nHost: 192.168.1.20\r\nConnection: close\r\n\r\n";
    assert!(plain(&server, request).await.starts_with("HTTP/1.1 421"));

    // Browsers and deploy/start use HTTP/2 here, which has the server's name elsewhere.
    let port = port(&server);
    let ask = async |name: &str, path: &str, more: &[&str]| {
        let curl = Command::new("curl")
            .args(["-sSk", "--http2", "--noproxy", "*", "-o", "/dev/null"])
            .args(["-w", "%{http_version} %{http_code}"])
            .args(["--connect-to", &format!("::127.0.0.1:{port}")])
            .args(more)
            .arg(format!("https://{name}:{port}/api{path}"))
            .output();
        text(&curl.await.unwrap())
    };
    assert_eq!(ask("127.0.0.1", "/status", &[]).await, "2 200");
    assert_eq!(ask("192.168.1.20", "/status", &[]).await, "2 421");
    // Older browsers only say where a change came from in this way.
    let body = json!({ "username": "alex", "password": PASSWORD }).to_string();
    for (origin, answer) in [("127.0.0.1", "2 204"), ("elsewhere.example", "2 403")] {
        let origin = format!("origin: https://{origin}:{port}");
        let json = "content-type: application/json";
        let more = ["-H", &origin, "-H", json, "-d", &body];
        assert_eq!(
            ask("127.0.0.1", "/sign-in", &more).await,
            answer,
            "{origin}"
        );
    }
}

/// If the server or the worker waits to fill its packets, each command takes 40 ms longer.
#[tokio::test]
async fn short_messages_go_out_at_once() {
    for with_certificate in [false, true] {
        let installation = Installation::new().await;
        let mut command = command(&installation.database.url());
        if with_certificate {
            command = installation.command(NAMES, "127.0.0.1:0");
            command.env("SWARM_URL", "http://localhost:8080");
        }
        let server = Server::run(command).await;
        server.wait_for_line("database is ready").await;
        let alex = set_up(&server).await;
        let home = Home::on((installation.database, server, alex), &[]).await;
        home.use_image("alpine:3.20").await;
        let sandbox = home.create("Tests").await;
        home.wait_until(&sandbox, "running").await;
        home.inside(&sandbox, "echo ready").await;

        let mut browsers = vec![("HTTP", browser(&home.server))];
        if with_certificate {
            let mut secure = browser(&home.server);
            secure.url = secure.url.replace("http://127.0.0.1", "https://localhost");
            browsers.push(("HTTPS", secure));
        }
        for (name, riley) in browsers {
            done(riley.sign_in("riley", PASSWORD).await).await;
            let mut times = Vec::new();
            for _ in 0..40 {
                let start = Instant::now();
                let command = Running::start(&riley, &sandbox, "echo").await;
                command.ended().await;
                times.push(start.elapsed());
                sleep(Duration::from_millis(30)).await;
            }
            times.sort();
            // Other programs can slow down some of them, but not all.
            assert!(times[4] < Duration::from_millis(35), "{name}: {times:?}");
        }
    }
}

#[tokio::test]
async fn explains_bad_certificate_settings() {
    let home = Installation::new().await;
    let fails = async |name: &str, value: Option<&str>, reason: &str| {
        let mut command = home.command(NAMES, "127.0.0.1:0");
        match value {
            Some(value) => command.env(name, value),
            None => command.env_remove(name),
        };
        let output = command.output().await.unwrap();
        assert!(!output.status.success());
        assert!(text(&output).contains(reason), "{}", text(&output));
    };
    const KEY: &str = "SWARM_CERTIFICATE_KEY_FILE";
    fails(KEY, None, "--certificate-key-file").await;
    fails(KEY, Some("/nonexistent"), "/nonexistent").await;
    fails("SWARM_CERTIFICATE_NAMES", Some("a b"), "\"a b\"").await;
    home.replace_key("zz");
    fails(
        "SWARM_URL",
        Some("https://swarm.example"),
        "64 hexadecimal digits",
    )
    .await;
}

#[tokio::test]
async fn a_host_follows_its_server_to_another_address_but_no_other_server() {
    let home = Installation::new().await;
    let server = home.start(NAMES, "127.0.0.1:0").await;
    let first = format!("127.0.0.1:{}", port(&server));
    let alex = set_up(&server).await;
    let page = add_host(&alex, "Studio").await;
    let code = create_code(&alex, &page).await;
    let known = fingerprint_of(&server).await;
    let host = TestHost::new();
    let more = ["--fingerprint", &known];
    let joined = host.join(&server.url, &code, &more).await;
    assert!(joined.status.success());
    let (_worker, _log) = host.run_logged();
    alex.wait_until_online(&page, true).await;
    let settings = || fs::read(host.state.path().join("worker/settings.json")).unwrap();
    let before = settings();
    let go_to = async |url: &str| {
        let output = host.command().args(["move", url]).output().await;
        output.unwrap()
    };

    let stranger = Installation::new().await;
    stranger.replace_key("b2");
    let other = stranger.start(NAMES, "127.0.0.1:0").await;
    let refused = go_to(&other.url).await;
    assert!(!refused.status.success());
    assert!(text(&refused).contains("another server answers there"));
    let nowhere = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let nowhere = nowhere.local_addr().unwrap().port();
    let refused = go_to(&format!("https://localhost:{nowhere}")).await;
    assert!(!refused.status.success());
    assert!(text(&refused).contains("nothing was changed"));
    // The worker still knows the old address, and goes back there after an outage.
    assert!(settings() == before);
    server.stop().await;
    let server = home.start(NAMES, &first).await;
    alex.wait_until_online(&page, true).await;
    server.stop().await;

    // On another port, as if it was another computer. The worker keeps running.
    let server = home.start(NAMES, "127.0.0.1:0").await;
    let moved = go_to(&server.url).await;
    assert!(moved.status.success(), "{}", text(&moved));
    let alex = browser(&server);
    done(alex.sign_in("alex", PASSWORD).await).await;
    alex.wait_until_online(&page, true).await;
}

/// The port of the only preview place.
async fn preview_port(server: &Server) -> String {
    let line = server.wait_for_line("previews").await;
    let (_, port) = line.trim().rsplit_once('[').unwrap();
    port.trim_end_matches(']').into()
}

#[tokio::test]
async fn previews_have_an_address_and_a_certificate_of_their_own() {
    let home = Installation::new().await;
    let start = async |names: &str| {
        let mut command = home.command(names, "127.0.0.1:0");
        command.env("SWARM_PREVIEW_PORTS", "0");
        let server = started(command).await;
        let preview = preview_port(&server).await;
        let preview = certificate_at(&server, &format!("127.0.0.1:{preview}")).await;
        let swarm = certificate(&server, "localhost").await;
        (server, swarm, preview)
    };
    let (server, swarm, preview) = start(NAMES).await;
    let fingerprint = fingerprint_of(&server).await;
    // The address as browsers get it: 192.168.1.20, written as IPv6.
    let mapped = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 255, 255, 192, 168, 1, 20];
    let has = |certificate: &[u8]| certificate.windows(16).any(|part| part == mapped);
    assert!(has(&preview) && !has(&swarm));

    let port = preview_port(&server).await;
    let at = async |host: &str| {
        let request = browser(&server).client;
        let request = request.get(format!("https://127.0.0.1:{port}/"));
        let answer = request.header("host", host).send().await.unwrap();
        (answer.status().as_u16(), answer.text().await.unwrap())
    };
    let (status, text) = at(&format!("[::ffff:c0a8:114]:{port}")).await;
    assert_eq!(status, 403);
    assert!(text.contains("This preview is closed"), "{text}");
    for host in ["192.168.1.20", "home-server.local", "[::ffff:c0a8:114]"] {
        // The last one is right, but not on this port.
        let port = if host.starts_with('[') { "1" } else { &port };
        assert_eq!(at(&format!("{host}:{port}")).await.0, 421, "{host}");
    }

    // Browsers end connections like this while a person reads their warning.
    let before = server.log();
    for port in [&port, self::port(&server)] {
        for _ in 0..50 {
            let refuses = reqwest::get(format!("https://127.0.0.1:{port}/")).await;
            assert!(refuses.unwrap_err().is_connect());
        }
    }
    assert_eq!(server.log(), before);
    server.stop().await;

    // A restart changes nothing. Another address only changes the certificate of previews, and
    // the one that people get who open the swarm by its address.
    let (server, again, same) = start(NAMES).await;
    assert!(again == swarm && same == preview);
    server.stop().await;
    let (server, again, moved) = start(&NAMES.replace("1.20", "1.21")).await;
    assert!(again == swarm && moved != preview);
    assert_eq!(fingerprint_of(&server).await, fingerprint);
}
