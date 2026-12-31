//! The program `oc-swarm` with a real server and database. See `support/compose.sh` for what stands in for Docker.
#![cfg(target_os = "linux")]

mod support;

use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::PathBuf,
};

use support::{
    browser::{Browser, PASSWORD, choice, done},
    installation::{Ended, Installation},
};

const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";

/// A computer that only has this program, version 1.2.3, and where it gets its downloads.
struct Home {
    installation: Installation,
    program: PathBuf,
}

impl Home {
    async fn new() -> Self {
        let installation = Installation::new().await;
        fs::remove_dir_all(installation.path("stand-in/images")).unwrap();
        fs::create_dir(installation.path("stand-in/images")).unwrap();
        installation.has_downloads();
        let from = installation.read("deploy/.env");
        // Not every computer with these tests has it, and the shell would complain with the name of a script.
        installation.write("bin/ip", "#!/bin/sh\n");
        let ip = installation.path("bin/ip");
        fs::set_permissions(ip, fs::Permissions::from_mode(0o755)).unwrap();
        // Nothing here is from a copy of the source.
        fs::remove_dir_all(installation.path("deploy")).unwrap();
        let server = env!("CARGO_BIN_EXE_swarm-server");
        let lines = installation.build_downloads("1.2.3", COMMIT, server, "amd64");
        let program = installation.build_program("1.2.3", COMMIT, &lines);
        let home = Self {
            installation,
            program,
        };
        for setting in from.lines() {
            let saved = home.works(&["settings", setting]).await;
            assert!(saved.contains(&format!("Saved: {setting}\n")), "{saved}");
            // There is no server that could use it.
            assert!(!saved.contains("oc-swarm server"), "{saved}");
        }
        home
    }

    async fn with_alex() -> (Self, Browser) {
        let home = Self::new().await;
        let started = home.works(&["server"]).await;
        let link = &started[started.find("/setup/").expect(&started)..];
        let link = link.lines().next().unwrap().trim();
        let alex = Browser::at(&home.installation.url, "Alex's laptop");
        done(alex.post(link, choice("Alex", PASSWORD)).await).await;
        (home, alex)
    }

    async fn run(&self, arguments: &[&str]) -> Ended {
        self.installation
            .run_program(&self.program, arguments)
            .await
    }

    async fn works(&self, arguments: &[&str]) -> String {
        let ended = self.run(arguments).await;
        assert!(ended.worked, "{arguments:?}: {}", ended.text);
        self.names_no_script(&ended.text);
        ended.text
    }

    async fn fails(&self, arguments: &[&str], says: &str) -> String {
        let ended = self.run(arguments).await;
        assert!(
            !ended.worked && ended.text.contains(says),
            "{arguments:?}: {}",
            ended.text
        );
        self.names_no_script(&ended.text);
        ended.text
    }

    /// Nobody who has the program knows the scripts.
    fn names_no_script(&self, text: &str) {
        for never in ["deploy/", "./", "--build", "versions/"] {
            assert!(!text.contains(never), "{never}: {text}");
        }
    }

    fn backups(&self) -> Vec<PathBuf> {
        let found = fs::read_dir(self.installation.kept("backups"));
        let mut found: Vec<_> = found
            .into_iter()
            .flatten()
            .map(|file| file.unwrap().path())
            .collect();
        found.sort();
        found
    }
}

#[tokio::test]
async fn one_program_starts_and_looks_after_a_server() {
    let home = Home::new().await;
    let kept = |name: &str| home.installation.kept(name);
    assert_eq!(home.works(&["--version"]).await, "oc-swarm 1.2.3\n");
    assert!(
        home.works(&["status"])
            .await
            .contains("Nothing of the swarm is on this computer yet")
    );
    for command in [&["backup"][..], &["sign-in-link", "alex"], &["remove"]] {
        home.fails(command, "To start one: oc-swarm server").await;
    }

    let started = home.works(&["server"]).await;
    assert!(
        started.contains("Downloading the server, version 1.2.3."),
        "{started}"
    );
    assert!(started.contains("OpenCode Swarm is ready at"), "{started}");
    let link = &started[started.find("/setup/").unwrap()..];
    let alex = Browser::at(&home.installation.url, "Alex's laptop");
    done(
        alex.post(
            link.lines().next().unwrap().trim(),
            choice("Alex", PASSWORD),
        )
        .await,
    )
    .await;
    for (name, mode) in [
        ("", 0o700),
        ("secrets", 0o700),
        ("versions", 0o700),
        (".env", 0o600),
    ] {
        let found = fs::metadata(kept(name)).unwrap().permissions().mode();
        assert_eq!(found & 0o777, mode, "{name}");
    }

    let status = home.works(&["status"]).await;
    let address = format!("Address: {}", home.installation.url);
    for line in [
        "oc-swarm 1.2.3",
        "Server: runs, version 1.2.3",
        &address,
        "To make one: oc-swarm backup",
    ] {
        assert!(status.contains(line), "{line}: {status}");
    }

    // Starting again changes nothing, and keeps the keys.
    let key = fs::read(kept("secrets/encryption-key")).unwrap();
    home.works(&["server"]).await;
    assert_eq!(fs::read(kept("secrets/encryption-key")).unwrap(), key);
    assert_eq!(alex.json("/people").await[0]["username"], "alex");

    let shown = home.works(&["backup", "--show-key"]).await;
    assert!(shown.contains(&String::from_utf8(key).unwrap()));
    let made = home.works(&["backup"]).await;
    assert!(made.contains("Another disk is better."), "{made}");
    assert_eq!(home.backups().len(), 1);
    let status = home.works(&["status"]).await;
    assert!(
        status.contains(&format!("Newest backup: {}", home.backups()[0].display())),
        "{status}"
    );
    let elsewhere = home.installation.path("another disk");
    let made = home.works(&["backup", elsewhere.to_str().unwrap()]).await;
    assert!(!made.contains("Another disk"), "{made}");
    assert_eq!(fs::read_dir(elsewhere).unwrap().count(), 1);
    home.fails(
        &["backup", kept("secrets").to_str().unwrap()],
        "which has the encryption key",
    )
    .await;

    let link = home.works(&["sign-in-link", "alex"]).await;
    assert!(link.contains("/setup/"), "{link}");
    home.fails(&["sign-in-link", "nobody"], "nobody called nobody")
        .await;
}

#[tokio::test]
async fn beside_the_server_only_the_newest_backups_stay() {
    let (home, _) = Home::with_alex().await;
    let mut made = Vec::new();
    for _ in 0..4 {
        home.works(&["backup"]).await;
        made.push(home.backups().pop().unwrap());
        // Their names have the second.
        tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
    }
    assert_eq!(home.backups(), made[1..]);

    // While one of them is restored, none of them goes.
    let oldest = made[1].to_str().unwrap();
    let restored = home.works(&["restore", "--replace", oldest]).await;
    assert_eq!(home.backups().len(), 4);
    assert!(restored.contains("Another disk is better."), "{restored}");
    assert!(!restored.contains("only the newest"), "{restored}");
    home.works(&["settings", "SWARM_BACKUPS_TO_KEEP=5"]).await;
    home.works(&["backup"]).await;
    assert_eq!(home.backups().len(), 5);
}

#[tokio::test]
async fn a_backup_moves_to_a_new_computer() {
    let (home, _) = Home::with_alex().await;
    home.works(&["backup"]).await;
    let new = Home::new().await;
    let key = fs::read_to_string(home.installation.kept("secrets/encryption-key")).unwrap();
    new.installation.type_in(&key);
    // From the folder where someone is, and not from that of the program.
    fs::copy(&home.backups()[0], new.installation.path("-one.backup")).unwrap();
    let restored = new.works(&["restore", "--", "-one.backup"]).await;
    assert!(
        restored.contains("is restored. Starting the server."),
        "{restored}"
    );
    assert!(
        restored.contains("oc-swarm sign-in-link <username>"),
        "{restored}"
    );
    let alex = new.installation.sign_in("alex").await;
    assert_eq!(alex.json("/people").await[0]["username"], "alex");
    assert_eq!(
        fs::read_to_string(new.installation.kept("secrets/encryption-key")).unwrap(),
        key
    );
    let again = new.installation.path("-one.backup");
    let refused = new
        .fails(
            &["restore", again.to_str().unwrap()],
            "already has a server with people",
        )
        .await;
    assert!(
        refused.contains("  oc-swarm restore --replace "),
        "{refused}"
    );
}

#[tokio::test]
async fn settings_change_without_looking_for_a_file() {
    let home = Home::new().await;
    let file = home.installation.kept(".env");
    let before = fs::read_to_string(&file).unwrap();
    for (setting, why) in [
        ("SWARM_PROT=9000", "There is no setting SWARM_PROT."),
        ("SWARM_PROT", "There is no setting SWARM_PROT."),
        ("SWARM_PORT=\"9000", "can't have quotes"),
        ("SWARM_PORT=1\nSWARM_URL=x", "several lines"),
    ] {
        home.fails(&["settings", setting], why).await;
        assert_eq!(fs::read_to_string(&file).unwrap(), before);
    }
    home.works(&["settings", "SWARM_TLS_CERT=my files/$cert.pem"])
        .await;
    let there = home.installation.path("my files/$cert.pem");
    let shown = home.works(&["settings", "SWARM_TLS_CERT"]).await;
    assert!(
        shown.trim_end().ends_with("/my files/$cert.pem") && there.is_absolute(),
        "{shown}"
    );
    home.works(&["settings", "SWARM_TLS_CERT="]).await;
    assert_eq!(fs::read_to_string(&file).unwrap(), before);

    home.works(&["server"]).await;
    let saved = home
        .works(&["settings", "SWARM_TIME_ZONE=Asia/Tokyo"])
        .await;
    assert!(saved.contains("To use it, run: oc-swarm server"), "{saved}");
    home.works(&["server"]).await;
    let zone = "SELECT time_zone FROM installation";
    assert_eq!(home.installation.sql("swarm", zone).await, "Asia/Tokyo");
    assert!(
        home.works(&["settings"])
            .await
            .contains("\n  SWARM_TIME_ZONE=Asia/Tokyo\n")
    );
    // Docker has the data under that name.
    home.fails(
        &["settings", "SWARM_PROJECT=other"],
        "can't change any more",
    )
    .await;
}

#[tokio::test]
async fn removing_the_server_only_deletes_its_data_if_someone_says_so() {
    let (home, _) = Home::with_alex().await;
    let kept = |name: &str| home.installation.kept(name);
    let deleted = home.installation.path("stand-in/deleted");
    home.works(&["backup"]).await;
    // Nobody can answer.
    home.fails(&["remove"], "run it in a terminal").await;
    let remove = async |typed: &str| {
        home.installation.type_in(typed);
        home.installation
            .run_program_in_terminal(&home.program, "remove")
            .await
    };
    let stays = remove("no\n").await;
    assert!(
        !stays.worked && stays.text.contains("Nothing was changed."),
        "{}",
        stays.text
    );
    assert!(home.works(&["status"]).await.contains("Server: runs"));

    let removed = remove("remove\n\n").await;
    assert!(
        removed.worked && removed.text.contains("The data stays."),
        "{}",
        removed.text
    );
    home.names_no_script(&removed.text);
    assert!(kept("secrets/encryption-key").exists() && !deleted.exists());
    assert!(
        home.works(&["status"])
            .await
            .contains("To start it: oc-swarm server")
    );
    // Everything comes back.
    home.works(&["server"]).await;
    home.installation.sign_in("alex").await;

    home.installation.write("stand-in/phones", "");
    let removed = remove("remove\ndelete\n").await;
    assert!(
        removed.worked && removed.text.contains("All data of the server is deleted"),
        "{}",
        removed.text
    );
    assert!(!kept("secrets").exists() && !kept(".env").exists() && deleted.exists());
    assert_eq!(home.backups().len(), 1);
}

#[tokio::test]
async fn a_lost_encryption_key_can_be_replaced_by_someone_who_says_so() {
    let (home, _) = Home::with_alex().await;
    let place = &home.installation;
    let key = place.kept("secrets/encryption-key");
    let had = fs::read(&key).unwrap();
    let option = "server --replace-encryption-key";
    place.type_in("replace\n");
    let refused = place.run_program_in_terminal(&home.program, option).await;
    assert!(
        !refused.worked && refused.text.contains("The server has its encryption key"),
        "{}",
        refused.text
    );

    fs::remove_file(&key).unwrap();
    let folder = place.kept("").canonicalize().unwrap();
    place.write("stand-in/another", &format!("{}\n", folder.display()));
    home.fails(&["server"], "oc-swarm server --replace-encryption-key")
        .await;
    assert!(!key.exists());
    // Also if only the data is left, such as after `oc-swarm remove`.
    let another = place.path("stand-in/another");
    fs::rename(&another, place.path("stand-in/kept")).unwrap();
    home.fails(&["server"], "oc-swarm server --replace-encryption-key")
        .await;
    assert!(!key.exists());
    fs::rename(place.path("stand-in/kept"), another).unwrap();
    place.type_in("no\n");
    let stays = place.run_program_in_terminal(&home.program, option).await;
    assert!(
        !stays.worked && stays.text.contains("Nothing was changed.") && !key.exists(),
        "{}",
        stays.text
    );
    // It gets a new one, and then can't go on. The same command has to work again.
    place.write("stand-in/taken", &place.port.to_string());
    place.type_in("replace\n");
    let stays = place.run_program_in_terminal(&home.program, option).await;
    assert!(
        !stays.worked && stays.text.contains("is taken by another program") && !key.exists(),
        "{}",
        stays.text
    );
    fs::remove_file(place.path("stand-in/taken")).unwrap();
    place.type_in("replace\n");
    let replaced = place.run_program_in_terminal(&home.program, option).await;
    assert!(
        replaced.worked && replaced.text.contains("The new encryption key is in use."),
        "{}",
        replaced.text
    );
    assert_ne!(fs::read(&key).unwrap(), had);
    place.sign_in("alex").await;
    home.works(&["backup"]).await;
}

/// New keys don't open the database of a server that is there already.
#[tokio::test]
async fn a_server_from_somewhere_else_keeps_its_keys() {
    let home = Home::new().await;
    for (folder, says) in [
        (
            "/home/riley/oc-swarm/deploy",
            "  oc-swarm adopt '/home/riley/oc-swarm'",
        ),
        (
            "/root/.local/share/oc-swarm",
            "in /root/.local/share/oc-swarm. It belongs to root. Run the same command with sudo",
        ),
    ] {
        home.installation
            .write("stand-in/another", &format!("{folder}\n"));
        for command in [&["server"][..], &["restore", "one.backup"]] {
            let ended = home.run(command).await;
            assert!(!ended.worked && ended.text.contains(says), "{}", ended.text);
            assert!(
                ended.text.contains("Nothing was changed."),
                "{}",
                ended.text
            );
            assert!(!home.installation.kept("secrets/encryption-key").exists());
        }
        // Not that there is none, which would frighten whoever only forgot sudo.
        home.fails(&["backup"], says).await;
        let status = home.works(&["status"]).await;
        assert!(
            status.contains(says) && !status.contains("Nothing of the swarm"),
            "{status}"
        );
    }
}

/// Root may have a server then, which only Docker knows.
#[tokio::test]
async fn whoever_may_not_use_docker_hears_that_and_not_that_there_is_nothing() {
    let home = Home::new().await;
    home.installation
        .break_docker("echo 'permission denied while trying to connect to the socket' >&2; exit 1");
    let as_root = format!("sudo {}", home.program.display());
    for command in [&["server"][..], &["backup"], &["restore", "one.backup"]] {
        let said = home.fails(command, "You may not use Docker here").await;
        assert!(said.contains(&as_root), "{said}");
    }
    let status = home.works(&["status"]).await;
    assert!(status.contains(&format!("{as_root} status")), "{status}");
    assert!(!status.contains("Nothing of the swarm"), "{status}");

    // A host needs root anyway. sudo doesn't look where someone's own programs are, so it gets the whole path. The
    // places to download from are in this user's folder, which root doesn't read.
    home.installation
        .write("bin/sudo", "#!/bin/sh\necho \"as root: $*\"\n");
    let sudo = home.installation.path("bin/sudo");
    fs::set_permissions(sudo, fs::Permissions::from_mode(0o755)).unwrap();
    let host = ["host", "https://192.168.1.20:8080", "--fingerprint", "3f9a"];
    let said = home.works(&host).await;
    assert!(
        said.contains("as root: -H env SWARM_IMAGES_FROM="),
        "{said}"
    );
    let command = format!("{} {}\n", home.program.display(), host.join(" "));
    assert!(said.ends_with(&command), "{said}");
}

#[tokio::test]
async fn a_program_without_downloads_says_so_before_it_changes_anything() {
    let home = Home::new().await;
    let own = home
        .installation
        .build_program("0.0.0+01234567", COMMIT, "");
    home.installation
        .write("bin/sudo", "#!/bin/sh\necho 'It asked for a password'\n");
    let sudo = home.installation.path("bin/sudo");
    fs::set_permissions(sudo, fs::Permissions::from_mode(0o755)).unwrap();
    for command in [
        &["host"][..],
        &["host", "https://192.168.1.20:8080"],
        &["update"],
    ] {
        let ended = home.installation.run_program(&own, command).await;
        let text = &ended.text;
        assert!(!ended.worked, "{text}");
        for says in [
            "Somebody built this program themselves",
            "Nothing was changed.",
            "https://ocswarm.com/install.sh",
        ] {
            assert!(text.contains(says), "{command:?}: {text}");
        }
        assert!(!text.contains("password"), "{text}");
    }
    assert!(!home.installation.kept("versions").exists());
}

#[tokio::test]
async fn it_never_uses_what_others_could_have_put_there() {
    let home = Home::new().await;
    // Someone else could read the keys in there.
    let kept = home.installation.kept("");
    fs::set_permissions(&kept, fs::Permissions::from_mode(0o755)).unwrap();
    home.works(&["settings", "SWARM_PORT="]).await;
    assert_eq!(
        fs::metadata(&kept).unwrap().permissions().mode() & 0o777,
        0o700
    );

    // A script that isn't the one of this version is written again, and never runs.
    home.works(&["server"]).await;
    let version = fs::read_dir(home.installation.kept("versions"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    fs::write(version.join("deploy/start"), "#!/bin/sh\necho other\n").unwrap();
    assert!(!home.works(&["server"]).await.contains("other\n"));

    // The folder of another user, behind a link of one's own.
    let mine = home.installation.path("my data");
    fs::rename(&mine, home.installation.path("before")).unwrap();
    fs::create_dir(&mine).unwrap();
    symlink("/etc", mine.join("oc-swarm")).unwrap();
    home.fails(&["server"], "belongs to another user").await;
}
