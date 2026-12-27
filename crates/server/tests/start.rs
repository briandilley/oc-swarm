mod support;

use support::{PATIENCE, Server, TestDatabase, command, postgres};
use tokio::{
    io::copy_bidirectional,
    net::{TcpListener, TcpStream},
    sync::watch,
    time::timeout,
};

/// Forwards connections to PostgreSQL until the test cuts them.
struct Link {
    address: String,
    up: watch::Sender<bool>,
}

impl Link {
    async fn new(up: bool) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let (up, state) = watch::channel(up);
        tokio::spawn(async move {
            loop {
                let (mut client, _) = listener.accept().await.unwrap();
                let mut state = state.clone();
                tokio::spawn(async move {
                    if !*state.borrow() {
                        return;
                    }
                    let mut server = TcpStream::connect(postgres()).await.unwrap();
                    tokio::select! {
                        _ = copy_bidirectional(&mut client, &mut server) => {}
                        _ = state.wait_for(|up| !up) => {}
                    }
                });
            }
        });
        Self { address, up }
    }
}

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
