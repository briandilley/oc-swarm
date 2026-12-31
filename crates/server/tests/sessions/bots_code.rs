//! Bots with repositories. `git` in its sandboxes really asks the server, which asks a
//! stand-in for GitHub.

use super::{
    bots::Bot,
    support::{
        bot_github::{APP, BotGitHub, OWNER},
        git,
        slack::{ALEX, GENERAL, OTHERS, Slack},
    },
    *,
};

pub(super) const SHOP: &str = "greenhouse-team/shop";
pub(super) const NOTES: &str = "greenhouse-team/notes";
pub(super) const OPEN: &str = r#"open_repository: {"repository":"shop","topic":"Fix the total"}"#;
pub(super) const PROPOSE: &str = r#"pull_request: {"repository":"shop","title":"Fix the total","description":"It was **wrong**."}"#;

pub(super) const CANT_CHANGE: &str = "at GitHub they can't change this repository";
pub(super) const MERGE: &str = r#"merge_pull_request: {"repository":"shop"}"#;

/// Connected, but the app isn't installed yet.
pub(super) async fn with_github() -> (Bot, BotGitHub, i64, i64) {
    let github = BotGitHub::start().await;
    let shop = [
        ("AGENTS.md", "Always run the tests.\n"),
        (".agents/skills/release/SKILL.md", "How to release\n"),
    ];
    let shop = github.add(SHOP, &shop).await;
    let notes = github.add(NOTES, &[("private.txt", "PLANTED\n")]).await;
    let bot = Bot::unconnected(&[("SWARM_TEST_GITHUB", &github.address)]).await;
    bot.place.home.use_image(git::IMAGE).await;
    let bot = bot.set_up().await;
    let back = bot.makes_app(&github).await;
    let next = bot.riley().open(&back).await;
    // Before anything else, Riley shows who they are there.
    let shown = bot.riley().open(&github.allow(&next)).await;
    assert!(
        shown.ends_with(&format!("/apps/{APP}/installations/new")),
        "{shown}"
    );
    // Nothing of that stays, except for who it was. Each way back works once.
    assert_eq!(github.lock().ended, 1);
    let again = bot.riley().open(&back).await;
    assert_eq!(again, "/bots?problem=expired");
    let again = bot.riley().open(&github.allow(&next)).await;
    assert_eq!(again, "/bots?problem=expired");
    (bot, github, shop, notes)
}

impl Bot {
    /// Riley sends the form for the app of this bot, in the organization. Returns the way back.
    pub(super) async fn makes_app(&self, github: &BotGitHub) -> String {
        let new = json!({ "organization": "greenhouse-team" });
        let form = done(self.riley().post(&self.path("/github"), new).await).await;
        let path = "/organizations/greenhouse-team/settings/apps/new";
        github.create(&form, path)
    }

    pub(super) async fn use_repositories(&self, ids: &[i64]) {
        let chosen = json!({ "repositories": ids });
        done(self.put("/repositories", chosen).await).await;
    }

    pub(super) async fn code(&self, code: &str) {
        self.change(json!({ "code": code })).await;
    }
}

#[tokio::test]
async fn an_agent_opens_a_repository_and_a_pull_request() {
    let (bot, github, shop, _) = with_github().await;
    let list = bot.path("/github/repositories");
    let reason = refused(bot.riley().get(&list).await, StatusCode::CONFLICT).await;
    assert!(reason.contains("isn't installed"), "{reason}");
    github.install(true);
    let reach = bot.riley().json(&list).await;
    assert_eq!(reach["repositories"].as_array().unwrap().len(), 2);
    assert_eq!(reach["repositories"][0]["name"], NOTES);
    bot.use_repositories(&[shop]).await;
    let page = bot.page().await;
    assert_eq!(page["repositories"][0]["name"], SHOP);
    assert_eq!(page["github"]["owner"], "greenhouse-team");
    assert_eq!(page["github"]["person"], OWNER.1);
    assert_eq!(page["code"], "pull_requests");
    let shown = page.to_string();
    assert!(!shown.contains("PRIVATE") && !shown.contains("SECRET"));

    let change = "echo fixed > total.txt && git add . && git commit -qm Fix && git push 2>&1";
    let thread = bot.asks(&format!(
        "\n{OPEN}\nshell: cd shop && {change}\n{PROPOSE}\nshell: cd shop && git remote -v && env\nsay: Fixed"
    ));
    assert_eq!(bot.answers(&thread, 1).await, ["Fixed"]);
    let heard = bot.place.last_question();
    assert!(
        heard.contains("can use the repositories greenhouse-team/shop"),
        "{heard}"
    );
    for part in [
        "Always run the tests.",
        ".agents/skills/release/SKILL.md",
        "/pull/1",
    ] {
        assert!(heard.contains(part), "{part}: {heard}");
    }
    // No login ever gets into a sandbox.
    assert!(!heard.contains("ghs_SECRET"), "{heard}");
    let made = github.lock().pull_requests.clone();
    assert_eq!(made.len(), 1, "{made:?}");
    assert_eq!(
        (&made[0]["base"]["ref"], &made[0]["draft"]),
        (&json!("main"), &json!(true))
    );
    let text = made[0]["body"].as_str().unwrap();
    assert!(
        text.contains("It was **wrong**.") && text.contains("swarm-test.slack.com"),
        "{text}"
    );
    let branch = made[0]["head"]["ref"].as_str().unwrap().to_owned();
    assert!(branch.starts_with("swarm/fix-the-total-"), "{branch}");
    let who = github
        .git
        .look(SHOP, &["log", "-1", "--format=%an %ae %s", &branch])
        .await;
    let bot_name = format!("{APP}[bot]");
    let expected = format!("{bot_name} 4242+{bot_name}@users.noreply.github.com Fix\n");
    assert_eq!(who, expected);
    let link = "Done. Pull request: <https://github.com/greenhouse-team/shop/pull/1|greenhouse-team/shop#1>";
    bot.slack.wait_for_state(GENERAL, &thread, link).await;

    // The next prompt changes the same one.
    let again = PROPOSE.replace("Fix the total", "Fix all totals");
    let more = "cd shop && echo more >> total.txt && git commit -qam More && git push 2>&1";
    let more = format!("shell: {more}\n{again}\nsay: More");
    bot.slack.write(ALEX, GENERAL, Some(&thread), &more);
    bot.answers(&thread, 2).await;
    let made = github.lock().pull_requests.clone();
    assert_eq!(
        (made.len(), &made[0]["title"]),
        (1, &json!("Fix all totals"))
    );

    // A new sandbox goes on with the same branch.
    let change = "UPDATE sandboxes SET wanted = 'deleted' WHERE owner_id IN (SELECT id FROM bots)";
    bot.place.home.database.run(change).await;
    let gone = "sandboxes WHERE owner_id IN (SELECT id FROM bots)";
    while bot.place.home.database.count(gone).await != "0" {
        sleep(Duration::from_millis(200)).await;
    }
    // It reads the whole thread, so it does the first steps again.
    bot.slack.write(ALEX, GENERAL, Some(&thread), "Is it done?");
    let answers = bot.answers(&thread, 3).await;
    assert_eq!(answers[2], "Fixed");
    let heard = bot.place.last_question();
    let before = "already have a branch from before in greenhouse-team/shop";
    assert!(heard.contains(before), "{heard}");
    let commits = ["log", "--format=%s", &branch];
    let commits = github.git.look(SHOP, &commits).await;
    assert_eq!(commits, "Fix\nMore\nFix\nChange something\n");
    assert_eq!(github.lock().pull_requests.len(), 1);
}

#[tokio::test]
async fn a_thread_only_reaches_what_the_owner_allows() {
    let (bot, github, shop, notes) = with_github().await;
    github.install(true);
    bot.use_repositories(&[shop]).await;
    let to = |name: &str| format!("http://127.0.0.1:3129/git/{name}");
    let push = |to: &str| format!("shell: cd shop && git push origin {to} 2>&1; true");
    let steps = [
        r#"open_repository: {"repository":"notes","topic":"Look"}"#.to_owned(),
        // Nor with `git` itself, whether or not this thread has opened something.
        format!("shell: git ls-remote {} 2>&1; true", to(SHOP)),
        OPEN.into(),
        format!("shell: git ls-remote {} 2>&1; true", to(NOTES)),
        "shell: cd shop && git commit -q --allow-empty -m Empty && git tag v1".into(),
        push("HEAD:main"),
        push("HEAD:refs/heads/other"),
        push("v1"),
        push(":main"),
        push("--force HEAD:refs/heads/main HEAD"),
        "say: Tried".into(),
    ];
    let thread = bot.asks(&format!("\n{}", steps.join("\n")));
    bot.answers(&thread, 1).await;
    let heard = bot.place.last_question();
    assert!(
        heard.contains("Give the full name of one of this thread's repositories"),
        "{heard}"
    );
    assert_eq!(
        heard.matches("hasn't opened such a repository").count(),
        2,
        "{heard}"
    );
    assert_eq!(
        heard.matches("can change here, and not be deleted").count(),
        6,
        "{heard}"
    );
    assert!(
        !heard.contains("PLANTED") && !heard.contains("ghs_SECRET"),
        "{heard}"
    );
    // Nothing of that got through.
    let refs = ["for-each-ref", "--format=%(refname)"];
    assert_eq!(github.git.look(SHOP, &refs).await, "refs/heads/main\n");
    let count = github
        .git
        .look(SHOP, &["rev-list", "--count", "main"])
        .await;
    assert_eq!(count, "1\n");

    // Changes count at once, also for what is open already.
    let tell = async |steps: &str, count: usize| {
        bot.slack.write(ALEX, GENERAL, Some(&thread), steps);
        bot.answers(&thread, count).await;
        bot.place.last_question()
    };
    bot.code("read").await;
    let steps = format!(
        "{}\nshell: cd shop && git fetch 2>&1 && echo fetched\nsay: Read",
        push("HEAD")
    );
    let heard = tell(&steps, 2).await;
    assert!(heard.contains("only lets it read repositories"), "{heard}");
    assert!(heard.contains("fetched\\n"), "{heard}");
    bot.code("pull_requests").await;
    bot.use_repositories(&[notes]).await;
    let steps = "shell: cd shop && git fetch 2>&1; true\nsay: Gone";
    let heard = tell(steps, 3).await;
    assert_eq!(
        heard.matches("hasn't opened such a repository").count(),
        3,
        "{heard}"
    );
    bot.use_repositories(&[shop]).await;

    // A channel can have fewer than the bot, also for what is open already.
    let of_channel = format!("/channels/{GENERAL}/repositories");
    let rights = json!({ "mayAllow": true, "mayMerge": true, "ownRepositories": true });
    bot.guest("channel", GENERAL, rights).await;
    let steps = "shell: cd shop && git fetch 2>&1; true\nsay: None";
    let heard = tell(steps, 4).await;
    assert_eq!(
        heard.matches("hasn't opened such a repository").count(),
        4,
        "{heard}"
    );
    let chosen = json!({ "repositories": [shop, notes] });
    done(bot.put(&of_channel, chosen).await).await;
    // The bot itself doesn't have the other one.
    let page = bot.page().await;
    assert_eq!(page["guests"][0]["repositories"], json!([shop]));
    let steps = "shell: cd shop && git fetch 2>&1 && echo fetched-again\nsay: Some";
    let heard = tell(steps, 5).await;
    assert!(heard.contains("fetched-again\\n"), "{heard}");

    done(bot.riley().delete(&bot.path("/github")).await).await;
    let page = bot.page().await;
    assert_eq!(page["github"], Value::Null);
    assert_eq!(page["repositories"], json!([]));
    assert_eq!(page["guests"][0]["repositories"], json!([]));
    // Only for channels that were added, and only repositories that the app reaches.
    let path = format!("/channels/{OTHERS}/repositories");
    let answer = bot.put(&path, json!({ "repositories": [] })).await;
    refused(answer, StatusCode::NOT_FOUND).await;
    let chosen = json!({ "repositories": [shop] });
    let answer = bot.put("/repositories", chosen).await;
    let reason = refused(answer, StatusCode::UNPROCESSABLE_ENTITY).await;
    assert!(reason.contains("Connect GitHub first"), "{reason}");
}

#[tokio::test]
async fn what_changes_meanwhile_counts() {
    let (bot, github, shop, notes) = with_github().await;
    github.install(true);
    bot.use_repositories(&[shop, notes]).await;
    let thread = bot.asks(&format!("\n{OPEN}\nsay: Opened"));
    bot.answers(&thread, 1).await;

    // A push that says what it changes only after the owner changed something.
    let line =
        r#"$(git rev-parse HEAD) $(git rev-parse HEAD) refs/heads/$(git branch --show-current)"#;
    let push = format!(
        r#"cd shop && line="{line}" && {{ printf 'POST /git/{SHOP}/git-receive-pack HTTP/1.0\r\nContent-Length: 1000\r\n\r\n'; sleep 6; printf '%04x%s\0quiet0000' $((${{#line}} + 10)) "$line"; sleep 3; }} | nc 127.0.0.1 3129; true"#
    );
    bot.slack.write(
        ALEX,
        GENERAL,
        Some(&thread),
        &format!("shell: {push}\nsay: Held"),
    );
    sleep(Duration::from_secs(3)).await;
    bot.code("read").await;
    bot.answers(&thread, 2).await;
    let heard = bot.place.last_question();
    assert!(heard.contains("only lets it read repositories"), "{heard}");
    bot.code("pull_requests").await;

    // One that is on its way to GitHub already, up to its last bytes.
    tell(&bot, &thread, &format!("shell: cd shop && {CHANGE}")).await;
    let branch = "for-each-ref --format=%(refname:short) refs/heads/swarm";
    let branch: Vec<&str> = branch.split(' ').collect();
    let branch = github.git.look(SHOP, &branch).await.trim().to_owned();
    let commits = async || {
        let log = ["log", "--format=%s", &branch];
        github.git.look(SHOP, &log).await
    };
    let before = commits().await;
    assert!(before.starts_with("Fix\n"), "{before}");
    let make = r#"cd shop && git commit -q --allow-empty -m Held && old=$(git rev-parse HEAD~1) && new=$(git rev-parse HEAD) && line="$old $new refs/heads/$(git branch --show-current)" && { printf '%04x%s\0 report-status0000' $((${#line} + 19)) "$line"; printf '%s\n^%s\n' $new $old | git pack-objects -q --revs --stdout; } > ../push; wc -c ../push"#;
    let send = format!(
        r#"size=$(cat push | wc -c); {{ printf 'POST /git/{SHOP}/git-receive-pack HTTP/1.0\r\nContent-Type: application/x-git-receive-pack-request\r\nContent-Length: %s\r\n\r\n' $size; head -c $((size - 20)) push; sleep 15; tail -c 20 push; sleep 3; }} | nc 127.0.0.1 3129; true"#
    );
    tell(&bot, &thread, &format!("shell: {make}")).await;
    let held = async || {
        let count = bot.slack.answers(GENERAL, &thread).len();
        let steps = format!("shell: {send}\nsay: Tried");
        let before_that = bot.slack.states(GENERAL, &thread).len();
        bot.slack.write(ALEX, GENERAL, Some(&thread), &steps);
        let begins =
            |slack: &Slack| (slack.states(GENERAL, &thread).len() > before_that).then_some(());
        bot.slack.wait_for("one more state", begins).await;
        // The agent begins a moment later.
        sleep(Duration::from_secs(5)).await;
        count + 1
    };
    let count = held().await;
    bot.code("read").await;
    bot.answers(&thread, count).await;
    assert_eq!(commits().await, before);
    bot.code("pull_requests").await;
    // Nor if Riley may only read at GitHub since.
    let count = held().await;
    github.lock().rights.insert(shop, "read");
    bot.answers(&thread, count).await;
    let heard = bot.place.last_question();
    assert!(heard.contains(CANT_CHANGE), "{heard}");
    assert_eq!(commits().await, before);
    // Also if only a byte is held back that doesn't belong to the push any more.
    github.lock().rights.clear();
    let longer = send.replace("$size; head", "$((size + 1)); head").replace(
        "sleep 15; tail -c 20 push;",
        "sleep 45; tail -c 20 push; sleep 10; printf x;",
    );
    assert!(longer.contains("size + 1") && longer.contains("printf x"));
    let steps = format!("shell: {longer}\nsay: Tried");
    let count = bot.slack.answers(GENERAL, &thread).len() + 1;
    let seen = bot.slack.states(GENERAL, &thread).len();
    bot.slack.write(ALEX, GENERAL, Some(&thread), &steps);
    let begins = |slack: &Slack| (slack.states(GENERAL, &thread).len() > seen).then_some(());
    bot.slack.wait_for("one more state", begins).await;
    sleep(Duration::from_secs(5)).await;
    github.lock().rights.insert(shop, "read");
    bot.answers(&thread, count).await;
    assert_eq!(commits().await, before);
    // The same bytes work if nothing changes.
    github.lock().rights.clear();
    let heard = tell(&bot, &thread, &format!("shell: {send}")).await;
    assert!(heard.contains("unpack ok"), "{heard}");
    assert_eq!(commits().await, format!("Held\n{before}"));

    // An older worker has nothing at the address that `git` asks.
    let database = &bot.place.home.database;
    let old = "UPDATE hosts SET reaches_models = false";
    database.run(old).await;
    let heard = tell(&bot, &thread, OPEN).await;
    assert!(heard.contains("too old for repositories"), "{heard}");
    let new = "UPDATE hosts SET reaches_models = true";
    database.run(new).await;

    // Someone gives the repository another name.
    let renamed = "greenhouse-team/store";
    github.add(renamed, &[("README.md", "Store\n")]).await;
    github.lock().forget_last();
    github.rename(shop, renamed);
    let change =
        "cd shop && git remote -v && git pull -q --rebase --allow-unrelated-histories 2>&1; true";
    let open = OPEN.replace("Fix the total", "Again");
    let steps = format!("{open}\nshell: {change}");
    let heard = tell(&bot, &thread, &steps).await;
    assert!(heard.contains(&format!("git/{renamed}")), "{heard}");
    assert!(!heard.contains("hasn't opened such"), "{heard}");

    // Taking some away needs nothing of GitHub.
    github.install(false);
    bot.use_repositories(&[notes]).await;
    let chosen = json!({ "repositories": [shop] });
    let answer = bot.put("/repositories", chosen).await;
    refused(answer, StatusCode::UNPROCESSABLE_ENTITY).await;
}

pub(super) const CHANGE: &str =
    "echo fixed > total.txt && git add . && git commit -qm Fix && git push 2>&1";
const MERGED: &str =
    "Merged <https://github.com/greenhouse-team/shop/pull/1|greenhouse-team/shop#1>.";

/// Someone lets the agent of a thread do something, and hears what became of it.
pub(super) async fn tell(bot: &Bot, thread: &str, steps: &str) -> String {
    let count = bot.slack.answers(GENERAL, thread).len();
    let steps = format!("{steps}\nsay: Tried");
    bot.slack.write(ALEX, GENERAL, Some(thread), &steps);
    bot.answers(thread, count + 1).await;
    bot.place.last_question()
}

/// A thread with a pull request.
pub(super) async fn with_pull_request(bot: &Bot, shop: i64) -> String {
    bot.use_repositories(&[shop]).await;
    let steps = format!("\n{OPEN}\nshell: cd shop && {CHANGE}\n{PROPOSE}\nsay: Fixed");
    let thread = bot.asks(&steps);
    bot.answers(&thread, 1).await;
    thread
}

/// Lets so much time go by that a thread can be asked the same again.
async fn some_time_passes(bot: &Bot) {
    let pass = "UPDATE bot_merges SET answered_at = answered_at - interval '1 hour',
         asked_at = asked_at - interval '1 hour'";
    bot.place.home.database.run(pass).await;
}

/// Has the agent ask, and answers in the thread.
pub(super) async fn press(bot: &Bot, thread: &str, label: &str) {
    some_time_passes(bot).await;
    let heard = tell(bot, thread, MERGE).await;
    assert!(heard.contains("now has a button to merge"), "{heard}");
    let question = bot.slack.wait_for_state(GENERAL, thread, "Merge <").await;
    bot.slack.choose(ALEX, GENERAL, &question, label);
}

#[tokio::test]
async fn an_agent_only_asks_for_its_own_pull_request_and_if_it_may() {
    let (bot, github, shop, _) = with_github().await;
    github.install(true);
    // It can't at first, and hasn't even the tool.
    let thread = with_pull_request(&bot, shop).await;
    tell(&bot, &thread, MERGE).await;

    bot.code("merge").await;
    // Someone changed it at GitHub.
    let one = github.lock().pull_requests[0].clone();
    for (what, value, why) in [
        ("head", "someone-elses", "isn't from this thread's branch"),
        ("base", "production", "at another branch than the main one"),
    ] {
        github.lock().pull_requests[0][what]["ref"] = value.into();
        let heard = tell(&bot, &thread, MERGE).await;
        assert!(heard.contains(why), "{heard}");
        github.lock().pull_requests[0] = one.clone();
    }
    github.lock().rules = vec![json!({ "type": "merge_queue" })];
    let heard = tell(&bot, &thread, MERGE).await;
    assert!(heard.contains("merges with a queue"), "{heard}");
    assert!(!bot.slack.has("Merge <"));
    assert_eq!(github.lock().pull_requests[0]["draft"], true);

    // People hear if more of what the agent wrote comes along, before they say yes.
    let methods = json!({ "allowed_merge_methods": ["merge", "rebase"] });
    let only_whole = vec![json!({ "type": "pull_request", "parameters": methods })];
    github.lock().rules = only_whole.clone();
    tell(&bot, &thread, MERGE).await;
    let says = "messages of all commits come along";
    bot.slack.wait_for_state(GENERAL, &thread, says).await;
    github.lock().rules = Vec::new();
    some_time_passes(&bot).await;
    tell(&bot, &thread, MERGE).await;
    let states = bot.slack.states(GENERAL, &thread);
    assert!(!states.iter().any(|one| one.contains(says)), "{states:?}");
    github.lock().rules = only_whole;
    let question = bot.slack.wait_for_state(GENERAL, &thread, "Merge <").await;
    bot.slack.choose(ALEX, GENERAL, &question, "Merge");
    let why = "the question didn't say that";
    bot.slack.wait_for_state(GENERAL, &thread, why).await;
    assert_eq!(github.lock().pull_requests[0]["merged"], false);
}

#[tokio::test]
async fn nothing_is_merged_before_someone_presses_the_button() {
    let (bot, github, shop, _) = with_github().await;
    github.install(true);
    let thread = with_pull_request(&bot, shop).await;
    bot.code("merge").await;
    sleep(Duration::from_secs(3)).await;
    let is_merged = || github.lock().pull_requests[0]["merged"] == true;

    // Also if nobody is asked about commands. The agent can't call people again and again for that.
    let heard = tell(&bot, &thread, &format!("{MERGE}\n{MERGE}")).await;
    assert!(heard.contains("now has a button to merge"), "{heard}");
    assert!(heard.contains("has a button for this already"), "{heard}");
    let first = bot.slack.wait_for_state(GENERAL, &thread, "Merge <").await;
    for part in [
        "greenhouse-team/shop#1",
        "/commit/abc123|abc123>",
        "Fix the total",
    ] {
        assert!(first.to_string().contains(part), "{part}: {first}");
    }
    let states = bot.slack.states(GENERAL, &thread);
    let asked = states.iter().filter(|text| text.contains("Merge <"));
    assert_eq!(asked.count(), 1, "{states:?}");
    sleep(Duration::from_secs(3)).await;
    assert!(!is_merged());

    // Only those who may, whatever else they can allow.
    bot.guest("channel", GENERAL, json!({ "mayAllow": true }))
        .await;
    bot.slack.choose(ALEX, GENERAL, &first, "Merge");
    let why = "You can't answer this. My owner decides who can.";
    bot.slack.wait_for_whisper(ALEX, why).await;
    bot.turn_on(GENERAL).await;
    // And not while the owner doesn't allow it.
    bot.code("pull_requests").await;
    bot.slack.choose(ALEX, GENERAL, &first, "Merge");
    bot.slack
        .wait_for_whisper(ALEX, "doesn't let it merge")
        .await;
    bot.code("merge").await;

    // Nor from another channel, and a moment without GitHub takes nothing away.
    bot.slack.choose(ALEX, OTHERS, &first, "Merge");
    // Only one at a time can answer it.
    sleep(Duration::from_secs(1)).await;
    github.lock().is_away = true;
    bot.slack.choose(ALEX, GENERAL, &first, "Merge");
    let why = "GitHub isn't answering right now";
    bot.slack.wait_for_whisper(ALEX, why).await;
    github.lock().is_away = false;
    assert!(!is_merged());

    // A yes isn't for what is pushed after the question.
    github.lock().pull_requests[0]["head"]["sha"] = "def456".into();
    bot.slack.choose(ALEX, GENERAL, &first, "Merge");
    let state = "Something else was pushed since the question";
    let state = bot.slack.wait_for_state(GENERAL, &thread, state).await;
    assert_eq!(state["blocks"].as_array().unwrap().len(), 1);
    // The thread hears of it a moment before the server is done with it.
    let answered = "bot_merges WHERE answered_at IS NOT NULL";
    while bot.place.home.database.count(answered).await == "0" {
        sleep(Duration::from_millis(50)).await;
    }
    sleep(Duration::from_secs(1)).await;
    bot.slack.choose(ALEX, GENERAL, &first, "Merge");
    bot.slack
        .wait_for_whisper(ALEX, "doesn't wait for an answer")
        .await;

    // The newest question replaces the one before.
    tell(&bot, &thread, MERGE).await;
    let second = bot.slack.wait_for_state(GENERAL, &thread, "def456").await;
    github.lock().pull_requests[0]["head"]["sha"] = "fed789".into();
    tell(&bot, &thread, MERGE).await;
    assert!(bot.slack.has("There is a newer question"));
    bot.slack.choose(ALEX, GENERAL, &second, "Merge");
    let third = bot.slack.wait_for_state(GENERAL, &thread, "fed789").await;
    bot.slack.choose(ALEX, GENERAL, &third, "Don't merge");
    let refused = "Not merged. <@UALEX> decided that.";
    bot.slack.wait_for_state(GENERAL, &thread, refused).await;
    let heard = tell(&bot, &thread, MERGE).await;
    assert!(heard.contains("just answered this"), "{heard}");

    // A yes is for what the question says, and an agent could change that meanwhile.
    some_time_passes(&bot).await;
    tell(&bot, &thread, MERGE).await;
    let question = bot.slack.wait_for_state(GENERAL, &thread, "Merge <").await;
    github.lock().pull_requests[0]["title"] = "Something else".into();
    bot.slack.choose(ALEX, GENERAL, &question, "Merge");
    let why = "another title than in the question";
    bot.slack.wait_for_state(GENERAL, &thread, why).await;
    some_time_passes(&bot).await;
    tell(&bot, &thread, MERGE).await;
    let question = bot.slack.wait_for_state(GENERAL, &thread, "Merge <").await;
    assert!(question.to_string().contains("Something else"));
    // Someone at GitHub has another main branch now, and the pull request goes there.
    github.lock().main = Some("production");
    github.lock().pull_requests[0]["base"]["ref"] = "production".into();
    bot.slack.choose(ALEX, GENERAL, &question, "Merge");
    let why = "another branch than in the question";
    bot.slack.wait_for_state(GENERAL, &thread, why).await;
    assert!(!is_merged());
    // Until then, nothing changed at GitHub.
    assert_eq!(github.lock().pull_requests[0]["draft"], true);
}

#[tokio::test]
async fn a_yes_merges_if_github_and_the_owner_still_allow_it() {
    let (bot, github, shop, _) = with_github().await;
    github.install(true);
    let thread = with_pull_request(&bot, shop).await;
    bot.code("merge").await;
    sleep(Duration::from_secs(3)).await;
    let is_merged = || github.lock().pull_requests[0]["merged"] == true;

    // Not while the bot is turned off.
    tell(&bot, &thread, MERGE).await;
    let question = bot.slack.wait_for_state(GENERAL, &thread, "Merge <").await;
    bot.may_have_bots(false).await;
    bot.slack.choose(ALEX, GENERAL, &question, "Merge");
    bot.slack
        .wait_for_whisper(ALEX, "doesn't let it merge")
        .await;
    bot.may_have_bots(true).await;

    // The rules of GitHub count, and it isn't tried again if that can't help.
    github.lock().refusals = vec![(StatusCode::CONFLICT, "Head branch was modified")];
    press(&bot, &thread, "Merge").await;
    let why = "Head branch was modified";
    bot.slack.wait_for_state(GENERAL, &thread, why).await;
    assert!(!is_merged());

    // GitHub refuses again and again, so there is time to take it back.
    let not_yet = (StatusCode::METHOD_NOT_ALLOWED, "Not mergeable yet");
    github.lock().pull_requests[0]["draft"] = true.into();
    github.lock().refusals = vec![not_yet; 3];
    press(&bot, &thread, "Merge").await;
    while github.lock().refusals.len() == 3 {
        sleep(Duration::from_millis(50)).await;
    }
    // Only the first click counts.
    let question = bot.slack.wait_for_state(GENERAL, &thread, "Merge <").await;
    bot.slack.choose(ALEX, GENERAL, &question, "Don't merge");
    bot.slack
        .wait_for_whisper(ALEX, "Someone just answered")
        .await;
    bot.code("pull_requests").await;
    let why = "doesn't let it merge";
    bot.slack.wait_for_state(GENERAL, &thread, why).await;
    assert!(!is_merged());
    bot.code("merge").await;

    // Without an answer, nobody knows.
    github.lock().refusals = vec![(StatusCode::BAD_GATEWAY, "")];
    press(&bot, &thread, "Merge").await;
    let why = "but GitHub didn't answer. Look there whether it is merged.";
    bot.slack.wait_for_state(GENERAL, &thread, why).await;

    // The repository allows more ways than the branch, and GitHub needs a moment after a draft.
    github.lock().rules = vec![json!({ "type": "required_linear_history" })];
    github.lock().pull_requests[0]["draft"] = true.into();
    github.lock().refusals = vec![not_yet];
    press(&bot, &thread, "Merge").await;
    let by = format!("{MERGED} <@UALEX> allowed it.");
    bot.slack.wait_for_state(GENERAL, &thread, &by).await;
    assert!(is_merged());
    // The title that people saw, and nothing else that an agent wrote.
    let commit = github.lock().pull_requests[0]["commit"].clone();
    let expected = ["Fix the total (#1)", "Someone allowed this merge."];
    assert_eq!(commit, json!(expected));
    let heard = tell(&bot, &thread, MERGE).await;
    assert!(heard.contains("is merged already"), "{heard}");
    assert!(!heard.contains("ghs_SECRET"), "{heard}");
}

#[tokio::test]
async fn a_question_that_someone_answers_at_once_loses_its_buttons() {
    let (bot, github, shop, _) = with_github().await;
    github.install(true);
    let thread = with_pull_request(&bot, shop).await;
    bot.code("merge").await;
    // The thread has the question for a while before the server notes which message that is.
    let slow = "CREATE FUNCTION slow() RETURNS trigger LANGUAGE plpgsql AS
        $$ BEGIN PERFORM pg_sleep(3); RETURN NEW; END $$;
        CREATE TRIGGER slow BEFORE UPDATE OF message ON bot_merges FOR EACH ROW
        WHEN (NEW.message IS NOT NULL) EXECUTE FUNCTION slow()";
    bot.place.home.database.run(slow).await;
    bot.slack.write(
        ALEX,
        GENERAL,
        Some(&thread),
        &format!("{MERGE}\nsay: Asked"),
    );
    let question = bot.slack.wait_for_state(GENERAL, &thread, "Merge <").await;
    bot.slack.choose(ALEX, GENERAL, &question, "Don't merge");
    let state = "Not merged. <@UALEX> decided that.";
    let state = bot.slack.wait_for_state(GENERAL, &thread, state).await;
    assert_eq!(state["ts"], question["ts"], "{state}");
    assert_eq!(state["blocks"].as_array().unwrap().len(), 1);
    assert!(!bot.slack.has("Merge <"));
}

#[tokio::test]
async fn whoever_may_not_merge_any_more_does_not_and_a_thread_always_hears_of_a_merge() {
    let (mut bot, github, shop, _) = with_github().await;
    github.install(true);
    let thread = with_pull_request(&bot, shop).await;
    bot.code("merge").await;
    let is_merged = || github.lock().pull_requests[0]["merged"] == true;

    // GitHub refuses again and again, so there is time to take it from Alex, but not from the bot.
    let not_yet = (StatusCode::METHOD_NOT_ALLOWED, "Not mergeable yet");
    github.lock().refusals = vec![not_yet; 3];
    press(&bot, &thread, "Merge").await;
    while github.lock().refusals.len() == 3 {
        sleep(Duration::from_millis(50)).await;
    }
    let rights = json!({ "mayAllow": true, "mayMerge": false });
    bot.guest("channel", GENERAL, rights).await;
    let why = "allowed it. They can't do that any more.";
    bot.slack.wait_for_state(GENERAL, &thread, why).await;
    assert!(!is_merged());
    bot.turn_on(GENERAL).await;

    // The server ends while it tries, and nobody knows what GitHub did last.
    github.lock().refusals = vec![not_yet; 3];
    press(&bot, &thread, "Merge").await;
    while github.lock().refusals.len() == 3 {
        sleep(Duration::from_millis(50)).await;
    }
    bot.place.home.restart_server().await;
    let why = "but my server restarted meanwhile. Look there whether it is merged.";
    bot.slack.wait_for_state(GENERAL, &thread, why).await;
    assert!(!is_merged());

    // Slack takes no change of a message, and the server ends before it could say it in another way.
    github.lock().refusals = Vec::new();
    bot.slack.break_down(Some("chat.update"));
    press(&bot, &thread, "Merge").await;
    let unsaid = "bot_merges WHERE unsaid IS NOT NULL AND answered_at IS NOT NULL";
    let is_noted = async {
        while bot.place.home.database.count(unsaid).await == "0" {
            sleep(Duration::from_millis(20)).await;
        }
    };
    timeout(Duration::from_secs(30), is_noted).await.unwrap();
    assert!(is_merged());
    bot.place.home.restart_server().await;
    let by = format!("{MERGED} <@UALEX> allowed it.");
    bot.slack.wait_for_state(GENERAL, &thread, &by).await;
    let states = bot.slack.states(GENERAL, &thread);
    assert_eq!(states.iter().filter(|one| **one == by).count(), 1);
    let is_said = async {
        while bot.place.home.database.count(unsaid).await != "0" {
            sleep(Duration::from_millis(20)).await;
        }
    };
    timeout(Duration::from_secs(30), is_said).await.unwrap();
}
