//! People's own Claude plans: the real server, worker, agent daemon and Docker, and
//! Anthropic's real package. Only the program of Claude Code is ours. The worker gets it in
//! the same way as the real one, and what it does is in `agent/tests/claude.mjs`.

#[path = "claude_plans/bots.rs"]
mod bots;
#[path = "claude_plans/computers.rs"]
mod computers;
mod support;
#[path = "claude_plans/together.rs"]
mod together;

use std::{
    cell::Cell,
    convert::Infallible,
    process::Stdio,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};

use axum::{
    Json, Router,
    body::Body,
    extract::State,
    http::header,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use base64::{Engine, prelude::BASE64_STANDARD};
use futures_util::{StreamExt, stream::iter};
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use support::{
    BEFORE_LOGINS,
    browser::{
        Browser, PASSWORD, audit, choice, create_link, done, person, refused, sent_file, set_access,
    },
    home::{COUNTS, Home, docker, id},
    terminals::{Page, show, size},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    process::{Child, Command},
    sync::watch,
    task::JoinSet,
    time::{Duration, sleep, timeout},
};

const CLAUDE: &str = include_str!("../../../agent/tests/claude.mjs");
/// The middle of the stand-in's login, so that this also finds parts of it.
const LOGIN: &str = "stand-in-login";
/// OpenCode and the slow start of a daemon on a busy computer.
const PATIENCE: u64 = 90;

/// Another AI service, which says the same to everyone, or uses a tool or thinks what a prompt
/// names.
async fn answer(
    State(download): State<Arc<Download>>,
    Json(question): Json<Value>,
) -> impl IntoResponse {
    assert!(!question.to_string().contains(LOGIN));
    if question["tools"].is_array() {
        download.asked.lock().unwrap().push(question.clone());
    }
    let chunk = |delta: Value, finish: Value| {
        let choice = json!({ "index": 0, "delta": delta, "finish_reason": finish });
        let chunk = json!({
            "id": "x", "created": 1, "model": "test", "object": "chat.completion.chunk",
            "choices": [choice]
        });
        format!("data: {chunk}\n\n")
    };
    let last = question["messages"].as_array().unwrap().last().unwrap();
    let text = match &last["content"] {
        Value::String(text) => text,
        parts => parts[0]["text"].as_str().unwrap_or_default(),
    };
    let tool = text
        .strip_prefix("TOOL ")
        .filter(|_| last["role"] == "user");
    let (said, finish) = if let Some((name, input)) = tool.and_then(|tool| tool.split_once(' ')) {
        let function = json!({ "name": name, "arguments": input });
        let call = json!({ "index": 0, "id": "call", "type": "function", "function": function });
        (json!({ "tool_calls": [call] }), "tool_calls")
    } else if let Some(thought) = text.strip_prefix("THINK ") {
        let said = json!({ "reasoning_content": thought, "content": "Thought about it" });
        (said, "stop")
    } else {
        (json!({ "content": "Not Claude" }), "stop")
    };
    let said = chunk(said, Value::Null);
    let body = said + &chunk(json!({}), finish.into()) + "data: [DONE]\n\n";
    ([("content-type", "text/event-stream")], body)
}

/// Where hosts get Claude Code, and what arrived at the other AI service.
#[derive(Default)]
struct Download {
    /// Everything but titles and summaries.
    asked: Mutex<Vec<Value>>,
    /// How often one of them asked for it.
    fetched: AtomicUsize,
    broken: AtomicBool,
    /// Only half of it arrives until this is over.
    held: watch::Sender<bool>,
}

impl Download {
    fn count(&self) -> usize {
        self.fetched.load(Ordering::Relaxed)
    }
}

async fn program(State(download): State<Arc<Download>>) -> Response {
    download.fetched.fetch_add(1, Ordering::Relaxed);
    if download.broken.load(Ordering::Relaxed) {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    let (start, end) = CLAUDE.as_bytes().split_at(CLAUDE.len() / 2);
    let parts = iter([(false, start), (true, end)]).then(move |(waits, part)| {
        let mut held = download.held.subscribe();
        async move {
            if waits {
                let _ = held.wait_for(|held| !held).await;
            }
            Ok::<_, Infallible>(part)
        }
    });
    let length = [(header::CONTENT_LENGTH, CLAUDE.len())];
    (length, Body::from_stream(parts)).into_response()
}

/// Riley's machine, on a host that doesn't have Claude Code yet.
struct Place {
    home: Home,
    download: Arc<Download>,
    /// Whose daemon this looks at.
    riley: String,
    _service: JoinSet<()>,
}

impl Place {
    async fn new() -> Self {
        Self::with(&[]).await
    }

    /// With more settings for the server.
    async fn with(server: &[(&str, &str)]) -> Self {
        let download = Arc::<Download>::default();
        let app = Router::new()
            .route("/v1/chat/completions", post(answer))
            .route("/claude", get(program))
            .with_state(download.clone());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let mut service = JoinSet::new();
        service.spawn(async { axum::serve(listener, app).await.unwrap() });
        // Nothing here ever connects to Anthropic.
        let names = [
            "model.test",
            "api.anthropic.com",
            "platform.claude.com",
            "claude.ai",
        ];
        let names = names.map(|name| format!("{name}={address}")).join(",");
        let sum = Sha256::digest(CLAUDE);
        let sum: String = sum.iter().map(|byte| format!("{byte:02x}")).collect();
        let settings = [
            ("SWARM_TEST_SERVICE", names.as_str()),
            (
                "SWARM_TEST_CLAUDE",
                &format!("http://{address}/claude {sum}"),
            ),
        ];
        let home = Home::with_both(&settings, server).await;
        home.use_image("alpine:3.20").await;
        let riley = person(&home.alex, "riley").await;
        Self {
            home,
            download,
            riley: id(&riley).into(),
            _service: service,
        }
    }

    /// With Riley signed in.
    async fn signed_in() -> (Self, String) {
        let place = Self::new().await;
        let plan = place.sign_in("login").await;
        (place, plan)
    }

    async fn begin_sign_in(&self) -> reqwest::Response {
        self.begin_sign_in_of(&self.home.riley).await
    }

    async fn begin_sign_in_of(&self, person: &Browser) -> reqwest::Response {
        self.begin_sign_in_to(person, "Your Claude plan").await
    }

    /// Adds a plan, or signs in again to the one with this name.
    async fn begin_sign_in_to(&self, person: &Browser, name: &str) -> reqwest::Response {
        let mut new = json!({ "machineId": id(&self.home.machine) });
        let plans = person.json("/claude-plans").await;
        let mut plans = plans.as_array().unwrap().iter();
        if let Some(plan) = plans.find(|plan| plan["name"] == name) {
            let again = format!("/claude-plans/{}/start", plan["id"].as_str().unwrap());
            return person.post(&again, new).await;
        }
        new["name"] = json!(name);
        person.post("/claude-plans", new).await
    }

    /// As the page does, up to where Claude Code asks for the code. Returns the way to it.
    async fn open_sign_in(&self, by: &Browser, account: &str) -> (String, Page) {
        self.open_sign_in_to(by, "Your Claude plan", account).await
    }

    async fn open_sign_in_to(&self, by: &Browser, name: &str, account: &str) -> (String, Page) {
        done(self.begin_sign_in_to(by, name).await).await;
        let find = |all: &Value| {
            let mut all = all.as_array().unwrap().iter();
            all.find(|plan| plan["name"] == name).cloned()
        };
        let ready = |all: &Value| find(all).is_some_and(|plan| plan["canSignIn"] == true);
        let plan = find(&by.wait_within(PATIENCE, "/claude-plans", ready).await).unwrap();
        let sign_in = format!("/claude-plans/{}/sign-in", plan["id"].as_str().unwrap());
        let new = json!({ "account": account, "size": size() });
        done(by.post(&sign_in, new).await).await;
        let mut page = Page::open(by, &sign_in, show("page")).await;
        page.until(by, "prompted > ").await;
        (sign_in, page)
    }

    /// What Riley's daemon calls its login of a plan.
    async fn login(&self, plan: &str) -> String {
        self.home.database.login(plan).await
    }

    /// Where that has what Claude Code writes about it.
    async fn config(&self, plan: &str) -> String {
        let login = self.login(plan).await;
        format!("/home/agent/.swarm-daemon/claude-plans/{login}/config")
    }

    /// Without its questions, because that needs a terminal. Returns the ID of the plan.
    async fn sign_in(&self, arguments: &str) -> String {
        done(self.begin_sign_in().await).await;
        let plan = self.plan(|plan| plan["canSignIn"] == true).await;
        let plan = plan["id"].as_str().unwrap();
        let login = self.login(plan).await;
        let command = format!("node ~/.swarm-daemon.mjs claude-plan {login} auth {arguments}");
        self.daemon_says(&command, "Signed in.").await;
        plan.into()
    }

    /// Signs in with an account that pays for each use, as versions did that let this replace a
    /// login. Returns the ID of the plan.
    async fn sign_in_with_old_key(&self) -> String {
        done(self.begin_sign_in().await).await;
        let plan = self.plan(|plan| plan["canSignIn"] == true).await;
        let plan = plan["id"].as_str().unwrap();
        self.by_claude_code(plan, "login --console", "Signed in.")
            .await;
        plan.into()
    }

    /// Runs Claude Code right in the folder of a plan, and has the daemon look again.
    async fn by_claude_code(&self, plan: &str, arguments: &str, expected: &str) {
        let login = self.login(plan).await;
        let command = format!(
            "own=~/.swarm-daemon/claude-plans/{login} && cd $own &&
             mkdir -p config home tmp work && touch signed-out && cd work &&
             CLAUDE_CONFIG_DIR=$own/config HOME=$own/home TMPDIR=$own/tmp \
                 ~/.swarm-claude/claude auth {arguments} && touch $own/signed-out"
        );
        self.daemon_says(&command, expected).await;
    }

    /// Signs in to a plan as the version before folders of their own left it. Returns its ID.
    async fn sign_in_from_before(&self) -> String {
        done(self.begin_sign_in().await).await;
        let change = "UPDATE plan_logins SET own_folder = false";
        self.home.database.run(change).await;
        // The daemon hears of it once anyone starts again.
        self.sign_in_as("Your Claude plan", "alex").await
    }

    /// Signs in to a plan with the account of this person at Anthropic, as the page does. Returns
    /// the ID of the plan.
    async fn sign_in_as(&self, name: &str, account: &str) -> String {
        let riley = &self.home.riley;
        let (sign_in, mut page) = self.open_sign_in_to(riley, name, "plan").await;
        page.type_in(riley, &format!("right-{account}\r")).await;
        assert_eq!(page.end().await, Some(json!({ "exit": 0 })));
        let plan = sign_in.split('/').nth(2).unwrap();
        self.plan_with(plan, |plan| plan["usable"] == true).await;
        plan.into()
    }

    /// Waits until one of several plans of Riley's looks as expected.
    async fn plan_with(&self, id: &str, expected: impl Fn(&Value) -> bool) -> Value {
        let find = |all: &Value| {
            let mut all = all.as_array().unwrap().iter();
            all.find(|plan| plan["id"] == id).cloned()
        };
        let riley = &self.home.riley;
        let expected = |all: &Value| find(all).is_some_and(|plan| expected(&plan));
        find(&riley.wait_within(PATIENCE, "/claude-plans", expected).await).unwrap()
    }

    /// Waits until the only plan of Riley's looks as expected.
    async fn plan(&self, expected: impl Fn(&Value) -> bool) -> Value {
        let expected = |all: &Value| all.get(0).is_some_and(&expected);
        let riley = &self.home.riley;
        riley.wait_within(PATIENCE, "/claude-plans", expected).await[0].clone()
    }

    async fn start(&self, connection: &str, prompt: &str) -> String {
        self.plan(|plan| plan["signedIn"] == true).await;
        self.start_with(connection, prompt).await
    }

    async fn start_with(&self, connection: &str, prompt: &str) -> String {
        let new = self.new_session(connection, prompt);
        let added = done(self.home.riley.post("/sessions", new).await).await;
        format!("/sessions/{}", added["id"].as_str().unwrap())
    }

    fn new_session(&self, connection: &str, prompt: &str) -> Value {
        json!({
            "machineId": id(&self.home.machine), "aiConnectionId": connection,
            "model": "opus", "text": prompt
        })
    }

    async fn prompt(&self, session: &str, text: &str) {
        let path = format!("{session}/prompts");
        done(self.home.riley.post(&path, json!({ "text": text })).await).await;
    }

    /// Another AI connection of Riley's, with a key.
    async fn connect(&self) -> String {
        self.connect_as("Work").await
    }

    async fn connect_as(&self, name: &str) -> String {
        let new = json!({
            "name": name, "provider": "compatible", "address": "https://model.test/v1", "key": "sk-other-key"
        });
        let added = done(self.home.riley.post("/ai-connections", new).await).await;
        let change =
            "UPDATE ai_connections SET address = 'http://model.test/v1' WHERE address IS NOT NULL";
        self.home.database.run(change).await;
        added["id"].as_str().unwrap().into()
    }

    /// Runs a script in Riley's agent daemon, once that is there.
    async fn in_daemon(&self, script: &str) -> String {
        let daemon = self.daemon().await;
        docker(&["exec", &daemon, "sh", "-c", script]).await
    }

    /// Runs a script in Riley's agent daemon as soon as it gets a line, and not at all without one.
    async fn ready_in_daemon(&self, script: &str) -> Child {
        let daemon = self.daemon().await;
        let script = format!("echo ready; read go && {script}");
        let mut run = Command::new("docker")
            .args(["exec", "-i", &daemon, "sh", "-c", &script])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let mut ready = [0; 6];
        let said = run.stdout.as_mut().unwrap().read_exact(&mut ready);
        timeout(Duration::from_secs(PATIENCE), said)
            .await
            .unwrap()
            .unwrap();
        run
    }

    async fn daemon(&self) -> String {
        let host = format!("label=swarm.host={}", id(&self.home.host));
        let owner = format!("label=swarm.owner={}", self.riley);
        let image = "ancestor=node:24-alpine";
        let filters = ["--filter", &host, "--filter", &owner, "--filter", image];
        let found = async {
            loop {
                let found = docker(&[&["ps", "-q"], &filters[..]].concat()).await;
                if !found.is_empty() {
                    return found;
                }
                sleep(Duration::from_millis(200)).await;
            }
        };
        timeout(Duration::from_secs(PATIENCE), found).await.unwrap()
    }

    /// What the daemon has on disk, also while it doesn't run.
    async fn files(&self) -> String {
        let list = format!(
            "for one in $(docker ps -aq --filter label=swarm.host={} --filter ancestor=node:24-alpine); do
                 docker cp $one:/home/agent/.swarm-daemon - | tar -t
             done",
            id(&self.home.host)
        );
        let run = Command::new("sh").args(["-c", &list]).output().await;
        String::from_utf8(run.unwrap().stdout).unwrap()
    }

    /// Waits until a script in the daemon prints this.
    async fn daemon_says(&self, script: &str, expected: &str) {
        let mut last = String::new();
        let says = async {
            loop {
                // It may only just stop or start.
                let daemon = self.daemon().await;
                let run = Command::new("docker")
                    .args(["exec", &daemon, "sh", "-c", script])
                    .output()
                    .await
                    .unwrap();
                last = String::from_utf8_lossy(&run.stdout).trim().into();
                if last == expected {
                    return;
                }
                sleep(Duration::from_millis(300)).await;
            }
        };
        let said = timeout(Duration::from_secs(PATIENCE), says).await;
        assert!(said.is_ok(), "{script} says {last} instead of {expected}");
    }

    /// Reads all entries of a session, once there are enough.
    async fn until(&self, session: &str, enough: impl Fn(&[Value]) -> bool) -> Vec<Value> {
        let path = format!("{session}/entries");
        let mut answer = self.home.riley.get(&path).await;
        let mut text = Vec::new();
        let read = async {
            loop {
                text.extend(answer.chunk().await.unwrap().expect("it ended early"));
                let lines = String::from_utf8_lossy(&text).into_owned();
                let whole = lines.rsplit_once('\n').map_or("", |(whole, _)| whole);
                let entries = whole.lines().map(serde_json::from_str);
                let entries: Vec<Value> = entries.map(Result::unwrap).collect();
                if enough(&entries) {
                    return entries;
                }
            }
        };
        let read = timeout(Duration::from_secs(PATIENCE), read).await;
        match read {
            Ok(entries) => entries,
            Err(_) => panic!(
                "{}\n{}",
                self.home.riley.json(session).await,
                String::from_utf8_lossy(&text)
            ),
        }
    }

    /// What the agent said last, after this many turns.
    async fn said(&self, session: &str, turns: usize) -> String {
        let entries = self
            .until(session, |all| of(all, "ended").len() >= turns)
            .await;
        let last = entries.iter().rfind(|entry| entry["type"] == "text");
        last.map_or("nothing", |last| last["text"].as_str().unwrap())
            .into()
    }

    /// Waits until the agent says something with this in it, and returns all of that.
    async fn hears(&self, session: &str, expected: &str) -> String {
        let is = |entry: &&Value| {
            entry["type"] == "text" && entry["text"].as_str().unwrap().contains(expected)
        };
        let entries = self
            .until(session, |all| all.iter().rfind(is).is_some())
            .await;
        entries.iter().rfind(is).unwrap()["text"]
            .as_str()
            .unwrap()
            .into()
    }

    /// Allows what the agent asks for next.
    async fn allow_question(&self, session: &str, count: usize) {
        let entries = self
            .until(session, |all| of(all, "asks").len() >= count)
            .await;
        let question = of(&entries, "asks")[count - 1]["id"].as_str().unwrap();
        let path = format!("{session}/questions/{question}");
        done(
            self.home
                .riley
                .post(&path, json!({ "answer": "once" }))
                .await,
        )
        .await;
    }

    /// What a session says once its agent can't go on.
    async fn stopped_because(&self, session: &str) -> String {
        let stopped = |session: &Value| {
            session["state"] == "idle"
                && session["stopping"] == false
                && session["stoppedBecause"].is_string()
        };
        let shown = self
            .home
            .riley
            .wait_within(PATIENCE, session, stopped)
            .await;
        shown["stoppedBecause"].as_str().unwrap().into()
    }

    /// Has only sessions keep the daemon, as if signing in was long ago.
    async fn stop_signing_in(&self) {
        let change = "UPDATE plan_logins SET signing_in_until = NULL";
        self.home.database.run(change).await;
    }

    /// Deletes the last session, and waits until the daemon has done the same.
    async fn delete_last(&self, session: &str) {
        done(self.home.riley.delete(session).await).await;
        let left = "SELECT count(*)::text FROM deleted_sessions";
        let forgotten = async {
            while self.home.database.text(left).await != "0" {
                sleep(Duration::from_millis(200)).await;
            }
        };
        timeout(Duration::from_secs(PATIENCE), forgotten)
            .await
            .unwrap();
    }

    async fn choose(&self, session: &str, connection: &str) -> reqwest::Response {
        let chosen = json!({ "aiConnectionId": connection, "model": "opus" });
        let path = format!("{session}/ai-connection");
        self.home.riley.post(&path, chosen).await
    }
}

fn of<'a>(entries: &'a [Value], kind: &str) -> Vec<&'a Value> {
    let entries = entries.iter();
    entries.filter(|entry| entry["type"] == kind).collect()
}

/// Whether agents ask doesn't depend on what they work with.
#[tokio::test]
async fn an_agent_with_a_claude_plan_works_without_asking_until_that_is_undone() {
    let (place, plan) = Place::signed_in().await;
    let riley = &place.home.riley;
    let make = |name: &str| {
        let input = json!({ "command": format!("touch {name}") });
        format!("claude: TOOL shell {input}")
    };
    let session = place.start(&plan, &make("one")).await;
    let asked = |count: usize| move |all: &[Value]| of(all, "asks").len() == count;
    place.until(&session, asked(1)).await;
    let shown = riley.json(&session).await;
    let sandbox = format!("/sandboxes/{}", shown["sandboxId"].as_str().unwrap());
    let made = async || place.home.inside(&sandbox, "ls").await;
    assert_eq!(made().await, "");

    // It goes on with what it asked, and then doesn't ask any more. Its subagents don't either.
    riley.lets_it_work(&session, true).await;
    place.said(&session, 1).await;
    assert_eq!(made().await, "one");
    place.prompt(&session, &make("two")).await;
    place.said(&session, 2).await;
    assert_eq!(made().await, "one\ntwo");
    let subagent = json!({
        "agent": "general", "description": "Helps", "prompt": make("three")
    });
    let subagent = format!("claude: TOOL subagent {subagent}");
    place.prompt(&session, &subagent).await;
    place.hears(&session, "</background-result>").await;
    assert_eq!(made().await, "one\nthree\ntwo");
    let entries = place.until(&session, |all| of(all, "unasked").len() == 2);
    let entries = entries.await;
    assert_eq!(of(&entries, "asks").len(), 1, "{entries:?}");
    assert_eq!(of(&entries, "settled")[0]["bySetting"], true);
    let by = of(&entries, "unasked").into_iter();
    let by: Vec<_> = by.map(|one| one["subagent"] == true).collect();
    assert_eq!(by, [false, true]);

    riley.lets_it_work(&session, false).await;
    place.prompt(&session, &make("four")).await;
    place.until(&session, asked(2)).await;
    assert_eq!(made().await, "one\nthree\ntwo");
}

/// How many Claude Codes work on a conversation in the daemon.
const RUNNING: &str = "ps -o args | grep -c '[.]swarm-claude/claude.*--session-id\\|[.]swarm-claude/claude.*--resume'; true";
/// How many copies of conversations Claude Code has.
const COPIES: &str =
    "find ~/.swarm-daemon/claude-plans/*/config/projects -name '*.jsonl' 2>/dev/null | wc -l";

#[tokio::test]
async fn an_agent_uses_its_owners_claude_plan() {
    let place = Place::new().await;
    let Home { alex, riley, .. } = &place.home;
    let plan = place.sign_in("login").await;
    let shown = place.plan(|plan| plan["signedIn"] == true).await;
    assert_eq!(shown["problem"], Value::Null);
    assert_eq!(shown["machines"][0]["name"], "Linux containers");
    assert_eq!(place.download.count(), 1);
    let models = format!("/ai-connections/{plan}/models");
    let expected = json!([{ "id": "opus", "name": "Opus" }, { "id": "sonnet", "name": "Sonnet" }]);
    assert_eq!(riley.json(&models).await, expected);
    // It isn't one with a key.
    assert_eq!(riley.json("/ai-connections").await, json!([]));
    let one = format!("/ai-connections/{plan}");
    for answer in [
        riley.delete(&one).await,
        riley.post(&format!("{one}/check"), json!({})).await,
        // Nobody else can tell that it exists, not even an administrator.
        alex.get(&models).await,
        alex.delete(&format!("/claude-plans/{plan}")).await,
    ] {
        refused(answer, StatusCode::NOT_FOUND).await;
    }
    assert_eq!(alex.json("/claude-plans").await, json!([]));
    let alex_person = person(alex, "alex").await;
    set_access(alex, &place.home.settings, &alex_person, true).await;
    let stolen = alex
        .post("/sessions", place.new_session(&plan, "Hello"))
        .await;
    refused(stolen, StatusCode::NOT_FOUND).await;

    let session = place.start(&plan, "Remember the penguins").await;
    let said = place.said(&session, 1).await;
    assert_eq!(said, "Claude opus heard: Remember the penguins");
    // Its tools are OpenCode's. They ask first, and work in the sandbox.
    let write = json!({ "command": "echo penguins > here.txt; hostname" });
    place
        .prompt(&session, &format!("claude: TOOL shell {write}"))
        .await;
    place.allow_question(&session, 1).await;
    let said = place.said(&session, 2).await;
    let shown = riley.json(&session).await;
    let sandbox = format!("/sandboxes/{}", shown["sandboxId"].as_str().unwrap());
    let name = place.home.inside(&sandbox, "hostname").await;
    assert!(said.contains(&name), "{said} instead of {name}");
    let found = place.home.inside(&sandbox, "cat here.txt").await;
    assert_eq!(found, "penguins");
    // So do those of its subagents.
    let steps = json!({ "command": "echo helped > helped.txt" });
    let subagent = json!({
        "agent": "general", "description": "Helps", "prompt": format!("claude: TOOL shell {steps}")
    });
    place
        .prompt(&session, &format!("claude: TOOL subagent {subagent}"))
        .await;
    place.allow_question(&session, 2).await;
    // Its result wakes the agent. The answer to starting it only mentions the opening tag.
    place.hears(&session, "</background-result>").await;
    let found = place.home.inside(&sandbox, "cat helped.txt").await;
    assert_eq!(found, "helped");
    place.prompt(&session, "claude: RECALL").await;
    let said = place.hears(&session, "Earlier: ").await;
    assert!(said.contains("Remember the penguins"), "{said}");

    // The stand-in says that each reply used 10 tokens and wrote 5. Nobody pays for those.
    let counted = format!(
        "SELECT coalesce(sum(answers) >= 6 AND sum(input) = 10 * sum(answers)
             AND sum(output) >= 5 * sum(answers) AND bool_and(cost IS NULL AND NOT unpriced
                 AND provider = 'claude-plan' AND connection_id = '{plan}'), false)::text
         FROM usage"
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

    // Only what Claude Code needs.
    let hosts = [
        ("api.anthropic.com", "200"),
        ("platform.claude.com", "200"),
        ("claude.ai", "200"),
        ("statsig.anthropic.com", "403"),
        ("downloads.claude.ai", "403"),
        ("example.com", "403"),
    ];
    for (host, status) in hosts {
        place
            .prompt(&session, &format!("claude: REACH {host}"))
            .await;
        let said = place.hears(&session, &format!("{host}: ")).await;
        assert_eq!(said, format!("{host}: {status}"));
    }

    let config = place.config(&plan).await;
    // The login is only where Claude Code put it, and only that daemon's user can read it.
    place.prompt(&session, "claude: REFUSE").await;
    place.stopped_because(&session).await;
    let find = format!(
        "grep -rl {LOGIN} /home /tmp /root /etc /run /var 2>/dev/null | grep -v '[.]swarm-claude/claude$'"
    );
    let found = place.in_daemon(&find).await;
    assert_eq!(found, format!("{config}/.credentials.json"));
    let modes = format!("stat -c %a {config} {config}/.credentials.json");
    assert_eq!(place.in_daemon(&modes).await, "700\n600");
    let in_sandbox = format!(
        "grep -rl {LOGIN} /root /tmp /home /etc /workspace /proc/[0-9]*/environ 2>/dev/null; ls -a / /root /home | grep -c claude; true"
    );
    assert_eq!(place.home.inside(&sandbox, &in_sandbox).await, "0");
    let dump = "SELECT string_agg(query_to_xml(format('SELECT * FROM %I', tablename), true, true, '')::text, '')
        FROM pg_tables WHERE schemaname = 'public'";
    for (what, text) in [
        ("the database", place.home.database.text(dump).await),
        ("the server", place.home.server.log()),
        // With what its daemons print.
        ("the worker", place.home.worker_files.log.text()),
    ] {
        assert!(!text.contains(LOGIN), "the login is in what {what} says");
        assert!(
            !text.contains("alex@example.com"),
            "{what} knows the account"
        );
    }
}

/// Agents get no tool for it, and nothing that they or their programs have counts at the server.
#[tokio::test]
async fn no_agent_starts_finishes_or_ends_a_sign_in() {
    let (place, plan) = Place::signed_in().await;
    let riley = &place.home.riley;
    let key = place.connect().await;
    let session = place.start(&key, "Hello").await;
    place.said(&session, 1).await;
    let mut tools: Vec<String> = {
        let asked = place.download.asked.lock().unwrap();
        let tools = asked.last().unwrap()["tools"].as_array().unwrap().iter();
        tools
            .map(|tool| tool["function"]["name"].as_str().unwrap().into())
            .collect()
    };
    tools.sort();
    // None of these can ask the server for anything. Another one has to be looked at first.
    let known = [
        "edit", "glob", "grep", "read", "shell", "skill", "subagent", "write",
    ];
    assert_eq!(tools, known);

    // Riley has one that waits for them, so that there is something to finish and to end.
    done(place.begin_sign_in_to(riley, "Mine").await).await;
    let find = |all: &Value| {
        let mut all = all.as_array().unwrap().iter();
        all.find(|plan| plan["name"] == "Mine").cloned()
    };
    let ready = |all: &Value| find(all).is_some_and(|plan| plan["canSignIn"] == true);
    let waits = find(&riley.wait_within(PATIENCE, "/claude-plans", ready).await).unwrap();
    let waits = waits["id"].as_str().unwrap();
    let new = json!({ "account": "plan", "size": size() });
    let sign_in = format!("/claude-plans/{waits}/sign-in");
    done(riley.post(&sign_in, new.clone()).await).await;

    // Everything that programs in the sandbox and next to the daemon were started with.
    let shown = riley.json(&session).await;
    let sandbox = format!("/sandboxes/{}", shown["sandboxId"].as_str().unwrap());
    let all = "cat /proc/[0-9]*/environ 2>/dev/null | tr '\\0' '\\n' | sort -u";
    let found = [
        place.home.inside(&sandbox, all).await,
        place.in_daemon(all).await,
    ];
    let mut secrets: Vec<&str> = found
        .iter()
        .flat_map(|found| found.lines())
        .filter_map(|line| Some(line.split_once('=')?.1))
        .filter(|value| !value.is_empty() && value.chars().all(|one| one.is_ascii_graphic()))
        .collect();
    assert!(secrets.len() > 5, "{found:?}");
    secrets.push("");
    secrets.sort();
    secrets.dedup();
    let at = json!({ "machineId": id(&place.home.machine), "name": "By an agent" });
    let nothing = json!({});
    let pasted = json!({ "address": "http://localhost/?code=1" });
    // Of both services, with the ID of a sign-in that waits, and of a plan that works.
    let mut tries = Vec::new();
    for (of, one) in [
        ("claude-plans", waits),
        ("claude-plans", &plan),
        ("chatgpt-plans", waits),
    ] {
        for api in ["api", "api/device"] {
            let all = format!("/{api}/{of}");
            tries.extend([
                (Method::GET, all.clone(), &nothing),
                (Method::POST, all.clone(), &at),
                (Method::POST, format!("{all}/{one}/start"), &at),
                (Method::POST, format!("{all}/{one}/same"), &nothing),
                (Method::DELETE, format!("{all}/{one}"), &nothing),
            ]);
            if of == "chatgpt-plans" {
                tries.extend([
                    (Method::POST, format!("{all}/{one}/link"), &nothing),
                    (Method::POST, format!("{all}/{one}/finish"), &pasted),
                ]);
            }
        }
    }
    // Claude Code's own sign-in isn't there for devices at all.
    let running = format!("/api{sign_in}");
    let shows = show("agent");
    tries.extend([
        (Method::GET, running.clone(), &nothing),
        (Method::POST, running.clone(), &new),
        (Method::POST, format!("{running}/show"), &shows),
        (Method::DELETE, running, &nothing),
    ]);
    let client = reqwest::Client::new();
    for (method, path, body) in tries {
        for secret in &secrets {
            let request = || {
                let url = format!("{}{path}", place.home.server.url);
                let request = client.request(method.clone(), url).json(body);
                request.header("sec-fetch-site", "same-origin")
            };
            for request in [
                request().bearer_auth(secret),
                request().header(header::COOKIE, format!("sign-in={secret}")),
            ] {
                let status = request.send().await.unwrap().status();
                assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {path}");
            }
        }
    }
    // Nothing began or ended.
    let left = riley.json("/claude-plans").await;
    let stays = |one: &Value| one["signingOut"] == false;
    assert_eq!(left.as_array().unwrap().len(), 2, "{left}");
    assert!(left.as_array().unwrap().iter().all(stays), "{left}");
    assert_eq!(riley.json(&sign_in).await["running"], true);
    assert_eq!(riley.json("/chatgpt-plans").await, json!([]));
}

/// A plan has a limit, and a key costs money. Neither may be used where its owner chose the other.
#[tokio::test]
async fn a_plan_and_a_key_are_never_mixed() {
    let (place, plan) = Place::signed_in().await;
    let key = place.connect().await;
    let subagent = |model: &str, prompt: &str| {
        json!({
            "agent": "general", "description": "Helps",
            "model": model, "prompt": prompt
        })
    };
    let with_plan = place.start(&plan, "Hello").await;
    place.said(&with_plan, 1).await;
    // OpenCode asks for it separately.
    let has_title = |session: &Value| session["title"] == "Work with a plan";
    place.home.riley.wait_for(&with_plan, has_title).await;
    let with_key = place.start(&key, "Hello").await;
    place.said(&with_key, 1).await;

    let steps = subagent("claude-agent/opus", "Only for the key");
    place
        .prompt(&with_key, &format!("TOOL subagent {steps}"))
        .await;
    let turn = place
        .until(&with_key, |all| of(all, "ended").len() >= 2)
        .await;
    place
        .home
        .riley
        .wait_for(&with_key, |one| one["state"] == "idle")
        .await;
    let find = format!(
        "grep -rl 'Only for the key' {}/projects; true",
        place.config(&plan).await
    );
    assert_eq!(place.in_daemon(&find).await, "", "{turn:?}");

    let steps = subagent(&format!("ai-{key}/opus"), "Only for the plan");
    place
        .prompt(&with_plan, &format!("claude: TOOL subagent {steps}"))
        .await;
    let said = place.hears(&with_plan, "The tool said: ").await;
    assert!(said.contains("its own AI connection"), "{said}");
}

#[tokio::test]
async fn the_first_sign_in_downloads_claude_code() {
    let place = Place::new().await;
    let Home { alex, riley, .. } = &place.home;
    let alex_person = person(alex, "alex").await;
    set_access(alex, &place.home.settings, &alex_person, true).await;
    assert_eq!(place.download.count(), 0);

    // It says what went wrong, and then waits for someone to try again.
    place.download.broken.store(true, Ordering::Relaxed);
    done(place.begin_sign_in().await).await;
    let failed = place.plan(|plan| plan["problem"].is_string()).await;
    let problem = failed["problem"].as_str().unwrap();
    assert!(
        problem.contains("Try again") && problem.contains("503"),
        "{problem}"
    );
    assert_eq!(failed["preparing"], Value::Null);
    assert_eq!(failed["canSignIn"], false);
    // Longer than the host waits between two tries.
    sleep(Duration::from_secs(35)).await;
    assert_eq!(place.download.count(), 1);

    // Two people at the same moment cause one download, and both see how far it is.
    place.download.broken.store(false, Ordering::Relaxed);
    place.download.held.send_replace(true);
    let (first, second) = tokio::join!(place.begin_sign_in(), place.begin_sign_in_of(alex));
    done(first).await;
    let own = done(second).await;
    for browser in [riley, alex] {
        let half = |all: &Value| all[0]["preparing"].as_i64().is_some_and(|part| part >= 40);
        let shown = browser.wait_within(PATIENCE, "/claude-plans", half).await;
        assert!(shown[0]["preparing"].as_i64().unwrap() < 60, "{shown}");
        assert_eq!(shown[0]["problem"], Value::Null);
        assert_eq!(shown[0]["canSignIn"], false);
        assert_eq!(shown[0]["usable"], false);
    }
    place.download.held.send_replace(false);
    for browser in [riley, alex] {
        let ready = |all: &Value| all[0]["canSignIn"] == true;
        let shown = browser.wait_within(PATIENCE, "/claude-plans", ready).await;
        assert_eq!(shown[0]["preparing"], Value::Null);
    }
    assert_eq!(place.download.count(), 2);

    // Only the one who signs in is signed in, and the host doesn't download it again.
    place.sign_in("login").await;
    place.plan(|plan| plan["signedIn"] == true).await;
    assert_eq!(alex.json("/claude-plans").await[0]["signedIn"], false);
    assert_eq!(place.download.count(), 2);
    let path = format!("/claude-plans/{}", own["id"].as_str().unwrap());
    done(alex.delete(&path).await).await;
    let gone = |all: &Value| *all == json!([]);
    alex.wait_within(PATIENCE, "/claude-plans", gone).await;
}

/// Prints what the proxy says about a destination.
fn reach(host: &str) -> String {
    format!(
        "(printf 'CONNECT {host}:443 HTTP/1.1\\r\\n\\r\\n'; sleep 1) | nc 127.0.0.1 3128 \
         | head -n 1 | cut -d ' ' -f 2"
    )
}

/// Keeps a request to an AI service open, and says in a file whether it still is.
const HOLD: &str = r#"
const { writeFileSync } = require("node:fs")
const say = (text) => writeFileSync("/tmp/held", text)
const socket = require("node:net").connect(3128, "127.0.0.1")
socket.write("CONNECT model.test:443 HTTP/1.1\r\n\r\n")
socket.once("data", () => {
  say("open")
  socket.write("POST /v1/chat/completions HTTP/1.1\r\nHost: model.test\r\nContent-Type: application/json\r\nContent-Length: 9\r\n\r\n")
})
socket.on("error", () => {}).on("close", () => say("closed"))
"#;

#[tokio::test]
async fn a_daemon_only_reaches_what_its_owner_connected() {
    let place = Place::new().await;
    let riley = &place.home.riley;
    let work = place.connect().await;
    let session = place.start_with(&work, "Hello").await;
    assert_eq!(place.said(&session, 1).await, "Not Claude");
    let anthropic = ["api.anthropic.com", "platform.claude.com", "claude.ai"];
    let reaches = async |hosts: &[&str], status: &str| {
        for host in hosts {
            place.daemon_says(&reach(host), status).await;
        }
    };
    reaches(&["model.test"], "200").await;
    reaches(&["api.openai.com", "openrouter.ai"], "403").await;
    reaches(&anthropic, "403").await;

    // The daemon runs all the time.
    let daemon = place.daemon().await;
    let plan = place.sign_in("login").await;
    place.plan(|plan| plan["signedIn"] == true).await;
    reaches(&anthropic, "200").await;
    done(riley.delete(&format!("/claude-plans/{plan}")).await).await;
    let gone = |all: &Value| *all == json!([]);
    riley.wait_within(PATIENCE, "/claude-plans", gone).await;
    reaches(&anthropic, "403").await;
    reaches(&["model.test"], "200").await;

    // Also what it had open before.
    docker(&["exec", "-d", &daemon, "node", "-e", HOLD]).await;
    place.daemon_says("cat /tmp/held", "open").await;
    sleep(Duration::from_secs(12)).await;
    place.daemon_says("cat /tmp/held", "open").await;
    done(riley.delete(&format!("/ai-connections/{work}")).await).await;
    reaches(&["model.test"], "403").await;
    place.daemon_says("cat /tmp/held", "closed").await;
    assert_eq!(place.daemon().await, daemon);
}

#[tokio::test]
async fn agents_work_on_a_machine_without_internet_access() {
    let (place, plan) = Place::signed_in().await;
    let Home { alex, riley, .. } = &place.home;
    let network = json!({ "network": "proxy", "publicInternet": false, "destinations": [] });
    let network = json!({ "network": network });
    done(alex.patch(&place.home.settings, network).await).await;
    let work = place.connect().await;
    for (connection, answer) in [(&plan, "Claude opus heard: Hello"), (&work, "Not Claude")] {
        let session = place.start(connection, "Hello").await;
        assert_eq!(place.said(&session, 1).await, answer);
        let shown = riley.json(&session).await;
        let sandbox = format!("/sandboxes/{}", shown["sandboxId"].as_str().unwrap());
        for host in ["api.anthropic.com", "model.test"] {
            let ask = format!("wget -T 5 -O- http://{host}/ 2>&1; true");
            let said = place.home.inside(&sandbox, &ask).await;
            assert!(said.contains("403"), "{host}: {said}");
        }
    }
}

#[tokio::test]
async fn an_update_lets_people_use_their_plans_everywhere() {
    let mut place = Place::new().await;
    let plan = place.sign_in_from_before().await;
    let session = place.start(&plan, "Hello").await;
    place.said(&session, 1).await;

    // As if the server had been older until now, and plans off on this host.
    place.home.server.process.kill().await.unwrap();
    place.home.database.run(BEFORE_LOGINS).await;
    place
        .home
        .database
        .run(
            "DELETE FROM ai_connections WHERE provider = 'shared';
             DROP FUNCTION connect_shared_models, know_model, know_model_of_session,
                 know_next_model, know_model_of_task, rename_known_model, shown_model CASCADE;
             DROP TABLE known_models;
             DROP VIEW agent_models;
             DROP INDEX ai_connections_shared;
             ALTER TABLE hosts DROP COLUMN IF EXISTS agents_use_models;
             DROP VIEW usable_plans;
             DROP TABLE unconfirmed_sign_outs;
             ALTER TABLE plans DROP COLUMN limited;
             ALTER TABLE plans RENAME TO claude_plans;
             ALTER INDEX plans_pkey RENAME TO claude_plans_pkey;
             DROP INDEX ai_connections_agent, ai_connections_claude, ai_connections_name;
             CREATE UNIQUE INDEX ai_connections_agent ON ai_connections (agent_id);
             CREATE UNIQUE INDEX ai_connections_name ON ai_connections (owner_id, lower(name))
                 WHERE agent_id IS NULL;
             ALTER TABLE hosts DROP COLUMN claude_percent,
                 ADD COLUMN claude_plans boolean NOT NULL DEFAULT false;
             CREATE VIEW usable_plans AS SELECT * FROM claude_plans;
             ALTER TABLE ai_connections DROP COLUMN own_folder;
             DELETE FROM _sqlx_migrations WHERE version IN (32, 37, 58, 62);
             INSERT INTO audit_events (action, actor, subject, detail) VALUES
                 ('host.claude_plans_allowed', 'alex', 'Tower', ''),
                 ('host.claude_plans_stopped', 'alex', 'Tower', '')",
        )
        .await;
    place.home.start_server_again().await;
    let online = |host: &Value| host["online"] == true;
    let Home { alex, host, .. } = &place.home;
    alex.wait_within(PATIENCE, host, online).await;

    // The login is still there.
    let shown = place.plan(|plan| plan["usable"] == true).await;
    assert_eq!(shown["signedIn"], true);
    place.prompt(&session, "Again").await;
    assert_eq!(place.said(&session, 2).await, "Claude opus heard: Again");

    // Nobody can turn it off any more, but everyone can read who did.
    let change = json!({ "aiServices": { "claudePlans": false } });
    assert!(alex.patch(host, change).await.status().is_client_error());
    let events = audit(alex).await;
    for label in [
        "Let people use their Claude plans on a host",
        "Turned off Claude plans on a host",
    ] {
        assert!(events.contains(&["alex", label, "Tower", ""].map(String::from)));
    }
}

#[tokio::test]
async fn plans_of_another_service_stay_out_of_it() {
    let place = Place::new().await;
    let Home {
        riley, database, ..
    } = &place.home;
    // They are there first, in the same daemon.
    for name in ["Private", "Work"] {
        let new = json!({ "machineId": id(&place.home.machine), "name": name });
        done(riley.post("/chatgpt-plans", new).await).await;
    }
    let ready = |all: &Value| {
        let mut all = all.as_array().unwrap().iter();
        all.all(|plan| plan["canSignIn"] == true)
    };
    riley.wait_within(PATIENCE, "/chatgpt-plans", ready).await;
    // As if Riley had signed in. The daemon says something again only if that changes.
    let change = "UPDATE plan_logins SET signed_in = true, login = true, signing_in_until = NULL";
    database.run(change).await;
    let plan = place.sign_in("login").await;
    let others = "SELECT coalesce(json_agg(l ORDER BY l.id), '[]')::text
         FROM plan_logins l JOIN ai_connections c ON c.id = plan_id
         WHERE provider = 'chatgpt-plan'";
    let before = database.text(others).await;
    assert_eq!(before.matches("signing_out").count(), 2, "{before}");

    // What Claude used counts for the Claude plan, whichever the server finds first.
    let session = place.start(&plan, "Hello").await;
    place.said(&session, 1).await;
    let counted = "SELECT coalesce(string_agg(DISTINCT provider || ' ' || connection_id, ', '), '')
         FROM usage WHERE input > 0";
    let expected = format!("claude-plan {plan}");
    let mut found = String::new();
    let is_counted = async {
        while found.is_empty() {
            sleep(Duration::from_millis(200)).await;
            found = database.text(counted).await;
        }
    };
    let _ = timeout(Duration::from_secs(20), is_counted).await;
    assert_eq!(found, expected);

    // What the daemon says about Claude only changes the Claude plan.
    place.prompt(&session, "claude: LIMIT 3600").await;
    place.plan(|plan| plan["limitedUntil"].is_string()).await;
    let shown = riley.json("/claude-plans").await;
    assert_eq!(shown.as_array().unwrap().len(), 1);
    assert_eq!(shown[0]["id"], *plan);
    assert_eq!(database.text(others).await, before);

    // The daemon has the other logins too, so it stays without the Claude plan.
    done(riley.delete(&session).await).await;
    done(riley.delete(&format!("/claude-plans/{plan}")).await).await;
    let gone = |all: &Value| *all == json!([]);
    riley.wait_within(PATIENCE, "/claude-plans", gone).await;
    assert_eq!(database.text(others).await, before);
}

#[tokio::test]
async fn claude_code_ends_with_its_work() {
    let (mut place, plan) = Place::signed_in().await;
    let session = place.start(&plan, "Remember the penguins").await;
    place.said(&session, 1).await;
    place.prompt(&session, "claude: WAIT").await;
    let working = |count: usize| move |all: &[Value]| of(all, "started").len() == count;
    place.until(&session, working(2)).await;
    done(
        place
            .home
            .riley
            .post(&format!("{session}/stop"), json!({}))
            .await,
    )
    .await;
    place
        .until(&session, |all| of(all, "ended").len() == 2)
        .await;
    place.prompt(&session, "claude: RECALL").await;
    let said = place.said(&session, 3).await;
    assert!(said.contains("Remember the penguins"), "{said}");

    // A daemon that is killed takes it along, and nothing goes on by itself.
    place.prompt(&session, "claude: WAIT").await;
    place.until(&session, working(4)).await;
    let daemon = place.daemon().await;
    docker(&["kill", &daemon]).await;
    let reason = place.stopped_because(&session).await;
    assert!(reason.contains("Send a prompt"), "{reason}");
    place.daemon_says(RUNNING, "0").await;
    sleep(Duration::from_secs(4)).await;
    assert_eq!(place.in_daemon(RUNNING).await, "0");
    let entries = place.until(&session, |all| !all.is_empty()).await;
    assert!(of(&entries, "started").len() <= 4);
    let turns = place
        .until(&session, |all| of(all, "ended").len() >= 4)
        .await;
    let turns = of(&turns, "ended").len();
    place.prompt(&session, "claude: RECALL").await;
    let said = place.said(&session, turns + 1).await;
    assert!(said.contains("Remember the penguins"), "{said}");

    // The same when the whole host was away.
    place.prompt(&session, "claude: WAIT").await;
    place
        .until(&session, |all| of(all, "started").len() > turns + 1)
        .await;
    place.home.kill_worker().await;
    place.home.start_worker_again().await;
    let running = |session: &Value| session["offline"] == false;
    place
        .home
        .riley
        .wait_within(PATIENCE, &session, running)
        .await;
    done(
        place
            .home
            .riley
            .post(&format!("{session}/stop"), json!({}))
            .await,
    )
    .await;
    let idle = |session: &Value| session["state"] == "idle" && session["stopping"] == false;
    place.home.riley.wait_within(PATIENCE, &session, idle).await;
}

#[tokio::test]
async fn claude_code_that_fills_the_memory_ends_alone() {
    let (place, plan) = Place::signed_in().await;
    let other = place.start(&plan, "claude: WAIT").await;
    place
        .until(&other, |all| of(all, "started").len() == 1)
        .await;
    let daemon = place.daemon().await;
    let started = docker(&["exec", &daemon, "sh", "-c", DAEMON]).await;
    assert!(!started.is_empty());

    let session = place.start(&plan, "claude: FILL").await;
    let entries = place
        .until(&session, |all| of(all, "ended").len() == 1)
        .await;
    let problem = of(&entries, "ended")[0]["problem"].as_str().unwrap();
    assert!(problem.contains("ran out of memory together"), "{problem}");
    assert!(problem.contains("Send a prompt"), "{problem}");

    // The daemon and the other session go on.
    assert_eq!(
        docker(&["exec", &daemon, "sh", "-c", DAEMON]).await,
        started
    );
    assert_eq!(place.home.riley.json(&other).await["state"], "working");
    place.prompt(&session, "Hello").await;
    assert_eq!(place.said(&session, 2).await, "Claude opus heard: Hello");
}

/// Prints the process that is the daemon.
const DAEMON: &str = "pgrep -f '^node /home/agent/.swarm-daemon.mjs$'";

#[tokio::test]
async fn a_plan_that_cannot_be_used_says_why() {
    let place = Place::with(&[(COUNTS, "1")]).await;
    let riley = &place.home.riley;
    let work = place.connect().await;
    // One that pays for each use isn't a plan.
    let plan = place.sign_in_with_old_key().await;
    let config = place.config(&plan).await;
    let paid = place.plan(|plan| plan["problem"].is_string()).await;
    let paid = paid["problem"].as_str().unwrap().to_owned();
    if !paid.contains("pays for each use") {
        place
            .plan(|plan| {
                let problem = plan["problem"].as_str();
                problem.is_some_and(|problem| problem.contains("pays for each use"))
            })
            .await;
    }
    let new = place.new_session(&plan, "Hello");
    let refusal = refused(riley.post("/sessions", new).await, StatusCode::CONFLICT).await;
    assert!(refusal.contains("pays for each use"), "{refusal}");
    place.sign_in("login").await;

    // At its limit, nothing else is used instead. A title that was asked for before is no sign
    // that the limit is over.
    place.in_daemon(&format!("touch {config}/late-title")).await;
    let session = place.start(&plan, "claude: LIMIT 3600").await;
    let entries = place
        .until(&session, |all| of(all, "ended").len() == 1)
        .await;
    let problem = of(&entries, "ended")[0]["problem"].as_str().unwrap();
    assert!(problem.contains("reached its limit until"), "{problem}");
    let reason = place.stopped_because(&session).await;
    assert!(reason.contains("reached its limit until"), "{reason}");
    let shown = riley.json(&session).await;
    assert_eq!(shown["needsConnection"], true);
    assert_eq!(shown["aiConnectionId"], plan.as_str());
    // That isn't work, unlike an answer that takes long.
    place.home.rests(&session, "a plan at its limit").await;
    let titled = |shown: &Value| shown["title"] == "Work with a plan";
    riley.wait_within(PATIENCE, &session, titled).await;
    assert_eq!(riley.json(&session).await["needsConnection"], true);
    assert!(place.plan(|_| true).await["limitedUntil"].is_string());
    // Anthropic decides when it is over.
    place.prompt(&session, "Hello").await;
    assert_eq!(place.said(&session, 2).await, "Claude opus heard: Hello");
    let shown = riley.json(&session).await;
    assert_eq!(shown["needsConnection"], false, "{shown}");
    refused(place.choose(&session, &work).await, StatusCode::CONFLICT).await;

    // A login that Anthropic refuses.
    place.prompt(&session, "claude: REFUSE").await;
    let reason = place.stopped_because(&session).await;
    assert!(
        reason.contains("login on this machine has ended"),
        "{reason}"
    );
    let hello = json!({ "text": "Hello" });
    let prompts = format!("{session}/prompts");
    let refusal = refused(
        riley.post(&prompts, hello.clone()).await,
        StatusCode::CONFLICT,
    )
    .await;
    assert!(refusal.contains("Sign in"), "{refusal}");
    // A device hears where to sign in, if it can show that.
    let device = Browser::new(&place.home.server, "");
    let started = done(
        device
            .post("/device/start", json!({ "name": "Laptop" }))
            .await,
    )
    .await;
    let approve = json!({ "code": started["code"], "approve": true });
    done(riley.post("/device-requests/answer", approve).await).await;
    let secret = json!({ "secret": started["secret"] });
    let told = done(device.post("/device/token", secret).await).await;
    let listed = async |path: &str| {
        let ask = device
            .client
            .get(format!("{}/api/device{path}", device.url));
        let ask = ask.bearer_auth(told["token"].as_str().unwrap());
        done(ask.send().await.unwrap()).await
    };
    let without = listed("/ai-connections").await;
    assert!(!without.to_string().contains(&plan), "{without}");
    let with = listed("/ai-connections?withSignIns=true").await;
    let with = with.as_array().unwrap();
    let one = with.iter().find(|one| one["id"] == plan.as_str()).unwrap();
    assert_eq!(one["signInAt"], format!("/ai/claude/{plan}"));
    assert!(
        with.iter()
            .any(|one| one["id"] == work.as_str() && one["signInAt"].is_null())
    );
    place.sign_in("login").await;
    place.plan(|plan| plan["signedIn"] == true).await;
    place.prompt(&session, "Hello again").await;
    assert_eq!(
        place.said(&session, 4).await,
        "Claude opus heard: Hello again"
    );

    // A slow Claude Code holds up nobody else.
    place.in_daemon(&format!("touch {config}/slow")).await;
    docker(&["kill", &place.daemon().await]).await;
    let other = place.start(&work, "Hello").await;
    let waiting = place.start(&plan, "Later").await;
    assert_eq!(place.said(&other, 1).await, "Not Claude");
    let shown = riley.json(&waiting).await;
    assert_eq!(shown["waiting"][0]["text"], "Later");
    place.in_daemon(&format!("rm {config}/slow")).await;
    assert_eq!(place.said(&waiting, 1).await, "Claude opus heard: Later");

    // Signing out ends work with it, but nothing else.
    place.prompt(&session, "claude: WAIT").await;
    place
        .until(&session, |all| of(all, "started").len() == 5)
        .await;
    place.home.counts(&session, "an agent at work").await;
    done(riley.delete(&format!("/claude-plans/{plan}")).await).await;
    for session in [&session, &waiting] {
        let reason = place.stopped_because(session).await;
        assert!(reason.contains("AI connection"), "{reason}");
    }
    place
        .daemon_says("ps -o args | grep -c '[.]swarm-claude/claude'; true", "0")
        .await;
    refused(riley.post(&prompts, hello).await, StatusCode::CONFLICT).await;
    place.prompt(&other, "Hello").await;
    assert_eq!(place.said(&other, 2).await, "Not Claude");
    // Riley chooses to go on with something else. The conversation goes along.
    done(place.choose(&session, &work).await).await;
    place.prompt(&session, "Hello").await;
    assert_eq!(place.said(&session, 6).await, "Not Claude");
}

#[tokio::test]
async fn a_login_stays_while_claude_code_is_broken() {
    let (place, plan) = Place::signed_in().await;
    let config = place.config(&plan).await;
    let riley = &place.home.riley;
    let work = place.connect().await;
    let first = place.start(&plan, "Hello").await;
    place.said(&first, 1).await;
    place.stop_signing_in().await;

    // A new daemon can't find out whether Riley is signed in.
    place.in_daemon(&format!("touch {config}/broken")).await;
    docker(&["kill", &place.daemon().await]).await;
    place.prompt(&first, "Later").await;
    let broken = |shown: &Value| {
        let problem = shown["problem"].as_str();
        problem.is_some_and(|problem| problem.contains("doesn't start"))
    };
    let shown = riley.wait_within(PATIENCE, &first, broken).await;
    assert_eq!(shown["waiting"][0]["text"], "Later");
    assert_eq!(place.plan(broken).await["signedIn"], true);
    place.delete_last(&first).await;
    assert!(place.files().await.contains("/.credentials.json"));
    let second = place.start(&plan, "Hello").await;
    let repair = format!("rm -f {config}/broken {config}/slow && echo done");
    place.daemon_says(&repair, "done").await;
    assert_eq!(place.said(&second, 1).await, "Claude opus heard: Hello");

    // The same for a login that isn't a plan, in a daemon that hasn't said anything yet.
    place.sign_in_with_old_key().await;
    let paid = |plan: &Value| {
        let problem = plan["problem"].as_str();
        problem.is_some_and(|problem| problem.contains("pays for each use"))
    };
    place.plan(paid).await;
    place.stop_signing_in().await;
    place.in_daemon(&format!("touch {config}/slow")).await;
    docker(&["kill", &place.daemon().await]).await;
    place.delete_last(&second).await;
    assert!(place.files().await.contains("/.claude.json"));

    // Once there certainly is none, the daemon goes with its last session.
    let new = place.new_session(&work, "Hello");
    let third = done(riley.post("/sessions", new).await).await;
    let third = format!("/sessions/{}", third["id"].as_str().unwrap());
    assert_eq!(place.said(&third, 1).await, "Not Claude");
    place.daemon_says(&repair, "done").await;
    place.by_claude_code(&plan, "logout", "Signed out.").await;
    let signed_out = |plan: &Value| {
        let problem = plan["problem"].as_str();
        problem.is_some_and(|problem| problem.contains("aren't signed in"))
    };
    place.plan(signed_out).await;
    done(riley.delete(&third).await).await;
    let gone = async {
        while !place.files().await.is_empty() {
            sleep(Duration::from_millis(200)).await;
        }
    };
    timeout(Duration::from_secs(PATIENCE), gone).await.unwrap();
    assert_eq!(riley.json("/claude-plans").await, json!([]));
}

#[tokio::test]
async fn signing_in_and_out_wait_for_room() {
    let place = Place::new().await;
    let Home { alex, riley, .. } = &place.home;
    let limit = async |megabytes: Option<u32>| {
        let limits = json!({ "limits": { "maxMemoryMb": megabytes } });
        done(alex.patch(&place.home.host, limits).await).await;
    };
    // Nothing is left of a try that didn't fit.
    limit(Some(1000)).await;
    let refusal = refused(place.begin_sign_in().await, StatusCode::CONFLICT).await;
    assert!(refusal.contains("reached its memory limit"), "{refusal}");
    assert_eq!(riley.json("/claude-plans").await, json!([]));
    // One that runs already takes nothing more.
    limit(Some(1024)).await;
    let plan = place.sign_in("login").await;
    done(place.begin_sign_in().await).await;
    place.plan(|plan| plan["signedIn"] == true).await;

    // Without room, the daemon can't delete the login yet, and the server says so.
    let login = place.login(&plan).await;
    let daemon = place.daemon().await;
    place.stop_signing_in().await;
    // Has the host hear about it.
    limit(Some(1000)).await;
    let stopped = async {
        while docker(&["inspect", "-f", "{{.State.Running}}", &daemon]).await == "true" {
            sleep(Duration::from_millis(200)).await;
        }
    };
    timeout(Duration::from_secs(PATIENCE), stopped)
        .await
        .unwrap();
    done(riley.delete(&format!("/claude-plans/{plan}")).await).await;
    sleep(Duration::from_secs(3)).await;
    let shown = riley.json("/claude-plans").await;
    assert_eq!(shown[0]["signingOut"], true, "{shown}");
    assert!(place.files().await.contains("/.credentials.json"));
    limit(None).await;
    let gone = |all: &Value| *all == json!([]);
    riley.wait_within(PATIENCE, "/claude-plans", gone).await;
    let left = place.files().await;
    assert!(!left.contains(&login), "{left}");
}

#[tokio::test]
async fn copies_and_logins_are_deleted() {
    let (mut place, plan) = Place::signed_in().await;
    let first = place.start(&plan, "One").await;
    let second = place.start(&plan, "Two").await;
    place.said(&first, 1).await;
    place.said(&second, 1).await;
    place.daemon_says(COPIES, "2").await;
    let delete = async |browser: &Browser, path: &str| done(browser.delete(path).await).await;
    delete(&place.home.riley, &first).await;
    place.daemon_says(COPIES, "1").await;
    // Also one that was deleted while its host was away.
    place.home.kill_worker().await;
    // The session is locked by then. Plans come before sessions, so this may not wait for one, or it
    // could wait forever for someone who chooses that plan for the same session.
    let held = format!("SELECT 1 FROM ai_connections WHERE id = '{plan}' FOR NO KEY UPDATE");
    let held = place.home.database.hold(&held).await;
    let deleted = delete(&place.home.riley, &second);
    let deleted = timeout(Duration::from_secs(10), deleted).await;
    deleted.expect("deleting a session waits for a plan");
    drop(held);
    place.home.server.process.kill().await.unwrap();
    place.home.start_server_again().await;
    place.home.start_worker_again().await;
    // It was the last session, but the login stays.
    let login = format!(
        "test -f {}/.credentials.json && echo there || echo gone",
        place.config(&plan).await
    );
    let third = place.start(&plan, "Three").await;
    place.said(&third, 1).await;
    // Only the new one has a copy.
    place.daemon_says(COPIES, "1").await;
    assert_eq!(place.in_daemon(&login).await, "there");

    // Signing out ends work with it, and leaves nothing.
    let id = place.login(&plan).await;
    let login = format!("/{id}/config/.credentials.json");
    assert!(place.files().await.contains(&login));
    let path = format!("/claude-plans/{plan}");
    delete(&place.home.riley, &path).await;
    let reason = place.stopped_because(&third).await;
    assert!(
        reason.contains("Sign in") || reason.contains("Choose another"),
        "{reason}"
    );
    let gone = |all: &Value| *all == json!([]);
    let riley = &place.home.riley;
    riley.wait_within(PATIENCE, "/claude-plans", gone).await;
    let left = place.files().await;
    assert!(!left.contains(&id), "{left}");
    let reason = place.stopped_because(&third).await;
    assert!(reason.contains("Choose another"), "{reason}");

    // Losing the last machine on that host does the same.
    place.sign_in("login").await;
    place.plan(|plan| plan["signedIn"] == true).await;
    let riley_person = person(&place.home.alex, "riley").await;
    set_access(&place.home.alex, &place.home.settings, &riley_person, false).await;
    riley.wait_within(PATIENCE, "/claude-plans", gone).await;
}

/// They are newer than the backup, so nobody could sign out of them any more.
#[tokio::test]
async fn a_restore_ends_logins_without_an_account() {
    let mut place = Place::new().await;
    place.home.server.process.kill().await.unwrap();
    let backup = place.home.database.back_up().await;
    place.home.start_server_again().await;
    let (alex, host) = (&place.home.alex, &place.home.host);
    alex.wait_until_online(host, true).await;
    place.sign_in_from_before().await;
    let plans = [
        place.sign_in_as("Home", "home").await,
        place.sign_in_as("Work", "work").await,
    ];
    let logins = [place.login(&plans[0]).await, place.login(&plans[1]).await];
    let folders = ["claude", &logins[0], &logins[1]];
    let files = place.files().await;
    for folder in folders {
        let login = format!("/{folder}/config/.credentials.json");
        assert!(files.contains(&login), "{files}");
    }

    place.home.server.process.kill().await.unwrap();
    place.home.database.restore(backup).await;
    place.home.start_server_again().await;
    place.home.open().await;
    let gone = async {
        loop {
            let files = place.files().await;
            if !folders
                .map(|one| format!("/{one}/"))
                .iter()
                .any(|one| files.contains(one))
            {
                return;
            }
            sleep(Duration::from_millis(200)).await;
        }
    };
    let gone = timeout(Duration::from_secs(PATIENCE), gone).await;
    assert!(gone.is_ok(), "{}", place.files().await);
    let nothing = |all: &Value| *all == json!([]);
    let riley = &place.home.riley;
    riley.wait_within(PATIENCE, "/claude-plans", nothing).await;
    // Riley can sign in again right away.
    place.sign_in("login").await;
    place.plan(|plan| plan["signedIn"] == true).await;
}

/// Each session keeps the plan that Riley chose for it, whatever happens to the other one.
#[tokio::test]
async fn one_person_has_several_claude_plans_on_a_host() {
    let place = Place::new().await;
    let Home {
        riley, database, ..
    } = &place.home;
    let home = place.sign_in_as("Home", "home").await;
    let work = place.sign_in_as("Work", "work").await;
    let key = place.connect_as("Key").await;
    let new = json!({ "machineId": id(&place.home.machine), "name": "work" });
    let taken = riley.post("/claude-plans", new).await;
    let reason = refused(taken, StatusCode::UNPROCESSABLE_ENTITY).await;
    assert!(reason.contains("already"), "{reason}");

    let who = "claude: WHO";
    let (one, two) = tokio::join!(
        place.start_with(&home, "Private things"),
        place.start_with(&work, "Office things")
    );
    let both = async |session: &str, person: &str, first: &str| {
        place.said(session, 1).await;
        place.prompt(session, who).await;
        let said = place.said(session, 2).await;
        assert_eq!(said, format!("{person} heard: {first} | {who}"));
    };
    tokio::join!(
        both(&one, "home", "Private things"),
        both(&two, "work", "Office things")
    );
    let find = |text: &str| {
        format!("grep -rl '{text}' ~/.swarm-daemon/claude-plans | cut -d/ -f6 | sort -u")
    };
    let (login_home, login_work) = (place.login(&home).await, place.login(&work).await);
    assert_eq!(place.in_daemon(&find("Private things")).await, login_home);
    assert_eq!(place.in_daemon(&find("Office things")).await, login_work);
    assert_eq!(
        place
            .in_daemon("ls ~/.swarm-daemon | grep -cx claude; true")
            .await,
        "0"
    );

    // A limit is only one of this plan, and never leads to the other one.
    place.prompt(&two, "claude: LIMIT 3600").await;
    let reason = place.stopped_because(&two).await;
    assert!(
        reason.starts_with("Your Claude plan \"Work\" has reached its limit until")
            && reason.ends_with("or choose an API key or a ChatGPT plan to continue sooner."),
        "{reason}"
    );
    let other = place.plan_with(&home, |_| true).await;
    assert_eq!(other["limitedUntil"], Value::Null);
    let refusal = refused(place.choose(&two, &home).await, StatusCode::CONFLICT).await;
    assert!(refusal.contains("to another Claude plan"), "{refusal}");
    let choose = format!("{two}/ai-connection");
    let by_device = |connection: &str, seen: i32| {
        let chosen = json!({ "aiConnectionId": connection, "model": "opus", "choices": seen });
        riley.by_device(&choose, chosen)
    };
    let refusal = refused(by_device(&home, 0).await, StatusCode::CONFLICT).await;
    assert!(refusal.contains("to another Claude plan"), "{refusal}");
    assert_eq!(riley.json(&two).await["next"], Value::Null);
    // The plan itself can still be asked, and says when the limit is over.
    place.prompt(&two, who).await;
    assert!(place.hears(&two, "work heard").await.ends_with(who));
    place
        .plan_with(&work, |plan| plan["limitedUntil"].is_null())
        .await;
    // Without a limit, Riley can change it.
    done(by_device(&home, 0).await).await;
    place.prompt(&two, who).await;
    place.hears(&two, "home heard").await;
    // It knows what they talked about before.
    let mut both = [login_home.as_str(), login_work.as_str()];
    both.sort_unstable();
    assert_eq!(
        place.in_daemon(&find("Office things")).await,
        both.join("\n")
    );
    // At a limit, something else than a Claude plan is fine.
    let limited = place.start_with(&work, "claude: LIMIT 3600").await;
    place.stopped_because(&limited).await;
    done(place.choose(&limited, &key).await).await;
    place.prompt(&limited, "Hello").await;
    place.hears(&limited, "Not Claude").await;

    // Nobody pays for these by use.
    let counted = format!(
        "SELECT (count(DISTINCT connection_id) = 2 AND bool_and(cost IS NULL AND NOT unpriced
             AND connection_id IN ('{home}', '{work}')))::text
         FROM usage WHERE input > 0 AND provider = 'claude-plan'"
    );
    let is_counted = async {
        while database.text(&counted).await != "true" {
            sleep(Duration::from_millis(200)).await;
        }
    };
    if timeout(Duration::from_secs(20), is_counted).await.is_err() {
        let all = "SELECT json_agg(u)::text FROM usage u";
        panic!("{}", database.text(all).await);
    }

    // Riley signs out of one while an agent works with the other.
    let three = place.start_with(&work, "Office things").await;
    place.said(&three, 1).await;
    place.prompt(&one, "claude: UNTIL /tmp/go-on").await;
    place.until(&one, |all| of(all, "started").len() == 3).await;
    done(riley.delete(&format!("/claude-plans/{work}")).await).await;
    let gone = |all: &Value| all.as_array().unwrap().len() == 1;
    riley.wait_within(PATIENCE, "/claude-plans", gone).await;
    let files = place.files().await;
    assert!(!files.contains(&login_work), "{files}");
    assert!(files.contains(&format!("/{login_home}/config/.credentials.json")));
    let reason = place.stopped_because(&three).await;
    assert!(reason.contains("Choose another"), "{reason}");
    place.in_daemon("touch /tmp/go-on").await;
    assert_eq!(place.said(&one, 3).await, "It is there");

    // People can call a plan something else, and sign in to it again.
    let rename = json!({ "name": "Private" });
    done(
        riley
            .patch(&format!("/ai-connections/{home}"), rename)
            .await,
    )
    .await;
    assert_eq!(place.sign_in_as("Private", "again").await, home);
    place.prompt(&one, who).await;
    place.hears(&one, "again heard").await;
}

/// Only the folder of one login goes. What Anthropic does with the other one isn't tested here.
#[tokio::test]
async fn the_same_account_can_be_signed_in_twice() {
    let place = Place::new().await;
    let riley = &place.home.riley;
    let first = place.sign_in_as("First", "riley").await;
    let one = place.start_with(&first, "Penguins").await;
    place.said(&one, 1).await;
    let second = place.sign_in_as("Second", "riley").await;
    assert_ne!(first, second);
    let who = "claude: WHO";
    place.prompt(&one, who).await;
    let said = format!("riley heard: Penguins | {who}");
    assert_eq!(place.said(&one, 2).await, said);
    let two = place.start_with(&second, "Seals").await;
    place.said(&two, 1).await;

    let (login_first, login_second) = (place.login(&first).await, place.login(&second).await);
    done(riley.delete(&format!("/claude-plans/{second}")).await).await;
    let gone = |all: &Value| all.as_array().unwrap().len() == 1;
    riley.wait_within(PATIENCE, "/claude-plans", gone).await;
    let files = place.files().await;
    assert!(!files.contains(&login_second), "{files}");
    assert!(files.contains(&format!("/{login_first}/config/.credentials.json")));
    let plan = place.plan_with(&first, |plan| plan["usable"] == true).await;
    assert_eq!(plan["signedIn"], true);
    place.prompt(&one, who).await;
    assert_eq!(place.said(&one, 3).await, format!("{said} | {who}"));
}

/// Its owner notices nothing of the update, and can add another one next to it.
#[tokio::test]
async fn a_plan_from_before_stays_as_it_was() {
    let place = Place::new().await;
    let riley = &place.home.riley;
    let before = place.sign_in_from_before().await;
    let who = "claude: WHO";
    let one = place.start_with(&before, "Penguins").await;
    place.said(&one, 1).await;
    assert!(
        place
            .files()
            .await
            .contains("/claude/config/.credentials.json")
    );
    let work = place.sign_in_as("Work", "work").await;
    let two = place.start_with(&work, "Seals").await;
    place.said(&two, 1).await;
    // A daemon that starts again finds both.
    docker(&["kill", &place.daemon().await]).await;
    for (session, said) in [(&one, "alex heard: Penguins"), (&two, "work heard: Seals")] {
        place.prompt(session, who).await;
        assert_eq!(place.said(session, 2).await, format!("{said} | {who}"));
    }
    let refuse = |plan: &Value| plan["signedIn"] == false;
    place.prompt(&one, "claude: REFUSE").await;
    let reason = place.stopped_because(&one).await;
    assert!(
        reason.contains("login on this machine has ended"),
        "{reason}"
    );
    place.plan_with(&before, refuse).await;
    place.plan_with(&work, |plan| plan["usable"] == true).await;
    // Riley signs in to it again, where it is.
    assert_eq!(place.sign_in_as("Your Claude plan", "back").await, before);
    place.prompt(&one, who).await;
    place.hears(&one, "back heard").await;
    let counted = "SELECT count(DISTINCT connection_id)::text FROM usage
        WHERE input > 0 AND provider = 'claude-plan'";
    let is_counted = async {
        while place.home.database.text(counted).await != "2" {
            sleep(Duration::from_millis(200)).await;
        }
    };
    timeout(Duration::from_secs(20), is_counted).await.unwrap();

    // Once Riley signs out, the next one has a folder like all others.
    done(riley.delete(&format!("/claude-plans/{before}")).await).await;
    let gone = |all: &Value| all.as_array().unwrap().len() == 1;
    riley.wait_within(PATIENCE, "/claude-plans", gone).await;
    assert!(!place.files().await.contains("/claude/"));
    place.prompt(&two, who).await;
    place.hears(&two, "work heard: Seals").await;
    let after = place.sign_in_as("Your Claude plan", "alex").await;
    assert_ne!(after, before);
    let files = place.files().await;
    assert!(
        !files.contains("/claude/") && files.contains(&place.login(&after).await),
        "{files}"
    );
}

/// All plans had the same name, and nothing kept a connection from having it too.
#[tokio::test]
async fn an_update_gives_every_claude_plan_a_name_of_its_own() {
    let mut place = Place::new().await;
    place.home.server.process.kill().await.unwrap();
    let database = &place.home.database;
    let before = include_str!("../migrations/0037_plans.sql");
    let (_, view) = before.split_once("CREATE OR REPLACE VIEW").unwrap();
    database.run(BEFORE_LOGINS).await;
    database
        .run(
            "DROP VIEW usable_plans;
             DROP INDEX ai_connections_name, ai_connections_claude;
             ALTER TABLE ai_connections DROP COLUMN own_folder;
             CREATE UNIQUE INDEX ai_connections_name ON ai_connections (owner_id, lower(name))
                 WHERE provider <> 'claude-plan';
             CREATE UNIQUE INDEX ai_connections_claude ON ai_connections (agent_id)
                 WHERE provider = 'claude-plan';
             DELETE FROM _sqlx_migrations WHERE version = 58;
             INSERT INTO hosts (name) VALUES ('Attic'), ('Cellar'), (repeat('Long name ', 6) || 'A'),
                 (repeat('Long name ', 6) || 'B');
             INSERT INTO users (username, administrator) VALUES ('casey', false);
             INSERT INTO agents (host_id, owner_id, backend, cpu_millis, memory_mb)
                 SELECT h.id, u.id, 'docker', 500, 512 FROM hosts h, users u
                 WHERE h.name IN ('Attic', 'Cellar') AND username = 'riley'
                     OR h.name LIKE 'Long name%' AND username = 'riley'
                     OR h.name = 'Attic' AND username IN ('alex', 'casey');
             INSERT INTO ai_connections (id, owner_id, name, provider, agent_id)
                 SELECT gen_random_uuid(), owner_id, 'Your Claude plan', 'claude-plan', id FROM agents;
             INSERT INTO plans (id) SELECT id FROM ai_connections WHERE provider = 'claude-plan';
             INSERT INTO ai_connections (id, owner_id, name, provider, api_key)
                 SELECT gen_random_uuid(), id, taken, 'openai', 'key' FROM users,
                     (VALUES ('alex', 'your claude plan'), ('alex', 'Your Claude plan 2'),
                         ('riley', 'YOUR CLAUDE PLAN (ATTIC)'), ('riley', 'Your Claude plan'))
                         AS names (who, taken)
                 WHERE username = who",
        )
        .await;
    database.run(&format!("CREATE VIEW {view}")).await;
    place.home.start_server_again().await;
    let names =
        "SELECT string_agg(username || ': ' || name, E'\\n' ORDER BY username, name COLLATE \"C\")
        FROM ai_connections c JOIN users u ON u.id = owner_id
            JOIN plan_logins l ON plan_id = c.id
        WHERE provider = 'claude-plan' AND NOT own_folder AND l.id = c.id";
    let names = place.home.database.text(names).await;
    let long = "Your Claude plan (Long name Long name Long name Long name L";
    let expected = [
        "alex: Your Claude plan 3".into(),
        "casey: Your Claude plan".into(),
        "riley: Your Claude plan (Attic) 2".into(),
        "riley: Your Claude plan (Cellar)".into(),
        format!("riley: {} 2", &long[..56]),
        format!("riley: {long})"),
    ];
    assert_eq!(names.lines().collect::<Vec<_>>(), expected);
}

#[tokio::test]
async fn claude_code_hears_of_the_files_of_a_prompt() {
    let place = Place::new().await;
    let riley = &place.home.riley;
    let plan = place.sign_in("login").await;
    place.plan(|plan| plan["signedIn"] == true).await;
    let mut new = place.new_session(&plan, "Look at this");
    new["files"] = json!([sent_file(riley, "notes.log", "planted").await]);
    let added = done(riley.post("/sessions", new).await).await;
    let session = format!("/sessions/{}", added["id"].as_str().unwrap());
    // The stand-in repeats the last part of what it heard.
    let said = place.hears(&session, "heard").await;
    let path = said.split("Attached file: ").nth(1).unwrap_or_default();
    assert!(
        path.starts_with("/workspace/.swarm-files/msg_") && path.contains("/notes.log\n"),
        "{said}"
    );
    // Also in a conversation that goes on.
    let file = sent_file(riley, "later.log", "planted").await;
    let prompt = json!({ "text": "And this", "files": [file] });
    done(riley.post(&format!("{session}/prompts"), prompt).await).await;
    place.hears(&session, "/later.log").await;
    // And it sees pictures. This one is a single pixel.
    let picture = "R0lGODdhAQABAIAAAP///wAAACwAAAAAAQABAAACAkQBADs=";
    let contents = BASE64_STANDARD.decode(picture).unwrap();
    let file = sent_file(riley, "dot.gif", contents).await;
    let prompt = json!({ "text": "Look", "files": [file] });
    done(riley.post(&format!("{session}/prompts"), prompt).await).await;
    let said = place.hears(&session, "/dot.gif").await;
    assert!(said.contains(&format!("[image/gif {picture}]")), "{said}");
}

/// Such as one that a command in the sandbox took out of a video.
#[tokio::test]
async fn claude_code_sees_a_picture_from_its_sandbox() {
    let place = Place::new().await;
    let plan = place.sign_in("login").await;
    place.plan(|plan| plan["signedIn"] == true).await;
    let session = place.start(&plan, "Hello").await;
    place.said(&session, 1).await;
    // A single pixel.
    let picture = "R0lGODdhAQABAIAAAP///wAAACwAAAAAAQABAAACAkQBADs=";
    let make = json!({ "command": format!("echo {picture} | base64 -d > frame.gif") });
    place
        .prompt(&session, &format!("claude: TOOL shell {make}"))
        .await;
    place.allow_question(&session, 1).await;
    place.said(&session, 2).await;
    place
        .prompt(&session, r#"claude: TOOL read {"path":"frame.gif"}"#)
        .await;
    let said = place.said(&session, 3).await;
    assert!(said.contains(&format!("[image/gif {picture}]")), "{said}");
}

/// Claude Code keeps its own copy of a conversation, and would send the picture in every turn.
#[tokio::test]
async fn a_picture_that_anthropic_refuses_ends_no_session() {
    let place = Place::new().await;
    let riley = &place.home.riley;
    let plan = place.sign_in("login").await;
    place.plan(|plan| plan["signedIn"] == true).await;
    place
        .in_daemon(&format!("touch {}/blind", place.config(&plan).await))
        .await;
    let picture = BASE64_STANDARD
        .decode("R0lGODdhAQABAIAAAP///wAAACwAAAAAAQABAAACAkQBADs=")
        .unwrap();
    let prompt = async |session: &str, prompt: Value| {
        done(riley.post(&format!("{session}/prompts"), prompt).await).await;
    };
    // In a conversation that goes on, and as the very first thing in one.
    for turns in [2, 1] {
        let file = sent_file(riley, "dot.gif", picture.clone()).await;
        let mut new = place.new_session(&plan, if turns == 2 { "Hello" } else { "Look" });
        if turns == 1 {
            new["files"] = json!([file]);
        }
        let added = done(riley.post("/sessions", new).await).await;
        let session = format!("/sessions/{}", added["id"].as_str().unwrap());
        if turns == 2 {
            place.hears(&session, "heard: Hello").await;
            prompt(&session, json!({ "text": "Look", "files": [file] })).await;
        }
        // It answers in the same turn, and the history says that it didn't see the picture.
        let said = place.said(&session, turns).await;
        assert!(said.contains("[A picture was here."), "{said}");
        let entries = place.until(&session, |all| of(all, "ended").len() >= turns);
        let entries = entries.await;
        let retries = of(&entries, "retry");
        assert_eq!(retries.len(), 1, "{entries:?}");
        assert_eq!(retries[0]["pictures"], true);
        let problem = retries[0]["problem"].as_str().unwrap();
        assert!(problem.contains("Could not process image"), "{problem}");
        // The copy that Claude Code goes on with still has the rest.
        prompt(&session, json!({ "text": "claude: RECALL" })).await;
        let said = place.said(&session, turns + 1).await;
        assert!(said.starts_with("Earlier: ") && !said.contains("[image/"));
        assert_eq!(said.contains("Hello"), turns == 2, "{said}");
    }
}

/// Claude Code works in steps of its own, and asks Anthropic right after it got a result.
#[tokio::test]
async fn claude_code_gets_no_result_while_the_sandbox_is_gone() {
    let (place, plan) = Place::signed_in().await;
    let session = place.start(&plan, "Hello").await;
    place.said(&session, 1).await;
    let command = json!({ "command": "sleep 4251" });
    let subagent = json!({
        "agent": "general", "description": "Helps", "prompt": format!("claude: TOOL shell {command}")
    });
    for (count, prompt) in [
        (1, format!("claude: TOOL subagent {subagent}")),
        (2, format!("claude: TOOL shell {command}")),
    ] {
        place.prompt(&session, &prompt).await;
        place.allow_question(&session, count).await;
    }
    let shown = place.home.riley.json(&session).await;
    let sandbox = format!("/sandboxes/{}", shown["sandboxId"].as_str().unwrap());
    let sleeping = "ps -o args | grep -c '^sleep 4251'; true";
    let both = async {
        while place.home.inside(&sandbox, sleeping).await != "2" {
            sleep(Duration::from_millis(200)).await;
        }
    };
    timeout(Duration::from_secs(30), both).await.unwrap();

    // It never comes back, so nobody tells the agent to stop either.
    let results =
        "cat ~/.swarm-daemon/claude-plans/*/config/projects/*/*.jsonl | grep -c tool_result; true";
    let before = place.in_daemon(results).await;
    let container = place.home.container(&sandbox).await;
    docker(&["rm", "-fv", &container]).await;
    sleep(Duration::from_secs(8)).await;
    assert_eq!(place.in_daemon(results).await, before);
    let stop = format!("{session}/stop");
    done(place.home.riley.post(&stop, json!({})).await).await;
    let idle = |session: &Value| session["state"] == "idle" && session["stopping"] == false;
    place.home.riley.wait_within(PATIENCE, &session, idle).await;
    assert_eq!(place.in_daemon(results).await, before);
}

#[tokio::test]
async fn riley_signs_in_to_claude_and_nobody_else_can() {
    let place = Place::new().await;
    let Home { alex, riley, .. } = &place.home;
    let alex_person = person(alex, "alex").await;
    set_access(alex, &place.home.settings, &alex_person, true).await;
    let (sign_in, mut page) = place.open_sign_in(riley, "plan").await;
    let running = json!({ "running": true });
    assert_eq!(riley.json(&sign_in).await, running);

    // An administrator, a stranger, and Riley's own browser as a device or from another site.
    let new = json!({ "account": "plan", "size": size() });
    let shown = format!("{sign_in}/show");
    for stranger in [alex, &Browser::new(&place.home.server, "")] {
        for answer in [
            stranger.get(&sign_in).await,
            stranger.post(&sign_in, new.clone()).await,
            stranger.post(&shown, show("page")).await,
            stranger.delete(&sign_in).await,
            stranger
                .post(&page.input, page.typed(page.at, "right\r"))
                .await,
        ] {
            let status = answer.status().as_u16();
            assert!([401, 404, 410].contains(&status), "{status}");
        }
    }
    for path in [&sign_in, &shown] {
        let device = format!("{}/api/device{path}", riley.url);
        let device = riley.client.post(device).json(&new).send().await.unwrap();
        assert!(!device.status().is_success());
        let site = riley.client.post(format!("{}/api{path}", riley.url));
        let site = site.header("sec-fetch-site", "cross-site").json(&new);
        assert_eq!(
            site.send().await.unwrap().status(),
            StatusCode::FORBIDDEN,
            "{path}"
        );
    }
    // Only the ways that we know, and never a command.
    for account in ["setup-token", "--sso", "", "plan --console"] {
        let odd = json!({ "account": account, "size": size() });
        assert!(riley.post(&sign_in, odd).await.status().is_client_error());
    }

    // Without digits, because the times and IDs in a log can have any few of them by chance.
    let code = "typedByRiley";
    // A wrong code. Riley sees what Claude Code says about it, and starts again.
    page.type_in(riley, &format!("wrong-{code}\r")).await;
    page.until(riley, "That code isn't valid.").await;
    assert_eq!(page.end().await, Some(json!({ "exit": 1 })));
    assert_eq!(riley.json(&sign_in).await, json!({ "running": false }));
    let (_, mut page) = place.open_sign_in(riley, "sso").await;
    // On the phone it is still the same one, whatever kind that asks for.
    done(riley.post(&sign_in, new).await).await;
    let phone = Browser::new(&place.home.server, "phone");
    done(phone.sign_in("riley", PASSWORD).await).await;
    assert_eq!(phone.json(&sign_in).await, running);
    let mut other = Page::open(&phone, &sign_in, show("phone")).await;
    let seen = other.until(&phone, "prompted > ").await;
    assert_eq!(page.end().await, Some(json!({ "moved": true })));
    let link = seen.split("visit: ").nth(1).unwrap().replace("\r\n", "");
    assert!(
        link.starts_with("https://claude.ai/oauth/authorize?kind=sso&state=0123"),
        "{link}"
    );
    assert!(link.contains("&end=1"), "{link}");

    // Looking at it gives Riley their full time again.
    let change = "UPDATE plan_logins SET signing_in_until = now() + interval '20 seconds'";
    place.home.database.run(change).await;
    drop(other);
    let mut other = Page::open(&phone, &sign_in, show("phone")).await;
    let left = "SELECT max(signing_in_until) > now() + interval '14 minutes' FROM plan_logins";
    let extended = async {
        while place
            .home
            .database
            .text(&format!("SELECT ({left})::text"))
            .await
            != "true"
        {
            sleep(Duration::from_millis(100)).await;
        }
    };
    timeout(Duration::from_secs(10), extended).await.unwrap();
    other.type_in(&phone, &format!("right-{code}\r")).await;
    assert_eq!(other.end().await, Some(json!({ "exit": 0 })));
    let plan = place.plan(|plan| plan["signedIn"] == true).await;
    assert_eq!(plan["login"], true);
    assert_eq!(alex.json("/claude-plans").await, json!([]));

    // Nothing of it is anywhere else.
    let dump = "SELECT string_agg(query_to_xml(format('SELECT * FROM %I', tablename), true, true, '')::text, '')
        FROM pg_tables WHERE schemaname = 'public'";
    let tables = place.home.database.text(dump).await;
    assert!(tables.contains("riley"));
    let logs = [
        tables,
        place.home.server.log(),
        place.home.worker_files.log.text(),
    ];
    // Also the way the page sends it.
    let encoded = BASE64_STANDARD.encode(code);
    assert!(
        BASE64_STANDARD
            .encode(format!("right-{code}\r"))
            .contains(&encoded)
    );
    for marker in [
        code,
        &encoded,
        LOGIN,
        "0123456789abcdef0123456789abcdef",
        "authorize",
    ] {
        for log in &logs {
            let found: Vec<_> = log
                .match_indices(marker)
                .map(|(at, _)| log[..at].chars().rev().take(80).collect::<String>())
                .map(|before| before.chars().rev().collect::<String>())
                .collect();
            assert!(found.is_empty(), "{marker} was kept after {found:?}");
        }
    }

    // Changing the mind about a new sign-in keeps the login from before.
    let (_, mut page) = place.open_sign_in(riley, "plan").await;
    done(riley.delete(&sign_in).await).await;
    page.end().await;
    let kept = place.plan(|plan| plan["signedIn"] == true).await;
    assert_eq!(kept["signingOut"], false);
}

/// Claude Code can delete the old login before it saves another, and can be stopped at any moment.
#[tokio::test]
async fn a_sign_in_that_is_not_finished_changes_nothing() {
    let place = Place::new().await;
    let plan = place.sign_in_as("Your Claude plan", "alex").await;
    place.keeps_its_login(&plan).await;
}

#[tokio::test]
async fn a_plan_from_before_keeps_its_login_too() {
    let place = Place::new().await;
    let plan = place.sign_in_from_before().await;
    place.keeps_its_login(&plan).await;
}

impl Place {
    /// Tries to sign in again to this plan of "alex" in every way that must not count.
    async fn keeps_its_login(&self, plan: &str) {
        let riley = &self.home.riley;
        let who = "claude: WHO";
        let session = self.start_with(plan, "Penguins").await;
        self.said(&session, 1).await;
        let turns = Cell::new(1);
        let login = format!("/new/{}-", self.login(plan).await);
        let is_left = async || {
            let files = self.files().await;
            files.contains("/new/first-") || files.contains(&login)
        };
        // Only a daemon that starts again reads everything from the disk.
        let restart = async || drop(docker(&["kill", &self.daemon().await]).await);
        let is_kept = async |after: &str| {
            println!("{after}");
            self.plan_with(plan, |plan| plan["usable"] == true).await;
            self.prompt(&session, who).await;
            turns.set(turns.get() + 1);
            let said = self.said(&session, turns.get()).await;
            assert!(said.starts_with("alex heard: Penguins"), "{after}: {said}");
            assert!(!is_left().await, "{after}");
        };
        let name = "Your Claude plan";
        for (stuck, says) in [
            ("between", "The old login is gone"),
            ("almost", "The new login is there"),
        ] {
            for by in ["Riley", "the daemon"] {
                let (sign_in, mut page) = self.open_sign_in_to(riley, name, "plan").await;
                page.type_in(riley, &format!("right-new {stuck}\r")).await;
                page.until(riley, says).await;
                match by {
                    "Riley" => drop(done(riley.delete(&sign_in).await).await),
                    _ => restart().await,
                }
                assert_ne!(page.end().await, Some(json!({ "exit": 0 })));
                let left = is_left().await;
                if by == "Riley" {
                    restart().await;
                }
                is_kept(&format!("{stuck}, stopped by {by}")).await;
                // Nothing could delete it before the daemon started again.
                assert!(left);
            }
        }
        // Claude Code says that it worked, but the disk was full.
        for lost in ["unsaved", "empty"] {
            let (_, mut page) = self.open_sign_in_to(riley, name, "plan").await;
            page.type_in(riley, &format!("right-new {lost}\r")).await;
            let end = page.end().await;
            let left = is_left().await;
            restart().await;
            is_kept(lost).await;
            assert_eq!((end, left), (Some(json!({ "exit": 1 })), false));
        }
        // One that is finished takes its place, and nothing else in the folder changes.
        let config = match self.files().await.contains("/claude/config/") {
            true => "~/.swarm-daemon/claude/config".into(),
            false => self.config(plan).await,
        };
        self.in_daemon(&format!("echo mine > {config}/settings.json"))
            .await;
        let copies = format!("find {config}/projects -type f | sort");
        let before = self.in_daemon(&copies).await;
        assert!(!before.is_empty());
        self.sign_in_as(name, "new").await;
        assert_eq!(self.in_daemon(&copies).await, before);
        let settings = format!("cat {config}/settings.json");
        assert_eq!(self.in_daemon(&settings).await, "mine");
        self.prompt(&session, who).await;
        self.hears(&session, "new heard: Penguins").await;
    }
}

#[tokio::test]
async fn an_account_that_pays_for_each_use_replaces_no_plan() {
    let place = Place::new().await;
    let riley = &place.home.riley;
    let plan = place.sign_in_as("Your Claude plan", "alex").await;
    let session = place.start_with(&plan, "Penguins").await;
    place.said(&session, 1).await;
    let (_, mut page) = place.open_sign_in(riley, "console").await;
    page.type_in(riley, "right\r").await;
    let end = page.end().await;
    docker(&["kill", &place.daemon().await]).await;
    let kept = place.plan(|plan| plan["usable"] == true).await;
    assert_eq!(kept["signedIn"], true);
    assert!(!place.files().await.contains("/.claude.json"));
    place.prompt(&session, "claude: WHO").await;
    place.hears(&session, "alex heard: Penguins").await;
    // The page has words for this one.
    assert_eq!(end, Some(json!({ "exit": 64 })));
}

/// Claude Code would go on with the key, so it signs out of that first, only in this folder.
#[tokio::test]
async fn an_old_key_goes_before_a_plan_comes() {
    let place = Place::new().await;
    let riley = &place.home.riley;
    let plan = place.sign_in_with_old_key().await;
    place.plan(|plan| plan["problem"].is_string()).await;
    let other = place.sign_in_as("Work", "work").await;
    // Whoever is signed in there, any `auth logout` would delete this.
    place
        .by_claude_code(&other, "login --console", "Signed in.")
        .await;
    let others = place.sign_in_as("Team", "team").await;
    let look = async |plan: &str| {
        let own = format!("~/.swarm-daemon/claude-plans/{}", place.login(plan).await);
        let files = format!(
            "find {own} -type f | sort | while read one; do stat -c '%n %i %Y' $one; md5sum $one; done"
        );
        place.in_daemon(&files).await
    };
    let before = [look(&other).await, look(&others).await];
    assert!(before[0].contains("/.claude.json") && before[1].contains("/.credentials.json"));

    // Nothing is signed out before the new login is there.
    let (sign_in, mut page) = place.open_sign_in(riley, "plan").await;
    page.type_in(riley, "right-new almost\r").await;
    page.until(riley, "The new login is there").await;
    let key = format!("/{}/config/.claude.json", place.login(&plan).await);
    assert!(place.files().await.contains(&key));
    done(riley.delete(&sign_in).await).await;
    page.end().await;
    assert!(place.files().await.contains(&key));

    place.sign_in_as("Your Claude plan", "alex").await;
    assert!(!place.files().await.contains(&key));
    assert_eq!([look(&other).await, look(&others).await], before);
    let session = place.start_with(&plan, "Penguins").await;
    place.said(&session, 1).await;
    place.prompt(&session, "claude: WHO").await;
    place.hears(&session, "alex heard: Penguins").await;
}

/// Claude Code only hears from Anthropic after Riley had to stop, and nothing but force ends it.
#[tokio::test]
async fn nobody_is_signed_in_after_they_had_to_stop() {
    let place = Place::new().await;
    let Home {
        alex,
        riley,
        settings,
        ..
    } = &place.home;
    let account = person(alex, "riley").await;
    let phone = Browser::new(&place.home.server, "phone");
    let has_login = async || place.files().await.contains("/.credentials.json");
    let gone = |all: &Value| *all == json!([]);

    for stop in [
        "cancel",
        "access",
        "sign out of Claude",
        "daemon",
        "browser",
        "password",
        "machine",
    ] {
        println!("{stop}");
        done(phone.sign_in("riley", PASSWORD).await).await;
        let (sign_in, mut page) = place.open_sign_in(&phone, "plan").await;
        // Docker can take longer to start something than the approval takes.
        let mut end_daemon = place
            .ready_in_daemon("pkill -f 'swarm-daemon[.]mjs$'")
            .await;
        page.type_in(&phone, "right-late\r").await;
        page.until(&phone, "Checking the code").await;
        match stop {
            "cancel" => drop(done(phone.delete(&sign_in).await).await),
            "sign out of Claude" => {
                let plan = sign_in.strip_suffix("/sign-in").unwrap();
                done(phone.delete(plan).await).await;
            }
            "access" => set_access(alex, settings, &account, false).await,
            "machine" => drop(done(alex.delete(settings).await).await),
            "daemon" => {
                let go = end_daemon.stdin.as_mut().unwrap();
                go.write_all(b"\n").await.unwrap();
            }
            "browser" => drop(done(phone.post("/sign-out", Value::Null).await).await),
            _ => {
                let link = create_link(alex, &account).await;
                done(riley.post(&link, choice("", PASSWORD)).await).await;
            }
        }
        // It never says that this worked.
        assert_ne!(page.end().await, Some(json!({ "exit": 0 })), "{stop}");
        // Longer than the approval takes.
        sleep(Duration::from_secs(7)).await;
        assert!(!has_login().await, "signed in after: {stop}");
        if ["cancel", "access", "sign out of Claude", "machine"].contains(&stop) {
            let riley = if stop == "machine" { &phone } else { riley };
            riley.wait_within(PATIENCE, "/claude-plans", gone).await;
            let plan = sign_in.split('/').nth(2).unwrap();
            assert!(!place.files().await.contains(plan), "{stop}");
        }
        if stop == "access" {
            set_access(alex, settings, &account, true).await;
        }
    }
}

#[tokio::test]
async fn a_late_approval_counts_if_nobody_stopped_it() {
    let place = Place::new().await;
    let riley = &place.home.riley;
    let (sign_in, mut page) = place.open_sign_in(riley, "plan").await;
    page.type_in(riley, "right-late\r").await;
    page.until(riley, "Checking the code").await;
    // Riley's phone goes to sleep in the meantime.
    drop(page);
    place.plan(|plan| plan["signedIn"] == true).await;
    assert!(place.files().await.contains("/.credentials.json"));
    assert_eq!(riley.json(&sign_in).await, json!({ "running": false }));
}

/// The lines that weren't there before.
fn newer(now: &str, before: &str) -> String {
    let new = now.lines().filter(|line| !before.contains(line));
    new.collect::<Vec<_>>().join("\n")
}

/// OpenCode has the conversation, and gives each service all of it. Only what the model of
/// another service thought doesn't reach Claude Code. The plugin says so before the change.
#[tokio::test]
async fn a_conversation_goes_on_from_and_to_a_claude_plan() {
    let (place, plan) = Place::signed_in().await;
    let key = place.connect().await;
    let riley = &place.home.riley;
    let choose = async |session: &str, connection: &str, seen: i32| {
        let chosen = json!({ "aiConnectionId": connection, "model": "opus", "choices": seen });
        let path = format!("{session}/ai-connection");
        done(riley.by_device(&path, chosen).await).await;
    };
    let dot = "R0lGODdhAQABAIAAAP///wAAACwAAAAAAQABAAACAkQBADs=";
    let copies = format!("cat {}/projects/*/*.jsonl", place.config(&plan).await);
    let asked = || {
        let all = place.download.asked.lock().unwrap();
        all.last().unwrap()["messages"].to_string()
    };
    for (first, second, prefix) in [(&plan, &key, "claude: "), (&key, &plan, "")] {
        let session = place.start(first, "Remember the penguins").await;
        place.said(&session, 1).await;
        place
            .prompt(&session, &format!("{prefix}THINK a planted thought"))
            .await;
        place.said(&session, 2).await;
        let input = json!({ "command": "echo tool-$((40 + 2))" });
        let tool = format!("{prefix}TOOL shell {input}");
        place.prompt(&session, &tool).await;
        place.allow_question(&session, 1).await;
        place.said(&session, 3).await;
        let picture = sent_file(riley, "dot.gif", BASE64_STANDARD.decode(dot).unwrap()).await;
        let prompt = json!({ "text": "Look at the dot", "files": [picture] });
        done(riley.post(&format!("{session}/prompts"), prompt).await).await;
        place.said(&session, 4).await;
        let earlier = place.in_daemon(&copies).await;

        choose(&session, second, 0).await;
        place.prompt(&session, "What do you know?").await;
        let said = place.said(&session, 5).await;
        let is_claude = second == &plan;
        assert_eq!(said.contains("What do you know?"), is_claude, "{said}");
        let heard = match is_claude {
            true => newer(&place.in_daemon(&copies).await, &earlier),
            false => asked(),
        };
        for known in ["Remember the penguins", "Thought about it", "tool-42", dot] {
            assert!(heard.contains(known), "{known}: {heard}");
        }
        // Once in the prompt, and once more as what the model thought.
        let thoughts = heard.matches("a planted thought").count();
        assert_eq!(thoughts, if is_claude { 1 } else { 2 }, "{heard}");

        // And back, where it also knows what happened in between.
        place.prompt(&session, "Remember the seals").await;
        place.said(&session, 6).await;
        let earlier = place.in_daemon(&copies).await;
        choose(&session, first, 1).await;
        place.prompt(&session, "What do you know now?").await;
        let said = place.said(&session, 7).await;
        assert_eq!(said.contains("What do you know now?"), !is_claude, "{said}");
        let heard = match is_claude {
            true => asked(),
            false => {
                let new = newer(&place.in_daemon(&copies).await, &earlier);
                // Its own part of the conversation is still there, so it only needs the rest.
                assert!(!new.contains("Remember the penguins"), "{new}");
                format!("{earlier}{new}")
            }
        };
        for known in [
            "Remember the penguins",
            "tool-42",
            dot,
            "Remember the seals",
        ] {
            assert!(heard.contains(known), "{known}: {heard}");
        }
        let entries = place
            .until(&session, |all| of(all, "ended").len() >= 7)
            .await;
        let changes = of(&entries, "model");
        let changes: Vec<_> = changes.iter().map(|one| &one["connection"]).collect();
        assert_eq!(changes.len(), 2);
        assert!(changes.contains(&&json!("Work")), "{changes:?}");

        // Each answer counts for the service that gave it.
        let id = session.rsplit('/').next().unwrap();
        let count = |connection: &str| {
            format!(
                "SELECT coalesce(sum(answers), 0)::text FROM usage WHERE session_id = '{id}'
                     AND connection_id = '{connection}'"
            )
        };
        let counted = async {
            loop {
                let first: i64 = place
                    .home
                    .database
                    .text(&count(first))
                    .await
                    .parse()
                    .unwrap();
                let second: i64 = place
                    .home
                    .database
                    .text(&count(second))
                    .await
                    .parse()
                    .unwrap();
                // One is for the tool, and OpenCode may count one for the title.
                if first >= 6 && second == 2 {
                    return;
                }
                sleep(Duration::from_millis(200)).await;
            }
        };
        timeout(Duration::from_secs(PATIENCE), counted)
            .await
            .unwrap();
    }
}

/// Someone who loses access to a host also loses their login there, without a sign-out of their
/// own. If they get access back, nothing goes to the service from before.
#[tokio::test]
async fn a_prompt_for_a_plan_that_is_gone_reaches_no_other_service() {
    let (place, plan) = Place::signed_in().await;
    let key = place.connect().await;
    let input = json!({ "command": "true" });
    let session = place.start(&key, &format!("TOOL shell {input}")).await;
    place
        .until(&session, |all| !of(all, "asks").is_empty())
        .await;
    let chosen = json!({ "aiConnectionId": plan, "model": "opus", "choices": 0 });
    let path = format!("{session}/ai-connection");
    done(place.home.riley.by_device(&path, chosen).await).await;
    place.prompt(&session, "Only for Claude").await;
    let lose = "UPDATE plan_logins SET signing_out = true";
    place.home.database.run(lose).await;
    let entries = place
        .until(&session, |all| !of(all, "dropped").is_empty())
        .await;
    let problem = of(&entries, "dropped")[0]["problem"].as_str().unwrap();
    assert!(problem.contains("was disconnected"), "{problem}");
    place.allow_question(&session, 1).await;
    place.said(&session, 1).await;
    sleep(Duration::from_secs(3)).await;
    let asked = format!("{:?}", place.download.asked.lock().unwrap());
    assert!(!asked.contains("Only for Claude"));
}
