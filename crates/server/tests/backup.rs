//! Backing up, restoring and upgrading, with the scripts in `deploy/` and a real PostgreSQL.

mod support;

use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    process::Command,
    time::{Duration, Instant},
};

use serde_json::json;
use sha2::{Digest, Sha256};
use support::{
    browser::{Browser, PASSWORD, add, choice, done, sent_file},
    files_inside,
    home::docker,
    installation::{Container, Ended, Installation},
    keeper::Keeper,
    passkey::Passkey,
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

const PREVIEWS: &str = "28080\n28081\n28082\n28083\n28084\n28085\n28086\n28087\n";

#[tokio::test]
async fn an_upgrade_opens_the_ports_for_previews_or_changes_nothing() {
    let (home, alex) = Installation::with_alex().await;
    add_host(&alex, "Tower").await;
    assert_eq!(home.read("stand-in/ports"), PREVIEWS);
    // Its own ports are no problem.
    let started = home.run("start", &[]).await;
    assert!(started.worked, "{}", started.text);

    // As if that was a version from before previews, and something else has one of the ports.
    home.write("stand-in/ports", "");
    home.write("stand-in/taken", "28083");
    let process = home.read("stand-in/process");
    home.next_version(UPDATED);
    for (script, arguments) in [("upgrade", &["backups"][..]), ("start", &[])] {
        let refused = home.run(script, arguments).await;
        assert!(!refused.worked, "{}", refused.text);
        for words in ["Port 28083 is taken", "SWARM_PREVIEW_PORT=29080"] {
            assert!(refused.text.contains(words), "{}", refused.text);
        }
        assert_eq!(home.read("stand-in/process"), process, "{script}");
        assert!(!home.path("stand-in/images/oc-swarm-server:new").exists());
        has_everything(&home, &alex, script).await;
    }
    assert!(home.backups().is_empty());

    fs::remove_file(home.path("stand-in/taken")).unwrap();
    let upgraded = home.run("upgrade", &["backups"]).await;
    assert!(upgraded.worked, "{}", upgraded.text);
    assert_eq!(home.read("stand-in/ports"), PREVIEWS);
    assert_eq!(alex.json("/previews").await["available"], true);
    has_everything(&home, &alex, "the upgrade").await;
}

/// The real server decides, and the version from before knows nothing about names.
#[tokio::test]
async fn an_upgrade_brings_previews_to_a_name_or_changes_nothing() {
    let home = Installation::new().await;
    let old = home.path("before-names");
    let server = env!("CARGO_BIN_EXE_swarm-server");
    let program = format!(
        "#!/bin/sh\n[ \"${{1-}}\" != check-settings ] || {{\n\
         echo \"error: unrecognized subcommand 'check-settings'\" >&2; exit 2; }}\n\
         [ -z \"${{SWARM_PREVIEW_NAME-}}${{SWARM_PREVIEW_PORTS-}}\" ] || exit 1\nexec {server} \"$@\"\n"
    );
    fs::write(&old, program).unwrap();
    fs::set_permissions(&old, fs::Permissions::from_mode(0o755)).unwrap();
    home.use_version(old.to_str().unwrap());
    let set = |name: &str| {
        let settings = format!("SWARM_URL=https://swarm.example.com\nSWARM_PREVIEW_NAME={name}\n");
        home.write("deploy/.env", &settings);
    };
    set("previews.example.com");
    let started = home.run("start", &[]).await;
    assert!(started.worked, "{}", started.text);
    assert!(started.text.contains("doesn't know SWARM_PREVIEW_NAME yet"));
    let (runs, process) = (home.runs(), home.read("stand-in/process"));

    let refused = home.run("upgrade", &["backups"]).await;
    assert!(!refused.worked);
    for words in [
        "same site, example.com",
        "Nothing was changed, and the server still runs",
    ] {
        assert!(refused.text.contains(words), "{}", refused.text);
    }
    assert_eq!(home.read("stand-in/process"), process);
    assert!(home.backups().is_empty());

    // The name is fine now, but the upgrade isn't. The version from before still starts.
    set("previews.example.net");
    home.next_version("exit 1");
    let failed = home.run("upgrade", &["backups"]).await;
    assert!(
        !failed.worked && failed.text.contains("version from before runs again"),
        "{}",
        failed.text
    );
    assert_eq!(home.runs(), runs);

    home.next_version("");
    let upgraded = home.run("upgrade", &["backups"]).await;
    assert!(upgraded.worked, "{}", upgraded.text);
    assert!(!upgraded.text.contains("doesn't know"), "{}", upgraded.text);
    let asked = reqwest::Client::new().get(&home.url);
    let asked = asked.header("host", "previews.example.net:28080");
    let answer = asked.send().await.unwrap().text().await.unwrap();
    assert!(answer.contains("preview is closed"), "{answer}");

    // A typing mistake later doesn't stop it either.
    let process = home.read("stand-in/process");
    set("swarm.example.com");
    let refused = home.run("start", &[]).await;
    assert!(!refused.worked && refused.text.contains("under another domain"));
    assert_eq!(home.read("stand-in/process"), process);
}

/// The container and the server know each other's version, so they always change together.
#[tokio::test]
async fn phones_come_by_themselves_and_go_along_with_upgrades_and_restores() {
    let home = Installation::new().await;
    let set = |more: &str| {
        let settings = format!("SWARM_URL=https://swarm.example\n{more}\n");
        home.write("deploy/.env", &settings);
    };
    let offers = async |home: &Installation| {
        let status = reqwest::get(format!("{}/api/status", home.url)).await;
        let status: serde_json::Value = status.unwrap().json().await.unwrap();
        status["phones"] == true
    };
    let start = async || {
        let started = home.run("start", &[]).await;
        assert!(started.worked, "{}", started.text);
        started.text
    };
    let add = "open https://swarm.example/phones/add";
    let image = "stand-in/images/oc-swarm-server-phones:local";
    set("SWARM_PHONES=off");
    assert!(!start().await.contains("phone"));
    assert!(!offers(&home).await && !home.path(image).exists());

    // An upgrade from before phones that fails brings the server back without them.
    set("");
    home.next_version("exit 1");
    let failed = home.run("upgrade", &["backups"]).await;
    assert!(!failed.worked && failed.text.contains("version from before runs again"));
    assert!(!offers(&home).await && !home.path(image).exists());

    // Docker can't start their container, and everyone else notices nothing.
    home.write("stand-in/no-phones", "");
    let text = start().await;
    assert!(text.contains("Everything else works") && !text.contains(add));
    fs::remove_file(home.path("stand-in/no-phones")).unwrap();
    let keeper = Keeper::start();
    symlink(keeper.socket(), home.path("stand-in/phones.sock")).unwrap();
    let new = "New: phones can connect now";
    let text = start().await;
    assert!(text.contains(add) && text.contains(new), "{text}");
    assert!(offers(&home).await);

    // A problem that passes takes nothing away from them, and choosing them changes nothing.
    fs::remove_file(home.path(image)).unwrap();
    home.write("stand-in/no-phones-part", "");
    let text = start().await;
    assert!(text.contains("the part for them isn't here"), "{text}");
    assert!(!offers(&home).await && home.path("stand-in/phones").exists());
    fs::remove_file(home.path("stand-in/no-phones-part")).unwrap();
    for more in ["", "SWARM_PHONES=on", ""] {
        set(more);
        let text = start().await;
        assert!(text.contains(add) && !text.contains(new), "{text}");
        assert!(offers(&home).await);
    }
    // The part came from the version that failed. This one has a name of its own, to tell it from the next.
    let first = home.program("first", "");
    home.write("stand-in/next", &first);
    let upgraded = home.run("upgrade", &["backups"]).await;
    assert!(upgraded.worked, "{}", upgraded.text);

    let old = home.runs();
    assert_eq!(home.read("stand-in/phones"), old);
    home.next_version("exit 1");
    let failed = home.run("upgrade", &["backups"]).await;
    assert!(!failed.worked && failed.text.contains("version from before runs again"));
    assert_eq!([home.runs(), home.read("stand-in/phones")], [&*old, &*old]);
    assert!(offers(&home).await);
    home.next_version("");
    let upgraded = home.run("upgrade", &["backups"]).await;
    assert!(
        upgraded.worked && upgraded.text.contains(add),
        "{}",
        upgraded.text
    );
    let new = home.runs();
    assert_ne!(new, old);
    assert_eq!(home.read("stand-in/phones"), new);
    let left = "stand-in/images/oc-swarm-server-phones:new";
    assert!(!home.path(left).exists());
    let before = "stand-in/images/oc-swarm-server-phones:before-upgrade";
    assert_eq!(home.read(before), old);

    // On an empty computer, they come with the server.
    let other = Installation::new().await;
    symlink(keeper.socket(), other.path("stand-in/phones.sock")).unwrap();
    other.type_in(&home.read("deploy/secrets/encryption-key"));
    let backup = home.backups().pop().unwrap();
    let restored = other.run("restore", &[backup.to_str().unwrap()]).await;
    assert!(
        restored.worked && restored.text.contains(add),
        "{}",
        restored.text
    );
    assert_eq!(other.read("stand-in/phones"), other.runs());
    assert!(offers(&other).await);

    set("SWARM_PHONES=off");
    assert!(!start().await.contains("phone"));
    assert!(!offers(&home).await);
    assert!(!home.path("stand-in/phones").exists() && !home.path(image).exists());
    assert!(!home.path(before).exists());
}

/// The server only gives work to those of its own version.
#[tokio::test]
async fn what_is_beside_the_server_goes_along_with_upgrades_and_restores() {
    let home = Installation::new().await;
    let start = async |home: &Installation| {
        let started = home.run("start", &[]).await;
        assert!(started.worked, "{}", started.text);
        started.text
    };
    for (one, note) in [
        ("builder", "Nobody can try other versions"),
        ("github", "Nobody can connect GitHub with a code"),
    ] {
        let missing = format!("stand-in/no-{one}");
        home.write(&missing, "");
        assert!(start(&home).await.contains(note));
        fs::remove_file(home.path(&missing)).unwrap();
        assert!(!start(&home).await.contains(note));
    }
    let old = home.runs();
    let runs = |home: &Installation| {
        let beside = |one: &str| home.read(&format!("stand-in/{one}"));
        [home.runs(), beside("builder"), beside("github")]
    };
    assert_eq!(runs(&home), [&*old; 3]);

    home.next_version("exit 1");
    let failed = home.run("upgrade", &["backups"]).await;
    assert!(!failed.worked && failed.text.contains("version from before runs again"));
    assert_eq!(runs(&home), [&*old; 3]);

    home.next_version("");
    let upgraded = home.run("upgrade", &["backups"]).await;
    assert!(upgraded.worked, "{}", upgraded.text);
    let new = home.runs();
    assert_ne!(new, old);
    assert_eq!(runs(&home), [&*new; 3]);
    let image = |version: &str| format!("stand-in/images/oc-swarm-server-builder:{version}");
    assert!(!home.path(&image("new")).exists());
    assert_eq!(home.read(&image("before-upgrade")), old);

    let other = Installation::new().await;
    other.type_in(&home.read("deploy/secrets/encryption-key"));
    let backup = home.backups().pop().unwrap();
    let restored = other.run("restore", &[backup.to_str().unwrap()]).await;
    assert!(restored.worked, "{}", restored.text);
    assert_eq!(runs(&other), [other.runs(), other.runs(), other.runs()]);
}

#[tokio::test]
async fn a_restore_opens_the_ports_for_previews_or_says_which_is_taken() {
    let (home, backup) = backed_up().await;
    // In place of a server from before previews.
    home.write("stand-in/ports", "");
    home.write("stand-in/taken", "28087");
    let process = home.read("stand-in/process");
    let refused = home.run("restore", &["--replace", &backup]).await;
    assert!(!refused.worked, "{}", refused.text);
    for words in ["Port 28087 is taken", "Nothing was restored"] {
        assert!(refused.text.contains(words), "{}", refused.text);
    }
    assert_eq!(home.read("stand-in/process"), process);
    let alex = home.sign_in("alex").await;
    assert_eq!(home.names_of_hosts(&alex).await, ["Later", "Tower"]);

    // On an empty computer, its settings come first. Then they can be corrected.
    let new = Installation::new().await;
    new.write("stand-in/taken", "28087");
    new.type_in(&home.read("deploy/secrets/encryption-key"));
    let restored = new.run("restore", &[&backup]).await;
    assert!(!restored.worked, "{}", restored.text);
    for words in ["Port 28087 is taken", "is restored, but", "./deploy/start"] {
        assert!(restored.text.contains(words), "{}", restored.text);
    }
    let settings = new.read("deploy/.env") + "SWARM_PREVIEW_PORT=29080\n";
    new.write("deploy/.env", &settings);
    let started = new.run("start", &[]).await;
    assert!(started.worked, "{}", started.text);
    assert!(new.read("stand-in/ports").starts_with("29080\n"));
    let alex = new.sign_in("alex").await;
    assert_eq!(new.names_of_hosts(&alex).await, ["Tower"]);
    assert_eq!(alex.json("/status").await["closed"], true);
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

/// Servers from before kept files that wait in the database. Moving them must lose none, also if the
/// new version only fails after that.
#[tokio::test]
async fn an_upgrade_moves_files_that_wait_and_going_back_loses_none() {
    let (home, alex) = Installation::with_alex().await;
    sent_file(&alex, "notes", vec![7; 3000]).await;
    let folder = home.path("stand-in/waiting-files");
    let all = || {
        let files = fs::read_dir(&folder)
            .unwrap()
            .map(|file| file.unwrap().path());
        let files = files.map(|path| (fs::read(&path).unwrap(), path));
        files.collect::<Vec<_>>()
    };
    let kept = all();
    assert_eq!(kept.len(), 1);
    let inside = async || {
        for sql in files_inside(&folder) {
            home.sql("swarm", &sql).await;
        }
    };

    // This one moves the file, loses it and ends. Nobody finds it at the right port.
    inside().await;
    let server = env!("CARGO_BIN_EXE_swarm-server");
    let ends = format!(
        "#!/bin/sh\n[ $# = 0 ] || exec {server} \"$@\"\nSWARM_LISTEN=127.0.0.1:0 {server} &\n\
         until {} -c 'SELECT count(*) FROM prompt_file_parts' |\n\
         grep -qx 0; do sleep 0.1; done\nkill -9 $!\nrm \"$SWARM_WAITING_FILES\"/*-*\ntouch {}\nexit 1\n",
        home.psql(),
        home.path("moved").display(),
    );
    home.write("ends", &ends);
    let executable = fs::Permissions::from_mode(0o755);
    fs::set_permissions(home.path("ends"), executable).unwrap();
    home.write("stand-in/next", home.path("ends").to_str().unwrap());
    let failed = home.run("upgrade", &["backups"]).await;
    assert!(
        !failed.worked && failed.text.contains("version from before runs again"),
        "{}",
        failed.text
    );
    assert!(home.path("moved").exists(), "{}", failed.text);
    assert!(all() == kept);

    inside().await;
    home.next_version("");
    sleep(Duration::from_millis(1100)).await;
    let upgraded = home.run("upgrade", &["backups"]).await;
    assert!(upgraded.worked, "{}", upgraded.text);
    assert!(all() == kept);
    let left = "SELECT count(*) FROM prompt_file_parts";
    assert_eq!(home.sql("swarm", left).await, "0");

    // From now on, a backup doesn't grow with them, and says so.
    sent_file(&alex, "large", vec![7; 5 << 20]).await;
    sleep(Duration::from_millis(1100)).await;
    let made = home.run("backup", &["backups"]).await;
    let wait = "files of prompts that still wait";
    assert!(made.worked && made.text.contains(wait), "{}", made.text);
    let size = fs::metadata(home.backups().last().unwrap()).unwrap().len();
    assert!(size < 2 << 20, "{size}");
}

/// It changes the database, does everything else that a script asks for, and ends whenever it should run.
#[tokio::test]
async fn a_version_that_ends_at_once_is_gone_before_hosts_stop_their_work() {
    let (home, alex) = Installation::with_alex().await;
    add_host(&alex, "Tower").await;
    let old = home.runs();
    let server = env!("CARGO_BIN_EXE_swarm-server");
    let never = format!(
        "#!/bin/sh\n[ $# != 0 ] || {{ echo 'Error: this version never starts' >&2; exit 1; }}\nexec {server} \"$@\"\n"
    );
    home.write("never", &never);
    let executable = fs::Permissions::from_mode(0o755);
    fs::set_permissions(home.path("never"), executable).unwrap();
    home.write("stand-in/next", home.path("never").to_str().unwrap());

    let began = Instant::now();
    let failed = home.run("upgrade", &["backups"]).await;
    let took = began.elapsed();
    assert!(
        !failed.worked && failed.text.contains("version from before runs again"),
        "{}",
        failed.text
    );
    let why = "It says:";
    let why = &failed.text[failed.text.find(why).expect(&failed.text)..];
    assert!(why.contains("this version never starts"), "{}", failed.text);
    assert!(took < Duration::from_secs(45), "{took:?}");
    assert_eq!(home.runs(), old);
    assert_eq!(home.names_of_hosts(&alex).await, ["Tower"]);
}

/// As on a slow computer, where PostgreSQL still sets itself up or recovers.
#[tokio::test]
async fn a_server_waits_for_a_database_that_comes_late() {
    let home = Installation::new().await;
    let settings = home.read("stand-in/settings");
    let real = settings
        .lines()
        .find_map(|line| line.strip_prefix("database="));
    let real = real.unwrap().to_owned();
    let place = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let late = place.local_addr().unwrap();
    drop(place);
    home.write(
        "stand-in/settings",
        &settings.replace(&real, &late.to_string()),
    );
    let comes = async {
        sleep(Duration::from_secs(12)).await;
        let listener = tokio::net::TcpListener::bind(late).await.unwrap();
        tokio::spawn(async move {
            loop {
                let (mut from, _) = listener.accept().await.unwrap();
                let mut to = tokio::net::TcpStream::connect(&real).await.unwrap();
                tokio::spawn(async move {
                    let _ = tokio::io::copy_bidirectional(&mut from, &mut to).await;
                });
            }
        });
    };
    let (started, ()) = tokio::join!(home.run("start", &[]), comes);
    assert!(started.worked, "{}", started.text);
    assert!(started.text.contains("/setup/"), "{}", started.text);
    // It never ended meanwhile.
    assert_eq!(home.read("stand-in/ends").trim(), "0");
}

#[tokio::test]
async fn an_upgrade_gets_the_newest_version_of_what_its_copy_follows() {
    let (home, alex) = Installation::with_alex().await;
    add_host(&alex, "Tower").await;
    home.comes_from_git().await;
    let upgrade = async |arguments: &[&str]| home.run("upgrade", arguments).await;
    // The server is from before there were versions, and its copy follows main.
    let first = upgrade(&["backups"]).await;
    assert!(first.worked, "{}", first.text);
    assert!(first.text.contains("commit already: 0.0.0+"));
    assert_eq!(home.backups().len(), 1);
    // Then it knows that there is nothing to do, and doesn't restart anything.
    let running = home.read("stand-in/process");
    let again = upgrade(&["backups"]).await;
    assert!(again.worked && again.text.contains("The server runs this version already"));
    assert_eq!(home.read("stand-in/process"), running);
    assert_eq!(home.backups().len(), 1);

    // The new version has another script, which does the rest.
    let script = home.read("deploy/upgrade");
    let script = script.replace(
        "\nstart_database\n",
        "\necho By the new one\nstart_database\n",
    );
    home.publish_beta("0.1.0-beta.1", "deploy/upgrade", &script)
        .await;
    home.git("switch -q -c develop").await;
    let upgraded = upgrade(&["backups"]).await;
    assert!(upgraded.worked, "{}", upgraded.text);
    for part in ["By the new one", "The server has version 0.1.0-beta.1 now"] {
        assert!(upgraded.text.contains(part), "{}", upgraded.text);
    }
    assert_eq!(home.backups().len(), 2);

    // What someone changed stays, and only runs if they say so.
    home.publish_beta("0.1.0-beta.2", "deploy/notes", "new")
        .await;
    let mine = format!("{script}echo Mine\n");
    home.write("deploy/upgrade", &mine);
    let refused = upgrade(&["backups"]).await;
    assert!(!refused.worked && refused.text.contains("--without-update"));
    assert!(!refused.text.contains("By the new one"));
    assert_eq!(home.read("deploy/upgrade"), mine);
    let own = upgrade(&["--without-update", "backups"]).await;
    assert!(own.worked && own.text.contains("Mine"), "{}", own.text);
    assert!(own.text.contains("version 0.1.0-beta.1+changed now"));
    has_everything(&home, &alex, "the upgrades").await;
}

/// The server was built here until now, and the new version is there to download.
#[tokio::test]
async fn an_upgrade_downloads_a_published_version_and_only_the_right_one() {
    let (home, alex) = Installation::with_alex().await;
    add_host(&alex, "Tower").await;
    home.has_downloads();
    home.comes_from_git().await;
    home.git("switch -q -c develop").await;
    let built = home.runs();
    // If anything gets built, it is this.
    home.next_version("");
    let next = home.read("stand-in/next");
    let upgrade = async |arguments: &[&str]| home.run("upgrade", arguments).await;
    let new = home.path("stand-in/images/oc-swarm-server:new");

    // Someone changed an image. The server goes on, and nothing gets built instead.
    let process = home.read("stand-in/process");
    let first = home.program("first", "");
    let version = "0.1.0-beta.1";
    home.publish_beta_with(version, "deploy/notes", "one", |commit| {
        home.build_downloads(version, commit, &first, "amd64")
    })
    .await;
    let source = home.git("rev-parse HEAD").await;
    for part in ["server", "builder"] {
        home.write("stand-in/tampered", part);
        let refused = upgrade(&["backups"]).await;
        assert!(!refused.worked, "{}", refused.text);
        for words in [
            "isn't what was built for version 0.1.0-beta.1",
            "Nothing was changed, and the server still runs",
            "The source is back at 0.0.0+",
        ] {
            assert!(refused.text.contains(words), "{}", refused.text);
        }
        assert!(!refused.text.contains("Building"), "{}", refused.text);
        assert!(!new.exists() && home.backups().is_empty());
        assert_eq!(home.read("stand-in/process"), process);
        assert_eq!(home.git("rev-parse HEAD").await, source);
    }
    fs::remove_file(home.path("stand-in/tampered")).unwrap();

    // Its tag is there, but not its files.
    let files = home.path("stand-in/files");
    fs::rename(&files, home.path("later")).unwrap();
    let early = upgrade(&["backups"]).await;
    assert!(!early.worked && early.text.contains("The source is back"));
    assert_eq!(home.read("stand-in/process"), process);
    fs::rename(home.path("later"), &files).unwrap();

    let upgraded = upgrade(&["backups"]).await;
    assert!(upgraded.worked, "{}", upgraded.text);
    let says = "Downloading the server, version 0.1.0-beta.1. That is up to 3 MB.";
    assert!(upgraded.text.contains(says), "{}", upgraded.text);
    assert!(!upgraded.text.contains("Building"), "{}", upgraded.text);
    assert_eq!(
        [home.runs(), home.read("stand-in/builder").trim().into()],
        [&*first, &*first]
    );
    // Docker doesn't keep them under a second name.
    let left = fs::read_dir(home.path("stand-in/images/registry.test")).unwrap();
    assert_eq!(left.count(), 0);
    has_everything(&home, &alex, "the download").await;
    let again = upgrade(&["backups"]).await;
    assert!(again.text.contains("The server runs this version already"));

    // This one doesn't work, so the downloaded one from before goes on.
    let broken = home.program("broken", "exit 1");
    let version = "0.1.0-beta.2";
    home.publish_beta_with(version, "deploy/notes", "two", |commit| {
        home.build_downloads(version, commit, &broken, "amd64")
    })
    .await;
    let failed = upgrade(&["backups"]).await;
    assert!(!failed.worked && failed.text.contains("version from before runs again"));
    assert!(failed.text.contains("source is back at 0.1.0-beta.1 too"));
    assert_eq!(home.runs(), first);
    has_everything(&home, &alex, "the failure").await;

    // Whoever wants to build can, and then nothing gets downloaded.
    let own = upgrade(&["--build", "backups"]).await;
    assert!(own.worked, "{}", own.text);
    assert!(own.text.contains("from source, because you asked for that"));
    assert_eq!(home.runs(), next.trim());
    assert_ne!(home.runs(), built);

    // The images say another commit than this copy has.
    let version = "0.1.0-beta.3";
    home.publish_beta_with(version, "deploy/notes", "three", |_| {
        home.build_downloads(version, &source, &first, "amd64")
    })
    .await;
    let other = upgrade(&["backups"]).await;
    assert!(!other.worked && other.text.contains("was built from another commit"));
    assert_eq!(home.runs(), next.trim());

    // Nothing is there for this kind of computer.
    let version = "0.1.0-beta.4";
    home.publish_beta_with(version, "deploy/notes", "four", |commit| {
        home.build_downloads(version, commit, &first, "arm64")
    })
    .await;
    let builds = upgrade(&["backups"]).await;
    assert!(builds.worked, "{}", builds.text);
    let says = "because version 0.1.0-beta.4 has no download for this computer (amd64)";
    assert!(builds.text.contains(says), "{}", builds.text);
    has_everything(&home, &alex, "all of it").await;
}

/// On a new computer, all of it has to be there. One that runs doesn't wait for what is beside it.
#[tokio::test]
async fn a_new_server_is_downloaded_or_nothing_starts() {
    let home = Installation::new().await;
    home.has_downloads();
    home.comes_from_git().await;
    home.git("switch -q -c develop").await;
    let program = home.program("first", "");
    let version = "0.1.0-beta.1";
    home.publish_beta_with(version, "deploy/notes", "one", |commit| {
        home.build_downloads(version, commit, &program, "amd64")
    })
    .await;
    home.git("fetch -q origin").await;
    home.git("merge -q --ff-only v0.1.0-beta.1").await;
    let image = home.path("stand-in/images/oc-swarm-server:local");
    fs::remove_file(&image).unwrap();
    let start = async |arguments: &[&str]| home.run("start", arguments).await;

    home.write("stand-in/tampered", "builder");
    let refused = start(&[]).await;
    assert!(!refused.worked && refused.text.contains("Nothing was started"));
    assert!(!image.exists() && !home.path("stand-in/process").exists());
    fs::remove_file(home.path("stand-in/tampered")).unwrap();
    let started = start(&[]).await;
    assert!(started.worked, "{}", started.text);
    assert!(started.text.contains("Downloading the server"));
    assert_eq!(home.runs(), program);

    // Someone deleted this one, and it can't be had again.
    let builder = home.path("stand-in/images/oc-swarm-server-builder:local");
    fs::remove_file(&builder).unwrap();
    home.write("stand-in/tampered", "builder");
    let without = start(&[]).await;
    assert!(without.worked, "{}", without.text);
    assert!(without.text.contains("Nobody can try other versions"));
    // Compose would have built it.
    assert!(!builder.exists());
    let own = start(&["--build"]).await;
    assert!(own.worked && own.text.contains("because you asked for that"));
    assert!(builder.exists());
}

/// A branch gets its commits some time before they are a version.
#[tokio::test]
async fn a_new_copy_goes_back_to_the_newest_version_that_is_out() {
    let home = Installation::new().await;
    home.has_downloads();
    home.write("deploy/gone", "");
    home.comes_from_git().await;
    home.git("switch -q -c develop").await;
    let head = async || home.git("rev-parse HEAD").await;
    let push = async |contents: &str| {
        home.write("deploy/notes", contents);
        home.git("add -A").await;
        home.git("commit -q -m Next").await;
        home.git("push -q origin HEAD:refs/heads/main HEAD:refs/heads/develop")
            .await;
    };
    let publish = async |version: &str, file: &str, contents: &str, program: &str| {
        home.publish_beta_with(version, file, contents, |commit| {
            home.build_downloads(version, commit, program, "amd64")
        })
        .await;
        home.git("fetch -q origin").await;
        let to = format!("reset -q --hard v{version}");
        home.git(&to).await;
        head().await
    };
    let image = home.path("stand-in/images/oc-swarm-server:local");
    fs::remove_file(&image).unwrap();

    // Nothing gets here, so that no server is left for the next one.
    let nothing_comes = "case \"$1 $*\" in \"pull \"* | *\" build \"*) exit 1 ;; esac";
    let start = async |arguments: &[&str], docker: &str| {
        let _ = fs::remove_file(home.path("deploy/secrets/encryption-key"));
        home.break_docker(&format!("{docker}\n{nothing_comes}"));
        let ended = home.run("start", arguments).await;
        assert!(!ended.worked, "{}", ended.text);
        ended.text
    };
    let stays = async |why: &str, arguments: &[&str], docker: &str| {
        let before = (head().await, home.git("status --porcelain -b").await);
        let said = start(arguments, docker).await;
        assert!(
            said.contains("Building the server from source"),
            "{why}: {said}"
        );
        assert!(!said.contains("Taking version"), "{why}: {said}");
        let after = (head().await, home.git("status --porcelain -b").await);
        assert_eq!(before, after, "{why}");
    };

    push("zero").await;
    stays("no version yet", &[], "").await;

    let program = home.program("first", "");
    let first = publish("0.1.0-beta.1", "deploy/notes", "one", &program).await;
    home.git("rm -q deploy/gone").await;
    push("two").await;
    let newest = head().await;
    stays("--build", &["--build"], "").await;
    home.write("deploy/notes", "mine");
    stays("a changed file", &[], "").await;
    home.git("commit -q -a -m Mine").await;
    stays("an own commit", &[], "").await;
    home.git("reset -q --hard origin/develop").await;
    home.git("switch -q -c mine").await;
    stays("another branch", &[], "").await;
    home.git("switch -q --detach").await;
    stays("no branch", &[], "").await;
    home.git("switch -q develop").await;
    home.git("update-ref -d refs/remotes/origin/develop").await;
    stays("no branch at the other end", &[], "").await;
    home.git("fetch -q origin").await;
    stays(
        "a container",
        &[],
        "[ \"$1\" != ps ] || { echo 0123; exit; }",
    )
    .await;
    stays(
        "a volume",
        &[],
        "[ \"$1\" != volume ] || { echo swarm; exit; }",
    )
    .await;
    stays("Docker says nothing", &[], "[ \"$1\" != ps ] || exit 1").await;
    let files = home.path("stand-in/files/v0.1.0-beta.1");
    let hidden = home.path("stand-in/hidden");
    fs::rename(&files, &hidden).unwrap();
    stays("a version that isn't out yet", &[], "").await;
    fs::rename(&hidden, &files).unwrap();
    // The version has one with this name.
    home.write("deploy/gone", "mine");
    stays("a file in the way", &[], "").await;
    assert_eq!(home.read("deploy/gone"), "mine");
    fs::remove_file(home.path("deploy/gone")).unwrap();

    // With the key of a server, whatever Docker says.
    let key = "deploy/secrets/encryption-key";
    home.write(key, "0123");
    home.break_docker(nothing_comes);
    let there = home.run("start", &[]).await;
    assert!(!there.text.contains("Taking version"), "{}", there.text);
    assert_eq!(head().await, newest);
    fs::remove_file(home.path(key)).unwrap();

    // Now nothing is in the way. Settings and other files stay.
    home.break_docker("");
    home.write("deploy/mine", "mine");
    let settings = home.read("deploy/.env") + "SWARM_TIME_ZONE=Europe/Berlin\n";
    home.write("deploy/.env", &settings);
    let started = home.run("start", &[]).await;
    assert!(started.worked, "{}", started.text);
    let says = "Taking version 0.1.0-beta.1, because";
    assert_eq!(started.text.matches(says).count(), 1, "{}", started.text);
    assert!(
        started
            .text
            .contains("Downloading the server, version 0.1.0-beta.1.")
    );
    assert_eq!(home.runs(), program);
    assert_eq!(head().await, first);
    assert_eq!(home.git("symbolic-ref --short HEAD").await, "develop");
    assert_eq!(home.read("deploy/mine"), "mine");
    assert!(home.read("deploy/.env").contains("Europe/Berlin"));
    fs::remove_file(home.path("deploy/mine")).unwrap();
}

/// The version that it goes back to can be from before a script knew about this.
#[tokio::test]
async fn a_new_copy_starts_the_script_of_an_older_version_once() {
    let home = Installation::new().await;
    home.has_downloads();
    home.comes_from_git().await;
    home.git("switch -q -c develop").await;
    let now = home.read("deploy/start");
    let version = "0.1.0-beta.1";
    home.publish_beta_with(
        version,
        "deploy/start",
        "#!/bin/sh\necho \"older: $# $PWD\"\n",
        |commit| home.build_downloads(version, commit, "none", "amd64"),
    )
    .await;
    home.git("fetch -q origin").await;
    home.git("reset -q --hard v0.1.0-beta.1").await;
    home.write("deploy/start", &now);
    home.write("deploy/new", "");
    home.git("add -A").await;
    home.git("commit -q -m Next").await;
    home.git("push -q origin develop").await;
    fs::remove_file(home.path("stand-in/images/oc-swarm-server:local")).unwrap();

    let started = home.run("start", &[]).await;
    assert!(started.worked, "{}", started.text);
    assert_eq!(
        started.text.matches("older: 0 ").count(),
        1,
        "{}",
        started.text
    );
    assert_eq!(started.text.matches("Taking version").count(), 1);
    assert!(!home.path("deploy/new").exists());
}

/// Someone gets everything for a computer without the internet, just before the next version is out.
#[tokio::test]
async fn a_new_copy_downloads_the_newest_version_that_is_out() {
    let home = Installation::new().await;
    home.has_downloads();
    home.comes_from_git().await;
    home.git("switch -q -c develop").await;
    let now = home.read("deploy/download");
    let version = "0.1.0-beta.1";
    // It only says how it was started.
    home.publish_beta_with(
        version,
        "deploy/download",
        "#!/bin/sh\necho \"older: $*.\"\n",
        |commit| {
            let lines = home.build_downloads(version, commit, "none", "arm64");
            let sum = "0".repeat(64);
            lines
                + &format!(
                    "download worker arm64 sha256:{sum} 1\ndownload tools arm64 sha256:{sum} 1\n"
                )
        },
    )
    .await;
    home.git("fetch -q origin").await;
    home.git("reset -q --hard v0.1.0-beta.1").await;
    home.write("deploy/download", &now);
    home.git("commit -q -a -m Next").await;
    home.git("push -q origin develop").await;
    let newest = home.git("rev-parse HEAD").await;

    // The copy of a server stays as it is.
    let key = "deploy/secrets/encryption-key";
    home.write(key, "0123");
    let refused = home.run("download", &["--for", "arm64"]).await;
    assert!(!refused.worked, "{}", refused.text);
    assert!(refused.text.contains("Nothing can be downloaded, because"));
    assert_eq!(home.git("rev-parse HEAD").await, newest);
    fs::remove_file(home.path(key)).unwrap();

    // This computer has the image of a server, which is in nobody's way.
    let started = home.run("download", &["--for", "arm64"]).await;
    assert!(started.worked, "{}", started.text);
    assert!(
        started
            .text
            .contains("Taking version 0.1.0-beta.1, because")
    );
    assert!(
        started.text.contains("older: --for arm64."),
        "{}",
        started.text
    );
    assert!(!started.text.contains("--build"), "{}", started.text);
}

/// Guides come out without a version, so most copies are some commits after the newest one.
#[tokio::test]
async fn newer_guides_change_nothing_about_a_server() {
    let home = Installation::new().await;
    home.has_downloads();
    home.comes_from_git().await;
    home.git("switch -q -c develop").await;
    let program = home.program("first", "");
    let version = "0.1.0-beta.1";
    home.publish_beta_with(version, "deploy/notes", "one", |commit| {
        home.build_downloads(version, commit, &program, "amd64")
    })
    .await;
    home.git("fetch -q origin").await;
    home.git("merge -q --ff-only v0.1.0-beta.1").await;
    let push = async |file: &str, contents: &str| {
        home.write(file, contents);
        home.git("add -A").await;
        home.git("commit -q -m Next").await;
        home.git("push -q origin HEAD:refs/heads/main HEAD:refs/heads/develop")
            .await;
    };
    push("deploy/notes.md", "better").await;
    fs::remove_file(home.path("stand-in/images/oc-swarm-server:local")).unwrap();
    let started = home.run("start", &[]).await;
    assert!(started.worked, "{}", started.text);
    let says = "Downloading the server, version 0.1.0-beta.1.";
    assert!(started.text.contains(says), "{}", started.text);
    assert_eq!(home.runs(), program);

    // Someone pulls more guides. Nothing starts again.
    let process = home.read("stand-in/process");
    push("deploy/notes.md", "even better").await;
    let same = home.run("upgrade", &["backups"]).await;
    let says = "The server runs this version already";
    assert!(same.worked && same.text.contains(says), "{}", same.text);
    assert_eq!(home.read("stand-in/process"), process);

    // With something that runs, it isn't that version any more.
    home.next_version("");
    push("deploy/notes", "two").await;
    let built = home.run("upgrade", &["backups"]).await;
    assert!(built.worked, "{}", built.text);
    let says = "from source, because this copy has changes that are in no published version";
    assert!(built.text.contains(says), "{}", built.text);
    assert_ne!(home.runs(), program);
}

/// `start` and `backup` are part of the source, so the old server needs the old one.
#[tokio::test]
async fn after_a_failed_upgrade_the_source_fits_the_server_again() {
    let (home, alex) = Installation::with_alex().await;
    add_host(&alex, "Tower").await;
    home.comes_from_git().await;
    home.git("switch -q -c develop").await;
    home.publish_beta("0.1.0-beta.1", "deploy/notes", "one")
        .await;
    let upgraded = home.run("upgrade", &["backups"]).await;
    assert!(upgraded.worked, "{}", upgraded.text);
    let first = home.git("rev-parse HEAD").await;
    let is_first = async || {
        assert_eq!(home.git("rev-parse HEAD").await, first);
        assert_eq!(home.git("symbolic-ref --short HEAD").await, "develop");
        assert_eq!(home.git("status --porcelain").await, "");
        assert_eq!(home.read("deploy/notes"), "one");
    };

    home.next_version("exit 1");
    home.publish_beta("0.1.0-beta.2", "deploy/notes", "two")
        .await;
    let failed = home.run("upgrade", &["backups"]).await;
    assert!(!failed.worked, "{}", failed.text);
    assert!(failed.text.contains("source is back at 0.1.0-beta.1 too"));
    is_first().await;
    has_everything(&home, &alex, "the failure").await;

    // After a power cut, the source is already new when the next one starts.
    home.cut_power(" stop server", 1);
    let cut = home.run("upgrade", &["backups"]).await;
    assert!(!cut.worked && home.got_to(1), "{}", cut.text);
    assert_eq!(home.read("deploy/notes"), "two");
    home.break_docker("");
    let failed = home.run("upgrade", &["backups"]).await;
    assert!(!failed.worked, "{}", failed.text);
    is_first().await;

    // So does Ctrl+C, once the new version has begun.
    home.interrupt("migrate", 1, "exit 1");
    let ended = home.run("upgrade", &["backups"]).await;
    assert!(!ended.worked && home.got_to(1), "{}", ended.text);
    home.break_docker("");
    is_first().await;
    has_everything(&home, &alex, "Ctrl+C").await;

    home.next_version("");
    let upgraded = home.run("upgrade", &["backups"]).await;
    assert!(upgraded.worked, "{}", upgraded.text);
    assert_eq!(home.read("deploy/notes"), "two");
    has_everything(&home, &alex, "the upgrade").await;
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
        "{NO_WAY_BACK}\ncase \"$*\" in *' up -d server database') exit 1 ;; esac"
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
            "case \"$*\" in *' up -d server database') {never} || exit 1 ;; esac"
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
async fn a_server_from_when_the_database_had_a_network_goes_on_with_the_socket() {
    let (home, alex) = Installation::with_alex().await;
    add_host(&alex, "Tower").await;
    let version = home.runs();
    let process = || home.read("stand-in/process");
    let from_before = home.path("stand-in/without-socket");

    // Any script can be the first one after the source is new.
    fs::write(&from_before, "").unwrap();
    let old = process();
    let made = home.run("backup", &["backups"]).await;
    assert!(made.worked, "{}", made.text);
    assert_ne!(process(), old);
    assert_eq!(home.runs(), version);
    has_everything(&home, &alex, "backup").await;
    // Only once.
    let old = process();
    sleep(Duration::from_millis(1100)).await;
    assert!(home.run("backup", &["backups"]).await.worked);
    assert_eq!(process(), old);

    for calls in 1.. {
        fs::write(&from_before, "").unwrap();
        home.cut_power(" ps -q server", calls);
        sleep(Duration::from_millis(1100)).await;
        let ended = home.run("upgrade", &["backups"]).await;
        home.break_docker("");
        if !from_before.exists() {
            assert!(calls > 2, "only {calls} steps");
            break;
        }
        assert!(!ended.worked, "{}", ended.text);
        let again = home.run("start", &[]).await;
        let after = format!("start after {calls}: {}{}", ended.text, again.text);
        assert!(again.worked && !from_before.exists(), "{after}");
        has_everything(&home, &alex, &after).await;
    }
}

/// That server needs `start` to work once its database has moved.
#[tokio::test]
async fn a_server_from_when_the_database_had_a_network_keeps_it_while_a_port_is_taken() {
    let (home, alex) = Installation::with_alex().await;
    add_host(&alex, "Tower").await;
    let from_before = home.path("stand-in/without-socket");
    let moved = home.path("stand-in/moved");
    home.break_docker("case \"$*\" in *'up -d database') : > \"$STAND_IN/moved\" ;; esac");
    fs::write(&from_before, "").unwrap();
    home.write("stand-in/ports", "");
    home.write("stand-in/taken", "28083");
    let process = home.read("stand-in/process");
    for script in ["backup", "upgrade"] {
        let refused = home.run(script, &["backups"]).await;
        assert!(!refused.worked, "{}", refused.text);
        for words in ["Port 28083 is taken", "Nothing was changed"] {
            assert!(refused.text.contains(words), "{}", refused.text);
        }
        assert!(!moved.exists() && from_before.exists(), "{script}");
        assert_eq!(home.read("stand-in/process"), process, "{script}");
        has_everything(&home, &alex, script).await;
    }
    assert!(home.backups().is_empty());

    fs::remove_file(home.path("stand-in/taken")).unwrap();
    let made = home.run("backup", &["backups"]).await;
    assert!(made.worked, "{}", made.text);
    assert!(moved.exists() && !from_before.exists());
    assert_eq!(home.read("stand-in/ports"), PREVIEWS);
    has_everything(&home, &alex, "backup").await;

    // An upgrade that didn't get to its end comes first, and `start` doesn't wait for itself.
    fs::write(&from_before, "").unwrap();
    home.write(
        "stand-in/images/oc-swarm-server:before-upgrade",
        &home.runs(),
    );
    home.write("deploy/secrets/going-back", "");
    let started = home.run("start", &[]).await;
    assert!(started.worked, "{}", started.text);
    assert!(!from_before.exists() && !home.path("deploy/secrets/going-back").exists());
    has_everything(&home, &alex, "start").await;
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

/// The scripts above use a stand-in for Compose, so this starts the database as it would.
#[tokio::test]
async fn the_database_only_listens_on_its_socket() {
    let compose = include_str!("../../../deploy/compose.yaml");
    let (_, database) = compose.split_once("\n  database:\n").unwrap();
    let of = |name: &str| {
        let line = database
            .lines()
            .find_map(|line| line.trim().strip_prefix(name));
        line.unwrap().trim_matches([' ', '[', ']']).to_owned()
    };
    let (network, command) = (of("network_mode:"), of("command:"));
    let start = [
        "run",
        "--rm",
        "-d",
        "--memory",
        "512m",
        "--network",
        &network,
        "-e",
        "POSTGRES_USER=swarm",
        "-e",
        "POSTGRES_PASSWORD=test",
        "-v",
        "/var/run/postgresql",
        &of("image:"),
    ];
    let start: Vec<_> = start.into_iter().chain(command.split(", ")).collect();
    let database = Container(docker(&start).await);
    let inside = async |script: &str| docker(&["exec", &database.0, "sh", "-c", script]).await;
    // Not the one that only sets it up.
    let ready = "until [ \"$(cat /proc/1/comm)\" = postgres ] && pg_isready -q; do sleep 0.1; done";
    inside(ready).await;

    // 0A is a port that something listens on.
    let ports = "cat /proc/net/tcp /proc/net/tcp6 | grep -c ' 0A ' || true";
    assert_eq!(inside(ports).await, "0");
    assert_eq!(network, "none");
    // The server's container has no rights either.
    let client = [
        "run",
        "--rm",
        "--network",
        "none",
        "--read-only",
        "--user",
        "65532:65532",
        "--cap-drop",
        "ALL",
        "--volumes-from",
        &format!("{}:ro", database.0),
        "postgres:17-alpine",
        "psql",
        "-U",
        "swarm",
        "-Atc",
        "SELECT 'found'",
    ];
    assert_eq!(docker(&client).await, "found");
}

/// Everyone has an account at a sign-in provider.
const LINKED: &str = "WITH provider AS (INSERT INTO sign_in_provider
        (id, name, issuer, client_id, client_secret, certificates, returns_to)
        VALUES (gen_random_uuid(), 'Authentik', '', '', 'encrypted', '{}', '') RETURNING id)
    INSERT INTO linked_accounts (provider_id, subject, user_id)
    SELECT provider.id, username, users.id FROM provider, users";

/// Alex's server with something of everything, and its backup.
async fn backed_up() -> (Installation, String) {
    let (home, alex) = Installation::with_alex().await;
    add_host(&alex, "Tower").await;
    let new = json!({ "name": "Work", "provider": "anthropic", "address": "", "key": KEY });
    add(&alex, "/ai-connections", new).await;
    let daemon = "INSERT INTO agents (host_id, owner_id, backend)
        SELECT h.id, u.id, 'docker' FROM hosts h, users u";
    home.sql("swarm", daemon).await;
    home.sql("swarm", LINKED).await;
    let made = home.run("backup", &["backups"]).await;
    assert!(made.worked, "{}", made.text);
    let backup = home.backups()[0].to_str().unwrap().to_owned();
    // Made after the backup, so it isn't in there.
    add_host(&alex, "Later").await;
    (home, backup)
}

#[tokio::test]
async fn a_backup_restores_on_an_empty_computer() {
    let (home, backup) = backed_up().await;
    let key = home.read("deploy/secrets/encryption-key");
    let new = Installation::new().await;

    // Another key, and then a damaged file. Neither leaves anything behind.
    new.type_in(&"ab".repeat(32));
    let wrong = new.run("restore", &[&backup]).await;
    assert!(
        !wrong.worked && wrong.text.contains("but this backup needs"),
        "{}",
        wrong.text
    );
    assert!(wrong.text.contains("Nothing was restored"));
    let mut damaged = fs::read(&backup).unwrap();
    let middle = damaged.len() / 2;
    damaged[middle] ^= 1;
    fs::write(new.path("damaged"), &damaged).unwrap();
    fs::write(new.path("half"), &damaged[..middle]).unwrap();
    new.type_in(&key);
    for file in ["damaged", "half"] {
        let ended = new.run("restore", &[file]).await;
        assert!(
            !ended.worked && ended.text.contains("damaged"),
            "{}",
            ended.text
        );
    }
    assert!(!new.path("stand-in/process").exists());

    new.type_in(&format!("{key}\n"));
    let restored = new.run("restore", &[&backup]).await;
    assert!(restored.worked, "{}", restored.text);
    assert!(!restored.text.contains(&key));
    let who = "These people are administrators now: alex\n";
    assert!(restored.text.contains(who), "{}", restored.text);
    let alex = new.sign_in("alex").await;
    assert_eq!(alex.json("/status").await["closed"], true);
    assert_eq!(new.names_of_hosts(&alex).await, ["Tower"]);
    let list = alex.json("/ai-connections").await;
    assert_eq!(list[0]["name"], "Work");
    assert_eq!(new.sql("swarm", "SELECT count(*) FROM sign_ins").await, "1");
    let linked = "SELECT client_secret, subject FROM sign_in_provider, linked_accounts";
    let expected = home.sql("swarm", linked).await;
    assert!(expected.ends_with("|alex"), "{expected}");
    assert_eq!(new.sql("swarm", linked).await, expected);
    // They may have sessions from after the backup.
    let daemons = "SELECT string_agg(outlived_restore::text, ' ') FROM agents";
    assert_eq!(home.sql("swarm", daemons).await, "false");
    assert_eq!(new.sql("swarm", daemons).await, "true");
    // Hosts recognize it.
    for name in ["encryption-key", "certificate-key"] {
        let secret = format!("deploy/secrets/{name}");
        assert_eq!(new.read(&secret).trim(), home.read(&secret).trim());
    }
    assert!(!new.path("deploy/secrets/restoring-key").exists());
}

#[tokio::test]
async fn restoring_over_a_server_needs_a_choice_and_can_be_undone() {
    let (home, backup) = backed_up().await;
    let refused = home.run("restore", &[&backup]).await;
    assert!(
        !refused.worked && refused.text.contains("--replace"),
        "{}",
        refused.text
    );
    let alex = home.sign_in("alex").await;
    assert_eq!(home.names_of_hosts(&alex).await, ["Later", "Tower"]);

    // It has the right key already, so nobody has to type it.
    let replaced = home.run("restore", &["--replace", &backup]).await;
    assert!(replaced.worked, "{}", replaced.text);
    let alex = home.sign_in("alex").await;
    assert_eq!(home.names_of_hosts(&alex).await, ["Tower"]);
    let newer = home.backups().pop().unwrap();
    assert_ne!(newer.to_str().unwrap(), backup);
    let undone = home
        .run("restore", &["--replace", newer.to_str().unwrap()])
        .await;
    assert!(undone.worked, "{}", undone.text);
    let alex = home.sign_in("alex").await;
    assert_eq!(home.names_of_hosts(&alex).await, ["Later", "Tower"]);
}

#[tokio::test]
async fn a_restore_that_fails_at_its_last_step_leaves_the_server_as_it_was() {
    let (home, backup) = backed_up().await;
    let keys = ["encryption-key", "certificate-key"].map(|name| format!("deploy/secrets/{name}"));
    let before = keys.each_ref().map(|key| home.read(key));
    home.break_docker("[ \"$1 $2\" != 'tag oc-swarm-server:new' ] || exit 1");
    let failed = home.run("restore", &["--replace", &backup]).await;
    assert!(
        !failed.worked && failed.text.contains("Nothing was restored"),
        "{}",
        failed.text
    );
    let alex = home.sign_in("alex").await;
    assert_eq!(home.names_of_hosts(&alex).await, ["Later", "Tower"]);
    assert_eq!(keys.each_ref().map(|key| home.read(key)), before);
    let databases = "SELECT string_agg(datname, ' ') FROM pg_database WHERE datname LIKE 'swarm%'";
    assert_eq!(home.sql("postgres", databases).await, "swarm");
}

#[tokio::test]
async fn a_restore_that_cant_go_back_says_what_can_still_bring_the_server_back() {
    let (home, backup) = backed_up().await;
    home.break_docker(&format!(
        "{NO_WAY_BACK}\n[ \"$1 $2\" != 'tag oc-swarm-server:new' ] || exit 1"
    ));
    let failed = home.run("restore", &["--replace", &backup]).await;
    assert!(!failed.worked, "{}", failed.text);
    for words in [
        "can't be put back",
        "./deploy/start",
        "deploy/secrets/before-",
    ] {
        assert!(failed.text.contains(words), "no {words} in {}", failed.text);
    }
    assert!(
        !failed.text.contains("Nothing was restored"),
        "{}",
        failed.text
    );

    home.break_docker("");
    let started = home.run("start", &[]).await;
    assert!(started.worked, "{}", started.text);
    let alex = home.sign_in("alex").await;
    assert_eq!(home.names_of_hosts(&alex).await, ["Later", "Tower"]);
}

#[tokio::test]
async fn a_backup_from_a_newer_version_waits_for_that_version() {
    let (home, _alex) = Installation::with_alex().await;
    let later = "INSERT INTO _sqlx_migrations VALUES (9999, 'later', now(), true, '', 1)";
    home.sql("swarm", later).await;
    assert!(home.run("backup", &["backups"]).await.worked);
    let backup = home.backups()[0].to_str().unwrap().to_owned();
    let new = Installation::new().await;
    let refused = new.run("restore", &[&backup]).await;
    assert!(
        !refused.worked && refused.text.contains("newer version"),
        "{}",
        refused.text
    );
}

#[tokio::test]
async fn without_the_key_everything_but_ai_keys_comes_back() {
    let (_home, backup) = backed_up().await;
    let new = Installation::new().await;
    let restored = new.run("restore", &["--without-key", &backup]).await;
    assert!(restored.worked, "{}", restored.text);
    let alex = new.sign_in("alex").await;
    done(alex.post("/open", json!({})).await).await;
    assert_eq!(new.names_of_hosts(&alex).await, ["Tower"]);
    assert_eq!(alex.json("/ai-connections").await, json!([]));
    // The links stay, for when Alex enters the client secret again.
    let linked = "SELECT client_secret IS NULL, subject FROM sign_in_provider, linked_accounts";
    assert_eq!(new.sql("swarm", linked).await, "t|alex");
    let again = json!({ "name": "Work", "provider": "anthropic", "address": "", "key": KEY });
    add(&alex, "/ai-connections", again).await;
}

#[tokio::test]
async fn a_restore_survives_a_power_cut_at_every_step() {
    let (home, backup) = backed_up().await;
    let mut calls = 1;
    'all: loop {
        for (script, arguments) in [("restore", &["--replace", &backup][..]), ("start", &[])] {
            home.cut_power("swarm_new RENAME", calls);
            let ended = home.run("restore", &["--replace", &backup]).await;
            home.break_docker("");
            if ended.worked {
                break 'all;
            }
            if script == "restore" {
                sleep(Duration::from_millis(1100)).await;
            }
            let again = home.run(script, arguments).await;
            let after = format!("{script} after {calls}: {}{}", ended.text, again.text);
            assert!(again.worked, "{after}");
            let alex = home.sign_in("alex").await;
            let mut hosts = home.names_of_hosts(&alex).await;
            assert_eq!(hosts.pop().as_deref(), Some("Tower"), "{after}");
            // Before the swap, starting the server only gives back what was there.
            assert!(
                hosts.is_empty() || script == "start" && calls == 1,
                "{after}"
            );
            if hosts.is_empty() {
                add_host(&alex, "Later").await;
            }
        }
        calls += 1;
    }
    assert!(calls > 4, "only {calls} steps");

    // On an empty computer, the same command works again too, without another option.
    let key = home.read("deploy/secrets/encryption-key");
    for call in 1..calls {
        let new = Installation::new().await;
        new.type_in(&key);
        new.cut_power("swarm_new RENAME", call);
        let ended = new.run("restore", &[&backup]).await;
        assert!(!ended.worked, "{}", ended.text);
        new.break_docker("");
        let again = new.run("restore", &[&backup]).await;
        let after = format!("restore after {call}: {}{}", ended.text, again.text);
        assert!(again.worked, "{after}");
        let alex = new.sign_in("alex").await;
        assert_eq!(new.names_of_hosts(&alex).await, ["Tower"], "{after}");
    }
}

/// Everything of this computer would be too much, because then other containers on it stand still.
#[tokio::test]
async fn only_what_has_to_outlive_a_power_cut_is_written_out() {
    let (home, backup) = backed_up().await;
    let sync = home.path("bin/sync");
    let log = "#!/bin/sh
[ $# != 0 ] || echo everything >> \"$STAND_IN/synced\"
for one; do
  [ -e \"$one\" ] || exit 1
  echo \"$one\" >> \"$STAND_IN/synced\"
done
";
    fs::write(&sync, log).unwrap();
    fs::set_permissions(&sync, fs::Permissions::from_mode(0o755)).unwrap();
    // In this order. What has another name later is only found if this comes first.
    let writes = async |script: &str, arguments: &[&str], expected: &[&str]| {
        home.write("stand-in/synced", "");
        let ended = home.run(script, arguments).await;
        assert!(ended.worked, "{}", ended.text);
        let synced = home.read("stand-in/synced");
        assert!(!synced.contains("everything"), "{script}: {synced}");
        let mut left = synced.lines();
        for one in expected {
            let found = left.any(|line| line.ends_with(one));
            assert!(found, "{script}: no {one} at its place in {synced}");
        }
    };

    // There can only be one backup for each second.
    sleep(Duration::from_millis(1100)).await;
    writes("backup", &["backups"], &["/backup", "/backups"]).await;
    fs::remove_file(home.path("deploy/.env")).unwrap();
    writes("start", &[], &["secrets/settings"]).await;
    let restored = [
        "/notes/new-encryption-key",
        "/notes/old-encryption-key",
        "/notes",
        // The keys of the server that was here, for its own backup.
        "/encryption-key",
        ".env",
        "secrets/encryption-key",
        "secrets",
        // Once the server has what was restored.
        "secrets/encryption-key",
        "secrets",
        "secrets",
    ];
    // Its backup of the server that was here needs another second.
    sleep(Duration::from_millis(1100)).await;
    writes("restore", &["--replace", &backup], &restored).await;
    let version = home.runs();
    home.write("stand-in/images/oc-swarm-server:before-upgrade", &version);
    home.write("deploy/secrets/going-back", "");
    writes("start", &[], &["secrets/going-back", "secrets"]).await;
}

#[tokio::test]
async fn a_changed_backup_is_only_accepted_without_the_key() {
    let (home, backup) = backed_up().await;
    // With checksums that fit again, as anyone could make them.
    let parts = home.path("parts");
    fs::create_dir(&parts).unwrap();
    let names = ["checksums", "seal", "manifest", "settings", "database"];
    for name in names {
        fs::write(parts.join(name), part(backup.as_ref(), name)).unwrap();
    }
    fs::write(parts.join("settings"), "SWARM_PORT=1\n").unwrap();
    let checksums = names[2..].iter().map(|name| {
        let hash = Sha256::digest(fs::read(parts.join(name)).unwrap());
        let hash: String = hash.iter().map(|byte| format!("{byte:02x}")).collect();
        format!("{hash}  {name}\n")
    });
    fs::write(parts.join("checksums"), checksums.collect::<String>()).unwrap();
    let changed = home.path("changed.backup");
    let mut tar = Command::new("tar");
    let made = tar
        .arg("-cf")
        .arg(&changed)
        .arg("-C")
        .arg(&parts)
        .args(names)
        .status();
    assert!(made.unwrap().success());
    let changed = changed.to_str().unwrap();

    let new = Installation::new().await;
    new.type_in(&home.read("deploy/secrets/encryption-key"));
    let refused = new.run("restore", &[changed]).await;
    assert!(
        !refused.worked && refused.text.contains("was changed after it was made"),
        "{}",
        refused.text
    );
    assert!(!new.path("deploy/.env").exists());

    let restored = new.run("restore", &["--without-key", changed]).await;
    assert!(restored.worked, "{}", restored.text);
    assert!(
        restored
            .text
            .contains("nobody can tell whether this backup was changed"),
        "{}",
        restored.text
    );
    // So its settings aren't used either.
    assert_eq!(new.read("deploy/.env"), BERLIN);
    assert_eq!(new.read("deploy/.env.from-backup"), "SWARM_PORT=1\n");
}

#[tokio::test]
async fn a_restore_that_cant_look_for_people_stops() {
    let (home, backup) = backed_up().await;
    for question in ["to_regclass", "FROM users"] {
        home.break_docker(&format!("case \"$*\" in *'{question}'*) exit 1 ;; esac"));
        let refused = home.run("restore", &["--replace", &backup]).await;
        assert!(
            !refused.worked && refused.text.contains("Can't tell whether"),
            "{}",
            refused.text
        );
        let alex = home.sign_in("alex").await;
        assert_eq!(home.names_of_hosts(&alex).await, ["Later", "Tower"]);
    }
    assert_eq!(home.backups().len(), 1);
}

#[tokio::test]
async fn replacing_the_first_version_makes_a_backup_of_it() {
    let (home, backup) = backed_up().await;
    home.use_first_version();
    assert!(home.run("start", &[]).await.worked);
    let replaced = home.run("restore", &["--replace", &backup]).await;
    assert!(replaced.worked, "{}", replaced.text);
    assert_eq!(home.backups().len(), 2);
    let alex = home.sign_in("alex").await;
    has_everything(&home, &alex, "restore").await;
}

/// What Docker's command does when it gets Ctrl+C too: it goes on, it does nothing, or it only
/// says so.
const INTERRUPTED: [&str; 3] = ["", "exit 130", "\"$real\" \"$@\"; exit 130"];
/// What `start` adds in these tests.
const BERLIN: &str = "SWARM_TIME_ZONE=Europe/Berlin\n";
const NAMES: &str = "SELECT string_agg(name, ' ' ORDER BY name) FROM hosts";

fn keys(home: &Installation) -> [String; 2] {
    ["encryption-key", "certificate-key"].map(|name| {
        let key = home.read(&format!("deploy/secrets/{name}"));
        key.trim().to_owned()
    })
}

/// Whether it says that the backup is restored. It has to say that or the opposite.
fn says_restored(text: &str) -> bool {
    let restored = text.contains("is restored");
    assert_ne!(restored, text.contains("Nothing was restored"), "{text}");
    restored
}

/// Sets `last` once a restore was over before it got to this call, so nothing is left to
/// interrupt. One that fails after that may have another reason, such as a port that is taken.
fn is_interrupted(home: &Installation, ended: &Ended, call: usize, last: &mut bool) {
    if !home.got_to(call) {
        assert!(ended.worked && says_restored(&ended.text), "{}", ended.text);
        *last = true;
    }
    // Or none of them heard Ctrl+C.
    assert!(call > 1 || !says_restored(&ended.text), "{}", ended.text);
}

#[tokio::test]
async fn ctrl_c_while_replacing_a_server_leaves_all_of_one_or_the_other() {
    let (home, first) = backed_up().await;
    let (other, alex) = Installation::with_alex().await;
    add_host(&alex, "Attic").await;
    assert!(other.run("backup", &["backups"]).await.worked);
    let second = other.backups().remove(0);
    let copy = home.path("backups").join(second.file_name().unwrap());
    fs::copy(second, &copy).unwrap();
    let backups = [
        (first, "Tower", keys(&home)),
        (copy.to_str().unwrap().to_owned(), "Attic", keys(&other)),
    ];
    let old = home.runs();
    home.next_version("");
    let new = home.read("stand-in/next");
    let image = || {
        home.read("stand-in/images/oc-swarm-server:local")
            .trim()
            .to_owned()
    };

    // The server always has one of them, and this restores the other one.
    let (mut one, mut calls, mut last) = (1, 0, false);
    while !last {
        calls += 1;
        for then in INTERRUPTED {
            home.use_version(&old);
            assert!(home.run("start", &[]).await.worked);
            let before = (home.sql("swarm", NAMES).await, keys(&home), old.clone());
            let (backup, hosts, needed) = &backups[one];
            home.type_in(&needed[0]);
            // The first thing it does after the backup of the server that is there.
            home.interrupt("image ls", calls, then);
            let ended = home.run("restore", &["--replace", backup]).await;
            home.break_docker("");
            let after = format!("{calls} {then}: {}", ended.text);
            is_interrupted(&home, &ended, calls, &mut last);
            let now = (home.sql("swarm", NAMES).await, keys(&home), image());
            if says_restored(&ended.text) {
                assert_eq!(
                    now,
                    ((*hosts).to_owned(), needed.clone(), new.clone()),
                    "{after}"
                );
                assert!(home.run("start", &[]).await.worked, "{after}");
                one = 1 - one;
            } else {
                assert_eq!(now, before, "{after}");
                assert_eq!(home.runs(), old, "{after}");
            }
            let ready = reqwest::get(format!("{}/ready", home.url)).await;
            assert!(
                ready.is_ok_and(|ready| ready.status().is_success()),
                "{after}"
            );
            for made in home.backups() {
                if backups
                    .iter()
                    .all(|(backup, ..)| made.to_str() != Some(backup))
                {
                    fs::remove_file(made).unwrap();
                }
            }
        }
    }
    assert!(calls > 8, "only {calls} steps");
    home.sign_in("alex").await;
}

#[tokio::test]
async fn ctrl_c_on_an_empty_computer_leaves_all_of_the_backup_or_nothing() {
    let (home, _) = backed_up().await;
    let settings = "SWARM_BACKUPS_TO_KEEP=9\n";
    home.write("deploy/.env", settings);
    sleep(Duration::from_millis(1100)).await;
    assert!(home.run("backup", &["backups"]).await.worked);
    let backup = home.backups().pop().unwrap();
    let backup = backup.to_str().unwrap();
    let needed = keys(&home);

    let (mut empty, mut calls, mut last) = (None, 0, false);
    while !last {
        calls += 1;
        for then in [INTERRUPTED[0], INTERRUPTED[2]] {
            let new = match empty.take() {
                Some(new) => new,
                None => Installation::new().await,
            };
            new.type_in(&needed[0]);
            new.interrupt("pg_restore", calls, then);
            let ended = new.run("restore", &[backup]).await;
            new.break_docker("");
            let after = format!("{calls} {then}: {}", ended.text);
            is_interrupted(&new, &ended, calls, &mut last);
            if says_restored(&ended.text) {
                let now = new.read("deploy/.env").replace(BERLIN, "");
                assert_eq!(now, settings, "{after}");
                assert_eq!(keys(&new), needed, "{after}");
                assert_eq!(new.sql("swarm", NAMES).await, "Later Tower", "{after}");
                assert!(new.run("start", &[]).await.worked, "{after}");
            } else {
                assert!(!new.path("deploy/.env").exists(), "{after}");
                assert_ne!(keys(&new)[0], needed[0], "{after}");
                let people = "SELECT to_regclass('public.users') IS NULL";
                assert_eq!(new.sql("swarm", people).await, "t", "{after}");
                empty = Some(new);
            }
        }
    }
    assert!(calls > 10, "only {calls} steps");

    // Also while the same command goes on after a power cut.
    let new = Installation::new().await;
    new.write("deploy/.env", "SWARM_BACKUPS_TO_KEEP=5\n");
    new.type_in(&needed[0]);
    new.cut_power("swarm_new RENAME", 2);
    assert!(!new.run("restore", &[backup]).await.worked);
    new.interrupt("DROP DATABASE", 1, "");
    let ended = new.run("restore", &[backup]).await;
    assert!(says_restored(&ended.text), "{}", ended.text);
    new.break_docker("");
    // Everything is in its place by then, so it may also have finished.
    if !ended.worked {
        // Not being able to write the other settings doesn't matter to the server.
        fs::create_dir(new.path("deploy/.env.from-backup")).unwrap();
        let again = new.run("restore", &[backup]).await;
        assert!(again.worked && says_restored(&again.text), "{}", again.text);
        assert!(again.text.contains("couldn't be written"), "{}", again.text);
    }
    let alex = new.sign_in("alex").await;
    assert_eq!(new.names_of_hosts(&alex).await, ["Later", "Tower"]);
}

#[tokio::test]
async fn containers_that_ctrl_c_left_behind_are_removed() {
    let (home, _) = Installation::with_alex().await;
    let project = format!("swarm-test-{}", std::process::id());
    let made = async |project: &str, once: &str| {
        let project = format!("com.docker.compose.project={project}");
        let once = format!("com.docker.compose.oneoff={once}");
        let container = [
            "create",
            "--label",
            &project,
            "--label",
            &once,
            "postgres:17-alpine",
        ];
        Container(docker(&container).await)
    };
    let left = made(&project, "True").await;
    let server = made(&project, "False").await;
    let elsewhere = made(&format!("{project}-too"), "True").await;
    let volume = ["inspect", "-f", "{{(index .Mounts 0).Name}}", &left.0];
    let volume = format!("name={}", docker(&volume).await);
    let exists = async |container: &Container| {
        let id = format!("id={}", container.0);
        !docker(&["ps", "-aq", "--filter", &id]).await.is_empty()
    };
    let volumes = async || docker(&["volume", "ls", "-q", "--filter", &volume]).await;
    let settings = [("SWARM_PROJECT", project.as_str())];

    // Another script may be about to start this one.
    home.write("stand-in/leftovers", "59 seconds ago");
    let backup = home.run_with("backup", &["backups"], &settings).await;
    assert!(backup.worked, "{}", backup.text);
    assert!(exists(&left).await && !volumes().await.is_empty());

    sleep(Duration::from_millis(1100)).await;
    home.write("stand-in/leftovers", "About a minute ago");
    let backup = home.run_with("backup", &["backups"], &settings).await;
    assert!(backup.worked, "{}", backup.text);
    assert!(!exists(&left).await);
    assert_eq!(volumes().await, "");
    assert!(exists(&server).await && exists(&elsewhere).await);
}

#[tokio::test]
async fn ctrl_c_waits_for_a_swap_that_goes_on_in_the_container() {
    let (home, backup) = backed_up().await;
    // Docker's command ends, but what it started goes on for a while.
    home.break_docker(
        "case \"$*\" in *'swarm_new RENAME TO swarm;'*)\n\
           . \"$STAND_IN/settings\"\n\
           for sql; do :; done\n\
           \"$docker\" exec \"$container\" psql -U swarm -d postgres \\\n\
             -c \"${sql%COMMIT}SELECT pg_sleep(3); COMMIT\" >/dev/null 2>&1 &\n\
           sleep 1; exit 130 ;;\n\
         esac",
    );
    let ended = home.run("restore", &["--replace", &backup]).await;
    assert!(
        !ended.worked && !says_restored(&ended.text),
        "{}",
        ended.text
    );
    let alex = home.sign_in("alex").await;
    assert_eq!(home.names_of_hosts(&alex).await, ["Later", "Tower"]);
}

#[tokio::test]
async fn without_the_key_someone_at_a_terminal_has_to_agree() {
    let (_home, backup) = backed_up().await;
    let new = Installation::new().await;
    for (typed, agrees) in [("\n", false), ("no\n", false), ("yes\n", true)] {
        new.type_in(typed);
        let ended = new
            .run_in_terminal("restore", &["--without-key", &backup])
            .await;
        assert!(
            ended.text.contains("Only go on if nobody else could write"),
            "{}",
            ended.text
        );
        assert_eq!(ended.worked, agrees, "{typed}: {}", ended.text);
        assert_eq!(says_restored(&ended.text), agrees);
        assert_eq!(
            ended.text.contains("Loading the backup"),
            agrees,
            "{}",
            ended.text
        );
    }
}

#[tokio::test]
async fn usage_goes_on_in_the_time_zone_of_the_restored_server() {
    let (home, _) = Installation::with_alex().await;
    let tokyo = "SWARM_TIME_ZONE=Asia/Tokyo\n";
    let settings = format!("SWARM_BACKUPS_TO_KEEP=9\n{tokyo}");
    home.write("deploy/.env", &settings);
    assert!(home.run("start", &[]).await.worked);
    let usage = "INSERT INTO usage (user_id, day, answers, unfinished, input, output, reasoning,
             cache_read, cache_write, unpriced)
         SELECT id, '2026-01-01', 1, 0, 1, 1, 0, 0, 0, false FROM users";
    home.sql("swarm", usage).await;
    assert!(home.run("backup", &["backups"]).await.worked);
    let backup = home.backups().remove(0);
    let backup = backup.to_str().unwrap();
    let key = home.read("deploy/secrets/encryption-key");
    let zone = "SELECT time_zone FROM installation";

    // Someone started the server there first, but nobody has set it up. That isn't a setting.
    let new = Installation::new().await;
    assert!(new.run("start", &[]).await.worked);
    assert_eq!(new.read("deploy/.env"), BERLIN);
    new.type_in(&key);
    new.break_docker("case \"$*\" in *pg_restore*) exit 1 ;; esac");
    let failed = new.run("restore", &[backup]).await;
    assert!(!failed.worked, "{}", failed.text);
    assert_eq!(new.read("deploy/.env"), BERLIN);
    new.break_docker("");
    let restored = new.run("restore", &[backup]).await;
    assert!(restored.worked, "{}", restored.text);
    assert_eq!(new.read("deploy/.env"), settings);
    assert_eq!(new.sql("swarm", zone).await, "Asia/Tokyo");
    assert!(!new.path("deploy/.env.from-backup").exists());

    // Its own settings stay, whatever happens right after the swap.
    let own = "SWARM_BACKUPS_TO_KEEP=5";
    let new = Installation::new().await;
    new.write("deploy/.env", own);
    new.cut_power("swarm_new RENAME", 2);
    let ended = new.run("restore", &["--without-key", backup]).await;
    assert!(!ended.worked, "{}", ended.text);
    new.break_docker("");
    assert!(new.run("start", &[]).await.worked);
    assert_eq!(new.read("deploy/.env"), format!("{own}\n{tokyo}"));
    assert_eq!(new.sql("swarm", zone).await, "Asia/Tokyo");

    // With `--replace`, and back to a backup that never counted anything.
    new.write("deploy/.env", BERLIN);
    new.sql("swarm", "DELETE FROM usage").await;
    assert!(new.run("start", &[]).await.worked);
    assert!(new.run("backup", &["backups"]).await.worked);
    let unused = new.backups().remove(0);
    let replaced = new
        .run("restore", &["--replace", "--without-key", backup])
        .await;
    assert!(replaced.worked, "{}", replaced.text);
    assert_eq!(new.read("deploy/.env"), tokyo);
    let unused = unused.to_str().unwrap();
    let replaced = new
        .run("restore", &["--replace", "--without-key", unused])
        .await;
    assert!(replaced.worked, "{}", replaced.text);
    assert_eq!(new.read("deploy/.env"), tokyo);
}

#[tokio::test]
async fn someone_with_only_a_passkey_counts_and_gets_back_in() {
    let (home, alex) = Installation::with_alex().await;
    let options = alex.ask("/passkeys/start").await;
    let mut laptop = Passkey::new();
    laptop.address = home.address();
    let new = json!({ "name": "Laptop", "credential": laptop.create(&options) });
    done(alex.post("/passkeys", new).await).await;
    done(alex.delete("/password").await).await;
    let made = home.run("backup", &["backups"]).await;
    assert!(made.worked, "{}", made.text);
    let backup = home.backups()[0].to_str().unwrap().to_owned();

    // Nobody loses a server that has people.
    let refused = home.run("restore", &[&backup]).await;
    assert!(
        refused.text.contains("already has a server with people"),
        "{}",
        refused.text
    );
    let restored = home.run("restore", &["--replace", &backup]).await;
    assert!(restored.worked, "{}", restored.text);
    let options = alex.ask("/sign-in/passkey/start").await;
    done(alex.post("/sign-in/passkey", laptop.sign(&options)).await).await;

    // As if the passkey were lost.
    let made = home.run("sign-in-link", &["alex"]).await;
    assert!(made.worked, "{}", made.text);
    let link = made.text.lines().find(|line| line.contains("/setup/"));
    let link = link.unwrap().trim();
    let path = link.strip_prefix(&home.address()).expect(link);
    let browser = Browser::at(&home.url, "");
    done(browser.post(path, choice("", PASSWORD)).await).await;
    let status = browser.json("/status").await;
    assert_eq!(status["user"]["administrator"], true);
    let nobody = home.run("sign-in-link", &["nobody"]).await;
    assert!(!nobody.worked && nobody.text.contains("nobody called nobody"));
    assert!(!home.run("sign-in-link", &[]).await.worked);
}

#[tokio::test]
async fn someone_who_only_has_the_provider_counts_too() {
    let (home, backup) = backed_up().await;
    let gone = "UPDATE users SET password_hash = NULL";
    home.sql("swarm", gone).await;
    let refused = home.run("restore", &[&backup]).await;
    assert!(
        !refused.worked && refused.text.contains("already has a server with people"),
        "{}",
        refused.text
    );
}
