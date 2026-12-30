//! The bot in Slack with repositories. `git` in its sandboxes really asks the server, which asks a
//! stand-in for GitHub.

use super::{
    slack::{BOT, Bot},
    support::{
        git,
        slack::{ALEX, GENERAL, OTHERS},
        slack_github::{APP, SlackGitHub},
    },
    *,
};

const SHOP: &str = "greenhouse-team/shop";
const NOTES: &str = "greenhouse-team/notes";
const OPEN: &str = r#"open_repository: {"repository":"shop","topic":"Fix the total"}"#;
const PROPOSE: &str = r#"pull_request: {"repository":"shop","title":"Fix the total","description":"It was **wrong**."}"#;

const MERGE: &str = r#"merge_pull_request: {"repository":"shop"}"#;

/// Connected, with one repository in the channel.
async fn with_github() -> (Bot, SlackGitHub, i64, i64) {
    let github = SlackGitHub::start().await;
    let shop = [
        ("AGENTS.md", "Always run the tests.\n"),
        (".agents/skills/release/SKILL.md", "How to release\n"),
    ];
    let shop = github.add(SHOP, &shop).await;
    let notes = github.add(NOTES, &[("private.txt", "PLANTED\n")]).await;
    let bot = Bot::unconnected(&[("SWARM_TEST_GITHUB", &github.address)]).await;
    bot.place.home.use_image(git::IMAGE).await;
    bot.connect().await;
    bot.choose().await;
    bot.turn_on(GENERAL).await;
    let new = json!({ "organization": "greenhouse-team" });
    let form = done(bot.alex().post(&format!("{BOT}/github"), new).await).await;
    let path = "/organizations/greenhouse-team/settings/apps/new";
    let back = github.create(&form, path);
    let next = bot.alex().open(&back).await;
    assert!(
        next.ends_with(&format!("/apps/{APP}/installations/new")),
        "{next}"
    );
    // Each way back works once.
    let again = bot.alex().open(&back).await;
    assert_eq!(again, "/slack-bot?problem=expired");
    (bot, github, shop, notes)
}

impl Bot {
    async fn use_repositories(&self, ids: &[i64]) {
        let path = format!("channels/{GENERAL}/repositories");
        done(self.put(&path, json!({ "repositories": ids })).await).await;
    }

    async fn code(&self, code: &str) {
        done(self.put("code", json!({ "code": code })).await).await;
    }
}

#[tokio::test]
async fn an_agent_opens_a_repository_and_a_pull_request() {
    let (bot, github, shop, _) = with_github().await;
    let list = format!("{BOT}/github/repositories");
    let reason = refused(bot.alex().get(&list).await, StatusCode::CONFLICT).await;
    assert!(reason.contains("isn't installed"), "{reason}");
    github.install(true);
    let reach = bot.alex().json(&list).await;
    assert_eq!(reach["repositories"].as_array().unwrap().len(), 2);
    assert_eq!(reach["repositories"][0]["name"], NOTES);
    bot.use_repositories(&[shop]).await;
    let page = bot.alex().json(BOT).await;
    assert_eq!(page["bot"]["channels"][0]["repositories"][0]["name"], SHOP);
    assert_eq!(page["bot"]["github"]["owner"], "greenhouse-team");
    assert_eq!(page["bot"]["code"], "pull_requests");
    assert!(!page.to_string().contains("PRIVATE"));

    let change = "echo fixed > total.txt && git add . && git commit -qm Fix && git push 2>&1";
    let thread = bot.asks(&format!(
        "\n{OPEN}\nshell: cd shop && {change}\n{PROPOSE}\nshell: cd shop && git remote -v && env\nsay: Fixed"
    ));
    assert_eq!(bot.answers(&thread, 1).await, ["Fixed"]);
    let heard = bot.place.last_question();
    assert!(
        heard.contains("has the repositories greenhouse-team/shop"),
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
    let change = "UPDATE sandboxes SET wanted = 'deleted'
         WHERE owner_id = (SELECT user_id FROM slack_bot)";
    bot.place.home.database.run(change).await;
    let gone = "sandboxes WHERE owner_id = (SELECT user_id FROM slack_bot)";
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
async fn a_thread_only_reaches_what_an_administrator_allows() {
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
        heard.contains("Give the full name of one of this channel's repositories"),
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
    assert!(
        heard.contains("only lets the bot read repositories"),
        "{heard}"
    );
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
    done(bot.alex().delete(&format!("{BOT}/github")).await).await;
    let page = bot.alex().json(BOT).await;
    assert_eq!(page["bot"]["github"], Value::Null);
    assert_eq!(page["bot"]["channels"][0]["repositories"], json!([]));

    // Only for channels that are on, and only repositories that the app reaches.
    let path = format!("channels/{OTHERS}/repositories");
    let answer = bot.put(&path, json!({ "repositories": [] })).await;
    refused(answer, StatusCode::NOT_FOUND).await;
    let path = format!("channels/{GENERAL}/repositories");
    let answer = bot.put(&path, json!({ "repositories": [shop] })).await;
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

    // A push that says what it changes only after an administrator changed something.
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
    assert!(
        heard.contains("only lets the bot read repositories"),
        "{heard}"
    );
    bot.code("pull_requests").await;

    // Someone gives the repository another name.
    let renamed = "greenhouse-team/store";
    github.add(renamed, &[("README.md", "Store\n")]).await;
    github.lock().forget_last();
    github.rename(shop, renamed);
    let change =
        "cd shop && git remote -v && git pull -q --rebase --allow-unrelated-histories 2>&1; true";
    let open = OPEN.replace("Fix the total", "Again");
    let steps = format!("{open}\nshell: {change}\nsay: Renamed");
    bot.slack.write(ALEX, GENERAL, Some(&thread), &steps);
    bot.answers(&thread, 3).await;
    let heard = bot.place.last_question();
    assert!(heard.contains(&format!("git/{renamed}")), "{heard}");
    assert!(!heard.contains("hasn't opened such"), "{heard}");

    // Taking some away needs nothing of GitHub.
    github.install(false);
    bot.use_repositories(&[notes]).await;
    let path = format!("channels/{GENERAL}/repositories");
    let answer = bot.put(&path, json!({ "repositories": [shop] })).await;
    refused(answer, StatusCode::UNPROCESSABLE_ENTITY).await;
}

#[tokio::test]
async fn an_agent_only_merges_its_own_pull_request_and_if_it_may() {
    let (bot, github, shop, _) = with_github().await;
    github.install(true);
    bot.use_repositories(&[shop]).await;
    let is_merged = || github.lock().pull_requests[0]["merged"] == true;
    let mut count = 1;
    let mut tell = async |thread: &str, steps: &str| {
        count += 1;
        bot.slack
            .write(ALEX, GENERAL, Some(thread), &format!("{steps}\nsay: Tried"));
        bot.answers(thread, count).await;
        bot.place.last_question()
    };

    // It can't at first, and hasn't even the tool.
    let change = "echo fixed > total.txt && git add . && git commit -qm Fix && git push 2>&1";
    let steps = format!("\n{OPEN}\nshell: cd shop && {change}\n{PROPOSE}\nsay: Fixed");
    let thread = bot.asks(&steps);
    bot.answers(&thread, 1).await;
    tell(&thread, MERGE).await;
    assert!(!is_merged());

    // Another channel's setting doesn't count here, although all have one daemon with one list of tools.
    bot.turn_on(OTHERS).await;
    let own = json!({ "settings": {
        "commands": "never", "allowedCommands": [], "workFor": null, "allowFor": null,
        "code": "merge", "dailyTokens": null
    }, "model": null });
    done(bot.put(&format!("channels/{OTHERS}/settings"), own).await).await;
    sleep(Duration::from_secs(3)).await;
    let heard = tell(&thread, MERGE).await;
    assert!(
        heard.contains("doesn't let the bot merge in this channel"),
        "{heard}"
    );

    bot.code("merge").await;
    // The rules of GitHub count, and it isn't tried again if that can't help.
    github.lock().refusals = vec![(StatusCode::CONFLICT, "Head branch was modified")];
    let heard = tell(&thread, MERGE).await;
    assert!(heard.contains("Head branch was modified"), "{heard}");
    assert!(!is_merged());
    // Someone pointed it at another branch.
    let before = github.lock().pull_requests[0]["head"]["ref"].take();
    github.lock().pull_requests[0]["head"]["ref"] = "someone-elses".into();
    let heard = tell(&thread, MERGE).await;
    assert!(heard.contains("isn't from this thread's branch"), "{heard}");
    github.lock().pull_requests[0]["head"]["ref"] = before;

    // Into another branch.
    github.lock().pull_requests[0]["base"]["ref"] = "production".into();
    let heard = tell(&thread, MERGE).await;
    assert!(
        heard.contains("at another branch than the main one"),
        "{heard}"
    );
    github.lock().pull_requests[0]["base"]["ref"] = "main".into();
    github.lock().rules = vec![json!({ "type": "merge_queue" })];
    let heard = tell(&thread, MERGE).await;
    assert!(heard.contains("merges with a queue"), "{heard}");

    // The repository allows more ways than the branch.
    github.lock().rules = vec![json!({ "type": "required_linear_history" })];
    // GitHub needs a moment after the draft has ended.
    github.lock().pull_requests[0]["draft"] = true.into();
    github.lock().refusals = vec![(StatusCode::METHOD_NOT_ALLOWED, "Not mergeable yet")];
    let heard = tell(&thread, MERGE).await;
    assert!(
        heard.contains("Merged https://github.com/greenhouse-team/shop/pull/1"),
        "{heard}"
    );
    assert!(!heard.contains("ghs_SECRET"), "{heard}");
    assert!(is_merged());
    let heard = tell(&thread, MERGE).await;
    assert!(heard.contains("is merged already"), "{heard}");
}

#[tokio::test]
async fn an_administrator_can_take_merging_back_until_the_last_moment() {
    let (bot, github, shop, _) = with_github().await;
    github.install(true);
    bot.use_repositories(&[shop]).await;
    bot.code("merge").await;
    let change = "echo fixed > total.txt && git add . && git commit -qm Fix && git push 2>&1";
    // GitHub refuses again and again, so there is time.
    let not_yet = (StatusCode::METHOD_NOT_ALLOWED, "Not mergeable yet");
    github.lock().refusals = vec![not_yet; 3];
    let steps = format!("\n{OPEN}\nshell: cd shop && {change}\n{PROPOSE}\n{MERGE}\nsay: Tried");
    let thread = bot.asks(&steps);
    while github.lock().refusals.len() == 3 {
        sleep(Duration::from_millis(50)).await;
    }
    bot.code("pull_requests").await;
    bot.answers(&thread, 1).await;
    let heard = bot.place.last_question();
    assert!(
        heard.contains("let the bot merge in this channel"),
        "{heard}"
    );
    assert_eq!(github.lock().pull_requests[0]["merged"], false);

    // So can everyone in the thread, by stopping it.
    bot.code("merge").await;
    sleep(Duration::from_secs(3)).await;
    github.lock().pull_requests[0]["draft"] = true.into();
    github.lock().refusals = vec![not_yet; 3];
    let steps = format!("{MERGE}\nsay: Never");
    bot.slack.write(ALEX, GENERAL, Some(&thread), &steps);
    while github.lock().refusals.len() == 3 {
        sleep(Duration::from_millis(50)).await;
    }
    let status = bot.slack.wait_for_state(GENERAL, &thread, "Working").await;
    bot.slack.choose(ALEX, GENERAL, &status, "Stop");
    bot.slack
        .wait_for_state(GENERAL, &thread, "Stopped by")
        .await;
    // It would have worked by then.
    sleep(Duration::from_secs(10)).await;
    assert_eq!(github.lock().pull_requests[0]["merged"], false);
}
