//! Accounts at GitHub that people connect with a code, with the real server and the real `gh` in its
//! container. Only GitHub is ours. Needs `./crates/github/build`.

mod support;

use reqwest::StatusCode;
use serde_json::{Value, json};
use support::{
    accounts::{Accounts, until},
    browser::{audit, done, refused},
    git::IMAGE,
    github::{self, GitHub},
    home::{Home, docker, id},
};
use tokio::time::{Duration, Instant, sleep, timeout};

const LIST: &str = "/git-connections";
const NEW: &str = "/git-connections/new";
const ALL: &str = "/git-connections/repositories";
const FOR: &str = "/git-connections/for";
const BRANCHES: &str = "/git-connections/branches";
const HIDDEN: &str = "hidden/fish";
const FILL: &str = "printf 'protocol=https\\nhost=github.com\\n\\n' |
    GIT_TERMINAL_PROMPT=0 git credential fill 2>&1 || true";

/// Alex's host with a machine that Riley may use, `gh`, and GitHub.
struct Place {
    home: Home,
    accounts: Accounts,
    github: GitHub,
}

impl Place {
    async fn new() -> Self {
        let github = GitHub::new().await;
        let accounts = Accounts::new(&github).await;
        accounts.gh.github.now().who = Some("riley-example".into());
        let [address, socket] = accounts.settings();
        let home = Home::with_both(
            &[("SWARM_TEST_SERVICE", github.names.as_str())],
            &[
                ("SWARM_TEST_GITHUB", &github.address),
                (address.0, &address.1),
                (socket.0, &socket.1),
            ],
        )
        .await;
        github.add(HIDDEN, &[("fish.txt", "blue\n")]).await;
        home.use_image_for(&home.settings, IMAGE).await;
        let network =
            json!({ "network": "proxy", "publicInternet": false, "destinations": [github::NAME] });
        let change = json!({ "network": network });
        done(home.alex.patch(&home.settings, change).await).await;
        Self {
            home,
            accounts,
            github,
        }
    }

    async fn personal(&self) -> String {
        let path = format!("/machines/{}/set-up", id(&self.home.machine));
        let made = done(self.home.riley.post(&path, json!({})).await).await;
        let sandbox = format!("/sandboxes/{}", made["id"].as_str().unwrap());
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

    /// Riley enters a code as this account. Returns what the server says then.
    async fn connect(&self, who: &str) -> Value {
        self.accounts.connect(&self.home.riley, who).await
    }

    async fn until_connected(&self) -> Value {
        let now = until(&self.home.riley, |now| now["state"] != "waiting").await;
        assert_eq!(now["state"], "connected", "{now}");
        now
    }

    async fn working(&self, expected: usize) {
        let so = async {
            while self.accounts.gh.github.now().works.len() != expected {
                sleep(Duration::from_millis(50)).await;
            }
        };
        let ended = timeout(Duration::from_secs(30), so).await;
        ended.unwrap_or_else(|_| {
            panic!(
                "{:?} should be {expected}",
                self.accounts.gh.github.now().works
            )
        });
    }

    async fn nothing_held(&self) {
        let so = async {
            while !self.accounts.gh.held().await.is_empty() {
                sleep(Duration::from_millis(50)).await;
            }
        };
        let saved = timeout(Duration::from_secs(30), so).await;
        saved.expect("the server never saved a login");
    }
}

fn path(connection: &Value) -> String {
    format!("{LIST}/{}", connection["id"].as_str().unwrap())
}

#[tokio::test]
async fn someone_connects_an_account_with_a_code() {
    let place = Place::new().await;
    let Home { alex, riley, .. } = &place.home;
    let sandbox = place.personal().await;
    assert_eq!(riley.json(NEW).await, Value::Null);
    let begun = done(riley.post(NEW, json!({})).await).await;
    assert_eq!(begun["code"], "ABCD-1234");
    assert_eq!(begun["page"], "https://github.com/login/device");
    // A second window shows the same code, and nobody else sees it.
    assert_eq!(done(riley.post(NEW, json!({})).await).await, begun);
    assert_eq!(riley.json(NEW).await, begun);
    assert_eq!(alex.json(NEW).await, Value::Null);
    place.accounts.gh.github.now().approved = true;
    let new = place.until_connected().await;
    assert_eq!(new["account"], "riley-example");
    assert_eq!(new["confirmed"], false);
    place.nothing_held().await;

    // Someone else could have entered the code, so nobody gets it before Riley has looked.
    let connection = path(&new);
    refused(
        riley.patch(&connection, json!({ "usual": true })).await,
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
    done(riley.patch(&connection, json!({ "personal": true })).await).await;
    let said = place.login(&sandbox).await.unwrap_err();
    assert!(!said.contains("Swarm"), "{said}");
    let shown = &riley.json(LIST).await[0];
    assert_eq!(shown["sandboxes"][0]["allowed"], false);
    assert_eq!(shown["usual"], false);
    done(riley.patch(&connection, json!({ "confirmed": true })).await).await;
    let login = place.login(&sandbox).await.unwrap();
    assert!(place.accounts.gh.github.accepts(&login));
    let clone = format!(
        "git clone -q https://github.com/{HIDDEN} /workspace/fish 2>&1 && cd /workspace/fish &&
         echo red > fish.txt && git commit -qam Paint && git push -q origin HEAD:topic 2>&1"
    );
    place.home.inside(&sandbox, &clone).await;
    let author = ["log", "-1", "--format=%an <%ae>", "topic"];
    assert_eq!(
        place.github.git.look(HIDDEN, &author).await,
        "Riley Example <583+riley-example@users.noreply.github.com>\n"
    );
    let shown = &riley.json(LIST).await[0];
    assert_eq!(shown["kind"], "gh");
    assert_eq!(shown["usual"], true);
    assert_eq!(shown["deleteAt"], Value::Null);

    // Several hundred repositories are normal, and all of them are there, once and in order.
    let names = |number| format!("riley-example/one-{number}");
    place.github.add_names((0..640).map(names));
    let reach = riley.json(&format!("{connection}/repositories")).await;
    let all = reach["repositories"].as_array().unwrap();
    assert_eq!(all.len(), 641);
    assert_eq!(reach["more"], 0);
    for (number, one) in all[1..].iter().enumerate() {
        assert_eq!(one["name"], names(number));
    }

    // Nothing of it is anywhere that it shouldn't be.
    let tables = "SELECT string_agg(git_connections::text, ' ') FROM git_connections";
    let saved = place.home.database.text(tables).await;
    assert!(!saved.contains("gho_") && !saved.contains("67686f5f"));
    let log = place.home.server.log() + &place.accounts.gh.logs().await;
    assert!(!log.contains("gho_") && !log.contains("ghr_") && !log.contains("ABCD-1234"));

    // Taking it from the sandbox ends the login that this one had, and only that.
    let choice = format!("{connection}/sandboxes/{}", id(&sandbox));
    done(riley.delete(&choice).await).await;
    assert!(!place.accounts.gh.github.accepts(&login));
    assert!(place.login(&sandbox).await.is_err());
    place.working(1).await;
    place.nothing_held().await;
    let ended = done(riley.delete(&connection).await).await;
    assert_eq!(ended["ended"], true, "{ended}");
    assert_eq!(place.accounts.gh.github.now().works.len(), 0);
    assert_eq!(riley.json(LIST).await, json!([]));
}

#[tokio::test]
async fn the_same_account_again_takes_the_place_of_the_old_one() {
    let place = Place::new().await;
    let riley = &place.home.riley;
    let sandbox = place.personal().await;
    // One with an app of its own, from before.
    let app = place.github.connect(riley, true).await;
    let author = json!({ "name": "Riley", "email": "riley@example.com" });
    done(riley.patch(&app, json!({ "author": author })).await).await;
    let old = place.login(&sandbox).await.unwrap();

    let first = place.connect("riley-example").await;
    assert_eq!(first["confirmed"], true);
    let all = riley.json(LIST).await;
    assert_eq!(all.as_array().unwrap().len(), 1, "{all}");
    assert_eq!(all[0]["kind"], "gh");
    assert_eq!(all[0]["usual"], true);
    assert_eq!(all[0]["authorEmail"], "riley@example.com");
    assert!(!place.github.accepts(&old));
    let first_login = place.login(&sandbox).await.unwrap();
    assert!(place.accounts.gh.github.accepts(&first_login));

    // Another account changes nothing about it.
    let other = place.connect("someone-else").await;
    assert_eq!(other["confirmed"], false);
    done(
        riley
            .patch(
                &path(&other),
                json!({ "personal": true, "confirmed": true }),
            )
            .await,
    )
    .await;
    assert_eq!(place.login(&sandbox).await.unwrap(), first_login);
    place.working(2).await;
    // Now this one is the usual one.
    done(riley.patch(&path(&other), json!({ "usual": true })).await).await;
    let other_login = place.login(&sandbox).await.unwrap();
    assert_ne!(other_login, first_login);

    // GitHub lets people change their name, and it stays the same account.
    let again = place.connect("riley-renamed").await;
    assert_ne!(again["id"], first["id"]);
    let all = riley.json(LIST).await;
    let names: Vec<_> = all
        .as_array()
        .unwrap()
        .iter()
        .map(|one| &one["account"])
        .collect();
    assert_eq!(names, ["someone-else", "riley-renamed"]);
    place.working(2).await;
    assert!(!place.accounts.gh.github.accepts(&first_login));
    // Without the usual one, the other becomes that.
    done(riley.delete(&path(&other)).await).await;
    let all = riley.json(LIST).await;
    assert_eq!(all[0]["usual"], true);
    let login = place.login(&sandbox).await.unwrap();
    assert!(place.accounts.gh.github.accepts(&login));
    place.working(1).await;
}

/// The login that `git` gets for a repository, asked as the program that Git runs for it.
fn fill_for(repository: &str) -> String {
    // Git starts this program with the address, and it asks for the login.
    format!(
        "GIT_TERMINAL_PROMPT=0 GIT_TRACE_CURL=1 GIT_TRACE_REDACT=0 \
         git ls-remote https://github.com/{repository} 2>&1 |
         sed -n 's/.*Authorization: Basic //Ip' | tail -1 | base64 -d | cut -d: -f2"
    )
}

#[tokio::test]
async fn each_repository_gets_the_account_that_fits() {
    let place = Place::new().await;
    let Home { riley, .. } = &place.home;
    let sandbox = place.personal().await;
    let mut accounts = Vec::new();
    for who in ["riley-example", "riley-work"] {
        let new = place.connect(who).await;
        let change = json!({ "personal": true, "confirmed": true });
        done(riley.patch(&path(&new), change).await).await;
        accounts.push(new);
    }
    let whose = |login: &str| place.accounts.whose(login);
    let work = "work/shop";
    place.github.add(work, &[("shop.txt", "open\n")]).await;
    place.github.set_rights("riley-example", work, None);
    place.github.set_rights("riley-work", HIDDEN, Some(false));
    place.github.looked();

    let login = place.home.inside(&sandbox, &fill_for(work)).await;
    assert_eq!(whose(login.trim()).as_deref(), Some("riley-work"));
    let login = place.home.inside(&sandbox, &fill_for(HIDDEN)).await;
    assert_eq!(whose(login.trim()).as_deref(), Some("riley-example"));
    // It asked once for each account, and never went through a list.
    assert_eq!(place.github.looked().len(), 4);
    place.home.inside(&sandbox, &fill_for(work)).await;
    assert_eq!(place.github.looked(), Vec::<String>::new());
    // Without a repository, it is the usual one.
    let login = place.login(&sandbox).await.unwrap();
    assert_eq!(whose(&login).as_deref(), Some("riley-example"));

    // Someone chooses by hand.
    let by_hand = |who: &str| format!("export SWARM_GITHUB={who}; {FILL}");
    let said = place.home.inside(&sandbox, &by_hand("Riley-Work")).await;
    let login = said.lines().find_map(|line| line.strip_prefix("password="));
    assert_eq!(whose(login.unwrap()).as_deref(), Some("riley-work"));

    // One that is off here is never used, and nothing tells the sandbox that there is one.
    let choice = format!("{}/sandboxes/{}", path(&accounts[1]), id(&sandbox));
    done(riley.delete(&choice).await).await;
    let off = place.home.inside(&sandbox, &by_hand("riley-work")).await;
    let never_there = place.home.inside(&sandbox, &by_hand("nobody-here")).await;
    assert_eq!(off, never_there);
    assert!(
        off.contains("may not use a GitHub account with that name"),
        "{off}"
    );
    let login = place.home.inside(&sandbox, &fill_for(work)).await;
    assert_eq!(whose(login.trim()).as_deref(), Some("riley-example"));

    // Before a session begins, the page asks which ones fit.
    let ask = async |repository: &str, more: &str| {
        let address = format!("https://github.com/{repository}");
        riley
            .json(&format!("{LIST}/for?repository={address}{more}"))
            .await
    };
    let fits = ask(work, "").await;
    assert_eq!(fits["chosen"], accounts[1]["id"], "{fits}");
    place
        .github
        .add("both/shop", &[("shop.txt", "open\n")])
        .await;
    let fits = ask("both/shop", "").await;
    assert_eq!(fits["chosen"], Value::Null, "{fits}");
    assert_eq!(fits["accounts"].as_array().unwrap().len(), 2, "{fits}");
    // In the personal sandbox, only one of them counts.
    let fits = ask("both/shop", &format!("&sandbox={}", id(&sandbox))).await;
    assert_eq!(fits["chosen"], accounts[0]["id"], "{fits}");
    // GitHub doesn't say for a while what one may do. That doesn't make the other one the right one.
    for (name, push) in [("world/fish", false), ("work/bird", true)] {
        place.github.add(name, &[("a.txt", "a\n")]).await;
        place.github.set_rights("riley-work", name, Some(push));
    }
    place.github.set_public("world/fish");
    done(riley.put(&choice).await).await;
    place.github.set_limited("riley-example", true);
    let login = place.home.inside(&sandbox, &fill_for("world/fish")).await;
    assert_eq!(whose(login.trim()).as_deref(), Some("riley-example"));
    // Only the other one can reach a private one for sure.
    let login = place.home.inside(&sandbox, &fill_for("work/bird")).await;
    assert_eq!(whose(login.trim()).as_deref(), Some("riley-work"));
    let fits = ask("work/bird", "").await;
    assert_eq!(fits["chosen"], Value::Null, "{fits}");
    assert_eq!(fits["accounts"].as_array().unwrap().len(), 2, "{fits}");
    // What it said before still counts.
    let fits = ask(work, "").await;
    assert_eq!(fits["chosen"], accounts[1]["id"], "{fits}");
    place.github.set_limited("riley-example", false);

    // Someone else has none, and doesn't hear whose sandbox that is.
    let address = format!(
        "{LIST}/for?repository=https://github.com/{work}&sandbox={}",
        id(&sandbox)
    );
    refused(place.home.alex.get(&address).await, StatusCode::NOT_FOUND).await;
    let address = format!("{LIST}/for?repository=https://github.com/{work}");
    let fits = place.home.alex.json(&address).await;
    assert_eq!(fits, json!({ "chosen": null, "accounts": [] }));
}

#[tokio::test]
async fn nothing_comes_of_a_code_that_nobody_uses() {
    let place = Place::new().await;
    let Home { alex, riley, .. } = &place.home;
    done(riley.post(NEW, json!({})).await).await;
    // Someone else can have one at the same time.
    done(alex.post(NEW, json!({})).await).await;
    place.accounts.gh.github.now().denied = true;
    let now = until(riley, |now| now["state"] != "waiting").await;
    assert_eq!(now["state"], "failed");
    assert!(
        now["reason"].as_str().unwrap().contains("You said no"),
        "{now}"
    );
    done(alex.delete(NEW).await).await;
    assert_eq!(alex.json(NEW).await, Value::Null);

    // One that they gave up is worth nothing any more, even if somebody enters it.
    place.accounts.gh.github.now().denied = false;
    done(riley.post(NEW, json!({})).await).await;
    done(riley.delete(NEW).await).await;
    place.accounts.gh.github.now().approved = true;
    sleep(Duration::from_secs(4)).await;
    place.working(0).await;
    assert_eq!(riley.json(LIST).await, json!([]));

    // GitHub has trouble.
    place.accounts.gh.github.now().trouble = true;
    refused(riley.post(NEW, json!({})).await, StatusCode::CONFLICT).await;
}

#[tokio::test]
async fn no_login_gets_lost_when_the_server_ends() {
    let mut place = Place::new().await;
    let sandbox = place.personal().await;
    let new = place.connect("riley-example").await;
    let change = json!({ "personal": true, "confirmed": true });
    done(place.home.riley.patch(&path(&new), change).await).await;
    let old = place.login(&sandbox).await.unwrap();
    // The keeper has the next login, but the server can't save it.
    let held = "SELECT 1 FROM git_given FOR UPDATE";
    let held = place.home.database.hold(held).await;
    let choice = format!("{}/sandboxes/{}", path(&new), id(&sandbox));
    let riley = place.home.riley.clone();
    let ending = tokio::spawn(async move { riley.delete(&choice).await });
    let late = Instant::now() + Duration::from_secs(20);
    while place.accounts.gh.held().await.is_empty() {
        assert!(
            Instant::now() < late,
            "the server never asked for a new login"
        );
        sleep(Duration::from_millis(20)).await;
    }
    place.home.server.process.kill().await.unwrap();
    ending.abort();
    drop(held);
    assert!(!place.accounts.gh.github.accepts(&old));
    place.home.start_server_again().await;
    place.nothing_held().await;
    let home = &place.home;
    home.alex.wait_until_online(&home.host, true).await;
    let choice = format!("{}/sandboxes/{}", path(&new), id(&sandbox));
    done(home.riley.put(&choice).await).await;
    let login = place.login(&sandbox).await.unwrap();
    assert!(place.accounts.gh.github.accepts(&login));

    // Someone has entered a code while there was no server, so nobody knows whose that is.
    place.accounts.gh.github.now().approved = false;
    done(home.riley.post(NEW, json!({})).await).await;
    place.home.server.process.kill().await.unwrap();
    place.accounts.gh.github.now().approved = true;
    sleep(Duration::from_secs(3)).await;
    place.home.start_server_again().await;
    place.nothing_held().await;
    place.working(1).await;
    assert_eq!(
        place.home.riley.json(LIST).await.as_array().unwrap().len(),
        1
    );
}

#[tokio::test]
async fn a_server_that_is_told_to_end_waits_for_a_new_login() {
    let mut place = Place::new().await;
    let new = place.connect("riley-example").await;
    let old = "UPDATE git_connections SET renewed_at = now() - interval '31 days'";
    // GitHub's answer comes through the server, so without that nobody would ever get it.
    place.accounts.gh.github.now().slow = Duration::from_secs(2);
    let given = place.accounts.gh.github.now().given;
    place.home.database.run(old).await;
    while place.accounts.gh.github.now().given == given {
        sleep(Duration::from_millis(20)).await;
    }
    let server = &mut place.home.server.process;
    let pid = server.id().unwrap().to_string();
    let mut stop = tokio::process::Command::new("kill");
    assert!(stop.arg(pid).status().await.unwrap().success());
    let ended = timeout(Duration::from_secs(10), server.wait()).await;
    assert!(ended.unwrap().unwrap().success());
    place.home.start_server_again().await;
    place.nothing_held().await;
    place.working(1).await;
    let reach = &place.home.riley;
    let reach = reach.json(&format!("{}/repositories", path(&new))).await;
    assert_eq!(reach["repositories"][0]["name"], HIDDEN);
}

#[tokio::test]
async fn without_the_container_everything_else_works() {
    let mut place = Place::new().await;
    let sandbox = place.personal().await;
    let new = place.connect("riley-example").await;
    let change = json!({ "personal": true, "confirmed": true });
    done(place.home.riley.patch(&path(&new), change).await).await;
    let login = place.login(&sandbox).await.unwrap();
    place.accounts.gh.stop().await;
    let riley = &place.home.riley;
    let said = refused(riley.post(NEW, json!({})).await, StatusCode::CONFLICT).await;
    assert!(said.contains("can't get a code"), "{said}");
    // What there is goes on, and it ends once `gh` is back.
    assert_eq!(place.login(&sandbox).await.unwrap(), login);
    let ended = done(riley.delete(&path(&new)).await).await;
    assert_eq!(ended["ended"], false, "{ended}");
    assert!(place.accounts.gh.github.accepts(&login));
    assert!(place.login(&sandbox).await.is_err());
    docker(&["start", &place.accounts.gh.name]).await;
    // The server would only try again after a minute.
    let soon = "UPDATE ended_git_connections SET try_at = now()";
    place.home.database.run(soon).await;
    place.home.restart_server().await;
    place.working(0).await;
}

/// What the list says about a repository.
fn listed<'a>(list: &'a Value, name: &str) -> &'a Value {
    let mut all = list["repositories"].as_array().unwrap().iter();
    let found = all.find(|one| one["name"] == name);
    found.unwrap_or_else(|| panic!("no {name} in {list}"))
}

#[tokio::test]
async fn one_list_has_what_all_accounts_reach() {
    let place = Place::new().await;
    let Home { riley, alex, .. } = &place.home;
    let (work, tree) = ("work/shop", "world/tree");
    for name in [work, "both/lamp", tree] {
        place.github.add(name, &[("a.txt", "a\n")]).await;
    }
    place.github.set_public(tree);
    place.github.set_rights("riley-example", work, None);
    place.github.set_rights("riley-work", HIDDEN, None);
    assert_eq!(
        riley.json(ALL).await,
        json!({ "repositories": [], "accounts": [] })
    );
    let sandbox = place.personal().await;
    let first = place.accounts.have(riley, "riley-example", true).await;
    // Nobody has said yet whose this one is, so it doesn't count.
    let second = place.connect("riley-work").await;
    assert_eq!(
        riley.json(ALL).await["accounts"].as_array().unwrap().len(),
        1
    );
    let yes = json!({ "personal": false, "confirmed": true });
    done(riley.patch(&path(&second), yes).await).await;

    let list = riley.json(ALL).await;
    let (first, second) = (json!(id(&first)), &second["id"]);
    for (name, private, accounts) in [
        (HIDDEN, true, json!([first])),
        (work, true, json!([second])),
        ("both/lamp", true, json!([first, second])),
        (tree, false, json!([first, second])),
    ] {
        let one = listed(&list, name);
        assert_eq!(one["accounts"], accounts, "{one}");
        assert_eq!(one["private"], private, "{one}");
        assert_eq!(one["branch"], "main");
        assert_eq!(one["address"], format!("https://github.com/{name}"));
    }
    assert_eq!(list["repositories"].as_array().unwrap().len(), 4);
    let names = list["accounts"].as_array().unwrap().iter();
    let names: Vec<_> = names.map(|one| &one["account"]).collect();
    assert_eq!(names, ["riley-example", "riley-work"]);
    assert!(list["accounts"][1]["allowed"].as_bool().unwrap());
    // In this sandbox, only one of them is on.
    let within = format!("{ALL}?sandbox={}", id(&sandbox));
    let there = riley.json(&within).await;
    assert_eq!(there["accounts"][0]["allowed"], true);
    assert_eq!(there["accounts"][1]["allowed"], false);
    // Several windows ask GitHub only once.
    let asked = place.github.listed();
    tokio::join!(riley.json(ALL), riley.json(ALL), riley.json(&within));
    assert_eq!(place.github.listed(), asked);

    // Nobody else sees any of it, and nothing writes it down.
    refused(alex.get(&within).await, StatusCode::NOT_FOUND).await;
    assert_eq!(alex.json(ALL).await["repositories"], json!([]));
    let ask = json!({ "repository": format!("https://github.com/{work}") });
    done(riley.post(BRANCHES, ask.clone()).await).await;
    done(riley.post(FOR, ask).await).await;
    let log = place.home.server.log() + &format!("{:?}", audit(alex).await);
    let tables = "SELECT string_agg(git_connections::text, ' ') FROM git_connections";
    let log = log + &place.home.database.text(tables).await;
    for name in [work, "shop", HIDDEN, "lamp"] {
        assert!(!log.contains(name), "{name} in {log}");
    }
}

#[tokio::test]
async fn a_list_says_what_is_missing_and_why() {
    let place = Place::new().await;
    let riley = &place.home.riley;
    let work = "work/shop";
    place.github.add(work, &[("a.txt", "a\n")]).await;
    place.github.set_rights("riley-example", work, None);
    place.github.set_rights("riley-work", HIDDEN, None);
    place.accounts.have(riley, "riley-example", true).await;
    let second = place.accounts.have(riley, "riley-work", true).await;
    let names = |list: &Value| -> Vec<String> {
        let all = list["repositories"].as_array().unwrap().iter();
        let all = all.map(|one| one["name"].as_str().unwrap().to_owned());
        all.collect()
    };

    // One that GitHub says nothing about takes nothing away from the other.
    place.github.set_limited("riley-work", true);
    let list = riley.json(ALL).await;
    assert_eq!(names(&list), [HIDDEN]);
    assert_eq!(list["accounts"][0]["problem"], Value::Null);
    assert_eq!(list["accounts"][1]["problem"], "unclear");
    // That isn't kept, so it is there as soon as GitHub answers.
    place.github.set_limited("riley-work", false);
    assert_eq!(names(&riley.json(ALL).await), [HIDDEN, work]);

    // Its owner disconnects it while GitHub still answers.
    let third = place.accounts.have(riley, "riley-third", true).await;
    place.github.hold_lists(true);
    let asked = place.github.listed();
    let waits = riley.json(ALL);
    let disconnects = async {
        while place.github.listed() == asked {
            sleep(Duration::from_millis(20)).await;
        }
        done(riley.delete(&third).await).await;
        place.github.hold_lists(false);
    };
    let (late, ()) = tokio::join!(waits, disconnects);
    let of_third = late["accounts"].as_array().unwrap().last().unwrap();
    assert_eq!(of_third["account"], "riley-third");
    assert_eq!(of_third["problem"], "signedOut", "{late}");
    let nobodys = |list: &Value| !list.to_string().contains(id(&third));
    let now = riley.json(ALL).await;
    assert!(nobodys(&now), "{now}");

    // What was kept of one goes with it.
    done(riley.delete(&second).await).await;
    assert_eq!(names(&riley.json(ALL).await), [HIDDEN]);

    // GitHub has ended the login of another one, without telling anyone.
    let fourth = place.accounts.have(riley, "riley-fourth", true).await;
    {
        let mut now = place.accounts.gh.github.now();
        now.works.retain(|_, who| *who != "riley-fourth");
    }
    let list = riley.json(ALL).await;
    assert_eq!(list["accounts"][1]["id"], id(&fourth));
    assert_eq!(list["accounts"][1]["problem"], "signedOut");
    assert_eq!(names(&list), [HIDDEN]);
}

#[tokio::test]
async fn organizations_that_refuse_and_what_is_left_out() {
    let place = Place::new().await;
    let riley = &place.home.riley;
    let names = |number| format!("riley-example/one-{number}");
    place.github.add_names((0..2_150).map(names));
    place
        .github
        .refuse_for(&[(21, Some("greenhouse")), (22, None)]);
    place.accounts.have(riley, "riley-example", true).await;
    let list = riley.json(ALL).await;
    let account = &list["accounts"][0];
    assert_eq!(
        account["refusing"],
        json!({ "names": ["greenhouse"], "unnamed": 1 })
    );
    assert_eq!(list["repositories"].as_array().unwrap().len(), 2_000);
    // GitHub only says how many pages there are.
    assert_eq!(account["more"], 200);
    assert_eq!(list["repositories"][0]["name"], HIDDEN);
    assert_eq!(list["repositories"][1_999]["name"], names(1_998));
}

#[tokio::test]
async fn people_read_what_is_in_the_way_before_they_start() {
    let place = Place::new().await;
    let riley = &place.home.riley;
    let machine = id(&place.home.machine);
    let sandbox = place.personal().await;
    let work = "work/shop";
    place.github.add(work, &[("a.txt", "a\n")]).await;
    let check = async |address: &str, sandbox: Option<&str>| {
        let ask = json!({ "repository": address, "sandbox": sandbox, "machine": machine });
        done(riley.post(FOR, ask).await).await
    };
    let at_work = format!("https://github.com/{work}");
    let found = check(&at_work, None).await;
    assert_eq!(found["problem"], Value::Null);
    assert!(found["hint"].as_str().unwrap().contains("connect GitHub"));

    place.accounts.have(riley, "riley-example", true).await;
    let second = place.accounts.have(riley, "riley-work", false).await;
    place.github.set_rights("riley-example", work, None);
    let nothing = |found: &Value| found["problem"].is_null() && found["hint"].is_null();
    let found = check(&at_work, None).await;
    assert!(nothing(&found), "{found}");
    assert_eq!(found["chosen"], id(&second));
    let found = check(&at_work, Some(id(&sandbox))).await;
    let problem = found["problem"].as_str().unwrap();
    assert!(problem.contains("riley-work reaches this repository, but isn't turned on"));
    done(
        riley
            .put(&format!("{second}/sandboxes/{}", id(&sandbox)))
            .await,
    )
    .await;
    assert!(nothing(&check(&at_work, Some(id(&sandbox))).await));

    let found = check("https://github.com/greenhouse/none", None).await;
    let problem = found["problem"].as_str().unwrap();
    assert!(problem.starts_with("None of your GitHub accounts reaches"));
    assert!(problem.contains("github.com/orgs/greenhouse/sso"));
    // Nobody knows while GitHub isn't answering, so it says nothing wrong.
    place.github.set_down(true);
    let found = check("https://github.com/greenhouse/other", None).await;
    assert!(nothing(&found), "{found}");
    place.github.set_down(false);

    // The machine only lets GitHub through.
    let elsewhere = "https://git.example/alex/shop";
    let found = check(elsewhere, None).await;
    let problem = found["problem"].as_str().unwrap();
    assert!(problem.contains("network rules don't allow git.example"));
    let network = json!({ "network": "proxy", "publicInternet": true });
    let change = json!({ "network": network });
    done(place.home.alex.patch(&place.home.settings, change).await).await;
    let found = check(elsewhere, None).await;
    assert_eq!(found["problem"], Value::Null);
    assert!(
        found["hint"]
            .as_str()
            .unwrap()
            .contains("only work at GitHub")
    );

    // The branches come from GitHub, without any that nobody could start from.
    let many = (0..520).map(|number| format!("topic/{number}"));
    place
        .github
        .add_branches(work, ["a b".into()].into_iter().chain(many));
    let ask = json!({ "repository": at_work, "account": id(&second) });
    let found = done(riley.post(BRANCHES, ask.clone()).await).await;
    let names = found["names"].as_array().unwrap();
    assert_eq!((names.len(), &found["more"]), (499, &json!(true)));
    assert_eq!((&names[0], &names[1]), (&json!("main"), &json!("topic/0")));
    assert_eq!(found["usual"], "main");
    let without = json!({ "repository": at_work });
    assert_eq!(done(riley.post(BRANCHES, without).await).await, found);
    let elsewhere = json!({ "repository": elsewhere });
    let unknown = json!({ "repository": "https://github.com/greenhouse/none" });
    let none = json!({ "usual": null, "names": [], "more": false });
    for of in [elsewhere, unknown.clone()] {
        assert_eq!(done(riley.post(BRANCHES, of).await).await, none);
    }
    // GitHub names only the first 500, and the usual one isn't always among them.
    let large = "work/large";
    place.github.add(large, &[("a.txt", "a\n")]).await;
    let many = (0..520).map(|number| format!("topic/{number}"));
    place.github.add_branches(large, many);
    place.github.set_usual_branch(large, "zebra");
    let of = json!({ "repository": format!("https://github.com/{large}") });
    let found = done(riley.post(BRANCHES, of).await).await;
    assert_eq!(found["usual"], "zebra");
    assert_eq!(found["names"][0], "zebra");
    refused(
        place.home.alex.post(BRANCHES, ask.clone()).await,
        StatusCode::NOT_FOUND,
    )
    .await;
    place.github.set_down(true);
    for of in [ask, unknown] {
        let said = refused(riley.post(BRANCHES, of).await, StatusCode::CONFLICT).await;
        assert!(said.contains("You can still type one"), "{said}");
    }
}
