//! What `deploy/start` decides about the network. Docker and the computer's network are
//! stand-ins here, because neither may change for a test.

use std::{fs, os::unix::fs::PermissionsExt, path::Path, process::Command};

use tempfile::TempDir;

const FINGERPRINT: &str = "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";

struct Computer {
    folder: TempDir,
}

struct Started {
    worked: bool,
    text: String,
    /// What Compose got to know.
    settings: String,
}

impl Computer {
    /// The first address is the one that leads to the internet.
    fn with(addresses: &[(&str, &str)]) -> Self {
        let computer = Self {
            folder: tempfile::tempdir().unwrap(),
        };
        let from = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deploy");
        fs::create_dir_all(computer.path("deploy")).unwrap();
        fs::create_dir_all(computer.path("bin")).unwrap();
        for name in [
            "start",
            "common.sh",
            "ready-made.sh",
            "upgrade",
            "backup",
            "restore",
            "host",
            "sign-in-link",
        ] {
            fs::copy(from.join(name), computer.path("deploy").join(name)).unwrap();
        }
        let usual = addresses.first().map(|(_, address)| {
            format!("echo '1.1.1.1 via 192.168.1.1 dev eth0 src {address} uid 1000'")
        });
        let all = addresses.iter().enumerate().map(|(n, (name, address))| {
            format!("echo '{n}: {name}    inet {address}/24 brd 192.168.1.255 scope global {name}'")
        });
        let all: Vec<_> = all.collect();
        computer.program(
            "ip",
            &format!(
                "case $* in *route*) {} ;; *) {} ;; esac",
                usual.unwrap_or(":".into()),
                if all.is_empty() {
                    ":".into()
                } else {
                    all.join("; ")
                }
            ),
        );
        computer.program("hostname", "echo Home-Server.example");
        computer.program("scutil", "exit 1");
        computer.program("readlink", "exit 1");
        computer.program(
            "docker",
            r#"echo "$*" >> ../compose; env | grep ^SWARM_ | sort > ../settings"#,
        );
        computer.program(
            "curl",
            &format!(r#"echo '{{"setUp":true,"fingerprint":"{FINGERPRINT}","user":null}}'"#),
        );
        computer
    }

    fn path(&self, name: &str) -> std::path::PathBuf {
        self.folder.path().join(name)
    }

    fn program(&self, name: &str, script: &str) {
        let path = self.path("bin").join(name);
        fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn start(&self, settings: &[(&str, &str)]) -> Started {
        self.run("start", &[], settings)
    }

    /// What Docker was asked for since the last time.
    fn asked(&self) -> Vec<String> {
        let asked = fs::read_to_string(self.path("compose")).unwrap();
        fs::remove_file(self.path("compose")).unwrap();
        asked.lines().map(str::to_owned).collect()
    }

    fn run(&self, script: &str, arguments: &[&str], settings: &[(&str, &str)]) -> Started {
        let bin = self.path("bin");
        let output = Command::new("sh")
            .arg(self.path("deploy").join(script))
            .args(arguments)
            .env_clear()
            .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
            .envs(settings.iter().copied())
            .output()
            .unwrap();
        Started {
            worked: output.status.success(),
            text: String::from_utf8([output.stdout, output.stderr].concat()).unwrap(),
            settings: fs::read_to_string(self.path("settings")).unwrap_or_default(),
        }
    }
}

impl Started {
    #[track_caller]
    fn has(&self, name: &str, value: &str) {
        assert!(self.worked, "{}", self.text);
        let line = format!("{name}={value}");
        let found = self.settings.lines().any(|one| one == line);
        assert!(found, "no {line} in\n{}", self.settings);
    }
}

#[test]
fn opens_to_a_private_network_with_https() {
    let home = Computer::with(&[
        ("eth0", "192.168.1.20"),
        ("docker0", "172.17.0.1"),
        ("br-1a2b3c", "172.18.0.1"),
        // The one of sandboxes, if this computer is a host too.
        ("swarmf1ac5366bd", "172.19.0.1"),
        ("tailscale0", "100.101.102.103"),
    ]);
    let started = home.start(&[]);
    started.has("SWARM_PUBLISH", "0.0.0.0");
    started.has("SWARM_URL", "https://192.168.1.20:8080");
    started.has(
        "SWARM_CERTIFICATE_NAMES",
        "localhost,home-server,home-server.local,home-server.example,127.0.0.1,192.168.1.20,\
         100.101.102.103",
    );
    let shown = started.text;
    assert!(shown.contains("ready at https://192.168.1.20:8080"));
    assert!(shown.contains("0011 2233 4455"), "{shown}");

    // The key is made once.
    let key = || fs::read_to_string(home.path("deploy/secrets/certificate-key")).unwrap();
    let first = key();
    assert_eq!(first.len(), 64);
    home.start(&[("SWARM_PORT", "9000")])
        .has("SWARM_URL", "https://192.168.1.20:9000");
    assert_eq!(key(), first);
}

#[test]
fn one_setting_limits_it_to_this_computer() {
    let home = Computer::with(&[("eth0", "192.168.1.20")]);
    let local = |started: Started| {
        started.has("SWARM_PUBLISH", "127.0.0.1");
        started.has("SWARM_URL", "http://localhost:8080");
        assert!(!started.text.contains("same network"));
    };
    local(home.start(&[("SWARM_OPEN_TO", "computer")]));
    fs::write(home.path("deploy/.env"), "SWARM_OPEN_TO=\"computer\"\n").unwrap();
    local(home.start(&[]));
    let typo = home.start(&[("SWARM_OPEN_TO", "netwrok")]);
    assert!(!typo.worked && typo.text.contains("network or computer"));
}

#[test]
fn a_public_address_keeps_it_closed_until_someone_chooses() {
    for public in ["203.0.113.9", "172.32.0.1", "100.128.0.1", "11.0.0.1"] {
        // Also if the usual address is private.
        let rented = Computer::with(&[("eth0", "10.0.0.5"), ("eth1", public)]);
        let started = rented.start(&[]);
        started.has("SWARM_PUBLISH", "127.0.0.1");
        started.has("SWARM_URL", "http://localhost:8080");
        assert!(started.text.contains(public) && started.text.contains("SWARM_OPEN_TO=network"));
        let chosen = rented.start(&[("SWARM_OPEN_TO", "network")]);
        chosen.has("SWARM_PUBLISH", "0.0.0.0");
        chosen.has("SWARM_URL", "https://10.0.0.5:8080");
    }
    let offline = Computer::with(&[]).start(&[]);
    offline.has("SWARM_PUBLISH", "127.0.0.1");
}

#[test]
fn days_begin_in_the_time_zone_of_the_computer() {
    let home = Computer::with(&[("eth0", "192.168.1.20")]);
    let saved = || fs::read_to_string(home.path("deploy/.env")).unwrap_or_default();
    // It can't tell, so Compose uses UTC.
    home.start(&[]).has("SWARM_TIME_ZONE", "");
    assert_eq!(saved(), "");

    fs::write(home.path("deploy/.env"), "SWARM_PORT=9000").unwrap();
    home.program(
        "readlink",
        "echo /var/db/timezone/zoneinfo/America/New_York",
    );
    home.start(&[]).has("SWARM_TIME_ZONE", "America/New_York");
    let once = "SWARM_PORT=9000\nSWARM_TIME_ZONE=America/New_York\n";
    assert_eq!(saved(), once);
    // Travelling changes nothing, but its owner can.
    home.program("readlink", "echo ../usr/share/zoneinfo/Europe/Berlin");
    home.start(&[]).has("SWARM_TIME_ZONE", "America/New_York");
    assert_eq!(saved(), once);
    fs::write(home.path("deploy/.env"), "SWARM_TIME_ZONE=Asia/Tokyo\n").unwrap();
    home.start(&[]).has("SWARM_TIME_ZONE", "Asia/Tokyo");
}

#[test]
fn eight_more_ports_show_previews() {
    let home = Computer::with(&[("eth0", "192.168.1.20")]);
    for open_to in ["network", "computer"] {
        let started = home.start(&[("SWARM_OPEN_TO", open_to)]);
        started.has("SWARM_PREVIEW_RANGE", "28080-28087");
        let all = "28080,28081,28082,28083,28084,28085,28086,28087";
        started.has("SWARM_PREVIEW_PORTS", all);
    }
    let compose = fs::read_to_string(home.path("compose")).unwrap();
    assert!(compose.contains("-f previews.yaml"));
    let started = home.start(&[("SWARM_PREVIEW_PORT", "30000")]);
    started.has("SWARM_PREVIEW_RANGE", "30000-30007");
    for wrong in ["80", "65529", "no", "8080x", "999999999999"] {
        let started = home.start(&[("SWARM_PREVIEW_PORT", wrong)]);
        assert!(!started.worked && started.text.contains("SWARM_PREVIEW_PORT"));
    }
    let started = home.start(&[("SWARM_PORT", "28083")]);
    assert!(!started.worked && started.text.contains("Port 28083"));
}

#[test]
fn an_own_address_or_certificate_stays_as_it_is() {
    let home = Computer::with(&[("eth0", "192.168.1.20")]);
    let url = ("SWARM_URL", "https://swarm.example");
    let proxied = home.start(&[url]);
    proxied.has("SWARM_PUBLISH", "127.0.0.1");
    proxied.has("SWARM_URL", "https://swarm.example");
    assert!(!proxied.settings.contains("CERTIFICATE_NAMES"));
    // Previews need another name there.
    assert!(!proxied.settings.contains("PREVIEW"));
    // That would be plain HTTP.
    let open = home.start(&[url, ("SWARM_OPEN_TO", "network")]);
    assert!(!open.worked && open.text.contains("proxy"));

    let (certificate, key) = (home.path("mine.pem"), home.path("mine-key.pem"));
    fs::write(&certificate, "certificate").unwrap();
    fs::write(&key, "key").unwrap();
    let certificate = ("SWARM_TLS_CERT", certificate.to_str().unwrap());
    let key = ("SWARM_TLS_KEY", key.to_str().unwrap());
    let own = home.start(&[url, certificate, key]);
    own.has("SWARM_PUBLISH", "0.0.0.0");
    own.has("SWARM_URL", "https://swarm.example");
    assert!(!own.settings.contains("CERTIFICATE_NAMES"));
    let compose = fs::read_to_string(home.path("compose")).unwrap();
    assert!(compose.contains("-f own-certificate.yaml") && !compose.contains("previews"));
    let copy = home.path("deploy/secrets/tls-key");
    assert_eq!(fs::read_to_string(copy).unwrap(), "key");
    assert!(!home.start(&[certificate, key]).worked);
    assert!(!home.start(&[url, certificate]).worked);
}

#[test]
fn people_choose_among_several_addresses() {
    // Many on the card that leads to the internet, and the right one is on the other.
    let many: Vec<_> = (20..39).map(|n| format!("192.168.1.{n}")).collect();
    let mut cards: Vec<_> = many.iter().map(|one| ("eth0", one.as_str())).collect();
    cards.push(("eth1", "10.0.0.5"));
    let home = Computer::with(&cards);
    let started = home.start(&[]);
    started.has("SWARM_URL", "https://192.168.1.20:8080");
    let all = format!("127.0.0.1,{},10.0.0.5", many.join(","));
    assert!(started.settings.contains(&all), "{}", started.settings);
    let shown = "\nHosts and people get the address 192.168.1.20, because this computer uses it for the internet.\n\
        That may be the wrong one, because there are others:\n  \
        eth0: 192.168.1.21 192.168.1.22 192.168.1.23 192.168.1.24 and 14 more\n  \
        eth1: 10.0.0.5\n\
        To choose, put the right one into deploy/.env after SWARM_ADDRESS= and start again.\n";
    assert!(started.text.contains(shown), "{}", started.text);
    for chosen in ["10.0.0.5", "Tower.example"] {
        let started = home.start(&[("SWARM_ADDRESS", chosen)]);
        let chosen = chosen.to_lowercase();
        started.has("SWARM_URL", &format!("https://{chosen}:8080"));
        assert!(started.settings.contains(&format!("127.0.0.1,{chosen},")));
        assert!(!started.text.contains("others"), "{}", started.text);
    }
    for wrong in ["https://192.168.1.21", "192.168.1.21:8080", "a b"] {
        let started = home.start(&[("SWARM_ADDRESS", wrong)]);
        assert!(!started.worked && started.text.contains("Set SWARM_ADDRESS"));
    }
    let one = Computer::with(&[("eth0", "192.168.1.20")]).start(&[]);
    assert!(!one.text.contains("SWARM_ADDRESS"), "{}", one.text);
}

#[test]
fn it_says_if_the_server_wouldnt_be_back_after_a_restart() {
    let home = Computer::with(&[("eth0", "192.168.1.20")]);
    for (state, says) in [("disabled", true), ("enabled", false), ("not-found", false)] {
        home.program("systemctl", &format!("echo {state}; [ {state} = enabled ]"));
        let started = home.start(&[]);
        assert!(started.worked, "{}", started.text);
        let said = started.text.contains("sudo systemctl enable docker");
        assert_eq!(said, says, "{state}: {}", started.text);
    }
    // Docker without root has a service of its own.
    home.program("systemctl", "echo disabled; exit 1");
    let rootless = ("DOCKER_HOST", "unix:///run/user/1000/docker.sock");
    assert!(!home.start(&[rootless]).text.contains("systemctl"));
}

#[test]
fn it_says_what_a_busy_computer_lacks() {
    let home = Computer::with(&[("eth0", "192.168.1.20")]);
    let fails = |when: &str, says: &str| {
        let script = format!("case \"$*\" in {when}) echo '{says}' >&2; exit 1 ;; esac");
        home.program("docker", &script);
        let started = home.start(&[]);
        assert!(!started.worked);
        started.text
    };
    let taken = "Error: Bind for 0.0.0.0:8080 failed: port is already allocated";
    let text = fails("run*:8080:8080*", taken);
    assert!(text.contains("SWARM_PORT=9000"), "{text}");
    let full = "Error: all predefined address pools have been fully subnetted";
    let text = fails("*' up -d server database'", full);
    assert!(text.contains(full) && text.contains("docker network ls"));
    // Someone runs it with sudo in their own copy. Without a version, it can only build.
    home.program(
        "git",
        "echo 'fatal: detected dubious ownership' >&2; exit 128",
    );
    let text = fails("'image inspect'*|*' build '*", "no");
    assert!(
        text.contains("To download instead, run this as that one"),
        "{text}"
    );
}

/// The program `oc-swarm` keeps the scripts of each version apart from the keys, and people never see them.
#[test]
fn with_the_program_the_keys_are_elsewhere_and_messages_name_its_commands() {
    let home = Computer::with(&[("eth0", "192.168.1.20"), ("eth1", "10.0.0.5")]);
    // As on a Mac.
    let folder = home.path("Application Support");
    fs::create_dir(&folder).unwrap();
    let folder = fs::canonicalize(folder).unwrap();
    let ours = ("SWARM_FOLDER", folder.to_str().unwrap());
    let sum = "0".repeat(64);
    let release = format!(
        "version 1.2.3\ncommit 0123abcd\n{}",
        ["server", "builder", "worker"]
            .map(|part| format!("download {part} amd64 sha256:{sum} 1000000\n"))
            .concat()
    );
    fs::write(home.path("deploy/release.txt"), &release).unwrap();
    fs::write(folder.join(".env"), "SWARM_PORT=9000\n").unwrap();
    home.program(
        "docker",
        &format!(
            r#"echo "$PWD: $*" >> {}/compose; env | grep ^SWARM_ | sort > {}/settings"#,
            home.folder.path().display(),
            home.folder.path().display()
        ),
    );
    let said = |ended: &Started| {
        for never in ["deploy/", "./", "--build", "git "] {
            assert!(!ended.text.contains(never), "{never}: {}", ended.text);
        }
    };

    let started = home.start(&[ours]);
    started.has("SWARM_URL", "https://192.168.1.20:9000");
    started.has("SWARM_VERSION", "1.2.3");
    started.has("SWARM_COMMIT", "0123abcd");
    assert!(
        started
            .text
            .contains("oc-swarm settings SWARM_ADDRESS=10.0.0.5\n"),
        "{}",
        started.text
    );
    said(&started);
    assert!(folder.join("secrets/encryption-key").exists());
    assert!(!home.path("deploy/secrets").exists());
    // Compose finds its files beside the scripts, and the keys and settings in the other folder.
    let scripts = fs::canonicalize(home.path("deploy")).unwrap();
    let up = format!(
        "{}: compose -p oc-swarm --project-directory {} -f compose.yaml -f previews.yaml \
         -f phones-port.yaml -f phones.yaml up -d server database",
        scripts.display(),
        folder.display()
    );
    let asked = home.asked();
    assert!(asked.contains(&up), "{asked:#?}");

    for (script, arguments, says) in [
        ("backup", &["/x/secrets/.."][..], ""),
        (
            "restore",
            &[],
            "Say which backup: oc-swarm restore /path/to/file.backup",
        ),
        ("sign-in-link", &[], "Usage: oc-swarm sign-in-link"),
        (
            "host",
            &["https://a.test", "a-code"],
            "For all options: oc-swarm host --help",
        ),
        ("host", &["--help"], "\noc-swarm host --remove\n"),
    ] {
        let ended = home.run(script, arguments, &[ours]);
        assert!(ended.text.contains(says), "{script}: {}", ended.text);
        said(&ended);
    }
    fs::remove_dir_all(folder.join("secrets")).unwrap();
    let none = home.run("backup", &[], &[ours]);
    assert!(
        none.text.contains("Start it with oc-swarm server."),
        "{}",
        none.text
    );

    // Whoever built the program themselves gets nothing that wasn't checked, and it has no source to build from.
    home.program(
        "docker",
        "case \"$*\" in 'image inspect'*) exit 1 ;; version*) echo amd64 ;; esac",
    );
    for (release, why) in [
        (
            "version 1.2.3\ncommit 0123abcd\n",
            "somebody built this program themselves",
        ),
        (
            &release.replace("amd64", "arm64"),
            "version 1.2.3 has no download for this computer (amd64)",
        ),
    ] {
        fs::write(home.path("deploy/release.txt"), release).unwrap();
        let refused = home.start(&[ours]);
        assert!(!refused.worked);
        for words in [
            why,
            "Nothing was started.",
            "https://github.com/briandilley/oc-swarm",
        ] {
            assert!(refused.text.contains(words), "{words}: {}", refused.text);
        }
    }
}

const NAME: (&str, &str) = ("SWARM_PREVIEW_NAME", "swarm-previews.example");
const URL: (&str, &str) = ("SWARM_URL", "https://swarm.example");

#[test]
fn previews_can_have_a_name_of_their_own() {
    let home = Computer::with(&[("eth0", "192.168.1.20")]);
    let ports = "28080,28081,28082,28083,28084,28085,28086,28087";
    let proxied = home.start(&[URL, NAME]);
    proxied.has("SWARM_PREVIEW_NAME", "swarm-previews.example");
    proxied.has("SWARM_PREVIEW_PORTS", ports);
    proxied.has("SWARM_PUBLISH", "127.0.0.1");
    // The proxy has the ports, so nothing else may open them, or ask whether they are free.
    assert!(!proxied.settings.contains("SWARM_PREVIEW_RANGE"));
    let asked = home.asked();
    assert!(
        !asked
            .iter()
            .any(|one| one.contains("previews.yaml") || one.contains(":28080"))
    );
    let files = "compose -p oc-swarm -f compose.yaml -f preview-name.yaml";
    let check = format!("{files} run --rm -T --no-deps server check-settings");
    let check = asked.iter().position(|one| *one == check).unwrap();
    let up = asked
        .iter()
        .position(|one| *one == format!("{files} -f phones.yaml up -d server database"));
    assert!(check < up.unwrap());
    let moved = home.start(&[URL, NAME, ("SWARM_PREVIEW_PORT", "30000")]);
    assert!(moved.settings.contains("SWARM_PREVIEW_PORTS=30000,30001,"));

    // With a certificate of its own, the server has the ports itself.
    fs::write(home.path("mine.pem"), "both").unwrap();
    let mine = home.path("mine.pem");
    let mine = mine.to_str().unwrap();
    home.asked();
    let own = home.start(&[URL, NAME, ("SWARM_TLS_CERT", mine), ("SWARM_TLS_KEY", mine)]);
    own.has("SWARM_PREVIEW_RANGE", "28080-28087");
    own.has("SWARM_PREVIEW_PORTS", ports);
    let files = "-f compose.yaml -f own-certificate.yaml -f previews.yaml -f preview-name.yaml -f phones.yaml";
    let up = format!("compose -p oc-swarm {files} up -d server database");
    assert!(home.asked().contains(&up));

    let alone = home.start(&[NAME]);
    assert!(!alone.worked && alone.text.contains("together with SWARM_URL"));
}

#[test]
fn a_wrong_name_stops_nothing() {
    let home = Computer::with(&[("eth0", "192.168.1.20")]);
    let docker = |answer: &str| {
        let script = format!(
            r#"echo "$*" >> ../compose; env | grep ^SWARM_ | sort > ../settings
            case $* in *check-settings) {answer} ;; esac"#
        );
        home.program("docker", &script);
    };
    docker("echo ' Container started' >&2; echo 'Error: Both are one site' >&2; exit 1");
    let refused = home.start(&[URL, NAME]);
    assert!(!refused.worked);
    assert_eq!(refused.text, "Both are one site.\n");
    let does_more = |one: &String| {
        [" up ", " stop", " restart"]
            .iter()
            .any(|word| one.contains(word))
    };
    assert!(!home.asked().iter().any(does_more));

    // A version from before would end at its start if it got a name.
    docker(r#"echo "error: unrecognized subcommand 'check-settings'" >&2; exit 2"#);
    let old = home.start(&[URL, NAME]);
    assert!(
        old.worked && old.text.contains("./deploy/upgrade"),
        "{}",
        old.text
    );
    assert!(!old.settings.contains("PREVIEW"), "{}", old.settings);
    let up = "compose -p oc-swarm -f compose.yaml -f phones.yaml up -d server database";
    assert!(home.asked().iter().any(|one| one == up));
}

const PHONES: (&str, &str) = ("SWARM_PHONES", "on");

/// What builds agent programs is always there. If it can't start, everyone goes on without it.
/// A computer whose server is ready once this has been asked for that so many times. `ends` is what Docker says about how
/// often it ended, with $n for how often it was asked before. Nobody waits for real, and `slept` counts how often.
fn slow_server(ready_after: u32, ends: &str) -> Computer {
    let home = Computer::with(&[("eth0", "192.168.1.20")]);
    home.program("sleep", "echo >> ../slept");
    let count = |file: &str| {
        format!("n=$(($(cat ../{file} 2>/dev/null || echo 0) + 1)); echo $n > ../{file}")
    };
    home.program(
        "curl",
        &format!(
            "case $* in */ready*) {}; [ $n -gt {ready_after} ] ;; \n\
             *) echo '{{\"setUp\":true,\"fingerprint\":\"{FINGERPRINT}\",\"user\":null}}' ;; esac",
            count("asked")
        ),
    );
    home.program(
        "docker",
        &format!(
            "case $* in\n\
             *RestartCount*) {}; echo $(({ends})) ;;\n\
             *' ps -aq server') echo one ;;\n\
             *' logs '*) for time in 1 2 3; do echo http://localhost:8080/setup/secret; \
             echo 'Error: this version is broken'; done ;;\n\
             esac",
            count("counted")
        ),
    );
    home
}

impl Computer {
    /// How long `deploy/start` waited, in seconds.
    fn waited(&self) -> usize {
        let slept = fs::read_to_string(self.path("slept")).unwrap_or_default();
        slept.lines().count() / 5
    }
}

#[test]
fn a_server_that_keeps_ending_is_given_up_early_and_says_why() {
    // Docker still counts what was before.
    let home = slow_server(100_000, "7 + $n");
    let started = home.start(&[]);
    assert!(!started.worked, "{}", started.text);
    // Hosts stop their work after a minute without a server.
    assert!(home.waited() < 15, "{} seconds", home.waited());
    let why =
        "It ends each time that Docker starts it. It says:\nError: this version is broken\n\n";
    assert!(started.text.contains(why), "{}", started.text);
    assert!(!started.text.contains("/setup/"), "{}", started.text);

    // One that doesn't end has a minute.
    let home = slow_server(100_000, "7");
    let started = home.start(&[]);
    assert!(!started.worked, "{}", started.text);
    assert!(home.waited() > 55, "{} seconds", home.waited());
    let why = "it isn't ready after a minute. It says:\nError: this version is broken\n";
    assert!(started.text.contains(why), "{}", started.text);
}

#[test]
fn a_server_whose_database_comes_late_isnt_broken() {
    // It waits for that and doesn't end, however often it did before.
    for ends in ["0", "7"] {
        let home = slow_server(200, ends);
        let started = home.start(&[]);
        assert!(started.worked, "{}", started.text);
        assert!(started.text.contains("is ready at"), "{}", started.text);
        assert!(home.waited() > 35, "{} seconds", home.waited());
    }
}

#[test]
fn what_is_beside_the_server_comes_after_it() {
    let home = Computer::with(&[("eth0", "192.168.1.20")]);
    let started = home.start(&[("SWARM_IMAGE", "second:local")]);
    started.has("SWARM_BUILDER_IMAGE", "second-builder:local");
    let asked = home.asked();
    let at = |what: &str| {
        asked
            .iter()
            .position(|one| one.ends_with(what))
            .expect(what)
    };
    for (one, note) in [
        ("builder", "Nobody can try other versions of OpenCode"),
        ("github", "Nobody can connect GitHub with a code"),
    ] {
        assert!(at(" up -d server database") < at(&format!(" up -d {one}")));
        assert!(!started.text.contains(note), "{}", started.text);
        home.program(
            "docker",
            &format!("case $* in *'up -d {one}') exit 1 ;; esac"),
        );
        let without = home.start(&[]);
        assert!(without.worked && without.text.contains("is ready at"));
        assert!(without.text.contains(note), "{}", without.text);
    }
}

#[test]
fn phones_come_unless_someone_turned_them_off() {
    let home = Computer::with(&[("eth0", "192.168.1.20")]);
    let without = home.start(&[URL, ("SWARM_PHONES", "off")]);
    assert!(without.worked && !without.text.contains("hone"));
    let asked = home.asked();
    // Only whether there is something from before.
    let about: Vec<_> = asked.iter().filter(|one| one.contains("phones")).collect();
    assert!(
        about.len() == 1 && about[0].starts_with("volume ls"),
        "{about:#?}"
    );

    for (settings, why) in [
        (
            &[PHONES, ("SWARM_URL", "http://swarm.example")][..],
            "https://",
        ),
        (&[URL, ("SWARM_PHONES", "yes")], "on or off"),
    ] {
        let refused = home.start(settings);
        assert!(!refused.worked && refused.text.contains(why));
        assert!(!home.path("compose").exists(), "{:#?}", home.asked());
    }

    // An empty setting is none.
    for chosen in [PHONES, ("SWARM_PHONES", "")] {
        let with = home.start(&[URL, chosen, ("SWARM_IMAGE", "second:local")]);
        with.has("SWARM_PHONES_IMAGE", "second-phones:local");
        assert!(with.text.contains("open https://swarm.example/phones/add"));
        // A problem with phones can't keep the server from starting, because it comes first.
        let files = "compose -p oc-swarm -f compose.yaml -f phones.yaml";
        let asked = home.asked();
        let at = |what: &str| {
            let what = format!("{files} {what}");
            asked.iter().position(|one| *one == what).expect(&what)
        };
        let server = at("up -d server database");
        let phones = at("up -d phones");
        assert!(server < phones && phones < at("exec -T server /swarm-server check-phones"));
    }
}

impl Started {
    /// The server runs without phones, and one line says why and what to do. What phones had stays.
    #[track_caller]
    fn runs_without_phones(&self, home: &Computer, why: &str, next: &str) {
        assert!(self.worked, "{}", self.text);
        assert!(self.text.contains("is ready at"), "{}", self.text);
        let why = format!("Phones can't connect, because {why}");
        let line = self.text.lines().find(|line| line.starts_with(&why));
        let line = line.unwrap_or_else(|| panic!("no {why} in\n{}", self.text));
        assert!(line.contains(next), "{line}");
        assert!(!self.text.contains("/phones/add"), "{}", self.text);
        let asked = home.asked();
        let last = asked.iter().rfind(|one| one.contains(" up -d server"));
        assert!(!last.unwrap().contains("phones"), "{asked:#?}");
        for never in [" up -d phones", "volume rm", " rm --stop"] {
            assert!(!asked.iter().any(|one| one.contains(never)), "{asked:#?}");
        }
    }
}

const OFF: &str = "SWARM_PHONES=off";

#[test]
fn settings_that_leave_phones_no_way_stop_nothing_if_nobody_chose_them() {
    let home = Computer::with(&[("eth0", "192.168.1.20")]);
    let plain = home.start(&[("SWARM_URL", "http://swarm.example")]);
    plain.runs_without_phones(&home, "they need HTTPS", OFF);
    let closed = home.start(&[("SWARM_OPEN_TO", "computer")]);
    closed.runs_without_phones(&home, "only this computer", OFF);
    for other in [
        Computer::with(&[]),
        Computer::with(&[("eth0", "203.0.113.9")]),
    ] {
        let closed = other.start(&[]);
        closed.runs_without_phones(&other, "only this computer can open the server.", "");
    }

    let another = "SWARM_PHONES_PORT=29088";
    for (settings, why) in [
        (
            &[("SWARM_PORT", "28088")][..],
            "the server needs their port 28088",
        ),
        (
            &[("SWARM_PREVIEW_PORT", "28081")],
            "the server needs their port 28088",
        ),
        (
            &[("SWARM_PORT", "9000"), ("SWARM_PHONES_PORT", "8080")],
            "the server needs their port 8080",
        ),
        (&[("SWARM_PHONES_PORT", "80")], "SWARM_PHONES_PORT isn't"),
        (&[("SWARM_PHONES_PORT", "no")], "SWARM_PHONES_PORT isn't"),
    ] {
        home.start(settings)
            .runs_without_phones(&home, why, another);
        // An upgrade asks this first.
        let check = home.run("start", &["--check"], settings);
        assert!(check.worked && check.text.is_empty(), "{}", check.text);
        home.asked();
        let chosen = home.start(&[settings, &[PHONES]].concat());
        assert!(!chosen.worked && chosen.text.contains("SWARM_PHONES_PORT"));
    }
}

/// The app sends a code to all of its addresses at once, and keeps whichever it gets in with.
#[test]
fn a_code_for_phones_has_one_address_of_each_network_card() {
    let many: Vec<_> = (30..49).map(|n| format!("192.168.1.{n}")).collect();
    let mut cards: Vec<_> = many.iter().map(|one| ("eth0", one.as_str())).collect();
    // The usual one isn't always the first of its card.
    cards.insert(0, ("eth0", "192.168.1.20"));
    cards.extend([
        ("swarmf1ac5366bd", "172.20.0.1"),
        ("br-1a2b3c", "172.18.0.1"),
        ("tailscale0", "100.101.102.103"),
        ("eth1", "10.0.0.5"),
        ("eth1", "10.0.0.6"),
        ("wg0", "10.8.0.2"),
        ("wg1", "10.9.0.2"),
    ]);
    let home = Computer::with(&cards);
    let started = home.start(&[]);
    let addresses = "SWARM_PHONES_ADDRESSES";
    started.has(addresses, "192.168.1.20,100.101.102.103,10.0.0.5,10.8.0.2");
    // The certificate is for all, so that choosing another one later needs no new one.
    let names = started.settings.lines();
    let names = names.filter(|one| one.starts_with("SWARM_CERTIFICATE_NAMES="));
    let names: String = names.collect();
    assert!(names.contains("192.168.1.48") && names.contains("10.9.0.2"));
    assert!(!names.contains("172."), "{names}");
    home.start(&[("SWARM_ADDRESS", "10.0.0.6")])
        .has(addresses, "10.0.0.6");
    // A name may not work on all phones, and one without a dot never does.
    for name in ["Tower.example", "tower"] {
        home.start(&[("SWARM_ADDRESS", name)])
            .has(addresses, "192.168.1.20,100.101.102.103,10.0.0.5,10.8.0.2");
    }
}

/// `docker` as usual, and with these cases of a shell script before.
fn docker_with(home: &Computer, cases: &str) {
    let script = format!(
        r#"echo "$*" >> ../compose; env | grep ^SWARM_ | sort > ../settings
        case $* in
          {cases}
        esac"#
    );
    home.program("docker", &script);
}

#[test]
fn a_taken_port_for_phones_stops_nothing_if_nobody_chose_them() {
    let home = Computer::with(&[("eth0", "192.168.1.20")]);
    let taken = |port: u16| {
        let case = format!(
            r#"run*:{port}:{port}*) echo "Bind for 0.0.0.0:{port} failed: port is already allocated" >&2; exit 125 ;;"#
        );
        docker_with(&home, &case);
    };
    taken(28088);
    let why = "port 28088 is taken by another program";
    let started = home.start(&[]);
    started.runs_without_phones(&home, why, "SWARM_PHONES_PORT=29088");
    assert!(home.run("start", &["--check"], &[]).worked);
    home.asked();
    // The server itself still needs all of its own.
    taken(28083);
    let previews = home.start(&[]);
    assert!(!previews.worked && previews.text.contains("Port 28083 is taken"));
    // For whatever other reason.
    docker_with(&home, "run*:28088:28088*) echo no >&2; exit 125 ;;");
    let started = home.start(&[]);
    started.runs_without_phones(&home, "Docker can't open port 28088 (no).", "29088");
}

#[test]
fn a_part_for_phones_that_isnt_there_stops_nothing_if_nobody_chose_them() {
    let home = Computer::with(&[("eth0", "192.168.1.20")]);
    let missing = "'image inspect oc-swarm-server-phones:'*) exit 1 ;;";
    docker_with(&home, &format!("{missing} *' build phones') exit 1 ;;"));
    let builds = |asked: &[String]| asked.iter().filter(|one| one.contains(" build ")).count();
    let started = home.start(&[]);
    assert!(started.text.contains("Building the part for phones"));
    let asked = home.asked();
    assert_eq!(builds(&asked), 1, "{asked:#?}");
    let started = home.start(&[]);
    let why = "the part for them isn't here";
    started.runs_without_phones(&home, why, "again: ./deploy/start");
    // An upgrade has tried that before it stopped the server.
    let started = home.start(&[("SWARM_PHONES_TRIED", "yes")]);
    assert_eq!(builds(&home.asked()), 0);
    assert!(started.worked && started.text.contains(why));

    // The server is still an older one, which had none.
    docker_with(
        &home,
        &format!("{missing} inspect*image.revision*server:local) echo older ;;"),
    );
    let older = home.start(&[]);
    assert_eq!(builds(&home.asked()), 0, "{}", older.text);
    let older = home.start(&[]);
    let why = "the server doesn't have version unknown yet";
    older.runs_without_phones(&home, why, "./deploy/upgrade");
}

/// What the program downloads, with places that don't have everything.
#[test]
fn a_download_for_phones_that_fails_stops_nothing_if_nobody_chose_them() {
    let home = Computer::with(&[("eth0", "192.168.1.20")]);
    let folder = home.path("keys");
    fs::create_dir(&folder).unwrap();
    let ours = ("SWARM_FOLDER", folder.to_str().unwrap());
    let release = |parts: &[&str]| {
        let sum = "0".repeat(64);
        let line = |part: &&str| format!("download {part} amd64 sha256:{sum} 1000000\n");
        let lines: String = parts.iter().map(line).collect();
        let text = format!("version 1.2.3\ncommit 0123abcd\n{lines}");
        fs::write(home.path("deploy/release.txt"), text).unwrap();
    };
    // Images are files here. Of the two that phones can get, one isn't there and the other isn't from this version.
    let docker = |phones: &str| {
        let folder = home.folder.path().display();
        home.program(
            "docker",
            &format!(
                r#"cd {folder}; mkdir -p images; echo "$*" >> compose; for last; do :; done
                image=images/$(echo "$last" | tr '/:@' ___)
                case $* in
                  version*) echo amd64 ;;
                  'image inspect'*) [ "$last" = postgres:17-alpine ] || [ -e "$image" ] ;;
                  'image rm'*) rm "$image" ;;
                  pull*/phones@*) {phones} ;;
                  pull*) echo 0123abcd > "$image" ;;
                  tag*) cp "images/$(echo "$2" | tr '/:@' ___)" "$image" ;;
                  inspect*image.revision*) cat "$image" ;;
                esac"#
            ),
        );
    };
    let new = || {
        let _ = fs::remove_dir_all(home.path("images"));
    };
    let next = "again: oc-swarm server";
    let missing = "the part for them isn't here";
    let all = ["server", "builder", "phones"];

    release(&all);
    docker("echo 'manifest unknown' >&2; exit 1");
    let started = home.start(&[ours]);
    assert!(started.text.contains("That is up to 3 MB."));
    assert!(
        started
            .text
            .contains("The part for phones can't be downloaded.")
    );
    started.runs_without_phones(&home, missing, next);
    // The next start only gets what is missing.
    docker(r#"echo 0123abcd > "$image""#);
    let started = home.start(&[ours]);
    let says = "Downloading the part for phones, version 1.2.3. That is up to 1 MB.";
    assert!(started.text.contains(says), "{}", started.text);
    assert!(started.text.contains("/phones/add"), "{}", started.text);
    assert!(!home.asked().iter().any(|one| one.contains("/server@")));

    new();
    docker(r#"echo another > "$image""#);
    let started = home.start(&[ours]);
    assert!(started.text.contains("was built from another commit"));
    started.runs_without_phones(&home, missing, next);
    // Such as for a kind of computer that has no part for phones.
    new();
    release(&all[..2]);
    let started = home.start(&[ours]);
    assert!(started.text.contains("has no part for phones"));
    started.runs_without_phones(&home, missing, next);

    // One of another version is left, such as from an upgrade that failed. The server would refuse it.
    let phones = home.path("images/oc-swarm-server-phones_local");
    release(&all);
    fs::write(&phones, "another").unwrap();
    docker("exit 1");
    let started = home.start(&[ours]);
    started.runs_without_phones(&home, missing, next);
    fs::write(&phones, "another").unwrap();
    docker(r#"echo 0123abcd > "$image""#);
    for settings in [&[ours][..], &[ours, PHONES]] {
        fs::write(&phones, "another").unwrap();
        let started = home.start(settings);
        assert!(started.text.contains(says) && started.text.contains("/phones/add"));
        assert_eq!(fs::read_to_string(&phones).unwrap().trim(), "0123abcd");
    }

    // Whoever chose them gets all or nothing, as with any part of the server.
    new();
    release(&all[..2]);
    let chosen = home.start(&[ours, PHONES]);
    assert!(!chosen.worked && chosen.text.contains("Nothing was started."));
}

#[test]
fn a_server_that_doesnt_start_with_phones_starts_without_them_if_nobody_chose_them() {
    let home = Computer::with(&[("eth0", "192.168.1.20")]);
    docker_with(
        &home,
        "*phones.yaml' up -d server database') echo no >&2; exit 1 ;;",
    );
    let started = home.start(&[]);
    let why = "the server doesn't start with them";
    started.runs_without_phones(&home, why, "again: ./deploy/start");
    assert!(!home.start(&[PHONES]).worked);

    // Only their own container has a problem.
    docker_with(&home, "*' up -d phones') echo no >&2; exit 1 ;;");
    for (settings, says_off) in [(&[][..], true), (&[PHONES], false)] {
        let started = home.start(settings);
        assert!(started.worked, "{}", started.text);
        let says = started
            .text
            .contains("the container for them doesn't start");
        assert!(says, "{}", started.text);
        assert_eq!(started.text.contains(OFF), says_off, "{}", started.text);
    }
}

#[test]
fn whoever_updates_hears_once_that_phones_can_connect() {
    let home = Computer::with(&[("eth0", "192.168.1.20")]);
    let new = "New: phones can connect now";
    assert!(!home.start(&[]).text.contains(new));
    let server = "*' ps -aq server') echo one ;;";
    docker_with(&home, server);
    let first = home.start(&[]).text;
    let line = first.lines().find(|line| line.starts_with(new)).unwrap();
    assert!(line.contains("port 28088") && line.contains(OFF), "{line}");
    assert!(first.contains("open https://192.168.1.20:8080/phones/add"));
    let first = home.start(&[URL]).text;
    let line = first.lines().find(|line| line.starts_with(new)).unwrap();
    assert!(!line.contains("port") && line.contains(OFF), "{line}");
    assert!(!home.start(&[PHONES]).text.contains(new));
    docker_with(
        &home,
        &format!("{server} 'volume ls'*phones-people) echo oc-swarm_phones-people ;;"),
    );
    let later = home.start(&[]).text;
    assert!(!later.contains(new) && later.contains("/phones/add"));
}

#[test]
fn phones_have_a_port_of_their_own_without_a_domain() {
    let home = Computer::with(&[("eth0", "192.168.1.20")]);
    let started = home.start(&[PHONES]);
    started.has("SWARM_PHONES_PORT", "28088");
    assert!(
        started
            .text
            .contains("open https://192.168.1.20:8080/phones/add")
    );
    assert!(started.text.contains("needs a certificate first"));
    let files = "-f compose.yaml -f previews.yaml -f phones-port.yaml -f phones.yaml";
    let up = format!("compose -p oc-swarm {files} up -d server database");
    let asked = home.asked();
    assert!(asked.contains(&up), "{asked:#?}");
    // Docker is asked before the server that runs stops.
    let tried = |one: &String| one.starts_with("run ") && one.contains("0.0.0.0:28088:28088");
    assert!(asked.iter().any(tried), "{asked:#?}");
    let addresses = "SWARM_PHONES_ADDRESSES";
    started.has(addresses, "192.168.1.20");
    home.start(&[PHONES, ("SWARM_PHONES_PORT", "30000")])
        .has("SWARM_PHONES_PORT", "30000");
    for wrong in ["80", "65536", "no", "8080", "28083"] {
        let refused = home.start(&[PHONES, ("SWARM_PHONES_PORT", wrong)]);
        assert!(!refused.worked && refused.text.contains("SWARM_PHONES_PORT"));
    }

    // With a domain, phones use the same address as everyone.
    home.asked();
    let domain = home.start(&[PHONES, URL]);
    assert!(domain.worked && !domain.settings.contains("SWARM_PHONES_PORT"));
    assert!(!domain.text.contains("certificate first"));
    assert!(!home.asked().iter().any(|one| one.contains("phones-port")));

    // Nobody else reaches the server, which goes on without phones. What they had stays.
    for (computer, settings) in [
        (&home, &[PHONES, ("SWARM_OPEN_TO", "computer")][..]),
        (&Computer::with(&[]), &[PHONES]),
    ] {
        let alone = computer.start(settings);
        alone.has("SWARM_PUBLISH", "127.0.0.1");
        assert!(alone.text.contains("Phones can't connect, because only"));
        let asked = computer.asked();
        assert!(
            !asked.iter().any(|one| one.contains("phones")),
            "{asked:#?}"
        );
    }
}

#[test]
fn a_taken_port_for_phones_stops_nothing() {
    let home = Computer::with(&[("eth0", "192.168.1.20")]);
    home.program(
        "docker",
        r#"echo "$*" >> ../compose
        case $* in
          run*) echo "Bind for 0.0.0.0:28088 failed: port is already allocated" >&2; exit 125 ;;
        esac"#,
    );
    let taken = home.start(&[PHONES]);
    assert!(!taken.worked && taken.text.contains("Port 28088 is taken"));
    assert!(taken.text.contains("SWARM_PHONES_PORT=29088"));
    assert!(!home.asked().iter().any(|one| one.contains(" up -d")));
}

#[test]
fn an_older_version_says_that_it_has_nothing_for_phones() {
    let home = Computer::with(&[("eth0", "192.168.1.20")]);
    home.program(
        "docker",
        r#"case $* in *check-phones)
             echo "error: unrecognized subcommand 'check-phones'" >&2; exit 2 ;;
           esac"#,
    );
    let old = home.start(&[URL, PHONES]);
    assert!(old.worked && old.text.contains("Run ./deploy/upgrade"));
    assert!(!old.text.contains("/phones/add"));
}

/// With a database of 1 MB, on a disk with room, and these cases of a shell script before.
fn let_upgrade(home: &Computer, cases: &str) {
    let script = format!(
        r#"echo "$*" >> ../compose
        case $* in
          {cases}
          *' up -d server database') env | grep ^SWARM_ | sort > ../settings ;;
          *pg_database_size*) echo 1024 ;;
          *'df -Pk'*) printf 'Filesystem\n/dev/x 9 9 9999999 9%% /\n' ;;
          *'SELECT count'*) echo 0 ;;
          *image.revision*) ;;
          inspect*) echo /run/database ;;
        esac"#
    );
    home.program("docker", &script);
    fs::write(home.path("deploy/backup"), "#!/bin/sh\n").unwrap();
    let executable = fs::Permissions::from_mode(0o755);
    for script in ["backup", "start"] {
        fs::set_permissions(home.path("deploy").join(script), executable.clone()).unwrap();
    }
}

#[test]
fn no_problem_with_phones_keeps_an_upgrade_from_going_through_if_nobody_chose_them() {
    let home = Computer::with(&[("eth0", "192.168.1.20")]);
    home.start(&[]);
    home.asked();
    let port = "run*28088*) echo 'port is already allocated' >&2; exit 125 ;;";
    let part = "'image inspect oc-swarm-server-phones:'*) exit 1 ;; *' build phones') exit 1 ;;";
    for (cases, settings, why) in [
        (port, &[][..], "port 28088 is taken by another program"),
        (part, &[], "the part for them isn't here"),
        ("", &[("SWARM_PORT", "28088")], "the server needs"),
        ("", &[("SWARM_URL", "http://a.test")], "they need HTTPS"),
        ("", &[("SWARM_OPEN_TO", "computer")], "only this computer"),
    ] {
        let_upgrade(&home, cases);
        let upgraded = home.run("upgrade", &["/backups"], settings);
        assert!(upgraded.text.contains("The upgrade is done."));
        upgraded.runs_without_phones(&home, why, "");
    }

    // It is tried once, before the server stops. The part of the version from before wouldn't fit the new one.
    let_upgrade(&home, part);
    home.run("upgrade", &["/backups"], &[]);
    let asked = home.asked();
    let at = |what: &str| -> Vec<_> {
        let all = asked.iter().enumerate();
        all.filter(|(_, one)| one.ends_with(what))
            .map(|(n, _)| n)
            .collect()
    };
    let (build, stop) = (at(" build phones"), at(" stop server"));
    assert!(build.len() == 1 && build[0] < stop[0], "{asked:#?}");
    let old = at("image rm oc-swarm-server-phones:local");
    assert!(!old.is_empty() && old[0] > stop[0], "{asked:#?}");

    let_upgrade(&home, port);
    let chosen = home.run("upgrade", &["/backups"], &[PHONES]);
    assert!(!chosen.worked && chosen.text.contains("the server still runs"));
}

/// Whoever doesn't set a name gets exactly what they had, however the server is reached.
#[test]
fn an_upgrade_without_a_name_changes_nothing_about_previews() {
    let home = Computer::with(&[("eth0", "192.168.1.20")]);
    let_upgrade(&home, "");
    fs::write(home.path("mine.pem"), "mine").unwrap();
    let mine = home.path("mine.pem");
    let mine = mine.to_str().unwrap();
    for (settings, files) in [
        (
            &[][..],
            "-f compose.yaml -f previews.yaml -f phones-port.yaml -f phones.yaml",
        ),
        (&[URL], "-f compose.yaml -f phones.yaml"),
        (
            &[URL, ("SWARM_TLS_CERT", mine), ("SWARM_TLS_KEY", mine)],
            "-f compose.yaml -f own-certificate.yaml -f phones.yaml",
        ),
    ] {
        let before = home.start(settings);
        assert!(before.worked, "{}", before.text);
        let up = format!("compose -p oc-swarm {files} up -d server database");
        assert!(home.asked().contains(&up));
        let upgraded = home.run("upgrade", &["/backups"], settings);
        assert!(upgraded.worked, "{}", upgraded.text);
        // Only `start` itself reads this one.
        let settings = upgraded.settings.replace("SWARM_PHONES_TRIED=yes\n", "");
        assert_eq!(settings, before.settings);
        assert!(!upgraded.settings.contains("SWARM_PREVIEW_NAME"));
        let asked = home.asked();
        assert!(asked.contains(&up));
        let has_name =
            |one: &String| one.contains("check-settings") || one.contains("preview-name");
        assert!(!asked.iter().any(has_name), "{asked:#?}");
    }
}
