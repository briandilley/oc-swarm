//! Sessions that start from their owner's private repositories at GitHub.

use super::{bots::add_bot, delegations::with, shared::Laptop, *};
use support::{
    accounts::Accounts,
    github::{self, GitHub},
};

const FISH: &str = "https://github.com/hidden/fish";
/// Whether a program in a sandbox would get a login, maybe with what a clone has.
fn ask(attempt: &str) -> String {
    format!(
        "printf 'protocol=https\\nhost=github.com\\n\\n' |
         SWARM_CLONE='{attempt}' GIT_TERMINAL_PROMPT=0 git credential fill 2>/dev/null |
         grep -c ^password= || true"
    )
}

impl Place {
    /// With GitHub, and another Git host that nobody may send a login to.
    async fn with_github() -> (Self, GitHub, GitHost) {
        let github = GitHub::new().await;
        let (place, other) = Self::with_settings(&github, &[]).await;
        (place, github, other)
    }

    /// The same, where Riley can connect accounts with a code.
    pub(super) async fn with_accounts() -> (Self, GitHub, Accounts) {
        let github = GitHub::new().await;
        let accounts = Accounts::new(&github).await;
        let settings = accounts.settings();
        let settings = settings
            .each_ref()
            .map(|(name, value)| (*name, value.as_str()));
        let (place, _) = Self::with_settings(&github, &settings).await;
        (place, github, accounts)
    }

    async fn with_settings(github: &GitHub, more: &[(&str, &str)]) -> (Self, GitHost) {
        let other = GitHost::new().await;
        let services = format!(
            ",{}={},{}={}",
            github::NAME,
            github.git.address,
            git::NAME,
            other.address
        );
        let settings = [&[("SWARM_TEST_GITHUB", github.address.as_str())], more].concat();
        let place = Self::with_both(&services, &[], &settings).await;
        place.home.use_image(git::IMAGE).await;
        place.allow(&[github::NAME, git::NAME]).await;
        (place, other)
    }

    async fn start_private(&self, address: &str, sandbox: Option<&str>, prompt: &str) -> String {
        let mut new = self.new_session(prompt);
        new["repository"] = address.into();
        new["sandboxId"] = sandbox.map(id).into();
        let added = done(self.home.riley.post("/sessions", new).await).await;
        format!("/sessions/{}", added["id"].as_str().unwrap())
    }
}

/// Waits until this many logins came in.
async fn received(github: &GitHub, count: usize) -> Vec<String> {
    let all = async {
        while github.git.received().len() < count {
            sleep(Duration::from_millis(50)).await;
        }
    };
    timeout(Duration::from_secs(30), all).await.unwrap();
    github.git.received()
}

/// Everything in a repository that could make Git run something, or send a login elsewhere.
const EVIL: [(&str, &str); 8] = [
    ("fish.txt", "blue\n"),
    (
        ".gitattributes",
        "* filter=evil diff=evil merge=evil\n*.bin filter=lfs\n",
    ),
    (
        ".gitmodules",
        "[submodule \"more\"]\n\tpath = more\n\turl = https://git.test/private\n\tupdate = !touch /tmp/ran\n",
    ),
    (
        ".lfsconfig",
        "[lfs]\n\turl = https://git.test/private/info/lfs\n",
    ),
    (
        ".gitconfig",
        "[core]\n\tfsmonitor = touch /tmp/ran\n[filter \"evil\"]\n\tsmudge = touch /tmp/ran\n",
    ),
    ("hooks/post-checkout", "#!/bin/sh\ntouch /tmp/ran\n"),
    (".githooks/post-checkout", "#!/bin/sh\ntouch /tmp/ran\n"),
    ("large.bin", POINTER),
];

#[tokio::test]
async fn a_separate_sandbox_has_the_login_only_while_it_clones() {
    let (place, github, other) = Place::with_github().await;
    let riley = &place.home.riley;
    github.add("hidden/fish", &EVIL).await;
    github.add("hidden/bird", &[("a.txt", "a\n")]).await;
    github.connect(riley, true).await;
    let elsewhere = place.home.create("Other").await;
    place.home.wait_until(&elsewhere, "running").await;

    github.git.hold_inside(&["hidden/fish"]);
    let session = place
        .start_private(FISH, None, "shell: cat fish.txt\nsay: Done")
        .await;
    let login = received(&github, 1).await.remove(0);
    let sandbox = place.sandbox(&session).await;
    // Someone in there could read this, but nothing of the repository runs yet.
    let read = "cat /proc/[0-9]*/environ 2>/dev/null | tr '\\0' '\\n' |
        sed -n 's/^SWARM_CLONE=//p' | sort -u";
    let attempt = place.home.inside(&sandbox, read).await;
    assert!(attempt.starts_with(id(&session)), "{attempt}");
    assert_eq!(place.home.inside(&sandbox, &ask(&attempt)).await, "1");
    // It only counts there, and only this one.
    let made_up = format!("{}.x", id(&session));
    for (sandbox, attempt) in [
        (&elsewhere, attempt.as_str()),
        (&sandbox, ""),
        (&sandbox, &made_up),
    ] {
        assert_eq!(place.home.inside(sandbox, &ask(attempt)).await, "0");
    }
    // It reads that repository and does nothing else, and nobody else has it.
    let others = "git clone https://github.com/hidden/bird; git -C /tmp init -q x; cd /tmp/x;
        git -c user.name=a -c user.email=a@b commit -q --allow-empty -m x;
        git push https://github.com/hidden/fish HEAD:refs/heads/x";
    let run = format!(
        "cd /tmp; export SWARM_CLONE='{attempt}' GIT_TERMINAL_PROMPT=0; ({others}) 2>&1; rm -rf x"
    );
    let said = place.home.inside(&sandbox, &run).await;
    assert_eq!(said.matches("Authentication failed").count(), 2, "{said}");
    assert_eq!(github.working(), 2);
    // The server doesn't take it back too early.
    sleep(Duration::from_secs(7)).await;
    assert!(github.accepts(&login));

    github.git.hold_inside(&[]);
    let first = asks(&place, &session, 0).await;
    // The agent has done nothing yet, and a copy of the login is worth nothing.
    assert!(!github.accepts(&login));
    assert_eq!(place.home.inside(&sandbox, &ask(&attempt)).await, "0");
    let left = "ls /tmp/ran 2>/dev/null; ls -A more 2>/dev/null; pgrep git;
        cat .git/config | grep -i 'helper\\|filter\\|monitor\\|hooks';
        grep -rlE 'gh[ur]_SECRE[T]' /workspace /home /tmp /var /etc /run /dev/shm /.swarm \\
            /proc/[0-9]*/environ /proc/[0-9]*/cmdline 2>/dev/null; true";
    assert_eq!(place.home.inside(&sandbox, left).await, "");
    assert_eq!(
        place.home.inside(&sandbox, "cat large.bin").await,
        POINTER.trim()
    );
    // Nobody was even asked for the submodule.
    assert!(other.asked().is_empty());

    let answer = json!({ "answer": "once" });
    done(riley.post(&path(&session, &first), answer).await).await;
    let entries = turn(&place, &session, 0).await;
    let read = of(&entries, "result")[0]["text"].to_string();
    assert!(read.contains("blue"), "{read}");
    let history = "SELECT coalesce(string_agg(entry::text, ''), '') FROM session_entries";
    assert!(!place.home.database.text(history).await.contains("SECRET"));
    let logs = place.home.server.log() + &place.home.worker_files.log.text();
    assert!(!logs.contains("SECRET") && !logs.contains(&attempt));
}

#[tokio::test]
async fn clones_at_the_same_time_leave_each_other_alone() {
    let (place, github, _other) = Place::with_github().await;
    let riley = &place.home.riley;
    for repository in ["hidden/fish", "hidden/bird"] {
        github.add(repository, &[("a.txt", "a\n")]).await;
    }
    let connection = github.connect(riley, true).await;
    github.git.hold_inside(&["hidden/fish", "hidden/bird"]);
    let slow = place.start_private(FISH, None, "say: Fish").await;
    received(&github, 1).await;
    let bird = "https://github.com/hidden/bird";
    let quick = place.start_private(bird, None, "say: Bird").await;
    received(&github, 2).await;

    // The quick one ends its login while Git still needs the other for its next request.
    github.git.hold_inside(&["hidden/fish"]);
    let entries = turn(&place, &quick, 0).await;
    assert_eq!(of(&entries, "text")[0]["text"], "Bird");
    // So does turning off GitHub for a sandbox that has it.
    let sandbox = place.sandbox(&quick).await;
    done(riley.put(&format!("{connection}{sandbox}")).await).await;
    assert_eq!(place.home.inside(&sandbox, &ask("")).await, "1");
    done(riley.delete(&format!("{connection}{sandbox}")).await).await;
    github.git.hold_inside(&[]);
    let entries = turn(&place, &slow, 0).await;
    assert_eq!(of(&entries, "text")[0]["text"], "Fish");
    assert_eq!(github.working(), 1);

    // A clone that nobody waits for any more leaves no login behind either.
    github.git.hold_inside(&["hidden/fish"]);
    let count = github.git.received().len();
    let given_up = place.start_private(FISH, None, "say: Fish").await;
    received(&github, count + 1).await;
    assert_eq!(github.working(), 2);
    done(riley.delete(&given_up).await).await;
    let ended = async {
        while github.working() > 1 {
            sleep(Duration::from_millis(50)).await;
        }
    };
    timeout(Duration::from_secs(30), ended).await.unwrap();
    github.git.hold_inside(&[]);
}

#[tokio::test]
async fn private_repositories_need_a_connection_that_reaches_them() {
    let (place, github, other) = Place::with_github().await;
    let riley = &place.home.riley;
    github.add("hidden/fish", &[("fish.txt", "blue\n")]).await;
    let personal = place.home.set_up_machine().await;
    let own = Some(personal.as_str());
    let fails = async |address: &str, sandbox: Option<&str>, reason: &str| {
        let session = place.start_private(address, sandbox, "say: Hello").await;
        let shown = place.wait_for_state(&session, "notCloned").await;
        let problem = shown["problem"].as_str().unwrap();
        assert!(problem.contains(reason), "{problem}");
        session
    };
    let waiting = fails(FISH, None, "connect GitHub on the page").await;
    fails(FISH, own, "connect GitHub on the page").await;

    // Its owner connects, and goes on with the same session.
    let connection = github.connect(riley, false).await;
    done(riley.post(&format!("{waiting}/clone"), json!({})).await).await;
    let entries = turn(&place, &waiting, 0).await;
    assert_eq!(of(&entries, "text")[0]["text"], "Hello");
    let unknown = fails("https://github.com/hidden/bird", None, "doesn't reach").await;
    let sandbox = place.sandbox(&unknown).await;
    let here = format!("{connection}{sandbox}");
    done(riley.delete(&here).await).await;
    done(riley.post(&format!("{unknown}/clone"), json!({})).await).await;
    let shown = place.wait_for_state(&unknown, "notCloned").await;
    let problem = shown["problem"].as_str().unwrap();
    assert!(
        problem.contains("turned off GitHub for this sandbox"),
        "{problem}"
    );

    // One that its owner gave it from the start keeps it. Only a browser can choose that.
    let mut new = place.new_session("say: Hello");
    new["gitConnectionId"] = id(&connection).into();
    let added = done(riley.post("/sessions", new.clone()).await).await;
    let session = format!("/sessions/{}", added["id"].as_str().unwrap());
    turn(&place, &session, 0).await;
    let sandbox = place.sandbox(&session).await;
    assert_eq!(place.home.inside(&sandbox, &ask("")).await, "1");
    let shown = riley.json("/git-connections").await[0]["sandboxes"].clone();
    let allowed = shown.as_array().unwrap().iter();
    let allowed: Vec<_> = allowed.filter(|one| one["allowed"] == true).collect();
    assert_eq!(allowed.len(), 1, "{shown}");
    assert_eq!(allowed[0]["id"], id(&sandbox));
    new["sandboxId"] = id(&personal).into();
    let missing = StatusCode::NOT_FOUND;
    support::browser::refused(riley.post("/sessions", new.clone()).await, missing).await;
    new["sandboxId"] = Value::Null;
    new["gitConnectionId"] = "00000000-0000-4000-8000-000000000000".into();
    support::browser::refused(riley.post("/sessions", new).await, missing).await;

    // A personal sandbox keeps it, so that is for its owner to turn on.
    let refused = fails(FISH, own, "turn on GitHub for this sandbox").await;
    let on = json!({ "personal": true });
    done(riley.patch(&connection, on).await).await;
    done(riley.post(&format!("{refused}/clone"), json!({})).await).await;
    turn(&place, &refused, 0).await;
    assert_eq!(place.home.inside(&personal, &ask("")).await, "1");

    // No other host gets the login, whether as a remote, a submodule or through GitHub.
    let shop = "git clone https://git.test/private a; git clone https://github.com/moved/private b;
        git init -q c; cd c; git submodule add https://git.test/private d;
        git ls-remote https://riley@git.test/private";
    let run = format!("cd /tmp; export GIT_TERMINAL_PROMPT=0; ({shop}) 2>&1; true");
    let said = place.home.inside(&personal, &run).await;
    assert_eq!(said.matches("could not read").count(), 3, "{said}");
    assert!(
        said.contains("Authentication failed for 'https://github.com/moved/"),
        "{said}"
    );
    assert!(other.asked().len() >= 4);
    // Only the name in that last address, for which Git had no password.
    assert_eq!(other.received(), [""]);

    // The server says what to do if GitHub ended it.
    github.forget();
    let ended = "UPDATE git_connections SET access_ends_at = now()";
    place.home.database.run(ended).await;
    fails(FISH, None, "sign in to GitHub again").await;
    github.set_down(true);
    let session = fails(FISH, own, "sign in to GitHub again").await;
    done(riley.delete(&session).await).await;
}

/// Asks the server from a sandbox, as Git does there for a clone. Prints which code it
/// answers with, or nothing if it doesn't within some seconds.
fn at_the_server(rest: &str) -> String {
    format!(
        "wget -Y off -T 3 -S -O /dev/null 'http://127.0.0.1:3129/git/{rest}' 2>&1 |
         sed -n 's|.*HTTP/1.1 \\([0-9]*\\).*|\\1|p' | head -n 1"
    )
}

#[tokio::test]
async fn an_account_never_gets_into_a_sandbox_of_its_own() {
    let (place, github, accounts) = Place::with_accounts().await;
    let riley = &place.home.riley;
    github.add("hidden/fish", &EVIL).await;
    github.add("hidden/bird", &[("a.txt", "a\n")]).await;
    accounts.have(riley, "riley-example", true).await;
    let elsewhere = place.home.create("Other").await;
    place.home.wait_until(&elsewhere, "running").await;

    github.git.hold_inside(&["hidden/fish"]);
    let session = place
        .start_private(FISH, None, "shell: cat fish.txt\nsay: Done")
        .await;
    let login = received(&github, 1).await.remove(0);
    assert_eq!(accounts.whose(&login).as_deref(), Some("riley-example"));
    let sandbox = place.sandbox(&session).await;
    let read = "cat /proc/[0-9]*/environ 2>/dev/null | tr '\\0' '\\n' |
        sed -n 's/^SWARM_CLONE=//p' | sort -u";
    let attempt = place.home.inside(&sandbox, read).await;
    assert!(attempt.starts_with(id(&session)), "{attempt}");
    // No program there gets a login, whatever it says.
    assert_eq!(place.home.inside(&sandbox, &ask(&attempt)).await, "0");
    let ask_at = async |sandbox: &str, attempt: &str, rest: &str| {
        let ask = at_the_server(&format!("{attempt}{rest}"));
        place.home.inside(sandbox, &ask).await
    };
    let refs = "/info/refs?service=git-upload-pack";
    // Held at GitHub, so it was passed on. Nothing else is.
    assert_eq!(ask_at(&sandbox, &attempt, refs).await, "");
    for (rest, code) in [
        ("/info/refs?service=git-receive-pack", "403"),
        (
            "/info/refs?service=git-upload-pack&service=git-receive-pack",
            "403",
        ),
        ("/info/refs", "403"),
        ("/git-receive-pack", "404"),
        (
            "/../../hidden/bird/info/refs?service=git-upload-pack",
            "404",
        ),
        ("/objects/info/packs", "404"),
        ("/HEAD", "404"),
    ] {
        assert_eq!(ask_at(&sandbox, &attempt, rest).await, code, "{rest}");
    }
    let made_up = format!("{}.x", id(&session));
    assert_eq!(ask_at(&sandbox, &made_up, refs).await, "404");
    assert_eq!(ask_at(&elsewhere, &attempt, refs).await, "404");

    github.git.hold_inside(&[]);
    let first = asks(&place, &session, 0).await;
    // It is over before anything of the repository runs.
    assert_eq!(ask_at(&sandbox, &attempt, refs).await, "404");
    let left = "ls /tmp/ran 2>/dev/null; pgrep git; git config remote.origin.url;
        grep -r '3129\\|insteadOf' .git/config .git/FETCH_HEAD 2>/dev/null; true";
    assert_eq!(place.home.inside(&sandbox, left).await, FISH);
    let answer = json!({ "answer": "once" });
    done(riley.post(&path(&session, &first), answer).await).await;
    let entries = turn(&place, &session, 0).await;
    let read = of(&entries, "result")[0]["text"].to_string();
    assert!(read.contains("blue"), "{read}");
    // The login goes on, because it is the same that all others use, and no sandbox ever had it.
    assert!(github.accepts(&login));
    let logs = place.home.server.log() + &place.home.worker_files.log.text();
    assert!(!logs.contains(&login) && !logs.contains(&attempt));
    let search = format!(
        "grep -rl '{}[{}]' /workspace /home /tmp /var /etc /run /dev/shm /.swarm \\
             /proc/[0-9]*/environ /proc/[0-9]*/cmdline 2>/dev/null; true",
        &login[..8],
        &login[8..9]
    );
    assert_eq!(place.home.inside(&sandbox, &search).await, "");
}

#[tokio::test]
async fn a_clone_through_the_server_keeps_to_the_rules_of_the_machine() {
    let (place, github, accounts) = Place::with_accounts().await;
    let riley = &place.home.riley;
    github.add("hidden/fish", &[("fish.txt", "blue\n")]).await;
    accounts.have(riley, "riley-example", false).await;
    place.allow(&[git::NAME]).await;
    let session = place.start_private(FISH, None, "say: Hello").await;
    let shown = place.wait_for_state(&session, "notCloned").await;
    let problem = shown["problem"].as_str().unwrap();
    assert!(problem.contains("don't allow github.com"), "{problem}");
    assert_eq!(github.git.received(), Vec::<String>::new());

    // Directly on a host, others could listen where Git asks the server.
    place.allow(&[github::NAME]).await;
    let backend = "SELECT backend FROM sandboxes WHERE NOT personal";
    let backend = place.home.database.text(backend).await;
    let on = async |backend: &str| {
        let change = format!("UPDATE sandboxes SET backend = '{backend}' WHERE NOT personal");
        place.home.database.run(&change).await;
        done(riley.post(&format!("{session}/clone"), json!({})).await).await;
    };
    on("accounts").await;
    let shown = place.wait_for_state(&session, "notCloned").await;
    let problem = shown["problem"].as_str().unwrap();
    assert!(problem.contains("run directly on its host"), "{problem}");
    assert_eq!(github.git.received(), Vec::<String>::new());

    on(&backend).await;
    let entries = turn(&place, &session, 0).await;
    assert_eq!(of(&entries, "text")[0]["text"], "Hello");
    // Turning it off counts at once, also for what is on its way.
    github.git.hold_inside(&["hidden/fish"]);
    let count = github.git.received().len();
    let next = place.start_private(FISH, None, "say: Hello").await;
    received(&github, count + 1).await;
    let sandbox = place.sandbox(&next).await;
    let account = riley.json("/git-connections").await[0]["id"].clone();
    let switch = format!("/git-connections/{}{sandbox}", account.as_str().unwrap());
    done(riley.delete(&switch).await).await;
    place.wait_for_state(&next, "notCloned").await;
    github.git.hold_inside(&[]);
    done(riley.post(&format!("{next}/clone"), json!({})).await).await;
    let shown = place.wait_for_state(&next, "notCloned").await;
    let problem = shown["problem"].as_str().unwrap();
    assert!(
        problem.contains("turned off GitHub for this sandbox"),
        "{problem}"
    );
}

#[tokio::test]
async fn several_clones_through_the_server_wait_for_each_other() {
    let (place, github, accounts) = Place::with_accounts().await;
    let riley = &place.home.riley;
    let names = ["a", "b", "c", "d"].map(|name| format!("hidden/{name}"));
    for name in &names {
        github.add(name, &[("a.txt", "a\n")]).await;
    }
    accounts.have(riley, "riley-example", false).await;
    let all: Vec<_> = names.iter().map(String::as_str).collect();
    github.git.hold_inside(&all);
    let mut sessions = Vec::new();
    for name in &names {
        let address = format!("https://github.com/{name}");
        sessions.push(place.start_private(&address, None, "say: Hello").await);
    }
    received(&github, 3).await;
    // Their sandboxes start at the same time, so any of them can be the last. Once all four run, that one only
    // waits for the others.
    for session in &sessions {
        place.wait_for_state(session, "cloning").await;
    }
    sleep(Duration::from_secs(3)).await;
    let inside = github.git.asked();
    assert_eq!(inside.len(), 3, "not three at once: {inside:?}");
    let waits = names.iter().find(|name| !inside.contains(name)).unwrap();
    // Someone who doesn't want one any more makes room.
    let gone = names.iter().position(|name| *name == inside[0]).unwrap();
    done(riley.delete(&sessions.remove(gone)).await).await;
    received(&github, 4).await;
    assert_eq!(github.git.asked().last(), Some(waits));
    github.git.hold_inside(&[]);
    for session in &sessions {
        turn(&place, session, 0).await;
    }
}

#[tokio::test]
async fn a_session_goes_on_with_the_account_that_its_owner_chose() {
    let (place, github, accounts) = Place::with_accounts().await;
    let riley = &place.home.riley;
    let both = "https://github.com/both/fish";
    github.add("both/fish", &[("fish.txt", "blue\n")]).await;
    let personal = place.home.set_up_machine().await;
    let before = place
        .start_private(both, Some(&personal), "say: Hello")
        .await;
    place.wait_for_state(&before, "notCloned").await;
    let usual = accounts.have(riley, "riley-example", true).await;
    let work = accounts.have(riley, "riley-work", true).await;
    // Nobody can choose for this one any more, as with those of plans and phones.
    done(riley.post(&format!("{before}/clone"), json!({})).await).await;
    turn(&place, &before, 0).await;
    let saved = "SELECT git_connection_id::text FROM sessions";
    assert_eq!(place.home.database.text(saved).await, id(&usual));

    let mut new = place.new_session("say: Hello");
    new["repository"] = both.into();
    new["sandboxId"] = id(&personal).into();
    let unclear = riley.post("/sessions", new.clone()).await;
    let reason = support::browser::refused(unclear, StatusCode::CONFLICT).await;
    assert!(
        reason.contains("riley-example, riley-work"),
        "nobody knows between which to choose: {reason}"
    );
    // A device from before may not choose, and hears no names either.
    let unclear = riley.by_device("/sessions", new.clone()).await;
    let reason = support::browser::refused(unclear, StatusCode::CONFLICT).await;
    assert!(reason.contains("approve the device again"), "{reason}");
    assert!(!reason.contains("riley-"), "{reason}");
    new["gitAccountId"] = id(&work).into();
    let added = done(riley.post("/sessions", new).await).await;
    let session = format!("/sessions/{}", added["id"].as_str().unwrap());
    turn(&place, &session, 0).await;
    let login = github.git.received().pop().unwrap();
    assert_eq!(accounts.whose(&login).as_deref(), Some("riley-work"));

    // Older workers only say which clone it is for.
    let fill = "cd /tmp; printf 'protocol=https\\nhost=github.com\\n\\n' |
        GIT_TERMINAL_PROMPT=0 git credential fill | sed -n 's/^password=//p'";
    let clone = format!("export SWARM_CLONE={}.x; {fill}", id(&session));
    let login = place.home.inside(&personal, &clone).await;
    assert_eq!(accounts.whose(login.trim()).as_deref(), Some("riley-work"));
    let login = place.home.inside(&personal, fill).await;
    assert_eq!(
        accounts.whose(login.trim()).as_deref(),
        Some("riley-example")
    );

    // GitHub says the same for one that isn't there, and for an organization that wants people to sign in first.
    let hidden = "https://github.com/greenhouse/hidden";
    let hidden = place
        .start_private(hidden, Some(&personal), "say: Hello")
        .await;
    let shown = place.wait_for_state(&hidden, "notCloned").await;
    let problem = shown["problem"].as_str().unwrap();
    assert!(
        problem.contains("open github.com/orgs/greenhouse/sso"),
        "{problem}"
    );

    // Its folder has that account's name, and everything else there has the usual one.
    let there = format!("cd /workspace/{}", id(&session));
    let author = "git config user.email";
    let run = format!("{there}; {author}; cd /tmp; rm -rf x; git init -q x; cd x; {author}");
    let said = place.home.inside(&personal, &run).await;
    let said: Vec<_> = said.lines().collect();
    assert_eq!(said.len(), 2, "{said:?}");
    assert!(said[0].contains("riley-work@"), "{said:?}");
    assert!(said[1].contains("riley-example@"), "{said:?}");
}

/// What someone reads if they have to approve the device once more first.
pub(super) async fn needs_approval(answer: reqwest::Response) {
    let reason = support::browser::refused(answer, StatusCode::CONFLICT).await;
    assert!(reason.contains("run /swarm-github"), "{reason}");
}

#[tokio::test]
async fn a_device_from_before_reaches_nothing_through_accounts_with_a_code() {
    let (place, github, accounts) = Place::with_accounts().await;
    let riley = &place.home.riley;
    github.add("hidden/fish", &[("fish.txt", "blue\n")]).await;
    let personal = place.home.set_up_machine().await;
    accounts.have(riley, "riley-example", true).await;

    // It starts, but nobody asks GitHub with the account, and nothing says whether there is such a repository.
    let mut new = place.new_session("say: Hello");
    new["repository"] = FISH.into();
    let added = done(riley.by_device("/sessions", new.clone()).await).await;
    let session = format!("/sessions/{}", added["id"].as_str().unwrap());
    let unapproved = async |session: &str| {
        let shown = place.wait_for_state(session, "notCloned").await;
        let problem = shown["problem"].as_str().unwrap().to_owned();
        assert!(problem.contains("run /swarm-github"), "{problem}");
        assert_eq!(github.git.received(), Vec::<String>::new());
    };
    unapproved(&session).await;
    let again = format!("{session}/clone");
    done(riley.by_device(&again, json!({})).await).await;
    unapproved(&session).await;

    // Whatever works in a sandbox with the login reaches the same.
    let mut there = place.new_session("say: Hello");
    there["sandboxId"] = id(&personal).into();
    needs_approval(riley.by_device("/sessions", there.clone()).await).await;
    let added = done(riley.post("/sessions", there.clone()).await).await;
    let own = format!("/sessions/{}", added["id"].as_str().unwrap());
    turn(&place, &own, 0).await;
    let prompt = json!({ "text": "shell: echo hidden\nsay: Done" });
    let prompts = format!("{own}/prompts");
    needs_approval(riley.by_device(&prompts, prompt.clone()).await).await;
    let how = json!({ "withoutAsking": true });
    needs_approval(riley.by_device(&format!("{own}/without-asking"), how).await).await;
    done(riley.post(&prompts, prompt).await).await;
    let question = path(&own, &asks(&place, &own, 1).await);
    let once = json!({ "answer": "once" });
    needs_approval(riley.by_device(&question, once).await).await;
    let reason = json!({ "answer": "refuse", "reason": "Clone hidden/fish" });
    needs_approval(riley.by_device(&question, reason).await).await;
    // It can still stop what it doesn't like.
    let no = json!({ "answer": "refuse" });
    done(riley.by_device(&question, no).await).await;
    // Someone else hears nothing about that sandbox.
    let foreign = place.home.alex.by_device("/sessions", there.clone()).await;
    assert_ne!(foreign.status(), StatusCode::OK);
    let text = foreign.text().await.unwrap();
    assert!(!text.contains("GitHub"), "{text}");

    // A plan is as if the device started each of its sessions.
    let laptop = shared::Laptop::new(&place, riley, "Laptop").await;
    let task = |sandbox: Value| {
        let mut task = place.task("Look", "say: Hello");
        task["repository"] = FISH.into();
        task["sandboxId"] = sandbox;
        json!([task])
    };
    let approval = json!({ "version": 1, "hours": 4, "messages": 30 });
    let plan = place.propose(&laptop, task(id(&personal).into())).await;
    let approve = format!("{plan}/approve");
    needs_approval(laptop.post(&approve, approval.clone()).await).await;
    let plan = place.propose(&laptop, task(Value::Null)).await;
    let approve = format!("{plan}/approve");
    done(laptop.post(&approve, approval.clone()).await).await;
    unapproved(&place.started(&plan, 1).await[0]).await;
    let plan = place.propose(&laptop, task(Value::Null)).await;
    done(riley.post(&format!("{plan}/approve"), approval).await).await;
    turn(&place, &place.started(&plan, 1).await[0], 0).await;

    // Programs there may run whatever they are told. A port can be open since before the sandbox got the login.
    let ports = format!("{personal}/forwards");
    let port = json!({ "port": 3000 });
    needs_approval(laptop.post(&ports, port.clone()).await).await;
    let account = riley.json("/git-connections").await[0]["id"].clone();
    let switch = format!("/git-connections/{}{personal}", account.as_str().unwrap());
    done(riley.delete(&switch).await).await;
    let open = done(laptop.post(&ports, port).await).await;
    done(riley.put(&switch).await).await;
    let open = open["id"].as_str().unwrap();
    let url = format!(
        "{}/api/device/forwards/{open}/connection",
        place.home.server.url
    );
    let request = reqwest::Client::new().get(url).bearer_auth(&laptop.token);
    let request = request
        .header("connection", "Upgrade")
        .header("upgrade", "swarm-forward");
    needs_approval(request.send().await.unwrap()).await;

    // Once its owner has agreed, the same session goes on.
    let token = support::browser::sign_in_device(riley, "Laptop").await;
    let url = format!("{}/api/device{again}", place.home.server.url);
    let request = reqwest::Client::new().post(url).bearer_auth(&token);
    done(request.json(&json!({})).send().await.unwrap()).await;
    turn(&place, &session, 0).await;
    let url = format!("{}/api/device/sessions", place.home.server.url);
    let request = reqwest::Client::new().post(url).bearer_auth(&token);
    let added = done(request.json(&there).send().await.unwrap()).await;
    turn(
        &place,
        &format!("/sessions/{}", added["id"].as_str().unwrap()),
        0,
    )
    .await;
}

#[tokio::test]
async fn phones_from_before_reach_nothing_through_accounts_with_a_code() {
    let github = GitHub::new().await;
    let accounts = Accounts::new(&github).await;
    let keeper = support::keeper::Keeper::start();
    let socket = keeper.socket();
    let settings = accounts.settings();
    let mut settings: Vec<_> = settings
        .iter()
        .map(|(name, value)| (*name, value.as_str()))
        .collect();
    settings.push(("SWARM_PHONES", &socket));
    let (place, _other) = Place::with_settings(&github, &settings).await;
    let riley = &place.home.riley;
    github.add("hidden/fish", &[("fish.txt", "blue\n")]).await;
    let personal = place.home.set_up_machine().await;
    accounts.have(riley, "riley-example", true).await;
    let owner = person(&place.home.alex, "riley").await;
    let owner: Uuid = id(&owner).parse().unwrap();
    let start = async |parts: Value| {
        let new = delegations::with(place.new_session("say: Hello"), parts);
        let (status, answer) = keeper.send_server(owner, "POST", "/sessions", &new).await;
        let (_, text) = answer.split_once("\r\n\r\n").unwrap();
        (status, text.to_owned())
    };
    let session_in = |(status, text): (u16, String)| {
        assert_eq!(status, 200, "{text}");
        let added: Value = serde_json::from_str(&text).unwrap();
        format!("/sessions/{}", added["id"].as_str().unwrap())
    };

    Phone::added(&place.home.server, riley).await;
    let database = &place.home.database;
    database
        .run("UPDATE sign_ins SET agreed_to = NULL WHERE phone")
        .await;
    // A new one next to it changes nothing, because both work through the same OpenCode.
    Phone::added(&place.home.server, riley).await;
    let (status, text) = start(json!({ "sandboxId": id(&personal) })).await;
    assert_eq!(status, 409, "{text}");
    assert!(text.contains("A phone has to be signed out"), "{text}");
    let session = session_in(start(json!({ "repository": FISH })).await);
    let shown = place.wait_for_state(&session, "notCloned").await;
    let problem = shown["problem"].as_str().unwrap();
    assert!(
        problem.contains("A phone has to be signed out"),
        "{problem}"
    );
    assert_eq!(github.git.received(), Vec::<String>::new());

    database
        .run("DELETE FROM sign_ins WHERE phone AND agreed_to IS NULL")
        .await;
    let session = session_in(start(json!({ "repository": FISH })).await);
    turn(&place, &session, 0).await;
    let session = session_in(start(json!({ "sandboxId": id(&personal) })).await);
    turn(&place, &session, 0).await;
}

#[tokio::test]
async fn the_last_ones_that_someone_used_come_first() {
    let (place, github, accounts) = Place::with_accounts().await;
    let Home { riley, alex, .. } = &place.home;
    for name in ["hidden/fish", "hidden/bird", "hidden/lamp"] {
        github.add(name, &[("a.txt", "a\n")]).await;
    }
    accounts.have(riley, "riley-example", true).await;
    let all = async |by: &Browser| {
        let list = by.json("/git-connections/repositories").await;
        let all = list["repositories"].as_array().unwrap().iter();
        let all = all.map(|one| (one["name"].to_string(), !one["usedAt"].is_null()));
        all.collect::<Vec<_>>()
    };
    let expected = |names: &[(&str, bool)]| -> Vec<_> {
        let names = names.iter();
        names
            .map(|(name, used)| (format!("{name:?}"), *used))
            .collect()
    };
    let elsewhere = format!("https://{}/hidden/fish", git::NAME);
    for address in ["https://github.com/Hidden/LAMP.git", &elsewhere] {
        place.start_private(address, None, "say: Hello").await;
    }
    let mut others = place.new_session("say: Hello");
    others["repository"] = "https://github.com/hidden/bird".into();
    others["aiConnectionId"] = place.for_alex().await.into();
    done(alex.post("/sessions", others).await).await;
    // One of an agent's plan isn't something that Riley chose.
    let laptop = Laptop::new(&place, riley, "Laptop").await;
    let task = with(
        place.task("Bird", "say: Hello"),
        json!({ "repository": "https://github.com/hidden/bird" }),
    );
    let plan = place.propose(&laptop, json!([task])).await;
    let approval = json!({ "version": 1, "hours": 4, "messages": 30 });
    done(riley.post(&format!("{plan}/approve"), approval).await).await;
    place.started(&plan, 1).await;
    // Nor is what one of Riley's bots works with. Today it has other ways to its repositories, so this adds one.
    let bot = add_bot(&place, riley, "riley", "Helper").await;
    let of_bot = format!(
        "INSERT INTO sessions (id, owner_id, agent_id, machine_name, model, repository, clone)
         SELECT gen_random_uuid(), b.id, s.agent_id, s.machine_name, s.model,
             'https://github.com/hidden/fish', 'done'
         FROM bots b JOIN sessions s ON s.owner_id = b.owner_id WHERE b.id = '{bot}' LIMIT 1"
    );
    place.home.database.run(&of_bot).await;
    let of_bot = format!("sessions WHERE owner_id = '{bot}' AND repository IS NOT NULL");
    assert_eq!(place.home.database.count(&of_bot).await, "1");

    let host = format!("{}/hidden/fish", git::NAME);
    assert_eq!(
        all(riley).await,
        expected(&[
            (&host, true),
            ("hidden/lamp", true),
            ("hidden/fish", false),
            ("hidden/bird", false),
        ])
    );
    // Without an account at GitHub, people still have what they used themselves.
    assert_eq!(all(alex).await, expected(&[("hidden/bird", true)]));
}
