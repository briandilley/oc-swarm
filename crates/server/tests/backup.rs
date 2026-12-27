//! Backing up, with the scripts in `deploy/` and a real PostgreSQL.

mod support;

use std::{fs, os::unix::fs::PermissionsExt, process::Command};

use serde_json::json;
use support::{browser::add, installation::Installation, worker::add_host};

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
        tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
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
    let docker = home.path("bin/docker");
    let real = fs::read_link(&docker).unwrap();
    fs::remove_file(&docker).unwrap();
    let cut = format!(
        "#!/bin/sh\ncase \"$*\" in *pg_dump*) \"{0}\" \"$@\" | head -c 9000 ;; *) exec \"{0}\" \"$@\" ;; esac\n",
        real.display()
    );
    fs::write(&docker, cut).unwrap();
    fs::set_permissions(&docker, fs::Permissions::from_mode(0o755)).unwrap();
    refuses(&["backups"], "damaged").await;
    fs::remove_file(&docker).unwrap();
    std::os::unix::fs::symlink(real, &docker).unwrap();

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
