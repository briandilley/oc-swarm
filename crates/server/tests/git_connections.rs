//! People's own connections to GitHub, with the real server, worker and sandboxes. Only
//! GitHub is ours.

mod support;

use reqwest::StatusCode;
use serde_json::{Value, json};
use support::{
    Server, TestDatabase,
    browser::{Browser, PASSWORD, add_machine, audit, done, person, refused, set_access},
    command,
    commands::Running,
    git::{self, IMAGE},
    github::{self, GitHub},
    home::{Home, id},
};
use tokio::time::{Duration, sleep, timeout};

const LIST: &str = "/git-connections";
const HIDDEN: &str = "hidden/fish";
const FILL: &str = "printf 'protocol=https\\nhost=github.com\\n\\n' |
    GIT_TERMINAL_PROMPT=0 git credential fill 2>&1 || true";

/// Alex's host with a machine that Riley may use, and GitHub.
struct Place {
    home: Home,
    github: GitHub,
}

impl Place {
    async fn new() -> Self {
        let place = Self::unprepared().await;
        place.prepare(&place.home.settings).await;
        place
    }

    /// With a machine as Alex adds it, before anyone changes a setting.
    async fn unprepared() -> Self {
        Self::with(&[]).await
    }

    /// The same, with more settings for the worker.
    async fn with(more: &[(&str, &str)]) -> Self {
        let github = GitHub::new().await;
        let home = Home::with_both(
            &[&[("SWARM_TEST_SERVICE", github.names.as_str())], more].concat(),
            &[("SWARM_TEST_GITHUB", &github.address)],
        )
        .await;
        github.add(HIDDEN, &[("fish.txt", "blue\n")]).await;
        Self { home, github }
    }

    /// Lets the sandboxes of a machine reach GitHub.
    async fn prepare(&self, machine: &str) {
        self.home.use_image_for(machine, IMAGE).await;
        let network =
            json!({ "network": "proxy", "publicInternet": false, "destinations": [github::NAME] });
        let change = json!({ "network": network });
        done(self.home.alex.patch(machine, change).await).await;
    }

    /// Riley's personal sandbox on a machine.
    async fn personal(&self, machine: &str) -> String {
        let path = format!("/machines/{}/set-up", id(machine));
        let made = done(self.home.riley.post(&path, json!({})).await).await;
        let sandbox = format!("/sandboxes/{}", made["id"].as_str().unwrap());
        self.home.wait_until(&sandbox, "running").await;
        sandbox
    }

    /// One that isn't personal.
    async fn separate(&self) -> String {
        let sandbox = self.home.create("Separate").await;
        self.home.wait_until(&sandbox, "running").await;
        sandbox
    }

    /// The login that `git` gets in a sandbox, or what it says instead.
    async fn login(&self, sandbox: &str) -> Result<String, String> {
        let said = self.home.inside(sandbox, FILL).await;
        let mut lines = said.lines();
        let login = lines.find_map(|line| line.strip_prefix("password="));
        login.map(str::to_owned).ok_or(said.clone())
    }

    async fn until_refused(&self, login: &str) {
        let ended = async {
            while self.github.accepts(login) {
                sleep(Duration::from_millis(100)).await;
            }
        };
        timeout(Duration::from_secs(20), ended).await.unwrap();
    }

    /// Everything that the server saved, with bytes as hexadecimal numbers.
    async fn saved(&self) -> String {
        let tables = "SELECT string_agg(tablename, ' ') FROM pg_tables WHERE schemaname = 'public'";
        let mut all = String::new();
        for table in self.home.database.text(tables).await.split(' ') {
            let rows = format!("SELECT coalesce(string_agg(t::text, ' '), '') FROM \"{table}\" t");
            all += &self.home.database.text(&rows).await;
        }
        all
    }

    /// Checks that no secret of GitHub's is anywhere it shouldn't be.
    async fn check_secrets(&self, sandboxes: &[&str]) {
        let saved = self.saved().await;
        assert!(!saved.contains("SECRET"));
        assert!(!saved.contains("534543524554"), "something isn't encrypted");
        let log = self.home.server.log();
        assert!(!log.contains("SECRET") && !log.contains("code000"));
        assert!(!self.home.worker_files.log.text().contains("SECRET"));
        let files = self.home.worker_files.state.path().to_str().unwrap();
        let mut search = tokio::process::Command::new("grep");
        // The disks of virtual machines are in there too.
        let found = search.args(["-rlaE", "gh[ur]_SECRET", files]);
        assert_eq!(found.output().await.unwrap().stdout, b"");
        for sandbox in sandboxes {
            let look = "grep -rlE 'gh[ur]_SECRE[T]' /workspace /home /tmp /var /etc /run /dev/shm \
                        /.swarm /proc/[0-9]*/environ /proc/[0-9]*/cmdline 2>/dev/null || true";
            assert_eq!(self.home.inside(sandbox, look).await, "");
        }
    }
}

#[tokio::test]
async fn one_connection_serves_all_personal_sandboxes() {
    let place = Place::new().await;
    let Home { alex, riley, .. } = &place.home;
    let before = place.personal(&place.home.machine).await;
    let clone = format!("git clone -q https://github.com/{HIDDEN} /workspace/fish 2>&1");
    // Nothing says that there could be a login.
    let said = place.login(&before).await.unwrap_err();
    assert!(!said.contains("Swarm"), "{said}");

    let audited = audit(alex).await;
    let connection = place.github.connect(riley, true).await;
    assert_eq!(audit(alex).await, audited);
    let more = add_machine(alex, &place.home.host, "More containers", "linux").await;
    place.prepare(&more).await;
    let riley_there = person(alex, "riley").await;
    set_access(alex, &more, &riley_there, true).await;
    let later = place.personal(&more).await;
    for (number, sandbox) in [&before, &later].into_iter().enumerate() {
        let push = format!(
            "{clone} && cd /workspace/fish && git checkout -qb topic-{number} &&
             echo red > fish.txt && git commit -qam Paint && git push -q origin topic-{number} 2>&1"
        );
        place.home.inside(sandbox, &push).await;
        let author = [
            "log",
            "-1",
            "--format=%an <%ae>",
            &format!("topic-{number}"),
        ];
        let author = place.github.git.look(HIDDEN, &author).await;
        assert_eq!(
            author,
            "Riley Example <583+riley-example@users.noreply.github.com>\n"
        );
    }
    place.check_secrets(&[&before, &later]).await;
    // All of that was one login.
    assert_eq!((place.github.given(), place.github.working()), (1, 1));

    // What the page shows, with nothing secret.
    let all = riley.json(LIST).await;
    assert_eq!(all[0]["account"], "riley-example");
    assert_eq!(all[0]["signedIn"], true);
    assert_eq!(all[0]["sandboxes"].as_array().unwrap().len(), 2);
    assert!(!all.to_string().contains("SECRET"), "{all}");
    let reach = riley.json(&format!("{connection}/repositories")).await;
    let expected = json!([{
        "name": HIDDEN, "address": format!("https://github.com/{HIDDEN}"), "private": true
    }]);
    assert_eq!(reach["repositories"], expected);
    assert_eq!(reach["accounts"][0]["name"], "riley-example");
    let expected = json!({ "metadata": "read", "contents": "write", "pull_requests": "write" });
    assert_eq!(place.github.permissions(), expected);

    // Nobody else can tell that it exists, not even an administrator.
    assert_eq!(alex.json(LIST).await, json!([]));
    let sandbox = format!("{connection}/sandboxes/{}", id(&before));
    for answer in [
        alex.get(&format!("{connection}/repositories")).await,
        alex.patch(&connection, json!({ "personal": false })).await,
        alex.post(&format!("{connection}/sign-in"), json!({})).await,
        alex.put(&sandbox).await,
        alex.delete(&sandbox).await,
        alex.delete(&connection).await,
    ] {
        refused(answer, StatusCode::NOT_FOUND).await;
    }

    // A sandbox of its own is for code that Riley may not trust.
    let separate = place.separate().await;
    let said = place.login(&separate).await.unwrap_err();
    assert!(!said.contains("Swarm"), "{said}");
    let audited = audit(alex).await;
    done(
        riley
            .put(&format!("{connection}/sandboxes/{}", id(&separate)))
            .await,
    )
    .await;
    assert!(place.login(&separate).await.is_ok());
    assert_eq!(audit(alex).await, audited);

    // Alex's own sandbox on the same machine gets nothing of it.
    let myself = person(alex, "alex").await;
    set_access(alex, &place.home.settings, &myself, true).await;
    let list = format!("{}/sandboxes", place.home.machine);
    let added = done(alex.post(&list, json!({ "name": "other" })).await).await;
    let other = format!("/sandboxes/{}", added["id"].as_str().unwrap());
    alex.wait_for(&other, |one| one["state"] == "running").await;
    refused(
        riley
            .put(&format!("{connection}/sandboxes/{}", id(&other)))
            .await,
        StatusCode::NOT_FOUND,
    )
    .await;
    let said = Running::start(alex, &other, FILL).await.output().await;
    assert!(!said.contains("password="), "{said}");
}

/// What someone does who follows the guide. The sites are those of every new machine, and
/// these are the real `git` and `gh`.
#[tokio::test]
async fn git_and_gh_work_on_a_new_machine() {
    let place = Place::unprepared().await;
    let Home { alex, riley, .. } = &place.home;
    place.home.use_image(IMAGE).await;
    let sandbox = place.personal(&place.home.machine).await;
    let connection = place.github.connect(riley, true).await;

    // Riley's name for commits arrives a moment after the login.
    let named = "for _ in $(seq 200); do git config user.email && exit; sleep 0.1; done; exit 1";
    place.home.inside(&sandbox, named).await;

    // `git` works with any image that has it, and `gh` says what is missing.
    let push = format!(
        "git clone -q https://github.com/{HIDDEN} try 2>&1 && cd try && git switch -qc paint &&
         echo red > fish.txt && git commit -qam 'Paint it red' && git push -q origin paint 2>&1"
    );
    place.home.inside(&sandbox, &push).await;
    let create = "cd try && export SSL_CERT_FILE=/home/agent/api.pem &&
        gh pr create --fill 2>&1; echo \"ended with $?\"";
    let said = place.home.inside(&sandbox, create).await;
    assert!(said.contains("gh isn't installed"), "{said}");
    assert!(said.contains("use the standard setup"), "{said}");
    assert!(said.contains("ended with 127"), "{said}");

    // Alex uses an image that has it, and Riley resets the sandbox.
    git::make_image("gh", github::GH_IMAGE).await;
    place.home.use_image(github::GH_IMAGE).await;
    let reset = json!({ "sessions": [] });
    let made = done(riley.post(&format!("{sandbox}/reset"), reset).await).await;
    let sandbox = format!("/sandboxes/{}", made["id"].as_str().unwrap());
    place.home.wait_until(&sandbox, "running").await;
    let trust = format!(
        "cat > /home/agent/api.pem <<'END'\n{}END",
        place.github.certificate
    );
    place.home.inside(&sandbox, &trust).await;
    let steps = format!(
        "git clone https://github.com/{HIDDEN} try 2>&1 && cd try && git switch -c swarm-test 2>&1 &&
         date > swarm-test.txt && git add swarm-test.txt && git commit -m \"Try OpenCode Swarm\" &&
         git push -u origin swarm-test 2>&1"
    );
    place.home.inside(&sandbox, &steps).await;
    let said = place.home.inside(&sandbox, create).await;
    let address = format!("https://github.com/{HIDDEN}/pull/1");
    assert!(said.contains(&address), "{said}");
    assert!(said.contains("ended with 0"), "{said}");
    let expected = ("swarm-test".to_owned(), "Try OpenCode Swarm".to_owned());
    assert_eq!(place.github.pull_requests(), [expected]);
    let who = create.replace("pr create --fill", "api user --jq .login");
    let said = place.home.inside(&sandbox, &who).await;
    assert_eq!(said, "riley-example\nended with 0");
    place.check_secrets(&[&sandbox]).await;

    // Riley turns it off for a moment.
    let look = format!("git ls-remote https://github.com/{HIDDEN} 2>&1 || true");
    let switch = format!("{connection}/sandboxes/{}", id(&sandbox));
    done(riley.delete(&switch).await).await;
    let said = place.home.inside(&sandbox, &look).await;
    assert!(said.contains("could not read Username"), "{said}");
    done(riley.put(&switch).await).await;
    let said = place.home.inside(&sandbox, &look).await;
    assert!(said.contains("refs/heads/swarm-test"), "{said}");

    // Without the site, it says what Alex has to do.
    let machine = alex.json(&place.home.settings).await;
    let mut sites = machine["destinations"].as_array().unwrap().clone();
    sites.retain(|one| one != github::API);
    let network = json!({ "network": "proxy", "publicInternet": false, "destinations": sites });
    let change = json!({ "network": network });
    done(alex.patch(&place.home.settings, change).await).await;
    let explained = async || {
        let said = place.home.inside(&sandbox, &who).await;
        assert!(!said.contains("ended with 127"), "{said}");
        said.contains("add api.github.com to the approved destinations")
    };
    // The change takes a moment to arrive, maybe just before `gh` itself connects.
    let arrives = async { while !explained().await {} };
    timeout(Duration::from_secs(20), arrives).await.unwrap();
    for _ in 0..5 {
        assert!(explained().await);
    }
    // That isn't about `git`.
    place
        .home
        .inside(
            &sandbox,
            &push.replace("paint", "more").replace(" try", " more"),
        )
        .await;
}

/// Only what an administrator chose stays as it was.
#[tokio::test]
async fn machines_from_before_let_gh_reach_github() {
    let (database, server, alex) = support::browser::set_up().await;
    let host = support::worker::add_host(&alex, "Tower").await;
    let mut machines = Vec::new();
    for name in ["Untouched", "Saved", "More", "Fewer", "Open"] {
        machines.push(add_machine(&alex, &host, name, "linux").await);
    }
    let sites = alex.json(&machines[0]).await["destinations"].clone();
    // Port 22 and what mise needs came later, and only for new machines.
    let mut sites = sites.as_array().unwrap().clone();
    let of_mise = [
        "nodejs.org",
        "mise-versions.jdx.dev",
        "tuf-repo-cdn.sigstore.dev",
    ];
    let came_later = |one: &str| one.ends_with(":22") || of_mise.contains(&one);
    sites.retain(|one| !came_later(one.as_str().unwrap()));
    let old = sites.iter().filter(|one| *one != github::API);
    let old: Vec<_> = old.cloned().collect();
    assert_eq!(old.len() + 1, sites.len());
    let sites = Value::from(sites);
    let quoted: Vec<_> = old.iter().map(|one| one.as_str().unwrap()).collect();
    let set = format!(
        "UPDATE machines SET destinations = '{{{}}}'",
        quoted.join(",")
    );
    database.run(&set).await;
    let save = async |machine: &str, open: bool, sites: &[Value]| {
        let network = json!({ "network": "proxy", "publicInternet": open, "destinations": sites });
        done(alex.patch(machine, json!({ "network": network })).await).await;
    };
    // Saving sorts them.
    save(&machines[1], true, &old).await;
    save(&machines[1], false, &old).await;
    save(
        &machines[2],
        false,
        &[&old[..], &[json!("example.com")]].concat(),
    )
    .await;
    save(&machines[3], false, &old[1..]).await;
    save(&machines[4], true, &[]).await;
    let mut before = Vec::new();
    for machine in &machines {
        before.push(alex.json(machine).await["destinations"].clone());
    }
    assert_ne!(before[0], before[1]);
    server.stop().await;

    // As if the server had been older until now.
    database
        .run("DELETE FROM _sqlx_migrations WHERE version IN (42, 72)")
        .await;
    let server = Server::start(&database.url()).await;
    server.wait_for_ready(200).await;
    let alex = Browser {
        url: server.url.clone(),
        ..alex
    };
    for (index, machine) in machines.iter().enumerate() {
        let now = alex.json(machine).await["destinations"].clone();
        let expected = if index < 2 { &sites } else { &before[index] };
        assert_eq!(&now, expected, "{index}");
    }
}

#[tokio::test]
async fn only_the_browser_that_began_can_finish() {
    let github = GitHub::new().await;
    let settings = [("SWARM_TEST_GITHUB", github.address.as_str())];
    let (database, server, alex) = support::browser::set_up_with(&settings).await;
    let (_, riley) = support::browser::invite(&server, &alex, "riley").await;
    let again = Browser::new(&server, "Riley's phone");
    done(again.sign_in("riley", PASSWORD).await).await;
    let nobody = Browser::new(&server, "Nobody");
    let begin = async || {
        let form = done(riley.post(LIST, json!({ "personal": true })).await).await;
        github.create(&form)
    };
    let expired = "/git?problem=expired";

    // Neither someone else, nor the same person elsewhere, nor a made up one.
    let created = begin().await;
    for browser in [&alex, &again, &nobody] {
        assert_eq!(browser.open(&created).await, expired);
    }
    let (start, _) = created.split_once("&state=").unwrap();
    assert_eq!(riley.open(&format!("{start}&state=x")).await, expired);
    assert_eq!(riley.open(start).await, expired);
    // Nor for the other step, which also uses it up only if it fits.
    let wrong = created.replace("/git/created", "/git/allowed");
    assert_eq!(riley.open(&wrong).await, expired);
    let next = riley.open(&created).await;
    assert!(next.contains("/login/oauth/authorize?"), "{next}");
    assert_eq!(riley.open(&created).await, expired);
    assert_eq!(alex.json(LIST).await, json!([]));

    // The same for the second step.
    let allowed = github.allow(&next);
    for browser in [&alex, &again, &nobody] {
        assert_eq!(browser.open(&allowed).await, expired);
    }
    assert_eq!(riley.json(LIST).await[0]["signedIn"], false);
    let next = riley.open(&allowed).await;
    assert!(next.ends_with("/installations/new"), "{next}");
    assert_eq!(riley.open(&allowed).await, expired);
    assert_eq!(github.given(), 1);
    assert_eq!(
        riley.open("/git/installed?setup_action=install").await,
        "/git"
    );

    // There is only one for each person.
    let one = riley.post(LIST, json!({ "personal": true })).await;
    refused(one, StatusCode::CONFLICT).await;
    let path = format!(
        "{LIST}/{}",
        riley.json(LIST).await[0]["id"].as_str().unwrap()
    );
    let one = riley.post(&format!("{path}/sign-in"), json!({})).await;
    refused(one, StatusCode::CONFLICT).await;
    done(riley.delete(&path).await).await;

    // They end by themselves, and with the sign-in.
    let created = begin().await;
    database
        .run("UPDATE git_steps SET expires_at = now()")
        .await;
    assert_eq!(riley.open(&created).await, expired);
    let created = begin().await;
    done(riley.post("/sign-out", Value::Null).await).await;
    assert_eq!(riley.open(&created).await, expired);
    done(riley.sign_in("riley", PASSWORD).await).await;
    assert_eq!(riley.open(&created).await, expired);
    assert_eq!(riley.json(LIST).await, json!([]));

    // Someone who says no at GitHub can go on later.
    let next = riley.open(&begin().await).await;
    let state = github.allow(&next);
    let (_, state) = state.split_once("&state=").unwrap();
    let no = format!("/git/allowed?error=access_denied&state={state}");
    assert_eq!(riley.open(&no).await, "/git?problem=refused");
    let path = format!(
        "{LIST}/{}",
        riley.json(LIST).await[0]["id"].as_str().unwrap()
    );
    let answer = done(riley.post(&format!("{path}/sign-in"), json!({})).await).await;
    let allowed = github.allow(answer["address"].as_str().unwrap());
    // GitHub's answer got lost, so it has to be done again.
    github.lose_next_answer();
    assert_eq!(riley.open(&allowed).await, "/git?problem=unclear");
    let answer = done(riley.post(&format!("{path}/sign-in"), json!({})).await).await;
    let allowed = github.allow(answer["address"].as_str().unwrap());
    let next = riley.open(&allowed).await;
    assert!(next.ends_with("/installations/new"), "{next}");
}

#[tokio::test]
async fn an_app_is_not_lost_if_the_browser_leaves() {
    let github = GitHub::new().await;
    let settings = [("SWARM_TEST_GITHUB", github.address.as_str())];
    let (_database, _server, alex) = support::browser::set_up_with(&settings).await;
    let form = done(alex.post(LIST, json!({ "personal": true })).await).await;
    let created = github.create(&form);
    github.hold(true);
    let left = timeout(Duration::from_secs(1), alex.open(&created)).await;
    assert!(left.is_err(), "it didn't wait for GitHub");
    assert_eq!(alex.json(LIST).await, json!([]));
    github.hold(false);
    let known = |all: &Value| all[0]["signedIn"] == false;
    alex.wait_for(LIST, known).await;
}

/// People copy the whole address when they ask someone for help.
#[tokio::test]
async fn no_code_stays_in_the_address_bar() {
    let github = GitHub::new().await;
    let settings = [("SWARM_TEST_GITHUB", github.address.as_str())];
    let (database, server, alex) = support::browser::set_up_with(&settings).await;
    let form = done(alex.post(LIST, json!({ "personal": true })).await).await;
    let created = github.create(&form);
    let unclear = "/git?problem=unclear";
    let hide = async |hidden: bool| {
        let (from, to) = if hidden {
            ("git_steps", "gone")
        } else {
            ("gone", "git_steps")
        };
        database
            .run(&format!("ALTER TABLE {from} RENAME TO {to}"))
            .await;
    };
    hide(true).await;
    assert_eq!(alex.open(&created).await, unclear);
    hide(false).await;
    let allowed = github.allow(&alex.open(&created).await);
    hide(true).await;
    assert_eq!(alex.open(&allowed).await, unclear);
    hide(false).await;
    for path in ["/git/created", "/git/allowed"] {
        // Not what GitHub sends.
        let twice = format!("{path}?code=code0001&code=code0002&state=%ff");
        assert!(alex.open(&twice).await.starts_with("/git?problem="));
    }
    github.set_down(true);
    assert_eq!(alex.open(&allowed).await, unclear);
    assert!(!server.log().contains("code000"), "{}", server.log());
}

#[tokio::test]
async fn people_come_back_to_the_address_they_began_at() {
    let github = GitHub::new().await;
    let database = TestDatabase::new().await;
    let port = {
        let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        free.local_addr().unwrap().port()
    };
    let key = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(key.path(), "ab".repeat(32)).unwrap();
    let start = async |url: String| {
        let mut command = command(&database.url());
        command
            .env("SWARM_LISTEN", format!("127.0.0.1:{port}"))
            .env("SWARM_URL", url)
            .env(
                "SWARM_CERTIFICATE_NAMES",
                "localhost,macmini.local,127.0.0.1",
            )
            .env("SWARM_CERTIFICATE_KEY_FILE", key.path())
            .env("SWARM_TEST_GITHUB", &github.address);
        let server = Server::run(command).await;
        server.wait_for_ready(200).await;
        server
    };
    let main = format!("http://localhost:{port}");
    let server = start(main.clone()).await;
    let alex = Browser::new(&server, "Alex's laptop");
    let path = support::browser::setup_path(&server).await;
    done(
        alex.post(&path, support::browser::choice("Alex", PASSWORD))
            .await,
    )
    .await;
    let from = async |origin: &str, path: &str| {
        let request = alex.client.post(format!("{}/api{path}", alex.url));
        let request = request
            .header("sec-fetch-site", "same-origin")
            .header("origin", origin)
            .json(&json!({ "personal": true }));
        request.send().await.unwrap()
    };

    // Never to one that isn't the server's own, and nobody gets as far as GitHub.
    for other in [
        "http://evil.test".to_owned(),
        format!("http://evil.test:{port}"),
        format!("http://localhost.evil.test:{port}"),
        "http://127.0.0.1:1".into(),
        format!("https://127.0.0.1:{port}"),
        "null".into(),
    ] {
        let reason = refused(from(&other, LIST).await, StatusCode::CONFLICT).await;
        assert!(reason.contains(&main), "{other}: {reason}");
        assert!(!reason.contains("evil"), "{reason}");
    }

    // Its main address is another one, where this browser has no sign-in.
    let opened = server.url.clone();
    assert_ne!(opened, main);
    let form = done(from(&opened, LIST).await).await;
    let manifest: Value = serde_json::from_str(form["manifest"].as_str().unwrap()).unwrap();
    assert_eq!(manifest["redirect_url"], format!("{opened}/git/created"));
    assert_eq!(
        manifest["callback_urls"],
        json!([format!("{opened}/git/allowed")])
    );
    assert_eq!(manifest["setup_url"], format!("{opened}/git/installed"));
    let next = alex.open(&github.create(&form)).await;
    // GitHub's stand-in only accepts an address that the app has.
    let next = alex.open(&github.allow(&next)).await;
    assert!(next.ends_with("/installations/new"), "{next}");

    // GitHub only knows that one, also when someone signs in again.
    github.forget();
    let sign_out = "UPDATE git_connections SET access_token = NULL, access_ends_at = NULL,
        renewal_token = NULL, renewed_at = NULL";
    database.run(sign_out).await;
    let connection = alex.json(LIST).await[0]["id"].as_str().unwrap().to_owned();
    let again = format!("{LIST}/{connection}/sign-in");
    let reason = refused(from(&main, &again).await, StatusCode::CONFLICT).await;
    assert!(reason.contains(&opened), "{reason}");
    let answer = done(from(&opened, &again).await).await;
    github.allow(answer["address"].as_str().unwrap());

    // The server has moved.
    server.stop().await;
    let _server = start(main.clone()).await;
    let moved = "UPDATE git_connections SET server = 'https://192.168.1.20:8080/'";
    database.run(moved).await;
    let reason = refused(from(&opened, &again).await, StatusCode::CONFLICT).await;
    assert!(reason.contains("https://192.168.1.20:8080"), "{reason}");
    assert!(reason.contains("disconnect"), "{reason}");
}

#[tokio::test]
async fn a_broken_connection_stops_no_other() {
    let place = Place::new().await;
    let Home {
        alex,
        riley,
        database,
        ..
    } = &place.home;
    place.github.connect(alex, true).await;
    place.github.connect(riley, true).await;
    let sandbox = place.personal(&place.home.machine).await;
    let login = place.login(&sandbox).await.unwrap();
    // Nobody can read Alex's any more, and the server looks at those first.
    let broken = "WITH broken AS (UPDATE git_connections SET renewal_token = 'x'
            WHERE owner_id = (SELECT id FROM users WHERE username = 'alex') RETURNING id)
        INSERT INTO git_given SELECT id, gen_random_uuid() FROM broken";
    database.run(broken).await;
    let old = "UPDATE git_connections SET renewed_at = now() - interval '31 days'";
    database.run(old).await;
    place.until_refused(&login).await;
    let login = place.login(&sandbox).await.unwrap();
    assert!(place.github.accepts(&login));
    let connection = riley.json(LIST).await[0]["id"].as_str().unwrap().to_owned();
    place.github.set_down(true);
    let ended = done(riley.delete(&format!("{LIST}/{connection}")).await).await;
    assert_eq!(ended, json!({ "ended": false }));
    place.github.set_down(false);
    database
        .run("UPDATE ended_git_connections SET try_at = now()")
        .await;
    place.until_refused(&login).await;
    assert!(place.home.server.log().contains("can't look after"));
}

#[tokio::test]
async fn logins_are_renewed_until_github_refuses() {
    let place = Place::new().await;
    let riley = &place.home.riley;
    let connection = place.github.connect(riley, true).await;
    let sandbox = place.personal(&place.home.machine).await;
    let first = place.login(&sandbox).await.unwrap();
    assert_eq!(place.login(&sandbox).await.unwrap(), first);

    let ends_in = async |time: &str| {
        let change =
            format!("UPDATE git_connections SET access_ends_at = now() + interval '{time}'");
        place.home.database.run(&change).await;
    };
    // Several at once get the same new one.
    ends_in("20 minutes").await;
    let (one, two) = tokio::join!(place.login(&sandbox), place.login(&sandbox));
    let second = one.unwrap();
    assert_eq!(second, two.unwrap());
    assert_ne!(second, first);
    assert!(!place.github.accepts(&first) && place.github.accepts(&second));
    assert_eq!(place.github.given(), 2);

    // While GitHub is away, the old one is still good for a while.
    ends_in("20 minutes").await;
    place.github.set_down(true);
    assert_eq!(place.login(&sandbox).await.unwrap(), second);
    ends_in("-1 minutes").await;
    let said = place.login(&sandbox).await.unwrap_err();
    assert!(said.contains("Try again shortly"), "{said}");
    place.github.set_down(false);
    let third = place.login(&sandbox).await.unwrap();
    assert!(place.github.accepts(&third));

    // One that nobody uses is renewed too, or it would end.
    let change = "UPDATE git_connections SET renewed_at = now() - interval '31 days'";
    place.home.database.run(change).await;
    place.until_refused(&third).await;
    let fourth = place.login(&sandbox).await.unwrap();
    assert!(place.github.accepts(&fourth));

    // Once GitHub refuses, only signing in again helps.
    place.github.forget();
    ends_in("-1 minutes").await;
    let said = place.login(&sandbox).await.unwrap_err();
    assert!(said.contains("sign in to GitHub again"), "{said}");
    assert_eq!(riley.json(LIST).await[0]["signedIn"], false);
    let path = format!("{connection}/sign-in");
    let answer = done(riley.post(&path, json!({})).await).await;
    let allowed = place.github.allow(answer["address"].as_str().unwrap());
    // The repositories are chosen already.
    assert_eq!(riley.open(&allowed).await, "/git");
    let fifth = place.login(&sandbox).await.unwrap();
    assert!(place.github.accepts(&fifth));
    place.check_secrets(&[&sandbox]).await;
}

#[tokio::test]
async fn a_login_ends_with_the_access_of_a_sandbox() {
    let mut place = Place::new().await;
    let connection = place.github.connect(&place.home.riley, true).await;
    let two = place.personal(&place.home.machine).await;
    let one = place.separate().await;
    let of = |sandbox: &str| format!("{connection}/sandboxes/{}", id(sandbox));

    done(place.home.riley.put(&of(&one)).await).await;
    let first = place.login(&one).await.unwrap();
    // Two never got it, so nothing has to end.
    let off = done(place.home.riley.delete(&of(&two)).await).await;
    assert_eq!(off, json!({ "ended": true }));
    assert!(place.github.accepts(&first));
    assert!(place.login(&two).await.is_err());
    done(place.home.riley.put(&of(&two)).await).await;
    assert_eq!(place.login(&two).await.unwrap(), first);

    // A copy of it doesn't work any more once this has answered. The other sandbox goes on.
    let off = done(place.home.riley.delete(&of(&one)).await).await;
    assert_eq!(off, json!({ "ended": true }));
    assert!(!place.github.accepts(&first));
    let said = place.login(&one).await.unwrap_err();
    assert!(!said.contains("Swarm"), "{said}");
    let second = place.login(&two).await.unwrap();
    assert!(place.github.accepts(&second));

    // If GitHub is away, the server says so and tries again.
    place.github.set_down(true);
    let off = done(place.home.riley.delete(&of(&two)).await).await;
    assert_eq!(off, json!({ "ended": false }));
    assert!(place.login(&two).await.is_err());
    place.github.set_down(false);
    // Rather than wait for a minute.
    place.home.restart_server().await;
    place.until_refused(&second).await;

    // The same when a sandbox is deleted.
    done(place.home.riley.put(&of(&one)).await).await;
    done(place.home.riley.put(&of(&two)).await).await;
    let third = place.login(&one).await.unwrap();
    done(place.home.riley.delete(&one).await).await;
    // Nobody else still gets the one that is about to end.
    assert_ne!(place.login(&two).await.unwrap(), third);
    place.until_refused(&third).await;

    // Or when its owner may not use the machine any more.
    let fourth = place.login(&two).await.unwrap();
    let riley = person(&place.home.alex, "riley").await;
    set_access(&place.home.alex, &place.home.settings, &riley, false).await;
    place.until_refused(&fourth).await;
    set_access(&place.home.alex, &place.home.settings, &riley, true).await;

    // Or when the host is not trusted any more.
    done(
        place
            .home
            .riley
            .patch(&two, json!({ "running": true }))
            .await,
    )
    .await;
    place.home.wait_until(&two, "running").await;
    let fifth = place.login(&two).await.unwrap();
    let path = format!("{}/revoke", place.home.host);
    let revoked = place.home.alex.post(&path, json!({})).await;
    done(revoked).await;
    place.until_refused(&fifth).await;
}

/// The other tests do the same through the proxy.
#[tokio::test]
async fn sandboxes_with_the_normal_network_get_logins_too() {
    let place = Place::with(&[("SWARM_TEST_NETWORK_CHECK", "on")]).await;
    place.prepare(&place.home.settings).await;
    place.home.choose_normal_network().await;
    let connection = place.github.connect(&place.home.riley, true).await;
    let sandbox = place.personal(&place.home.machine).await;
    assert_eq!(place.home.riley.json(&sandbox).await["network"], "normal");
    let login = place.login(&sandbox).await.unwrap();
    assert!(place.github.accepts(&login));
    // There is nothing else to ask.
    let proxy = "env | grep -ic _proxy; nc -w 2 127.0.0.1 3128 </dev/null 2>/dev/null || echo none";
    assert_eq!(place.home.inside(&sandbox, proxy).await.trim(), "0\nnone");
    // Nor does `gh` complain about the machine's list, which doesn't have its site.
    let gh = "mkdir -p ~/bin && printf '#!/bin/sh\n[ \"$1\" != auth ] && echo \"gh $* ${GH_TOKEN:+with a login}\"' \
              > ~/bin/gh && chmod +x ~/bin/gh && PATH=$PATH:~/bin gh api user 2>&1";
    assert_eq!(
        place.home.inside(&sandbox, gh).await.trim(),
        "gh api user with a login"
    );

    let of = format!("{connection}/sandboxes/{}", id(&sandbox));
    done(place.home.riley.delete(&of).await).await;
    assert!(!place.github.accepts(&login));
    let said = place.login(&sandbox).await.unwrap_err();
    assert!(!said.contains("Swarm"), "{said}");
}

#[tokio::test]
async fn disconnecting_ends_everything() {
    let place = Place::new().await;
    let Home { alex, riley, .. } = &place.home;
    let connection = place.github.connect(riley, true).await;
    let sandbox = place.personal(&place.home.machine).await;
    let login = place.login(&sandbox).await.unwrap();
    let ended = done(riley.delete(&connection).await).await;
    assert_eq!(ended, json!({ "ended": true }));
    assert!(!place.github.accepts(&login));
    assert!(place.login(&sandbox).await.is_err());
    assert_eq!(
        place.home.database.count("ended_git_connections").await,
        "0"
    );

    // While GitHub is away, it ends here at once and there later, also if the login has to be
    // renewed for that.
    let connection = place.github.connect(riley, true).await;
    let login = place.login(&sandbox).await.unwrap();
    place.github.set_down(true);
    let ended = done(riley.delete(&connection).await).await;
    assert_eq!(ended, json!({ "ended": false }));
    assert!(place.login(&sandbox).await.is_err());
    assert_eq!(riley.json(LIST).await, json!([]));
    place.github.set_down(false);
    let sooner = "UPDATE ended_git_connections
        SET try_at = now(), access_ends_at = now() - interval '1 hour'";
    place.home.database.run(sooner).await;
    place.until_refused(&login).await;
    let gone = async {
        while place.home.database.count("ended_git_connections").await != "0" {
            sleep(Duration::from_millis(100)).await;
        }
    };
    timeout(Duration::from_secs(20), gone).await.unwrap();
    assert_eq!(place.github.working(), 0);

    // Removing someone ends theirs too.
    place.github.connect(riley, true).await;
    let login = place.login(&sandbox).await.unwrap();
    let riley = person(alex, "riley").await;
    done(alex.delete(&riley).await).await;
    place.until_refused(&login).await;
}

#[tokio::test]
async fn nobody_comes_back_from_github_while_the_server_is_closed() {
    let github = GitHub::new().await;
    let settings = [("SWARM_TEST_GITHUB", github.address.as_str())];
    let (database, _server, alex) = support::browser::set_up_with(&settings).await;
    let close = async |closed: bool| {
        let time = if closed { "now()" } else { "NULL" };
        let change = format!("UPDATE installation SET closed_for_backup = {time}");
        database.run(&change).await;
    };
    let unclear = "/git?problem=unclear";
    let form = done(alex.post(LIST, json!({ "personal": true })).await).await;
    let created = github.create(&form);
    close(true).await;
    assert_eq!(alex.open(&created).await, unclear);
    // Each code and state works only once, and both still do.
    close(false).await;
    let allowed = github.allow(&alex.open(&created).await);
    close(true).await;
    assert_eq!(alex.open(&allowed).await, unclear);
    close(false).await;
    let next = alex.open(&allowed).await;
    assert!(next.ends_with("/installations/new"), "{next}");
}

#[tokio::test]
async fn a_restored_server_leaves_logins_alone_until_it_is_open() {
    let github = GitHub::new().await;
    let settings = [("SWARM_TEST_GITHUB", github.address.as_str())];
    let (database, mut server, alex) = support::browser::set_up_with(&settings).await;
    let (_, riley) = support::browser::invite(&server, &alex, "riley").await;
    let connection = github.connect(&alex, true).await;
    let ended = github.connect(&riley, true).await;
    assert_eq!(github.working(), 2);
    github.set_down(true);
    done(riley.delete(&ended).await).await;
    server.process.kill().await.unwrap();
    // The server would do both of these at once.
    for change in [
        "UPDATE ended_git_connections SET try_at = now()",
        "UPDATE git_connections SET renewed_at = now() - interval '31 days'",
    ] {
        database.run(change).await;
    }
    github.set_down(false);
    database.finish_restore().await;
    let settings = settings.map(|(name, value)| (name.to_owned(), value.to_owned()));
    server.start_again(&database, &settings).await;
    done(alex.sign_in("alex", PASSWORD).await).await;
    let repositories = format!("{connection}/repositories");
    let reason = refused(alex.get(&repositories).await, StatusCode::CONFLICT).await;
    assert!(reason.contains("closed until"), "{reason}");
    assert_eq!(alex.json(LIST).await[0]["signedIn"], false);
    // It looks every 5 seconds.
    sleep(Duration::from_secs(7)).await;
    assert_eq!((github.given(), github.working()), (2, 2));

    done(alex.post("/open", Value::Null).await).await;
    let gone = async {
        while github.working() != 1 {
            sleep(Duration::from_millis(100)).await;
        }
    };
    timeout(Duration::from_secs(20), gone).await.unwrap();
    // The server that was backed up may still use the other one, so it was neither ended nor renewed.
    assert_eq!(github.given(), 1);
    let path = format!("{connection}/sign-in");
    let answer = done(alex.post(&path, json!({})).await).await;
    let allowed = github.allow(answer["address"].as_str().unwrap());
    assert_eq!(alex.open(&allowed).await, "/git");
    done(alex.get(&repositories).await).await;
}
