mod support;

use std::fs;

use support::{PATIENCE, Server, TestDatabase, command, link::Link};
use tokio::time::timeout;

#[tokio::test]
async fn keeps_its_data_after_a_restart() {
    let installation = "SELECT id::text FROM installation";
    let database = TestDatabase::new().await;

    let server = Server::start(&database.url()).await;
    server.wait_for_ready(200).await;
    let first = database.text(installation).await;
    server.stop().await;

    let server = Server::start(&database.url()).await;
    server.wait_for_ready(200).await;
    assert_eq!(database.text(installation).await, first);
    server.stop().await;
}

#[tokio::test]
async fn days_begin_in_the_chosen_time_zone() {
    let database = TestDatabase::new().await;
    for (chosen, used) in [
        (Some("America/New_York"), "America/New_York"),
        // It starts anyway, because only usage needs this.
        (Some("Mars/Olympus_Mons"), "UTC"),
        (Some("Asia/Tokyo"), "Asia/Tokyo"),
        (None, "UTC"),
    ] {
        let mut command = command(&database.url());
        if let Some(chosen) = chosen {
            command.env("SWARM_TIME_ZONE", chosen);
        }
        let server = Server::run(command).await;
        server.wait_for_ready(200).await;
        let zone = "SELECT time_zone FROM installation";
        assert_eq!(database.text(zone).await, used);
        assert_eq!(
            server.log().contains("known time zone"),
            used != chosen.unwrap_or("UTC")
        );
        server.stop().await;
    }
    // A time is split where a day begins, also when the clocks change.
    database
        .run("UPDATE installation SET time_zone = 'America/New_York'")
        .await;
    let split = "SELECT string_agg(day || ' ' || milliseconds / 3600000, ', ' ORDER BY day)
        FROM days_between('2026-03-08 03:00Z', '2026-03-09 05:00Z')";
    assert_eq!(
        database.text(split).await,
        "2026-03-07 2, 2026-03-08 23, 2026-03-09 1"
    );
}

#[tokio::test]
async fn starts_before_its_database_and_recovers_when_it_returns() {
    let database = TestDatabase::new().await;
    let link = Link::new(false).await;

    let server = Server::start(&database.url_through(&link.address)).await;
    server.wait_for_ready(503).await;
    assert_eq!(server.status("/api/status").await, 503);
    link.up.send(true).unwrap();
    server.wait_for_ready(200).await;

    link.up.send(false).unwrap();
    server.wait_for_ready(503).await;
    assert_eq!(server.status("/live").await, 200);
    link.up.send(true).unwrap();
    server.wait_for_ready(200).await;
}

#[tokio::test]
async fn reads_the_database_password_from_a_file() {
    let database = TestDatabase::new().await;
    // The file wins over the wrong password in the URL.
    let url = database.url().replace(":test@", ":wrong@");
    let output = command(&url)
        .env("DATABASE_PASSWORD_FILE", "/nonexistent")
        .output()
        .await
        .unwrap();
    assert!(!output.status.success());

    let file = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(file.path(), "test\n").unwrap();
    let mut with_file = command(&url);
    with_file.env("DATABASE_PASSWORD_FILE", file.path());
    Server::run(with_file).await.wait_for_ready(200).await;
}

#[tokio::test]
async fn explains_bad_settings_without_showing_secrets() {
    const GOOD: &str = "postgres://a:SECRET@host/db";
    for (name, value, reason) in [
        ("DATABASE_URL", "", "DATABASE_URL"),
        ("DATABASE_URL", "mysql://a:SECRET@host/db", "DATABASE_URL"),
        (
            "DATABASE_URL",
            "postgres://a:SECRET@host:port/db",
            "DATABASE_URL",
        ),
        (
            "DATABASE_URL",
            "postgres://a@host/db?passwrd=SECRET",
            "parameters",
        ),
        ("SWARM_LISTEN", "nowhere", "--listen"),
        ("SWARM_URL", "http://swarm.example", "use https://"),
        ("SWARM_URL", "https://swarm.example/path", "leave out"),
    ] {
        let output = timeout(PATIENCE, command(GOOD).env(name, value).output())
            .await
            .unwrap()
            .unwrap();
        let text = String::from_utf8([output.stdout, output.stderr].concat()).unwrap();
        assert!(!output.status.success(), "{value} should be rejected");
        assert!(text.contains(reason), "no reason given: {text}");
        assert!(!text.contains("SECRET"), "secret shown: {text}");
    }
}

#[tokio::test]
async fn refuses_a_name_for_previews_that_isnt_separate() {
    let url = "https://swarm.example.com";
    let own = ("SWARM_CERTIFICATE_NAMES", "swarm.example.com");
    let ports = ("SWARM_PREVIEW_PORTS", "28080,28081");
    for (name, url, more, reason) in [
        ("preview.example.com", url, ports, "same site, example.com."),
        ("preview.swarm.example.com", url, ports, "same site"),
        ("example.com", url, ports, "same site"),
        ("SWARM.example.com.", url, ports, "same site"),
        (
            "preview.tail1234.ts.net",
            "https://swarm.tail1234.ts.net",
            ports,
            "same site, tail1234.ts.net.",
        ),
        (
            "https://preview.example.net",
            url,
            ports,
            "without https://",
        ),
        ("preview.example.net:28080", url, ports, "without https://"),
        ("192.168.1.20", url, ports, "isn't a name"),
        ("not a name", url, ports, "isn't a name"),
        (
            "preview.example.net",
            "https://192.168.1.20",
            ports,
            "SWARM_URL",
        ),
        (
            "preview.example.net",
            "http://localhost:8080",
            ports,
            "HTTPS",
        ),
        ("preview.example.net", url, own, "certificate"),
        (
            "preview.example.net",
            url,
            ("A", "b"),
            "SWARM_PREVIEW_PORTS",
        ),
    ] {
        let mut command = command("postgres://a@127.0.0.1:1/db");
        command
            .env("SWARM_PREVIEW_NAME", name)
            .env("SWARM_URL", url);
        command.env(more.0, more.1);
        if more == own {
            command.env("SWARM_CERTIFICATE_KEY_FILE", "/dev/null");
        }
        let output = timeout(PATIENCE, command.output()).await.unwrap().unwrap();
        let text = String::from_utf8([output.stdout, output.stderr].concat()).unwrap();
        assert!(!output.status.success(), "{name} should be refused");
        assert!(text.contains(reason), "{name}: {text}");
    }
}

#[tokio::test]
async fn previews_at_a_name_need_a_certificate_for_it() {
    let folder = tempfile::tempdir().unwrap();
    let path = |name: &str| folder.path().join(name);
    let database = TestDatabase::new().await;
    let start = |names: &[&str]| {
        let names: Vec<_> = names.iter().map(|name| (*name).to_owned()).collect();
        let made = rcgen::generate_simple_self_signed(names).unwrap();
        fs::write(path("cert.pem"), made.cert.pem()).unwrap();
        fs::write(path("key.pem"), made.signing_key.serialize_pem()).unwrap();
        let mut command = command(&database.url());
        command
            .env("SWARM_URL", "https://swarm.example.com")
            .env("SWARM_PREVIEW_NAME", "Previews.example.net")
            .env("SWARM_PREVIEW_PORTS", "0,0")
            .env("SWARM_TLS_CERT", path("cert.pem"))
            .env("SWARM_TLS_KEY", path("key.pem"));
        command
    };
    for names in [
        &["swarm.example.com"][..],
        &["swarm.example.com", "*.example.net", "example.net"],
    ] {
        let mut command = start(names);
        if names.len() > 1 {
            // A wildcard only stands for one part of a name.
            command.env("SWARM_PREVIEW_NAME", "a.previews.example.net");
        }
        let output = timeout(PATIENCE, command.output()).await.unwrap().unwrap();
        let text = String::from_utf8([output.stdout, output.stderr].concat()).unwrap();
        assert!(!output.status.success());
        assert!(
            text.contains("isn't for") && text.contains("Get one for both names"),
            "{text}"
        );
    }
    for names in [
        ["swarm.example.com", "previews.example.net"],
        ["swarm.example.com", "*.example.net"],
    ] {
        let server = Server::run(start(&names)).await;
        server.wait_for_line("database is ready").await;
        assert!(server.log().contains("previews"));
        server.stop().await;
    }
}
