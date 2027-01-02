//! Using shared models from a device: what passes, whose turn it is, and when it ends.

mod support;

use std::time::Duration;

use reqwest::{Client, Method, Response, StatusCode};
use serde_json::{Value, json};
use support::{
    Server, TestDatabase,
    browser::{Browser, add, audit, done, invite, refused, set_up_with, sign_in_device},
    models::{
        ANSWER, CALL, KEY, Kind, MESSAGES_ANSWER, MESSAGES_CALL, ModelServer, OLLAMA_ANSWER,
        OLLAMA_CALL, RESPONSES_ANSWER, RESPONSES_CALL, SETTING,
    },
    worker::{TestHost, running_host},
};
use tokio::process::Child;
use tokio::time::{Instant, sleep, timeout};

/// Quicker than any check that only happens now and then.
const AT_ONCE: Duration = Duration::from_secs(2);
const NOT_THERE: &str = "This shared model doesn't exist, or you can't use it.";

/// Alex's server with one model, "Coder", that Riley may use, and Riley's OpenCode.
struct Shared {
    _database: TestDatabase,
    server: Server,
    alex: Browser,
    riley: Browser,
    /// Riley as someone who can have access.
    person: String,
    models: ModelServer,
    /// Paths in the API.
    tower: String,
    coder: String,
    laptop: Device,
    /// Missing if the server reaches the model server itself.
    host: Option<Host>,
}

/// A real one, which is the only way to the model server.
struct Host {
    path: String,
    files: TestHost,
    worker: Child,
}

struct Device {
    client: Client,
    url: String,
    token: String,
}

/// What arrived of an answer.
struct Answer {
    response: Response,
    rest: Vec<u8>,
}

impl Shared {
    async fn new(at_once: u32) -> Self {
        Self::of(Kind::Vllm, "org/real-coder", "chat-completions", at_once).await
    }

    async fn of(kind: Kind, model: &str, protocol: &str, at_once: u32) -> Self {
        let models = ModelServer::start(kind, true).await;
        let set_up = set_up_with(&[(SETTING, &models.at)]).await;
        Self::on(set_up, models, None, (model, protocol, at_once)).await
    }

    async fn through_host(at_once: u32) -> Self {
        let models = ModelServer::start(Kind::Vllm, true).await;
        // The server itself may not connect there.
        let set_up = set_up_with(&[]).await;
        let (path, files, worker) = running_host(&set_up.1, &set_up.2, "Tower", &[]).await;
        let address = json!({ "address": models.at });
        done(set_up.2.post(&addresses(&path), address).await).await;
        let host = Host {
            path,
            files,
            worker,
        };
        let model = ("org/real-coder", "chat-completions", at_once);
        Self::on(set_up, models, Some(host), model).await
    }

    async fn on(
        (database, server, alex): (TestDatabase, Server, Browser),
        models: ModelServer,
        host: Option<Host>,
        (model, protocol, at_once): (&str, &str, u32),
    ) -> Self {
        let (person, riley) = invite(&server, &alex, "riley").await;
        let person = person.replace("/people/", "person-");
        let new = json!({
            "name": "Tower", "address": models.url(), "key": KEY, "mostRequests": at_once,
            "hostId": host.as_ref().map(|host| host.path.replace("/hosts/", "")),
        });
        let tower = add(&alex, "/model-servers", new).await;
        let new = json!({
            "model": model, "name": "Coder", "protocol": protocol,
            "context": 65536, "longestAnswer": 8192, "tools": true, "pictures": true,
            "mostRequests": null, "everyone": false,
        });
        let coder = add(&alex, &format!("{tower}/models"), new).await;
        done(alex.put(&format!("{coder}/access/{person}")).await).await;
        let laptop = Device::new(&riley, "laptop").await;
        Self {
            _database: database,
            server,
            alex,
            riley,
            person,
            models,
            tower,
            coder,
            laptop,
            host,
        }
    }

    /// Waits until this many requests are at the model server.
    async fn running(&self, count: usize) {
        let wait = async {
            while self.models.running() != count {
                sleep(Duration::from_millis(20)).await;
            }
        };
        let waited = timeout(AT_ONCE, wait).await;
        assert!(waited.is_ok(), "{} are running", self.models.running());
    }
}

fn addresses(host: &str) -> String {
    format!("{host}/model-addresses")
}

impl Device {
    async fn new(of: &Browser, name: &str) -> Self {
        Self {
            client: Client::new(),
            url: format!("{}/api/device/shared-models", of.url),
            token: sign_in_device(of, name).await,
        }
    }

    async fn send(&self, path: &str, body: String) -> Response {
        let request = self.client.post(format!("{}{path}", self.url)).body(body);
        request.bearer_auth(&self.token).send().await.unwrap()
    }

    async fn ask_with(&self, body: String) -> Answer {
        let response = self.send("/v1/chat/completions", body).await;
        assert_eq!(response.status(), StatusCode::OK);
        Answer {
            response,
            rest: Vec::new(),
        }
    }

    async fn ask(&self, text: &str) -> Answer {
        self.ask_with(request("Coder", text).to_string()).await
    }
}

impl Answer {
    /// The next line, while someone waits.
    async fn line(&mut self) -> Value {
        let line = async {
            loop {
                if let Some(end) = self.rest.iter().position(|byte| *byte == b'\n') {
                    let line: Vec<_> = self.rest.drain(..=end).collect();
                    return serde_json::from_slice(&line).unwrap();
                }
                let more = self.response.chunk().await.unwrap();
                self.rest.extend(more.expect("it ended"));
            }
        };
        timeout(Duration::from_secs(20), line).await.unwrap()
    }

    /// The status and type, however long that takes.
    async fn start(&mut self) -> (u64, String) {
        loop {
            let line = self.line().await;
            if let Some(status) = line["status"].as_u64() {
                return (status, line["type"].as_str().unwrap().to_owned());
            }
        }
    }

    /// Waits for the first part of the answer itself.
    async fn begin(&mut self) {
        while self.rest.is_empty() {
            let more = self.response.chunk().await.unwrap();
            self.rest.extend(more.expect("it ended"));
        }
    }

    /// All of the rest, and whether it broke off.
    async fn rest(mut self) -> (String, bool) {
        let broken = loop {
            match self.response.chunk().await {
                Ok(Some(more)) => self.rest.extend(more),
                Ok(None) => break false,
                Err(_) => break true,
            }
        };
        (String::from_utf8(self.rest).unwrap(), broken)
    }

    async fn problem(mut self, status: u64) -> String {
        let (told, kind) = self.start().await;
        let (text, broken) = self.rest().await;
        assert_eq!(
            (told, &*kind, broken),
            (status, "application/json", false),
            "{text}"
        );
        let body: Value = serde_json::from_str(&text).unwrap();
        // Ollama only has the text.
        let text = body["error"]["message"].as_str();
        text.or(body["error"].as_str()).unwrap().to_owned()
    }
}

fn request(model: &str, text: &str) -> Value {
    json!({
        "messages": [{ "role": "user", "content": text }], "model": model, "stream": true,
    })
}

#[tokio::test]
async fn riley_uses_a_model_without_learning_where_it_is() {
    let shared = Shared::new(2).await;
    let list = shared.laptop.client.get(&shared.laptop.url);
    let list = list.bearer_auth(&shared.laptop.token).send().await;
    let list = done(list.unwrap()).await;
    assert_eq!(list, shared.riley.json("/shared-models").await);
    let id = list[0]["id"].as_str().unwrap();

    // In its own spacing and order, which stay.
    let text = r#"{ "stream" : true, "messages":[{"content":"answer","role":"user"}],
        "model": "Coder", "tools": [] }"#;
    for text in [text.to_owned(), text.replace("Coder", id)] {
        let mut answer = shared.laptop.ask_with(text.clone()).await;
        assert_eq!(answer.start().await, (200, "text/event-stream".into()));
        assert_eq!(answer.rest().await, (ANSWER.into(), false));
        let sent = shared.models.sent().pop().unwrap();
        let expected = text.replace("Coder", "org/real-coder");
        assert_eq!(sent, expected.replace(id, "org/real-coder"));
    }
    assert_eq!(shared.models.asked(), ["POST /v1/chat/completions"; 2]);

    // Nothing else of the model server can be reached.
    for path in [
        "/v1/models",
        "/v1/completions",
        "/v1/../sleep",
        "/api/tags",
        "/found",
    ] {
        let body = request("Coder", "answer").to_string();
        let answer = shared.laptop.send(path, body).await;
        refused(answer, StatusCode::NOT_FOUND).await;
    }
    // Only a device's own token counts, and not a browser's cookie.
    let path = "/device/shared-models/v1/chat/completions";
    let answer = shared.riley.post(path, request("Coder", "answer")).await;
    refused(answer, StatusCode::UNAUTHORIZED).await;
    assert!(shared.models.asked().is_empty());
}

#[tokio::test]
async fn requests_only_reach_what_was_shared() {
    let shared = Shared::new(2).await;
    let alex = Device::new(&shared.alex, "tower").await;
    let models = format!("{}/models", shared.tower);
    let hidden = json!({
        "model": "org/private", "name": "Private", "protocol": "chat-completions",
        "context": 65536, "longestAnswer": 8192, "tools": true, "pictures": false,
        "mostRequests": null, "everyone": false,
    });
    let hidden = add(&shared.alex, &models, hidden).await;
    let hidden = hidden.rsplit('/').next().unwrap();
    // The same for all that Riley can't use, and by its real name.
    for model in [
        "Private",
        hidden,
        "Nothing",
        "org/real-coder",
        "org/private",
    ] {
        let body = request(model, "answer").to_string();
        let problem = shared.laptop.ask_with(body).await.problem(404).await;
        assert!(problem.starts_with(NOT_THERE), "{model}: {problem}");
    }
    let mut own = alex
        .ask_with(request("Private", "answer").to_string())
        .await;
    assert_eq!(own.start().await.0, 200);
    drop(own);
    shared.models.asked();

    let ordinary = request("Coder", "answer").to_string();
    let twice = ordinary.replace("}]", r#"}],"Model":"org/private""#);
    let problem = shared.laptop.ask_with(twice).await.problem(400).await;
    assert!(problem.contains("doesn't pass on Model"), "{problem}");
    let picture = json!([{ "type": "image_url", "image_url": { "url": shared.models.url() } }]);
    let mut fetches = request("Coder", "");
    fetches["messages"][0]["content"] = picture;
    let answer = shared.laptop.ask_with(fetches.to_string()).await;
    let problem = answer.problem(400).await;
    assert!(
        problem.contains("messages[0].content[0].image_url"),
        "{problem}"
    );
    let large = " ".repeat(33 * 1024 * 1024);
    let answer = shared.laptop.send("/v1/chat/completions", large).await;
    refused(answer, StatusCode::PAYLOAD_TOO_LARGE).await;
    // Another protocol than the one that was chosen.
    let change = json!({
        "name": "Coder", "protocol": "messages", "context": 65536, "longestAnswer": 8192,
        "tools": true, "pictures": true, "mostRequests": null,
    });
    done(shared.alex.patch(&shared.coder, change).await).await;
    let problem = shared.laptop.ask("answer").await.problem(400).await;
    assert!(problem.contains("/v1/messages"), "{problem}");
    assert!(shared.models.asked().is_empty(), "it heard something");
}

/// Whatever a program speaks passes unchanged, and problems come in the same form.
#[tokio::test]
async fn every_protocol_has_its_own_requests_and_errors() {
    let shared = Shared::new(2).await;
    let laptop = &shared.laptop;
    let ask = async |path: &str, body: &Value| {
        let response = laptop.send(path, body.to_string()).await;
        assert_eq!(response.status(), StatusCode::OK);
        let rest = Vec::new();
        Answer { response, rest }
    };
    for (protocol, path, list, whole) in [
        ("messages", "/v1/messages", "messages", MESSAGES_ANSWER),
        ("responses", "/v1/responses", "input", RESPONSES_ANSWER),
    ] {
        let change = json!({
            "name": "Coder", "protocol": protocol, "context": 65536, "longestAnswer": 8192,
            "tools": true, "pictures": true, "mostRequests": null,
        });
        done(shared.alex.patch(&shared.coder, change).await).await;
        let request = |text: &str| {
            let mut request = json!({ "model": "Coder", "stream": true });
            request[list] = json!([{ "role": "user", "content": text }]);
            request
        };
        let mut answer = ask(path, &request("answer")).await;
        assert_eq!(answer.start().await, (200, "text/event-stream".into()));
        assert_eq!(answer.rest().await, (whole.into(), false));
        let mut expected = request("answer");
        expected["model"] = "org/real-coder".into();
        assert_eq!(shared.models.sent(), [expected.to_string()]);
        assert_eq!(shared.models.asked(), [format!("POST {path}")]);

        let mut wrong = request("answer");
        wrong["mcp_servers"] = json!([]);
        let problem = ask(path, &wrong).await.problem(400).await;
        assert!(problem.contains("doesn't pass on mcp_servers"), "{problem}");
        let mut cut = ask(path, &request("stop in the middle")).await;
        assert_eq!(cut.start().await.0, 200);
        let (text, _) = cut.rest().await;
        let last = text.rsplit("event: error\ndata: ").next().unwrap();
        let last: Value = serde_json::from_str(last).unwrap();
        assert_eq!(last["type"], "error", "{text}");
        let problem = last["message"].as_str();
        let problem = problem.or(last["error"]["message"].as_str()).unwrap();
        assert!(problem.contains("stopped in the middle"), "{text}");
        shared.models.asked();
        shared.models.sent();
    }
}

#[tokio::test]
async fn ollamas_own_requests_keep_the_context_that_was_published() {
    let shared = Shared::of(Kind::Ollama, "qwen3:1.7b", "ollama", 2).await;
    let request = |text: &str, context: u32| {
        let mut request = request("Coder", text);
        request["truncate"] = false.into();
        request["options"] = json!({ "num_ctx": context });
        request.to_string()
    };
    let ask = async |body: String| {
        let response = shared.laptop.send("/api/chat", body).await;
        assert_eq!(response.status(), StatusCode::OK);
        let rest = Vec::new();
        Answer { response, rest }
    };
    let problem = ask(request("answer", 4096)).await.problem(400).await;
    assert!(problem.contains("need options.num_ctx 65536"), "{problem}");
    assert!(shared.models.asked().is_empty(), "it would load again");

    let mut answer = ask(request("answer", 65536)).await;
    assert_eq!(answer.start().await, (200, "application/x-ndjson".into()));
    assert_eq!(answer.rest().await, (OLLAMA_ANSWER.into(), false));
    let expected = request("answer", 65536).replace("Coder", "qwen3:1.7b");
    assert_eq!(shared.models.sent(), [expected]);
    let mut cut = ask(request("stop in the middle", 65536)).await;
    assert_eq!(cut.start().await.0, 200);
    let (text, _) = cut.rest().await;
    let last: Value = serde_json::from_str(text.lines().last().unwrap()).unwrap();
    let problem = last["error"].as_str().unwrap();
    assert!(problem.contains("stopped in the middle"), "{text}");
}

/// Has the model use a tool, and then gives it the result.
async fn uses_a_tool(shared: &Shared, path: &str, steps: [(Value, &str); 2]) {
    for (request, whole) in steps {
        let response = shared.laptop.send(path, request.to_string()).await;
        assert_eq!(response.status(), StatusCode::OK);
        let rest = Vec::new();
        let mut answer = Answer { response, rest };
        assert_eq!(answer.start().await.0, 200, "{path}");
        answer.begin().await;
        if whole.contains("a.txt") {
            // Each part comes as soon as the model has it.
            assert_eq!(shared.models.running(), 1, "{path} came all at once");
        }
        assert_eq!(answer.rest().await, (whole.into(), false), "{path}");
        let mut sent = request;
        sent["model"] = "org/real-coder".into();
        assert_eq!(shared.models.sent(), [sent.to_string()], "{path}");
    }
}

#[tokio::test]
async fn models_use_tools_with_every_protocol() {
    let schema = json!({ "type": "object", "properties": { "path": { "type": "string" } } });
    let function = json!({ "name": "read", "description": "Reads a file", "parameters": schema });
    let wish = json!({ "role": "user", "content": "use a tool" });
    let request = |list: &str, tools: &Value, messages: Value| {
        let mut request = json!({ "model": "Coder", "stream": true });
        request["tools"] = json!([tools]);
        request[list] = messages;
        request
    };

    let shared = Shared::new(2).await;
    let speaks = async |protocol: &str| {
        let change = json!({
            "name": "Coder", "protocol": protocol, "context": 65536, "longestAnswer": 8192,
            "tools": true, "pictures": true, "mostRequests": null,
        });
        done(shared.alex.patch(&shared.coder, change).await).await;
    };
    let tool = json!({ "type": "function", "function": function });
    let call = json!({ "id": "call_1", "type": "function",
        "function": { "name": "read", "arguments": "{\"path\":\"a.txt\"}" } });
    let after = json!([wish, { "role": "assistant", "content": null, "tool_calls": [call] },
        { "role": "tool", "tool_call_id": "call_1", "content": "hello" }]);
    let steps = [
        (request("messages", &tool, json!([wish])), CALL),
        (request("messages", &tool, after), ANSWER),
    ];
    uses_a_tool(&shared, "/v1/chat/completions", steps).await;

    speaks("messages").await;
    let tool = json!({ "name": "read", "description": "Reads a file", "input_schema": schema });
    let call = json!({ "type": "tool_use", "id": "call_1", "name": "read",
        "input": { "path": "a.txt" } });
    let result = json!({ "type": "tool_result", "tool_use_id": "call_1", "content": "hello" });
    let after = json!([wish, { "role": "assistant", "content": [call] },
        { "role": "user", "content": [result] }]);
    let steps = [
        (request("messages", &tool, json!([wish])), MESSAGES_CALL),
        (request("messages", &tool, after), MESSAGES_ANSWER),
    ];
    uses_a_tool(&shared, "/v1/messages", steps).await;

    speaks("responses").await;
    let mut tool = function.clone();
    tool["type"] = "function".into();
    let after = json!([wish,
        { "type": "function_call", "id": "fc_1", "call_id": "call_1", "name": "read",
          "arguments": "{\"path\":\"a.txt\"}" },
        { "type": "function_call_output", "call_id": "call_1", "output": "hello" }]);
    let steps = [
        (request("input", &tool, json!([wish])), RESPONSES_CALL),
        (request("input", &tool, after), RESPONSES_ANSWER),
    ];
    uses_a_tool(&shared, "/v1/responses", steps).await;

    let shared = Shared::of(Kind::Ollama, "org/real-coder", "ollama", 2).await;
    let tool = json!({ "type": "function", "function": function });
    let call = json!({ "id": "call_1",
        "function": { "name": "read", "arguments": { "path": "a.txt" } } });
    let after = json!([wish, { "role": "assistant", "content": "", "tool_calls": [call] },
        { "role": "tool", "tool_name": "read", "tool_call_id": "call_1", "content": "hello" }]);
    let steps = [(json!([wish]), OLLAMA_CALL), (after, OLLAMA_ANSWER)].map(|(messages, whole)| {
        let mut request = request("messages", &tool, messages);
        request["truncate"] = false.into();
        request["options"] = json!({ "num_ctx": 65536 });
        (request, whole)
    });
    uses_a_tool(&shared, "/api/chat", steps).await;
}

#[tokio::test]
async fn problems_never_say_where_the_model_server_is() {
    problems_say_little(Shared::new(2).await).await;
}

#[tokio::test]
async fn problems_never_say_what_a_host_reaches() {
    problems_say_little(Shared::through_host(2).await).await;
}

async fn problems_say_little(shared: Shared) {
    let elsewhere = ModelServer::start(Kind::Other, false).await;
    let laptop = &shared.laptop;
    // OpenCode shortens a conversation when it reads this.
    let long = laptop.ask("too long").await.problem(400).await;
    assert!(
        long.contains("maximum context length is 8192 tokens"),
        "{long}"
    );
    let mut said = vec![long];
    for (text, reason) in [
        ("wrong key", "(error 401)"),
        ("a page", "(error 502)"),
        (&*format!("go to {}", elsewhere.url()), "(error 307)"),
    ] {
        let problem = laptop.ask(text).await.problem(503).await;
        assert!(problem.contains(reason), "{text}: {problem}");
        said.push(problem);
    }
    assert!(elsewhere.asked().is_empty());

    let mut cut = laptop.ask("stop in the middle").await;
    assert_eq!(cut.start().await.0, 200);
    let (text, _) = cut.rest().await;
    let last = text.trim().rsplit("data: ").next().unwrap();
    let last: Value = serde_json::from_str(last).unwrap();
    let problem = last["error"]["message"].as_str().unwrap();
    assert!(problem.contains("stopped in the middle"), "{text}");
    said.push(text);
    // Without events, there is no way to say it. So it breaks off.
    let mut whole = request("Coder", "stop in the middle");
    whole["stream"] = false.into();
    let mut cut = laptop.ask_with(whole.to_string()).await;
    assert_eq!(cut.start().await, (200, "application/json".into()));
    assert!(cut.rest().await.1);

    // The key and address, which its own errors have in them.
    for text in &said {
        for secret in [KEY, &shared.models.at, "127.0.0.1"] {
            assert!(!text.contains(secret), "{text}");
        }
    }
    shared.models.stop().await;
    let problem = shared.laptop.ask("answer").await.problem(503).await;
    assert!(problem.contains("doesn't answer"), "{problem}");
    let log = shared.server.output();
    for secret in [KEY, &shared.models.at, "stop in the middle", "real-coder"] {
        assert!(!log.contains(secret), "{log}");
    }
}

#[tokio::test]
async fn people_take_turns_at_the_model_server() {
    let shared = Shared::new(1).await;
    let alex = Device::new(&shared.alex, "tower").await;
    let mut first = shared.laptop.ask("go on").await;
    assert_eq!(first.start().await.0, 200);
    let mut second = shared.laptop.ask("go on").await;
    assert_eq!(second.line().await, json!({ "waiting": 1 }));
    // Alex comes before Riley's second one.
    let mut third = alex.ask("go on").await;
    assert_eq!(third.line().await, json!({ "waiting": 1 }));
    assert_eq!(second.line().await, json!({ "waiting": 2 }));
    shared.running(1).await;
    let since = Instant::now();
    drop(first);
    assert_eq!(third.start().await.0, 200);
    assert!(since.elapsed() < AT_ONCE);
    assert_eq!(second.line().await, json!({ "waiting": 1 }));
    shared.running(1).await;

    // More room counts for those who wait already.
    let more = json!({ "name": "Tower", "address": shared.models.url(), "mostRequests": 2 });
    done(shared.alex.patch(&shared.tower, more).await).await;
    assert_eq!(second.start().await.0, 200);
    shared.running(2).await;
    // Someone who leaves the line doesn't get a turn, but the next one does.
    let mut fourth = shared.laptop.ask("answer").await;
    assert_eq!(fourth.line().await, json!({ "waiting": 1 }));
    let mut fifth = shared.laptop.ask("answer").await;
    assert_eq!(fifth.line().await, json!({ "waiting": 2 }));
    shared.models.asked();
    let since = Instant::now();
    drop(fourth);
    // The server hears of each end by itself. If it heard first that a place is free, that would
    // still be the fourth one's turn.
    assert_eq!(fifth.line().await, json!({ "waiting": 1 }));
    assert!(since.elapsed() < AT_ONCE);
    drop(second);
    assert_eq!(fifth.start().await.0, 200);
    drop(third);
    shared.running(0).await;
    assert_eq!(shared.models.asked(), ["POST /v1/chat/completions"]);
}

#[tokio::test]
async fn a_limit_holds_one_person_back_and_nobody_else() {
    let shared = Shared::new(9).await;
    let limits = format!("{}/limits/{}", shared.coder, shared.person);
    let limit = |at_once: Value, per_minute: Value| {
        let entered = json!({ "atOnce": at_once, "perMinute": per_minute });
        shared.alex.send(Method::PUT, &limits, entered)
    };
    done(limit(json!(1), Value::Null).await).await;
    let mut first = shared.laptop.ask("go on").await;
    assert_eq!(first.start().await.0, 200);
    // Whoever only knows the place still finds it there.
    let limited = json!({ "waiting": 1, "limited": true });
    let mut second = shared.laptop.ask("go on").await;
    assert_eq!(second.line().await, limited);
    // Once the model is full, the limit isn't why.
    for (places, line) in [(1, &json!({ "waiting": 1 })), (9, &limited)] {
        let places =
            json!({ "name": "Tower", "address": shared.models.url(), "mostRequests": places });
        done(shared.alex.patch(&shared.tower, places).await).await;
        assert_eq!(second.line().await, *line);
    }
    // There is room, and Alex has no limit.
    let alex = Device::new(&shared.alex, "tower").await;
    let mut third = alex.ask("go on").await;
    assert_eq!(third.start().await.0, 200);
    shared.running(2).await;
    // A new number counts at once for those who wait, and for what runs already.
    done(limit(json!(2), Value::Null).await).await;
    assert_eq!(second.start().await.0, 200);
    done(limit(Value::Null, json!(1)).await).await;
    drop((first, second, third));
    shared.running(0).await;

    // One begins, and the next one has to wait although nothing runs.
    let mut one = shared.laptop.ask("answer").await;
    assert_eq!(one.start().await.0, 200);
    one.rest().await;
    let mut next = shared.laptop.ask("answer").await;
    assert_eq!(next.line().await, limited);
    done(shared.alex.delete(&limits).await).await;
    assert_eq!(next.start().await.0, 200);
}

/// One that would never end by itself, on a device of its own.
async fn goes_on(shared: &Shared) -> (Device, Answer) {
    let device = Device::new(&shared.riley, "another").await;
    let mut answer = device.ask("go on").await;
    assert_eq!(answer.start().await.0, 200);
    shared.running(1).await;
    (device, answer)
}

async fn ends(shared: &Shared, answer: Answer, reason: &str) {
    let rest = timeout(AT_ONCE, answer.rest()).await;
    let (text, _) = rest.unwrap_or_else(|_| panic!("it goes on, without: {reason}"));
    assert!(text.contains(reason), "{text}");
    shared.running(0).await;
}

#[tokio::test]
async fn an_answer_ends_when_its_person_loses_the_model() {
    const LOST: &str = "You can't use this shared model any more.";
    let shared = Shared::new(9).await;
    let Shared { alex, riley, .. } = &shared;
    let access = format!("{}/access/{}", shared.coder, shared.person);
    let (device, answer) = goes_on(&shared).await;
    done(alex.delete(&access).await).await;
    ends(&shared, answer, LOST).await;
    let problem = device.ask("answer").await.problem(404).await;
    assert!(problem.starts_with(NOT_THERE), "{problem}");

    let family = add(alex, "/groups", json!({ "name": "Family" })).await;
    let member = format!("{family}/members/{}", &shared.person["person-".len()..]);
    let group = family.replace("/groups/", "group-");
    done(alex.put(&member).await).await;
    done(alex.put(&format!("{}/access/{group}", shared.coder)).await).await;
    let (_, answer) = goes_on(&shared).await;
    done(alex.delete(&member).await).await;
    ends(&shared, answer, LOST).await;
    done(alex.put(&member).await).await;

    let (_, answer) = goes_on(&shared).await;
    let published = format!("{}/published", shared.coder);
    done(alex.delete(&published).await).await;
    ends(&shared, answer, LOST).await;
    done(alex.put(&published).await).await;

    let before = riley.json("/sign-ins").await;
    let (_, answer) = goes_on(&shared).await;
    let now = riley.json("/sign-ins").await;
    let mut now = now.as_array().unwrap().iter();
    let is_new = |one: &&Value| {
        !before
            .as_array()
            .unwrap()
            .iter()
            .any(|old| old["id"] == one["id"])
    };
    let device = now.find(is_new).unwrap()["id"].as_str().unwrap();
    done(riley.delete(&format!("/sign-ins/{device}")).await).await;
    ends(&shared, answer, "You are signed out of the swarm.").await;

    let (_, answer) = goes_on(&shared).await;
    done(alex.delete(&shared.tower).await).await;
    ends(&shared, answer, LOST).await;
}

#[tokio::test]
async fn an_answer_ends_when_its_person_is_removed() {
    let shared = Shared::new(1).await;
    let mut running = shared.laptop.ask("go on").await;
    assert_eq!(running.start().await.0, 200);
    let mut waiting = shared.laptop.ask("go on").await;
    waiting.line().await;
    let path = shared.person.replace("person-", "/people/");
    done(shared.alex.delete(&path).await).await;
    let ends = async { (running.rest().await, waiting.rest().await) };
    timeout(AT_ONCE, ends).await.expect("they go on");
    shared.running(0).await;
}

#[tokio::test]
async fn a_host_reaches_what_its_list_has() {
    let mut shared = Shared::through_host(9).await;
    let mut host = shared.host.take().unwrap();
    let Shared { alex, riley, .. } = &shared;
    let mut answer = shared.laptop.ask("answer").await;
    assert_eq!(answer.start().await, (200, "text/event-stream".into()));
    assert_eq!(answer.rest().await, (ANSWER.into(), false));
    let found = format!("{}/found", shared.tower);
    let list = alex.json(&found).await;
    assert_eq!(list["models"][0]["model"], "small");
    let list = addresses(&host.path);
    let saved = alex.json(&list).await;
    assert_eq!(saved[0]["models"], json!(["Coder"]));
    let one = format!("{list}/{}", saved[0]["id"].as_str().unwrap());
    let again = json!({ "address": shared.models.url() });
    let twice = alex.post(&list, again.clone()).await;
    let twice = refused(twice, StatusCode::UNPROCESSABLE_ENTITY).await;
    assert!(twice.contains("already"), "{twice}");

    // Being on the list counts at once, for answers that are running too.
    let (device, answer) = goes_on(&shared).await;
    done(alex.delete(&one).await).await;
    ends(&shared, answer, "You can't use this shared model any more.").await;
    let problem = device.ask("answer").await.problem(404).await;
    assert!(problem.starts_with(NOT_THERE), "{problem}");
    assert_eq!(riley.json("/shared-models").await, json!([]));
    let problem = refused(alex.get(&found).await, StatusCode::CONFLICT).await;
    assert!(
        problem.contains("took this address off the list"),
        "{problem}"
    );
    done(alex.post(&list, again).await).await;
    let audit = audit(alex).await;
    let changes: Vec<_> = audit.iter().filter(|one| one[2] == "Tower").collect();
    let added = changes.iter().filter(|one| one[3] == shared.models.url());
    assert_eq!(added.count(), 2, "{changes:?}");
    let removed = format!("{}. Models: Coder", shared.models.url());
    assert!(changes.iter().any(|one| one[3] == removed), "{changes:?}");

    // Losing the host ends the answer, and nobody waits for one that is away.
    let (device, answer) = goes_on(&shared).await;
    host.worker.kill().await.unwrap();
    ends(&shared, answer, "stopped in the middle").await;
    alex.wait_until_online(&host.path, false).await;
    let problem = device.ask("answer").await.problem(503).await;
    assert!(problem.contains("doesn't answer"), "{problem}");
    let problem = refused(alex.get(&found).await, StatusCode::CONFLICT).await;
    assert!(problem.contains("Tower is offline"), "{problem}");
    (host.worker, host.files.log) = host.files.run_logged();
    alex.wait_until_online(&host.path, true).await;
    let mut answer = device.ask("answer").await;
    assert_eq!(answer.start().await.0, 200);

    // Its model servers go along with it.
    done(alex.delete(&host.path).await).await;
    assert_eq!(alex.json("/model-servers").await, json!([]));
}
