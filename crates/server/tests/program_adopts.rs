//! `oc-swarm adopt` takes over a server that `deploy/start` started from a copy of the source, with a real server and database.
#![cfg(target_os = "linux")]

mod support;

use std::{fs, os::unix::fs::PermissionsExt, path::PathBuf};

use serde_json::json;
use support::{browser::Browser, installation::Installation};

const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";
const OLD_COMMIT: &str = "89abcdef0123456789abcdef0123456789abcdef";
const SAYS: &str = "The program oc-swarm looks after this server now";

/// Alex has a server from a copy of the source, and has just installed the program.
struct Home {
    installation: Installation,
    program: PathBuf,
    common: String,
}

/// Every script of a test finds these outside too, and a real terminal rarely has any.
fn usual_settings(installation: &Installation) -> String {
    format!("SWARM_PORT={}\nSWARM_OPEN_TO=computer\n", installation.port)
}

impl Home {
    async fn new() -> (Self, Browser) {
        let (installation, alex) = Installation::with_alex().await;
        fs::remove_dir_all(installation.kept("")).unwrap();
        installation.write("bin/ip", "#!/bin/sh\n");
        let executable = fs::Permissions::from_mode(0o755);
        fs::set_permissions(installation.path("bin/ip"), executable).unwrap();
        let folder = installation.path("deploy");
        installation.write("stand-in/another", &format!("{}\n", folder.display()));
        installation.write("stand-in/started-as", "oc-swarm server\n");
        installation.write("deploy/.env", &usual_settings(&installation));
        let program = installation.build_program("1.2.3", COMMIT, "");
        let common = installation.read("deploy/common.sh");
        let home = Self {
            installation,
            program,
            common,
        };
        (home, alex)
    }

    async fn works(&self, arguments: &[&str]) -> String {
        let ended = self
            .installation
            .run_program(&self.program, arguments)
            .await;
        assert!(ended.worked, "{arguments:?}: {}", ended.text);
        ended.text
    }

    async fn fails(&self, arguments: &[&str], says: &str) {
        let ended = self
            .installation
            .run_program(&self.program, arguments)
            .await;
        assert!(
            !ended.worked && ended.text.contains(says),
            "{says}: {}",
            ended.text
        );
    }

    /// Nothing that somebody would notice.
    async fn is_as_before(&self) {
        assert_eq!(self.installation.read("deploy/common.sh"), self.common);
        assert!(!self.installation.kept("secrets").exists());
        // There can't be two from the same second.
        let _ = fs::remove_dir_all(self.installation.path("backups"));
        let made = self.installation.run("backup", &["backups"]).await;
        assert!(made.worked, "{}", made.text);
    }

    fn keys(&self) -> [Vec<u8>; 3] {
        ["encryption-key", "database-password", "certificate-key"]
            .map(|name| fs::read(self.installation.path("deploy/secrets").join(name)).unwrap())
    }

    async fn is_adopted(&self, alex: &Browser, keys: &[Vec<u8>; 3]) {
        for (name, key) in ["encryption-key", "database-password", "certificate-key"]
            .iter()
            .zip(keys)
        {
            assert!(
                fs::read(self.installation.kept("secrets").join(name)).unwrap() == *key,
                "{name}"
            );
        }
        assert!(!self.installation.kept("adopting").exists());
        assert!(!self.installation.kept("settings-before-adopting").exists());
        assert!(self.installation.path("deploy/secrets").is_file());
        assert_eq!(alex.json("/people").await[0]["username"], "alex");
        // Otherwise it couldn't start again, such as after a restart of the computer.
        let from = self.installation.read("stand-in/keys-from");
        let ours = self.installation.kept("").canonicalize().unwrap();
        assert_eq!(from.trim(), ours.to_str().unwrap());
        for script in [
            "start",
            "backup",
            "upgrade",
            "sign-in-link",
            "restore",
            "host",
        ] {
            let ended = self.installation.run(script, &["alex"]).await;
            assert!(
                !ended.worked && ended.text.contains(SAYS),
                "{script}: {}",
                ended.text
            );
        }
        self.works(&["backup"]).await;
    }
}

#[tokio::test]
async fn it_takes_over_the_server_with_everything_that_it_has() {
    let (home, alex) = Home::new().await;
    let place = &home.installation;
    support::browser::done(alex.post("/hosts", json!({ "name": "Tower" })).await).await;
    fs::create_dir(place.path("backups")).unwrap();
    let env = place.read("deploy/.env");
    place.write(
        "deploy/.env",
        &format!(
            "{env}SWARM_BACKUP_FOLDER=backups\nSWARM_TIME_ZONE=Asia/Tokyo\nSWARM_PHONES=off\n"
        ),
    );
    let keys = home.keys();
    // Somebody has chosen something for the program already.
    home.works(&["settings", "SWARM_BACKUPS_TO_KEEP=5"]).await;

    let said = home.works(&["adopt"]).await;
    assert!(
        said.contains("This program looks after the server now, with all its data"),
        "{said}"
    );
    assert!(
        said.contains("Careful before you delete that copy: SWARM_BACKUP_FOLDER is still in there"),
        "{said}"
    );
    // Someone turned phones off, and nobody hears of them again.
    assert!(!said.contains("hone"), "{said}");
    home.is_adopted(&alex, &keys).await;
    assert_eq!(place.names_of_hosts(&alex).await, ["Tower"]);
    // The backup went where they always go.
    assert_eq!(place.backups().len(), 1);
    let settings = fs::read_to_string(place.kept(".env")).unwrap();
    for line in [
        "SWARM_TIME_ZONE=Asia/Tokyo",
        "SWARM_BACKUPS_TO_KEEP=5",
        "SWARM_PHONES=off",
    ] {
        assert!(
            settings.lines().any(|one| one == line),
            "{line}: {settings}"
        );
    }
    let zone = "SELECT time_zone FROM installation";
    assert_eq!(place.sql("swarm", zone).await, "Asia/Tokyo");
    let mode = |path: PathBuf| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(place.kept("secrets")), 0o700);

    let said = home.works(&["adopt"]).await;
    assert!(said.contains("There is nothing left to do."), "{said}");
    // Whoever takes back the script still can't start a second server on the same data.
    place.write("deploy/common.sh", &home.common);
    let ended = place.run("start", &[]).await;
    assert!(!ended.worked && ended.text.contains(SAYS), "{}", ended.text);
    assert_eq!(alex.json("/people").await[0]["username"], "alex");
}

#[tokio::test]
async fn it_changes_nothing_if_something_doesnt_fit() {
    let (home, _) = Home::new().await;
    let place = &home.installation;
    let folder = place.folder.path().to_str().unwrap().to_owned();
    home.fails(&["adopt", "/usr"], "isn't a copy of the swarm's source")
        .await;
    place.write("stand-in/started-as", "second server\n");
    home.fails(
        &["adopt"],
        &format!("echo 'SWARM_PROJECT=second' >> '{folder}/deploy/.env'"),
    )
    .await;
    place.write("stand-in/started-as", "oc-swarm server\n");
    place.write("stand-in/port", "9000");
    home.fails(
        &["adopt"],
        &format!("echo 'SWARM_PORT=9000' >> '{folder}/deploy/.env'"),
    )
    .await;
    fs::remove_file(place.path("stand-in/port")).unwrap();
    place.write("stand-in/started-as", "oc-swarm server mine:local\n");
    home.fails(
        &["adopt"],
        &format!("echo 'SWARM_IMAGE=mine:local' >> '{folder}/deploy/.env'"),
    )
    .await;
    place.write(
        "stand-in/started-as",
        "oc-swarm server oc-swarm-server:local\n",
    );
    // It would count now, and nobody would know it any more later.
    let set = [("SWARM_PROJECT", "second")];
    let ended = place
        .run_program_with(&home.program, &["adopt"], &set)
        .await;
    assert!(
        !ended.worked && ended.text.contains("  unset SWARM_PROJECT"),
        "{}",
        ended.text
    );
    // Another one is at it, and would delete the keys that this one copies.
    let lock = fs::File::options()
        .write(true)
        .open(place.kept("update.lock"))
        .unwrap();
    lock.lock().unwrap();
    home.fails(&["adopt"], "runs already, in another terminal")
        .await;
    drop(lock);
    // Such as after its own encryption key was lost.
    fs::create_dir(place.kept("secrets")).unwrap();
    fs::write(place.kept("secrets/certificate-key"), "x").unwrap();
    home.fails(&["adopt"], "There are keys of another server in")
        .await;
    fs::remove_dir_all(place.kept("secrets")).unwrap();
    place.write("deploy/secrets/going-back", "1");
    home.fails(&["adopt"], "A restore or an upgrade isn't finished there")
        .await;
    fs::remove_file(place.path("deploy/secrets/going-back")).unwrap();
    home.is_as_before().await;

    // A server with changes that no version has.
    place.has_downloads();
    let files = place.read("stand-in/address");
    let env = place.read("deploy/.env") + &usual_settings(place);
    place.write(
        "deploy/.env",
        &format!("{env}SWARM_RELEASES_FROM={files}/about\n"),
    );
    fs::create_dir_all(place.path("stand-in/labels")).unwrap();
    let label = "stand-in/labels/oc-swarm-server:local";
    place.write(label, &format!("0.1.0-beta.5+2\n{OLD_COMMIT}\n"));
    home.fails(
        &["adopt"],
        "The server has version 0.1.0-beta.5+2, which isn't all in 1.2.3",
    )
    .await;
    home.is_as_before().await;
    // Such as after somebody took the settings from another computer.
    place.write(label, &format!("0.1.0-beta.5\n{OLD_COMMIT}\n"));
    fs::create_dir_all(place.path("stand-in/files/about/compare")).unwrap();
    let compared = format!("stand-in/files/about/compare/{OLD_COMMIT}...{COMMIT}?per_page=1");
    place.write(&compared, &json!({ "status": "ahead" }).to_string());
    place.write(
        "deploy/.env",
        &format!("{}SWARM_PHONES=yes\n", place.read("deploy/.env")),
    );
    home.works(&["settings", "SWARM_BACKUPS_TO_KEEP=5"]).await;
    let own = fs::read_to_string(place.kept(".env")).unwrap();
    home.fails(&["adopt"], "Set SWARM_PHONES to on or off.")
        .await;
    assert!(!place.kept("adopting").exists());
    // Otherwise, the next try would take what was wrong from here.
    assert_eq!(fs::read_to_string(place.kept(".env")).unwrap(), own);
    place.write(
        "deploy/.env",
        &place.read("deploy/.env").replace("SWARM_PHONES=yes\n", ""),
    );
    home.is_as_before().await;

    let said = home.works(&["adopt", &format!("{folder}/deploy")]).await;
    assert!(
        said.contains("It still has version 0.1.0-beta.5. To bring it to 1.2.3: oc-swarm update"),
        "{said}"
    );
}

#[tokio::test]
async fn keys_that_someone_keeps_there_arent_lost() {
    let (home, alex) = Home::new().await;
    let place = &home.installation;
    // ./deploy/restore --replace puts those of the server from before there, and its backup needs them.
    let earlier = "secrets/before-20261201-101500";
    fs::create_dir(place.path("deploy").join(earlier)).unwrap();
    place.write(
        &format!("deploy/{earlier}/encryption-key"),
        "the earlier key",
    );
    place.write("deploy/secrets/old key", "moved away");
    fs::create_dir_all(place.path("deploy/secrets/mine/more")).unwrap();
    place.write("deploy/secrets/mine/more/.note", "nobody knows this");
    let keys = home.keys();
    // Somebody keeps all of them in another place.
    fs::rename(place.path("deploy/secrets"), place.path("elsewhere")).unwrap();
    std::os::unix::fs::symlink(place.path("elsewhere"), place.path("deploy/secrets")).unwrap();

    let said = home.works(&["adopt"]).await;
    let kept = |name: &str| fs::read_to_string(place.kept(name)).unwrap();
    assert_eq!(
        kept(&format!("{earlier}/encryption-key")),
        "the earlier key"
    );
    assert_eq!(kept("secrets/old key"), "moved away");
    assert_eq!(kept("secrets/mine/more/.note"), "nobody knows this");
    let elsewhere = place.path("elsewhere").canonicalize().unwrap();
    let says = format!("The copy's keys are still in {}", elsewhere.display());
    assert!(said.contains(&says), "{said}");
    assert!(elsewhere.join("encryption-key").exists());
    home.is_adopted(&alex, &keys).await;
}

/// It would lose its keys in the middle.
#[tokio::test]
async fn it_waits_for_an_upgrade_in_the_copy() {
    let (home, alex) = Home::new().await;
    let place = &home.installation;
    let keys = home.keys();
    let waits = format!(
        "#!/bin/sh\ncase $1 in migrate) while [ ! -e '{}' ]; do sleep 0.1; done ;; esac\nexec {} \"$@\"\n",
        place.path("go").display(),
        env!("CARGO_BIN_EXE_swarm-server")
    );
    place.write("next", &waits);
    let executable = fs::Permissions::from_mode(0o755);
    fs::set_permissions(place.path("next"), executable).unwrap();
    place.write("stand-in/next", place.path("next").to_str().unwrap());
    let adopts = async {
        let copy = "SELECT count(*) FROM pg_database WHERE datname = 'swarm_new'";
        while place.sql("postgres", copy).await != "1" {
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        }
        let ended = place.run_program(&home.program, &["adopt"]).await;
        place.write("go", "");
        ended
    };
    let (upgraded, refused) = tokio::join!(place.run("upgrade", &["backups"]), adopts);
    assert!(
        !refused.worked
            && refused
                .text
                .contains("Something there still works on the server."),
        "adopt says: {}\n\nThe upgrade says: {}",
        refused.text,
        upgraded.text
    );
    assert!(refused.text.contains("/deploy/upgrade"), "{}", refused.text);
    assert!(upgraded.worked, "{}", upgraded.text);

    // The power went in the middle of another one.
    place.sql("postgres", "CREATE DATABASE swarm_new").await;
    home.fails(&["adopt"], "dropdb -U swarm swarm_new").await;
    place.sql("postgres", "DROP DATABASE swarm_new").await;
    home.works(&["adopt"]).await;
    home.is_adopted(&alex, &keys).await;
}

/// This program made keys, and then couldn't start its server.
#[tokio::test]
async fn keys_without_a_server_arent_a_server() {
    let (home, alex) = Home::new().await;
    let place = &home.installation;
    let keys = home.keys();
    fs::create_dir_all(place.kept("secrets")).unwrap();
    fs::write(place.kept("secrets/encryption-key"), "never used").unwrap();
    let process = fs::read(place.path("stand-in/process")).unwrap();
    fs::remove_file(place.path("stand-in/process")).unwrap();
    let secrets = place.kept("").canonicalize().unwrap().join("secrets");
    let away = format!("mv '{0}' '{0}-before'", secrets.display());
    home.fails(&["adopt"], &away).await;
    fs::write(place.path("stand-in/process"), process).unwrap();
    fs::rename(&secrets, place.kept("secrets-before")).unwrap();
    home.works(&["adopt"]).await;
    home.is_adopted(&alex, &keys).await;
}

/// The power goes before each use of Docker. One of both looks after the server then, and the same command finishes it.
#[tokio::test]
async fn nothing_is_lost_if_it_ends_in_the_middle() {
    let (home, alex) = Home::new().await;
    let place = &home.installation;
    let keys = home.keys();
    let mut ends = [0; 2];
    for call in 1.. {
        place.cut_power("version", call);
        let ended = place.run_program(&home.program, &["adopt"]).await;
        let reached = place.got_to(call);
        place.break_docker("");
        if !reached {
            assert!(ended.worked, "{}", ended.text);
            break;
        }
        assert!(!ended.worked, "it went on after the cut at {call}");
        let by_program = place.read("deploy/common.sh") != home.common;
        ends[usize::from(by_program)] += 1;
        let from_copy = place.run("backup", &["backups"]).await;
        assert_eq!(
            from_copy.worked, !by_program,
            "at {call}: {}",
            from_copy.text
        );
        if place.kept("adopting").exists() {
            home.fails(&["backup"], "To go on with that: oc-swarm adopt")
                .await;
        } else if by_program {
            // It was done, and Docker starts the server again once the power is back.
            home.works(&["server"]).await;
        }
        home.works(&["adopt"]).await;
        home.is_adopted(&alex, &keys).await;

        // As it was before.
        fs::remove_file(place.path("deploy/secrets")).unwrap();
        fs::rename(place.kept("secrets"), place.path("deploy/secrets")).unwrap();
        fs::remove_dir_all(place.kept("")).unwrap();
        place.write("deploy/common.sh", &home.common);
        let started = place.run("start", &[]).await;
        assert!(started.worked, "{}", started.text);
    }
    println!(
        "ended {} times before and {} times after the change",
        ends[0], ends[1]
    );
    assert!(ends[0] > 5 && ends[1] > 3, "{ends:?}");
    home.is_adopted(&alex, &keys).await;

    // After the keys in the copy were deleted, and before that was written down.
    let folder = place.folder.path().display();
    fs::write(place.kept("adopting"), format!("{folder}\n")).unwrap();
    fs::remove_file(place.path("deploy/secrets")).unwrap();
    home.works(&["adopt"]).await;
    home.is_adopted(&alex, &keys).await;

    // Something came into the copy after its keys were copied. Nothing there may go before somebody has looked at it.
    fs::write(place.kept("adopting"), format!("{folder}\n")).unwrap();
    fs::remove_file(place.path("deploy/secrets")).unwrap();
    fs::create_dir(place.path("deploy/secrets")).unwrap();
    place.write(
        "deploy/secrets/encryption-key",
        std::str::from_utf8(&keys[0]).unwrap(),
    );
    place.write("deploy/secrets/came later", "only here");
    home.fails(&["adopt"], "Nothing was deleted there.").await;
    assert_eq!(place.read("deploy/secrets/came later"), "only here");
    assert!(place.path("deploy/secrets/encryption-key").exists());
    fs::rename(place.path("deploy/secrets/came later"), place.path("away")).unwrap();
    home.works(&["adopt"]).await;
    home.is_adopted(&alex, &keys).await;
}
