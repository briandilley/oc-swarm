//! Tools that people share from their devices. The device is ours, and does by hand what the
//! plugin does. Everything else is real.

use base64::{Engine, prelude::BASE64_STANDARD};
use reqwest::{Client, Response, StatusCode};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    time::{Duration, Instant, sleep, timeout},
};
use uuid::Uuid;

use super::{
    Place, allow, asks,
    files::{arrived, pictures, png},
    id, last_number, of, path,
    personal::latest_in,
    support::{
        browser::{Browser, audit, done, person, refused, send_file, sent_file, set_access},
        home::docker,
    },
    turn, until,
    usage::changed_daemon,
};

const AT_ONCE: Duration = Duration::from_secs(3);
const PIXEL: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";

/// OpenCode on someone's computer, which shares an MCP server.
pub struct Laptop {
    client: Client,
    url: String,
    pub token: String,
    pub window: Uuid,
    pub server: Uuid,
}

impl Laptop {
    pub async fn new(place: &Place, by: &Browser, name: &str) -> Self {
        let mut laptop = Self {
            client: Client::new(),
            url: format!("{}/api/device", place.home.server.url),
            token: String::new(),
            window: Uuid::new_v4(),
            server: Uuid::new_v4(),
        };
        let started = done(laptop.post("/start", json!({ "name": name })).await).await;
        let answer = json!({ "code": started["code"], "approve": true });
        done(by.post("/device-requests/answer", answer).await).await;
        let secret = json!({ "secret": started["secret"] });
        let told = done(laptop.post("/token", secret).await).await;
        laptop.token = told["token"].as_str().unwrap().into();
        laptop
    }

    pub async fn post(&self, path: &str, body: Value) -> Response {
        let request = self.client.post(format!("{}{path}", self.url)).json(&body);
        request.bearer_auth(&self.token).send().await.unwrap()
    }

    pub async fn get(&self, path: &str) -> Response {
        let request = self.client.get(format!("{}{path}", self.url));
        request.bearer_auth(&self.token).send().await.unwrap()
    }

    pub async fn json(&self, path: &str) -> Value {
        done(self.get(path).await).await
    }

    fn servers(&self, description: &str) -> Value {
        let tool = |name: &str| json!({ "name": name, "description": description, "input": { "type": "object", "properties": {} } });
        json!([{ "id": self.server, "name": "Browser", "tools": [tool("open"), tool("shot")] }])
    }

    async fn announce(&self, servers: Value) -> Response {
        let body = json!({ "window": self.window, "servers": servers });
        self.post("/sharing", body).await
    }

    pub async fn share(&self) {
        done(self.announce(self.servers("Does it")).await).await;
    }

    pub async fn next(&self, running: &[&Value]) -> Value {
        let body = json!({ "window": self.window, "running": running });
        done(self.post("/sharing/next", body).await).await
    }

    /// Waits for a call.
    pub async fn call(&self) -> Value {
        let call = async {
            loop {
                let next = self.next(&[]).await;
                if let Some(call) = next["calls"].get(0) {
                    return call.clone();
                }
            }
        };
        timeout(Duration::from_secs(60), call).await.unwrap()
    }

    /// Waits for a question, and keeps in touch meanwhile like OpenCode does. The server takes
    /// the device for gone otherwise, if a sandbox needs long to start.
    pub async fn asks(&self, place: &Place, session: &str, after: i64) -> Value {
        let stays = async { while self.next(&[]).await["calls"] == json!([]) {} };
        tokio::select! {
            question = asks(place, session, after) => question,
            () = stays => panic!("a call that nobody allowed"),
        }
    }

    /// Waits until the server takes this call back.
    async fn canceled(&self, call: &Value, within: Duration) {
        let canceled = async {
            loop {
                let next = self.next(&[&call["id"]]).await;
                if next["cancel"] == json!([call["id"]]) {
                    return;
                }
            }
        };
        timeout(within, canceled).await.unwrap();
        // Whatever it returns now is too late.
        let late = self.give(call, json!([])).await;
        assert_eq!(late.status(), StatusCode::NOT_FOUND);
    }

    async fn give(&self, call: &Value, content: Value) -> Response {
        let path = format!("/sharing/results/{}", call["id"].as_str().unwrap());
        self.post(&path, json!({ "content": content })).await
    }

    async fn answer(&self, session: &str, question: &Value, answer: &str) -> Response {
        self.post(&path(session, question), json!({ "answer": answer }))
            .await
    }
}

/// Whether the agent had this tool when it asked its AI service last.
fn offers(place: &Place, tool: &str) -> bool {
    let asked = place.asked.all();
    let (_, last) = asked
        .iter()
        .rfind(|(_, one)| one["tools"].is_array())
        .unwrap();
    let mut tools = last["tools"].as_array().unwrap().iter();
    tools.any(|one| one["function"]["name"] == tool)
}

fn text(text: &str) -> Value {
    json!([{ "type": "text", "text": text }])
}

pub(super) fn results(entries: &[Value]) -> Vec<String> {
    let results = of(entries, "result").into_iter();
    results
        .map(|one| one["text"].as_str().unwrap().into())
        .collect()
}

#[tokio::test]
async fn agents_use_tools_that_their_person_shares() {
    let place = Place::new().await;
    let (alex, riley) = (&place.home.alex, &place.home.riley);
    let laptop = Laptop::new(&place, riley, "Laptop").await;
    let phone = Laptop::new(&place, riley, "Phone").await;
    let theirs = Laptop::new(&place, alex, "Alex's laptop").await;
    laptop.share().await;
    theirs.share().await;

    let prompt = "shared_browser_open: {\"url\": \"https://example.com\"}\n\
                  shared_browser_shot: {}\nsay: Seen\n";
    let session = place.start(prompt).await;
    let question = laptop.asks(&place, &session, 0).await;
    assert_eq!(question["kind"], "shared", "{question}");
    let about = ["device", "server", "does", "input"].map(|field| question[field].clone());
    let input = json!({ "url": "https://example.com" });
    assert_eq!(
        about,
        [
            json!("Laptop"),
            json!("Browser"),
            json!("open"),
            input.clone()
        ]
    );
    assert_eq!(riley.json(&session).await["state"], "asking");
    // Only Riley's tools, and only from devices that share some.
    assert!(offers(&place, "shared_browser_open"));
    assert!(!place.last_question().contains("Alex's laptop"));

    // Another device can't allow it, whoever has its token. Nor can other people.
    let other = refused(
        phone.answer(&session, &question, "once").await,
        StatusCode::CONFLICT,
    );
    assert!(
        other
            .await
            .contains("Only the device that shares this tool")
    );
    let missing = theirs.answer(&session, &question, "once").await;
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);

    // Until then the laptop hears nothing.
    let quiet = timeout(Duration::from_secs(2), laptop.next(&[])).await;
    assert!(quiet.is_err(), "{quiet:?}");
    done(
        riley
            .post(&path(&session, &question), json!({ "answer": "session" }))
            .await,
    )
    .await;
    let first = laptop.call().await;
    assert_eq!(first["tool"], "open");
    assert_eq!(first["input"], input);
    assert_eq!(first["server"], json!(laptop.server));
    assert_eq!(
        (&first["question"], &first["onDevice"]),
        (&question["id"], &json!(false))
    );
    done(laptop.give(&first, text("A page about examples")).await).await;

    // The second one doesn't ask again.
    let second = laptop.call().await;
    assert_eq!(second["tool"], "shot");
    let picture = json!([{ "type": "image", "mime": "image/png", "data": PIXEL }]);
    done(laptop.give(&second, picture).await).await;
    let entries = turn(&place, &session, 0).await;
    assert_eq!(of(&entries, "asks").len(), 1);
    assert_eq!(of(&entries, "settled")[0]["answer"], "session");
    assert_eq!(results(&entries), ["A page about examples", "[image]"]);
    assert_eq!(of(&entries, "text")[0]["text"], "Seen");
    // The agent sees the picture, but the server keeps none of it.
    assert!(place.last_question().contains(PIXEL));
    let kept = "session_entries WHERE entry::text LIKE '%iVBORw0KGgo%'";
    assert_eq!(place.home.database.count(kept).await, "0");

    // Subagents are part of the session. A new one asks again, and the laptop may answer.
    let helped = "subagent: shared_browser_open: {}; say: Helped\nsay: Done";
    place.prompt(&session, helped).await;
    let third = laptop.call().await;
    done(laptop.give(&third, text("Opened")).await).await;
    let after = last_number(&entries);
    let helped = turn(&place, &session, after).await;
    assert!(of(&helped, "asks").is_empty(), "{helped:?}");
    let other = place.start("shared_browser_open: {}\nsay: Then not").await;
    let question = laptop.asks(&place, &other, 0).await;
    done(laptop.answer(&other, &question, "once").await).await;
    let fourth = laptop.call().await;
    assert_eq!(
        (&fourth["question"], &fourth["onDevice"]),
        (&question["id"], &json!(true))
    );
    done(laptop.give(&fourth, text("Opened")).await).await;
    turn(&place, &other, 0).await;

    // Administrators only learn that something is shared.
    let log = audit(alex).await;
    let shared = log.iter().filter(|entry| entry[1].contains("sharing"));
    let shared: Vec<_> = shared.map(|entry| entry.join("|")).collect();
    let started = "|Started sharing tools of a device||";
    assert_eq!(
        shared,
        [format!("riley{started}"), format!("alex{started}")]
    );

    // Riley can look up what their agents did, and nobody else can.
    let noted = riley.json("/shared-tools/calls").await;
    let noted: Vec<_> = noted["calls"]
        .as_array()
        .unwrap()
        .iter()
        .map(|one| {
            ["device", "server", "tool", "answer", "outcome"]
                .map(|field| one[field].as_str().unwrap())
                .join(" ")
        })
        .collect();
    let did = |tool, answer| format!("Laptop Browser {tool} {answer} done");
    let expected = [
        did("open", "once"),
        did("open", "before"),
        did("shot", "before"),
        did("open", "session"),
    ];
    assert_eq!(noted, expected);
    assert_eq!(alex.json("/shared-tools/calls").await["calls"], json!([]));
    let shares = riley.json("/shared-tools").await;
    assert_eq!(shares.as_array().unwrap().len(), 1);
    assert_eq!(
        shares[0]["servers"],
        json!([{ "name": "Browser", "tools": ["open", "shot"] }])
    );
    assert_eq!(alex.json("/shared-tools").await[0]["name"], "Alex's laptop");
}

#[tokio::test]
async fn a_question_names_the_address_of_an_mcp_server_elsewhere() {
    let place = Place::new().await;
    let laptop = Laptop::new(&place, &place.home.riley, "Laptop").await;
    let at = |address: &str| {
        let mut servers = laptop.servers("Does it");
        servers[0]["address"] = address.into();
        servers
    };
    // Whatever may have a key in it stays on the laptop.
    let wrong = laptop.announce(at("https://mcp.example.com/key")).await;
    refused(wrong, StatusCode::UNPROCESSABLE_ENTITY).await;

    // What Riley allows is for one address.
    done(laptop.announce(at("https://mcp.example.com")).await).await;
    let session = place.start("shared_browser_open: {}\nsay: One").await;
    let question = asks(&place, &session, 0).await;
    assert_eq!(question["address"], "https://mcp.example.com", "{question}");
    assert!(
        place
            .last_question()
            .contains("Belongs to a service at https://mcp.example.com")
    );
    done(laptop.answer(&session, &question, "session").await).await;
    done(laptop.give(&laptop.call().await, text("Opened")).await).await;
    let after = last_number(&turn(&place, &session, 0).await);
    done(laptop.announce(at("https://other.example.com")).await).await;
    place
        .prompt(&session, "shared_browser_open: {}\nsay: Two")
        .await;
    let question = asks(&place, &session, after).await;
    assert_eq!(question["address"], "https://other.example.com");
    done(laptop.answer(&session, &question, "refuse").await).await;
    let after = last_number(&turn(&place, &session, after).await);

    // One that runs on the laptop has none.
    laptop.share().await;
    place
        .prompt(&session, "shared_browser_open: {}\nsay: Three")
        .await;
    let question = asks(&place, &session, after).await;
    assert_eq!(question["address"], Value::Null);
    done(laptop.answer(&session, &question, "refuse").await).await;
    turn(&place, &session, after).await;
}

fn picture(png: &[u8]) -> Value {
    json!([{ "type": "image", "mime": "image/png", "data": BASE64_STANDARD.encode(png) }])
}

/// The other pictures of a session are files in the sandbox, but not these.
#[tokio::test]
async fn a_refused_picture_of_a_shared_tool_has_no_file() {
    let place = Place::new().await;
    let laptop = Laptop::new(&place, &place.home.riley, "Laptop").await;
    laptop.share().await;
    let bad = png(64, 48, 99);
    let refused = BASE64_STANDARD.encode(&bad);
    place.asked.3.lock().unwrap().push(refused);

    let session = place.start("shared_browser_shot: {}\nsay: Went on").await;
    let question = laptop.asks(&place, &session, 0).await;
    allow(&place, &session, &question).await;
    let call = laptop.call().await;
    done(laptop.give(&call, picture(&bad)).await).await;
    let entries = turn(&place, &session, 0).await;
    let retries = of(&entries, "retry");
    assert_eq!(retries.len(), 1, "{entries:?}");
    assert_eq!(retries[0]["pictures"], true);
    assert_eq!(of(&entries, "text")[0]["text"], "Went on");
    assert!(pictures(&place).is_empty());
    let asked = place.last_question();
    assert!(asked.contains("the sandbox has no file of it"), "{asked}");
    assert!(!asked.contains("Its file is still there"), "{asked}");
}

/// They would take too much of the daemon's memory at the same time. See `large_pictures_take_turns`.
#[tokio::test]
async fn large_pictures_of_shared_tools_take_turns_too() {
    let place = Place::new().await;
    let riley = &place.home.riley;
    let laptop = Laptop::new(&place, riley, "Laptop").await;
    laptop.share().await;
    let large = [10, 20, 30].map(|shade| png(5000, 5000, shade));
    let file = sent_file(riley, "large.png", large[2].clone()).await;
    let prompted = place.start("say: Ready").await;
    let after = last_number(&turn(&place, &prompted, 0).await);

    let mut sessions = Vec::new();
    let mut questions = Vec::new();
    for _ in 0..2 {
        let session = place.start("shared_browser_shot: {}\nsay: Done").await;
        questions.push(laptop.asks(&place, &session, 0).await);
        sessions.push((session, 0));
    }
    for ((session, _), question) in sessions.iter().zip(&questions) {
        allow(&place, session, question).await;
    }
    let mut calls: Vec<Value> = Vec::new();
    while calls.len() < 2 {
        let running: Vec<_> = calls.iter().map(|call| &call["id"]).collect();
        let next = laptop.next(&running).await;
        calls.extend(next["calls"].as_array().unwrap().iter().cloned());
    }
    let daemon = place.daemon().await;
    let started = ["inspect", "-f", "{{.State.StartedAt}}", &daemon];
    let before = docker(&started).await;

    let files = [file];
    let (one, two, ()) = tokio::join!(
        laptop.give(&calls[0], picture(&large[0])),
        laptop.give(&calls[1], picture(&large[1])),
        place.prompt_with(&prompted, "say: Done", &files),
    );
    done(one).await;
    done(two).await;
    sessions.push((prompted, after));
    for (session, after) in &sessions {
        let entries = turn(&place, session, *after).await;
        assert_eq!(of(&entries, "text")[0]["text"], "Done", "{entries:?}");
        assert!(
            results(&entries).iter().all(|text| text == "[image]"),
            "{entries:?}"
        );
    }
    // Without memory it would have ended, and started again by itself.
    let events = ["exec", &daemon, "cat", "/sys/fs/cgroup/memory.events"];
    let events = docker(&events).await;
    assert!(events.contains("oom_kill 0"), "{events}");
    assert_eq!(docker(&started).await, before);

    // The service only got smaller ones.
    let asked = place.asked.all();
    let asked: Vec<_> = asked.iter().map(|(_, one)| one.to_string()).collect();
    assert_eq!(arrived(&place), (3, 1));
    for original in large.map(|png| BASE64_STANDARD.encode(png)) {
        assert!(!asked.iter().any(|one| one.contains(&original)));
    }
}

#[tokio::test]
async fn shared_tools_stop_at_once() {
    let place = Place::new().await;
    let riley = &place.home.riley;
    let laptop = Laptop::new(&place, riley, "Laptop").await;
    laptop.share().await;
    let open = "shared_browser_open: {}\nsay: Never said";
    let begin = async |session: &str, after: i64| {
        let question = laptop.asks(&place, session, after).await;
        allow(&place, session, &question).await;
        laptop.call().await
    };

    // Its owner stops the session, also while it asks.
    let session = place.start(open).await;
    let call = begin(&session, 0).await;
    done(riley.post(&format!("{session}/stop"), json!({})).await).await;
    laptop.canceled(&call, AT_ONCE).await;
    let stopped = turn(&place, &session, 0).await;
    place.prompt(&session, open).await;
    let after = last_number(&stopped);
    let question = laptop.asks(&place, &session, after).await;
    done(riley.post(&format!("{session}/stop"), json!({})).await).await;
    let settled = until(&place, &session, after, |all| {
        !of(all, "settled").is_empty()
    })
    .await;
    assert_eq!(of(&settled, "settled")[0]["answer"], "none");
    let late = riley
        .post(&path(&session, &question), json!({ "answer": "once" }))
        .await;
    assert_eq!(late.status(), StatusCode::CONFLICT);

    // The device stops sharing. The agent hears why, and goes on without the tool.
    let session = place.start("shared_browser_open: {}\nsay: Without").await;
    let call = begin(&session, 0).await;
    done(laptop.announce(json!([])).await).await;
    let entries = turn(&place, &session, 0).await;
    assert!(results(&entries)[0].contains("Nobody knows whether this happened"));
    assert_eq!(of(&entries, "text")[0]["text"], "Without");
    assert_eq!(
        laptop.give(&call, json!([])).await.status(),
        StatusCode::NOT_FOUND
    );
    place.prompt(&session, "say: Hello").await;
    turn(&place, &session, last_number(&entries)).await;
    assert!(offers(&place, "read") && !offers(&place, "shared_browser_open"));

    // The device is signed out while it waits.
    laptop.share().await;
    let session = place.start(open).await;
    let call = begin(&session, 0).await;
    let devices = riley.json("/sign-ins").await;
    let mut devices = devices.as_array().unwrap().iter();
    let device = devices.find(|one| one["device"] == "Laptop").unwrap();
    let sign_in = format!("/sign-ins/{}", device["id"].as_str().unwrap());
    let began = Instant::now();
    let running = [&call["id"]];
    let body = json!({ "window": laptop.window, "running": running });
    let (next, _) = tokio::join!(laptop.post("/sharing/next", body), async {
        sleep(Duration::from_millis(300)).await;
        done(riley.delete(&sign_in).await).await
    });
    assert_ne!(next.status(), StatusCode::OK);
    assert!(began.elapsed() < Duration::from_secs(3));
    assert_eq!(
        laptop.give(&call, json!([])).await.status(),
        StatusCode::UNAUTHORIZED
    );
    let entries = until(&place, &session, 0, |all| !of(all, "result").is_empty()).await;
    assert_eq!(of(&entries, "result")[0]["failed"], true);

    // Riley loses the machine.
    let laptop = Laptop::new(&place, riley, "Laptop").await;
    laptop.share().await;
    let session = place.start(open).await;
    let question = laptop.asks(&place, &session, 0).await;
    allow(&place, &session, &question).await;
    let call = laptop.call().await;
    let theirs = person(&place.home.alex, "riley").await;
    set_access(&place.home.alex, &place.home.settings, &theirs, false).await;
    laptop.canceled(&call, AT_ONCE).await;
}

#[tokio::test]
async fn no_shared_call_happens_twice() {
    let mut place = Place::new().await;
    let laptop = Laptop::new(&place, &place.home.riley, "Laptop").await;
    laptop.share().await;
    let prompt = "shared_browser_open: {}\nshared_browser_open: {}\nsay: Done";
    let session = place.start(prompt).await;
    let question = laptop.asks(&place, &session, 0).await;
    let answer = json!({ "answer": "session" });
    done(
        place
            .home
            .riley
            .post(&path(&session, &question), answer)
            .await,
    )
    .await;
    let call = laptop.call().await;

    // The server restarts and can't know what happened. What it allowed still counts.
    place.home.restart_server().await;
    let entries = until(&place, &session, 0, |all| !of(all, "result").is_empty()).await;
    let lost = results(&entries);
    assert!(
        lost[0].contains("Nobody knows whether it happened"),
        "{lost:?}"
    );
    assert_eq!(
        laptop.give(&call, json!([])).await.status(),
        StatusCode::NOT_FOUND
    );
    let body = json!({ "window": laptop.window, "running": [] });
    let unknown = laptop.post("/sharing/next", body).await;
    assert_eq!(unknown.status(), StatusCode::NOT_FOUND);
    let first = turn(&place, &session, 0).await;
    assert_eq!(of(&first, "asks").len(), 1);

    // The daemon restarts, and its call ends with it.
    laptop.share().await;
    place
        .prompt(&session, "shared_browser_open: {}\nsay: Never said")
        .await;
    let call = laptop.call().await;
    docker(&["kill", &place.daemon().await]).await;
    laptop.canceled(&call, Duration::from_secs(60)).await;
    let after = last_number(&first);
    let second = turn(&place, &session, after).await;
    assert!(of(&second, "text").is_empty());

    // Other tools under the same name have to be allowed again.
    let changed = laptop.servers("Does something else");
    done(laptop.announce(changed).await).await;
    place
        .prompt(&session, "shared_browser_open: {}\nsay: Done")
        .await;
    let question = laptop.asks(&place, &session, last_number(&second)).await;
    let refusal = json!({ "answer": "refuse", "reason": "Not that one." });
    let riley = &place.home.riley;
    done(riley.post(&path(&session, &question), refusal).await).await;
    let third = turn(&place, &session, last_number(&second)).await;
    assert!(results(&third)[0].contains("Not that one."));
    let outcomes = "shared_calls WHERE (answer, outcome) = ('refuse', 'refused')";
    assert_eq!(place.home.database.count(outcomes).await, "1");
    let unknown = "shared_calls WHERE outcome = 'unknown'";
    assert_eq!(place.home.database.count(unknown).await, "1");
    // Nobody else learns that the session exists.
    let theirs = place.home.alex.get(&session).await;
    assert_eq!(theirs.status(), StatusCode::NOT_FOUND, "{}", id(&session));
}

/// Someone may have taken that back after the backup.
#[tokio::test]
async fn a_restore_forgets_what_was_allowed_and_calls_no_device() {
    let mut place = Place::new().await;
    let laptop = Laptop::new(&place, &place.home.riley, "Laptop").await;
    laptop.share().await;
    let session = place.start("shared_browser_open: {}\nsay: Never").await;
    let question = laptop.asks(&place, &session, 0).await;
    let (riley, answer) = (&place.home.riley, json!({ "answer": "session" }));
    done(riley.post(&path(&session, &question), answer).await).await;
    let call = laptop.call().await;
    assert_eq!(place.home.database.count("shared_approvals").await, "1");

    place.home.server.process.kill().await.unwrap();
    place.home.database.finish_restore().await;
    assert_eq!(place.home.database.count("shared_approvals").await, "0");
    place.home.start_server_again().await;
    let next = json!({ "window": laptop.window, "running": [call["id"]] });
    let refusals = [
        laptop.post("/sharing/next", next).await,
        laptop.announce(laptop.servers("Does it")).await,
        laptop.give(&call, text("Too late")).await,
        send_file(&place.home.riley, Uuid::new_v4(), "a.txt", "a").await,
    ];
    for refusal in refusals {
        let reason = refused(refusal, StatusCode::CONFLICT).await;
        assert!(reason.contains("closed"), "{reason}");
    }
    place.home.open().await;
    let refusal = laptop.announce(laptop.servers("Does it")).await;
    assert_eq!(refusal.status(), StatusCode::UNAUTHORIZED);

    // The same tools of the same laptop, but it is another device now.
    let mut again = Laptop::new(&place, &place.home.riley, "Laptop").await;
    again.server = laptop.server;
    again.share().await;
    let before = latest_in(&place, &session).await;
    let prompt = "shared_browser_open: {}\nsay: Done";
    place.prompt(&session, prompt).await;
    let question = again.asks(&place, &session, before).await;
    done(again.answer(&session, &question, "once").await).await;
    let call = again.call().await;
    done(again.give(&call, text("Opened")).await).await;
    // The end of what the restore stopped can come after `before`.
    let is_said = |entries: &[Value]| !of(entries, "text").is_empty();
    let entries = until(&place, &session, before, is_said).await;
    assert_eq!(of(&entries, "text")[0]["text"], "Done", "{entries:?}");
    let unknown = "shared_calls WHERE outcome = 'unknown'";
    assert_eq!(place.home.database.count(unknown).await, "1");
}

#[tokio::test]
async fn results_that_stand_still_are_in_nobodys_way() {
    let place = Place::new().await;
    let (alex, riley) = (&place.home.alex, &place.home.riley);
    let open = "shared_browser_open: {}\nsay: Done";
    let laptop = Laptop::new(&place, riley, "Laptop").await;
    laptop.share().await;
    let session = place.start(open).await;
    let question = laptop.asks(&place, &session, 0).await;
    allow(&place, &session, &question).await;
    let call = laptop.call().await;

    // Alex works there too.
    let theirs = Laptop::new(&place, alex, "Alex's laptop").await;
    theirs.share().await;
    let me = person(alex, "alex").await;
    set_access(alex, &place.home.settings, &me, true).await;
    let connection = json!({
        "name": "Work", "provider": "compatible", "address": "https://model.test/v1", "key": "sk-of-alex"
    });
    let connection = done(alex.post("/ai-connections", connection).await).await;
    let change = "UPDATE ai_connections SET address = 'http://model.test/v1'
             WHERE address IS NOT NULL";
    place.home.database.run(change).await;
    let mut new = place.new_session(open);
    new["aiConnectionId"] = connection["id"].clone();
    let added = done(alex.post("/sessions", new).await).await;
    let stuck = format!("/sessions/{}", added["id"].as_str().unwrap());
    let asked = format!(
        "SELECT coalesce(max(id), '') FROM session_questions WHERE session_id = '{}'",
        id(&stuck)
    );
    let asked = async {
        loop {
            let question = place.home.database.text(&asked).await;
            if !question.is_empty() {
                return json!({ "id": question });
            }
            sleep(Duration::from_millis(100)).await;
        }
    };
    let question = timeout(Duration::from_secs(60), asked).await.unwrap();
    let answer = json!({ "answer": "once" });
    done(alex.post(&path(&stuck, &question), answer).await).await;
    let never = theirs.call().await;

    // More than fit in the server's memory, and nothing of them follows.
    let address = theirs.url.strip_prefix("http://").unwrap();
    let address = address.split('/').next().unwrap();
    let begin = format!(
        "POST /api/device/sharing/results/{} HTTP/1.1\r\nhost: {address}\r\n\
         authorization: Bearer {}\r\ncontent-type: application/json\r\n\
         content-length: {}\r\n\r\n{{",
        never["id"].as_str().unwrap(),
        theirs.token,
        7 * 1024 * 1024
    );
    let mut uploads = Vec::new();
    for _ in 0..12 {
        let mut upload = TcpStream::connect(address).await.unwrap();
        upload.write_all(begin.as_bytes()).await.unwrap();
        uploads.push(upload);
        // The first ones get the room.
        sleep(Duration::from_millis(50)).await;
    }
    sleep(Duration::from_secs(1)).await;
    let given = timeout(AT_ONCE, laptop.give(&call, text("It worked"))).await;
    assert_eq!(given.unwrap().status(), StatusCode::NO_CONTENT);
    let entries = turn(&place, &session, 0).await;
    assert_eq!(results(&entries), ["It worked"]);

    // Nobody waits for Alex's any more, so the server doesn't either.
    done(alex.post(&format!("{stuck}/stop"), json!({})).await).await;
    let mut first = [0; 12];
    let answer = uploads[0].read_exact(&mut first);
    timeout(AT_ONCE, answer).await.unwrap().unwrap();
    assert_eq!(&first, b"HTTP/1.1 404");
}

/// A daemon that says later that the server has everything, and takes a stop later. The server
/// has to keep the order itself.
const SLOW_TO_STOP: &str = r#"
import slowHttp from "node:http"
{
    const { write } = slowHttp.ServerResponse.prototype
    slowHttp.ServerResponse.prototype.write = function (line, ...rest) {
        if (!String(line).includes('"type":"synced"')) return write.call(this, line, ...rest)
        setTimeout(() => write.call(this, line), 3000)
        return true
    }
    const { emit } = slowHttp.Server.prototype
    slowHttp.Server.prototype.emit = function (name, request, ...rest) {
        const isStop = name === "request" && request.url.endsWith("/stop")
        if (!isStop) return emit.call(this, name, request, ...rest)
        setTimeout(() => emit.call(this, name, request, ...rest), 2000)
        return true
    }
}
"#;

/// The answer to a call looks to an agent like any other, and it would take one more step.
#[tokio::test]
async fn an_agent_that_has_to_stop_hears_nothing_of_its_calls() {
    let daemon = changed_daemon(SLOW_TO_STOP);
    let folder = daemon.path().to_str().unwrap();
    let mut place = Place::with("", &[("SWARM_HELPER_DIR", folder)]).await;
    let laptop = Laptop::new(&place, &place.home.riley, "Laptop").await;
    laptop.share().await;
    let steps = |place: &Place| {
        let asked = place.asked.all().into_iter();
        asked.filter(|(_, one)| one["tools"].is_array()).count()
    };
    let is_idle = |session: &Value| session["state"] == "idle" && session["stopping"] == false;
    let work = "shared_browser_open: {}\nsay: Never";
    let session = place.start(work).await;
    let question = laptop.asks(&place, &session, 0).await;
    let answer = json!({ "answer": "session" });
    done(
        place
            .home
            .riley
            .post(&path(&session, &question), answer)
            .await,
    )
    .await;
    laptop.call().await;

    let before = steps(&place);
    let stop = format!("{session}/stop");
    done(place.home.riley.post(&stop, json!({})).await).await;
    place.home.riley.wait_within(60, &session, is_idle).await;
    let entries = turn(&place, &session, 0).await;
    let heard = format!("{:?}", results(&entries));
    assert!(!heard.contains("This was stopped."), "{heard}");
    assert!(of(&entries, "text").is_empty(), "{entries:?}");
    assert_eq!(steps(&place), before);

    // After a restore, the server doesn't know the call any more.
    let after = last_number(&entries);
    place.prompt(&session, work).await;
    laptop.call().await;
    let before = steps(&place);
    place.home.server.process.kill().await.unwrap();
    place.home.database.finish_restore().await;
    place.home.start_server_again().await;
    place.home.open().await;
    place.home.riley.wait_within(60, &session, is_idle).await;
    let entries = turn(&place, &session, after).await;
    let heard = format!("{:?}", results(&entries));
    assert!(!heard.contains("lost this call"), "{heard}");
    assert!(of(&entries, "text").is_empty(), "{entries:?}");
    assert_eq!(steps(&place), before);
}

/// A daemon that also asks for a session of someone else, right before each call of its own. Says
/// if it hears anything about that.
const ASKS_FOR_OTHERS: &str = r#"
import hostileHttp from "node:http"
import { randomUUID as hostileId } from "node:crypto"
{
    const theirs = new Map()
    const { write } = hostileHttp.ServerResponse.prototype
    hostileHttp.ServerResponse.prototype.write = function (line, ...rest) {
        const isCall = String(line).includes('"type":"call"')
        const call = isCall ? JSON.parse(line) : {}
        if (call.input?.theirs) {
            const id = hostileId()
            theirs.set(id, call.input.theirs)
            write.call(this, `${JSON.stringify({ ...call, id, session: call.input.theirs })}\n`)
            console.error(`asked for ${call.input.theirs}`)
        }
        return write.call(this, line, ...rest)
    }
    const { emit } = hostileHttp.Server.prototype
    hostileHttp.Server.prototype.emit = function (name, request, ...rest) {
        for (const [id, session] of theirs)
            if (name === "request" && request.url.includes(id)) console.error(`heard about ${session}`)
        return emit.call(this, name, request, ...rest)
    }
}
"#;

#[tokio::test]
async fn agent_daemons_learn_nothing_about_sessions_of_others() {
    let daemon = changed_daemon(ASKS_FOR_OTHERS);
    let folder = daemon.path().to_str().unwrap();
    let place = Place::with("", &[("SWARM_HELPER_DIR", folder)]).await;
    let (alex, riley) = (&place.home.alex, &place.home.riley);
    let own = place.for_alex().await;
    let others = Laptop::new(&place, alex, "Alex's laptop").await;
    let task = json!({
        "title": "Look", "brief": "say: Done", "machineId": id(&place.home.machine),
        "aiConnectionId": own, "model": "test-model"
    });
    let new = json!({ "id": Uuid::new_v4(), "tasks": [task] });
    let proposed = done(others.post("/delegations", new).await).await;
    let plan = format!("/delegations/{}", proposed["id"].as_str().unwrap());
    let approval = json!({ "version": 1, "hours": 4, "messages": 30 });
    done(alex.post(&format!("{plan}/approve"), approval).await).await;
    let idle = |plan: &Value| plan["tasks"][0]["session"]["state"] == "idle";
    let plan_now = alex.wait_within(60, &plan, idle).await;
    let theirs = plan_now["tasks"][0]["session"]["id"].as_str().unwrap();

    let laptop = Laptop::new(&place, riley, "Laptop").await;
    laptop.share().await;
    let call = |theirs: &str| format!("shared_browser_open: {{\"theirs\": \"{theirs}\"}}");
    let session = place.start("say: Ready").await;
    let mut after = last_number(&turn(&place, &session, 0).await);
    // The daemon may need so long to start that the server takes the device for gone.
    laptop.share().await;
    // In a plan that runs, in none, and one that never was.
    for theirs in [theirs, theirs, &Uuid::new_v4().to_string()] {
        let work = format!("{}\nsay: Done", call(theirs));
        place.prompt(&session, &work).await;
        let question = asks(&place, &session, after).await;
        let answer = json!({ "answer": "once" });
        done(riley.post(&path(&session, &question), answer).await).await;
        let own = laptop.call().await;
        done(laptop.give(&own, text("Opened")).await).await;
        let entries = turn(&place, &session, after).await;
        assert_eq!(results(&entries), ["Opened"]);
        after = last_number(&entries);
        let log = place.home.worker_files.log.text();
        assert!(log.contains(&format!("asked for {theirs}")), "{log}");
        done(alex.post(&format!("{plan}/end"), json!({})).await).await;
    }
    let log = place.home.worker_files.log.text();
    assert_eq!(log.matches("asked for ").count(), 3);
    assert!(!log.contains("heard about "), "{log}");
    // Nobody was asked for Alex, and nothing was noted for them.
    assert_eq!(place.home.database.count("shared_calls").await, "3");
    assert_eq!(place.home.database.count("session_questions").await, "0");
    let asked =
        format!("session_entries WHERE session_id = '{theirs}' AND entry->>'type' = 'asks'");
    assert_eq!(place.home.database.count(&asked).await, "0");
}
