//! Plans for several agents, which their owner approves as a whole.

use tokio::process::Child;
use uuid::Uuid;

use super::{models::choose, personal::latest_in, shared::Laptop, *};
use crate::support::{
    left,
    worker::{TestHost, running_host, signal},
};

/// Longer than the server takes to look at all plans again.
const LOOKS_AGAIN: Duration = Duration::from_secs(13);

/// Another host of Alex's, with a machine that Riley may use.
pub(super) struct Second {
    pub(super) host: String,
    settings: String,
    pub(super) machine: String,
    files: TestHost,
    worker: Child,
}

impl Second {
    pub(super) async fn new(place: &Place) -> Self {
        let Home { server, alex, .. } = &place.home;
        let settings = place.home.worker_files.settings.clone();
        let settings: Vec<_> = settings.iter().map(|(a, b)| (&**a, &**b)).collect();
        let (host, files, worker) = running_host(server, alex, "Attic", &settings).await;
        let settings = add_machine(alex, &host, "Attic containers", "linux").await;
        place.home.use_image_for(&settings, IMAGE).await;
        let second = Self {
            machine: format!("/machines/{}", id(&settings)),
            host,
            settings,
            files,
            worker,
        };
        second.let_in(place, true).await;
        second
    }

    pub(super) async fn let_in(&self, place: &Place, granted: bool) {
        let riley = person(&place.home.alex, "riley").await;
        set_access(&place.home.alex, &self.settings, &riley, granted).await;
    }

    pub(super) async fn go_offline(&mut self, place: &Place) {
        self.worker.kill().await.unwrap();
        place.home.alex.wait_until_online(&self.host, false).await;
    }

    pub(super) async fn come_back(&mut self, place: &Place) {
        (self.worker, self.files.log) = self.files.run_logged();
        place.home.alex.wait_until_online(&self.host, true).await;
    }
}

impl Drop for Second {
    fn drop(&mut self) {
        let _ = self.worker.start_kill();
        std::thread::sleep(Duration::from_millis(200));
        left::remove_all(id(&self.host));
    }
}

/// Changes parts of something, such as a task.
pub(super) fn with(mut whole: Value, parts: Value) -> Value {
    let parts = parts.as_object().unwrap().clone();
    whole.as_object_mut().unwrap().extend(parts);
    whole
}

impl Place {
    pub(super) fn task(&self, title: &str, brief: &str) -> Value {
        json!({
            "title": title, "brief": brief, "machineId": id(&self.home.machine),
            "aiConnectionId": self.connection, "model": "test-model"
        })
    }

    /// Returns the path of the plan.
    pub(super) async fn propose(&self, laptop: &Laptop, tasks: Value) -> String {
        let new = json!({ "id": Uuid::new_v4(), "chat": "ses_local", "tasks": tasks });
        let proposed = done(laptop.post("/delegations", new).await).await;
        assert_eq!(proposed["version"], 1);
        format!("/delegations/{}", proposed["id"].as_str().unwrap())
    }

    async fn approve(&self, plan: &str) {
        let approval = json!({ "version": 1, "hours": 4, "messages": 30 });
        let path = format!("{plan}/approve");
        done(self.home.riley.post(&path, approval).await).await;
    }

    /// Waits until this many tasks have started, and returns the paths of their sessions.
    pub(super) async fn started(&self, plan: &str, count: usize) -> Vec<String> {
        let sessions = |plan: &Value| -> Vec<String> {
            let tasks = plan["tasks"].as_array().unwrap().iter();
            let sessions = tasks.filter_map(|task| task["session"]["id"].as_str());
            sessions.map(|id| format!("/sessions/{id}")).collect()
        };
        let enough = |plan: &Value| sessions(plan).len() == count;
        sessions(&self.home.riley.wait_for(plan, enough).await)
    }

    async fn end(&self, plan: &str) {
        let path = format!("{plan}/end");
        done(self.home.riley.post(&path, json!({})).await).await;
    }

    /// Whether no agent does anything or is about to, in any session.
    async fn is_quiet(&self) -> bool {
        let busy = "SELECT count(*)::text FROM sessions s WHERE working OR helping OR stopping
             OR waits_since IS NOT NULL
             OR EXISTS (SELECT 1 FROM session_prompts p WHERE p.session_id = s.id)";
        self.home.database.text(busy).await == "0"
    }

    async fn wait_until_quiet(&self) {
        let quiet = async {
            while !self.is_quiet().await {
                sleep(Duration::from_millis(100)).await;
            }
        };
        let quiet = timeout(Duration::from_secs(RESTART), quiet).await;
        assert!(quiet.is_ok(), "{}", self.home.server.log());
    }
}

pub(super) fn texts(entries: &[Value]) -> Vec<&str> {
    let texts = of(entries, "text").into_iter();
    texts.map(|entry| entry["text"].as_str().unwrap()).collect()
}

#[tokio::test]
async fn one_approval_starts_agents_on_two_hosts_and_nothing_else() {
    let mut place = Place::new().await;
    let second = Second::new(&place).await;
    let laptop = Laptop::new(&place, &place.home.riley, "Laptop").await;
    let there = json!({ "machineId": id(&second.machine) });
    let tasks = json!([
        place.task("Fix the parser", "say: Fixed too early"),
        with(place.task("Test it", "say: Tested"), there)
    ]);
    let plan = place.propose(&laptop, tasks.clone()).await;
    let shown = place.home.riley.json(&plan).await;
    assert_eq!(shown["device"], "Laptop");
    assert_eq!([&shown["hours"], &shown["messages"]], [4, 30]);
    assert_eq!([&shown["mostHours"], &shown["mostMessages"]], [24, 200]);
    assert_eq!(shown["tasks"][0]["brief"], "say: Fixed too early");
    assert_eq!(shown["tasks"][1]["machineName"], "Attic containers");
    assert_eq!(shown["tasks"][1]["connectionName"], "Work");

    // Nobody else can tell that it exists.
    let approval = |version: i32| json!({ "version": version, "hours": 2, "messages": 5 });
    let approve = format!("{plan}/approve");
    let alex = &place.home.alex;
    assert_eq!(alex.json("/delegations").await, json!([]));
    assert_eq!(alex.get(&plan).await.status(), StatusCode::NOT_FOUND);
    for path in [&approve, &format!("{plan}/end")] {
        let answer = alex.post(path, approval(1)).await;
        assert_eq!(answer.status(), StatusCode::NOT_FOUND);
    }

    // Only the version that they saw counts.
    let mut changed = tasks;
    changed[0]["brief"] = "say: Fixed".into();
    let change = json!({
        "id": Uuid::new_v4(), "delegationId": id(&plan), "chat": "ses_local", "tasks": changed
    });
    // It may arrive twice.
    let (one, other) = tokio::join!(
        laptop.post("/delegations", change.clone()),
        laptop.post("/delegations", change.clone())
    );
    for answer in [one, other] {
        assert_eq!(done(answer).await["version"], 2);
    }
    let riley = &place.home.riley;
    let late = refused(
        riley.post(&approve, approval(1)).await,
        StatusCode::CONFLICT,
    );
    assert!(late.await.contains("changed in the meantime"));
    let unknown = riley.post(&approve, approval(3)).await;
    assert_eq!(unknown.status(), StatusCode::CONFLICT);
    sleep(Duration::from_secs(2)).await;
    assert_eq!(place.home.database.count("sessions").await, "0");

    // Both browsers and devices can, and only once.
    let (one, other) = tokio::join!(
        riley.post(&approve, approval(2)),
        laptop.post(&approve, approval(2))
    );
    done(one).await;
    done(other).await;
    let sessions = place.started(&plan, 2).await;
    let first = turn(&place, &sessions[0], 0).await;
    let other = turn(&place, &sessions[1], 0).await;
    assert_eq!([texts(&first), texts(&other)], [["Fixed"], ["Tested"]]);
    let shown = riley.json(&plan).await;
    assert_eq!([&shown["hours"], &shown["messages"]], [2, 5]);
    assert_eq!(shown["version"], 2);
    let on: Vec<_> = [0, 1]
        .map(|n| shown["tasks"][n]["session"]["machineName"].clone())
        .into();
    assert_eq!(on, ["Linux containers", "Attic containers"]);
    assert_eq!(riley.json(&sessions[0]).await["delegation"], id(&plan));
    let hours = "SELECT (ends_at - approved_at)::text FROM delegations";
    assert_eq!(place.home.database.text(hours).await, "02:00:00");

    // What runs doesn't change.
    let again = with(change, json!({ "id": Uuid::new_v4() }));
    let refusal = laptop.post("/delegations", again).await;
    let refusal = refused(refusal, StatusCode::CONFLICT).await;
    assert!(refusal.contains("can't be changed any more"), "{refusal}");
    place.home.restart_server().await;
    sleep(LOOKS_AGAIN).await;
    assert_eq!(place.home.database.count("sessions").await, "2");
}

/// The person knows them by what they read in the plan.
#[tokio::test]
async fn agents_of_a_plan_have_the_titles_of_their_tasks() {
    let place = Place::new().await;
    let riley = &place.home.riley;
    let laptop = Laptop::new(&place, riley, "Laptop").await;
    let tasks = json!([
        place.task("Fix the parser", "say: Fixed"),
        place.task("Test it", "shell: echo tested\nsay: Tested")
    ]);
    let plan = place.propose(&laptop, tasks).await;
    // Before their host has heard of them.
    signal(&place.home.worker, "-STOP").await;
    place.approve(&plan).await;
    let sessions = place.started(&plan, 2).await;
    let are_named = async || {
        for (session, title) in sessions.iter().zip(["Fix the parser", "Test it"]) {
            assert_eq!(riley.json(session).await["title"], title);
        }
    };
    are_named().await;
    signal(&place.home.worker, "-CONT").await;

    asks(&place, &sessions[1], 0).await;
    let after = last_number(&turn(&place, &sessions[0], 0).await);
    let waiting = laptop.json("/questions").await;
    assert_eq!(waiting[0]["title"], "Test it", "{waiting}");
    place.prompt(&sessions[0], "say: Fixed again").await;
    let after = last_number(&turn(&place, &sessions[0], after).await);
    are_named().await;

    docker(&["kill", &place.daemon().await]).await;
    stopped_because(&place, &sessions[1]).await;
    place.prompt(&sessions[0], "say: Still fixed").await;
    turn(&place, &sessions[0], after).await;
    // A session without a plan, on the same daemon.
    let own = place.start("say: On my own").await;
    let is_named = |session: &Value| session["title"] == "A fitting title";
    riley.wait_for(&own, is_named).await;
    are_named().await;
    let all = place.asked.all();
    let for_titles = all.iter().filter(|(_, one)| !one["tools"].is_array());
    let for_titles: Vec<_> = for_titles.map(|(_, one)| one.to_string()).collect();
    assert_eq!(for_titles.len(), 1, "{for_titles:?}");
    assert!(for_titles[0].contains("On my own"), "{for_titles:?}");
}

/// Until the update, the AI gave them titles too.
#[tokio::test]
async fn agents_of_an_earlier_plan_get_the_titles_of_their_tasks() {
    let mut place = Place::new().await;
    let laptop = Laptop::new(&place, &place.home.riley, "Laptop").await;
    let tasks = json!([place.task("Fix the parser", "say: Fixed")]);
    let plan = place.propose(&laptop, tasks).await;
    place.approve(&plan).await;
    let session = place.started(&plan, 1).await.remove(0);
    turn(&place, &session, 0).await;
    let own = place.start("say: On my own").await;
    let has = |title: &'static str| move |session: &Value| session["title"] == title;
    let from_ai = "A fitting title";
    place.home.riley.wait_for(&own, has(from_ai)).await;
    let before = format!("UPDATE sessions SET title = '{from_ai}'");
    place.home.database.run(&before).await;
    place.home.restart_server().await;
    let riley = &place.home.riley;
    riley.wait_for(&session, has("Fix the parser")).await;
    assert_eq!(riley.json(&own).await["title"], from_ai);
}

#[tokio::test]
async fn two_people_can_choose_the_same_id_for_a_plan() {
    let place = Place::new().await;
    let (alex, riley) = (&place.home.alex, &place.home.riley);
    let theirs = place.for_alex().await;
    let laptops = [
        Laptop::new(&place, riley, "Laptop").await,
        Laptop::new(&place, alex, "Alex's laptop").await,
    ];
    let chosen = Uuid::new_v4();
    let propose = async |laptop: &Laptop, connection: &str| {
        let own = json!({ "aiConnectionId": connection });
        let task = with(place.task("Look", "say: Never"), own);
        let new = json!({ "id": chosen, "chat": "ses_local", "tasks": [task] });
        done(laptop.post("/delegations", new).await).await
    };
    let of_riley = propose(&laptops[0], &place.connection).await;
    let of_alex = propose(&laptops[1], &theirs).await;
    assert_ne!(of_riley["id"], of_alex["id"]);
    // Sent again, each is still the same plan.
    assert_eq!(propose(&laptops[0], &place.connection).await, of_riley);
    assert_eq!(propose(&laptops[1], &theirs).await, of_alex);
    for (by, own) in [(riley, of_riley), (alex, of_alex)] {
        let plans = by.json("/delegations").await;
        assert_eq!(plans.as_array().unwrap().len(), 1);
        assert_eq!(plans[0]["id"], own["id"]);
    }
}

#[tokio::test]
async fn a_plan_only_has_what_its_owner_may_use() {
    let place = Place::new().await;
    let (alex, riley) = (&place.home.alex, &place.home.riley);
    let laptop = Laptop::new(&place, riley, "Laptop").await;
    let second = Second::new(&place).await;
    second.let_in(&place, false).await;
    let theirs = place.for_alex().await;
    let set_up = format!("{}/set-up", place.home.machine);
    let sandbox = done(alex.post(&set_up, Value::Null).await).await;
    let others = Laptop::new(&place, alex, "Alex's laptop").await;
    others.share().await;
    let device = alex.json("/shared-tools").await[0]["id"].clone();

    let task = place.task("Look", "say: Never");
    let parts = [
        (
            json!({ "machineId": id(&second.machine) }),
            "no such machine",
        ),
        (json!({ "machineId": Uuid::new_v4() }), "no such machine"),
        (json!({ "aiConnectionId": theirs }), "no such AI connection"),
        (
            json!({ "aiConnectionId": Uuid::new_v4() }),
            "no such AI connection",
        ),
        (json!({ "sandboxId": sandbox["id"] }), "no such sandbox"),
        (
            json!({ "tools": [{ "device": device, "server": others.server }] }),
            "None of your devices",
        ),
    ];
    for (part, why) in parts {
        // Next to one that is fine.
        let tasks = json!([place.task("Fine", "say: Never"), with(task.clone(), part)]);
        let new = json!({ "id": Uuid::new_v4(), "tasks": tasks });
        let answer = laptop.post("/delegations", new).await;
        let reason = refused(answer, StatusCode::CONFLICT).await;
        assert!(reason.contains(why), "{reason}");
    }
    let many = |count: usize| -> Vec<Value> {
        let tasks = (0..count).map(|n| place.task(&format!("Agent {n}"), "say: Never"));
        tasks.collect()
    };
    let wrong = [
        json!({ "tasks": many(9) }),
        json!({ "tasks": [] }),
        json!({ "tasks": [task, task] }),
        json!({ "tasks": [with(task.clone(), json!({ "brief": " " }))] }),
        json!({ "tasks": [with(task.clone(), json!({ "brief": "x".repeat(20_001) }))] }),
        json!({ "tasks": [with(task.clone(), json!({ "repository": "http://example.com/x" }))] }),
        json!({ "tasks": [task], "hours": 25 }),
        json!({ "tasks": [task], "messages": 201 }),
    ];
    for one in wrong {
        let new = with(one, json!({ "id": Uuid::new_v4() }));
        let answer = laptop.post("/delegations", new).await;
        refused(answer, StatusCode::UNPROCESSABLE_ENTITY).await;
    }
    assert_eq!(place.home.database.count("delegations").await, "0");

    // More than the server allows can't be approved either, and nothing that is gone by then.
    let gone = place.connect("Gone").await;
    let uses_it = with(task.clone(), json!({ "aiConnectionId": gone }));
    let plan = place.propose(&laptop, json!([uses_it])).await;
    let approve = format!("{plan}/approve");
    for (hours, messages) in [(25, 30), (0, 30), (4, 201), (4, -1)] {
        let approval = json!({ "version": 1, "hours": hours, "messages": messages });
        let answer = riley.post(&approve, approval).await;
        refused(answer, StatusCode::UNPROCESSABLE_ENTITY).await;
    }
    place.disconnect(&gone).await;
    let shown = riley.json(&plan).await;
    let problem = shown["tasks"][0]["problem"].as_str().unwrap();
    assert!(problem.contains("disconnected"), "{problem}");
    let approval = json!({ "version": 1, "hours": 4, "messages": 30 });
    let answer = riley.post(&approve, approval.clone()).await;
    let reason = refused(answer, StatusCode::CONFLICT).await;
    assert!(reason.contains("\"Look\" can't start"), "{reason}");

    // A refused one is over, and so is one that nobody answered for a day.
    place.end(&plan).await;
    let old = place.propose(&laptop, json!([task])).await;
    let age = "UPDATE delegation_versions SET created_at = now() - interval '25 hours'";
    place.home.database.run(age).await;
    let late = riley.post(&format!("{old}/approve"), approval).await;
    refused(late, StatusCode::CONFLICT).await;
    let expired = |plan: &Value| plan["endedBecause"] == "expired";
    riley.wait_for(&old, expired).await;
    assert_eq!(riley.json(&plan).await["endedBecause"], "refused");
    assert_eq!(place.home.database.count("sessions").await, "0");
}

#[tokio::test]
async fn a_plan_that_ends_says_which_command_an_agent_waited_for() {
    let place = Place::new().await;
    let laptop = Laptop::new(&place, &place.home.riley, "Laptop").await;
    let task = place.task("Long", "slow: sleep 4246\nsay: Waiting");
    let plan = place.propose(&laptop, json!([task])).await;
    place.approve(&plan).await;
    let session = &place.started(&plan, 1).await[0];
    allowed_turn(&place, session, 0).await;
    let waits = |shown: &Value| shown["background"].is_string();
    place.home.riley.wait_for(session, waits).await;
    place.end(&plan).await;
    let expected = "The agent stopped because the plan ended that it was part of. A command in \
                    the background was ended: sleep 4246. Send a prompt to continue.";
    assert_eq!(stopped_because(&place, session).await, expected);
}

#[tokio::test]
async fn a_plan_that_ends_stops_its_agents_and_starts_no_more() {
    let mut place = Place::new().await;
    let mut second = Second::new(&place).await;
    let laptop = Laptop::new(&place, &place.home.riley, "Laptop").await;
    let there = json!({ "machineId": id(&second.machine) });
    for why in ["owner", "agent", "time"] {
        place.asked.hold(true);
        second.go_offline(&place).await;
        let tasks = json!([
            place.task("Here", "say: Half |an answer"),
            place.task("Quick", "say: Done"),
            with(place.task("There", "say: Never"), there.clone())
        ]);
        let plan = place.propose(&laptop, tasks).await;
        place.approve(&plan).await;
        let sessions = place.started(&plan, 2).await;
        being_written(&place, &sessions[0], "Half ").await;
        turn(&place, &sessions[1], 0).await;
        let offline = |plan: &Value| {
            let problem = plan["tasks"][2]["problem"].as_str().unwrap();
            problem.contains("This machine is offline")
        };
        let riley = &place.home.riley;
        riley.wait_for(&plan, offline).await;

        match why {
            "owner" => place.end(&plan).await,
            "agent" => {
                let path = format!("{plan}/end");
                done(laptop.post(&path, json!({ "byAgent": true })).await).await;
            }
            _ => {
                let over = "UPDATE delegations SET ends_at = now() WHERE ended_at IS NULL";
                place.home.database.run(over).await;
            }
        }
        let ended = |plan: &Value| plan["endedBecause"] == why;
        riley.wait_for(&plan, ended).await;
        let reason = stopped_because(&place, &sessions[0]).await;
        assert!(reason.contains("the plan ended"), "{reason}");
        // One that had nothing to do needs no reason.
        assert_eq!(
            riley.json(&sessions[1]).await["stoppedBecause"],
            Value::Null
        );
        // Ending it twice changes nothing.
        place.end(&plan).await;
        assert_eq!(riley.json(&plan).await["endedBecause"], why);

        // The last one never starts, and the others go on like any session.
        second.come_back(&place).await;
        sleep(LOOKS_AGAIN).await;
        assert_eq!(riley.json(&plan).await["tasks"][2]["session"], Value::Null);
        place.asked.hold(false);
        let before = latest_in(&place, &sessions[0]).await;
        place.prompt(&sessions[0], "say: Still here").await;
        let next = turn(&place, &sessions[0], before).await;
        assert_eq!(texts(&next), ["Still here"]);
    }
    assert_eq!(place.home.database.count("sessions").await, "6");
    // The agents' owner can delete those, and the plan still says what it was.
    let plans = place.home.riley.json("/delegations").await;
    assert_eq!(plans.as_array().unwrap().len(), 3);
    let of_newest = plans[0]["tasks"][0]["session"]["id"].as_str().unwrap();
    let path = format!("/sessions/{of_newest}");
    done(place.home.riley.delete(&path).await).await;
    let shown = place.home.riley.json("/delegations").await;
    assert_eq!(shown[0]["tasks"][0]["session"], Value::Null);
    assert_eq!(shown[0]["tasks"][0]["state"], "started");
    place.home.restart_server().await;
}

#[tokio::test]
async fn nothing_starts_in_a_plan_that_ends_at_the_same_moment() {
    let place = Place::new().await;
    let laptop = Laptop::new(&place, &place.home.riley, "Laptop").await;
    for round in 0..8 {
        let tasks: Vec<Value> = (0..4)
            .map(|n| place.task(&format!("Agent {n}"), "shell: sleep 4244\nsay: Never"))
            .collect();
        let plan = place.propose(&laptop, tasks.into()).await;
        let end = async {
            sleep(Duration::from_millis(round * 12)).await;
            place.end(&plan).await;
        };
        tokio::join!(place.approve_unless_over(&plan), end);
        let sessions = place.home.database.count("sessions").await;
        place.wait_until_quiet().await;
        sleep(Duration::from_secs(1)).await;
        assert!(place.is_quiet().await, "round {round}");
        assert_eq!(place.home.database.count("sessions").await, sessions);
    }
}

impl Place {
    async fn approve_unless_over(&self, plan: &str) {
        let approval = json!({ "version": 1, "hours": 4, "messages": 30 });
        let path = format!("{plan}/approve");
        let answer = self.home.riley.post(&path, approval).await.status();
        let is_known = [StatusCode::NO_CONTENT, StatusCode::CONFLICT].contains(&answer);
        assert!(is_known, "{answer}");
    }
}

#[tokio::test]
async fn losing_a_machine_only_stops_its_part_of_a_plan() {
    let place = Place::new().await;
    let mut second = Second::new(&place).await;
    let riley = &place.home.riley;
    let laptop = Laptop::new(&place, riley, "Laptop").await;
    place.asked.hold(true);
    let there = json!({ "machineId": id(&second.machine) });
    let tasks = json!([
        place.task("Here", "say: Goes |on"),
        with(place.task("There", "say: Half |an answer"), there.clone())
    ]);
    let plan = place.propose(&laptop, tasks).await;
    place.approve(&plan).await;
    let sessions = place.started(&plan, 2).await;
    being_written(&place, &sessions[0], "Goes ").await;
    being_written(&place, &sessions[1], "Half ").await;
    // Another plan waits for that machine.
    second.go_offline(&place).await;
    let waits = json!([with(place.task("Later", "say: Never"), there)]);
    let later = place.propose(&laptop, waits).await;
    place.approve(&later).await;
    second.let_in(&place, false).await;
    let shown = riley.json(&later).await;
    assert_eq!(shown["tasks"][0]["state"], "failed");
    let problem = shown["tasks"][0]["problem"].as_str().unwrap();
    assert!(problem.contains("can't use this machine"), "{problem}");
    second.come_back(&place).await;
    second.let_in(&place, true).await;

    let reason = stopped_because(&place, &sessions[1]).await;
    assert!(reason.contains("lost access"), "{reason}");
    place.asked.hold(false);
    assert_eq!(texts(&turn(&place, &sessions[0], 0).await), ["Goes on"]);
    // Nothing starts again because the access is back.
    sleep(LOOKS_AGAIN).await;
    assert_eq!(place.home.database.count("sessions").await, "2");
    assert!(place.is_quiet().await);
    let shown = riley.json(&plan).await;
    assert_eq!(shown["endedAt"], Value::Null);
}

#[tokio::test]
async fn the_models_of_a_plan_only_change_if_a_connection_is_gone() {
    let place = Place::new().await;
    let second = Second::new(&place).await;
    let riley = &place.home.riley;
    let laptop = Laptop::new(&place, riley, "Laptop").await;
    let (gone, third) = (place.connect("Gone").await, place.connect("Third").await);
    place.asked.hold(true);
    let there = json!({ "machineId": id(&second.machine), "aiConnectionId": gone });
    let tasks = json!([
        place.task("Here", "say: Goes |on"),
        with(place.task("There", "say: Half |an answer"), there)
    ]);
    let plan = place.propose(&laptop, tasks).await;
    place.approve(&plan).await;
    let sessions = place.started(&plan, 2).await;
    being_written(&place, &sessions[0], "Goes ").await;
    being_written(&place, &sessions[1], "Half ").await;
    for session in &sessions {
        let answer = choose(&laptop, session, &third, "other-model", 0).await;
        let reason = refused(answer, StatusCode::CONFLICT).await;
        assert!(reason.contains("End the plan first"), "{reason}");
    }

    place.disconnect(&gone).await;
    let needs = |session: &Value| session["needsConnection"] == true;
    riley.wait_for(&sessions[1], needs).await;
    let shown = riley.json(&plan).await;
    assert_eq!(shown["tasks"][1]["connectionName"], "Gone");
    assert_eq!(shown["tasks"][1]["replacedBy"], Value::Null);
    done(choose(&laptop, &sessions[1], &third, "other-model", 0).await).await;
    // Its answer may get lost.
    done(choose(&laptop, &sessions[1], &third, "other-model", 0).await).await;
    let shown = riley.json(&plan).await;
    let now = ["model", "replacedBy", "replacedModel"].map(|part| &shown["tasks"][1][part]);
    assert_eq!(now, ["test-model", "Third", "other-model"]);
    assert_eq!(shown["tasks"][0]["replacedBy"], Value::Null);
    // That one counts from now on.
    let answer = choose(&laptop, &sessions[1], &place.connection, "test-model", 1).await;
    refused(answer, StatusCode::CONFLICT).await;

    // The other agent never noticed, and nothing went on by itself.
    place.asked.hold(false);
    assert_eq!(texts(&turn(&place, &sessions[0], 0).await), ["Goes on"]);
    let stopped = |session: &Value| session["stopping"] == false && session["state"] == "idle";
    riley.wait_within(RESTART, &sessions[1], stopped).await;
    place.end(&plan).await;
    done(choose(&laptop, &sessions[0], &third, "other-model", 0).await).await;
}

#[tokio::test]
async fn a_plan_has_shared_models_only_while_its_owner_may_use_them() {
    let place = Place::new().await;
    let riley = &place.home.riley;
    let laptop = Laptop::new(&place, riley, "Laptop").await;
    let tower = place.model_server(&place.service).await;
    let coder = place.publish(&tower, "Coder", false).await;
    let writer = place.publish(&tower, "Writer", true).await;
    let secret = place.publish(&tower, "Secret", false).await;
    place.let_riley_use(&coder, true).await;
    let shared = place.shared().await;
    let uses = |title: &str, brief: &str, model: &str| {
        let part = json!({ "aiConnectionId": shared, "model": model });
        with(place.task(title, brief), part)
    };

    // Someone else's model is like one that doesn't exist.
    let mut reasons = Vec::new();
    for model in [secret.id(), &Uuid::new_v4().to_string()] {
        let tasks = json!([uses("Look", "say: Never", model)]);
        let new = json!({ "id": Uuid::new_v4(), "tasks": tasks });
        let answer = laptop.post("/delegations", new).await;
        reasons.push(refused(answer, StatusCode::CONFLICT).await);
    }
    assert!(
        reasons[0].contains("can't use this shared model"),
        "{reasons:?}"
    );
    assert_eq!(reasons[0], reasons[1]);
    let hosts = |may: bool| format!("UPDATE hosts SET protocol = {}", 37 + i32::from(may));
    place.home.database.run(&hosts(false)).await;
    let new = json!({ "id": Uuid::new_v4(), "tasks": [uses("Look", "say: Never", coder.id())] });
    let reason = refused(laptop.post("/delegations", new).await, StatusCode::CONFLICT).await;
    assert!(
        reason.contains("An administrator has to update its host"),
        "{reason}"
    );
    place.home.database.run(&hosts(true)).await;

    let plan = place
        .propose(
            &laptop,
            json!([uses("Code", "say: Half |an answer", coder.id())]),
        )
        .await;
    let task = async || riley.json(&plan).await["tasks"][0].clone();
    assert_eq!(task().await["modelName"], "Coder");
    // It can't be approved without its model.
    place.let_riley_use(&coder, false).await;
    let problem = "You can't use this shared model any more.";
    assert_eq!(task().await["problem"], problem);
    let approval = json!({ "version": 1, "hours": 4, "messages": 30 });
    let answer = riley.post(&format!("{plan}/approve"), approval).await;
    let reason = refused(answer, StatusCode::CONFLICT).await;
    assert!(reason.contains(problem), "{reason}");
    place.let_riley_use(&coder, true).await;
    place.asked.hold(true);
    place.approve(&plan).await;
    let session = place.started(&plan, 1).await.remove(0);
    being_written(&place, &session, "Half ").await;
    let answer = choose(&laptop, &session, &shared, writer.id(), 0).await;
    let reason = refused(answer, StatusCode::CONFLICT).await;
    assert!(reason.contains("End the plan first"), "{reason}");

    // Once the model is gone, its owner can choose another one while the plan goes on.
    place.let_riley_use(&coder, false).await;
    let entries = turn(&place, &session, 0).await;
    place.asked.hold(false);
    done(choose(&laptop, &session, &shared, writer.id(), 0).await).await;
    let shown = task().await;
    let now = ["modelName", "replacedBy", "replacedModel"].map(|part| &shown[part]);
    assert_eq!(now, ["Coder", "Shared local models", "Writer"]);
    place.prompt(&session, "say: On with it").await;
    let next = turn(&place, &session, last_number(&entries)).await;
    assert_eq!(texts(&next), ["On with it"]);
}

/// Its plan may run for hours, and by then its owner may have forgotten about it.
#[tokio::test]
async fn a_task_whose_shared_model_is_gone_never_starts() {
    let mut place = Place::new().await;
    let laptop = Laptop::new(&place, &place.home.riley, "Laptop").await;
    let tower = place.model_server(&place.service).await;
    let coder = place.publish(&tower, "Coder", false).await;
    place.let_riley_use(&coder, true).await;
    let part = json!({ "aiConnectionId": place.shared().await, "model": coder.id() });
    let tasks = json!([with(place.task("Code", "say: Never"), part)]);
    let plan = place.propose(&laptop, tasks).await;
    place.home.kill_worker().await;
    place.approve(&plan).await;
    let has = |state: &'static str| move |plan: &Value| plan["tasks"][0]["state"] == state;
    place.let_riley_use(&coder, false).await;
    let shown = place.home.riley.wait_for(&plan, has("failed")).await;
    let problem = "You can't use this shared model any more.";
    assert_eq!(shown["tasks"][0]["problem"], problem);
    place.let_riley_use(&coder, true).await;
    place.home.start_worker_again().await;
    sleep(LOOKS_AGAIN).await;
    let shown = place.home.riley.json(&plan).await;
    assert!(has("failed")(&shown), "{shown}");
    assert_eq!(place.home.database.count("sessions").await, "0");
}

#[tokio::test]
async fn plans_from_a_backup_have_ended() {
    let mut place = Place::new().await;
    let mut second = Second::new(&place).await;
    let laptop = Laptop::new(&place, &place.home.riley, "Laptop").await;
    place.share(10, 1).await;
    place.asked.hold(true);
    let there = json!({ "machineId": id(&second.machine) });
    second.go_offline(&place).await;
    let tasks = json!([
        place.task("Here", "say: Half |an answer"),
        place.task("In line", "say: Never"),
        with(place.task("There", "say: Never"), there)
    ]);
    let plan = place.propose(&laptop, tasks).await;
    place.approve(&plan).await;
    let sessions = place.started(&plan, 2).await;
    let waits = |plan: &Value| {
        let tasks = plan["tasks"].as_array().unwrap().iter();
        tasks
            .filter(|task| task["session"]["waits"].is_object())
            .count()
            == 1
    };
    let shown = place.home.riley.wait_for(&plan, waits).await;
    let is_first = shown["tasks"][0]["session"]["waits"].is_null();
    let (works, in_line) = if is_first { (0, 1) } else { (1, 0) };
    if is_first {
        being_written(&place, &sessions[works], "Half ").await;
    }
    let proposed = place
        .propose(&laptop, json!([place.task("New", "say: Never")]))
        .await;

    place.home.server.process.kill().await.unwrap();
    place.home.database.finish_restore().await;
    place.home.start_server_again().await;
    place.home.open().await;
    second.come_back(&place).await;
    place.asked.hold(false);
    let riley = &place.home.riley;
    for plan in [&plan, &proposed] {
        assert_eq!(riley.json(plan).await["endedBecause"], "restored");
    }
    place.wait_until_quiet().await;
    sleep(LOOKS_AGAIN).await;
    assert!(place.is_quiet().await);
    assert_eq!(place.home.database.count("sessions").await, "2");
    let shown = riley.json(&sessions[in_line]).await;
    assert_eq!(shown["waits"], Value::Null, "{shown}");
}

#[tokio::test]
async fn a_task_waits_for_a_place_only_until_its_plan_ends() {
    let place = Place::new().await;
    let riley = &place.home.riley;
    let laptop = Laptop::new(&place, riley, "Laptop").await;
    place.share(10, 1).await;
    let personal = place.home.set_up_machine().await;
    let first = place.start_in(&personal, "say: Mine", json!({})).await;
    turn(&place, &first, 0).await;
    let plan = place
        .propose(&laptop, json!([place.task("Wait", "say: Never")]))
        .await;
    place.approve(&plan).await;
    let session = place.started(&plan, 1).await.remove(0);
    place.has_to_wait(&session).await;
    // The time counts from the approval.
    assert!(riley.json(&plan).await["endsAt"].is_string());
    place.end(&plan).await;
    let shown = riley.json(&session).await;
    assert_eq!(
        [&shown["waits"], &shown["waiting"]],
        [&Value::Null, &json!([])]
    );
    let dropped = until(&place, &session, 0, |all| !of(all, "dropped").is_empty()).await;
    let why = of(&dropped, "dropped")[0]["problem"].as_str().unwrap();
    assert!(why.contains("The plan ended"), "{why}");
    let why = stopped_because(&place, &session).await;
    assert!(why.contains("the plan ended"), "{why}");
    // Its next prompt waits like any other, so nobody has to send that again.
    place.prompt(&session, "say: Never").await;
    place.has_to_wait(&session).await;
    let shown = riley.json(&session).await;
    assert_eq!(shown["stoppedBecause"], Value::Null);
    done(riley.post(&format!("{session}/stop"), json!({})).await).await;
    place.run(&personal, false).await;
    place.stays_stopped(&place.sandbox(&session).await).await;
}

#[tokio::test]
async fn a_plan_limits_messages_of_the_local_agent_but_not_its_owners() {
    let place = Place::new().await;
    let riley = &place.home.riley;
    let laptop = Laptop::new(&place, riley, "Laptop").await;
    let plan = place
        .propose(&laptop, json!([place.task("Talk", "say: One")]))
        .await;
    let approval = json!({ "version": 1, "hours": 4, "messages": 1 });
    done(riley.post(&format!("{plan}/approve"), approval).await).await;
    let session = place.started(&plan, 1).await.remove(0);
    turn(&place, &session, 0).await;
    let path = format!("{session}/prompts");
    let by_agent = |text: &str| json!({ "id": Uuid::new_v4(), "text": text, "byAgent": true });
    let two = by_agent("say: Two");
    // One that arrives twice counts once, also at the same time and as the last one.
    let hold = "DO $$ BEGIN PERFORM 1 FROM delegations FOR UPDATE; PERFORM pg_sleep(3); END $$";
    let send = async || {
        sleep(Duration::from_secs(1)).await;
        done(laptop.post(&path, two.clone()).await).await;
    };
    tokio::join!(place.home.database.run(hold), send(), send());
    done(laptop.post(&path, two.clone()).await).await;
    assert_eq!(riley.json(&plan).await["messagesSent"], 1);
    let sent = "SELECT count(*)::text FROM prompt_ids WHERE id = ";
    let sent = format!("{sent}'{}'", two["id"].as_str().unwrap());
    assert_eq!(place.home.database.text(&sent).await, "1");
    let more = laptop.post(&path, by_agent("say: Never")).await;
    let reason = refused(more, StatusCode::CONFLICT).await;
    assert!(reason.contains("no more messages"), "{reason}");
    assert_eq!(riley.json(&plan).await["messagesSent"], 1);
    done(laptop.post(&path, json!({ "text": "say: Three" })).await).await;
    place.end(&plan).await;
    place.wait_until_quiet().await;
    // What the local agent may do there ends with the plan, also once Riley goes on.
    let is_over = async || {
        let late = laptop.post(&path, by_agent("say: Never")).await;
        let reason = refused(late, StatusCode::CONFLICT).await;
        assert!(reason.contains("has ended"), "{reason}");
    };
    is_over().await;
    let before = latest_in(&place, &session).await;
    place.prompt(&session, "say: Four").await;
    assert_eq!(texts(&turn(&place, &session, before).await), ["Four"]);
    is_over().await;
}

#[tokio::test]
async fn agents_of_a_plan_only_use_its_shared_tools() {
    let place = Place::new().await;
    let riley = &place.home.riley;
    let laptop = Laptop::new(&place, riley, "Laptop").await;
    laptop.share().await;
    let others = Laptop::new(&place, &place.home.alex, "Alex's laptop").await;
    others.share().await;
    // Another device of Riley's finds it by its name, and hears nothing of Alex's.
    let desk = Laptop::new(&place, riley, "Desk").await;
    let listed = desk.json("/shared-tools").await;
    let device = listed[0]["device"].clone();
    assert_eq!(
        listed,
        json!([{ "device": device, "deviceName": "Laptop", "server": laptop.server,
            "name": "Browser", "away": listed[0]["away"] }])
    );
    assert_eq!(device, riley.json("/shared-tools").await[0]["id"]);
    let brief = "shared_browser_open: {\"url\": \"https://example.com\"}\nsay: Seen";
    let tools = json!({ "tools": [{ "device": device, "server": laptop.server }] });
    let tasks = json!([
        place.task("Without", brief),
        with(place.task("With", brief), tools)
    ]);
    let plan = place.propose(&laptop, tasks).await;
    let shown = riley.json(&plan).await;
    assert_eq!(shown["tasks"][0]["tools"], json!([]));
    assert_eq!(
        shown["tasks"][1]["tools"],
        json!([{ "device": "Laptop", "name": "Browser" }])
    );
    place.approve(&plan).await;
    let sessions = place.started(&plan, 2).await;
    let without = turn(&place, &sessions[0], 0).await;
    assert!(of(&without, "asks").is_empty(), "{without:?}");
    let result = of(&without, "result")[0]["text"].as_str().unwrap();
    assert!(result.contains("isn't part of the plan"), "{result}");
    // The other one still has to ask.
    let question = asks(&place, &sessions[1], 0).await;
    assert_eq!(question["kind"], "shared");
}

#[tokio::test]
async fn agents_of_a_plan_sleep_until_a_message_and_not_after_its_end() {
    let place = Place::sleepy().await;
    let riley = &place.home.riley;
    let laptop = Laptop::new(&place, riley, "Laptop").await;
    let sandbox = place.home.set_up_machine().await;
    place.home.wait_until(&sandbox, "running").await;
    place.falls_asleep(&sandbox).await;
    let own = json!({ "sandboxId": id(&sandbox) });
    let tasks = json!([
        with(place.task("One", "say: First"), own.clone()),
        with(place.task("Other", "say: Second"), own)
    ]);
    let plan = place.propose(&laptop, tasks).await;
    place.stays(&sandbox, "asleep").await;

    // The approval wakes it up, which is no problem. Its host is slow here, so that it shows.
    signal(&place.home.worker, "-STOP").await;
    place.approve(&plan).await;
    let sessions = place.started(&plan, 2).await;
    let shown = riley.json(&plan).await;
    for task in shown["tasks"].as_array().unwrap() {
        let session = &task["session"];
        let note = "Your sandbox is waking up. Your prompt starts by itself.";
        assert_eq!(session["sandboxNote"], note, "{session}");
        assert_eq!(session["sandboxState"], "waking");
        assert_eq!(
            [&task["problem"], &session["problem"]],
            [&json!(""), &Value::Null]
        );
    }
    signal(&place.home.worker, "-CONT").await;
    for (session, text) in sessions.iter().zip(["First", "Second"]) {
        assert_eq!(texts(&turn(&place, session, 0).await), [text]);
    }

    // Both are done, so it sleeps in the middle of the plan. A message wakes it up.
    place.falls_asleep(&sandbox).await;
    let shown = riley.json(&plan).await;
    assert_eq!(shown["endedAt"], Value::Null);
    assert_eq!(shown["tasks"][0]["session"]["sandboxState"], "asleep");
    let before = latest_in(&place, &sessions[0]).await;
    let message = json!({ "id": Uuid::new_v4(), "text": "say: Awake", "byAgent": true });
    let path = format!("{}/prompts", sessions[0]);
    done(laptop.post(&path, message).await).await;
    assert_eq!(texts(&turn(&place, &sessions[0], before).await), ["Awake"]);
    assert_eq!(riley.json(&plan).await["messagesSent"], 1);

    // The end wakes nothing.
    place.falls_asleep(&sandbox).await;
    place.write_down_states().await;
    place.end(&plan).await;
    place.stays(&sandbox, "asleep").await;
    assert_eq!(place.states().await, "");
    assert!(place.is_quiet().await);
    for session in &sessions {
        assert_eq!(riley.json(session).await["stoppedBecause"], Value::Null);
    }
}

#[tokio::test]
async fn a_task_that_is_stuck_holds_up_no_other_plan() {
    let place = Place::new().await;
    let (alex, riley) = (&place.home.alex, &place.home.riley);
    let own = place.for_alex().await;
    let laptop = Laptop::new(&place, riley, "Laptop").await;
    let others = Laptop::new(&place, alex, "Alex's laptop").await;
    let tasks: Vec<_> = (0..4)
        .map(|n| place.task(&format!("Agent {n}"), "say: Late"))
        .collect();
    let stuck = place.propose(&laptop, tasks.into()).await;
    let connection = json!({ "aiConnectionId": own });
    let quick = json!([with(place.task("Quick", "say: Soon"), connection)]);
    let quick = place.propose(&others, quick).await;

    // Nothing of Riley's can start for a while.
    let hold = format!(
        "DO $$ BEGIN PERFORM 1 FROM ai_connections WHERE id = '{}' FOR UPDATE;
             PERFORM pg_sleep(15); END $$",
        place.connection
    );
    let started = |count: usize| {
        move |plan: &Value| {
            let tasks = plan["tasks"].as_array().unwrap().iter();
            tasks.filter(|task| task["session"].is_object()).count() == count
        }
    };
    let go_on = async {
        sleep(Duration::from_secs(1)).await;
        place.approve(&stuck).await;
        let approval = json!({ "version": 1, "hours": 4, "messages": 30 });
        let path = format!("{quick}/approve");
        done(alex.post(&path, approval).await).await;
        alex.wait_within(8, &quick, started(1)).await;
        assert!(started(0)(&riley.json(&stuck).await));
    };
    tokio::join!(place.home.database.run(&hold), go_on);
    riley.wait_for(&stuck, started(4)).await;
}

/// Has the local agent write to a session.
async fn says(laptop: &Laptop, session: &str, text: &str) -> reqwest::Response {
    let prompt = json!({ "id": Uuid::new_v4(), "text": text, "byAgent": true });
    laptop.post(&format!("{session}/prompts"), prompt).await
}

/// Stops an agent, and waits until it has.
async fn stops(place: &Place, session: &str, by_agent: bool) {
    let who = json!({ "byAgent": by_agent });
    done(place.home.riley.post(&format!("{session}/stop"), who).await).await;
    let has_stopped = |session: &Value| session["stopping"] == false && session["state"] == "idle";
    place.home.riley.wait_for(session, has_stopped).await;
}

#[tokio::test]
async fn an_agent_that_its_owner_stopped_waits_for_them() {
    let place = Place::new().await;
    let riley = &place.home.riley;
    let laptop = Laptop::new(&place, riley, "Laptop").await;
    let plan = place
        .propose(
            &laptop,
            json!([
                place.task("Stopped", "shell: sleep 4242"),
                place.task("Other", "shell: sleep 4243")
            ]),
        )
        .await;
    place.approve(&plan).await;
    let sessions = place.started(&plan, 2).await;
    for session in &sessions {
        asks(&place, session, 0).await;
    }
    let session = &sessions[0];
    let note = async || riley.json(session).await["stoppedNote"].clone();
    let is_refused = async || {
        let answer = says(&laptop, session, "say: Never").await;
        let why = refused(answer, StatusCode::CONFLICT).await;
        assert!(why.contains("Only the person you work for"), "{why}");
        assert!(why.contains("in its session"), "{why}");
    };

    // The local agent may go on with what it stopped itself.
    assert_eq!(note().await, Value::Null);
    stops(&place, session, true).await;
    let shown = note().await;
    assert!(
        shown.as_str().unwrap().contains("in your OpenCode"),
        "{shown}"
    );
    let after = latest_in(&place, session).await;
    done(says(&laptop, session, "shell: sleep 4244").await).await;
    asks(&place, session, after).await;
    assert_eq!(note().await, Value::Null);

    // But not once Riley stopped it too, in whichever order. That is no problem, and nothing
    // that was refused counts.
    for by_agent in [[true, false], [false, true]] {
        for one in by_agent {
            stops(&place, session, one).await;
        }
        let shown = riley.json(session).await;
        let why = "You stopped this agent. It goes on once you write to it.";
        assert_eq!(shown["stoppedNote"], why);
        assert_eq!(
            [&shown["problem"], &shown["stoppedBecause"]],
            [&Value::Null; 2]
        );
        is_refused().await;
        let shown = riley.json(&plan).await;
        assert_eq!(shown["messagesSent"], 1);
        assert_eq!(shown["endedAt"], Value::Null);
        assert_eq!(shown["tasks"][0]["session"]["stoppedNote"], why);
        assert_eq!(shown["tasks"][1]["session"]["state"], "asking");
        // Riley's own prompt continues it.
        let after = latest_in(&place, session).await;
        place.prompt(session, "shell: sleep 4245").await;
        asks(&place, session, after).await;
        assert_eq!(note().await, Value::Null);
    }

    // After the end of the plan, the local agent can't continue anything of it either.
    place.end(&plan).await;
    let why = stopped_because(&place, &sessions[1]).await;
    assert!(why.contains("plan ended"), "{why}");
    let answer = says(&laptop, &sessions[1], "say: Never").await;
    refused(answer, StatusCode::CONFLICT).await;

    // Also outside of a plan, and only if there was something to stop.
    let alone = place.start("say: Done").await;
    let after = last_number(&turn(&place, &alone, 0).await);
    stops(&place, &alone, false).await;
    assert_eq!(riley.json(&alone).await["stoppedNote"], Value::Null);
    done(says(&laptop, &alone, "shell: sleep 4246").await).await;
    asks(&place, &alone, after).await;
    stops(&place, &alone, false).await;
    let answer = says(&laptop, &alone, "say: Never").await;
    refused(answer, StatusCode::CONFLICT).await;
}

#[tokio::test]
async fn a_local_agent_continues_nothing_that_was_interrupted() {
    let place = Place::new().await;
    let riley = &place.home.riley;
    let laptop = Laptop::new(&place, riley, "Laptop").await;
    let session = place.start("shell: sleep 4242").await;
    asks(&place, &session, 0).await;
    place.disconnect(&place.connection).await;
    stopped_because(&place, &session).await;

    // Choosing another one isn't enough.
    let another = place.connect("Another").await;
    done(choose(&laptop, &session, &another, "test-model", 0).await).await;
    let shown = riley.json(&session).await;
    let why = shown["stoppedBecause"].as_str().unwrap();
    assert!(why.contains("disconnected or signed out"), "{why}");
    let answer = says(&laptop, &session, "say: Never").await;
    refused(answer, StatusCode::CONFLICT).await;
    let after = latest_in(&place, &session).await;
    place.prompt(&session, "say: Again").await;
    assert_eq!(texts(&turn(&place, &session, after).await), ["Again"]);
    assert_eq!(riley.json(&session).await["stoppedBecause"], Value::Null);
}

/// The two agents would run the same.
fn commands_of_two(place: &Place) -> Value {
    let brief = "shell: touch a\nsay: Done";
    json!([place.task("Quick", brief), place.task("Careful", brief)])
}

#[tokio::test]
async fn an_approval_says_which_agents_work_without_asking() {
    let place = Place::new().await;
    let riley = &place.home.riley;
    let laptop = Laptop::new(&place, riley, "Laptop").await;
    let plan = place.propose(&laptop, commands_of_two(&place)).await;
    let shown = riley.json(&plan).await;
    let task = &shown["tasks"][0];
    assert_eq!(task["withoutAsking"], false);
    let offer = &task["offer"];
    assert_eq!(offer["usual"], false, "{offer}");
    assert_eq!(offer["impossible"], Value::Null);
    assert_eq!(offer["means"], "It runs every command by itself");
    let warnings = offer["warnings"].as_array().unwrap();
    assert_eq!(warnings.len(), 1, "{offer}");
    assert_eq!(warnings[0]["part"], "general");

    let path = format!("{plan}/approve");
    let approval = |chosen: &Value, read: Value| {
        json!({
            "version": 1, "hours": 4, "messages": 30, "withoutAsking": [chosen], "read": read
        })
    };
    // It says what they read, so that nothing changes in between.
    let read = json!([{ "part": "general", "version": 1 }]);
    let old = json!([{ "part": "general", "version": 0 }]);
    for (chosen, read, why) in [
        (&task["id"], json!([]), "Read the plan again"),
        (&task["id"], old, "Read the plan again"),
        (&json!(Uuid::new_v4()), read.clone(), "Read it again"),
    ] {
        let answer = riley.post(&path, approval(chosen, read)).await;
        let reason = refused(answer, StatusCode::CONFLICT).await;
        assert!(reason.contains(why), "{reason}");
    }
    assert_eq!(riley.json(&plan).await["approvedAt"], Value::Null);
    // It may arrive twice, but a second one can't seem to change what the first one chose.
    for _ in 0..2 {
        done(riley.post(&path, approval(&task["id"], read.clone())).await).await;
    }
    for other in [json!([]), json!([shown["tasks"][1]["id"]])] {
        let mut second = approval(&task["id"], read.clone());
        second["withoutAsking"] = other;
        let reason = refused(riley.post(&path, second).await, StatusCode::CONFLICT).await;
        assert!(reason.contains("another choice"), "{reason}");
    }
    let sessions = place.started(&plan, 2).await;
    let entries = turn(&place, &sessions[0], 0).await;
    assert_eq!(entries[0]["type"], "without-asking", "{entries:?}");
    assert_eq!(entries[0]["by"], "plan");
    assert!(of(&entries, "asks").is_empty());
    asks(&place, &sessions[1], 0).await;
    let shown = riley.json(&plan).await;
    let chosen = |shown: &Value| [0, 1].map(|at| shown["tasks"][at]["withoutAsking"] == true);
    assert_eq!(chosen(&shown), [true, false]);
    assert_eq!(shown["tasks"][0]["offer"], Value::Null);
    // What they read there counts for nothing else.
    let unread = riley.json("/new-sessions").await["unread"].clone();
    assert_eq!(unread.as_array().unwrap().len(), 1, "{unread}");
    place.end(&plan).await;

    // An approval that says nothing about it means that all of them ask, whatever their owner wants
    // for other sessions. So does a device that doesn't know this.
    let on = json!({ "withoutAsking": true, "read": read });
    done(riley.post("/new-sessions", on).await).await;
    let plan = place.propose(&laptop, commands_of_two(&place)).await;
    let shown = riley.json(&plan).await;
    assert_eq!(shown["tasks"][1]["offer"]["usual"], true);
    place.approve(&plan).await;
    for session in place.started(&plan, 2).await {
        asks(&place, &session, 0).await;
    }
    assert_eq!(chosen(&riley.json(&plan).await), [false, false]);
    place.end(&plan).await;

    let plan = place.propose(&laptop, commands_of_two(&place)).await;
    let off = json!({ "mayWorkWithoutAsking": false });
    done(place.home.alex.patch(&place.home.settings, off).await).await;
    let shown = riley.json(&plan).await;
    let task = &shown["tasks"][0];
    assert_eq!(task["offer"]["usual"], false);
    let why = task["offer"]["impossible"].as_str().unwrap();
    let path = format!("{plan}/approve");
    let answer = riley.post(&path, approval(&task["id"], json!([]))).await;
    let reason = refused(answer, StatusCode::CONFLICT).await;
    assert!(reason.contains(why), "{reason}");
}

/// Its owner isn't there any more when it starts, so they can't decide anything else.
#[tokio::test]
async fn an_agent_of_a_plan_asks_if_its_machine_stopped_allowing_the_choice() {
    let place = Place::new().await;
    let mut second = Second::new(&place).await;
    let (alex, riley) = (&place.home.alex, &place.home.riley);
    let laptop = Laptop::new(&place, riley, "Laptop").await;
    second.go_offline(&place).await;
    let there = json!({ "machineId": id(&second.machine) });
    let task = with(place.task("There", "shell: touch a\nsay: Done"), there);
    let plan = place.propose(&laptop, json!([task])).await;
    let task = &riley.json(&plan).await["tasks"][0];
    let warnings = task["offer"]["warnings"].as_array().unwrap().iter();
    let read: Value = warnings
        .map(|one| json!({ "part": one["part"], "version": one["version"] }))
        .collect();
    let approval = json!({
        "version": 1, "hours": 4, "messages": 30, "withoutAsking": [task["id"]], "read": read
    });
    done(riley.post(&format!("{plan}/approve"), approval).await).await;
    let off = json!({ "mayWorkWithoutAsking": false });
    done(alex.patch(&second.settings, off).await).await;
    second.come_back(&place).await;
    let session = place.started(&plan, 1).await.remove(0);
    asks(&place, &session, 0).await;
    let shown = riley.json(&session).await;
    assert_eq!(shown["withoutAsking"], false, "{shown}");
    let why = shown["asksBecause"].as_str().unwrap();
    assert!(why.contains("An administrator turned off"), "{why}");
}
