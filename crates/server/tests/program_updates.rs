//! `oc-swarm update` with a real server and database. Files on this computer stand in for what GitHub says.
#![cfg(target_os = "linux")]

mod support;

use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use serde_json::{Value, json};
use support::{
    browser::{Browser, PASSWORD, choice, done},
    installation::{Ended, Installation},
};
use tempfile::TempDir;
use tokio::time::sleep;

const OLD: &str = "0.1.0-beta.1";
const NEW: &str = "0.1.0-beta.2";

/// Versions come out one after the other here.
fn commit(version: &str) -> String {
    let hexadecimal: String = version.bytes().map(|one| format!("{one:02x}")).collect();
    format!("{hexadecimal:0<40}")
}

fn checksum(file: &Path) -> (String, u64) {
    let sum = Command::new("sha256sum").arg(file).output().unwrap().stdout;
    let sum = String::from_utf8(sum).unwrap();
    let sum = sum.split(' ').next().unwrap().to_owned();
    (sum, fs::metadata(file).unwrap().len())
}

/// Stands in for the worker, which only joins here. What keeps running is in `SYSTEMCTL`.
const WORKER: &str = r#"#!/bin/sh
case "$*" in
  --version) echo "swarm-worker $VERSION" ;;
  server-version*) read -r code; sed -n 1p "$STAND_IN/labels/server" ;;
  *" join "*)
    read -r code
    mkdir -p "$2"
    echo key > "$2/key"
    echo "{\"host_id\":\"h1\",\"server\":\"$4\"}" > "$2/settings.json"
    echo "This host joined the swarm as Tower." ;;
esac
"#;

/// Stands in for systemd. A worker that runs writes down each answer of its server, and which version that has. One from
/// before it kept that doesn't, and then `$STAND_IN/forgets` is there.
const SYSTEMCTL: &str = r#"
runs() { [ -f "$STAND_IN/worker" ] && kill -0 "$(cat "$STAND_IN/worker")" 2>/dev/null; }
case "$*" in
  *MainPID*) if runs; then cat "$STAND_IN/worker"; else echo 0; fi ;;
  *ActiveState*) if runs; then echo active; else echo inactive; fi ;;
  *NRestarts*) echo 0 ;;
  is-active*) runs ;;
  is-enabled*) echo enabled ;;
  restart*)
    ! runs || kill "$(cat "$STAND_IN/worker")"
    (while [ -d "$STATE" ]; do
      [ -f "$STAND_IN/forgets" ] || sed -n 1p "$STAND_IN/labels/server" > "$STATE/server-version"
      touch "$STATE/last-answer"
      sleep 0.2
    done) >/dev/null 2>&1 9>&- &
    echo $! > "$STAND_IN/worker" ;;
esac"#;

/// What only the scripts of a host ask Docker. One sandbox runs.
const DOCKER: &str = r#"
labels=$STAND_IN/labels
case "$*" in
  --version) echo "Docker version 29.0.0"; exit ;;
  "context inspect"*) echo unix:///var/run/docker.sock; exit ;;
  info*) echo /; exit ;;
  *label=swarm.host=h1*) echo sandbox; exit ;;
  "image inspect -f"*Id*) cksum < "$labels/$5"; exit ;;
  "image inspect -f"*image.version*) sed -n 1p "$labels/$5"; exit ;;
  "image inspect -f"*) exit 1 ;;
esac"#;

fn make_executable(path: &Path) {
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

fn released(version: &str, day: &str) -> Value {
    json!({ "tag_name": format!("v{version}"), "draft": false, "prerelease": version.contains("beta"),
        "published_at": format!("{day}T00:00:00Z"), "body": "What changed" })
}

/// The folders of a host that belong to root, somewhere else. The program has their names, also in its scripts, and here it
/// gets others that are just as long.
struct Places {
    top: TempDir,
}

impl Places {
    fn new() -> Self {
        let mut builder = tempfile::Builder::new();
        let top = builder.prefix("").rand_bytes(8).tempdir_in("/tmp");
        let places = Self { top: top.unwrap() };
        for (_, to) in &places.names()[2..] {
            fs::create_dir(to).unwrap();
        }
        places
    }

    fn names(&self) -> [(&'static str, String); 4] {
        let to = |name: &str| format!("{}/{name}", self.top.path().display());
        [
            ("/usr/local/lib/swarm-worker", to("local-workers")),
            ("/var/lib/swarm-worker", to("state-1")),
            ("/etc/systemd/system", to("units")),
            ("/run/systemd/system", to("runsd")),
        ]
    }

    fn change(&self, program: &Path) {
        let mut contents = fs::read(program).unwrap();
        for (from, to) in self.names() {
            assert_eq!(from.len(), to.len());
            let all: Vec<_> = contents
                .windows(from.len())
                .enumerate()
                .filter(|(_, found)| *found == from.as_bytes())
                .map(|(place, _)| place)
                .collect();
            assert!(!all.is_empty(), "the program doesn't have {from}");
            for place in all {
                contents[place..place + to.len()].copy_from_slice(to.as_bytes());
            }
        }
        fs::write(program, contents).unwrap();
    }

    /// As people read it.
    fn as_usual(&self, text: &str) -> String {
        let names = self.names();
        names.iter().fold(text.to_owned(), |text, (from, to)| {
            text.replace(to.as_str(), from)
        })
    }
}

struct Home {
    installation: Installation,
    /// What Alex has installed.
    program: PathBuf,
    /// If this computer is a host too.
    places: Option<Places>,
}

impl Home {
    /// With the program and a server of the old version.
    async fn new() -> (Self, Browser) {
        Self::with(None).await
    }

    async fn with(places: Option<Places>) -> (Self, Browser) {
        let installation = Installation::new().await;
        fs::remove_dir_all(installation.path("stand-in/images")).unwrap();
        fs::create_dir(installation.path("stand-in/images")).unwrap();
        installation.has_downloads();
        fs::remove_dir_all(installation.path("deploy")).unwrap();
        installation.write("bin/ip", "#!/bin/sh\n");
        make_executable(&installation.path("bin/ip"));
        let files = installation.read("stand-in/address");
        let program = installation.path("installed/oc-swarm");
        fs::create_dir(installation.path("installed")).unwrap();
        let home = Self {
            installation,
            program,
            places,
        };
        let built = home.publish(OLD, env!("CARGO_BIN_EXE_swarm-server"), "2026-12-01");
        fs::copy(built, &home.program).unwrap();
        for setting in [
            "SWARM_IMAGES_FROM=registry.test".to_owned(),
            format!("SWARM_FILES_FROM={files}"),
            format!("SWARM_RELEASES_FROM={files}/about"),
        ] {
            home.works(&["settings", &setting]).await;
        }
        let started = home.works(&["server"]).await;
        let link = &started[started.find("/setup/").expect(&started)..];
        let link = link.lines().next().unwrap().trim();
        let alex = Browser::at(&home.installation.url, "Alex's laptop");
        done(alex.post(link, choice("Alex", PASSWORD)).await).await;
        (home, alex)
    }

    /// As CI does it. Returns the program that it built.
    fn publish(&self, version: &str, server: &str, day: &str) -> PathBuf {
        let home = &self.installation;
        let mut lines = home.build_downloads(version, &commit(version), server, "amd64");
        if self.places.is_some() {
            lines += &self.build_host(version);
        }
        let program = home.build_program(version, &commit(version), &lines);
        if let Some(places) = &self.places {
            places.change(&program);
        }
        let archive = home.path(&format!(
            "stand-in/files/v{version}/oc-swarm-linux-amd64.tar.gz"
        ));
        let packed = Command::new("tar")
            .arg("-czf")
            .arg(&archive)
            .arg("-C")
            .arg(program.parent().unwrap())
            .arg("oc-swarm")
            .status();
        assert!(packed.unwrap().success());
        let (sum, size) = checksum(&archive);
        self.tag(
            version,
            &format!("{lines}download program amd64 sha256:{sum} {size}\n"),
        );

        let mut all = self.all();
        // Whatever versions are here already.
        for older in &all {
            let older = older["tag_name"].as_str().unwrap()[1..].to_owned();
            self.compare(&older, version, "ahead");
            self.compare(version, &older, "behind");
        }
        all.push(released(version, day));
        self.list(all);
        program
    }

    /// The worker of this version and its image with tools. Returns their lines.
    fn build_host(&self, version: &str) -> String {
        let home = &self.installation;
        let name = format!("stand-in/files/v{version}/oc-swarm-worker-linux-amd64.tar.gz");
        fs::create_dir_all(home.path("worker")).unwrap();
        home.write("worker/swarm-worker", &WORKER.replace("$VERSION", version));
        make_executable(&home.path("worker/swarm-worker"));
        let packed = Command::new("tar")
            .arg("-czf")
            .arg(home.path(&name))
            .arg("-C")
            .arg(home.path("worker"))
            .arg("swarm-worker")
            .status();
        assert!(packed.unwrap().success());
        let (sum, size) = checksum(&home.path(&name));
        let tools = commit(version) + &"0".repeat(24);
        home.write(
            &format!("stand-in/registry/tools@sha256:{tools}"),
            &format!("tools\n{version}\n{}\n", commit(version)),
        );
        format!(
            "download worker amd64 sha256:{sum} {size}\ndownload tools amd64 sha256:{tools} 1500000\n"
        )
    }

    /// Has systemd, sudo and what else a host needs, as far as the scripts use them.
    fn can_be_a_host(&self) {
        let home = &self.installation;
        let state = &self.places.as_ref().unwrap().names()[1].1;
        for (name, script) in [
            ("sudo", "exec \"$@\""),
            ("journalctl", ""),
            // Whoever runs the tests isn't root, and the folders here are theirs.
            (
                "id",
                "[ \"$*\" != -u ] || { echo 1000; exit; }; exec /usr/bin/id \"$@\"",
            ),
            (
                "stat",
                "case $* in '-c %U '*) echo root; exit ;; esac; exec /usr/bin/stat \"$@\"",
            ),
            (
                "readlink",
                "[ \"$1\" != /etc/localtime ] || { echo /usr/share/zoneinfo/Europe/Berlin; exit; }\n\
                 exec /usr/bin/readlink \"$@\"",
            ),
            ("systemctl", &SYSTEMCTL.replace("$STATE", state)),
        ] {
            home.write(&format!("bin/{name}"), &format!("#!/bin/sh\n{script}\n"));
            make_executable(&home.path(&format!("bin/{name}")));
        }
        home.break_docker(DOCKER);
    }

    /// What someone reads who runs this, without what is different each time.
    async fn reads(&self, arguments: &[&str]) -> String {
        let text = self.works(arguments).await;
        let text = self.places.as_ref().unwrap().as_usual(&text);
        let folder = self.installation.folder.path().to_str().unwrap();
        let text = text.replace(folder, "~");
        // How far curl is.
        let text = text.split("  % Total").next().unwrap();
        let words = text.trim().split(' ').collect::<Vec<_>>();
        let sizes = words.iter().enumerate().map(|(place, word)| {
            let is_size = words
                .get(place + 1)
                .is_some_and(|next| next.starts_with("MB."));
            if is_size { "some" } else { word }
        });
        sizes.collect::<Vec<_>>().join(" ")
    }

    fn all(&self) -> Vec<Value> {
        let all = fs::read(self.installation.path("stand-in/all"));
        all.map_or_else(|_| Vec::new(), |all| serde_json::from_slice(&all).unwrap())
    }

    /// GitHub sorts them by name, as text, and gives at most 100 at once. It says which stable one is the latest.
    fn list(&self, mut all: Vec<Value>) {
        let about = self.installation.path("stand-in/files/about");
        let all_of_them = serde_json::to_vec(&all).unwrap();
        fs::write(self.installation.path("stand-in/all"), all_of_them).unwrap();
        let latest = all.iter().rfind(|one| one["prerelease"] == false);
        if let Some(latest) = latest {
            fs::create_dir_all(about.join("releases")).unwrap();
            fs::write(about.join("releases/latest"), latest.to_string()).unwrap();
        }
        all.sort_by_key(|one| std::cmp::Reverse(one["tag_name"].as_str().unwrap().to_owned()));
        for page in 0..=all.len() / 100 {
            let on_it: Vec<_> = all.iter().skip(page * 100).take(100).collect();
            let name = format!("releases?per_page=100&page={}", page + 1);
            fs::write(about.join(name), serde_json::to_vec(&on_it).unwrap()).unwrap();
        }
    }

    fn tag(&self, version: &str, lines: &str) {
        let about = self.installation.path("stand-in/files/about/git");
        fs::create_dir_all(about.join("ref/tags")).unwrap();
        fs::create_dir_all(about.join("tags")).unwrap();
        fs::create_dir_all(about.join("../compare")).unwrap();
        let sha = format!("tag-{version}");
        let found = json!({ "object": { "type": "tag", "sha": sha } });
        fs::write(
            about.join(format!("ref/tags/v{version}")),
            found.to_string(),
        )
        .unwrap();
        // The title of a ticket can look like anything.
        let message = format!(
            "OpenCode Swarm {version}\n\n- download program amd64 sha256:0 1 (#1)\n\n{lines}"
        );
        let tag = json!({ "tag": format!("v{version}"), "message": message,
            "object": { "type": "commit", "sha": commit(version) } });
        fs::write(about.join("tags").join(sha), tag.to_string()).unwrap();
    }

    fn compare(&self, from: &str, to: &str, status: &str) {
        let name = format!("{}...{}?per_page=1", commit(from), commit(to));
        let to = self
            .installation
            .path("stand-in/files/about/compare")
            .join(name);
        fs::write(to, json!({ "status": status }).to_string()).unwrap();
    }

    async fn run(&self, arguments: &[&str]) -> Ended {
        self.installation
            .run_program(&self.program, arguments)
            .await
    }

    async fn works(&self, arguments: &[&str]) -> String {
        let ended = self.run(arguments).await;
        assert!(ended.worked, "{arguments:?}: {}", ended.text);
        assert!(!ended.text.contains("deploy/"), "{}", ended.text);
        ended.text
    }

    async fn fails(&self, arguments: &[&str], says: &str) -> String {
        let ended = self.run(arguments).await;
        assert!(
            !ended.worked && ended.text.contains(says),
            "{says}: {}",
            ended.text
        );
        assert!(!ended.text.contains("deploy/"), "{}", ended.text);
        ended.text
    }

    /// The versions of the program and of the server that runs.
    async fn versions(&self) -> (String, String) {
        let status = self.works(&["status"]).await;
        let after = |words: &str| {
            let line = status
                .lines()
                .find_map(|line| line.trim().strip_prefix(words));
            line.expect(&status).to_owned()
        };
        (after("oc-swarm "), after("Server: runs, version "))
    }

    /// Whose scripts are here.
    fn scripts(&self) -> Vec<String> {
        let found = fs::read_dir(self.installation.kept("versions")).unwrap();
        let names = found.map(|one| one.unwrap().file_name().into_string().unwrap());
        let mut names: Vec<_> = names
            .map(|name| name.rsplit_once('-').unwrap().0.to_owned())
            .collect();
        names.sort();
        names
    }
}

async fn has_alex(alex: &Browser) {
    assert_eq!(alex.json("/people").await[0]["username"], "alex");
}

fn both(program: &str, server: &str) -> (String, String) {
    (program.into(), server.into())
}

#[tokio::test]
async fn one_command_updates_the_program_and_then_the_server() {
    let (home, alex) = Home::new().await;
    let nothing = home.works(&["update"]).await;
    assert!(
        nothing.contains(&format!("This program is the newest beta already: {OLD}")),
        "{nothing}"
    );
    assert!(
        nothing.contains(&format!("The server has version {OLD} already.")),
        "{nothing}"
    );
    let key = fs::read(home.installation.kept("secrets/encryption-key")).unwrap();

    home.publish(NEW, &home.installation.program("next", ""), "2026-12-02");
    // Another terminal downloads something now.
    let lock = home.installation.kept("update.lock");
    let holds = |path: &Path| {
        let mut other = Command::new("flock");
        let other = other.arg("-F").arg(path);
        let other = other.args(["sh", "-c", "echo; exec sleep 100"]);
        let mut other = other.stdout(std::process::Stdio::piped()).spawn().unwrap();
        std::io::Read::read_exact(other.stdout.as_mut().unwrap(), &mut [0]).unwrap();
        other
    };
    let mut other = holds(&lock);
    for command in [
        &["update"][..],
        &["host", "https://127.0.0.1:1"],
        &["host-of", NEW],
    ] {
        home.fails(
            command,
            "Something like this runs already, in another terminal.",
        )
        .await;
    }
    other.kill().unwrap();
    other.wait().unwrap();
    // A backup of the old version still runs. The shell reads its script bit by bit.
    let old = fs::read_dir(home.installation.kept("versions"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let mut backup = Command::new("sh")
        .args(["-c", "sleep 100; :"])
        .arg(old.join("deploy/backup"))
        .spawn()
        .unwrap();
    let updated = home.works(&["update"]).await;
    assert_eq!(home.scripts(), [OLD, NEW]);
    backup.kill().unwrap();
    backup.wait().unwrap();
    home.works(&["update"]).await;
    for words in [
        format!("This program has version {NEW} now. Before, it was {OLD}."),
        "Backup made: ".into(),
        format!("The server has version {NEW} now."),
        "Another disk is better".into(),
    ] {
        assert!(updated.contains(&words), "{words}: {updated}");
    }
    assert_eq!(home.versions().await, both(NEW, NEW));
    assert_eq!(home.scripts(), [NEW]);
    assert_eq!(
        fs::read(home.installation.kept("secrets/encryption-key")).unwrap(),
        key
    );
    assert!(!home.installation.kept("download/oc-swarm").exists());
    has_alex(&alex).await;
    assert_eq!(
        fs::metadata(&home.program).unwrap().permissions().mode() & 0o777,
        0o755
    );

    // Someone got the program in another way, or the power went after its part.
    let later = "0.1.0-beta.3";
    let program = home.publish(later, env!("CARGO_BIN_EXE_swarm-server"), "2026-12-03");
    fs::rename(program, &home.program).unwrap();
    // Everything goes on as it is until the update.
    let started = home.works(&["server"]).await;
    assert!(
        started.contains(&format!("The server stays at version {NEW}.")),
        "{started}"
    );
    assert_eq!(home.versions().await, both(later, NEW));
    home.works(&["update"]).await;
    assert_eq!(home.versions().await, both(later, later));
    has_alex(&alex).await;
}

#[tokio::test]
async fn a_server_that_cant_change_stays_as_it_was() {
    let (home, alex) = Home::new().await;
    home.publish(
        NEW,
        &home.installation.program("broken", "exit 1"),
        "2026-12-02",
    );
    let failed = home
        .fails(&["update"], "The version from before runs again")
        .await;
    assert!(
        failed.contains(&format!("The server stays at version {OLD}")),
        "{failed}"
    );
    assert_eq!(home.versions().await, both(NEW, OLD));
    has_alex(&alex).await;
    // The older scripts look after it, although the program is newer.
    assert_eq!(home.scripts(), [OLD, NEW]);
    for name in home.scripts() {
        let found = fs::read_dir(home.installation.kept("versions")).unwrap();
        let folder = found.map(|one| one.unwrap().path());
        let folder = folder
            .into_iter()
            .find(|path| path.to_str().unwrap().contains(&name))
            .unwrap();
        let script = folder.join("deploy/sign-in-link");
        fs::write(&script, format!("#!/bin/sh\necho scripts of {name}\n")).unwrap();
    }
    assert_eq!(
        home.works(&["sign-in-link", "alex"]).await,
        format!("scripts of {OLD}\n")
    );
    home.works(&["backup"]).await;

    let fixed = "0.1.0-beta.3";
    home.publish(fixed, env!("CARGO_BIN_EXE_swarm-server"), "2026-12-03");
    home.works(&["update"]).await;
    assert_eq!(home.versions().await, both(fixed, fixed));
    has_alex(&alex).await;
}

#[tokio::test]
async fn nothing_that_is_different_from_its_tag_ever_runs() {
    let (home, _) = Home::new().await;
    let program = home.publish(NEW, env!("CARGO_BIN_EXE_swarm-server"), "2026-12-02");
    let before = fs::read(&home.program).unwrap();
    let archive = home.installation.path(&format!(
        "stand-in/files/v{NEW}/oc-swarm-linux-amd64.tar.gz"
    ));
    let right = fs::read(&archive).unwrap();
    let tag = home
        .installation
        .path(&format!("stand-in/files/about/git/tags/tag-{NEW}"));
    let right_tag = fs::read_to_string(&tag).unwrap();
    let mut changed = right.clone();
    changed[1000] ^= 1;
    let twice = "download program amd64 sha256:".to_owned() + &"0".repeat(64) + " 1\\n";
    let refuses = async |says: &str| {
        home.fails(&["update"], says).await;
        assert!(fs::read(&home.program).unwrap() == before, "{says}");
        assert_eq!(home.versions().await, both(OLD, OLD));
    };

    fs::write(&archive, &changed).unwrap();
    refuses("Stop: the program isn't what was built for version 0.1.0-beta.2").await;
    fs::write(&archive, &right[..5000]).unwrap();
    refuses("Stop: the program isn't what was built").await;
    fs::remove_file(&archive).unwrap();
    refuses("The program can't be downloaded. Nothing was changed.").await;
    fs::write(&archive, &right).unwrap();
    fs::write(
        &tag,
        right_tag.replace("OpenCode Swarm", &format!("{twice}OpenCode Swarm")),
    )
    .unwrap();
    refuses("names two downloads for one part").await;
    fs::write(
        &tag,
        right_tag.replace("download server", "download another"),
    )
    .unwrap();
    refuses("has nothing for this kind of computer").await;
    fs::write(&tag, right_tag.replace("v0.1.0-beta.2", "v0.1.0-beta.9")).unwrap();
    refuses("is for something else").await;
    // The right checksum, for a program that says something else about itself.
    fs::copy(&home.program, program).unwrap();
    fs::write(&tag, "no JSON").unwrap();
    refuses("says something that this program doesn't know").await;
    fs::write(&tag, right_tag).unwrap();
    let nobody = "SWARM_RELEASES_FROM=http://127.0.0.1:1";
    home.works(&["settings", nobody]).await;
    refuses("doesn't answer").await;
}

#[tokio::test]
async fn it_follows_what_someone_chose_and_never_goes_back() {
    let (home, _) = Home::new().await;
    let kept = home.works(&["update", "stable"]).await;
    assert!(kept.contains("There is no stable version yet"), "{kept}");
    // It has a fix, and not all of the beta.
    let server = env!("CARGO_BIN_EXE_swarm-server");
    home.publish("0.0.9", server, "2026-12-05");
    home.compare(OLD, "0.0.9", "diverged");
    let kept = home.works(&["update"]).await;
    assert!(
        kept.contains(&format!(
            "This program keeps {OLD}, because the newest stable version, 0.0.9"
        )),
        "{kept}"
    );
    home.fails(
        &["update", "0.0.9"],
        "doesn't go back to it. Nothing was changed.",
    )
    .await;
    home.fails(&["update", "0.7.0"], "There is no version 0.7.0.")
        .await;
    home.fails(&["update", "newest"], "newest isn't a version")
        .await;
    // A beta doesn't count, although it is newer.
    home.publish(NEW, server, "2026-12-06");
    home.works(&["update"]).await;
    assert_eq!(home.versions().await, both(OLD, OLD));
    home.publish("0.1.0", server, "2026-12-07");
    home.works(&["update"]).await;
    assert_eq!(home.versions().await, both("0.1.0", "0.1.0"));

    // So many that the newest ones are only on GitHub's second page.
    let others = (1..=120).map(|number| released(&format!("0.1.1-beta.9{number}"), "2026-11-01"));
    home.list(others.chain(home.all()).collect());
    home.publish("0.1.1-beta.1", server, "2026-12-08");
    home.publish("0.1.1-beta.2", server, "2026-12-09");
    home.works(&["update"]).await;
    assert_eq!(home.versions().await, both("0.1.0", "0.1.0"));
    home.works(&["update", "v0.1.1-beta.1"]).await;
    assert_eq!(home.versions().await, both("0.1.1-beta.1", "0.1.1-beta.1"));
    home.works(&["update", "beta"]).await;
    assert_eq!(home.versions().await, both("0.1.1-beta.2", "0.1.1-beta.2"));

    // Whoever follows betas hears of a stable version once that has all of theirs, and not of an older one.
    let hint = "To follow stable versions from now on: oc-swarm update stable";
    let newest = "This program is the newest beta already: 0.1.1-beta.2";
    let told = home.works(&["update"]).await;
    assert!(told.contains(newest) && !told.contains(hint), "{told}");
    home.publish("0.1.1", server, "2026-12-10");
    let told = home.works(&["update"]).await;
    assert!(
        told.contains(newest)
            && told.contains("The stable version 0.1.1 is out")
            && told.contains(hint),
        "{told}"
    );
    home.works(&["update", "stable"]).await;
    assert_eq!(home.versions().await, both("0.1.1", "0.1.1"));
}

/// A newer server would change the database without a backup, and without a way back.
#[tokio::test]
async fn data_that_was_kept_gets_the_server_that_it_had() {
    let (home, alex) = Home::new().await;
    let place = &home.installation;
    let remove = async |typed: &str| {
        place.type_in(typed);
        let removed = place.run_program_in_terminal(&home.program, "remove").await;
        assert!(removed.worked, "{}", removed.text);
    };
    remove("remove\n\n").await;
    // Meanwhile, someone installed a newer program.
    let new = home.publish(NEW, env!("CARGO_BIN_EXE_swarm-server"), "2026-12-02");
    fs::remove_file(&home.program).unwrap();
    fs::copy(new, &home.program).unwrap();
    // The one of the old version can't come now.
    let archive = place.path(&format!(
        "stand-in/files/v{OLD}/oc-swarm-linux-amd64.tar.gz"
    ));
    let away = place.path("away");
    fs::rename(&archive, &away).unwrap();
    home.fails(&["server"], "can't be downloaded. Nothing was changed.")
        .await;
    fs::rename(&away, &archive).unwrap();
    let started = home.works(&["server"]).await;
    let says = format!("The data of this server is from version {OLD}");
    assert!(
        started.contains(&says) && started.contains("oc-swarm update"),
        "{started}"
    );
    has_alex(&alex).await;
    assert_eq!(home.versions().await, both(NEW, OLD));

    // `oc-swarm adopt` may have brought a version from before there was a program. Nothing of it is here any more.
    remove("remove\n\n").await;
    fs::remove_dir_all(place.kept("versions")).unwrap();
    fs::remove_file(&archive).unwrap();
    let tag = place.path(&format!("stand-in/files/about/git/tags/tag-{OLD}"));
    let mut without: Value = serde_json::from_slice(&fs::read(&tag).unwrap()).unwrap();
    let message = without["message"].as_str().unwrap();
    let message: Vec<_> = message
        .lines()
        .filter(|line| !line.starts_with("download program "))
        .collect();
    without["message"] = message.join("\n").into();
    fs::write(&tag, without.to_string()).unwrap();
    let started = home.works(&["server"]).await;
    assert!(started.contains(&says), "{started}");
    has_alex(&alex).await;
    assert_eq!(home.versions().await, both(NEW, OLD));
    home.works(&["backup"]).await;

    // From here on it goes as usual, with a backup.
    home.works(&["update"]).await;
    assert_eq!(home.versions().await, both(NEW, NEW));
    has_alex(&alex).await;

    // The same version comes back without a detour.
    remove("remove\n\n").await;
    let started = home.works(&["server"]).await;
    assert!(!started.contains("The data of this server"), "{started}");
    has_alex(&alex).await;

    // Nobody can download what somebody built.
    remove("remove\n\n").await;
    fs::write(place.kept("server-version"), "0.1.0-beta.2+5\n").unwrap();
    home.fails(&["server"], "Somebody built it, so it can't be downloaded.")
        .await;
    // Without the data, nothing depends on that any more.
    remove("remove\ndelete\n").await;
    assert!(!place.kept("server-version").exists());
}

#[tokio::test]
async fn homebrew_and_root_keep_what_is_theirs() {
    let (home, alex) = Home::new().await;
    home.publish(NEW, env!("CARGO_BIN_EXE_swarm-server"), "2026-12-02");
    let mine = home.installation.path("installed");
    let sudo = home.installation.path("bin/sudo");
    let root = |script: &str| {
        fs::write(&sudo, format!("#!/bin/sh\n{script}\n")).unwrap();
        make_executable(&sudo);
    };

    // Homebrew has a link to the program in another folder.
    let cellar = home.installation.path("Cellar/oc-swarm/1/bin");
    fs::create_dir_all(&cellar).unwrap();
    let from_homebrew = cellar.join("oc-swarm");
    fs::copy(&home.program, &from_homebrew).unwrap();
    let before = fs::read(&from_homebrew).unwrap();
    let told = home
        .installation
        .run_program(&from_homebrew, &["update"])
        .await;
    assert!(
        told.worked && told.text.contains("brew upgrade oc-swarm"),
        "{}",
        told.text
    );
    assert!(
        told.text
            .contains(&format!("The server has version {OLD} already.")),
        "{}",
        told.text
    );
    assert!(fs::read(&from_homebrew).unwrap() == before);

    // Only root may write here.
    fs::set_permissions(&mine, fs::Permissions::from_mode(0o555)).unwrap();
    root("echo 'Sorry, try again.' >&2; exit 1");
    let failed = home
        .fails(&["update"], "can't be replaced. Nothing was changed.")
        .await;
    assert!(failed.contains("Only root may change"), "{failed}");
    assert_eq!(home.versions().await, both(OLD, OLD));
    let folder = mine.display();
    root(&format!(
        "chmod 755 '{folder}'; \"$@\"; code=$?; chmod 555 '{folder}'; exit $code"
    ));
    home.works(&["update"]).await;
    assert_eq!(home.versions().await, both(NEW, NEW));
    fs::set_permissions(&mine, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(fs::read_dir(&mine).unwrap().count(), 1);
    has_alex(&alex).await;
}

/// The power goes before each use of Docker. After that, the same command brings everything to the new version.
#[tokio::test]
async fn an_update_survives_a_power_cut_at_every_step() {
    let (home, alex) = Home::new().await;
    let server = env!("CARGO_BIN_EXE_swarm-server");
    let mut last = 0;
    for call in 1.. {
        let version = format!("0.1.{call}-beta.1");
        home.publish(
            &version,
            server,
            &format!("2027-{:02}-{:02}", call / 28 + 1, call % 28 + 1),
        );
        home.installation.cut_power("version", call);
        let ended = home.run(&["update"]).await;
        let reached = home.installation.got_to(call);
        home.installation.break_docker("");
        if !reached {
            assert!(ended.worked, "{}", ended.text);
            break;
        }
        last = call;
        assert!(!ended.worked, "it went on after the cut at {call}");
        // Backups are named after the second, and no computer starts again within the same one.
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        sleep(Duration::from_secs(1) - Duration::from_nanos(now.subsec_nanos().into())).await;
        home.works(&["update"]).await;
        assert_eq!(
            home.versions().await,
            both(&version, &version),
            "after the cut at {call}"
        );
        has_alex(&alex).await;
    }
    println!("ended at each of {last} steps");
    assert!(last > 20);
}

/// Alex has the server and a host on one computer. Whatever they read there has to fit together: nothing that the program
/// does itself a moment later, nothing that it knows already, and nothing twice.
#[tokio::test]
async fn whoever_has_server_and_host_on_one_computer_reads_only_what_is_true_there() {
    let (home, alex) = Home::with(Some(Places::new())).await;
    home.can_be_a_host();
    home.installation.type_in("the code\n");
    let address = home.installation.url.clone();
    let joins = home.reads(&["host", &address]).await;
    assert!(joins.contains("This host joined the swarm"), "{joins}");
    // It has the code already, from standard input.
    assert!(!joins.contains("asks for the code"), "{joins}");
    let status = home.reads(&["status"]).await;
    assert!(status.contains("Host: its worker runs"), "{status}");

    assert_eq!(home.reads(&["update"]).await, NOTHING_NEW);

    home.publish(NEW, &home.installation.program("next", ""), "2026-12-02");
    let backup = "It is sensitive, also without the key";
    let ready = format!("OpenCode Swarm is ready at {address}");
    // What a backup says has its own tests.
    let without_backup = |text: &str| {
        assert_eq!(text.matches("Another disk is better").count(), 1, "{text}");
        let (before, rest) = text.split_once(backup).expect(text);
        let (_, after) = rest.split_once(&ready).expect(text);
        let (before, _) = before.split_once("Backup made: ").expect(text);
        format!("{before}(backup){after}")
    };
    let text = home.reads(&["update"]).await;
    assert_eq!(without_backup(&text), UPDATE);

    // A worker from before it kept the version of its server.
    let later = "0.1.0-beta.3";
    home.publish(later, env!("CARGO_BIN_EXE_swarm-server"), "2026-12-03");
    let state = &home.places.as_ref().unwrap().names()[1].1;
    fs::write(home.installation.path("stand-in/forgets"), "").unwrap();
    fs::remove_file(format!("{state}/server-version")).unwrap();
    let text = home.reads(&["update"]).await;
    let explained = UPDATE
        .replace(NEW, later)
        .replace(OLD, NEW)
        .replace("\n\nSandboxes run here now.", OLDER_WORKER);
    assert_eq!(without_backup(&text), explained);
    has_alex(&alex).await;
}

const NOTHING_NEW: &str = "\
This computer is a host. Updating that needs root's rights, so this may ask for your password.
This program is the newest beta already: 0.1.0-beta.1
The server has version 0.1.0-beta.1 already.

Sandboxes run here now. If there is something new, the worker restarts once it is here:
- Containers go on. Agents that are at work stop, and wait for their owner's next prompt.
To let work finish first, end this with Ctrl+C, and press \"Start draining\" on the host's page.

The worker of version 0.1.0-beta.1 is here already.
Installing the worker, which needs root's rights.

This host is online. The worker starts with the computer.

The worker has version 0.1.0-beta.1.
Done. To update it later: oc-swarm update";

const UPDATE: &str = "\
This computer is a host. Updating that needs root's rights, so this may ask for your password.
Downloading the program oc-swarm, version 0.1.0-beta.2. That is some MB.
This program has version 0.1.0-beta.2 now. Before, it was 0.1.0-beta.1.

Bringing the server to version 0.1.0-beta.2, after a backup.
Downloading the server, version 0.1.0-beta.2. That is up to some MB.
(backup)

Phones can't connect, because only this computer can open the server. If that should stay so, this turns them off: \
oc-swarm settings SWARM_PHONES=off && oc-swarm server

The server has version 0.1.0-beta.2 now.
The upgrade is done. This computer is also a host, which comes next. After that, run oc-swarm update on each of your
other hosts. Until then, their page says which ones wait.

Sandboxes run here now. If there is something new, the worker restarts once it is here:
- Containers go on. Agents that are at work stop, and wait for their owner's next prompt.
To let work finish first, end this with Ctrl+C, and press \"Start draining\" on the host's page.

Downloading the worker, version 0.1.0-beta.2. That is up to some MB.
The one that runs goes on meanwhile.
Installing the worker, which needs root's rights.

This host is online. The worker starts with the computer.

Downloading the image swarm-tools for sandboxes, version 0.1.0-beta.2. That is up to some MB.
New sandboxes get these tools. Those that are here already keep theirs.
Sandboxes here still use older tools, so that image stays too. An update removes it once nothing uses it.

The worker has version 0.1.0-beta.2.
Done. To update it later: oc-swarm update";

const OLDER_WORKER: &str = "

The worker here, version 0.1.0-beta.2, is too old to say which version its server has. So this brings it to version \
0.1.0-beta.3, like this program. If the server doesn't understand that one, the worker from before goes on.

Sandboxes run here now.";
