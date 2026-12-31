//! Bots of people who connected accounts at GitHub, with the real `gh`. A bot has only what its owner gave it on
//! its page, so none of those accounts ever gets into its sandboxes.

use super::{
    bots::Bot,
    support::{
        accounts::Accounts,
        git,
        github::{self, GitHub},
        slack::GENERAL,
    },
    *,
};

const WORK: &str = "work/shop";
/// Nobody in this test writes its name, so whoever has that got it from the list.
const LEDGER: &str = "work/ledger";
const LIST: &str = "/git-connections/repositories";

/// Asks for a login in every way that chooses between accounts, and whose name would be in commits.
fn looks_for_logins() -> String {
    let fill = "printf 'protocol=https\\nhost=github.com\\n\\n' | GIT_TERMINAL_PROMPT=0 git credential fill 2>&1";
    let login = "sed -n 's/^password=//p'";
    let fits = format!(
        "GIT_TERMINAL_PROMPT=0 GIT_TRACE_CURL=1 GIT_TRACE_REDACT=0 git ls-remote https://github.com/{WORK} 2>&1 | \
         sed -n 's/.*Authorization: Basic //Ip' | tail -1 | base64 -d | cut -d: -f2"
    );
    format!(
        "echo \"usual=$({fill} | {login})\"; \
         echo \"named=$(export SWARM_GITHUB=riley-work; {fill} | {login})\"; \
         echo \"fits=$({fits})\"; echo \"author=$(git config user.email)\"; \
         a=$(export SWARM_GITHUB=riley-work; {fill}); b=$(export SWARM_GITHUB=nobody-here; {fill}); \
         [ \"$a\" = \"$b\" ] && echo as-if-there-were-none; \
         echo \"$a\" | grep -o 'may not use a GitHub account with that name'; true"
    )
}

/// What the agent's last command printed, once it has run so many.
async fn printed(bot: &Bot, session: &str, count: usize) -> String {
    let enough = |entries: &[Value]| of(entries, "result").len() == count;
    let entries = until_by(&bot.place, bot.riley(), session, 0, enough).await;
    let result = of(&entries, "result")[count - 1].clone();
    result["text"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn a_bot_never_gets_an_account_of_its_owner() {
    let github = GitHub::new().await;
    let accounts = Accounts::new(&github).await;
    let [address, socket] = accounts.settings();
    let server = [
        ("SWARM_TEST_GITHUB", github.address.as_str()),
        (address.0, &address.1),
        (socket.0, &socket.1),
    ];
    let services = format!(",{}={}", github::NAME, github.git.address);
    let bot = Bot::beside(&services, &server).await;
    let home = &bot.place.home;
    home.use_image(git::IMAGE).await;
    bot.place.allow(&["model.test", github::NAME]).await;
    let riley = bot.riley();

    // Both are for all of Riley's own sandboxes, also later ones, and only one reaches the repository.
    let usual = accounts.have(riley, "riley-example", true).await;
    let work = accounts.have(riley, "riley-work", true).await;
    github.add(WORK, &[("shop.txt", "open\n")]).await;
    github.set_rights("riley-example", WORK, None);
    github.add(LEDGER, &[("ledger.txt", "secret\n")]).await;
    let own = home.set_up_machine().await;
    let said = home.inside(&own, &looks_for_logins()).await;
    let whose = |what: &str| {
        let line = said.lines().find_map(|line| line.strip_prefix(what));
        accounts.whose(line.unwrap()).unwrap()
    };
    assert_eq!(whose("usual="), "riley-example");
    assert_eq!(whose("named="), "riley-work");
    assert_eq!(whose("fits="), "riley-work");
    assert!(said.contains("author=583+riley-example@"), "{said}");
    assert!(!said.contains("as-if-there-were-none"), "{said}");
    let given = "git_given WHERE sandbox_id <> ";
    let given = format!("{given}'{}'", id(&own));

    let bot = bot.set_up().await;
    bot.is_known().await;
    let home = &bot.place.home;
    let riley = bot.riley();
    // The server has the list in memory while the bot works.
    let list = riley.json(LIST).await.to_string();
    assert!(list.contains(LEDGER), "{list}");
    let received = github.git.received().len();
    github.looked();
    // The last line comes from the server, so it was asked.
    let nothing = "usual=\nnamed=\nfits=\nauthor=\nas-if-there-were-none\n\
        may not use a GitHub account with that name";
    let look = format!("shell: {}\nsay: Looked", looks_for_logins());
    let thread = bot.asks(&look);
    bot.is_done(&thread).await;
    let session = bot.session().await;
    assert_eq!(printed(&bot, &session, 1).await.trim(), nothing);
    // Also not if Riley writes there, from where they may use both.
    bot.writes(&session, &look).await;
    assert_eq!(printed(&bot, &session, 2).await.trim(), nothing);
    bot.slack.wait_for_state(GENERAL, &thread, "Done.").await;
    // Neither its agent nor anyone in the thread got a name from the list.
    for heard in [
        bot.place.last_question(),
        format!("{:?}", bot.slack.posts(GENERAL, &thread)),
    ] {
        assert!(!heard.contains(LEDGER), "{heard}");
    }

    // Nobody asked GitHub in Riley's name, and the server noted no login for it.
    assert_eq!(github.git.received().len(), received);
    assert_eq!(github.looked(), Vec::<String>::new());
    assert_eq!(home.database.count(&given).await, "0");
    let of_bot = format!("sessions WHERE owner_id = '{}'", bot.id());
    let with_one = format!("{of_bot} AND git_connection_id IS NOT NULL");
    assert_eq!(home.database.count(&with_one).await, "0");

    // Riley can't turn one on there either, because it isn't among their own sandboxes.
    let sandbox = format!("SELECT sandbox_id::text FROM {of_bot}");
    let sandbox = home.database.text(&sandbox).await;
    for account in [&usual, &work] {
        let answer = riley.put(&format!("{account}/sandboxes/{sandbox}")).await;
        assert_eq!(answer.status(), StatusCode::NOT_FOUND);
    }
    let fits =
        format!("/git-connections/for?repository=https://github.com/{WORK}&sandbox={sandbox}");
    assert_eq!(riley.get(&fits).await.status(), StatusCode::NOT_FOUND);
    let within = format!("{LIST}?sandbox={sandbox}");
    assert_eq!(riley.get(&within).await.status(), StatusCode::NOT_FOUND);
    let shown = riley.json("/git-connections").await.to_string();
    assert!(!shown.contains(&sandbox), "{shown}");

    // Nobody can sign in as a bot. Even if someone could, its list wouldn't be that of its owner.
    let as_bot = format!(
        "UPDATE sign_ins SET user_id = '{}' WHERE user_id = (SELECT owner_id FROM bots)",
        bot.id()
    );
    home.database.run(&as_bot).await;
    let nothing = json!({ "repositories": [], "accounts": [] });
    assert_eq!(riley.json(LIST).await, nothing);
}
