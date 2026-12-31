//! Sessions that work without asking. Their daemons ask as always, and the server answers.

use super::{personal::latest_in, shared::Laptop, sleeping::said, *};
use crate::support::programs::{
    Program, SETTING as PROGRAM, all_run, go_back, is_back, is_ready, is_updated, update,
};

/// As if its owner had chosen it, and read what it means.
async fn set(place: &Place, session: &str, without_asking: bool) {
    let change = format!(
        "UPDATE sessions SET without_asking = {without_asking} WHERE id = '{}'",
        id(session)
    );
    place.home.database.run(&change).await;
    let read =
        "INSERT INTO read_warnings SELECT id, 'general', 1 FROM users ON CONFLICT DO NOTHING";
    place.home.database.run(read).await;
}

#[tokio::test]
async fn an_agent_works_without_asking_until_that_is_undone() {
    let place = Place::new().await;
    let riley = &place.home.riley;
    // Only there, leaving its folder is a question too.
    let sandbox = place.home.set_up_machine().await;
    let session = place.start_in(&sandbox, "say: Ready", json!({})).await;
    let ready = turn(&place, &session, 0).await;
    assert_eq!(riley.json(&session).await["withoutAsking"], false);
    let other = place.start_in(&sandbox, "shell: touch never", json!({}));
    let other = other.await;
    asks(&place, &other, 0).await;

    set(&place, &session, true).await;
    assert_eq!(riley.json(&session).await["withoutAsking"], true);
    let prompt = [
        "shell: echo one > a.txt",
        "subagent: shell: echo two > b.txt; say: Helped",
        "read: /etc/hostname",
        "say: Done",
    ];
    place.prompt(&session, &prompt.join("\n")).await;
    let after = last_number(&ready);
    // The subagent may be done sooner or later than the agent.
    let entries = until(&place, &session, after, |entries| {
        of(entries, "unasked").len() == 3 && !of(entries, "ended").is_empty()
    });
    let entries = entries.await;
    place.wait_for_state(&session, "idle").await;
    let there = async |script: &str| {
        let script = format!("cd /workspace/{} && {script}", id(&session));
        place.home.inside(&sandbox, &script).await
    };
    let made = there("cat a.txt b.txt").await;
    assert_eq!(made, "one\ntwo");
    for kind in ["asks", "settled"] {
        assert!(of(&entries, kind).is_empty(), "{entries:?}");
    }
    let tools = of(&entries, "tool");
    let unasked = of(&entries, "unasked");
    let (helpers, own): (Vec<&Value>, Vec<&Value>) = unasked
        .iter()
        .copied()
        .partition(|one| one["subagent"] == true);
    // Nothing else says what a subagent ran.
    assert_eq!(helpers.len(), 1, "{unasked:?}");
    assert_eq!(helpers[0]["input"]["command"], "echo two > b.txt");
    for (one, name) in own.iter().zip(["shell", "read"]) {
        let tool = tools.iter().find(|tool| tool["id"] == one["tool"]);
        assert_eq!(tool.unwrap()["name"], name, "{unasked:?}");
        assert!(one["input"].is_null(), "{one}");
    }
    let waited = format!(
        "SELECT coalesce(sum(waited), 0)::text FROM usage_activity WHERE session_id = '{}'",
        id(&session)
    );
    assert_eq!(place.home.database.text(&waited).await, "0");
    let left = "SELECT count(*)::text FROM session_questions WHERE NOT shown";
    assert_eq!(place.home.database.text(left).await, "0");

    // It counts for nothing else.
    let shown = riley.json(&other).await;
    assert_eq!(shown["state"], "asking", "{shown}");
    assert_eq!(shown["withoutAsking"], false);

    // And from the next command on, it asks again.
    set(&place, &session, false).await;
    let after = latest_in(&place, &session).await;
    place
        .prompt(&session, "shell: touch c.txt\nsay: Done")
        .await;
    asks(&place, &session, after).await;
    place.wait_for_state(&session, "asking").await;
    assert_eq!(there("ls").await, "a.txt\nb.txt");
}

/// Asks for that, and returns the parts that their owner still has to read.
async fn choose(place: &Place, session: &str, on: bool, read: Value) -> Vec<Value> {
    let path = format!("{session}/without-asking");
    let body = json!({ "withoutAsking": on, "read": read });
    let told = done(place.home.riley.post(&path, body).await).await;
    told["unread"].as_array().unwrap().clone()
}

fn parts(unread: &[Value]) -> Vec<&str> {
    let parts = unread.iter();
    parts.map(|one| one["part"].as_str().unwrap()).collect()
}

/// Every version of the text that is newest now.
fn as_read(unread: &[Value]) -> Value {
    let read = unread.iter();
    read.map(|one| json!({ "part": one["part"], "version": one["version"] }))
        .collect()
}

#[tokio::test]
async fn choosing_it_answers_what_is_open_and_needs_the_text_once() {
    let place = Place::new().await;
    let riley = &place.home.riley;
    let sandbox = place.home.set_up_machine().await;
    let prompt = "subagent: shell: touch b; say: Helped\nshell: touch a\nsay: Done";
    let session = place.start_in(&sandbox, prompt, json!({})).await;
    let open = until(&place, &session, 0, |entries| {
        of(entries, "asks").len() == 2
    });
    let open = last_number(&open.await);
    let means = "It runs every command by itself";
    assert_eq!(riley.json(&session).await["withoutAskingMeans"], means);

    // Nothing changes before they have read what it means, in its newest version.
    let unread = choose(&place, &session, true, json!([])).await;
    assert_eq!(parts(&unread), ["general"]);
    assert!(unread[0]["text"].as_str().unwrap().contains("any command"));
    let earlier = json!([{ "part": "general", "version": 0 }]);
    assert_eq!(choose(&place, &session, true, earlier).await, unread);
    let shown = riley.json(&session).await;
    assert_eq!(shown["withoutAsking"], false);
    assert_eq!(shown["state"], "asking");

    let left = choose(&place, &session, true, as_read(&unread)).await;
    assert!(left.is_empty(), "{left:?}");
    let entries = until(&place, &session, 0, |entries| {
        of(entries, "settled").len() == 2 && !of(entries, "ended").is_empty()
    });
    let entries = entries.await;
    // What the subagent said wakes the agent once more.
    place.until_asked(&session, "</background-result>").await;
    for settled in of(&entries, "settled") {
        assert_eq!(settled["answer"], "once", "{settled}");
        assert_eq!(settled["bySetting"], true, "{settled}");
    }
    assert!(of(&entries, "unasked").is_empty(), "{entries:?}");
    let change = of(&entries, "without-asking");
    assert_eq!(change.len(), 1);
    assert_eq!(
        (&change[0]["on"], &change[0]["by"]),
        (&json!(true), &json!("owner"))
    );
    assert!(change[0]["device"].is_null() && change[0]["at"].is_string());
    assert!(change[0]["number"].as_i64().unwrap() > open);
    let made = format!("cd /workspace/{} && ls", id(&session));
    assert_eq!(place.home.inside(&sandbox, &made).await, "a\nb");

    // Once is enough, also on a device. Saying it again changes nothing.
    let after = latest_in(&place, &session).await;
    let laptop = Laptop::new(&place, riley, "Laptop").await;
    let turn_off = json!({ "withoutAsking": false });
    let path = format!("{session}/without-asking");
    for _ in 0..2 {
        let told = done(laptop.post(&path, turn_off.clone()).await).await;
        assert_eq!(told["unread"], json!([]));
    }
    place.prompt(&session, "shell: touch c\nsay: Done").await;
    let question = asks(&place, &session, after).await;
    let told = done(laptop.post(&path, json!({ "withoutAsking": true })).await).await;
    assert_eq!(told["unread"], json!([]));
    let entries = turn(&place, &session, after).await;
    let changes = of(&entries, "without-asking");
    let changes: Vec<_> = changes
        .iter()
        .map(|one| (one["on"] == true, one["device"].as_str().unwrap()))
        .collect();
    assert_eq!(changes, [(false, "Laptop"), (true, "Laptop")]);
    assert_eq!(of(&entries, "settled")[0]["id"], question["id"]);

    // A tool on a device still needs its person.
    laptop.share().await;
    let after = last_number(&entries);
    let prompt = "shell: touch d\nshared_browser_shot: {}\nsay: Done";
    place.prompt(&session, prompt).await;
    let question = laptop.asks(&place, &session, after).await;
    assert_eq!(question["kind"], "shared", "{question}");
    for on in [false, true] {
        assert!(choose(&place, &session, on, json!([])).await.is_empty());
    }
    let quiet = timeout(Duration::from_secs(2), laptop.next(&[])).await;
    assert!(quiet.is_err(), "{quiet:?}");
    assert_eq!(riley.json(&session).await["state"], "asking");

    // Where it reaches more, only that part is new. So is one whose text says something else now.
    let database = &place.home.database;
    // It counts before the sandbox starts again with that, too.
    database.run("UPDATE machines SET network = 'normal'").await;
    let means = "It runs every command by itself, and reaches your home network";
    assert_eq!(riley.json(&session).await["withoutAskingMeans"], means);
    let unread = choose(&place, &session, true, json!([])).await;
    assert_eq!(parts(&unread), ["network"]);
    database.run("UPDATE read_warnings SET version = 0").await;
    let unread = choose(&place, &session, true, as_read(&unread)).await;
    assert_eq!(parts(&unread), ["general"]);
    // Neither asks anyone again whose sessions work like this already.
    assert_eq!(riley.json(&session).await["withoutAsking"], true);
}

#[tokio::test]
async fn an_administrator_can_have_all_agents_on_a_machine_ask() {
    let place = Place::new().await;
    let (alex, riley) = (&place.home.alex, &place.home.riley);
    let sandbox = place.home.set_up_machine().await;
    let start = async |prompt: &str| {
        let session = place.start_in(&sandbox, prompt, json!({})).await;
        let unread = choose(&place, &session, true, json!([])).await;
        choose(&place, &session, true, as_read(&unread)).await;
        session
    };
    let session =
        start("shell: until [ -e go ]; do sleep 0.1; done\nshell: touch a\nsay: Done").await;
    let quiet = start("say: Done").await;
    let asks_first = place.start_in(&sandbox, "say: Done", json!({})).await;
    turn(&place, &quiet, 0).await;
    turn(&place, &asks_first, 0).await;
    until(&place, &session, 0, |all| !of(all, "tool").is_empty()).await;
    sleep(Duration::from_secs(1)).await;

    let settings = &place.home.settings;
    let turn_it = async |on: bool| {
        let change = json!({ "mayWorkWithoutAsking": on });
        done(alex.patch(settings, change).await).await;
    };
    // Riley can't.
    let theirs = riley.patch(settings, json!({ "mayWorkWithoutAsking": false }));
    assert_eq!(theirs.await.status(), StatusCode::FORBIDDEN);
    for _ in 0..2 {
        turn_it(false).await;
    }
    assert_eq!(alex.json(settings).await["mayWorkWithoutAsking"], false);
    assert_eq!(
        riley.json(&place.home.machine).await["mayWorkWithoutAsking"],
        false
    );
    let off = "An administrator turned off working without asking on this machine.";
    for one in [&session, &quiet, &asks_first] {
        let shown = riley.json(one).await;
        assert_eq!(shown["withoutAsking"], false, "{shown}");
        assert_eq!(shown["mayWorkWithoutAsking"], false, "{shown}");
        assert_eq!(shown["asksBecause"], off, "{shown}");
    }
    // Only those hear of it for whom something changed.
    let changes = async |session: &str| {
        let all = until(&place, session, 0, |all| !of(all, "ready").is_empty()).await;
        let changes = of(&all, "without-asking").into_iter();
        let changes =
            changes.map(|one| (one["on"] == true, one["by"].as_str().unwrap().to_owned()));
        changes.collect::<Vec<_>>()
    };
    let expected = [(true, "owner".to_owned()), (false, "administrator".into())];
    assert_eq!(changes(&quiet).await, expected);
    assert!(changes(&asks_first).await.is_empty());

    // What runs goes on, and the next command asks.
    place
        .home
        .inside(&sandbox, &format!("touch /workspace/{}/go", id(&session)))
        .await;
    let question = asks(&place, &session, 0).await;
    assert_eq!(question["input"]["command"], "touch a");
    let path = format!("{session}/without-asking");
    let on = json!({ "withoutAsking": true });
    let why = refused(riley.post(&path, on).await, StatusCode::CONFLICT).await;
    assert!(why.contains(off), "{why}");

    // Turning it on again starts nothing by itself.
    turn_it(true).await;
    let shown = riley.json(&session).await;
    assert_eq!(shown["state"], "asking", "{shown}");
    assert_eq!(shown["mayWorkWithoutAsking"], true);
    assert_eq!(shown["asksBecause"], off);
    assert!(choose(&place, &session, true, json!([])).await.is_empty());
    assert_eq!(riley.json(&session).await["asksBecause"], Value::Null);
    turn(&place, &session, 0).await;

    // Administrators learn of the machine, and never that there are sessions.
    let log = format!("{:?}", audit(alex).await);
    assert_eq!(
        log.matches("Turned off working without asking").count(),
        1,
        "{log}"
    );
    assert_eq!(
        log.matches("Let agents work without asking").count(),
        1,
        "{log}"
    );
    assert!(!log.to_lowercase().contains("session"), "{log}");
}

#[tokio::test]
async fn an_agent_asks_again_where_it_reaches_more_than_its_owner_knows() {
    let place = Place::new().await;
    let riley = &place.home.riley;
    let session = place.start("say: Ready").await;
    let ready = turn(&place, &session, 0).await;
    set(&place, &session, true).await;
    // As if this had changed in a way that nothing here noticed.
    let database = &place.home.database;
    database.run("UPDATE machines SET network = 'normal'").await;
    place.prompt(&session, "shell: touch a\nsay: Done").await;
    let after = last_number(&ready);
    asks(&place, &session, after).await;
    let shown = riley.json(&session).await;
    assert_eq!(shown["withoutAsking"], false, "{shown}");
    assert_eq!(shown["state"], "asking");
    let why = shown["asksBecause"].as_str().unwrap();
    assert!(why.contains("haven't read yet"), "{why}");
    // They only have to read what is new.
    let unread = choose(&place, &session, true, json!([])).await;
    assert_eq!(parts(&unread), ["network"]);
    choose(&place, &session, true, as_read(&unread)).await;
    let entries = turn(&place, &session, after).await;
    assert_eq!(of(&entries, "settled")[0]["bySetting"], true);
    assert_eq!(of(&entries, "without-asking")[0]["by"], "unread");
}

#[tokio::test]
async fn new_sessions_begin_as_their_owner_wants() {
    let place = Place::new().await;
    let riley = &place.home.riley;
    let sandbox = place.home.set_up_machine().await;
    let path = "/new-sessions";
    let want = async |on: bool, read: Value| {
        let body = json!({ "withoutAsking": on, "read": read });
        let told = done(riley.post(path, body).await).await;
        told["unread"].as_array().unwrap().clone()
    };
    let task = "shell: touch a\nsay: Done";
    let before = place.start_in(&sandbox, task, json!({})).await;
    asks(&place, &before, 0).await;
    let unread = want(true, json!([])).await;
    assert_eq!(parts(&unread), ["general"]);
    assert_eq!(riley.json(path).await["withoutAsking"], false);
    assert!(want(true, as_read(&unread)).await.is_empty());
    let shown = riley.json(path).await;
    let expected = json!({ "withoutAsking": true, "unread": [], "mayTurnOn": true });
    assert_eq!(shown, expected);

    // It counts for new ones, and not for those that are there.
    let machine = &place.home.machine;
    assert_eq!(riley.json(machine).await["startsWithoutAsking"], true);
    let session = place.start_in(&sandbox, task, json!({})).await;
    let told = riley.json(&format!("{session}/told")).await;
    assert!(told["why"].is_null() || told["why"] == "This agent hasn't started yet.");
    let entries = turn(&place, &session, 0).await;
    assert!(of(&entries, "asks").is_empty(), "{entries:?}");
    // The conversation begins with that.
    assert_eq!(entries[0]["type"], "without-asking", "{entries:?}");
    assert_eq!(entries[0]["by"], "default");
    assert_eq!(riley.json(&before).await["state"], "asking");
    let first = json!({ "withoutAsking": false });
    let first = place.start_in(&sandbox, task, first).await;
    asks(&place, &first, 0).await;

    // Where they haven't read what it means, it doesn't count.
    let database = &place.home.database;
    database.run("UPDATE machines SET network = 'normal'").await;
    let shown = riley.json(machine).await;
    assert_eq!(shown["startsWithoutAsking"], false);
    let why = shown["asksBecause"].as_str().unwrap().to_owned();
    assert!(why.contains("haven't read yet"), "{why}");
    let unknown = place.start_in(&sandbox, task, json!({})).await;
    let entries = until(&place, &unknown, 0, |all| !of(all, "asks").is_empty());
    let entries = entries.await;
    assert!(of(&entries, "without-asking").is_empty(), "{entries:?}");
    assert_eq!(riley.json(&unknown).await["asksBecause"], why);

    // Whoever chooses it for one session reads what is new before that starts.
    let count = async || riley.json("/sessions").await.as_array().unwrap().len();
    let there = count().await;
    let start = async |read: Value| {
        let mut new = place.new_session(task);
        new["sandboxId"] = id(&sandbox).into();
        new["withoutAsking"] = true.into();
        new["read"] = read;
        riley.post("/sessions", new).await
    };
    let told = done(start(json!([])).await).await;
    let unread = told["unread"].as_array().unwrap();
    assert_eq!(parts(unread), ["network"], "{told}");
    assert_eq!(count().await, there);
    let started = done(start(as_read(unread)).await).await;
    let session = format!("/sessions/{}", started["id"].as_str().unwrap());
    let entries = turn(&place, &session, 0).await;
    assert_eq!(entries[0]["by"], "owner", "{entries:?}");
    assert_eq!(riley.json(machine).await["startsWithoutAsking"], true);

    // An administrator decides before anyone's default.
    let off = json!({ "mayWorkWithoutAsking": false });
    done(place.home.alex.patch(&place.home.settings, off).await).await;
    let shown = riley.json(machine).await;
    assert_eq!(shown["startsWithoutAsking"], false);
    let why = shown["asksBecause"].as_str().unwrap();
    assert!(why.contains("administrator"), "{why}");
    assert_eq!(
        refused(start(json!([])).await, StatusCode::CONFLICT).await,
        why
    );
    let session = place.start_in(&sandbox, task, json!({})).await;
    asks(&place, &session, 0).await;
    assert_eq!(riley.json(&session).await["asksBecause"], why);
    // And it stays theirs alone.
    assert_eq!(place.home.alex.json(path).await["withoutAsking"], false);
    assert!(want(false, json!([])).await.is_empty());
    assert_eq!(riley.json(path).await["withoutAsking"], false);
}

#[tokio::test]
async fn an_agent_asks_again_once_its_machine_gets_the_normal_network() {
    let place = Place::with("", &[("SWARM_TEST_NETWORK_CHECK", "on")]).await;
    let (alex, riley) = (&place.home.alex, &place.home.riley);
    let session = place.start("say: Ready").await;
    turn(&place, &session, 0).await;
    let unread = choose(&place, &session, true, json!([])).await;
    assert_eq!(parts(&unread), ["general"]);
    choose(&place, &session, true, as_read(&unread)).await;

    place.home.choose_normal_network().await;
    let shown = riley.json(&session).await;
    assert_eq!(shown["withoutAsking"], false, "{shown}");
    let why = shown["asksBecause"].as_str().unwrap();
    assert!(why.contains("haven't read yet"), "{why}");
    let unread = choose(&place, &session, true, json!([])).await;
    assert_eq!(parts(&unread), ["network"]);
    assert!(
        choose(&place, &session, true, as_read(&unread))
            .await
            .is_empty()
    );

    // Going back to less is nothing new to read.
    let proxy = json!({ "network": { "network": "proxy" } });
    done(alex.patch(&place.home.settings, proxy).await).await;
    assert_eq!(riley.json(&session).await["withoutAsking"], true);
}

/// Agents have no tool for questions, so they ask in their own words. Nobody but their owner answers those.
#[tokio::test]
async fn an_agent_that_works_without_asking_waits_for_an_answer_to_its_question() {
    let place = Place::new().await;
    let riley = &place.home.riley;
    let sandbox = place.home.set_up_machine().await;
    let session = place.start_in(&sandbox, "say: Ready", json!({})).await;
    let after = last_number(&turn(&place, &session, 0).await);
    riley.lets_it_work(&session, true).await;

    let question = "Should the door be red or green?";
    let work = format!("shell: touch door\nsay: {question}");
    place.prompt(&session, &work).await;
    let entries = turn(&place, &session, after).await;
    assert_eq!(said(&entries), [question]);
    assert_eq!(of(&entries, "unasked").len(), 1, "{entries:?}");
    place.wait_for_state(&session, "idle").await;
    let last = latest_in(&place, &session).await;
    let heard = || {
        let asked = place.asked.all().into_iter();
        asked.filter(|(_, one)| one["tools"].is_array()).count()
    };
    let before = heard();
    // Longer than the server takes to look for questions that it can answer.
    sleep(Duration::from_secs(10)).await;
    assert_eq!(latest_in(&place, &session).await, last);
    assert_eq!(heard(), before);
    let shown = riley.json(&session).await;
    assert_eq!(shown["state"], "idle", "{shown}");
    assert_eq!(shown["withoutAsking"], true, "{shown}");

    let answer = "Green, please.\nshell: echo green > door\nsay: It is green";
    place.prompt(&session, answer).await;
    let entries = turn(&place, &session, last).await;
    assert_eq!(said(&entries), ["It is green"]);
    assert_eq!(of(&entries, "unasked").len(), 1, "{entries:?}");
    assert!(of(&entries, "asks").is_empty(), "{entries:?}");
    let known = place.last_question();
    for text in [question, "Green, please."] {
        assert!(known.contains(text), "{text} is missing in {known}");
    }
    let door = format!("cat /workspace/{}/door", id(&session));
    assert_eq!(place.home.inside(&sandbox, &door).await, "green");
}

/// Two sessions of Riley's in one sandbox: one works without asking, and the other one asks.
struct Both<'a> {
    place: &'a Place,
    sandbox: String,
    free: String,
    asking: String,
}

impl<'a> Both<'a> {
    async fn new(place: &'a Place) -> Self {
        let sandbox = place.home.set_up_machine().await;
        let start = async || {
            let first = json!({ "withoutAsking": false });
            let session = place.start_in(&sandbox, "say: Ready", first).await;
            turn(place, &session, 0).await;
            session
        };
        let (free, asking) = (start().await, start().await);
        place.home.riley.lets_it_work(&free, true).await;
        Self {
            place,
            sandbox,
            free,
            asking,
        }
    }

    /// How new sessions of Riley's work, which counts for neither of these.
    async fn new_ones_ask(&self, ask: bool) {
        let want = json!({ "withoutAsking": !ask, "read": [] });
        let told = self.place.home.riley.post("/new-sessions", want).await;
        assert_eq!(done(told).await["unread"], json!([]));
    }

    async fn has(&self, session: &str, file: &str) -> bool {
        let look = format!("ls /workspace/{}", id(session));
        let all = self.place.home.inside(&self.sandbox, &look).await;
        all.lines().any(|name| name == file)
    }

    /// Has each make a file, and checks that it works as before.
    async fn work_as_before(&self, file: &str) {
        let (place, riley) = (self.place, &self.place.home.riley);
        let work = format!("shell: touch {file}\nsay: Done");
        let after = latest_in(place, &self.free).await;
        place.prompt(&self.free, &work).await;
        let entries = turn(place, &self.free, after).await;
        assert!(of(&entries, "asks").is_empty(), "{entries:?}");
        assert_eq!(of(&entries, "unasked").len(), 1, "{entries:?}");
        assert!(self.has(&self.free, file).await);
        assert_eq!(riley.json(&self.free).await["withoutAsking"], true);

        let after = latest_in(place, &self.asking).await;
        place.prompt(&self.asking, &work).await;
        let question = asks(place, &self.asking, after).await;
        // Longer than an answer of the server would take.
        sleep(Duration::from_secs(3)).await;
        let shown = riley.json(&self.asking).await;
        assert_eq!(shown["state"], "asking", "{shown}");
        assert_eq!(shown["withoutAsking"], false, "{shown}");
        assert!(!self.has(&self.asking, file).await);
        allow(place, &self.asking, &question).await;
        let entries = turn(place, &self.asking, after).await;
        assert!(of(&entries, "unasked").is_empty(), "{entries:?}");
        assert!(self.has(&self.asking, file).await);
    }

    /// Neither of them ever changed, apart from what Riley chose at the start.
    async fn never_changed(&self) {
        for (session, times) in [(&self.free, 1), (&self.asking, 0)] {
            let all = until(self.place, session, 0, |all| !of(all, "ready").is_empty()).await;
            assert_eq!(of(&all, "without-asking").len(), times, "{all:?}");
        }
    }
}

#[tokio::test]
async fn sessions_work_as_before_after_their_daemon_restarts() {
    let place = Place::new().await;
    let both = Both::new(&place).await;
    for (ask, file) in [(true, "one"), (false, "two")] {
        both.new_ones_ask(ask).await;
        // It ends while one works, and while the other one asks.
        let lost = format!("lost-{file}");
        let after = latest_in(&place, &both.free).await;
        let work = format!("shell: touch began-{file}; sleep 4242");
        place.prompt(&both.free, &work).await;
        until(&place, &both.free, after, |all| {
            !of(all, "unasked").is_empty()
        })
        .await;
        let after = latest_in(&place, &both.asking).await;
        let work = format!("shell: touch {lost}\nsay: Never");
        place.prompt(&both.asking, &work).await;
        asks(&place, &both.asking, after).await;
        docker(&["kill", &place.daemon().await]).await;
        for session in [&both.free, &both.asking] {
            stopped_because(&place, session).await;
        }
        both.work_as_before(file).await;
        assert!(!both.has(&both.asking, &lost).await);
    }
    both.never_changed().await;
}

#[tokio::test]
async fn sessions_work_as_before_after_their_sandbox_slept() {
    let place = Place::sleepy().await;
    let both = Both::new(&place).await;
    for (ask, file) in [(true, "one"), (false, "two")] {
        both.new_ones_ask(ask).await;
        place.falls_asleep(&both.sandbox).await;
        place.home.wait_until_ended(&both.sandbox).await;
        place.puts_daemon_to_sleep().await;
        both.work_as_before(file).await;
    }
    both.never_changed().await;
}

#[tokio::test]
async fn sessions_work_as_before_after_an_update_and_the_way_back() {
    let (own, newer) = (Program::own(), Program::newer());
    let place = Place::with_both("", &[], &[(PROGRAM, newer.file())]).await;
    let (alex, host) = (&place.home.alex, &place.home.host);
    let both = Both::new(&place).await;
    is_ready(alex, host).await;

    both.new_ones_ask(true).await;
    update(alex).await;
    is_updated(alex, host).await;
    both.work_as_before("one").await;
    all_run(&place.home.database, host, &newer).await;

    both.new_ones_ask(false).await;
    go_back(alex).await;
    is_back(alex, host).await;
    both.work_as_before("two").await;
    all_run(&place.home.database, host, &own).await;
    both.never_changed().await;
}

/// Claude and ChatGPT plans have the same in their own tests.
#[tokio::test]
async fn an_agent_with_a_shared_model_works_without_asking_until_that_is_undone() {
    let place = Place::new().await;
    let riley = &place.home.riley;
    let tower = place.model_server(&place.service).await;
    let coder = place.publish(&tower, "Coder", true).await;
    let sandbox = place.home.set_up_machine().await;
    let model = json!({ "aiConnectionId": place.shared().await, "model": coder.id() });
    let work = "subagent: shell: touch b; say: Helped\nshell: touch a\nsay: Done";
    let session = place.start_in(&sandbox, work, model).await;
    until(&place, &session, 0, |all| of(all, "asks").len() == 2).await;
    riley.lets_it_work(&session, true).await;
    let entries = until(&place, &session, 0, |all| {
        of(all, "settled").len() == 2 && !of(all, "ended").is_empty()
    });
    for settled in of(&entries.await, "settled") {
        assert_eq!(settled["bySetting"], true, "{settled}");
    }
    place.until_asked(&session, "</background-result>").await;
    place.wait_for_state(&session, "idle").await;

    let after = latest_in(&place, &session).await;
    place.prompt(&session, "shell: touch c\nsay: Done").await;
    let entries = turn(&place, &session, after).await;
    assert!(of(&entries, "asks").is_empty(), "{entries:?}");
    assert_eq!(of(&entries, "unasked").len(), 1, "{entries:?}");
    let look = format!("ls /workspace/{}", id(&session));
    let made = async || place.home.inside(&sandbox, &look).await;
    assert_eq!(made().await, "a\nb\nc");

    riley.lets_it_work(&session, false).await;
    let after = latest_in(&place, &session).await;
    place.prompt(&session, "shell: touch d\nsay: Done").await;
    asks(&place, &session, after).await;
    assert_eq!(made().await, "a\nb\nc");
}
