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
        for name in ["start", "common.sh"] {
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
        let bin = self.path("bin");
        let output = Command::new("sh")
            .arg(self.path("deploy/start"))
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
    // Previews need an address of their own there, which nobody can choose yet.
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
