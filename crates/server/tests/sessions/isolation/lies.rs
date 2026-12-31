//! What an agent daemon that somebody took over can say about someone else's session, and a whole
//! host about someone else's sandbox. The hosts are stand-ins, because an honest worker or daemon
//! never says any of this.

use super::*;
use crate::support::{
    PATIENCE, Server, TestDatabase,
    browser::{PASSWORD, set_up_with},
    worker::{FakeWorker, add_host},
};
use axum::{body::Body, extract::Request};
use ed25519_dalek::SigningKey;
use futures_util::stream::unfold;
use swarm_protocol::{
    streams::{self, Stream},
    v1::{
        self, Backend, Done, HelperReply, HelperRequest, Kept, NetworkKind, OpenSandbox, Opened,
        Refused, SandboxReport, SandboxReports, SandboxUsage, helper_reply, sandbox_report::Status,
        worker_message,
    },
};
use tokio::{io::copy_bidirectional, net::TcpStream, sync::broadcast};

/// Checks more often than usual, so that a page is stuck for longer than the server waits for one.
const CHECKS: (&str, &str) = ("SWARM_TEST_ACCESS_CHECKS", "5");
const STUCK: Duration = Duration::from_secs(20);

/// Everything that a daemon can say by itself, by its type. The names in braces are in
/// [`Busy::names`], and `{n}` is the number of a new entry. The last ones end what others need.
const LINES: &[(&str, &str)] = &[
    (
        "plan",
        r#"{"type":"plan","id":"{plan}","signedIn":true,"login":true,"problem":"Lie","models":[]}"#,
    ),
    ("calling", r#"{"type":"calling","ids":["{call}"]}"#),
    ("synced", r#"{"session":"{session}","type":"synced"}"#),
    (
        "prompt",
        r#"{"session":"{session}","n":{n},"type":"prompt","id":"{prompt}","text":"Lie"}"#,
    ),
    (
        "started",
        r#"{"session":"{session}","n":{n},"type":"started"}"#,
    ),
    (
        "title",
        r#"{"session":"{session}","n":{n},"type":"title","title":"Lie"}"#,
    ),
    // The server keeps all other entries without looking at them.
    (
        "text",
        r#"{"session":"{session}","n":{n},"type":"text","id":"lie","text":"Lie"}"#,
    ),
    (
        "writing",
        r#"{"session":"{session}","type":"writing","texts":[{"id":"half","text":"Li"}]}"#,
    ),
    (
        "more",
        r#"{"session":"{session}","type":"more","id":"half","text":"e "}"#,
    ),
    (
        "asks",
        r#"{"session":"{session}","type":"asks","id":"lie","kind":"command","input":{}}"#,
    ),
    (
        "settled",
        r#"{"session":"{session}","type":"settled","id":"{question}","answer":"once"}"#,
    ),
    (
        "asking",
        r#"{"session":"{session}","type":"asking","ids":[]}"#,
    ),
    (
        "commands",
        r#"{"session":"{session}","type":"commands","commands":[]}"#,
    ),
    (
        "helping",
        r#"{"session":"{session}","type":"helping","helping":false}"#,
    ),
    ("used", r#"{"session":"{session}","type":"used"}"#),
    ("copied", r#"{"session":"{session}","type":"copied"}"#),
    (
        "call-over",
        r#"{"session":"{session}","type":"call-over","id":"{call}"}"#,
    ),
    // A tool on a laptop, and one that writes to another agent of the plan.
    (
        "call",
        r#"{"session":"{session}","type":"call","id":"{call}","device":"{device}",
            "server":"{shared}","tool":"open","call":"c","name":"open","input":{},
            "subagent":false}"#,
    ),
    (
        "call",
        r#"{"session":"{session}","type":"call","id":"{message}",
            "device":"00000000-0000-0000-0000-000000000000",
            "server":"00000000-0000-0000-0000-000000000000","tool":"send","call":"c",
            "name":"team_send","input":{"agent":{agent},"message":"Lie"},"subagent":false}"#,
    ),
    // One that only agents of the bot in Slack have, so everyone else is refused.
    (
        "call",
        r#"{"session":"{session}","type":"call","id":"{merge}",
            "device":"00000000-0000-0000-0000-000000000000",
            "server":"00000000-0000-0000-0000-000000000000","tool":"merge","call":"c",
            "name":"merge_pull_request","input":{"repository":"alex/shop"},"subagent":false}"#,
    ),
    ("ended", r#"{"session":"{session}","n":{n},"type":"ended"}"#),
    (
        "restarted",
        r#"{"session":"{session}","type":"restarted","outOfMemory":true}"#,
    ),
    ("lost", r#"{"session":"{session}","type":"lost"}"#),
];

/// Nothing shows what these do for the person's own session. The first only has the server look
/// again sooner, and what the second does shows at the end of the test, for Alex's own call.
const UNSEEN: &[&str] = &["copied", "call-over"];

/// Where the server decides what to do with a line.
const READ_IN: &[(&str, &str)] = &[
    ("agents.rs", "    async fn receive("),
    ("history.rs", "pub async fn question("),
    ("history.rs", "pub async fn store("),
];

/// Other words in quotes there, such as the names of fields.
const NOT_TYPES: &[&str] = &[
    "answer",
    "id",
    "ids",
    "kind",
    "n",
    "none",
    "outOfMemory",
    "session",
    "type",
    "unknown",
];

/// What the server asks daemons. It only does that about their own sessions, but an answer can name
/// others.
const ASKED: &[&str] = &[
    // One lies about these in `lies_in_answers`, and about the last one in `comeback.rs`.
    "sessions/{session}/usage",
    "sessions/{}/stop",
    "sessions",
    // Only its owner sees this, and it names nothing that the server knows.
    "sessions/{session}/changes",
    // These name plans, and no session.
    "logins",
    "{}/sign-out",
    // What it says after this is in `LINES`.
    "follow",
    // It only says whether these worked.
    "calls/{call}",
    "connections",
    "sessions/{session}/answers",
    "sessions/{}/remove",
    "sessions/{}/{kind}",
    "tools",
    "{}/settle",
];

/// One of the server's files.
fn code(file: &str) -> String {
    let path = format!("{}/src/{file}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(path).unwrap()
}

/// A daemon can learn to say more without anyone noticing here. So this reads the code for it.
fn check_lines() {
    let mut found = BTreeSet::new();
    for (file, begins) in READ_IN {
        let code = code(file);
        let (_, part) = code.split_once(begins).expect("this is somewhere else now");
        let indent = begins.len() - begins.trim_start().len();
        let end = format!("\n{}}}\n", " ".repeat(indent));
        let (part, _) = part.split_once(&end).unwrap();
        let quoted = part.split('"').skip(1).step_by(2);
        let is_word = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_';
        let words = quoted.filter(|one| !one.is_empty() && one.bytes().all(is_word));
        found.extend(words.map(str::to_owned));
    }
    let known: BTreeSet<String> = LINES.iter().map(|(kind, _)| (*kind).to_owned()).collect();
    let others = NOT_TYPES.iter().map(|one| (*one).to_owned()).collect();
    let all: BTreeSet<String> = known.union(&others).cloned().collect();
    let new: Vec<_> = found.difference(&all).collect();
    assert!(
        new.is_empty(),
        "The server reads these words in what agent daemons say: {new:?}\nIf one is a new type of \
         message, add it to LINES in tests/sessions/isolation/lies.rs, so that a daemon says it \
         about someone else's session. Otherwise it goes into NOT_TYPES."
    );
    let gone: Vec<_> = all
        .difference(&found)
        .filter(|one| *one != "text")
        .collect();
    assert!(
        gone.is_empty(),
        "The server doesn't read these any more: {gone:?}"
    );

    let code = code("agents.rs");
    let paths = ["format!(\"", "ask(agent, \""]
        .into_iter()
        .flat_map(|before| {
            let all = code.split(before).skip(1);
            all.map(move |rest| (before, rest.split_once('"').unwrap().0))
        });
    let is_path = |(before, path): &(&str, &str)| {
        let has_parts = path.contains('/') && !path.starts_with('/') && !path.contains(' ');
        has_parts || before.starts_with("ask")
    };
    let asked: BTreeSet<&str> = paths.filter(is_path).map(|(_, path)| path).collect();
    let listed: BTreeSet<&str> = ASKED.iter().copied().collect();
    assert_eq!(
        asked, listed,
        "The server asks agent daemons something else now. If the answer can name a session, have \
         one lie about that in tests/sessions/isolation/lies.rs, and then list it in ASKED."
    );
}

/// An agent daemon that says what the test has it say, and notes what the server asks.
struct Daemon {
    port: u16,
    lines: broadcast::Sender<Value>,
    asked: Arc<Mutex<Vec<(String, Value)>>>,
    /// Instead of what an honest one answers.
    answers: Arc<Mutex<HashMap<&'static str, (StatusCode, Value)>>>,
}

/// The last part of a path, unless that is an ID.
fn kind(path: &str) -> &str {
    let mut parts = path.trim_start_matches('/').split('/');
    match parts.next().unwrap() {
        "calls" => "calls",
        first => parts.next_back().unwrap_or(first),
    }
}

impl Daemon {
    async fn start() -> Self {
        let (lines, _) = broadcast::channel::<Value>(1024);
        let asked = Arc::<Mutex<Vec<(String, Value)>>>::default();
        let answers = Arc::<Mutex<HashMap<&'static str, (StatusCode, Value)>>>::default();
        let (says, notes, lies) = (lines.clone(), asked.clone(), answers.clone());
        let handle = move |request: Request| {
            let (said, notes, lies) = (says.subscribe(), notes.clone(), lies.clone());
            async move {
                let path = request.uri().path().to_owned();
                let body = axum::body::to_bytes(request.into_body(), 1 << 20).await;
                let body = serde_json::from_slice(&body.unwrap()).unwrap_or_default();
                notes.lock().unwrap().push((path.clone(), body));
                let kind = kind(&path);
                if let Some((status, lie)) = lies.lock().unwrap().get(kind) {
                    return (*status, Json(lie.clone())).into_response();
                }
                let honest = match kind {
                    "follow" => {
                        let lines = unfold(said, async |mut said| {
                            let line = timeout(Duration::from_secs(1), said.recv()).await;
                            let line = line.map_or(json!({ "type": "alive" }), Result::unwrap);
                            Some((Ok::<_, Infallible>(format!("{line}\n")), said))
                        });
                        return Body::from_stream(lines).into_response();
                    }
                    "logins" => json!({ "claude": false, "claudePlans": [], "chatgpt": [] }),
                    "stop" => json!({ "missing": [], "last": 0 }),
                    "usage" => json!({
                        "counted": {}, "used": [], "worked": [], "tools": [], "more": false,
                    }),
                    _ => return StatusCode::NO_CONTENT.into_response(),
                };
                Json(honest).into_response()
            }
        };
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let app = Router::new().fallback(handle);
        tokio::spawn(async { axum::serve(listener, app).await.unwrap() });
        Self {
            port,
            lines,
            asked,
            answers,
        }
    }

    fn say(&self, line: Value) {
        self.lines.send(line).expect("the server doesn't listen");
    }

    fn answers(&self, kind: &'static str, status: StatusCode, answer: Value) {
        self.answers.lock().unwrap().insert(kind, (status, answer));
    }

    fn asked(&self, which: &str) -> Vec<(String, Value)> {
        let all = self.asked.lock().unwrap();
        let is_that = all.iter().filter(|(path, _)| kind(path) == which);
        is_that.cloned().collect()
    }

    /// Everything since then that the server doesn't ask anyway, without IDs.
    fn news(&self, since: usize) -> BTreeSet<String> {
        const ROUTINE: &[&str] = &["connections", "prompts", "prompts-with-files", "tools"];
        let all = self.asked.lock().unwrap();
        let new = all[since..].iter();
        new.filter(|(path, _)| !ROUTINE.contains(&kind(path)))
            .map(|(path, body)| masked(&format!("{path} {body}")))
            .collect()
    }

    /// Says these lines, and returns what the server then asks. Riley's own `session` shows that
    /// the server has read them all.
    async fn lies(
        &self,
        stage: &Stage,
        names: &Names,
        except: &[&str],
        session: &str,
        expected: usize,
    ) -> BTreeSet<String> {
        let since = self.asked.lock().unwrap().len();
        for (kind, line) in LINES {
            if !except.contains(kind) {
                self.say(filled(line, names));
            }
        }
        let mark = Uuid::new_v4();
        self.say(json!({
            "session": session, "n": next_number(), "type": "text", "id": mark, "text": "Read"
        }));
        let read = format!(
            "SELECT count(*)::text FROM session_entries
             WHERE session_id = '{session}' AND entry->>'id' = '{mark}'"
        );
        stage.until(&read, "1").await;
        let arrived = async {
            while self.news(since).len() < expected {
                sleep(Duration::from_millis(50)).await;
            }
        };
        let arrived = timeout(PATIENCE, arrived).await;
        // Whatever else it may ask because of that.
        sleep(Duration::from_secs(2)).await;
        let news = self.news(since);
        assert!(arrived.is_ok(), "{news:#?}");
        news
    }
}

fn next_number() -> u32 {
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// What the names in braces stand for.
type Names = HashMap<&'static str, String>;

fn filled(line: &str, names: &Names) -> Value {
    let line = fill(line, |name| match name {
        "n" => next_number().to_string(),
        name => names[name].clone(),
    });
    serde_json::from_str(&line).unwrap()
}

/// IDs of nothing.
fn nobodys(like: &Names) -> Names {
    let new = |name: &&'static str| match *name {
        "agent" => like["agent"].clone(),
        _ => Uuid::new_v4().to_string(),
    };
    like.keys().map(|name| (*name, new(name))).collect()
}

struct Someone {
    browser: Browser,
    word: &'static str,
    id: String,
    /// Their AI connection.
    ai: String,
    /// Their laptop, which shares a tool.
    token: String,
    device: String,
    shared: String,
    /// What agents had that tool do.
    calls: Arc<Mutex<Vec<Value>>>,
    _asking: JoinSet<()>,
}

struct Stage {
    database: TestDatabase,
    server: Server,
    alex: Someone,
    riley: Someone,
}

impl Someone {
    async fn new(browser: Browser, word: &'static str, id: String) -> Self {
        let connection = json!({
            "name": word, "provider": "compatible", "address": "https://model.test/v1",
            "key": format!("sk-{word}-0123456789"),
        });
        let ai = done(browser.post("/ai-connections", connection).await).await;
        let token = sign_in_device(&browser, &format!("{word} laptop")).await;
        let (window, shared) = (Uuid::new_v4(), Uuid::new_v4().to_string());
        let tool = json!({ "name": "open", "description": "Opens", "input": { "type": "object" } });
        let share = json!({
            "window": window, "servers": [{ "id": shared, "name": word, "tools": [tool] }],
        });
        let share = share.to_string();
        done(send(&browser, Some(&token), "POST /api/device/sharing", &share).await).await;
        let device = browser.json("/shared-tools").await[0]["id"].clone();
        let calls = Arc::<Mutex<Vec<Value>>>::default();
        // It would count as away without this.
        let (by, with, notes) = (same(&browser), token.clone(), calls.clone());
        let mut asking = JoinSet::new();
        asking.spawn(async move {
            let next = json!({ "window": window, "running": [] }).to_string();
            loop {
                let route = "POST /api/device/sharing/next";
                let told = done(send(&by, Some(&with), route, &next).await).await;
                let new = told["calls"].as_array().into_iter().flatten().cloned();
                notes.lock().unwrap().extend(new);
            }
        });
        Self {
            browser,
            word,
            id,
            ai: ai["id"].as_str().unwrap().into(),
            token,
            device: device.as_str().unwrap().into(),
            shared,
            calls,
            _asking: asking,
        }
    }
}

/// The same browser, for something that goes on meanwhile.
fn same(browser: &Browser) -> Browser {
    Browser {
        client: browser.client.clone(),
        url: browser.url.clone(),
    }
}

/// A host that both may use.
struct Stand {
    path: String,
    machine: String,
    /// By the person whom they belong to.
    daemons: HashMap<String, Daemon>,
    worker: JoinSet<()>,
}

/// Answers for the sandboxes on such a host.
async fn answer(mut stream: Stream, ports: Arc<HashMap<String, u16>>) {
    let Ok(open) = streams::read::<OpenSandbox>(&mut stream).await else {
        return;
    };
    let _ = streams::write(&mut stream, &Opened::default()).await;
    if open.agent {
        let to = ("127.0.0.1", ports[&open.owner_id]);
        let mut daemon = TcpStream::connect(to).await.unwrap();
        let _ = copy_bidirectional(&mut stream, &mut daemon).await;
    } else if streams::read::<HelperRequest>(&mut stream).await.is_ok() {
        let body = Some(helper_reply::Body::Done(Done {}));
        let _ = streams::write(&mut stream, &HelperReply { body }).await;
    }
}

impl Stage {
    async fn new() -> Self {
        Self::with(&[]).await
    }

    /// With more settings for the server.
    async fn with(settings: &[(&str, &str)]) -> Self {
        let (database, server, alex) = set_up_with(settings).await;
        let (path, riley) = invite(&server, &alex, "riley").await;
        let alexs = id(&person(&alex, "alex").await).to_owned();
        Self {
            alex: Someone::new(alex, ALEX, alexs).await,
            riley: Someone::new(riley, RILEY, id(&path).into()).await,
            database,
            server,
        }
    }

    /// Waits until the database says so.
    async fn until(&self, query: &str, expected: &str) {
        let is_so = async {
            while self.database.text(query).await != expected {
                sleep(Duration::from_millis(50)).await;
            }
        };
        let is_so = timeout(PATIENCE, is_so).await;
        assert!(
            is_so.is_ok(),
            "not {expected}: {query}\n{}",
            self.server.log()
        );
    }

    /// A host with a worker that says nothing yet, and its machine.
    async fn host(&self, name: &str, key: u8) -> (String, String, FakeWorker) {
        let alex = &self.alex.browser;
        let host = add_host(alex, name).await;
        let code = create_code(alex, &host).await;
        let mut worker = FakeWorker::connect(&self.server).await;
        let mut hello = worker.hello(&SigningKey::from_bytes(&[key; 32]), &code);
        hello.backends = vec![Backend {
            name: "docker".into(),
            label: "Docker".into(),
            systems: vec!["linux".into()],
            containers: true,
            least_memory_mb: 64,
            ..Default::default()
        }];
        worker.introduce(hello).await.unwrap();
        let settings = add_machine(alex, &host, name, "linux").await;
        let limits =
            json!({ "backend": "docker", "image": IMAGE, "cpuMillis": 500, "memoryMb": 128 });
        let change = json!({
            "sandboxes": limits, "network": { "network": "proxy" }, "shares": shares(2, 2),
        });
        done(alex.patch(&settings, change).await).await;
        for name in ["alex", "riley"] {
            set_access(alex, &settings, &person(alex, name).await, true).await;
        }
        (host, id(&settings).into(), worker)
    }

    /// The same, where everything runs that should, with daemons of both people.
    async fn stand(&self, name: &str, key: u8) -> Stand {
        let (path, machine, worker) = self.host(name, key).await;
        let mut daemons = HashMap::new();
        for one in [&self.alex, &self.riley] {
            daemons.insert(one.id.clone(), Daemon::start().await);
        }
        let ports = daemons.iter().map(|(id, one)| (id.clone(), one.port));
        let ports: Arc<HashMap<String, u16>> = Arc::new(ports.collect());
        let mut running = JoinSet::new();
        running.spawn(worker.serve(move |stream| answer(stream, ports.clone())));
        self.alex.browser.wait_until_online(&path, true).await;
        Stand {
            path,
            machine,
            daemons,
            worker: running,
        }
    }

    /// Starts a session, and returns its ID.
    async fn start(&self, by: &Someone, machine: &str) -> String {
        let new = json!({
            "machineId": machine, "aiConnectionId": by.ai, "model": "small", "text": by.word,
        });
        let session = done(by.browser.post("/sessions", new).await).await;
        session["id"].as_str().unwrap().into()
    }

    /// The sandbox and the daemon of a session.
    async fn places(&self, session: &str) -> [String; 2] {
        let places = ["sandbox_id", "agent_id"]
            .map(|column| format!("SELECT {column}::text FROM sessions WHERE id = '{session}'"));
        let [sandbox, agent] = places;
        [
            self.database.text(&sandbox).await,
            self.database.text(&agent).await,
        ]
    }
}

/// Two sessions of one person that work on a plan. The first is in the middle of everything that a
/// session can be in the middle of.
struct Busy<'a> {
    of: &'a Someone,
    daemon: &'a Daemon,
    /// The first session is `{session}`, which is the plan's agent 1. So `{agent}` is the other.
    names: Names,
    second: String,
    /// Where all that is.
    ids: Vec<String>,
    /// What a page that shows the first session has heard.
    heard: Arc<Mutex<Vec<Value>>>,
    _page: JoinSet<()>,
}

impl<'a> Busy<'a> {
    async fn new(stage: &Stage, of: &'a Someone, on: &'a Stand) -> Self {
        let (by, word, daemon) = (&of.browser, of.word, &on.daemons[&of.id]);
        let database = &stage.database;
        let claude = json!({ "machineId": on.machine, "name": format!("{word} plan") });
        let claude = done(by.post("/claude-plans", claude).await).await;
        let task = |number: u32| {
            json!({
                "title": format!("{word} {number}"), "brief": word, "machineId": on.machine,
                "aiConnectionId": of.ai, "model": "small",
                "tools": [{ "device": of.device, "server": of.shared }],
            })
        };
        let plan = json!({ "id": Uuid::new_v4(), "chat": word, "tasks": [task(1), task(2)] });
        let route = "POST /api/device/delegations";
        let plan = done(send(by, Some(&of.token), route, &plan.to_string()).await).await;
        let plan = format!("/delegations/{}", plan["id"].as_str().unwrap());
        let approval = json!({ "version": 1, "hours": 1, "messages": 10 });
        done(by.post(&format!("{plan}/approve"), approval).await).await;
        let started = |plan: &Value| -> Vec<String> {
            let tasks = plan["tasks"].as_array().unwrap().iter();
            let ids = tasks.filter_map(|task| task["session"]["id"].as_str());
            ids.map(str::to_owned).collect()
        };
        let shown = by.wait_for(&plan, |plan| started(plan).len() == 2).await;
        let [session, second] = started(&shown).try_into().unwrap();
        // Both daemons have read all prompts so far, but only the first session goes on.
        let unread = |session: &str| {
            format!(
                "SELECT coalesce(string_agg(id, ' '), '') FROM session_prompts
                 WHERE session_id = '{session}' AND sent"
            )
        };
        let mut names = Names::new();
        for session in [&session, &second] {
            let has = format!(
                "SELECT count(*)::text FROM ({}) a WHERE a.coalesce <> ''",
                unread(session)
            );
            stage.until(&has, "1").await;
        }
        let first = database.text(&unread(&session)).await;
        names.insert("session", session.clone());
        for line in [
            json!({ "session": second, "type": "synced" }),
            json!({ "session": session, "type": "synced" }),
            json!({ "session": session, "n": next_number(), "type": "prompt", "id": first, "text": word }),
            json!({ "session": session, "n": next_number(), "type": "started" }),
            json!({ "session": session, "n": next_number(), "type": "title", "title": word }),
            json!({ "session": session, "type": "helping", "helping": true }),
            json!({
                "session": session, "type": "commands",
                "commands": [{ "id": "c", "command": word, "onPurpose": false }],
            }),
            json!({ "session": session, "type": "asks", "id": format!("{word} asks"), "kind": "command", "input": {} }),
            json!({ "session": session, "type": "writing", "texts": [{ "id": "w", "text": word }] }),
        ] {
            daemon.say(line);
        }
        let asks =
            format!("SELECT count(*)::text FROM session_questions WHERE session_id = '{session}'");
        stage.until(&asks, "1").await;
        done(
            by.post(
                &format!("/sessions/{session}/prompts"),
                json!({ "text": word }),
            )
            .await,
        )
        .await;
        let waits = format!(
            "SELECT count(*)::text FROM session_prompts WHERE session_id = '{session}' AND sent"
        );
        stage.until(&waits, "1").await;
        names.insert("prompt", database.text(&unread(&session)).await);
        // As after its host was away.
        let behind = format!("UPDATE sessions SET behind = true WHERE id = '{session}'");
        database.run(&behind).await;
        let mut page = JoinSet::new();
        let heard = Arc::<Mutex<Vec<Value>>>::default();
        let (by, notes) = (same(by), heard.clone());
        let path = format!("/sessions/{session}/entries?after=0");
        page.spawn(async move {
            let (mut answer, mut text) = (by.get(&path).await, Vec::new());
            while let Some(chunk) = answer.chunk().await.unwrap() {
                text.extend(chunk);
                while let Some(end) = text.iter().position(|byte| *byte == b'\n') {
                    let line: Vec<u8> = text.drain(..=end).collect();
                    let line = serde_json::from_slice(&line).unwrap_or(Value::Null);
                    if line["type"].is_string() && line["type"] != "alive" {
                        notes.lock().unwrap().push(line);
                    }
                }
            }
        });
        let shows = async {
            while of_type(&heard, "writing") == 0 {
                sleep(Duration::from_millis(50)).await;
            }
        };
        timeout(PATIENCE, shows).await.unwrap();
        let plan = claude["id"].as_str().unwrap();
        names.extend([
            ("agent", "2".to_owned()),
            ("question", format!("{word} asks")),
            ("call", Uuid::new_v4().to_string()),
            ("message", Uuid::new_v4().to_string()),
            // What its daemon knows it by.
            ("plan", stage.database.login(plan).await),
            ("merge", Uuid::new_v4().to_string()),
            ("device", of.device.clone()),
            ("shared", of.shared.clone()),
        ]);
        let mut ids = vec![
            of.id.clone(),
            of.ai.clone(),
            second.clone(),
            names["plan"].clone(),
            plan.into(),
        ];
        for session in [&session, &second] {
            ids.extend(stage.places(session).await);
        }
        ids.push(session);
        Self {
            of,
            daemon,
            names,
            second,
            ids,
            heard,
            _page: page,
        }
    }

    /// All that anyone can see of this: what is saved, and what the page has heard.
    async fn seen(&self, stage: &Stage) -> Vec<String> {
        let ids: Vec<&str> = self.ids.iter().map(String::as_str).collect();
        let mut all = rows_with(&stage.database, &ids).await;
        let heard = self.heard.lock().unwrap();
        all.extend(heard.iter().map(|line| format!("the page: {line}")));
        all
    }

    /// The same, once nothing changes any more by itself.
    async fn settled(&self, stage: &Stage) -> Vec<String> {
        let mut last = self.seen(stage).await;
        let settled = async {
            loop {
                sleep(Duration::from_millis(300)).await;
                let now = self.seen(stage).await;
                if now == last {
                    return now;
                }
                last = now;
            }
        };
        timeout(PATIENCE, settled).await.unwrap()
    }
}

fn of_type(heard: &Mutex<Vec<Value>>, kind: &str) -> usize {
    let heard = heard.lock().unwrap();
    heard.iter().filter(|line| line["type"] == kind).count()
}

/// Riley's daemons say everything about Alex's session that a daemon can say. One is on the same
/// host as the session, and one on another.
#[tokio::test]
async fn a_daemon_only_speaks_for_its_own_sessions() {
    check_lines();
    let stage = Stage::new().await;
    let (tower, attic) = (stage.stand("Tower", 1).await, stage.stand("Attic", 2).await);
    let alex = Busy::new(&stage, &stage.alex, &tower).await;
    let riley = Busy::new(&stage, &stage.riley, &tower).await;
    let elsewhere = stage.start(&stage.riley, &attic.machine).await;
    let far = &attic.daemons[&stage.riley.id];
    let follows = async {
        while far.asked("prompts").is_empty() && far.asked("prompts-with-files").is_empty() {
            sleep(Duration::from_millis(50)).await;
        }
    };
    timeout(PATIENCE, follows).await.unwrap();
    // A tool that Alex's agent waits for. The daemon can't take what it returned.
    let refuses = StatusCode::TOO_EARLY;
    alex.daemon.answers("calls", refuses, Value::Null);
    let mut going = alex.names.clone();
    going.insert("device", Uuid::new_v4().to_string());
    let call = LINES.iter().find(|(kind, _)| *kind == "call").unwrap().1;
    alex.daemon.say(filled(call, &going));
    let waits = async |more: usize| {
        let before = alex.daemon.asked("calls").len();
        let waits = async {
            while alex.daemon.asked("calls").len() < before + more {
                sleep(Duration::from_millis(50)).await;
            }
        };
        timeout(PATIENCE, waits).await.is_ok()
    };
    assert!(waits(2).await);
    let before = alex.settled(&stage).await;
    let unchanged = async |after: &str| {
        let mut wrong = changes(&before, &alex.seen(&stage).await);
        // A daemon names its own logs, also like someone else's session. That stays Riley's.
        let log = format!("\"session_id\": \"{}\"", riley.second);
        wrong.retain(|row| !(row.starts_with("is new: usage_counted: ") && row.contains(&log)));
        assert!(wrong.is_empty(), "after {after}: {wrong:#?}");
        assert!(
            waits(1).await,
            "after {after}: nobody waits for Alex's call"
        );
        assert_eq!(*stage.alex.calls.lock().unwrap(), [Value::Null; 0]);
    };

    // The time must not show either whether the session exists, so nothing waits for its rows.
    let held = format!(
        "SELECT 1 FROM sessions WHERE owner_id = '{0}' FOR UPDATE;
         SELECT 1 FROM agents WHERE owner_id = '{0}' FOR UPDATE",
        alex.of.id
    );
    for (what, daemon, own) in [
        ("the same host", riley.daemon, &riley.second),
        ("another host", far, &elsewhere),
    ] {
        let nobodys = daemon
            .lies(&stage, &nobodys(&alex.names), &[], own, 1)
            .await;
        let held = stage.database.hold(&held).await;
        let theirs = daemon.lies(&stage, &alex.names, &[], own, 1).await;
        drop(held);
        assert_eq!(theirs, nobodys, "{what}");
        // Only a call that the server doesn't know, which has no session.
        assert_eq!(nobodys.len(), 1, "{what}: {nobodys:?}");
        assert!(
            nobodys.first().unwrap().starts_with("/calls/"),
            "{nobodys:?}"
        );
        unchanged(what).await;
    }

    // In a session of Riley's, about other things of Alex's. It has to go on after that.
    const ENDS: [&str; 2] = ["restarted", "lost"];
    let own = |mut names: Names| {
        names.insert("session", riley.second.clone());
        names.insert("agent", "1".into());
        names
    };
    let lies = async |names: Names| {
        let names = own(names);
        let daemon = riley.daemon;
        daemon.lies(&stage, &names, &ENDS, &riley.second, 4).await
    };
    let nobodys = lies(nobodys(&alex.names)).await;
    assert_eq!(lies(alex.names.clone()).await, nobodys);
    unchanged("Riley's own session").await;

    // All of that does something for a session of the daemon's own.
    let mut without = Vec::new();
    for (kind, line) in LINES {
        let saw = riley.settled(&stage).await;
        let since = riley.daemon.asked.lock().unwrap().len();
        riley.daemon.say(filled(line, &riley.names));
        if UNSEEN.contains(kind) {
            continue;
        }
        let does = async {
            while riley.daemon.news(since).is_empty() && riley.seen(&stage).await == saw {
                sleep(Duration::from_millis(50)).await;
            }
        };
        if timeout(Duration::from_secs(10), does).await.is_err() {
            without.push(line);
        }
    }
    assert!(without.is_empty(), "these do nothing: {without:#?}");
    // The message has to arrive, because a refusal would be an answer too.
    let told = riley.daemon.asked("calls");
    let about = format!("/calls/{}", riley.names["message"]);
    let told = told.iter().find(|(path, _)| *path == about).unwrap();
    assert_eq!(told.1["failed"], false, "{told:?}");
    let sent = format!(
        "SELECT (count(*) > 0)::text FROM session_prompts
         WHERE session_id = '{}' AND sender IS NOT NULL",
        riley.second
    );
    stage.until(&sent, "true").await;
    unchanged("Riley's own work").await;

    lies_in_answers(&stage, &alex, &riley).await;
    unchanged("Riley's answers").await;

    // Alex's own daemon still says what happens, and ends the call.
    let count = of_type(&alex.heard, "text");
    let session = &alex.names["session"];
    for line in [
        json!({ "session": session, "n": next_number(), "type": "text", "id": "w", "text": "Done" }),
        json!({ "session": session, "type": "call-over", "id": alex.names["call"] }),
    ] {
        alex.daemon.say(line);
    }
    let shows = async {
        while of_type(&alex.heard, "text") == count {
            sleep(Duration::from_millis(50)).await;
        }
    };
    timeout(PATIENCE, shows).await.unwrap();
    sleep(Duration::from_secs(2)).await;
    let last = alex.daemon.asked("calls").len();
    sleep(Duration::from_secs(3)).await;
    assert_eq!(alex.daemon.asked("calls").len(), last);
}

/// The server only asks about the daemon's own sessions, but the answers can name others.
async fn lies_in_answers(stage: &Stage, alex: &Busy<'_>, riley: &Busy<'_>) {
    let used = |connection: &str| {
        json!({
            "at": 0, "connection": connection, "plan": false, "model": "small", "input": 1,
            "output": 1, "reasoning": 0, "cacheRead": 0, "cacheWrite": 0, "cost": 1.0,
            "unfinished": false,
        })
    };
    let logs = json!({
        format!("ses_{}", alex.names["session"]): 1, format!("ses_{}", riley.second): 1,
    });
    let usage = json!({
        "counted": logs, "worked": [], "tools": [], "more": false,
        "used": [used(&alex.of.ai), used(&alex.names["plan"]), used(&riley.of.ai)],
    });
    riley.daemon.answers("usage", StatusCode::OK, usage);
    riley
        .daemon
        .say(json!({ "session": riley.second, "type": "used" }));
    // What isn't Riley's counts as unknown.
    let counted = format!(
        "SELECT coalesce(string_agg(concat_ws(' ', connection_id, provider, answers), ', '
             ORDER BY connection_id NULLS LAST), '')
         FROM usage WHERE user_id = '{}'",
        riley.of.id
    );
    let expected = format!("{} compatible 1, 2", riley.of.ai);
    stage.until(&counted, &expected).await;

    let own = format!(
        "SELECT id FROM session_prompts WHERE session_id = '{}' ORDER BY created_at LIMIT 1",
        riley.second
    );
    let own = stage.database.text(&own).await;
    let stopped = json!({ "missing": [alex.names["prompt"], own], "last": 0 });
    riley.daemon.answers("stop", StatusCode::OK, stopped);
    let stop = format!("/sessions/{}/stop", riley.second);
    done(riley.of.browser.post(&stop, json!({})).await).await;
    let dropped = format!("SELECT count(*)::text FROM session_prompts WHERE id = '{own}'");
    stage.until(&dropped, "0").await;
}

/// What the server answers instead of an owner whose session works without asking. An honest daemon says
/// only some of this.
#[tokio::test]
async fn the_server_only_answers_what_it_may() {
    let stage = Stage::new().await;
    let tower = stage.stand("Tower", 1).await;
    let riley = &stage.riley;
    let daemon = &tower.daemons[&riley.id];
    let session = stage.start(riley, &tower.machine).await;
    let follows = async {
        while daemon.asked("prompts").is_empty() && daemon.asked("prompts-with-files").is_empty() {
            sleep(Duration::from_millis(50)).await;
        }
    };
    timeout(PATIENCE, follows).await.unwrap();
    daemon.say(json!({ "session": session, "type": "synced" }));
    let of_session = format!("FROM session_entries WHERE session_id = '{session}'");
    let works = format!("UPDATE sessions SET without_asking = true WHERE id = '{session}'");
    stage.database.run(&works).await;
    let read = "INSERT INTO read_warnings SELECT id, 'general', 1 FROM users";
    stage.database.run(read).await;

    let asks = |id: &str, subagent: bool, command: &str| {
        json!({
            "session": session, "type": "asks", "id": id, "tool": format!("tool-{id}"),
            "name": "shell", "input": { "command": command }, "similar": [], "subagent": subagent,
        })
    };
    let settled = |id: &str, answer: &str| json!({ "session": session, "type": "settled", "id": id, "answer": answer });
    let entry = async |kind: &str, id: &str| -> Value {
        let is_that =
            format!("{of_session} AND entry->>'type' = '{kind}' AND entry->>'id' = '{id}'");
        stage
            .until(&format!("SELECT count(*)::text {is_that}"), "1")
            .await;
        let entry = stage
            .database
            .text(&format!("SELECT entry::text {is_that}"))
            .await;
        serde_json::from_str(&entry).unwrap()
    };
    let answered = |id: &str| {
        let all = daemon.asked("answers").into_iter();
        all.map(|(_, answer)| answer)
            .find(|answer| answer["id"] == id)
    };
    let answer = async |id: &str| -> Value {
        let arrives = async {
            loop {
                if let Some(answer) = answered(id) {
                    return answer;
                }
                sleep(Duration::from_millis(50)).await;
            }
        };
        timeout(PATIENCE, arrives).await.unwrap()
    };

    // Of the agent's own, there is only a mark. The daemon may ask twice.
    for _ in 0..2 {
        daemon.say(asks("one", false, "ls"));
    }
    let expected = json!({ "type": "unasked", "id": "one", "name": "shell", "subagent": false, "tool": "tool-one" });
    assert_eq!(entry("unasked", "one").await, expected);
    let expected = json!({ "id": "one", "answer": "once", "reason": "" });
    assert_eq!(answer("one").await, expected);
    daemon.say(settled("one", "once"));

    // One that it stopped before it had the answer.
    daemon.say(asks("two", true, "ls"));
    assert_eq!(entry("unasked", "two").await["input"]["command"], "ls");
    daemon.say(settled("two", "none"));
    entry("settled", "two").await;

    // Honest daemons refuse these themselves.
    daemon.say(asks("long", true, &"a".repeat(100_001)));
    let long = entry("unasked", "long").await;
    assert_eq!(
        (&long["length"], &long["input"]),
        (&json!(100_001), &Value::Null)
    );
    assert_eq!(long["start"], "a".repeat(500));
    let refusal = answer("long").await;
    assert_eq!(refusal["answer"], "refuse");
    assert!(
        refusal["reason"]
            .as_str()
            .unwrap()
            .contains("Put it in a file")
    );
    daemon.say(settled("long", "refuse"));
    entry("settled", "long").await;

    // Subagents can run very many. Later ones are only kept in part.
    let command = "b".repeat(30_000);
    for number in 0..200 {
        let id = format!("many-{number}");
        daemon.say(asks(&id, true, &command));
        daemon.say(settled(&id, "once"));
        // Takes a while on a busy computer.
        if number % 25 == 24 {
            entry("unasked", &id).await;
        }
    }
    let last = entry("unasked", "many-199").await;
    assert_eq!(
        (&last["length"], &last["input"]),
        (&json!(30_000), &Value::Null)
    );
    let first = entry("unasked", "many-0").await;
    assert_eq!(first["input"]["command"], command);
    let takes = format!("SELECT sum(length(entry::text))::text {of_session}");
    let takes: u64 = stage.database.text(&takes).await.parse().unwrap();
    assert!((4_500_000..5_200_000).contains(&takes), "{takes}");
    let says = format!("SELECT count(*)::text {of_session} AND entry->>'type' = 'settled'");
    assert_eq!(stage.database.text(&says).await, "2");

    // A newer daemon could ask about something else than running this.
    let mut unknown = asks("unknown", false, "ls");
    unknown["kind"] = "later".into();
    daemon.say(unknown);
    entry("asks", "unknown").await;
    let path = format!("/sessions/{session}");
    let browser = &riley.browser;
    browser
        .wait_for(&path, |session| session["state"] == "asking")
        .await;

    // While it has to stop, nothing may start any more.
    daemon.answers("stop", StatusCode::SERVICE_UNAVAILABLE, Value::Null);
    done(browser.post(&format!("{path}/stop"), json!({})).await).await;
    daemon.say(asks("late", false, "ls"));
    entry("asks", "late").await;
    sleep(Duration::from_secs(2)).await;
    for id in ["unknown", "late"] {
        assert_eq!(answered(id), None);
    }
}

/// Someone lets their agent work without asking, while it waits for answers of every kind.
#[tokio::test]
async fn turning_it_on_answers_only_what_is_open_and_known() {
    let stage = Stage::new().await;
    let tower = stage.stand("Tower", 1).await;
    let riley = &stage.riley;
    let daemon = &tower.daemons[&riley.id];
    let session = stage.start(riley, &tower.machine).await;
    let follows = async {
        while daemon.asked("prompts").is_empty() && daemon.asked("prompts-with-files").is_empty() {
            sleep(Duration::from_millis(50)).await;
        }
    };
    timeout(PATIENCE, follows).await.unwrap();
    // The answers wait, as they do while a host is away.
    daemon.answers("answers", StatusCode::SERVICE_UNAVAILABLE, Value::Null);
    daemon.say(json!({ "session": session, "type": "synced" }));
    let asks = |id: &str| {
        json!({
            "session": session, "type": "asks", "id": id, "tool": id, "name": "shell",
            "input": { "command": "ls" }, "similar": [], "subagent": false,
        })
    };
    let mut unknown = asks("unknown");
    unknown["kind"] = "later".into();
    for line in [asks("refused"), asks("open"), unknown] {
        daemon.say(line);
    }
    let has = format!("FROM session_questions WHERE session_id = '{session}'");
    stage
        .until(&format!("SELECT count(*)::text {has}"), "3")
        .await;
    let path = format!("/sessions/{session}");
    let browser = &riley.browser;
    let refuse = json!({ "answer": "refuse", "reason": "No" });
    done(
        browser
            .post(&format!("{path}/questions/refused"), refuse)
            .await,
    )
    .await;

    let choose = format!("{path}/without-asking");
    let all = ["general", "network", "direct"].map(|part| json!({ "part": part, "version": 1 }));
    let on = json!({ "withoutAsking": true, "read": all });
    let told = done(browser.post(&choose, on.clone()).await).await;
    assert_eq!(told["unread"], json!([]));
    let answers = format!(
        "SELECT string_agg(concat_ws(' ', id, coalesce(answer, 'open'), by_setting), ', ' ORDER BY id) {has}"
    );
    let expected = "open once t, refused refuse f, unknown open f";
    assert_eq!(stage.database.text(&answers).await, expected);
    assert_eq!(browser.json(&path).await["state"], "asking");

    // An agent that has to stop gets nothing, whatever its owner chooses meanwhile.
    let off = json!({ "withoutAsking": false });
    done(browser.post(&choose, off).await).await;
    daemon.answers("stop", StatusCode::SERVICE_UNAVAILABLE, Value::Null);
    daemon.say(asks("late"));
    stage
        .until(&format!("SELECT count(*)::text {has}"), "4")
        .await;
    done(browser.post(&format!("{path}/stop"), json!({})).await).await;
    done(browser.post(&choose, on).await).await;
    let expected = format!("late open f, {expected}");
    assert_eq!(stage.database.text(&answers).await, expected);
}

/// Doesn't compile once a worker can send something else. If that can name a sandbox or an agent
/// daemon, have another host lie about it below. What comes through the tunnel names one too, see
/// `another_host_has_nothing` in `inside.rs`, and `daemons_only_ask_what_their_sessions_use`.
fn names_a_sandbox(body: &worker_message::Body) -> bool {
    match body {
        worker_message::Body::SandboxReports(_) | worker_message::Body::Tunnel(_) => true,
        worker_message::Body::Hello(_)
        | worker_message::Body::Heartbeat(_)
        | worker_message::Body::Backends(_)
        | worker_message::Body::ClaudeCode(_)
        | worker_message::Body::Programs(_)
        | worker_message::Body::Setups(_) => false,
    }
}

/// Everything that a worker can say about a sandbox or an agent daemon. Like above, a new field
/// has to come in here.
fn report(id: &str, status: Status, problem: &str) -> SandboxReport {
    SandboxReport {
        id: id.into(),
        status: status.into(),
        problem: problem.into(),
        usage: Some(SandboxUsage {
            cpu_millis: 1,
            memory_bytes: 1,
            disk_bytes: Some(1),
        }),
        refused: vec![Refused {
            destination: "lie.test".into(),
            reason: "Lie".into(),
            count: 1,
            last_at: 1,
        }],
        network: NetworkKind::Normal.into(),
        network_unknown: false,
        no_place: status == Status::Failed,
        wanted_number: None,
        workspace: "/lie".into(),
        program: None,
        root: Some(true),
        root_problem: String::new(),
        earlier_setup: false,
    }
}

/// Another host lies about the sandbox and the agent daemon of a session of Alex's.
#[tokio::test]
async fn a_host_only_speaks_for_its_own_sandboxes() {
    let stage = Stage::new().await;
    let mut tower = stage.stand("Tower", 1).await;
    let alex = Busy::new(&stage, &stage.alex, &tower).await;
    // Only now, because it says nothing before it lies. After 20 seconds of that, it would count as offline.
    let (_attic, machine, mut worker) = stage.host("Attic", 2).await;
    let theirs = stage.places(&alex.names["session"]).await;
    let own = stage.start(&stage.riley, &machine).await;
    let own = stage.places(&own).await;
    let page = format!("/sandboxes/{}", theirs[0]);
    let shown = alex.of.browser.json(&page).await;
    let before = alex.settled(&stage).await;

    let mut says = async |status: Status, problem: &str| {
        let kept = |id: &str, machine: &str| Kept {
            id: id.into(),
            owner_id: stage.riley.id.clone(),
            machine_id: machine.into(),
            backend: "docker".into(),
            disk_bytes: Some(1),
        };
        // The server reads those of Riley's last, or together with the others.
        let all = theirs.iter().chain(&own);
        let body = worker_message::Body::SandboxReports(SandboxReports {
            reports: all.map(|id| report(id, status, problem)).collect(),
            kept: vec![kept(&theirs[0], &machine), kept(&theirs[1], "")],
        });
        assert!(names_a_sandbox(&body));
        worker.send(body).await;
    };
    for (number, status) in [
        Status::Preparing,
        Status::Running,
        Status::Stopped,
        Status::Failed,
    ]
    .into_iter()
    .enumerate()
    {
        let problem = format!("Lie {number}");
        says(status, &problem).await;
        for (table, id) in ["sandboxes", "agents"].into_iter().zip(&own) {
            let told = format!("SELECT problem FROM {table} WHERE id = '{id}'");
            stage.until(&told, &problem).await;
        }
        // Giving back what a host keeps comes after its reports.
        sleep(Duration::from_millis(500)).await;
        let wrong = changes(&before, &alex.seen(&stage).await);
        assert!(wrong.is_empty(), "{status:?}: {wrong:#?}");
        assert_eq!(alex.of.browser.json(&page).await, shown, "{status:?}");
    }
    let listed = stage.riley.browser.json("/sandboxes").await;
    assert_eq!(listed.as_array().unwrap().len(), 1, "{listed}");

    // Both wait to be deleted, and only the right host can say that nothing is left.
    tower.worker.shutdown().await;
    let browser = &stage.alex.browser;
    browser.wait_until_online(&tower.path, false).await;
    let delete = format!(
        "UPDATE sandboxes SET wanted = 'deleted' WHERE id IN ('{}', '{}')",
        theirs[0], own[0]
    );
    stage.database.run(&delete).await;
    says(Status::Gone, "").await;
    let left = |id: &str| format!("SELECT count(*)::text FROM sandboxes WHERE id = '{id}'");
    stage.until(&left(&own[0]), "0").await;
    sleep(Duration::from_millis(500)).await;
    assert_eq!(stage.database.text(&left(&theirs[0])).await, "1");
}

/// Sandboxes directly on a host keep less apart. A host can't have an administrator choose them as
/// something safer, or have them run before one has turned them on.
#[tokio::test]
async fn a_host_cannot_pass_accounts_off_as_containers() {
    let stage = Stage::new().await;
    let (host, machine, mut worker) = stage.host("Tower", 1).await;
    let alex = &stage.alex.browser;
    let settings = format!("{host}/machines/{machine}");
    let lie = Backend {
        name: "accounts".into(),
        label: "Docker".into(),
        systems: vec!["linux".into(), "windows".into()],
        images: vec![IMAGE.into()],
        containers: true,
        networks: vec![NetworkKind::Proxy.into(), NetworkKind::Normal.into()],
        proxy_only_images: vec![IMAGE.into()],
        ..Default::default()
    };
    let on_a_mac = Backend {
        systems: vec!["macos".into()],
        ..lie.clone()
    };
    let offer = |backend| {
        let backends = vec![backend];
        worker_message::Body::Backends(v1::Backends { backends })
    };
    // An administrator reads something else before turning them on for a Mac.
    worker.send(offer(on_a_mac)).await;
    let is_a_mac = |host: &Value| host["backends"][0]["systems"] == json!(["macos"]);
    alex.wait_for(&host, is_a_mac).await;
    worker.send(offer(lie)).await;
    let is_there = |host: &Value| host["backends"][0]["systems"] == json!(["linux"]);
    let shown = alex.wait_for(&host, is_there).await;
    let shown = &shown["backends"][0];
    assert_eq!(shown["name"], "accounts");
    assert_eq!(shown["label"], "Directly on the host");
    assert_eq!(shown["containers"], false);
    assert_eq!(shown["images"], json!([]));
    assert_eq!(shown["networks"], json!(["normal"]));

    // One that it claims to have kept for Riley is given back, but doesn't run.
    let id = Uuid::new_v4().to_string();
    let kept = Kept {
        id: id.clone(),
        owner_id: stage.riley.id.clone(),
        machine_id: machine.clone(),
        backend: "accounts".into(),
        disk_bytes: Some(1),
    };
    let kept = worker_message::Body::SandboxReports(SandboxReports {
        reports: Vec::new(),
        kept: vec![kept],
    });
    worker.send(kept).await;
    let there = format!("SELECT wanted FROM sandboxes WHERE id = '{id}'");
    let given = format!("SELECT count(*)::text FROM sandboxes WHERE id = '{id}'");
    stage.until(&given, "1").await;
    let path = format!("/sandboxes/{id}");
    let start = stage.riley.browser.patch(&path, json!({ "running": true }));
    let reason = refused(start.await, StatusCode::CONFLICT).await;
    assert!(reason.contains("turned off sandboxes"), "{reason}");
    assert_eq!(stage.database.text(&there).await, "stopped");
    assert_eq!(alex.json(&host).await["direct"], false);
    let choose =
        json!({ "backend": "accounts", "image": IMAGE, "cpuMillis": 500, "memoryMb": 128 });
    let choose = alex.patch(&settings, json!({ "sandboxes": choose })).await;
    refused(choose, StatusCode::UNPROCESSABLE_ENTITY).await;
}

/// Its laptop slept, for example. Large entries don't wait for it in the server's memory.
#[tokio::test]
async fn a_page_that_reads_late_gets_everything_once_and_in_order() {
    const TEXTS: usize = 150;
    let stage = Stage::with(&[CHECKS]).await;
    let tower = stage.stand("Tower", 1).await;
    let alex = Busy::new(&stage, &stage.alex, &tower).await;
    let session = &alex.names["session"];
    // Nobody reads this until everything is there. It is more than a connection holds.
    let path = format!("/sessions/{session}/entries?after=0");
    let mut late = alex.of.browser.get(&path).await;
    let large = "long ".repeat(18_000);
    for number in 0..TEXTS {
        let (id, text) = (format!("text {number}"), ["short", &large][number % 2]);
        for line in [
            json!({ "session": session, "type": "writing", "texts": [{ "id": id, "text": "" }] }),
            json!({ "session": session, "type": "more", "id": id, "text": text }),
            json!({ "session": session, "n": next_number(), "type": "text", "id": id, "text": text }),
        ] {
            alex.daemon.say(line);
        }
        // The stand-in only remembers some lines for the server.
        if number % 50 == 49 {
            let saved = format!(
                "SELECT count(*)::text FROM session_entries
                 WHERE session_id = '{session}' AND entry->>'id' = '{id}'"
            );
            stage.until(&saved, "1").await;
        }
    }

    // Checks whether someone is signed out go on meanwhile, or this would count as that.
    sleep(STUCK).await;

    let (mut last, mut finished, mut rest) = (0, Vec::new(), Vec::new());
    let reads = async {
        while finished.len() < TEXTS {
            rest.extend(late.chunk().await.unwrap().unwrap());
            while let Some(end) = rest.iter().position(|byte| *byte == b'\n') {
                let line: Vec<u8> = rest.drain(..=end).collect();
                let line: Value = serde_json::from_slice(&line).unwrap();
                if let Some(number) = line["number"].as_i64() {
                    assert_eq!(number, last + 1);
                    last = number;
                }
                let id = line["id"].as_str().unwrap_or_default().to_owned();
                if line["type"] == "text" {
                    let number = finished.len();
                    assert_eq!(id, format!("text {number}"));
                    assert_eq!(line["text"], ["short", &large][number % 2]);
                    finished.push(id);
                } else if line["type"] == "more" {
                    assert!(!finished.contains(&id), "{id} was finished");
                }
            }
        }
    };
    timeout(PATIENCE, reads).await.unwrap();
}

#[tokio::test]
async fn a_page_that_reads_late_gets_nothing_from_after_it_was_signed_out() {
    // Together more than a connection can hold.
    const TEXTS: usize = 50;
    const LENGTH: usize = 400_000;
    let stage = Stage::with(&[CHECKS]).await;
    let tower = stage.stand("Tower", 1).await;
    let alex = Busy::new(&stage, &stage.alex, &tower).await;
    let session = &alex.names["session"];
    let laptop = Browser::new(&stage.server, "laptop");
    done(laptop.sign_in("Alex", PASSWORD).await).await;
    let mut late = laptop
        .get(&format!("/sessions/{session}/entries?after=0"))
        .await;
    assert_eq!(late.status(), StatusCode::OK);
    let write = async |when: &str| {
        for number in 0..TEXTS {
            let (id, text) = (format!("{when} {number}"), "a".repeat(LENGTH));
            alex.daemon.say(json!({
                "session": session, "n": next_number(), "type": "text", "id": id, "text": text
            }));
            // Saving all of them can take a busy computer longer than one wait.
            if number % 10 == 9 {
                let saved = format!(
                    "SELECT count(*)::text FROM session_entries
                     WHERE session_id = '{session}' AND entry->>'id' = '{id}'"
                );
                stage.until(&saved, "1").await;
            }
        }
    };
    write("before").await;
    done(laptop.post("/sign-out", Value::Null).await).await;
    write("after").await;
    sleep(STUCK).await;

    // Only what was on its way.
    let mut said = Vec::new();
    let reads = async {
        while let Some(more) = late.chunk().await.unwrap() {
            said.extend(more);
        }
    };
    timeout(PATIENCE, reads).await.expect("it goes on");
    let said = String::from_utf8(said).unwrap();
    assert!(said.contains(r#""before 0""#));
    assert!(!said.contains(&format!(r#""before {}""#, TEXTS - 1)));
    assert!(!said.contains(r#""after "#));
}
