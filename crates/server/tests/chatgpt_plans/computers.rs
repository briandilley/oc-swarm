//! ChatGPT plans with a login on two computers. The accounts there are different ones, which nobody
//! would do, so that each answer shows which login it came with.

use uuid::Uuid;

use super::*;
use crate::support::{
    BEFORE_LOGINS,
    browser::set_up,
    second::{Second, logins, sign_out},
    worker::add_host,
};

const IMAGE: &str = "alpine:3.20";
const PLANS: &str = "/chatgpt-plans";
/// With an entry for each computer.
const LOGINS: &str = "/chatgpt-plans?byComputer=true";
const HERE: &str = "Linux containers";
const THERE: &str = "Attic containers";

impl Place {
    /// Riley signs in on the second computer, under a name of its own.
    async fn sign_in_at(&self, second: &Second, name: &str, sub: &str) -> String {
        let riley = &self.home.riley;
        let new = json!({ "machineId": id(&second.machine), "name": name });
        let added = done(riley.post(PLANS, new).await).await;
        let plan = added["id"].as_str().unwrap().to_owned();
        self.plan(riley, &plan, |plan| plan["canSignIn"] == true)
            .await;
        let link = self.link(riley, &plan).await;
        let address = self.agree(&link, sub, json!({})).await;
        done(self.finish(riley, &plan, &address).await).await;
        self.plan(riley, &plan, |plan| plan["usable"] == true).await;
        plan
    }

    /// Riley's plan "Work" with a login on both.
    async fn on_both(&self, second: &Second) -> String {
        let riley = &self.home.riley;
        let (plan, _) = self.sign_in(riley, "Work", "riley-tower").await;
        let other = self.sign_in_at(second, "Copy", "riley-attic").await;
        Second::join(&self.home, &plan, &other).await;
        plan
    }

    async fn start_at(&self, machine: &str, plan: &str, text: &str) -> String {
        let mut new = self.new_session(plan, text);
        new["machineId"] = json!(id(machine));
        let added = done(self.home.riley.post("/sessions", new).await).await;
        format!("/sessions/{}", added["id"].as_str().unwrap())
    }

    /// Has a session go on with another plan. It is the first choice there.
    async fn choose_next(&self, session: &str, plan: &str) {
        let chosen = json!({ "aiConnectionId": plan, "model": MODEL, "choices": 0 });
        let path = format!("{session}/ai-connection");
        done(self.home.riley.by_device(&path, chosen).await).await;
    }

    /// Waits until only the second computer has a login of this plan.
    async fn is_left_in_the_attic(&self, plan: &str) {
        let left = |all: &Value| {
            let all = all.as_array().unwrap().iter();
            all.filter(|one| one["id"] == plan).count() == 1
        };
        self.home.riley.wait_within(PATIENCE, LOGINS, left).await;
        let logins = logins(&self.home, PLANS).await;
        let mut logins = logins.iter().filter(|(_, login)| login["id"] == plan);
        assert_eq!(logins.next().unwrap().0, THERE);
    }

    /// Waits for something about one login of a plan.
    async fn login_on(&self, machine: &str, plan: &str, what: &str) {
        let is = |all: &Value| {
            let mut all = all.as_array().unwrap().iter();
            all.any(|one| {
                one["id"] == *plan && one["machines"][0]["name"] == *machine && one[what] == true
            })
        };
        self.home.riley.wait_within(PATIENCE, LOGINS, is).await;
    }

    /// Riley signs in to a plan that they have on another computer, on a machine with this name.
    async fn sign_in_too(
        &self,
        (name, machine): (&str, &str),
        plan: &str,
        sub: &str,
    ) -> reqwest::Response {
        let riley = &self.home.riley;
        let on = json!({ "machineId": id(machine) });
        done(riley.post(&format!("{PLANS}/{plan}/start"), on).await).await;
        self.login_on(name, plan, "canSignIn").await;
        let at = format!("?machineId={}", id(machine));
        let path = format!("{PLANS}/{plan}/link{at}");
        let link = done(riley.post(&path, json!({})).await).await;
        let link = link["address"].as_str().unwrap();
        let address = json!({ "address": self.agree(link, sub, json!({})).await });
        let path = format!("{PLANS}/{plan}/finish{at}");
        riley.post(&path, address).await
    }
}

/// The codes of all accounts and the number in each agent daemon on these hosts.
async fn codes(hosts: &[&str]) -> Vec<String> {
    let script = "cd ~/.swarm-daemon/chatgpt && cat *.json | grep -o '\"account\":\"[^\"]*' \
                      | cut -d '\"' -f 4; cat host; echo";
    let mut codes = Vec::new();
    for host in hosts {
        let host = format!("label=swarm.host={}", id(host));
        let daemon = [
            "ps",
            "-q",
            "--filter",
            &host,
            "--filter",
            "ancestor=node:24-alpine",
        ];
        let daemon = docker(&daemon).await;
        let found = docker(&["exec", daemon.trim(), "sh", "-c", script]).await;
        let found: Vec<_> = found.lines().map(str::to_owned).collect();
        assert_eq!(found.len(), 2, "{found:?}");
        assert!(found.iter().all(|code| code.len() > 40), "{found:?}");
        codes.extend(found);
    }
    codes
}

#[tokio::test]
async fn signing_out_on_one_computer_changes_nothing_on_the_other() {
    let place = Place::new().await;
    let (home, openai) = (&place.home, &place.openai);
    let riley = &home.riley;
    let second = Second::new(home, IMAGE).await;
    let work = place.on_both(&second).await;
    let (private, _) = place.sign_in(riley, "Home", "riley-home").await;
    let extra = place.sign_in_at(&second, "Extra", "riley-extra").await;

    // Each session has the login on its own computer.
    let here = place.start(riley, &work, "On Tower").await;
    let there = place.start_at(&second.machine, &work, "In the attic").await;
    place
        .hears(riley, &here, "riley-tower heard: On Tower")
        .await;
    place
        .hears(riley, &there, "riley-attic heard: In the attic")
        .await;
    place.prompt(riley, &here, "wait, on Tower").await;
    place.prompt(riley, &there, "wait, in the attic").await;
    // Two others are about to change to this plan.
    let next_here = place.start(riley, &private, "wait, at home").await;
    let next_there = place
        .start_at(&second.machine, &extra, "wait, before that")
        .await;
    let all = json!(["riley-attic", "riley-extra", "riley-home", "riley-tower"]);
    openai.wait_for("waiting", all).await;
    for (session, text) in [(&next_here, "Only for work"), (&next_there, "With work")] {
        place.choose_next(session, &work).await;
        place.prompt(riley, session, text).await;
    }

    // Riley has to say which login is meant.
    let path = format!("{PLANS}/{work}");
    let reason = refused(riley.delete(&path).await, StatusCode::CONFLICT).await;
    assert!(reason.contains("on several computers"), "{reason}");
    let nowhere = format!("{path}?machineId=00000000-0000-4000-8000-000000000001");
    refused(riley.delete(&nowhere).await, StatusCode::NOT_FOUND).await;
    let at = format!("{path}?machineId={}", id(&home.machine));
    refused(home.alex.delete(&at).await, StatusCode::NOT_FOUND).await;
    sign_out(home, &path, &home.machine).await;

    place.stopped(riley, &here).await;
    place.is_left_in_the_attic(&work).await;
    assert_eq!(place.stopped(riley, &here).await["needsConnection"], true);
    let shown = riley.json(&there).await;
    assert_eq!(shown["state"], "working", "{shown}");
    let left = json!(["riley-attic", "riley-extra", "riley-home"]);
    openai.wait_for("open", left).await;
    for sub in ["riley-attic", "riley-extra", "riley-home"] {
        openai.ask("release", json!({ "sub": sub })).await;
    }
    place
        .hears(riley, &there, "riley-attic heard: wait, in the attic")
        .await;
    // The choice of the plan goes only where there is no login any more.
    place
        .hears(riley, &next_there, "riley-attic heard: With work")
        .await;
    let is_dropped = |entry: &Value| entry["type"] == "dropped";
    let entries = place
        .until(riley, &next_here, "a dropped prompt", is_dropped)
        .await;
    let dropped = entries.iter().find(|entry| is_dropped(entry)).unwrap();
    let problem = dropped["problem"].as_str().unwrap();
    assert!(problem.contains("was disconnected"), "{problem}");
    assert_eq!(riley.json(&next_here).await["aiConnectionId"], *private);
    assert_eq!(riley.json(&there).await["aiConnectionId"], *work);

    // Nothing on Tower gets to the login in the attic.
    let elsewhere = "You are signed in to your ChatGPT account \"Work\" on another computer.";
    let answer = riley
        .post("/sessions", place.new_session(&work, "Only on Tower"))
        .await;
    let reason = refused(answer, StatusCode::CONFLICT).await;
    assert!(reason.starts_with(elsewhere), "{reason}");
    let choose = format!("{here}/ai-connection");
    let chosen = |plan: &str| json!({ "aiConnectionId": plan, "model": MODEL });
    let answer = riley.post(&choose, chosen(&work)).await;
    let reason = refused(answer, StatusCode::CONFLICT).await;
    assert!(reason.starts_with(elsewhere), "{reason}");
    done(riley.post(&choose, chosen(&private)).await).await;

    // Its daemon tells late what Riley used there, as if nobody had asked before.
    let database = &home.database;
    // In the order of the server, which may be about to save something there. Otherwise both could
    // wait for each other.
    let forget = "
        BEGIN;
        LOCK TABLE usage_counted IN EXCLUSIVE MODE;
        LOCK TABLE usage IN EXCLUSIVE MODE;
        DELETE FROM usage_counted;
        DELETE FROM usage;
        COMMIT";
    database.run(forget).await;
    place.prompt(riley, &here, "Go on").await;
    place.hears(riley, &here, "riley-home heard: Go on").await;
    let session = id(&here);
    let counted = format!(
        "SELECT coalesce(string_agg(DISTINCT c.name || ' ' || u.provider, ', '), '')
         FROM usage u JOIN ai_connections c ON c.id = connection_id
         WHERE session_id = '{session}' AND input > 0"
    );
    let expected = "Home chatgpt-plan, Work chatgpt-plan";
    let is_counted = async {
        while database.text(&counted).await != expected {
            sleep(Duration::from_millis(200)).await;
        }
    };
    if timeout(Duration::from_secs(20), is_counted).await.is_err() {
        let all = "SELECT json_agg(u)::text FROM usage u";
        panic!("{}", database.text(all).await);
    }

    // Later machines on that computer need no other sign-in.
    let machine = second.add_machine(home, IMAGE).await;
    let new = place.start_at(&machine, &work, "On a new machine").await;
    place
        .hears(riley, &new, "riley-attic heard: On a new machine")
        .await;
    let seen = openai.seen().await;
    for request in seen["requests"].as_array().unwrap() {
        let body = request["body"].as_str().unwrap();
        for text in ["Only for work", "Only on Tower"] {
            assert!(!body.contains(text), "{} got {text}", request["sub"]);
        }
    }
    assert_eq!(seen["open"].as_array().unwrap().len(), 3);
}

#[tokio::test]
async fn a_task_needs_the_login_on_its_own_computer() {
    let place = Place::new().await;
    let home = &place.home;
    let riley = &home.riley;
    let mut second = Second::new(home, IMAGE).await;
    let work = place.on_both(&second).await;
    let machine = second.machine.clone();
    let propose = async |brief: &str| {
        let task = json!({
            "title": "Tidy up", "brief": brief, "machineId": id(&machine),
            "aiConnectionId": work, "model": MODEL
        });
        let new = json!({ "id": Uuid::new_v4(), "chat": "ses_local", "tasks": [task] });
        let proposed = done(riley.by_device("/delegations", new).await).await;
        let path = format!("/delegations/{}", proposed["id"].as_str().unwrap());
        let approval = json!({ "version": 1, "hours": 4, "messages": 30 });
        done(riley.post(&format!("{path}/approve"), approval).await).await;
        path
    };
    let state = |expected: &'static str| move |plan: &Value| plan["tasks"][0]["state"] == expected;

    second.go_offline(home).await;
    let plan = propose("First").await;
    let path = format!("{PLANS}/{work}");
    sign_out(home, &path, &home.machine).await;
    place.is_left_in_the_attic(&work).await;
    let shown = riley.json(&plan).await;
    assert!(state("waiting")(&shown), "{shown}");
    second.come_back(home).await;
    let shown = riley.wait_within(PATIENCE, &plan, state("started")).await;
    let session = shown["tasks"][0]["session"]["id"].as_str().unwrap();
    let session = format!("/sessions/{session}");
    place
        .hears(riley, &session, "riley-attic heard: First")
        .await;

    // Without the one there, it never starts.
    second.go_offline(home).await;
    let plan = propose("Second").await;
    sign_out(home, &path, &second.machine).await;
    let shown = riley.wait_for(&plan, state("failed")).await;
    let problem = shown["tasks"][0]["problem"].as_str().unwrap();
    assert!(problem.contains("was disconnected"), "{problem}");
    second.come_back(home).await;
    place.names(riley, &[]).await;
    place.openai.wait_for("open", json!([])).await;
}

#[tokio::test]
async fn a_restore_ends_a_newer_login_only_where_it_is() {
    let mut place = Place::new().await;
    let mut second = Second::new(&place.home, IMAGE).await;
    let work = place.on_both(&second).await;
    let riley = &place.home.riley;
    let here = place.start(riley, &work, "On Tower").await;
    let there = place.start_at(&second.machine, &work, "In the attic").await;
    place
        .hears(riley, &here, "riley-tower heard: On Tower")
        .await;
    place
        .hears(riley, &there, "riley-attic heard: In the attic")
        .await;
    place.home.server.process.kill().await.unwrap();
    let backup = place.home.database.back_up().await;
    place.home.start_server_again().await;
    let Home { alex, host, .. } = &place.home;
    for host in [host, &second.host] {
        alex.wait_until_online(host, true).await;
    }
    let path = format!("{PLANS}/{work}");
    sign_out(&place.home, &path, &place.home.machine).await;
    place.is_left_in_the_attic(&work).await;
    place.sign_in_at(&second, "Newer", "riley-newer").await;

    place.home.server.process.kill().await.unwrap();
    place.home.database.restore(backup).await;
    place.home.start_server_again().await;
    let home = &place.home;
    let riley = &home.riley;
    home.open().await;
    home.alex.wait_until_online(&second.host, true).await;
    place.openai.wait_for("open", json!(["riley-attic"])).await;
    place.names(riley, &["Work"]).await;
    // The one on Tower ended after the backup, and the other one still works.
    let ended = |all: &Value| {
        let mut all = all.as_array().unwrap().iter();
        all.any(|one| one["signedIn"] == false && one["machines"][0]["name"] == HERE)
    };
    riley.wait_within(PATIENCE, LOGINS, ended).await;
    place.prompt(riley, &there, "After the restore").await;
    place
        .hears(riley, &there, "riley-attic heard: After the restore")
        .await;
    let again = format!("{here}/prompts");
    let answer = riley.post(&again, json!({ "text": "Never" })).await;
    let reason = refused(answer, StatusCode::CONFLICT).await;
    let expected = "You aren't signed in to your ChatGPT account \"Work\" on this machine.";
    assert!(reason.contains(expected), "{reason}");

    // Riley signs in again only there, and keeps the plan.
    // The one in the attic is for another account, which only this test would do. So it is away.
    second.go_offline(home).await;
    let here_again = place.sign_in_too((HERE, &home.machine), &work, "riley-tower");
    let finished = done(here_again.await).await;
    assert_eq!(finished["id"], *work);
    assert_eq!(finished["same"], Value::Null);
    place.prompt(riley, &here, "Signed in again").await;
    place
        .hears(riley, &here, "riley-tower heard: Signed in again")
        .await;
}

/// The two agent daemons find out together whose account it is. Nobody else learns how.
#[tokio::test]
async fn a_plan_has_the_same_account_on_each_computer() {
    let place = Place::new().await;
    let (home, openai) = (&place.home, &place.openai);
    let riley = &home.riley;
    let second = Second::new(home, IMAGE).await;
    // Its agent can't see any models yet, which says nothing about the account.
    let away = json!({ "trouble": { "/v1/models": 503 } });
    openai.ask("set", away).await;
    let (work, _) = place.sign_in(riley, "Work", "riley").await;
    openai.ask("set", json!({ "trouble": {} })).await;

    // OpenCode offers it on the other computer too, if it can show where to sign in.
    let device = Browser::new(&home.server, "");
    let new = json!({ "name": "Laptop" });
    let started = done(device.post("/device/start", new).await).await;
    let approve = json!({ "code": started["code"], "approve": true });
    done(riley.post("/device-requests/answer", approve).await).await;
    let secret = json!({ "secret": started["secret"] });
    let told = done(device.post("/device/token", secret).await).await;
    let offered = async |with: &str| {
        let url = format!("{}/api/device/ai-connections{with}", device.url);
        let ask = device.client.get(url);
        let ask = ask.bearer_auth(told["token"].as_str().unwrap());
        done(ask.send().await.unwrap()).await
    };
    let (here, there) = (id(&home.machine), id(&second.machine));
    let usable = |machines: &[&str]| json!({ "id": work, "name": "Work", "machines": machines });
    let mut elsewhere = usable(&[there]);
    elsewhere["signInAt"] = format!("/ai/chatgpt/{work}").into();
    for older in ["", "?withSignIns=true"] {
        assert_eq!(offered(older).await, json!([usable(&[here])]));
    }
    let with = "?withSignIns=true&withChatgptSignIns=true";
    assert_eq!(offered(with).await, json!([usable(&[here]), elsewhere]));

    // Another account isn't taken, and its login at OpenAI ends at once.
    let on_second = (THERE, &*second.machine);
    let answer = place.sign_in_too(on_second, &work, "stranger").await;
    let reason = refused(answer, StatusCode::CONFLICT).await;
    let expected = "That is another ChatGPT account than on Linux containers, so nothing was saved";
    assert!(reason.starts_with(expected), "{reason}");
    openai.wait_for("open", json!(["riley"])).await;
    let mut early = place.new_session(&work, "Too early");
    early["machineId"] = there.into();
    let reason = refused(riley.post("/sessions", early).await, StatusCode::CONFLICT).await;
    assert!(reason.contains("aren't signed in"), "{reason}");
    // Who can't tell computers apart still sees one plan, which works.
    let all = riley.json(PLANS).await;
    assert_eq!(all.as_array().unwrap().len(), 1, "{all}");
    assert_eq!(all[0]["usable"], true, "{all}");

    // Riley tries again with the right one, and nobody has to ask them about it. The agent on the
    // first computer has stopped in the meantime, because nothing needed it.
    let daemon = format!("label=swarm.host={}", id(&home.host));
    let daemon = [
        "ps",
        "-q",
        "--filter",
        &daemon,
        "--filter",
        "ancestor=node:24-alpine",
    ];
    let idle = "UPDATE plan_logins SET signing_in_until = NULL, awake_until = NULL";
    home.database.run(idle).await;
    let stopped = async {
        while !docker(&daemon).await.trim().is_empty() {
            sleep(Duration::from_millis(200)).await;
        }
    };
    timeout(Duration::from_secs(40), stopped).await.unwrap();
    let finished = done(place.sign_in_too(on_second, &work, "riley").await).await;
    assert_eq!(finished["id"], *work);
    assert_eq!(finished["hint"], "r…@example.com");
    assert_eq!(finished["unsure"], false, "{finished}");
    place.login_on(THERE, &work, "usable").await;
    openai.wait_for("open", json!(["riley", "riley"])).await;
    let mut both = offered(with).await;
    assert_eq!(both.as_array().unwrap().len(), 1, "{both}");
    let mut machines: Vec<String> = serde_json::from_value(both[0]["machines"].take()).unwrap();
    machines.sort();
    let mut expected = [here, there];
    expected.sort_unstable();
    assert_eq!(machines, expected);
    let session = place.start_at(&second.machine, &work, "In the attic").await;
    place
        .hears(riley, &session, "riley heard: In the attic")
        .await;

    // Both agents run while they have a session.
    let session = place.start(riley, &work, "On Tower").await;
    place.hears(riley, &session, "riley heard: On Tower").await;
    let codes = codes(&[&home.host, &second.host]).await;

    // While it's open whether the first one is the right account, it can't vouch for another one.
    sign_out(home, &format!("{PLANS}/{work}"), &second.machine).await;
    let gone = |all: &Value| all.as_array().unwrap().len() == 1;
    riley.wait_within(PATIENCE, LOGINS, gone).await;
    openai.wait_for("open", json!(["riley"])).await;
    let open = "UPDATE plan_logins SET unsure = true";
    home.database.run(open).await;
    let finished = done(place.sign_in_too(on_second, &work, "riley").await).await;
    assert_eq!(finished["unsure"], true, "{finished}");
    openai.wait_for("open", json!(["riley", "riley"])).await;

    // Nothing keeps or says what the daemons compared.
    let mut kept = place.everywhere().await;
    kept.push(("the second worker's log", second.files.log.text()));
    for (place, text) in kept {
        assert!(!text.is_empty(), "{place} is empty");
        for code in &codes {
            assert!(!text.contains(code), "{place} has a code of an account");
        }
    }
}

/// While nobody can tell whose account it is, only the person can.
#[tokio::test]
async fn an_account_that_was_taken_for_another_gets_a_plan_of_its_own() {
    let place = Place::new().await;
    let home = &place.home;
    let riley = &home.riley;
    let mut second = Second::new(home, IMAGE).await;
    let work = place.sign_in_at(&second, "Work", "riley").await;
    second.go_offline(home).await;
    let on_first = (HERE, &*home.machine);
    let finished = done(place.sign_in_too(on_first, &work, "riley-at-home").await).await;
    assert_eq!(finished["unsure"], true, "{finished}");
    place.login_on(HERE, &work, "usable").await;
    // The question stays until Riley answers it, also on another device.
    place.login_on(HERE, &work, "unsure").await;
    // Someone who cancels in an old tab doesn't mean a login that works.
    let path = format!("{PLANS}/{work}?machineId={}", id(&home.machine));
    done(riley.delete(&format!("{path}&ifUnused=true")).await).await;
    let same = format!("{PLANS}/{work}/same?machineId={}", id(&home.machine));
    refused(
        home.alex.post(&same, json!({})).await,
        StatusCode::NOT_FOUND,
    )
    .await;
    done(riley.post(&same, json!({})).await).await;
    for (_, login) in logins(home, PLANS).await {
        assert_eq!(login["unsure"], false, "{login}");
        assert_eq!(login["signedIn"], true, "{login}");
    }
    let session = place.start(riley, &work, "On Tower").await;
    let heard = place.hears(riley, &session, "riley-at-home heard: On Tower");
    heard.await;
    let connection = |session: Value| session["aiConnectionId"].clone();
    assert_eq!(connection(riley.json(&session).await), *work);

    // It is another one, so Riley says that.
    let path = format!("{PLANS}/{work}/own?machineId={}", id(&home.machine));
    let name = |name: &str| json!({ "name": name });
    let answer = home.alex.post(&path, name("Alex's")).await;
    refused(answer, StatusCode::NOT_FOUND).await;
    let reason = refused(
        riley.post(&path, name("work")).await,
        StatusCode::UNPROCESSABLE_ENTITY,
    );
    assert!(reason.await.contains("already"));
    let moved = done(riley.post(&path, name("Home")).await).await;
    let private = moved["id"].as_str().unwrap();
    assert_ne!(private, work);
    place.names(riley, &["Home", "Work"]).await;
    let on = async |machine: &str| {
        let logins = logins(home, PLANS).await;
        let login = logins.into_iter().find(|(name, _)| name == machine);
        login.unwrap().1["id"].clone()
    };
    assert_eq!(
        (on(HERE).await, on(THERE).await),
        (json!(private), json!(work))
    );
    let path = format!("{PLANS}/{private}/own");
    let reason = refused(riley.post(&path, name("Again")).await, StatusCode::CONFLICT).await;
    assert!(reason.contains("the only computer"), "{reason}");

    // Its session goes on with it, and neither has anything to do with the other any more.
    assert_eq!(connection(riley.json(&session).await), *private);
    place.prompt(riley, &session, "Go on").await;
    place
        .hears(riley, &session, "riley-at-home heard: Go on")
        .await;
    let of_others = format!("SELECT count(*)::text FROM usage WHERE connection_id = '{work}'");
    assert_eq!(home.database.text(&of_others).await, "0");
    second.come_back(home).await;
    done(riley.delete(&format!("{PLANS}/{private}")).await).await;
    place.names(riley, &["Work"]).await;
    place.openai.wait_for("open", json!(["riley"])).await;
    let there = place.start_at(&second.machine, &work, "In the attic").await;
    place
        .hears(riley, &there, "riley heard: In the attic")
        .await;
}

/// Riley signed in under two names before a plan could have several logins.
#[tokio::test]
async fn two_plans_for_the_same_account_become_one() {
    let place = Place::new().await;
    let home = &place.home;
    let riley = &home.riley;
    let mut second = Second::new(home, IMAGE).await;
    let (work, _) = place.sign_in(riley, "Work", "riley").await;
    let attic = place.sign_in_at(&second, "Attic", "riley").await;
    let other = place.sign_in_at(&second, "Other", "stranger").await;
    let here = place.start(riley, &work, "On Tower").await;
    let there = place
        .start_at(&second.machine, &attic, "In the attic")
        .await;
    place.hears(riley, &here, "riley heard: On Tower").await;
    place
        .hears(riley, &there, "riley heard: In the attic")
        .await;

    let put = async |by: &Browser, one: &str, into: &str| {
        let into = json!({ "into": into });
        by.post(&format!("{PLANS}/{one}/together"), into).await
    };
    for (by, one, into) in [
        (&home.alex, &attic, &work),
        (riley, &work, &work),
        (riley, &work, &Uuid::new_v4().to_string()),
    ] {
        refused(put(by, one, into).await, StatusCode::NOT_FOUND).await;
    }
    for (one, into, expected) in [
        (&attic, &other, "to both on the same computer"),
        (&other, &work, "two different ChatGPT accounts"),
    ] {
        let reason = refused(put(riley, one, into).await, StatusCode::CONFLICT).await;
        assert!(reason.contains(expected), "{reason}");
    }
    second.go_offline(home).await;
    let reason = refused(put(riley, &attic, &work).await, StatusCode::CONFLICT).await;
    assert!(
        reason.starts_with("Both computers have to be online"),
        "{reason}"
    );
    second.come_back(home).await;
    place.names(riley, &["Attic", "Other", "Work"]).await;

    // The session used the other one on the same day too, before Riley signed out of that there.
    let database = &home.database;
    let session = id(&there);
    let of = |plan: &str, what: &str| {
        format!(
            "SELECT coalesce(sum({what}), 0)::text FROM usage
             WHERE session_id = '{session}' AND connection_id = '{plan}'"
        )
    };
    let is_counted = async {
        while database.text(&of(&attic, "answers")).await == "0" {
            sleep(Duration::from_millis(200)).await;
        }
    };
    timeout(Duration::from_secs(40), is_counted).await.unwrap();
    let before = format!(
        "INSERT INTO usage SELECT user_id, session_id, day, '{work}', provider, model, 5, 0, 0, 0,
             0, 0, 0, NULL, false FROM usage
         WHERE session_id = '{session}' AND connection_id = '{attic}'"
    );
    database.run(&before).await;

    done(put(riley, &attic, &work).await).await;
    place.names(riley, &["Other", "Work"]).await;
    for (machine, login) in logins(home, PLANS).await {
        assert!(login["usable"] == true, "{machine}: {login}");
        assert_eq!(login["unsure"], false, "{machine}: {login}");
    }
    assert_eq!(database.text(&of(&attic, "1")).await, "0");
    let answers: u32 = database.text(&of(&work, "answers")).await.parse().unwrap();
    assert!(answers > 5, "{answers}");
    // Both sessions go on with it, and neither agent noticed anything.
    for session in [&here, &there] {
        assert_eq!(riley.json(session).await["aiConnectionId"], *work);
        place.prompt(riley, session, "Go on").await;
        place.hears(riley, session, "riley heard: Go on").await;
    }

    // And back.
    let path = format!("{PLANS}/{work}/own?machineId={}", id(&second.machine));
    let apart = done(riley.post(&path, json!({ "name": "Attic" })).await).await;
    place.names(riley, &["Attic", "Other", "Work"]).await;
    assert_eq!(riley.json(&there).await["aiConnectionId"], apart["id"]);
    assert_eq!(riley.json(&here).await["aiConnectionId"], *work);
}

/// The daemons know the logins from before by their IDs, so nobody has to sign in again.
#[tokio::test]
async fn an_update_gives_every_plan_the_login_that_it_had() {
    let (database, mut server, alex) = set_up().await;
    for name in ["Tower", "Attic"] {
        add_host(&alex, name).await;
    }
    server.process.kill().await.unwrap();
    database.run(BEFORE_LOGINS).await;
    database
        .run(
            "INSERT INTO agents (host_id, owner_id, backend, cpu_millis, memory_mb)
                 SELECT h.id, u.id, 'docker', 500, 512 FROM hosts h, users u;
             INSERT INTO ai_connections (id, owner_id, name, provider, agent_id, own_folder)
                 SELECT gen_random_uuid(), a.owner_id, h.name || ' ' || kind, provider, a.id, folder
                 FROM agents a JOIN hosts h ON h.id = host_id, (VALUES
                     ('before', 'claude-plan', false), ('folder', 'claude-plan', true),
                     ('account', 'chatgpt-plan', false)) kinds (kind, provider, folder);
             INSERT INTO plans (id, login, models)
                 SELECT id, true, '[{ \"id\": \"one\", \"name\": \"One\" }]' FROM ai_connections
                 WHERE agent_id IS NOT NULL",
        )
        .await;
    server.start_again(&database, &[]).await;
    let logins = "SELECT string_agg(concat_ws(' ', c.name, own_folder, l.id = c.id, login,
             c.name LIKE h.name || ' %', models->0->>'id'), E'\\n' ORDER BY c.name)
         FROM plan_logins l JOIN ai_connections c ON c.id = plan_id JOIN agents a ON a.id = agent_id
             JOIN hosts h ON h.id = host_id";
    let expected = "Attic account t t t t one\n\
                    Attic before f t t t one\n\
                    Attic folder t t t t one\n\
                    Tower account t t t t one\n\
                    Tower before f t t t one\n\
                    Tower folder t t t t one";
    assert_eq!(database.text(logins).await, expected);
}

/// Nothing else would ever remove it, and its name would stay taken.
#[tokio::test]
async fn a_plan_goes_with_its_last_computer() {
    let (database, _server, alex) = set_up().await;
    let plans = "SELECT count(*)::text FROM ai_connections WHERE provider = 'chatgpt-plan'";
    for round in 0..10 {
        let hosts = [
            add_host(&alex, &format!("Tower {round}")).await,
            add_host(&alex, &format!("Attic {round}")).await,
        ];
        // Only the rows matter here. Each host has them in an order of its own.
        database
            .run(
                "INSERT INTO agents (host_id, owner_id, backend, cpu_millis, memory_mb)
                     SELECT h.id, u.id, 'docker', 500, 512 FROM hosts h, users u;
                 INSERT INTO ai_connections (id, owner_id, name, provider)
                     SELECT gen_random_uuid(), id, 'Plan ' || number, 'chatgpt-plan'
                     FROM users, generate_series(1, 20) number;
                 INSERT INTO plan_logins (id, plan_id, agent_id, login)
                     SELECT gen_random_uuid(), c.id, a.id, true
                     FROM ai_connections c JOIN agents a USING (owner_id)
                     WHERE provider = 'chatgpt-plan' ORDER BY random();
                 INSERT INTO sessions (owner_id, agent_id, machine_name, model, ai_connection_id)
                     SELECT a.owner_id, a.id, 'Linux', 'gpt', c.id
                     FROM ai_connections c JOIN agents a USING (owner_id)
                     WHERE provider = 'chatgpt-plan'",
            )
            .await;
        let connected = "SELECT count(*)::text FROM sessions WHERE ai_connection_id IS NOT NULL";
        assert_eq!(database.text(connected).await, "40");
        if round % 2 == 0 {
            let (one, other) = tokio::join!(alex.delete(&hosts[0]), alex.delete(&hosts[1]));
            done(one).await;
            done(other).await;
        } else {
            done(alex.delete(&hosts[0]).await).await;
            assert_eq!(database.text(plans).await, "20");
            // Those on the other host keep their plan.
            assert_eq!(database.text(connected).await, "20");
            done(alex.delete(&hosts[1]).await).await;
        }
        assert_eq!(database.text(plans).await, "0", "round {round}");
        assert_eq!(database.text(connected).await, "0");
        assert_eq!(database.count("former_logins").await, "0");
    }
}
