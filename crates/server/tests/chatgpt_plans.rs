//! People's own ChatGPT plans: the real server, worker, agent daemon and Docker. Only OpenAI is
//! ours, see `agent/tests/openai.mjs`. Nothing here ever connects to the real one. What the
//! daemon does by itself is in `agent/tests`.

#[path = "chatgpt_plans/computers.rs"]
mod computers;
mod support;
#[path = "chatgpt_plans/together.rs"]
mod together;

use std::process::Stdio;

use reqwest::{Client, StatusCode};
use serde_json::{Value, json};
use support::{
    browser::{Browser, PASSWORD, done, person, refused, set_access},
    commands::Running,
    home::{COUNTS, Home, docker, id},
    worker::signal,
};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::{Child, Command},
    time::{Duration, sleep, timeout},
};

/// In all codes, logins and clients of the stand-in.
const SECRET: &str = "stand-in-secret";
/// In all addresses of the accounts, also in the hints.
const ACCOUNT: &str = "@example.com";
const MODEL: &str = "gpt-6.2-sol";
/// OpenCode and the slow start of a daemon on a busy computer.
const PATIENCE: u64 = 90;

/// OpenAI, and what people do there.
struct OpenAi {
    service: String,
    certificate: String,
    control: String,
    _process: Child,
}

impl OpenAi {
    async fn start() -> Self {
        let program = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../agent/tests/stand-in.mjs"
        );
        let mut process = Command::new("node")
            .arg(program)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let mut lines = BufReader::new(process.stdout.take().unwrap()).lines();
        let line = lines.next_line().await.unwrap().expect("it didn't start");
        let started: Value = serde_json::from_str(&line).unwrap();
        let text = |name: &str| started[name].as_str().unwrap().to_owned();
        Self {
            service: text("service"),
            certificate: text("certificate"),
            control: text("control"),
            _process: process,
        }
    }

    async fn ask(&self, what: &str, body: Value) -> Value {
        let url = format!("http://{}/{what}", self.control);
        let answer = Client::new().post(url).json(&body).send().await.unwrap();
        let status = answer.status();
        let text = answer.text().await.unwrap();
        assert_eq!(status, StatusCode::OK, "{text}");
        serde_json::from_str(&text).unwrap()
    }

    async fn seen(&self) -> Value {
        self.ask("seen", json!({})).await
    }

    async fn wait_for(&self, what: &str, expected: Value) {
        let mut last = Value::Null;
        let seen = async {
            loop {
                last = self.seen().await[what].take();
                if last == expected {
                    return;
                }
                sleep(Duration::from_millis(100)).await;
            }
        };
        let seen = timeout(Duration::from_secs(PATIENCE), seen).await;
        assert!(seen.is_ok(), "{what} is {last} instead of {expected}");
    }

    async fn limit(&self, sub: &str, how: Value) {
        self.ask("limit", json!({ "sub": sub, "how": how })).await;
    }
}

struct Place {
    home: Home,
    openai: OpenAi,
}

impl Place {
    /// Alex and Riley may both use the machine.
    async fn new() -> Self {
        Self::with(&[]).await
    }

    /// With more settings for the server.
    async fn with(server: &[(&str, &str)]) -> Self {
        let openai = OpenAi::start().await;
        let names = ["api.openai.com", "auth.openai.com"];
        let names = names.map(|name| format!("{name}={}", openai.service));
        let settings = [
            ("SWARM_TEST_SERVICE", names.join(",")),
            ("SWARM_TEST_CERTIFICATE", openai.certificate.clone()),
        ];
        let settings = settings
            .each_ref()
            .map(|(name, value)| (*name, value.as_str()));
        let home = Home::with_both(&settings, server).await;
        home.use_image("alpine:3.20").await;
        let alex = person(&home.alex, "alex").await;
        set_access(&home.alex, &home.settings, &alex, true).await;
        Self { home, openai }
    }

    /// Adds an account and waits until its owner can sign in to it.
    async fn add(&self, person: &Browser, name: &str) -> String {
        let new = json!({ "machineId": id(&self.home.machine), "name": name });
        let added = done(person.post("/chatgpt-plans", new).await).await;
        let plan = added["id"].as_str().unwrap().to_owned();
        self.plan(person, &plan, |plan| plan["canSignIn"] == true)
            .await;
        plan
    }

    /// What its daemon calls the login of a plan.
    async fn login(&self, plan: &str) -> String {
        self.home.database.login(plan).await
    }

    async fn link(&self, person: &Browser, plan: &str) -> String {
        let path = format!("/chatgpt-plans/{plan}/link");
        let answer = done(person.post(&path, json!({ "port": 51234 })).await).await;
        answer["address"].as_str().unwrap().into()
    }

    /// What the person does on OpenAI's page. Returns where that sends their browser.
    async fn agree(&self, link: &str, sub: &str, how: Value) -> String {
        let account = json!({ "sub": sub, "email": format!("{sub}{ACCOUNT}") });
        let page = json!({ "address": link, "account": account, "how": how });
        let sent = self.openai.ask("sign-in", page).await;
        sent["address"].as_str().unwrap().into()
    }

    async fn finish(&self, person: &Browser, plan: &str, address: &str) -> reqwest::Response {
        let path = format!("/chatgpt-plans/{plan}/finish");
        person.post(&path, json!({ "address": address })).await
    }

    /// Returns the ID of the plan, and what the person sees once after signing in.
    async fn sign_in(&self, person: &Browser, name: &str, sub: &str) -> (String, Value) {
        let plan = self.add(person, name).await;
        let link = self.link(person, &plan).await;
        let address = self.agree(&link, sub, json!({})).await;
        let finished = done(self.finish(person, &plan, &address).await).await;
        if finished["same"].is_null() {
            // The person looks at the list right after they heard that it worked.
            let all = person.json("/chatgpt-plans").await;
            let mut all = all.as_array().unwrap().iter();
            let shown = all.find(|one| one["id"] == *plan).unwrap();
            assert_eq!(shown["signedIn"], true, "{shown}");
            self.plan(person, &plan, |plan| plan["usable"] == true)
                .await;
        }
        (plan, finished)
    }

    /// Waits until a plan looks as expected.
    async fn plan(&self, person: &Browser, plan: &str, expected: impl Fn(&Value) -> bool) -> Value {
        let find = |all: &Value| {
            let found = all.as_array()?.iter().find(|one| one["id"] == plan)?;
            Some(found.clone())
        };
        let expected = |all: &Value| find(all).is_some_and(|plan| expected(&plan));
        let all = person.wait_within(PATIENCE, "/chatgpt-plans", expected);
        find(&all.await).unwrap()
    }

    async fn names(&self, person: &Browser, expected: &[&str]) {
        let names = |all: &Value| {
            let all = all.as_array().unwrap().iter();
            all.map(|one| one["name"].as_str().unwrap().to_owned())
                .collect::<Vec<_>>()
                == expected
        };
        person.wait_within(PATIENCE, "/chatgpt-plans", names).await;
    }

    fn new_session(&self, plan: &str, text: &str) -> Value {
        json!({
            "machineId": id(&self.home.machine), "aiConnectionId": plan, "model": MODEL, "text": text
        })
    }

    async fn start(&self, person: &Browser, plan: &str, text: &str) -> String {
        let new = self.new_session(plan, text);
        let added = done(person.post("/sessions", new).await).await;
        format!("/sessions/{}", added["id"].as_str().unwrap())
    }

    async fn prompt(&self, person: &Browser, session: &str, text: &str) {
        let path = format!("{session}/prompts");
        done(person.post(&path, json!({ "text": text })).await).await;
    }

    /// Waits until the agent says something with this in it, and returns all entries until then.
    async fn hears(&self, person: &Browser, session: &str, expected: &str) -> Vec<Value> {
        let said = |entry: &Value| {
            entry["type"] == "text" && entry["text"].as_str().unwrap().contains(expected)
        };
        self.until(person, session, expected, said).await
    }

    /// Returns all entries of a session once there is one like this.
    async fn until(
        &self,
        person: &Browser,
        session: &str,
        what: &str,
        expected: impl Fn(&Value) -> bool,
    ) -> Vec<Value> {
        let mut answer = person.get(&format!("{session}/entries")).await;
        let mut text = Vec::new();
        let read = async {
            loop {
                text.extend(answer.chunk().await.unwrap().expect("it ended early"));
                let lines = String::from_utf8_lossy(&text).into_owned();
                let whole = lines.rsplit_once('\n').map_or("", |(whole, _)| whole);
                let entries = whole.lines().map(serde_json::from_str);
                let entries: Vec<Value> = entries.map(Result::unwrap).collect();
                if entries.iter().any(&expected) {
                    return entries;
                }
            }
        };
        let read = timeout(Duration::from_secs(PATIENCE), read).await;
        match read {
            Ok(entries) => entries,
            Err(_) => panic!(
                "never saw {what}: {}\n{}",
                person.json(session).await,
                String::from_utf8_lossy(&text)
            ),
        }
    }

    /// What a session shows once its agent can't go on.
    async fn stopped(&self, person: &Browser, session: &str) -> Value {
        let stopped = |session: &Value| {
            session["state"] == "idle"
                && session["stopping"] == false
                && session["stoppedBecause"].is_string()
        };
        person.wait_within(PATIENCE, session, stopped).await
    }

    /// Runs a script in everyone's agent daemon, and returns what each prints.
    async fn in_daemons(&self, script: &str) -> Vec<String> {
        let host = format!("label=swarm.host={}", id(&self.home.host));
        let image = "ancestor=node:24-alpine";
        let found = docker(&["ps", "-q", "--filter", &host, "--filter", image]).await;
        let mut said = Vec::new();
        for daemon in found.lines() {
            said.push(docker(&["exec", daemon, "sh", "-c", script]).await);
        }
        said
    }

    async fn sandbox(&self, person: &Browser, session: &str) -> String {
        let shown = person.json(session).await;
        docker(&[
            "ps",
            "-q",
            "--filter",
            &format!(
                "label=swarm.sandbox={}",
                shown["sandboxId"].as_str().unwrap()
            ),
        ])
        .await
    }

    /// Everything that the server and the worker keep or print.
    async fn everywhere(&self) -> Vec<(&'static str, String)> {
        let dump = "SELECT string_agg(query_to_xml(format('SELECT * FROM %I', tablename), true, true, '')::text, '')
            FROM pg_tables WHERE schemaname = 'public'";
        vec![
            ("the database", self.home.database.text(dump).await),
            ("the server's log", self.home.server.log()),
            // With what its daemons print.
            ("the worker's log", self.home.worker_files.log.text()),
        ]
    }
}

/// Prints what the proxy says about a destination.
fn reach(host: &str) -> String {
    format!(
        "(printf 'CONNECT {host}:443 HTTP/1.1\\r\\n\\r\\n'; sleep 1) | nc 127.0.0.1 3128 \
         | head -n 1 | cut -d ' ' -f 2"
    )
}

#[tokio::test]
async fn two_people_use_their_own_accounts_on_the_same_host() {
    let place = Place::with(&[(COUNTS, "1")]).await;
    let Home { alex, riley, .. } = &place.home;
    let openai = &place.openai;
    let ((alex_plan, hint_for_alex), (riley_plan, hint_for_riley)) = tokio::join!(
        place.sign_in(alex, "Alex's account", "alex"),
        place.sign_in(riley, "Riley's account", "riley")
    );
    assert_eq!(hint_for_alex["hint"], "a…@example.com");
    assert_eq!(hint_for_riley["hint"], "r…@example.com");

    // Both agents work in their own sandboxes.
    let write = |who: &str| {
        format!("tool: patch *** Begin Patch\n*** Add File: who.txt\n+{who}\n*** End Patch")
    };
    let (from_alex, from_riley) = (write("From Alex"), write("From Riley"));
    let (alex_session, riley_session) = tokio::join!(
        place.start(alex, &alex_plan, &from_alex),
        place.start(riley, &riley_plan, &from_riley)
    );
    // The answer has what the tool said.
    let (alex_did, riley_did) = tokio::join!(
        place.hears(alex, &alex_session, "alex heard: tool: patch"),
        place.hears(riley, &riley_session, "riley heard: tool: patch")
    );
    let alex_sandbox = place.sandbox(alex, &alex_session).await;
    let riley_sandbox = place.sandbox(riley, &riley_session).await;
    for (person, session, did, text) in [
        (alex, &alex_session, alex_did, "From Alex"),
        (riley, &riley_session, riley_did, "From Riley"),
    ] {
        let shown = person.json(session).await;
        let sandbox = format!("/sandboxes/{}", shown["sandboxId"].as_str().unwrap());
        let found = Running::start(person, &sandbox, "cat who.txt").await;
        assert_eq!(found.output().await.trim(), text, "{did:?}");
    }
    // At the same moment.
    place.prompt(alex, &alex_session, "wait, From Alex").await;
    place
        .prompt(riley, &riley_session, "wait, From Riley")
        .await;
    openai.wait_for("waiting", json!(["alex", "riley"])).await;

    // Neither learns of the other's plan, also not Alex as an administrator, or if they know its
    // ID.
    for (person, own, other, session) in [
        (alex, &alex_plan, &riley_plan, &alex_session),
        (riley, &riley_plan, &alex_plan, &riley_session),
    ] {
        let all = person.json("/chatgpt-plans").await;
        assert_eq!(all.as_array().unwrap().len(), 1, "{all}");
        assert_eq!(all[0]["id"], **own);
        assert_eq!(person.json("/ai-connections").await, json!([]));
        let plan = format!("/chatgpt-plans/{other}");
        let machine = json!({ "machineId": id(&place.home.machine) });
        let chosen = json!({ "aiConnectionId": other, "model": MODEL });
        for answer in [
            person.get(&format!("/ai-connections/{other}/models")).await,
            person
                .patch(&format!("/ai-connections/{other}"), json!({ "name": "x" }))
                .await,
            person.delete(&format!("/ai-connections/{other}")).await,
            person.delete(&plan).await,
            person.post(&format!("{plan}/start"), machine).await,
            person.post(&format!("{plan}/link"), json!({})).await,
            place.finish(person, other, "http://127.0.0.1:51234/").await,
            person
                .post("/sessions", place.new_session(other, "Hello"))
                .await,
            person
                .post(&format!("{session}/ai-connection"), chosen)
                .await,
        ] {
            refused(answer, StatusCode::NOT_FOUND).await;
        }
    }

    // Riley reaches a limit while Alex's agent still works.
    place.home.counts(&riley_session, "an agent at work").await;
    openai.ask("release", json!({ "sub": "riley" })).await;
    place
        .hears(riley, &riley_session, "riley heard: wait, From Riley")
        .await;
    openai.limit("riley", "now".into()).await;
    place.prompt(riley, &riley_session, "More for Riley").await;
    let shown = place.stopped(riley, &riley_session).await;
    let why = shown["stoppedBecause"].as_str().unwrap();
    // Nothing in it leads around that.
    let expected = "Your ChatGPT account \"Riley's account\" has reached a limit of its plan. OpenAI \
                    doesn't say until when. You can look at https://chatgpt.com/settings/usage. Send \
                    your prompt again later.";
    assert_eq!(why, expected);
    assert_eq!(shown["needsConnection"], false);
    place
        .home
        .rests(&riley_session, "a plan at its limit")
        .await;
    let limited = place
        .plan(riley, &riley_plan, |plan| plan["limited"] == true)
        .await;
    assert_eq!(limited["usable"], true);
    let other = json!({ "aiConnectionId": riley_plan, "model": MODEL });
    let path = format!("{riley_session}/ai-connection");
    refused(riley.post(&path, other).await, StatusCode::CONFLICT).await;
    let of_alex = place.plan(alex, &alex_plan, |_| true).await;
    assert_eq!(of_alex["limited"], false);
    assert_eq!(openai.seen().await["waiting"], json!(["alex"]));
    // Riley can still ask, and only that shows that it is over.
    place
        .prompt(riley, &riley_session, "Is it over, Riley")
        .await;
    place.stopped(riley, &riley_session).await;
    openai.limit("riley", Value::Null).await;
    place.prompt(riley, &riley_session, "Back to Riley").await;
    place
        .hears(riley, &riley_session, "riley heard: Back to Riley")
        .await;
    place
        .plan(riley, &riley_plan, |plan| plan["limited"] == false)
        .await;
    let shown = riley.json(&riley_session).await;
    assert_eq!(shown["stoppedBecause"], Value::Null);

    // The conversation gets too long, so its agent goes on with a summary.
    for text in ["full, From Riley", "After the summary, Riley"] {
        place.prompt(riley, &riley_session, text).await;
        place.hears(riley, &riley_session, text).await;
    }

    // Each login is only in its owner's daemon, and nothing knows whose accounts these are.
    let logins = format!("grep -rl {SECRET} /home /tmp /root /etc /run /var 2>/dev/null; true");
    let logins = place.in_daemons(&logins).await;
    let folder = "/home/agent/.swarm-daemon/chatgpt";
    let ids = [
        place.login(&alex_plan).await,
        place.login(&riley_plan).await,
    ];
    let mut expected = ids.map(|login| format!("{folder}/{login}.json"));
    expected.sort();
    let mut found = logins.clone();
    found.sort();
    assert_eq!(found, expected);
    let modes = format!("stat -c %a {folder} {folder}/*.json");
    assert_eq!(place.in_daemons(&modes).await, ["700\n600", "700\n600"]);
    for sandbox in [&alex_sandbox, &riley_sandbox] {
        let search = format!(
            "grep -rl -e {SECRET} -e {ACCOUNT} /root /tmp /home /etc /workspace /proc/[0-9]*/environ 2>/dev/null; ls -a / /root /home | grep -c swarm-daemon; true"
        );
        let found = docker(&["exec", sandbox, "sh", "-c", &search]).await;
        assert_eq!(found, "0");
    }
    for account in place
        .in_daemons(&format!("grep -rl {ACCOUNT} /home/agent; true"))
        .await
    {
        assert_eq!(account, "");
    }

    // Riley signs out, which ends only that. Alex's agent works all the time.
    let path = format!("/chatgpt-plans/{riley_plan}");
    done(riley.delete(&path).await).await;
    place.names(riley, &[]).await;
    openai.wait_for("open", json!(["alex"])).await;
    let shown = place.stopped(riley, &riley_session).await;
    assert_eq!(shown["needsConnection"], true);
    assert_eq!(openai.seen().await["waiting"], json!(["alex"]));
    openai.ask("release", json!({ "sub": "alex" })).await;
    place
        .hears(alex, &alex_session, "alex heard: wait, From Alex")
        .await;
    let shown = alex.json(&alex_session).await;
    assert_eq!(shown["stoppedBecause"], Value::Null);

    // Each request had the login of the owner of its session.
    let seen = openai.seen().await;
    let asked = seen["requests"].as_array().unwrap().iter();
    let (mut counts, mut goes_on) = ([0, 0], [false, false]);
    for request in asked.filter(|one| one["path"] == "/v1/responses") {
        let body = request["body"].as_str().unwrap();
        let (count, own, other) = match request["sub"].as_str().unwrap() {
            "alex" => (0, "Alex", "Riley"),
            _ => (1, "Riley", "Alex"),
        };
        assert!(body.contains(own) && !body.contains(other), "{body}");
        counts[count] += 1;
        // From the first one on. Those for titles have no tools, and a summary isn't about that.
        let sums_up = body.contains("You MUST summarize the conversation");
        if body.contains("additional_tools") && !sums_up {
            assert!(body.contains("working in OpenCode Swarm"), "{body}");
            goes_on[count] |= body.contains("<conversation-checkpoint>");
        }
    }
    assert_eq!(goes_on, [false, true]);
    assert!(counts[0] >= 3 && counts[1] >= 6, "{counts:?}");
    for (what, text) in place.everywhere().await {
        for secret in [SECRET, ACCOUNT] {
            assert!(!text.contains(secret), "{secret} is in {what}");
        }
    }
}

#[tokio::test]
async fn one_person_has_several_accounts_on_a_host() {
    let place = Place::new().await;
    let riley = &place.home.riley;
    let openai = &place.openai;
    let (private, _) = place.sign_in(riley, "Private", "riley-private").await;
    let (work, finished) = place.sign_in(riley, "Work", "riley-work").await;
    assert_eq!(finished["alike"], json!([]));
    let new = json!({ "machineId": id(&place.home.machine), "name": "work" });
    let taken = riley.post("/chatgpt-plans", new).await;
    let reason = refused(taken, StatusCode::UNPROCESSABLE_ENTITY).await;
    assert!(reason.contains("already"), "{reason}");
    let models = json!([
        { "id": "gpt-6.2-sol", "name": "GPT-6.2 Sol" },
        { "id": "gpt-6.3-astra", "name": "GPT-6.3 Astra" }
    ]);
    let path = format!("/ai-connections/{work}/models");
    assert_eq!(riley.json(&path).await, models);

    // Each session has the account that Riley chose for it, at the same time in one daemon.
    let (one, two) = tokio::join!(
        place.start(riley, &private, "wait, on private things"),
        place.start(riley, &work, "wait, on office things")
    );
    let both = json!(["riley-private", "riley-work"]);
    openai.wait_for("waiting", both).await;
    assert_eq!(place.in_daemons("true").await.len(), 1);
    for sub in ["riley-private", "riley-work"] {
        openai.ask("release", json!({ "sub": sub })).await;
    }
    place
        .hears(riley, &one, "riley-private heard: wait, on private things")
        .await;
    place
        .hears(riley, &two, "riley-work heard: wait, on office things")
        .await;
    for request in openai.seen().await["requests"].as_array().unwrap() {
        let (body, sub) = (request["body"].as_str().unwrap(), &request["sub"]);
        assert!(!body.contains("private things") || sub == "riley-private");
        assert!(!body.contains("office things") || sub == "riley-work");
    }
    // At a limit, not even Riley's own other account can take over.
    openai.limit("riley-private", "late".into()).await;
    place.prompt(riley, &one, "More").await;
    let shown = place.stopped(riley, &one).await;
    assert_eq!(shown["needsConnection"], false);
    let chosen = json!({ "aiConnectionId": work, "model": MODEL });
    let choose = format!("{one}/ai-connection");
    let answer = riley.post(&choose, chosen.clone()).await;
    refused(answer, StatusCode::CONFLICT).await;
    // From a device, people can change the model at any other time.
    let mut by_device = chosen.clone();
    by_device["choices"] = json!(0);
    let answer = riley.by_device(&choose, by_device).await;
    let why = refused(answer, StatusCode::CONFLICT).await;
    assert!(why.contains("has reached a limit"), "{why}");
    assert_eq!(riley.json(&one).await["next"], Value::Null);
    let of_work = place.plan(riley, &work, |_| true).await;
    assert_eq!(of_work["limited"], false);
    openai.limit("riley-private", Value::Null).await;

    // Nobody pays for these by use.
    let counted = format!(
        "SELECT (count(DISTINCT connection_id) = 2 AND bool_and(cost IS NULL AND NOT unpriced
             AND provider = 'chatgpt-plan' AND connection_id IN ('{private}', '{work}')))::text
         FROM usage WHERE input > 0"
    );
    let is_counted = async {
        while place.home.database.text(&counted).await != "true" {
            sleep(Duration::from_millis(200)).await;
        }
    };
    if timeout(Duration::from_secs(20), is_counted).await.is_err() {
        let all = "SELECT json_agg(u)::text FROM usage u";
        panic!("{}", place.home.database.text(all).await);
    }

    // The same account again. OpenAI may say so with the client that it issues.
    let (_, finished) = place.sign_in(riley, "Copy", "riley-work").await;
    assert_eq!(finished["alike"], json!(["Work"]));
    openai.ask("set", json!({ "knowsClients": true })).await;
    let (_, finished) = place.sign_in(riley, "Again", "riley-private").await;
    assert_eq!(finished["same"], "Private");
    assert_eq!(finished["id"], private);
    place.names(riley, &["Copy", "Private", "Work"]).await;
    let renamed = json!({ "name": "Home" });
    let path = format!("/ai-connections/{private}");
    done(riley.patch(&path, renamed).await).await;
    place.names(riley, &["Copy", "Home", "Work"]).await;
    place.prompt(riley, &one, "With the new login").await;
    place
        .hears(riley, &one, "riley-private heard: With the new login")
        .await;

    // Signing out of one leaves the others, also while both agents work.
    let sign_out = async |plan: &str| {
        let path = format!("/chatgpt-plans/{plan}");
        done(riley.delete(&path).await).await;
    };
    let running = place
        .in_daemons("hostname; cat /proc/1/stat | cut -d ' ' -f 22")
        .await;
    place.prompt(riley, &one, "wait, private again").await;
    place.prompt(riley, &two, "wait, office again").await;
    let both = json!(["riley-private", "riley-work"]);
    openai.wait_for("waiting", both).await;
    sign_out(&private).await;
    place.names(riley, &["Copy", "Work"]).await;
    let shown = place.stopped(riley, &one).await;
    assert_eq!(shown["needsConnection"], true);
    let shown = riley.json(&two).await;
    assert_eq!(shown["state"], "working", "{shown}");
    openai.ask("release", json!({ "sub": "riley-work" })).await;
    place
        .hears(riley, &two, "riley-work heard: wait, office again")
        .await;
    let shown = riley.json(&two).await;
    assert_eq!(shown["stoppedBecause"], Value::Null);
    // The daemon with the other logins is still the same one.
    let now = place
        .in_daemons("hostname; cat /proc/1/stat | cut -d ' ' -f 22")
        .await;
    assert_eq!(now, running);
    // That is Riley's own decision, and has nothing to do with a limit.
    done(riley.post(&choose, chosen).await).await;
    place.prompt(riley, &one, "Go on").await;
    place.hears(riley, &one, "riley-work heard: Go on").await;

    // The daemon reaches OpenAI only while there is a login.
    let hosts = ["api.openai.com", "auth.openai.com"];
    for host in hosts {
        assert_eq!(place.in_daemons(&reach(host)).await, ["200"]);
    }
    for host in ["chatgpt.com", "github.com"] {
        assert_eq!(place.in_daemons(&reach(host)).await, ["403"]);
    }
    let copy = riley.json("/chatgpt-plans").await[0]["id"].clone();
    let login = place.login(copy.as_str().unwrap()).await;
    assert_eq!(riley.json("/chatgpt-sign-outs").await, json!([]));
    // Logins go although OpenAI doesn't answer. The daemon notes that until it is saved here.
    let trouble = json!({ "trouble": { "/api/accounts/oauth/revoke": 503 } });
    openai.ask("set", trouble).await;
    sign_out(copy.as_str().unwrap()).await;
    place.names(riley, &["Work"]).await;
    let told = riley.json("/chatgpt-sign-outs").await;
    assert_eq!([&told[0]["id"], &told[0]["name"]], [&*login, "Copy"]);
    let path = format!("/chatgpt-sign-outs/{login}");
    done(riley.delete(&path).await).await;
    let files = "ls /home/agent/.swarm-daemon/chatgpt | sort | tr '\\n' ' '";
    let login = place.login(&work).await;
    let expected = format!("{login}.json host");
    let has_settled = async {
        while place.in_daemons(files).await != [&*expected] {
            sleep(Duration::from_millis(200)).await;
        }
    };
    if timeout(Duration::from_secs(PATIENCE), has_settled)
        .await
        .is_err()
    {
        panic!("{:?}", place.in_daemons(files).await);
    }
    // The last one goes with its daemon. Riley hears that, and nobody else.
    sign_out(&work).await;
    place.names(riley, &[]).await;
    let logins = format!("grep -rl {SECRET} /home/agent; true");
    for found in place.in_daemons(&logins).await {
        assert_eq!(found, "");
    }
    let left = openai.seen().await["open"].take();
    // The first was replaced by the newer login for the same account, see `Login.take`.
    assert_eq!(left, json!(["riley-private", "riley-work", "riley-work"]));
    let told = riley.json("/chatgpt-sign-outs").await;
    assert_eq!(told.as_array().unwrap().len(), 1, "{told}");
    assert_eq!([&told[0]["id"], &told[0]["name"]], [&*login, "Work"]);
    let alex = &place.home.alex;
    assert_eq!(alex.json("/chatgpt-sign-outs").await, json!([]));
    let path = format!("/chatgpt-sign-outs/{login}");
    refused(alex.delete(&path).await, StatusCode::NOT_FOUND).await;
    done(riley.delete(&path).await).await;
    assert_eq!(riley.json("/chatgpt-sign-outs").await, json!([]));
    let closed = async {
        // The daemon may be gone, too.
        while place
            .in_daemons(&reach(hosts[0]))
            .await
            .iter()
            .any(|status| status != "403")
        {
            sleep(Duration::from_millis(200)).await;
        }
    };
    timeout(Duration::from_secs(PATIENCE), closed)
        .await
        .unwrap();
}

/// The same as with any other AI connection.
#[tokio::test]
async fn an_agent_asks_first_stops_and_goes_on_after_a_restart() {
    let place = Place::new().await;
    let riley = &place.home.riley;
    let (plan, _) = place.sign_in(riley, "Mine", "riley").await;
    let command = json!({ "command": "echo penguins > who.txt" });
    let session = place
        .start(riley, &plan, &format!("tool: shell {command}"))
        .await;

    // Nothing runs before Riley allows it.
    let is_question = |entry: &Value| entry["type"] == "asks";
    let entries = place.until(riley, &session, "a question", is_question);
    let entries = entries.await;
    let question = entries.iter().find(|entry| is_question(entry)).unwrap();
    let question = question["id"].as_str().unwrap();
    let shown = riley.json(&session).await;
    let sandbox = format!("/sandboxes/{}", shown["sandboxId"].as_str().unwrap());
    let look = "cat who.txt 2>/dev/null || echo nothing";
    let found = Running::start(riley, &sandbox, look).await;
    assert_eq!(found.output().await.trim(), "nothing");
    let path = format!("{session}/questions/{question}");
    done(riley.post(&path, json!({ "answer": "once" })).await).await;
    place
        .hears(riley, &session, "riley heard: tool: shell")
        .await;
    let found = Running::start(riley, &sandbox, look).await;
    assert_eq!(found.output().await.trim(), "penguins");

    // Riley stops it while OpenAI still thinks.
    let waiting = async |expected: &[&str]| place.openai.wait_for("waiting", json!(expected)).await;
    place.prompt(riley, &session, "wait, then stop").await;
    waiting(&["riley"]).await;
    done(riley.post(&format!("{session}/stop"), json!({})).await).await;
    let idle = |session: &Value| session["state"] == "idle" && session["stopping"] == false;
    riley.wait_within(PATIENCE, &session, idle).await;
    place.openai.ask("release", json!({ "sub": "riley" })).await;
    waiting(&[]).await;

    // Its daemon ends in the middle of the work. Nothing goes on by itself.
    place.prompt(riley, &session, "wait, then break").await;
    waiting(&["riley"]).await;
    let host = format!("label=swarm.host={}", id(&place.home.host));
    let image = "ancestor=node:24-alpine";
    let daemon = docker(&["ps", "-q", "--filter", &host, "--filter", image]).await;
    docker(&["kill", daemon.trim()]).await;
    let shown = place.stopped(riley, &session).await;
    let why = shown["stoppedBecause"].as_str().unwrap();
    assert!(why.contains("Send a prompt"), "{why}");
    place.openai.ask("release", json!({ "sub": "riley" })).await;

    // The next daemon has the login and the conversation, without signing in again.
    place.prompt(riley, &session, "Go on").await;
    place.hears(riley, &session, "riley heard: Go on").await;
    let seen = place.openai.seen().await;
    let last = seen["requests"].as_array().unwrap().iter().rfind(|one| {
        one["path"] == "/v1/responses" && one["body"].as_str().unwrap().contains("Go on")
    });
    assert!(last.unwrap()["body"].as_str().unwrap().contains("penguins"));
    assert_eq!(seen["open"], json!(["riley"]));
}

/// Whether agents ask doesn't depend on what they work with.
#[tokio::test]
async fn an_agent_with_a_chatgpt_plan_works_without_asking_until_that_is_undone() {
    let place = Place::new().await;
    let riley = &place.home.riley;
    let (plan, _) = place.sign_in(riley, "Mine", "riley").await;
    let make = |name: &str| {
        let input = json!({ "command": format!("touch {name}") });
        format!("tool: shell {input}")
    };
    let count = |all: &[Value], kind: &str| all.iter().filter(|one| one["type"] == kind).count();
    let session = place.start(riley, &plan, &make("one")).await;
    let is_question = |entry: &Value| entry["type"] == "asks";
    place
        .until(riley, &session, "a question", is_question)
        .await;
    let shown = riley.json(&session).await;
    let sandbox = format!("/sandboxes/{}", shown["sandboxId"].as_str().unwrap());
    let made = async || place.home.inside(&sandbox, "ls").await;
    assert_eq!(made().await, "");

    // It goes on with what it asked, and then doesn't ask any more.
    riley.lets_it_work(&session, true).await;
    place.hears(riley, &session, "touch one").await;
    assert_eq!(made().await, "one");
    place.prompt(riley, &session, &make("two")).await;
    let entries = place.hears(riley, &session, "touch two").await;
    assert_eq!(made().await, "one\ntwo");
    let counts = ["asks", "settled", "unasked"].map(|kind| count(&entries, kind));
    assert_eq!(counts, [1, 1, 1], "{entries:?}");
    let settled = entries.iter().find(|one| one["type"] == "settled");
    assert_eq!(settled.unwrap()["bySetting"], true);

    riley.lets_it_work(&session, false).await;
    place.prompt(riley, &session, &make("three")).await;
    let first = entries.iter().find(|one| is_question(one)).unwrap();
    let is_new = |entry: &Value| is_question(entry) && entry["id"] != first["id"];
    let question = place.until(riley, &session, "another question", is_new);
    question.await;
    assert_eq!(made().await, "one\ntwo");
}

/// With each renewal, OpenAI ends the login before. So whoever stops the daemon has to wait for the
/// new one.
#[tokio::test]
async fn a_login_survives_a_worker_that_ends_while_it_is_renewed() {
    let mut place = Place::new().await;
    let (plan, _) = place.sign_in(&place.home.riley, "Mine", "riley").await;
    let session = place.start(&place.home.riley, &plan, "Hello").await;
    let riley = &place.home.riley;
    place.hears(riley, &session, "riley heard: Hello").await;
    let renewals = async || {
        let seen = place.openai.seen().await;
        let requests = seen["requests"].as_array().unwrap().iter();
        let bodies = requests.filter_map(|one| one["body"].as_str());
        bodies
            .filter(|body| body.contains("grant_type=refresh_token"))
            .count()
    };
    assert_eq!(renewals().await, 0);

    // OpenAI doesn't take the login any more, so the daemon renews it for the next prompt.
    let late = json!({ "/api/accounts/oauth/token": "late" });
    let refusals = json!([[401, "token_expired"]]);
    let settings = json!({ "trouble": late, "refusals": refusals });
    place.openai.ask("set", settings).await;
    place.prompt(riley, &session, "Go on").await;
    let begins = async {
        while renewals().await == 0 {
            sleep(Duration::from_millis(50)).await;
        }
    };
    timeout(Duration::from_secs(PATIENCE), begins)
        .await
        .unwrap();
    signal(&place.home.worker, "-TERM").await;
    let ended = timeout(Duration::from_secs(40), place.home.worker.wait()).await;
    assert!(ended.expect("it didn't end").unwrap().success());

    // The next prompt needs another renewal, which only works with what the daemon saved.
    let refusals = json!([[401, "token_expired"]]);
    let settings = json!({ "trouble": {}, "refusals": refusals });
    place.openai.ask("set", settings).await;
    (place.home.worker, place.home.worker_files.log) = place.home.worker_files.run_logged();
    let riley = &place.home.riley;
    place.stopped(riley, &session).await;
    place.prompt(riley, &session, "Are you there?").await;
    place
        .hears(riley, &session, "riley heard: Are you there?")
        .await;
    assert_eq!(renewals().await, 2);
    assert_eq!(place.openai.seen().await["open"], json!(["riley"]));
}

/// Both accounts are in the same daemon, and agents can name any model for a subagent.
#[tokio::test]
async fn an_agent_never_gets_to_another_account() {
    let place = Place::new().await;
    let riley = &place.home.riley;
    let (private, _) = place.sign_in(riley, "Private", "riley-private").await;
    let (work, _) = place.sign_in(riley, "Work", "riley-work").await;
    let subagent = |login: &str, model: &str, prompt: &str| {
        let input = json!({
            "agent": "general", "description": "Helps",
            "model": format!("ai-{login}/{model}"), "prompt": prompt
        });
        format!("tool: subagent {input}")
    };
    let asked = async |sub: &str| {
        let seen = place.openai.seen().await["requests"].take();
        let all = seen.as_array().unwrap().clone().into_iter();
        let all = all.filter(|one| one["path"] == "/v1/responses" && one["sub"] == sub);
        all.map(|one| one["body"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    let logins = [place.login(&private).await, place.login(&work).await];
    let session = place
        .start(riley, &work, &subagent(&logins[0], MODEL, "Not for you"))
        .await;
    place.hears(riley, &session, "its own AI connection").await;
    let prompt = subagent(&logins[1], "gpt-6.3-astra", "For you too");
    place.prompt(riley, &session, &prompt).await;
    let helped = |body: &String| {
        let body: Value = serde_json::from_str(body).unwrap();
        body["model"] == "gpt-6.3-astra" && body.to_string().contains("For you too")
    };
    let has_helped = async {
        while !asked("riley-work").await.iter().any(helped) {
            sleep(Duration::from_millis(100)).await;
        }
    };
    let has_helped = timeout(Duration::from_secs(PATIENCE), has_helped).await;
    assert!(has_helped.is_ok(), "{:?}", asked("riley-work").await);
    // Not even a title.
    assert_eq!(asked("riley-private").await, [""; 0]);

    // Also the other way around, while the first one goes on.
    let other = place
        .start(
            riley,
            &private,
            &subagent(&logins[1], MODEL, "Neither for you"),
        )
        .await;
    place.hears(riley, &other, "its own AI connection").await;
    for body in asked("riley-work").await {
        assert!(!body.contains("Neither for you"), "{body}");
    }
}

#[tokio::test]
async fn signing_in_can_fail_and_start_again() {
    let place = Place::new().await;
    let Home { alex, riley, .. } = &place.home;
    let plan = place.add(riley, "Mine").await;
    let path = format!("/chatgpt-plans/{plan}");
    let low = json!({ "port": 80 });
    let answer = riley.post(&format!("{path}/link"), low).await;
    refused(answer, StatusCode::UNPROCESSABLE_ENTITY).await;
    let shown = place.plan(riley, &plan, |_| true).await;
    // That Riley isn't signed in yet is no problem.
    assert_eq!(shown["problem"], Value::Null);
    assert_eq!(shown["login"], false);
    assert_eq!(shown["usable"], false);
    let early = riley
        .post("/sessions", place.new_session(&plan, "Hello"))
        .await;
    let reason = refused(early, StatusCode::CONFLICT).await;
    assert!(reason.contains("aren't signed in"), "{reason}");

    let fails = async |address: &str, expected: &str| {
        let answer = place.finish(riley, &plan, address).await;
        let reason = refused(answer, StatusCode::CONFLICT).await;
        assert!(reason.contains(expected), "{reason}");
    };
    let link = place.link(riley, &plan).await;
    fails(&link, "That's OpenAI's page").await;
    let declined = place.agree(&link, "riley", json!({ "declines": true }));
    fails(&declined.await, "didn't allow this").await;
    // Only the last try of the same daemon counts, once, and in time.
    let link = place.link(riley, &plan).await;
    let address = place.agree(&link, "riley", json!({})).await;
    for daemon in docker(&[
        "ps",
        "-q",
        "--filter",
        &format!("label=swarm.host={}", id(&place.home.host)),
    ])
    .await
    .lines()
    {
        docker(&["kill", daemon]).await;
    }
    // The daemon that started since then only knows its own links, so Riley needs a new one.
    fails(&address, "Open OpenAI's page again").await;
    let link = place.link(riley, &plan).await;
    let declined = place.agree(&link, "riley", json!({ "declines": true }));
    fails(&declined.await, "didn't allow this").await;
    let late = "UPDATE plan_logins SET signing_in_until = now() - interval '1 second'";
    place.home.database.run(late).await;
    let answer = riley.post(&format!("{path}/link"), json!({})).await;
    let reason = refused(answer, StatusCode::CONFLICT).await;
    assert!(reason.contains("isn't open any more"), "{reason}");
    let shown = place.plan(riley, &plan, |_| true).await;
    assert_eq!(shown["canSignIn"], false);

    let machine = json!({ "machineId": id(&place.home.machine) });
    done(riley.post(&format!("{path}/start"), machine).await).await;
    place
        .plan(riley, &plan, |plan| plan["canSignIn"] == true)
        .await;
    // Without a program that waits for the answer, any port will do. The daemon may only just start again.
    let link = async {
        loop {
            let answer = riley.post(&format!("{path}/link"), json!({})).await;
            if answer.status() != StatusCode::CONFLICT {
                return done(answer).await;
            }
            let reason = refused(answer, StatusCode::CONFLICT).await;
            assert!(reason.contains("Wait a moment"), "{reason}");
            sleep(Duration::from_millis(200)).await;
        }
    };
    let link = timeout(Duration::from_secs(PATIENCE), link).await.unwrap();
    let link = link["address"].as_str().unwrap();
    let address = place.agree(link, "riley", json!({})).await;
    done(place.finish(riley, &plan, &address).await).await;
    place
        .plan(riley, &plan, |plan| plan["usable"] == true)
        .await;
    fails(&address, "already signed in").await;
    assert_eq!(place.plan(riley, &plan, |_| true).await["login"], true);
    let session = place.start(riley, &plan, "Hello").await;
    place.hears(riley, &session, "riley heard: Hello").await;

    // Whoever loses their last machine on a host is signed out there.
    let person = person(alex, "riley").await;
    set_access(alex, &place.home.settings, &person, false).await;
    place.names(riley, &[]).await;
    place.openai.wait_for("open", json!([])).await;
    let new = json!({ "machineId": id(&place.home.machine), "name": "Mine" });
    let answer = riley.post("/chatgpt-plans", new).await;
    refused(answer, StatusCode::NOT_FOUND).await;
}

/// Only the daemons have the logins, so those go on while the server goes back.
#[tokio::test]
async fn a_restore_keeps_newer_logins_and_ends_those_without_an_account() {
    let mut place = Place::new().await;
    let riley = &place.home.riley;
    // OpenAI replaces this login with each use, also after the backup.
    place.openai.ask("set", json!({ "lifetime": 60 })).await;
    let (kept, _) = place.sign_in(riley, "Kept", "riley-kept").await;
    place.openai.ask("set", json!({ "lifetime": 3600 })).await;
    let (left, _) = place.sign_in(riley, "Left", "riley-left").await;
    let session = place.start(riley, &kept, "Before").await;
    place
        .hears(riley, &session, "riley-kept heard: Before")
        .await;
    place.home.server.process.kill().await.unwrap();
    let backup = place.home.database.back_up().await;
    place.home.start_server_again().await;

    let Home {
        alex, riley, host, ..
    } = &place.home;
    alex.wait_until_online(host, true).await;
    place.prompt(riley, &session, "Since the backup").await;
    place
        .hears(riley, &session, "riley-kept heard: Since the backup")
        .await;
    done(riley.delete(&format!("/chatgpt-plans/{left}")).await).await;
    place.names(riley, &["Kept"]).await;
    place.sign_in(riley, "Newer", "riley-newer").await;
    // Not even the daemon of this one is in the backup.
    place.sign_in(alex, "Mine", "alex").await;
    let all = json!(["alex", "riley-kept", "riley-newer"]);
    place.openai.wait_for("open", all.clone()).await;

    place.home.server.process.kill().await.unwrap();
    place.home.database.restore(backup).await;
    place.home.start_server_again().await;
    let Home {
        alex, riley, host, ..
    } = &place.home;
    done(alex.sign_in("alex", PASSWORD).await).await;
    alex.wait_until_online(host, true).await;
    // It may be the wrong backup.
    sleep(Duration::from_secs(5)).await;
    assert_eq!(place.openai.seen().await["open"], all);

    // Nobody has to start anything for this.
    place.home.open().await;
    place.openai.wait_for("open", json!(["riley-kept"])).await;
    place.names(riley, &["Kept", "Left"]).await;
    place.names(alex, &[]).await;
    let shown = place
        .plan(riley, &left, |plan| plan["signedIn"] == false)
        .await;
    let problem = shown["problem"].as_str().unwrap();
    let expected = "You aren't signed in to your ChatGPT account \"Left\" on this machine.";
    assert!(problem.starts_with(expected), "{problem}");
    place
        .plan(riley, &kept, |plan| plan["usable"] == true)
        .await;
    place.prompt(riley, &session, "After the restore").await;
    place
        .hears(riley, &session, "riley-kept heard: After the restore")
        .await;
    for person in [alex, riley] {
        assert_eq!(person.json("/chatgpt-sign-outs").await, json!([]));
    }

    // Its owner also hears of one that OpenAI doesn't end, although nobody knows its name.
    let (lost, _) = place.sign_in(riley, "Lost", "riley-lost").await;
    // Riley was told about this one before the backup, but its daemon still has it.
    let (told, _) = place.sign_in(riley, "Told", "riley-told").await;
    let trouble = json!({ "trouble": { "/api/accounts/oauth/revoke": 503 } });
    place.openai.ask("set", trouble).await;
    place.home.server.process.kill().await.unwrap();
    // What the daemon calls them.
    let (kept, lost) = (place.login(&kept).await, place.login(&lost).await);
    let told = place.login(&told).await;
    let forget = format!(
        "INSERT INTO unconfirmed_sign_outs (id, owner_id, name)
             SELECT l.id, owner_id, name FROM ai_connections c JOIN plan_logins l ON plan_id = c.id
             WHERE l.id = '{told}';
         UPDATE agents SET logins_unchecked = true
             WHERE id = (SELECT agent_id FROM plan_logins WHERE id = '{told}');
         DELETE FROM plan_logins WHERE id IN ('{lost}', '{told}')"
    );
    place.home.database.run(&forget).await;
    place.home.start_server_again().await;
    let riley = &place.home.riley;
    let both = |all: &Value| all.as_array().is_some_and(|all| all.len() == 2);
    let shown = riley
        .wait_within(PATIENCE, "/chatgpt-sign-outs", both)
        .await;
    assert_eq!([&shown[0]["id"], &shown[0]["name"]], [&*told, "Told"]);
    assert_eq!(shown[1]["id"], *lost);
    // Both ended at the same time, so either can be the one with a number.
    let name = shown[1]["name"].as_str().unwrap();
    assert!(name.starts_with("From before the restore"), "{name}");
    place.names(riley, &["Kept", "Left"]).await;
    // Riley can still work with the daemon, which also keeps it running here.
    place.prompt(riley, &session, "wait, after all that").await;
    place
        .openai
        .wait_for("waiting", json!(["riley-kept"]))
        .await;
    // Only Riley's, because Alex's may be stopping right now.
    let agent = format!("SELECT agent_id::text FROM plan_logins WHERE id = '{kept}'");
    let agent = place.home.database.text(&agent).await;
    let daemon = docker(&[
        "ps",
        "-q",
        "--filter",
        &format!("label=swarm.sandbox={agent}"),
    ])
    .await;
    // It only forgets the logins after the reminders are saved.
    let gone = async {
        loop {
            let files = ["exec", &daemon, "ls", "/home/agent/.swarm-daemon/chatgpt"];
            let files = docker(&files).await;
            assert!(files.contains(&kept), "{files}");
            if !files.contains(&lost) && !files.contains(&told) {
                break;
            }
            sleep(Duration::from_millis(200)).await;
        }
    };
    let gone = timeout(Duration::from_secs(PATIENCE), gone).await;
    assert!(gone.is_ok(), "the daemon still has them");
}
