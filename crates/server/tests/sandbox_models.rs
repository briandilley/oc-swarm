//! Using shared models from programs in a sandbox, through everything between them and a stand-in
//! for the model server.

mod support;

use std::time::Duration;

use base64::{Engine, engine::general_purpose::STANDARD};
use ed25519_dalek::SigningKey;
use serde_json::{Value, json};
use support::{
    browser::{Browser, add, done, person, set_access, set_up_with},
    commands::Running,
    home::{Home, id},
    models::{ANSWER, KEY, Kind, MESSAGES_ANSWER, ModelServer, RESPONSES_ANSWER, SETTING},
    worker::{FakeWorker, add_host, create_code},
};
use tokio::time::{sleep, timeout};

const NOT_THERE: &str = "This shared model doesn't exist, or you can't use it.";

/// Alex's machine, and a model server with "Coder", which only Riley may use.
struct Place {
    home: Home,
    models: ModelServer,
    coder: String,
    access: String,
}

impl Place {
    async fn new() -> Self {
        Self::with_worker(&[]).await
    }

    /// With more settings for the worker.
    async fn with_worker(settings: &[(&str, &str)]) -> Self {
        let models = ModelServer::start(Kind::Vllm, true).await;
        let home = Home::on(set_up_with(&[(SETTING, &models.at)]).await, settings).await;
        Self::with(home, models, Value::Null).await
    }

    /// Only the sandbox's own host reaches the model server, and the swarm's server doesn't.
    async fn through_host() -> Self {
        let models = ModelServer::start(Kind::Vllm, true).await;
        let home = Home::new().await;
        let list = format!("{}/model-addresses", home.host);
        let address = json!({ "address": models.at });
        done(home.alex.post(&list, address).await).await;
        let host = id(&home.host).into();
        Self::with(home, models, host).await
    }

    async fn with(home: Home, models: ModelServer, host: Value) -> Self {
        home.use_image("node:24-alpine").await;
        let new = json!({
            "name": "Tower", "address": models.url(), "key": KEY, "mostRequests": 2,
            "hostId": host,
        });
        let tower = add(&home.alex, "/model-servers", new).await;
        let mut new = settings("chat-completions");
        new["model"] = "org/real-coder".into();
        new["everyone"] = false.into();
        let coder = add(&home.alex, &format!("{tower}/models"), new).await;
        let riley = person(&home.alex, "riley").await;
        let access = format!("{coder}/access/{}", riley.replace("/people/", "person-"));
        done(home.alex.put(&access).await).await;
        // Whoever publishes a model is the first who may use it.
        let alex = person(&home.alex, "alex").await;
        let first = format!("{coder}/access/{}", alex.replace("/people/", "person-"));
        done(home.alex.delete(&first).await).await;
        Self {
            home,
            models,
            coder,
            access,
        }
    }

    /// Waits until this many requests are at the model server.
    async fn running(&self, count: usize) {
        let wait = async {
            while self.models.running() != count {
                sleep(Duration::from_millis(20)).await;
            }
        };
        let waited = timeout(Duration::from_secs(20), wait).await;
        assert!(waited.is_ok(), "{} are running", self.models.running());
    }
}

fn settings(protocol: &str) -> Value {
    json!({
        "name": "Coder", "protocol": protocol, "context": 65536, "longestAnswer": 8192,
        "tools": true, "pictures": true, "mostRequests": null,
    })
}

fn request(list: &str, text: &str) -> String {
    let mut request = json!({ "model": "Coder", "stream": true });
    request[list] = json!([{ "role": "user", "content": text }]);
    request.to_string()
}

/// A script that sends this and prints everything it hears. `nc` would either hang up as soon as it
/// has sent everything, or never.
fn asks(first_line: &str, headers: &str, body: &str) -> String {
    let length = body.len();
    let host = if headers.starts_with("Host: ") {
        ""
    } else {
        "Host: 127.0.0.1:3129\r\n"
    };
    let head = format!("{first_line}\r\n{host}Content-Length: {length}\r\n");
    sends(&format!("{head}{headers}\r\n{body}"), 0)
}

/// The same with more bytes after that.
fn sends(text: &str, more: usize) -> String {
    let text = STANDARD.encode(text);
    format!(
        "node -e '
            const server = require(\"net\").connect(3129, \"127.0.0.1\")
            server.on(\"error\", (error) => console.log(error.code)).pipe(process.stdout)
            server.write(Buffer.from(\"{text}\", \"base64\"))
            server.write(Buffer.alloc({more}))'"
    )
}

async fn hears(by: &Browser, sandbox: &str, script: &str) -> String {
    let command = Running::start(by, sandbox, script).await;
    let (output, errors, code) = command.ended().await;
    assert_eq!(code, 0, "{output} {errors}");
    output
}

#[tokio::test]
async fn programs_use_the_models_of_their_owner() {
    let place = Place::new().await;
    let home = &place.home;
    let sandbox = home.create("one").await;
    home.wait_until(&sandbox, "running").await;
    // Without a key, and with the address that every program there has.
    let list = "wget -Y off -qO- $SWARM_MODELS_URL/v1/models";
    let list: Value = serde_json::from_str(&home.inside(&sandbox, list).await).unwrap();
    assert_eq!(list["data"][0]["id"], "Coder");
    assert_eq!(list["data"].as_array().unwrap().len(), 1);
    let list = "wget -Y off -qO- $SWARM_MODELS_URL/api/tags";
    assert_eq!(home.inside(&sandbox, list).await, r#"{"models":[]}"#);

    // Each protocol as it is, with nothing around it.
    for (protocol, path, list, whole) in [
        (
            "chat-completions",
            "/v1/chat/completions",
            "messages",
            ANSWER,
        ),
        ("messages", "/v1/messages", "messages", MESSAGES_ANSWER),
        ("responses", "/v1/responses", "input", RESPONSES_ANSWER),
    ] {
        done(home.alex.patch(&place.coder, settings(protocol)).await).await;
        let post = format!("POST {path} HTTP/1.0");
        let ask = asks(&post, "", &request(list, "answer"));
        let said = hears(&home.riley, &sandbox, &ask).await;
        assert!(said.starts_with("HTTP/1.0 200 OK\r\n"), "{said}");
        assert!(
            said.contains("content-type: text/event-stream\r\n"),
            "{said}"
        );
        assert!(said.ends_with(&format!("\r\n\r\n{whole}")), "{said}");
        let sent = request(list, "answer").replace("Coder", "org/real-coder");
        assert_eq!(place.models.sent(), [sent]);
        assert_eq!(place.models.asked(), [format!("POST {path}")]);

        let wrong = request(list, "answer").replace("\"stream\"", "\"mcp_servers\":[],\"stream\"");
        let said = hears(&home.riley, &sandbox, &asks(&post, "", &wrong)).await;
        assert!(said.starts_with("HTTP/1.0 400 "), "{said}");
        let (_, error) = said.split_once("\r\n\r\n").unwrap();
        let error: Value = serde_json::from_str(error).unwrap();
        let problem = error["error"]["message"].as_str().unwrap();
        assert!(problem.contains("doesn't pass on mcp_servers"), "{problem}");
    }

    // An answer that ends in the middle doesn't look like a whole one.
    let post = "POST /v1/responses HTTP/1.1";
    let ask = asks(post, "", &request("input", "stop in the middle"));
    let said = hears(&home.riley, &sandbox, &ask).await;
    assert!(said.starts_with("HTTP/1.1 200 OK\r\n"), "{said}");
    assert!(said.contains("stopped in the middle"), "{said}");
    place.models.asked();

    // Nothing else gets through, however it is asked.
    let web_page = "Origin: https://evil.test\r\n";
    // A page whose site has the sandbox's own address. Browsers name no origin then.
    let renamed = "Host: evil.test:3129\r\n";
    let twice = "Host: localhost\r\nHost: evil.test\r\n";
    let marked = "x-swarm-to-model-server: 1\r\n";
    let good = request("input", "answer");
    for (first_line, headers, status) in [
        ("POST /v1/embeddings HTTP/1.0", "", "404"),
        ("DELETE /v1/responses HTTP/1.0", "", "404"),
        ("POST /api/pull HTTP/1.0", "", "404"),
        ("GET /api/me HTTP/1.0", "", "404"),
        ("POST http://169.254.169.254/ HTTP/1.0", "", "404"),
        ("POST /v1/responses HTTP/1.0", web_page, "403"),
        ("POST /v1/responses HTTP/1.0", "Origin: null\r\n", "403"),
        ("GET /v1/models HTTP/1.0", renamed, "403"),
        ("GET /api/tags HTTP/1.0", twice, "403"),
        ("POST /v1/responses HTTP/1.0", renamed, "403"),
        ("GET /v1/models HTTP/1.0", "Host: LocalHost:3129\r\n", "200"),
        ("GET /v1/models HTTP/1.0", "Host: [::1]\r\n", "200"),
        ("POST /v1/responses HTTP/1.0", marked, "508"),
    ] {
        let said = hears(&home.riley, &sandbox, &asks(first_line, headers, &good)).await;
        assert!(
            said.starts_with(&format!("HTTP/1.0 {status} ")),
            "{first_line}: {said}"
        );
    }
    assert!(place.models.asked().is_empty(), "it heard something");

    // Also hears the answer if it still sends when that comes.
    let large = "POST /v1/messages/count_tokens HTTP/1.0\r\nContent-Length: 4000000\r\n\r\n";
    let large = sends(large, 4_000_000);
    let said = hears(&home.riley, &sandbox, &large).await;
    assert!(said.contains("There are only shared models"), "{said}");

    // Nothing in the sandbox knows where the model server is, and neither does the server's log.
    let secrets = [KEY, &place.models.at, "org/real-coder"];
    let search = format!(
        "all='-F -e {} -e {} -e {}'; cat /proc/[0-9]*/environ 2>/dev/null | grep -a $all
        grep -rl $all /home /tmp /run /etc /var 2>/dev/null; true",
        secrets[0], secrets[1], secrets[2]
    );
    assert_eq!(home.inside(&sandbox, &search).await, "");
    // It does find what is there.
    let known = search.replace(secrets[1], "127.0.0.1:3129");
    assert_ne!(home.inside(&sandbox, &known).await, "");
    let log = home.server.output();
    for secret in secrets {
        assert!(!log.contains(secret), "{log}");
    }
}

#[tokio::test]
async fn programs_use_a_model_that_only_their_host_reaches() {
    let place = Place::through_host().await;
    let home = &place.home;
    let sandbox = home.create("one").await;
    home.wait_until(&sandbox, "running").await;
    let ask = asks(
        "POST /v1/chat/completions HTTP/1.0",
        "",
        &request("messages", "answer"),
    );
    let said = hears(&home.riley, &sandbox, &ask).await;
    assert!(said.starts_with("HTTP/1.0 200 "), "{said}");
    assert!(said.ends_with(ANSWER), "{said}");
    assert_eq!(place.models.sent().len(), 1);

    // The way through the server is the only one, although both are on the same computer.
    let straight = format!(
        "wget -Y off -T 3 -qO- {}/v1/models || echo no",
        place.models.url()
    );
    let said = hears(&home.riley, &sandbox, &straight).await;
    assert_eq!(said.trim(), "no");
    assert!(
        place
            .models
            .asked()
            .iter()
            .all(|one| one.starts_with("POST"))
    );

    // Nobody can use it once the address is off the host's list, in the middle of an answer too.
    let endless = asks(
        "POST /v1/chat/completions HTTP/1.1",
        "",
        &request("messages", "go on"),
    );
    let command = Running::start(&home.riley, &sandbox, &endless).await;
    place.running(1).await;
    let list = format!("{}/model-addresses", home.host);
    let one = home.alex.json(&list).await[0]["id"].clone();
    let one = format!("{list}/{}", one.as_str().unwrap());
    done(home.alex.delete(&one).await).await;
    let (said, _, _) = command.ended().await;
    assert!(
        said.contains("can't use this shared model any more"),
        "{said}"
    );
    place.running(0).await;
}

/// The other tests do the same with the proxy.
#[tokio::test]
async fn programs_use_models_with_the_normal_network_too() {
    let place = Place::with_worker(&[("SWARM_TEST_NETWORK_CHECK", "on")]).await;
    let home = &place.home;
    home.choose_normal_network().await;
    let sandbox = home.create("one").await;
    let seen = home.wait_until(&sandbox, "running").await;
    assert_eq!(seen["network"], "normal");
    // Nothing leads there but this address.
    let proxy = "env | grep -ic _proxy || true";
    assert_eq!(home.inside(&sandbox, proxy).await, "0");
    let list = "wget -qO- $SWARM_MODELS_URL/v1/models";
    let list: Value = serde_json::from_str(&home.inside(&sandbox, list).await).unwrap();
    assert_eq!(list["data"][0]["id"], "Coder");
    let post = "POST /v1/chat/completions HTTP/1.0";
    let ask = asks(post, "", &request("messages", "answer"));
    let said = hears(&home.riley, &sandbox, &ask).await;
    assert!(said.starts_with("HTTP/1.0 200 "), "{said}");
    assert!(said.ends_with(ANSWER), "{said}");
    assert_eq!(place.models.sent().len(), 1);

    let endless = asks(post, "", &request("messages", "go on"));
    let command = Running::start(&home.riley, &sandbox, &endless).await;
    place.running(1).await;
    done(home.alex.delete(&place.access).await).await;
    let (said, _, _) = command.ended().await;
    assert!(
        said.contains("can't use this shared model any more"),
        "{said}"
    );
    place.running(0).await;
}

#[tokio::test]
async fn a_sandbox_only_counts_as_its_own_owner() {
    let place = Place::new().await;
    let home = &place.home;
    let rileys = home.create("rileys").await;
    home.wait_until(&rileys, "running").await;
    let alex = person(&home.alex, "alex").await;
    set_access(&home.alex, &home.settings, &alex, true).await;
    let sandboxes = format!("{}/sandboxes", home.machine);
    let added = home.alex.post(&sandboxes, json!({ "name": "alexs" })).await;
    let added = done(added).await;
    let alexs = format!("/sandboxes/{}", added["id"].as_str().unwrap());
    let runs = |sandbox: &Value| sandbox["state"] == "running";
    home.alex.wait_for(&alexs, runs).await;

    // On the same host. Being an administrator changes nothing.
    let ask = asks(
        "POST /v1/chat/completions HTTP/1.0",
        "",
        &request("messages", "answer"),
    );
    let said = hears(&home.riley, &rileys, &ask).await;
    assert!(said.ends_with(ANSWER), "{said}");
    let said = hears(&home.alex, &alexs, &ask).await;
    assert!(said.starts_with("HTTP/1.0 404 "), "{said}");
    assert!(said.contains(NOT_THERE), "{said}");
    let list = "wget -Y off -qO- $SWARM_MODELS_URL/v1/models";
    let list = hears(&home.alex, &alexs, list).await;
    assert!(list.contains("\"data\":[]"), "{list}");

    // Another host can't ask as if it had Riley's sandbox.
    let host = add_host(&home.alex, "Attic").await;
    let code = create_code(&home.alex, &host).await;
    let mut worker = FakeWorker::connect(&home.server).await;
    let hello = worker.hello(&SigningKey::from_bytes(&[1; 32]), &code);
    assert_eq!(worker.introduce(hello).await, Ok(()));
    let list = "GET /v1/models HTTP/1.0\r\n\r\n";
    let said = worker.ask_models(id(&rileys), list).await;
    assert!(said.starts_with("HTTP/1.0 403 "), "{said}");
    assert!(!said.contains("Coder"), "{said}");
}

#[tokio::test]
async fn an_answer_ends_with_the_access_or_the_program() {
    let place = Place::new().await;
    let home = &place.home;
    let sandbox = home.create("one").await;
    home.wait_until(&sandbox, "running").await;
    let post = "POST /v1/chat/completions HTTP/1.1";
    let endless = asks(post, "", &request("messages", "go on"));

    // In the middle, and says why in the protocol's own form.
    let command = Running::start(&home.riley, &sandbox, &endless).await;
    place.running(1).await;
    done(home.alex.delete(&place.access).await).await;
    let (said, _, _) = command.ended().await;
    assert!(
        said.contains("can't use this shared model any more"),
        "{said}"
    );
    place.running(0).await;
    done(home.alex.put(&place.access).await).await;

    // A program that leaves gives its place back.
    let leaves = format!(
        "({endless}) > /tmp/said & until grep -q word /tmp/said; do sleep 0.1; done
        sleep 1; pkill node"
    );
    let command = Running::start(&home.riley, &sandbox, &leaves).await;
    place.running(1).await;
    command.ended().await;
    place.running(0).await;

    // So does someone who loses the machine.
    let _command = Running::start(&home.riley, &sandbox, &endless).await;
    place.running(1).await;
    let riley = person(&home.alex, "riley").await;
    set_access(&home.alex, &home.settings, &riley, false).await;
    place.running(0).await;
}

#[tokio::test]
async fn an_answer_of_a_model_keeps_its_sandbox_awake() {
    let models = ModelServer::start(Kind::Vllm, true).await;
    let settings = [(SETTING, &*models.at), ("SWARM_TEST_SLEEP_LOOKS", "1")];
    let home = Home::on(set_up_with(&settings).await, &[]).await;
    let place = Place::with(home, models, Value::Null).await;
    let home = &place.home;
    let path = format!("{}/set-up", home.machine);
    let made = done(home.riley.post(&path, Value::Null).await).await;
    let sandbox = format!("/sandboxes/{}", made["id"].as_str().unwrap());
    home.wait_until(&sandbox, "running").await;

    // In the background, because a command would count itself.
    let post = "POST /v1/chat/completions HTTP/1.1";
    let endless = asks(post, "", &request("messages", "go on"));
    let start = format!("({endless}) > /dev/null 2>&1 &");
    home.inside(&sandbox, &start).await;
    place.running(1).await;
    // It would sleep after 15 seconds, and hears of the answer every 10.
    let passes = "UPDATE sandboxes SET used_at = now() - interval '29 minutes 45 seconds'";
    home.database.run(passes).await;
    for _ in 0..50 {
        let shown = home.riley.json(&sandbox).await;
        assert_eq!(shown["state"], "running", "{shown}");
        sleep(Duration::from_millis(500)).await;
    }
    assert_eq!(place.models.running(), 1);

    // The lists and what is refused aren't work.
    let list = asks("GET /v1/models HTTP/1.1", "", "");
    let refused = request("messages", "answer").replace("Coder", "Unknown");
    let refused = asks(post, "", &refused);
    let polls = format!(
        "pkill node; (while true; do {list}; {refused}; sleep 1; done) > /tmp/said 2>&1 &
        until grep -q \"doesn't exist\" /tmp/said && grep -q '\"Coder\"' /tmp/said; do sleep 0.1; done"
    );
    home.inside(&sandbox, &polls).await;
    place.running(0).await;
    home.database.run(passes).await;
    home.wait_until(&sandbox, "asleep").await;
}
