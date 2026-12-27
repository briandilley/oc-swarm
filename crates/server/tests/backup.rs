//! Backing up and upgrading, with the scripts in `deploy/` and a real PostgreSQL.

mod support;

use std::{fs, os::unix::fs::PermissionsExt, process::Command, time::Duration};

use serde_json::json;
use support::{
    browser::{Browser, add},
    installation::Installation,
    worker::add_host,
};
use tokio::time::sleep;

const KEY: &str = "sk-ant-SECRET-0123456789";

/// What a backup has, by the names of its parts.
fn part(backup: &std::path::Path, name: &str) -> Vec<u8> {
    let mut tar = Command::new("tar");
    let read = tar.arg("-xOf").arg(backup).arg(name).output().unwrap();
    assert!(read.status.success(), "{read:?}");
    read.stdout
}

#[tokio::test]
async fn a_backup_is_private_checked_and_doesnt_have_the_key() {
    let (home, alex) = Installation::with_alex().await;
    add_host(&alex, "Tower").await;
    let new = json!({ "name": "Work", "provider": "anthropic", "address": "", "key": KEY });
    add(&alex, "/ai-connections", new).await;
    home.write("deploy/.env", "SWARM_BACKUPS_TO_KEEP=2\n");

    let made = home.run("backup", &["backups"]).await;
    assert!(made.worked, "{}", made.text);
    let backups = home.backups();
    assert_eq!(backups.len(), 1, "{backups:?}");
    let mode = fs::metadata(&backups[0]).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    assert_eq!(part(&backups[0], "settings"), b"SWARM_BACKUPS_TO_KEEP=2\n");

    // It says what is sensitive, what isn't in there and which key to keep.
    let manifest = String::from_utf8(part(&backups[0], "manifest")).unwrap();
    let number = manifest
        .lines()
        .find_map(|line| line.strip_prefix("encryption-key="));
    let number = number.unwrap();
    for words in [
        number,
        "conversations",
        "passwords",
        ".env",
        "files in sandboxes",
        "Claude",
    ] {
        assert!(made.text.contains(words), "no {words} in {}", made.text);
    }

    // Neither key is in it, and neither is what they protect.
    let secret = home.read("deploy/secrets/encryption-key");
    let certificate = home.read("deploy/secrets/certificate-key");
    let all = fs::read(&backups[0]).unwrap();
    let has = |all: &[u8], text: &str| all.windows(text.len()).any(|part| part == text.as_bytes());
    assert!(!has(&all, &secret) && !has(&all, &certificate));
    home.write("dump", "");
    fs::write(home.path("dump"), part(&backups[0], "database")).unwrap();
    let readable = home.plain(&home.path("dump")).await;
    assert!(has(&readable, "Tower") && has(&readable, "Work"));
    assert!(!has(&readable, KEY));
    assert!(!made.text.contains(&secret));
    let shown = home.run("backup", &["--show-key"]).await;
    assert!(shown.text.contains(&secret) && shown.text.contains(number));

    // Only the newest stay, and nothing else goes.
    home.write("backups/holiday.jpg", "beach");
    for _ in 0..2 {
        sleep(Duration::from_millis(1100)).await;
        let made = home.run("backup", &["backups"]).await;
        assert!(made.worked, "{}", made.text);
    }
    let left = home.backups();
    assert_eq!(left.len(), 3, "{left:?}");
    assert!(!left.contains(&backups[0]) && left[0].ends_with("holiday.jpg"));
}

#[tokio::test]
async fn a_backup_that_goes_wrong_leaves_nothing_and_keeps_the_old_ones() {
    let (home, _alex) = Installation::with_alex().await;
    let settings = [("SWARM_BACKUPS_TO_KEEP", "1")];
    assert!(
        home.run_with("backup", &["backups"], &settings)
            .await
            .worked
    );
    let good = home.backups();

    let refuses = async |arguments: &[&str], reason: &str| {
        let ended = home.run_with("backup", arguments, &settings).await;
        assert!(
            !ended.worked && ended.text.contains(reason),
            "{}",
            ended.text
        );
        assert_eq!(home.backups(), good);
    };
    refuses(&[], "Say where").await;
    refuses(&["deploy/secrets/../backups"], "outside of deploy").await;
    // Half of the database, as if the disk was full.
    home.break_docker("case \"$*\" in *pg_dump*) \"$real\" \"$@\" | head -c 9000; exit ;; esac");
    refuses(&["backups"], "damaged").await;
    home.break_docker("");

    let key = home.path("deploy/secrets/encryption-key");
    fs::copy(&key, home.path("backups/key.txt")).unwrap();
    let ended = home.run("backup", &["backups"]).await;
    assert!(
        !ended.worked && ended.text.contains("AI keys"),
        "{}",
        ended.text
    );
    fs::remove_file(home.path("backups/key.txt")).unwrap();
    // It would claim to need a key that doesn't fit.
    fs::write(key, "ab".repeat(32)).unwrap();
    refuses(&["backups"], "original key").await;
}

#[tokio::test]
async fn an_upgrade_keeps_everything_and_makes_a_backup_first() {
    let (home, alex) = Installation::with_alex().await;
    add_host(&alex, "Tower").await;
    let old = home.runs();
    home.next_version("sql 'CREATE TABLE from_the_next_version ()'");
    let upgraded = home.run("upgrade", &["backups"]).await;
    assert!(upgraded.worked, "{}", upgraded.text);
    assert_ne!(home.runs(), old);
    assert_eq!(home.backups().len(), 1);
    // Alex is still signed in.
    assert_eq!(home.names_of_hosts(&alex).await, ["Tower"]);
    let tables = "SELECT count(*) FROM pg_tables WHERE tablename = 'from_the_next_version'";
    assert_eq!(home.sql("swarm", tables).await, "1");
    let databases = "SELECT string_agg(datname, ' ') FROM pg_database WHERE datname LIKE 'swarm%'";
    assert_eq!(home.sql("postgres", databases).await, "swarm");
    assert_eq!(
        home.read("stand-in/images/oc-swarm-server:before-upgrade"),
        old
    );
}

#[tokio::test]
async fn a_failed_upgrade_goes_back_to_the_version_from_before() {
    let (home, alex) = Installation::with_alex().await;
    add_host(&alex, "Tower").await;
    let old = home.runs();

    // Without room for a copy, it doesn't even stop the server.
    let process = home.read("stand-in/process");
    home.write(
        "stand-in/df",
        "Filesystem 1024-blocks Used Available\n/dev/x 9 9 2048 9% /\n",
    );
    let full = home.run("upgrade", &["backups"]).await;
    assert!(
        !full.worked && full.text.contains("there are 2 MB"),
        "{}",
        full.text
    );
    assert_eq!(home.read("stand-in/process"), process);
    fs::remove_file(home.path("stand-in/df")).unwrap();

    // Some of the changes work, and then one doesn't.
    home.next_version("sql 'DROP TABLE hosts CASCADE'; sql 'nonsense'");
    let failed = home.run("upgrade", &["backups"]).await;
    assert!(!failed.worked, "{}", failed.text);
    assert!(
        failed.text.contains("version from before runs again"),
        "{}",
        failed.text
    );
    assert_eq!(home.runs(), old);
    assert_eq!(home.names_of_hosts(&alex).await, ["Tower"]);
    let databases = "SELECT string_agg(datname, ' ') FROM pg_database WHERE datname LIKE 'swarm%'";
    assert_eq!(home.sql("postgres", databases).await, "swarm");

    // Once that is fixed, the same command works.
    home.next_version("sql 'CREATE TABLE from_the_next_version ()'");
    let upgraded = home.run("upgrade", &["backups"]).await;
    assert!(upgraded.worked, "{}", upgraded.text);
    assert_eq!(home.names_of_hosts(&alex).await, ["Tower"]);
}

#[tokio::test]
async fn going_back_never_takes_what_an_interrupted_upgrade_left() {
    let (home, alex) = Installation::with_alex().await;
    // Once there, a power cut ended an upgrade right before it deleted this.
    home.sql("postgres", "CREATE DATABASE swarm_old TEMPLATE template0")
        .await;
    add_host(&alex, "Tower").await;
    // This one fails before it has a copy of its own, and after the server has stopped.
    home.break_docker("case \"$*\" in *' stop server') \"$real\" \"$@\"; exit 1 ;; esac");
    let failed = home.run("upgrade", &["backups"]).await;
    assert!(!failed.worked, "{}", failed.text);
    assert!(
        failed.text.contains("version from before runs again"),
        "{}",
        failed.text
    );
    assert_eq!(home.names_of_hosts(&alex).await, ["Tower"]);

    home.break_docker("");
    let upgraded = home.run("upgrade", &["backups"]).await;
    assert!(upgraded.worked, "{}", upgraded.text);
    assert_eq!(home.names_of_hosts(&alex).await, ["Tower"]);
}

/// Lets nothing put the database from before back.
const NO_WAY_BACK: &str = "case \"$*\" in *'DATABASE swarm_old RENAME'*) exit 1 ;; esac";

#[tokio::test]
async fn an_upgrade_that_cant_go_back_says_where_everything_is() {
    let (home, alex) = Installation::with_alex().await;
    add_host(&alex, "Tower").await;
    let old = home.runs();
    home.next_version("sql 'CREATE TABLE from_the_next_version ()'");
    // The new version doesn't start.
    home.break_docker(&format!(
        "{NO_WAY_BACK}\ncase \"$*\" in *' up -d') exit 1 ;; esac"
    ));
    let failed = home.run("upgrade", &["backups"]).await;
    assert!(!failed.worked, "{}", failed.text);
    let backups = home.path("backups");
    for words in [
        "can't be put back",
        "./deploy/start",
        backups.to_str().unwrap(),
    ] {
        assert!(failed.text.contains(words), "no {words} in {}", failed.text);
    }
    assert!(!failed.text.contains("runs again"), "{}", failed.text);
    assert_eq!(home.backups().len(), 1);

    home.break_docker("");
    let started = home.run("start", &[]).await;
    assert!(started.worked, "{}", started.text);
    assert_eq!(home.runs(), old);
    assert_eq!(home.names_of_hosts(&alex).await, ["Tower"]);
}

const UPDATED: &str = "sql 'CREATE TABLE IF NOT EXISTS from_the_next_version ()'";

/// Checks that the server runs, and Alex is still signed in.
async fn has_everything(home: &Installation, alex: &Browser, after: &str) {
    let ready = alex.client.get(format!("{}/ready", home.url)).send().await;
    assert!(
        ready.is_ok_and(|ready| ready.status().is_success()),
        "{after}"
    );
    assert_eq!(home.names_of_hosts(alex).await, ["Tower"], "{after}");
}

#[tokio::test]
async fn an_upgrade_survives_a_power_cut_at_every_step() {
    let (home, alex) = Installation::with_alex().await;
    add_host(&alex, "Tower").await;
    home.next_version(UPDATED);
    let old = home.runs();
    let mut calls = 1;
    'all: loop {
        for next in ["start", "upgrade"] {
            // As it was before.
            home.use_version(&old);
            assert!(home.run("start", &[]).await.worked);
            home.cut_power(" stop server", calls);
            let ended = home.run("upgrade", &["backups"]).await;
            home.break_docker("");
            if ended.worked {
                break 'all;
            }
            if next == "upgrade" {
                // Backups have the second in their name.
                sleep(Duration::from_millis(1100)).await;
            }
            let again = home
                .run(next, &["backups"][..usize::from(next == "upgrade")])
                .await;
            let after = format!("{next} after {calls}: {}{}", ended.text, again.text);
            assert!(again.worked, "{after}");
            has_everything(&home, &alex, &after).await;
        }
        calls += 1;
    }
    assert!(calls > 6, "only {calls} steps");
    has_everything(&home, &alex, "the end").await;
}

#[tokio::test]
async fn going_back_survives_a_power_cut_at_every_step() {
    let (home, alex) = Installation::with_alex().await;
    add_host(&alex, "Tower").await;
    home.next_version(UPDATED);
    let old = home.runs();
    let never = "[ \"$(cat \"$STAND_IN/images/oc-swarm-server:local\")\" != \"$(cat \"$STAND_IN/next\")\" ]";
    for calls in 1.. {
        home.use_version(&old);
        assert!(home.run("start", &[]).await.worked);
        // The new version never starts, and then the power goes while this goes back.
        home.cut_power(" up -d", calls);
        home.also_break_docker(&format!(
            "case \"$*\" in *' up -d') {never} || exit 1 ;; esac"
        ));
        let ended = home.run("upgrade", &["backups"]).await;
        home.break_docker("");
        assert!(!ended.worked, "{}", ended.text);
        if ended.text.contains("runs again") {
            assert!(calls > 5, "only {calls} steps");
            has_everything(&home, &alex, "the end").await;
            return;
        }
        let again = home.run("start", &[]).await;
        let after = format!("start after {calls}: {}{}", ended.text, again.text);
        assert!(again.worked, "{after}");
        has_everything(&home, &alex, &after).await;
    }
}

#[tokio::test]
async fn the_first_upgrade_makes_a_backup_of_a_version_that_cant() {
    let (home, alex) = Installation::with_alex().await;
    add_host(&alex, "Tower").await;
    home.use_first_version();
    assert!(home.run("start", &[]).await.worked);
    let first = home.runs();
    let alone = home.run("backup", &["backups"]).await;
    assert!(
        !alone.worked && alone.text.contains("./deploy/upgrade makes a backup"),
        "{}",
        alone.text
    );
    assert_eq!(home.backups().len(), 0);

    let upgraded = home.run("upgrade", &["backups"]).await;
    assert!(upgraded.worked, "{}", upgraded.text);
    assert_ne!(home.runs(), first);
    has_everything(&home, &alex, "upgrade").await;
}

#[tokio::test]
async fn an_older_server_doesnt_touch_a_newer_database() {
    let database = support::TestDatabase::new().await;
    let server = support::Server::start(&database.url()).await;
    server.wait_for_ready(200).await;
    server.stop().await;
    database
        .run("INSERT INTO _sqlx_migrations VALUES (9999, 'later', now(), true, '', 1)")
        .await;
    for task in [&[][..], &["migrate"]] {
        let mut older = support::command(&database.url());
        let ended = tokio::time::timeout(support::PATIENCE, older.args(task).output());
        let ended = ended.await.expect("it keeps trying").unwrap();
        let text = String::from_utf8([ended.stdout, ended.stderr].concat()).unwrap();
        assert!(
            !ended.status.success() && text.contains("newer version"),
            "{text}"
        );
    }
}
