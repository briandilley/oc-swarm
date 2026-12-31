//! A bot never does more at GitHub than its owner may, and only with its own app.

use reqwest::Method;

use super::{
    bots::{Bot, add_bot, choose_model_of, tokens},
    bots_code::{
        CANT_CHANGE, CHANGE, MERGE, OPEN, PROPOSE, SHOP, press, tell, with_github,
        with_pull_request,
    },
    support::{
        bot_github::{APP, BotGitHub, OWNER},
        git,
        slack::{ALEX, GENERAL, RILEY, SECOND, SECOND_APP_TOKEN, SECOND_BOT_TOKEN},
    },
    *,
};

const NOT_SAID: &str = "couldn't find out whether the bot's owner may do that";

#[tokio::test]
async fn a_bot_may_never_do_more_than_its_owner() {
    let (bot, github, shop, notes) = with_github().await;
    github.install(true);
    // Riley can't see what they can't read, and so can't choose it.
    github.lock().rights.insert(notes, "none");
    let reach = bot.riley().json(&bot.path("/github/repositories")).await;
    let names: Vec<_> = reach["repositories"].as_array().unwrap().iter().collect();
    assert_eq!((names.len(), &names[0]["name"]), (1, &json!(SHOP)));
    let chosen = json!({ "repositories": [shop, notes] });
    let answer = bot.put("/repositories", chosen).await;
    let reason = refused(answer, StatusCode::UNPROCESSABLE_ENTITY).await;
    assert!(reason.contains("doesn't reach one of these"), "{reason}");

    let thread = with_pull_request(&bot, shop).await;
    bot.code("merge").await;
    sleep(Duration::from_secs(3)).await;
    let again = CHANGE.replace("git commit", "git commit --allow-empty");
    let push = format!("shell: cd shop && {again}; true");
    let asked = || github.lock().asked_rights;

    // Reading goes on for some minutes without another question to GitHub. Each change asks anew.
    let before = asked();
    tell(&bot, &thread, "shell: cd shop && git fetch 2>&1").await;
    assert_eq!(asked(), before);
    github.lock().rights.insert(shop, "read");
    let heard = tell(&bot, &thread, &push).await;
    assert!(heard.contains(CANT_CHANGE), "{heard}");
    let heard = tell(&bot, &thread, &PROPOSE.replace("wrong", "worse")).await;
    assert!(heard.contains(CANT_CHANGE), "{heard}");
    let text = github.lock().pull_requests[0]["body"].clone();
    assert!(!text.to_string().contains("worse"), "{text}");
    let heard = tell(&bot, &thread, MERGE).await;
    assert!(heard.contains(CANT_CHANGE), "{heard}");
    assert!(!bot.slack.has("Merge <"));

    // Without an answer it isn't allowed either, but nobody hears that Riley lost something.
    github.lock().rights.clear();
    github.lock().keeps_rights = true;
    let heard = tell(&bot, &thread, &format!("{push}\n{PROPOSE}\n{MERGE}")).await;
    assert_eq!(heard.matches(NOT_SAID).count(), 3, "{heard}");
    github.lock().keeps_rights = false;

    // A yes in the thread isn't more than theirs.
    tell(&bot, &thread, MERGE).await;
    let question = bot.slack.wait_for_state(GENERAL, &thread, "Merge <").await;
    github.lock().keeps_rights = true;
    bot.slack.choose(ALEX, GENERAL, &question, "Merge");
    bot.slack.wait_for_whisper(ALEX, NOT_SAID).await;
    github.lock().keeps_rights = false;
    github.lock().rights.insert(shop, "read");
    sleep(Duration::from_secs(1)).await;
    bot.slack.choose(ALEX, GENERAL, &question, "Merge");
    let why = format!("Not merged, although <@{ALEX}> allowed it. The bot can only change");
    bot.slack.wait_for_state(GENERAL, &thread, &why).await;
    assert_ne!(github.lock().pull_requests[0]["merged"], true);

    // Once Riley can't read it any more, a push finds that out, and then nothing works.
    github.lock().rights.insert(shop, "none");
    tell(&bot, &thread, &push).await;
    let heard = tell(&bot, &thread, OPEN).await;
    assert!(heard.contains("at GitHub they can't read this"), "{heard}");
    // Someone else who took the name that Riley had can't help.
    github.lock().people = [(OWNER.0, "riley-now".into()), (99, OWNER.1.into())].into();
    github.lock().rights.clear();
    let heard = tell(&bot, &thread, OPEN).await;
    assert!(heard.contains("is in the folder shop"), "{heard}");

    // Riley can always merge, and nobody else before they are added.
    bot.is_rileys().await;
    bot.guest("channel", GENERAL, json!({ "mayAllow": true }))
        .await;
    press(&bot, &thread, "Merge").await;
    let why = "You can't answer this. My owner decides who can.";
    bot.slack.wait_for_whisper(ALEX, why).await;
    // The stand-in only takes this way.
    github.lock().rules = vec![json!({ "type": "required_linear_history" })];
    let question = bot.slack.wait_for_state(GENERAL, &thread, "Merge <").await;
    bot.slack.choose(RILEY, GENERAL, &question, "Merge");
    let by = format!("<@{RILEY}> allowed it.");
    bot.slack.wait_for_state(GENERAL, &thread, &by).await;
    assert_eq!(github.lock().pull_requests[0]["merged"], true);
}

#[tokio::test]
async fn a_public_repository_hears_nothing_of_people_or_slack() {
    let (bot, github, ..) = with_github().await;
    github.install(true);
    let site = "greenhouse-team/public-site";
    let id = github.add(site, &[("index.html", "Hello\n")]).await;
    bot.use_repositories(&[id]).await;
    let open = OPEN.replace("shop", "public-site");
    let propose = PROPOSE.replace("shop", "public-site");
    let steps = format!("\n{open}\nshell: cd public-site && {CHANGE}\n{propose}\nsay: Done");
    let thread = bot.asks(&steps);
    bot.answers(&thread, 1).await;
    let heard = bot.place.last_question();
    assert!(
        heard.contains("Everyone can read this repository"),
        "{heard}"
    );
    let made = github.lock().pull_requests[0].clone();
    let text = "It was **wrong**.\n\n---\nMade by an agent of OpenCode Swarm.";
    assert_eq!(made["body"], text);
    let log = ["log", "-1", "--format=%an %cn %b", "--all"];
    let log = github.git.look(site, &log).await;
    assert_eq!(log, format!("{APP}[bot] {APP}[bot] \n"));
}

#[tokio::test]
async fn the_owner_of_an_organization_makes_the_app_with_a_link() {
    let github = BotGitHub::start().await;
    let shop = github.add(SHOP, &[("README.md", "Shop\n")]).await;
    github.install(true);
    let bot = Bot::unconnected(&[("SWARM_TEST_GITHUB", &github.address)]).await;
    bot.place.home.use_image(git::IMAGE).await;
    let bot = bot.set_up().await;
    let ask = json!({ "organization": "greenhouse-team" });
    let link = async || {
        let link = bot.path("/github/link");
        let link = done(bot.riley().post(&link, ask.clone()).await).await;
        let link = link["address"].as_str().unwrap().to_owned();
        link.split_once("/bot-app/").unwrap().1.to_owned()
    };
    let nobody = Browser::new(&bot.place.home.server, "nobody");
    let first = link().await;
    let link = link().await;
    // A new one ends the one before.
    let old = nobody.get(&format!("/bot-app/{first}")).await;
    let reason = refused(old, StatusCode::NOT_FOUND).await;
    assert!(reason.contains("already used or too old"), "{reason}");
    // This is all that they get to know.
    let path = format!("/bot-app/{link}");
    let shown = json!({ "bot": "Fern", "organization": "greenhouse-team" });
    assert_eq!(nobody.json(&path).await, shown);
    let at = "/organizations/greenhouse-team/settings/apps/new";
    let form = done(nobody.post(&path, json!(null)).await).await;
    let back = github.create(&form, at);
    let next = nobody.open(&back).await;
    let choose = format!("/apps/{APP}/installations/new");
    assert!(next.ends_with(&choose), "{next}");
    // Once, and not twice.
    for path in [&*back, &github.create(&form, at)] {
        let again = nobody.open(path).await;
        assert_eq!(again, "/bot-app/failed?problem=expired");
    }
    refused(nobody.get(&path).await, StatusCode::NOT_FOUND).await;
    let another = bot.path("/github/link");
    let another = bot.riley().post(&another, ask.clone()).await;
    refused(another, StatusCode::CONFLICT).await;

    // Nothing works before Riley has shown who they are, not even with rows from a backup.
    let page = bot.page().await;
    assert_eq!(page["github"]["owner"], "greenhouse-team");
    assert_eq!(page["github"]["person"], Value::Null);
    let list = bot.path("/github/repositories");
    let reason = refused(bot.riley().get(&list).await, StatusCode::CONFLICT).await;
    assert!(reason.contains("Show first who you are"), "{reason}");
    let row = format!(
        "INSERT INTO bot_repositories (bot, id, name, private) VALUES ('{}', {shop}, '{SHOP}', true)",
        bot.id()
    );
    bot.place.home.database.run(&row).await;
    let thread = bot.asks("say: Hello");
    bot.answers(&thread, 1).await;
    let heard = bot.place.last_question();
    assert!(!heard.contains("can use the repositories"), "{heard}");
    assert!(!heard.contains("open_repository"), "{heard}");

    let confirm = bot.path("/github/confirm");
    let next = done(bot.riley().post(&confirm, json!(null)).await).await;
    let back = github.allow(next["address"].as_str().unwrap());
    // Only in the browser where that began.
    let other = bot.place.home.alex.open(&back).await;
    assert_eq!(other, "/bots?problem=expired");
    let page = bot.riley().open(&back).await;
    assert_eq!(page, format!("/bots/{}", bot.id()));
    assert_eq!(bot.page().await["github"]["person"], OWNER.1);
    let thread = bot.asks(&format!("\n{OPEN}\nsay: Opened"));
    bot.answers(&thread, 1).await;
    let heard = bot.place.last_question();
    assert!(heard.contains("is in the folder shop"), "{heard}");
}

#[tokio::test]
async fn an_app_for_someone_else_is_not_taken() {
    let github = BotGitHub::start().await;
    let bot = Bot::unconnected(&[("SWARM_TEST_GITHUB", &github.address)]).await;
    let ask = json!({ "organization": "greenhouse-team" });
    let link = bot.path("/github/link");
    let link = done(bot.riley().post(&link, ask).await).await;
    let link = link["address"].as_str().unwrap();
    let path = format!("/bot-app/{}", link.split_once("/bot-app/").unwrap().1);
    let nobody = Browser::new(&bot.place.home.server, "nobody");
    let form = done(nobody.post(&path, json!(null)).await).await;
    let back = github.create_for(&form, ("someone".into(), false));
    let next = nobody.open(&back).await;
    assert_eq!(next, "/bot-app/failed?problem=elsewhere");
    assert_eq!(bot.page().await["github"], Value::Null);

    // Whoever tries many links has to wait, and nobody could guess one anyway.
    let wrong = "/bot-app/wrong";
    let mut last = StatusCode::NOT_FOUND;
    for _ in 0..80 {
        last = nobody.get(wrong).await.status();
        if last != StatusCode::NOT_FOUND {
            break;
        }
    }
    assert_eq!(last, StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn each_bot_only_works_with_its_own_app() {
    let (bot, github, shop, _) = with_github().await;
    github.install(true);
    bot.use_repositories(&[shop]).await;
    // Alex has a bot of their own, with an app that reaches the same repository.
    let alex = &bot.place.home.alex;
    bot.place.for_alex().await;
    let id = add_bot(&bot.place, alex, "alex", "Fern").await;
    let other = format!("/bots/{id}");
    let put = async |path: &str, body: Value| {
        done(
            alex.send(Method::PUT, &format!("{other}{path}"), body)
                .await,
        )
        .await
    };
    put("/secrets", tokens(SECOND_APP_TOKEN, SECOND_BOT_TOKEN)).await;
    bot.slack.wait_until_connected(2).await;
    let owned = format!("UPDATE bots SET owner_account = 'UOWNER' WHERE id = '{id}'");
    bot.place.home.database.run(&owned).await;
    bot.slack.join(SECOND, GENERAL);
    let machine = json!({ "machineId": super::id(&bot.place.home.machine) });
    done(alex.patch(&other, machine).await).await;
    choose_model_of(&bot.place, alex, &other, "other-model").await;
    let rights = json!({ "mayAllow": true });
    put(&format!("/guests/channel/{GENERAL}"), rights).await;
    let new = json!({ "organization": "greenhouse-team" });
    let form = done(alex.post(&format!("{other}/github"), new).await).await;
    let back = github.create(&form, "/organizations/greenhouse-team/settings/apps/new");
    let next = alex.open(&back).await;
    let page = alex.open(&github.allow(&next)).await;
    assert_eq!(page, other);
    put("/repositories", json!({ "repositories": [shop] })).await;

    let second = bot.slack.second();
    let steps = format!("\n{OPEN}\nshell: cd shop && {CHANGE}\n{PROPOSE}\nsay: Done");
    let first = bot.asks(&steps);
    bot.answers(&first, 1).await;
    assert_eq!(github.lock().used(), [0]);
    let text = format!("<@{SECOND}> {steps}");
    let thread = bot.slack.write(RILEY, GENERAL, None, &text);
    second
        .wait_for("an answer", |slack| {
            (slack.answers(GENERAL, &thread) == ["Done"]).then_some(())
        })
        .await;
    assert_eq!(github.lock().used(), [1]);
    let log = ["log", "--format=%an", "--all", "--no-walk"];
    let log = github.git.look(SHOP, &log).await;
    for name in [format!("{APP}[bot]\n"), format!("{APP}-1[bot]\n")] {
        assert!(log.contains(&name), "{log}");
    }
    // What one app loses, the other one doesn't give.
    github.lock().give(0, &[]);
    let answer = bot.riley().get(&bot.path("/github/repositories")).await;
    assert_eq!(done(answer).await["repositories"], json!([]));
    sleep(Duration::from_secs(11)).await;
    let again = OPEN.replace("Fix the total", "Again");
    let heard = tell(
        &bot,
        &first,
        &format!("shell: cd shop && git fetch 2>&1; true\n{again}"),
    )
    .await;
    assert!(heard.contains("doesn't let the bot into this"), "{heard}");
    assert!(github.lock().used().iter().all(|app| *app == 0));
    // Without its app, a bot has no repositories, and the other bot keeps its own.
    done(bot.riley().delete(&bot.path("/github")).await).await;
    assert_eq!(bot.page().await["repositories"], json!([]));
    let theirs = alex.json(&other).await;
    assert_eq!(theirs["repositories"][0]["name"], SHOP);
}
