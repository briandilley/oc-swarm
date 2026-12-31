//! Sessions that work with a self-hosted model, which Alex shares with Riley. The stand-in for the
//! AI service is the model server here.

use std::collections::HashSet;

use ed25519_dalek::SigningKey;
use reqwest::Method;

use super::{comeback::so_far, models::choose, shared::Laptop, *};
use support::{
    browser::add,
    worker::{FakeWorker, add_host},
};

pub const MODEL_KEY: &str = "model-SECRET-0123456789";
const GONE: &str = "You can't use this shared model any more. Choose another model.";

/// A model as Alex sees it.
pub struct Model {
    path: String,
}

impl Model {
    pub fn at(path: String) -> Self {
        Self { path }
    }

    pub fn id(&self) -> &str {
        id(&self.path)
    }

    pub fn path(&self) -> &str {
        &self.path
    }
}

impl Place {
    /// Alex's model server at an address.
    pub async fn model_server(&self, address: &str) -> String {
        let new = json!({
            "name": format!("At {address}"), "address": format!("http://{address}"),
            "key": MODEL_KEY, "mostRequests": 4, "hostId": null,
        });
        add(&self.home.alex, "/model-servers", new).await
    }

    async fn places_at_once(&self, server: &str, most: u32) {
        let change = json!({
            "name": "Tower", "address": format!("http://{}", self.service),
            "mostRequests": most, "hostId": null,
        });
        done(self.home.alex.patch(server, change).await).await;
    }

    /// Shares a model of a server with everyone, or with nobody yet.
    pub async fn publish(&self, server: &str, name: &str, everyone: bool) -> Model {
        self.publish_with(server, name, everyone, true).await
    }

    async fn publish_with(&self, server: &str, name: &str, everyone: bool, tools: bool) -> Model {
        let new = json!({
            "model": format!("real-{}", name.to_lowercase()), "name": name,
            "protocol": "chat-completions", "context": 65536, "longestAnswer": 8192,
            "tools": tools, "pictures": false, "mostRequests": null, "everyone": everyone,
        });
        let path = add(&self.home.alex, &format!("{server}/models"), new).await;
        Model { path }
    }

    /// What Riley used, as they see it themselves and as an administrator does.
    async fn totals(&self) -> [(&str, String); 2] {
        let Home { alex, riley, .. } = &self.home;
        let theirs = format!("{}/usage?days=30", person(alex, "riley").await);
        [
            (
                "riley",
                riley.json("/usage/shown?days=30").await.to_string(),
            ),
            ("alex", alex.json(&theirs).await.to_string()),
        ]
    }

    async fn rename(&self, model: &Model, name: &str) {
        let change = json!({
            "name": name, "protocol": "chat-completions", "context": 65536, "longestAnswer": 8192,
            "tools": true, "pictures": false, "mostRequests": null,
        });
        done(self.home.alex.patch(&model.path, change).await).await;
    }

    pub async fn let_riley_use(&self, model: &Model, may: bool) {
        let alex = &self.home.alex;
        let riley = person(alex, "riley").await;
        let riley = riley.replace("/people/", "person-");
        let access = format!("{}/access/{riley}", model.path);
        let changed = if may {
            alex.put(&access).await
        } else {
            alex.delete(&access).await
        };
        done(changed).await;
    }

    /// Riley's connection to all shared models.
    pub async fn shared(&self) -> String {
        let shared = self.home.riley.json("/agent-models").await;
        shared["id"].as_str().unwrap().into()
    }

    async fn try_to_use(&self, model: &str, prompt: &str) -> reqwest::Response {
        let mut new = self.new_session(prompt);
        new["aiConnectionId"] = self.shared().await.into();
        new["model"] = model.into();
        self.home.riley.post("/sessions", new).await
    }

    pub async fn start_on(&self, model: &Model, prompt: &str) -> String {
        let added = done(self.try_to_use(model.id(), prompt).await).await;
        format!("/sessions/{}", added["id"].as_str().unwrap())
    }

    /// What the agent daemon hears if it sends this to a shared model.
    async fn asks_from_daemon(&self, session: &str, path: &str, body: &Value) -> String {
        self.asks_with(&as_session(session), path, body).await
    }

    async fn asks_with(&self, headers: &Value, path: &str, body: &Value) -> String {
        asks_from(&self.daemon().await, headers, path, body).await
    }
}

/// How OpenCode in a daemon says which session asks.
pub(super) fn as_session(session: &str) -> Value {
    json!({ "swarm-session": format!("ses_{}", id(session)), "swarm-session-is-root": "true" })
}

/// The same for any agent daemon, by its container.
pub(super) async fn asks_from(daemon: &str, headers: &Value, path: &str, body: &Value) -> String {
    let script = format!(
        "const request = require('node:http').request(
             {{ host: 'models.swarm', path: '{path}', method: 'POST',
                headers: {headers} }},
             (answer) => answer.setEncoding('utf8').on('data', (text) => console.log(text)))
         request.on('error', (error) => console.log(error.message)).end(`{body}`)"
    );
    let run = ["exec", daemon, "sh", "-c"];
    let command = "NODE_USE_ENV_PROXY=1 node -e \"$0\"";
    docker(&[&run[..], &[command, &script]].concat()).await
}

/// Why a turn ended.
fn problem(entries: &[Value]) -> String {
    let ended = of(entries, "ended");
    ended.last().unwrap()["problem"]
        .as_str()
        .unwrap_or_default()
        .into()
}

pub(super) fn question(model: &str, text: &str) -> Value {
    json!({
        "model": model, "stream": true, "messages": [{ "role": "user", "content": text }],
        "tools": [{ "type": "function", "function": { "name": "read", "parameters": {} } }],
    })
}

#[tokio::test]
async fn remote_agents_use_shared_models() {
    let place = Place::new().await;
    let riley = &place.home.riley;
    assert_eq!(riley.json("/agent-models").await, Value::Null);
    let laptop = Laptop::new(&place, riley, "Laptop").await;
    let tower = place.model_server(&place.service).await;
    let coder = place.publish(&tower, "Coder", true).await;
    let writer = place.publish(&tower, "Writer", true).await;
    place.publish(&tower, "Private", false).await;
    // An agent could do nothing with this one.
    let talker = place.publish_with(&tower, "Talker", true, false).await;

    let shared = place.shared().await;
    let offered = riley.json("/agent-models").await;
    assert_eq!(offered["machines"], json!([id(&place.home.machine)]));
    let models = riley
        .json(&format!("/ai-connections/{shared}/models"))
        .await;
    let expected = json!([
        { "id": coder.id(), "name": "Coder" }, { "id": writer.id(), "name": "Writer" }
    ]);
    assert_eq!(models, expected);
    // It isn't one of Riley's own, which can be changed.
    let own = riley.json("/ai-connections").await;
    assert_eq!(own.as_array().unwrap().len(), 1, "{own}");
    let path = format!("/ai-connections/{shared}");
    let renamed = riley.patch(&path, json!({ "name": "Mine" })).await;
    refused(renamed, StatusCode::NOT_FOUND).await;
    refused(riley.delete(&path).await, StatusCode::NOT_FOUND).await;
    // Nor one of Alex's.
    let theirs = place.home.alex.get(&format!("{path}/models")).await;
    refused(theirs, StatusCode::NOT_FOUND).await;
    let why = place.try_to_use(talker.id(), "say: Hello").await;
    assert_eq!(refused(why, StatusCode::CONFLICT).await, GONE);
    // Riley may have one of the same name.
    let same = json!({ "name": "Shared local models", "provider": "openai", "key": NEW_KEY });
    done(riley.post("/ai-connections", same).await).await;

    let session = place
        .start_on(&coder, "shell: echo penguins\nsay: They swim")
        .await;
    let entries = allowed_turn(&place, &session, 0).await;
    assert_eq!(of(&entries, "text")[0]["text"], "They swim");
    let real = |name: &str| (format!("Bearer {MODEL_KEY}"), name.to_owned());
    let asked = || {
        let all = place.asked.all().into_iter();
        all.map(|(key, question)| (key, question["model"].as_str().unwrap().to_owned()))
    };
    // Also for the title.
    let has_title = |session: &Value| session["title"] == "A fitting title";
    let shown = riley.wait_for(&session, has_title).await;
    assert_eq!(asked().count(), 3);
    assert!(asked().all(|one| one == real("real-coder")));
    // It also knows where it works once the conversation was summed up.
    let instructions = place.last_instructions();
    assert!(instructions.contains("working in OpenCode Swarm"));
    place.sum_up(&session).await;
    assert_eq!(place.last_instructions(), instructions);
    assert_eq!(shown["model"], coder.id());
    assert_eq!(shown["modelName"], "Coder");
    assert_eq!(shown["needsConnection"], false);

    // The daemon knows neither the key nor the address.
    let search = format!(
        "grep -rlF -e {MODEL_KEY} -e {} -e real-coder /home/agent; true",
        place.service
    );
    let daemon = place.daemon().await;
    assert_eq!(docker(&["exec", &daemon, "sh", "-c", &search]).await, "");

    // To another one, and to a service with a key. The history has their names.
    for (nth, (connection, model)) in [(&shared, writer.id()), (&place.connection, "test-model")]
        .into_iter()
        .enumerate()
    {
        let seen = i32::try_from(nth).unwrap();
        done(choose(&laptop, &session, connection, model, seen).await).await;
        let before = personal::latest_in(&place, &session).await;
        place.prompt(&session, "say: Changed").await;
        let entries = turn(&place, &session, before).await;
        let name = ["Writer", "test-model"][nth];
        assert_eq!(of(&entries, "model")[0]["model"], name);
        let last = place.asked.by_agents().pop().unwrap();
        assert_eq!(last.1, ["real-writer", "test-model"][nth]);
    }

    // Riley sees what was used by name, also once the model is gone. Nobody pays for it.
    done(place.home.alex.delete(&coder.path).await).await;
    assert_eq!(riley.json(&session).await["modelName"], "test-model");
    let counted = "SELECT count(DISTINCT model)::text FROM usage WHERE provider = 'shared'";
    let both = async {
        while place.home.database.text(counted).await != "2" {
            sleep(Duration::from_millis(100)).await;
        }
    };
    timeout(Duration::from_secs(30), both).await.unwrap();
    let used = riley.json("/usage?days=30").await;
    let names: Vec<_> = used["models"].as_array().unwrap().iter().collect();
    let of_coder = names.iter().find(|one| one["name"] == "Coder");
    let of_coder = of_coder.unwrap_or_else(|| panic!("{used}"));
    assert_eq!(of_coder["unpriced"], false, "{of_coder}");
}

#[tokio::test]
async fn a_session_goes_on_after_it_lost_its_shared_model() {
    let place = Place::new().await;
    let riley = &place.home.riley;
    let tower = place.model_server(&place.service).await;
    let coder = place.publish(&tower, "Coder", false).await;
    let writer = place.publish(&tower, "Writer", true).await;
    place.let_riley_use(&coder, true).await;

    // In the middle of an answer.
    place.asked.hold(true);
    let session = place.start_on(&coder, "say: Half |an answer").await;
    being_written(&place, &session, "Half ").await;
    place.let_riley_use(&coder, false).await;
    let entries = turn(&place, &session, 0).await;
    assert!(problem(&entries).contains(GONE), "{entries:?}");
    place.asked.hold(false);
    assert_eq!(place.asked.by_agents().len(), 1);

    // Then prompts say so at once, and Riley can choose another shared one on the page.
    let shown = riley.wait_for(&session, |one| one["problem"] == GONE).await;
    assert_eq!(shown["needsConnection"], true);
    assert_eq!(shown["modelGone"], true);
    let prompts = format!("{session}/prompts");
    let prompt = json!({ "text": "say: Hello" });
    let why = refused(riley.post(&prompts, prompt).await, StatusCode::CONFLICT).await;
    assert_eq!(why, GONE);
    let chosen = json!({ "aiConnectionId": place.shared().await, "model": writer.id() });
    let path = format!("{session}/ai-connection");
    done(riley.post(&path, chosen).await).await;
    let before = personal::latest_in(&place, &session).await;
    place.prompt(&session, "say: On with it").await;
    let entries = turn(&place, &session, before).await;
    assert_eq!(of(&entries, "text")[0]["text"], "On with it");
    assert!(place.last_question().contains("Half"));

    // Before the agent got a prompt, which is then taken back. In one step, because the server
    // would otherwise send it at once.
    let lose = "CREATE FUNCTION lose_model() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN
             DELETE FROM shared_models WHERE name = 'Writer'; RETURN NULL; END $$;
         CREATE TRIGGER lose_model AFTER INSERT ON session_prompts
             FOR EACH ROW EXECUTE FUNCTION lose_model()";
    place.home.database.run(lose).await;
    let before = last_number(&entries);
    place.prompt(&session, "say: Too late").await;
    let is_dropped = |entries: &[Value]| !of(entries, "dropped").is_empty();
    let entries = until(&place, &session, before, is_dropped).await;
    let dropped = of(&entries, "dropped")[0];
    assert!(dropped.to_string().contains(GONE), "{dropped}");
    let shown = place.wait_for_state(&session, "idle").await;
    assert_eq!(shown["modelName"], "Writer");
    let mut asked = place.asked.all().into_iter();
    assert!(asked.all(|(_, question)| !question.to_string().contains("Too late")));
}

#[tokio::test]
async fn an_offline_model_ends_the_turn_and_changes_nothing_else() {
    let place = Place::new().await;
    let riley = &place.home.riley;
    let laptop = Laptop::new(&place, riley, "Laptop").await;
    let tower = place.model_server(&place.service).await;
    let coder = place.publish(&tower, "Coder", true).await;
    let attic = place.model_server(NOBODY).await;
    let asleep = place.publish(&attic, "Asleep", true).await;

    let session = place.start_on(&asleep, "say: Hello").await;
    let entries = turn(&place, &session, 0).await;
    let why = problem(&entries);
    assert!(why.contains("server of this model doesn't answer"), "{why}");
    // Nothing went to another model, and nobody tries again.
    assert!(place.asked.all().is_empty());
    assert!(of(&entries, "retry").is_empty(), "{entries:?}");
    let shown = place.wait_for_state(&session, "idle").await;
    assert_eq!(shown["modelName"], "Asleep");
    let sandbox = place.sandbox(&session).await;
    assert_eq!(riley.json(&sandbox).await["state"], "running");

    let shared = place.shared().await;
    done(choose(&laptop, &session, &shared, coder.id(), 0).await).await;
    let before = personal::latest_in(&place, &session).await;
    place.prompt(&session, "say: Here I am").await;
    let entries = turn(&place, &session, before).await;
    assert_eq!(of(&entries, "text")[0]["text"], "Here I am");
    assert!(place.last_question().contains("Hello"));
}

#[tokio::test]
async fn daemons_only_ask_what_their_sessions_use() {
    let place = Place::new().await;
    let tower = place.model_server(&place.service).await;
    let coder = place.publish(&tower, "Coder", true).await;
    let writer = place.publish(&tower, "Writer", true).await;
    let session = place.start_on(&coder, "say: Hello").await;
    turn(&place, &session, 0).await;
    let has_title = |session: &Value| session["title"] == "A fitting title";
    place.home.riley.wait_for(&session, has_title).await;
    let asked = place.asked.all().len();
    let chat = "/v1/chat/completions";

    // Riley may use this one too, but no session here has it.
    let said = place
        .asks_from_daemon(&session, chat, &question(writer.id(), "say: No"))
        .await;
    assert!(said.contains("No session here uses this"), "{said}");
    assert_eq!(place.asked.all().len(), asked);
    let said = place
        .asks_from_daemon(&session, "/v1/models", &json!({}))
        .await;
    assert!(!said.contains("Coder"), "{said}");
    let hello = question(coder.id(), "say: Yes");
    // Not for a session that isn't there either.
    let other = format!("/sessions/{}", uuid::Uuid::new_v4());
    let said = place.asks_from_daemon(&other, chat, &hello).await;
    assert!(said.contains("No session here uses this"), "{said}");
    assert_eq!(place.asked.all().len(), asked);
    let said = place.asks_from_daemon(&session, chat, &hello).await;
    assert!(said.contains("{\"status\":200,"), "{said}");
    assert!(said.contains("Yes"), "{said}");

    // Subagents use it too, and nobody asks the same twice, which would take places from others.
    let asked = place.asked.all().len();
    place
        .prompt(&session, "subagent: say: Helped\nsay: Done")
        .await;
    // The agent hears of it once its subagent is done.
    place.until_asked(&session, "</background-result>").await;
    let questions = place.asked.all().split_off(asked);
    let questions = questions.iter().map(|(_, question)| question.to_string());
    let questions: Vec<_> = questions.collect();
    let of_subagent = |one: &&String| one.contains("You are a subagent spawned");
    assert_eq!(questions.iter().filter(of_subagent).count(), 1);
    let different: HashSet<_> = questions.iter().collect();
    assert_eq!(different.len(), questions.len(), "{questions:?}");
    // But they can't choose another one.
    let before = personal::latest_in(&place, &session).await;
    let other = format!("ai-{}/{}", place.shared().await, writer.id());
    let steps = format!("delegate: {other} say: Helped\nsay: Done");
    place.prompt(&session, &steps).await;
    turn(&place, &session, before).await;
    let heard = place.last_question();
    assert!(
        heard.contains("can only use its own shared model"),
        "{heard}"
    );
    let mut models = place.asked.by_agents().into_iter();
    assert!(models.all(|(_, model)| model == "real-coder"));

    // Another host can't ask as if it had Riley's daemon, and no sandbox counts as one.
    let agent = "SELECT id::text FROM agents LIMIT 1";
    let agent = place.home.database.text(agent).await;
    let body = hello.to_string();
    let request = format!(
        "POST {chat} HTTP/1.0\r\nSwarm-Session: ses_{}\r\nContent-Length: {}\r\n\r\n{body}",
        id(&session),
        body.len()
    );
    let asked = place.asked.all().len();
    let alex = &place.home.alex;
    for (n, claimed) in [&*agent, id(&place.sandbox(&session).await)]
        .into_iter()
        .enumerate()
    {
        let host = add_host(alex, &format!("Attic {n}")).await;
        let code = create_code(alex, &host).await;
        let mut worker = FakeWorker::connect(&place.home.server).await;
        let key = SigningKey::from_bytes(&[u8::try_from(n).unwrap() + 1; 32]);
        let hello = worker.hello(&key, &code);
        assert_eq!(worker.introduce(hello).await, Ok(()));
        let said = worker.ask_models_as(claimed, true, &request).await;
        assert!(said.starts_with("HTTP/1.0 403 "), "{said}");
    }
    assert_eq!(place.asked.all().len(), asked);
}

#[tokio::test]
async fn older_daemons_ask_without_naming_the_session() {
    let place = Place::new().await;
    let tower = place.model_server(&place.service).await;
    let coder = place.publish(&tower, "Coder", true).await;
    let writer = place.publish(&tower, "Writer", true).await;
    let session = place.start_on(&coder, "say: Hello").await;
    turn(&place, &session, 0).await;

    // They only know the ID of a subagent, or none.
    let chat = "/v1/chat/completions";
    for headers in [
        json!({ "swarm-session": "ses_0a1b2c3d4e5fSubagent" }),
        json!({}),
    ] {
        let hello = question(coder.id(), "say: Yes");
        let said = place.asks_with(&headers, chat, &hello).await;
        assert!(said.contains("{\"status\":200,"), "{said}");
        assert!(said.contains("Yes"), "{said}");
        // Riley may use this one too, but no session here has it.
        let other = question(writer.id(), "say: No");
        let said = place.asks_with(&headers, chat, &other).await;
        assert!(said.contains("No session here uses this"), "{said}");
    }
    let mut models = place.asked.by_agents().into_iter();
    assert!(models.all(|(_, model)| model == "real-coder"));
}

#[tokio::test]
async fn a_new_daemon_goes_on_with_a_shared_model() {
    let place = Place::new().await;
    let tower = place.model_server(&place.service).await;
    let coder = place.publish(&tower, "Coder", true).await;
    // The very first daemon, and then one that starts for the next prompt.
    let session = place.start_on(&coder, "say: One").await;
    let entries = turn(&place, &session, 0).await;
    assert_eq!(of(&entries, "text")[0]["text"], "One");
    place.puts_daemon_to_sleep().await;
    place.prompt(&session, "say: Two").await;
    let entries = turn(&place, &session, last_number(&entries)).await;
    assert_eq!(of(&entries, "text")[0]["text"], "Two");
}

/// Anyone can call a model of their own service like the ID of someone else's shared model.
#[tokio::test]
async fn nobody_reads_the_name_of_a_model_that_they_never_had() {
    let place = Place::new().await;
    let riley = &place.home.riley;
    let tower = place.model_server(&place.service).await;
    let secret = place.publish(&tower, "Secret", false).await;
    let unknown = uuid::Uuid::new_v4().to_string();
    let mut sessions = Vec::new();
    for model in [secret.id(), &unknown] {
        let mut new = place.new_session("say: Hello");
        new["model"] = model.into();
        let added = done(riley.post("/sessions", new).await).await;
        let session = format!("/sessions/{}", added["id"].as_str().unwrap());
        turn(&place, &session, 0).await;
        assert_eq!(riley.json(&session).await["modelName"], model);
        let is_counted = |usage: &Value| usage.to_string().contains(model);
        let usage = riley.wait_for("/usage?days=30", is_counted).await;
        assert!(!usage.to_string().contains("Secret"), "{usage}");
        sessions.push((session, model));
    }

    // Totals never name models of such services, but those of others.
    let earlier = "UPDATE usage SET day = day - 3, provider = 'openai'";
    place.home.database.run(earlier).await;
    for (by, totals) in place.totals().await {
        let has = |text| totals.contains(text);
        assert!(
            has(secret.id()) && has(&unknown) && !has("Secret"),
            "{by}: {totals}"
        );
    }

    // Nor does choosing it for later say it, or losing the connection.
    let other = place.connect("Other").await;
    let (session, model) = &sessions[0];
    let laptop = Laptop::new(&place, riley, "Laptop").await;
    done(choose(&laptop, session, &other, model, 0).await).await;
    let before = personal::latest_in(&place, session).await;
    place.prompt(session, "say: Again").await;
    turn(&place, session, before).await;
    let entries = format!("{:?}", so_far(&place, session).await);
    assert!(!entries.contains("Secret"), "{entries}");
    place.disconnect(&other).await;
    place.disconnect(&place.connection).await;
    for (session, model) in &sessions {
        let shown = riley.json(session).await;
        assert_eq!(shown["modelName"], *model, "{shown}");
        assert_eq!(shown["needsConnection"], true, "{shown}");
    }
}

#[tokio::test]
async fn a_lost_model_keeps_the_name_from_back_then() {
    let place = Place::new().await;
    let riley = &place.home.riley;
    let tower = place.model_server(&place.service).await;
    let coder = place.publish(&tower, "Coder", false).await;
    place.let_riley_use(&coder, true).await;
    let session = place.start_on(&coder, "say: Hello").await;
    turn(&place, &session, 0).await;
    let name = async || riley.json(&session).await["modelName"].clone();
    place.rename(&coder, "Better coder").await;
    assert_eq!(name().await, "Better coder");

    place.let_riley_use(&coder, false).await;
    place.rename(&coder, "Plans").await;
    assert_eq!(name().await, "Better coder");
    let usage = riley.json("/usage?days=30").await.to_string();
    assert!(!usage.contains("Plans"), "{usage}");
    place
        .home
        .database
        .run("UPDATE usage SET day = day - 3")
        .await;
    for (by, totals) in place.totals().await {
        let has = |text| totals.contains(text);
        assert!(has("Better coder") && !has("Plans"), "{by}: {totals}");
    }
    place.let_riley_use(&coder, true).await;
    assert_eq!(name().await, "Plans");
}

#[tokio::test]
async fn a_session_shows_its_place_in_line() {
    let place = Place::new().await;
    let tower = place.model_server(&place.service).await;
    let coder = place.publish(&tower, "Coder", true).await;
    place.places_at_once(&tower, 1).await;
    place.asked.hold(true);
    let first = place.start_on(&coder, "say: Half |an answer").await;
    being_written(&place, &first, "Half ").await;

    let second = place.start_on(&coder, "say: Here I am").await;
    let has_place = |entries: &[Value], place: i64| {
        let mut all = entries.iter().rev();
        all.find_map(|one| one["place"].as_i64()) == Some(place)
    };
    until(&place, &second, 0, |all| has_place(all, 1)).await;
    // Whoever opens it later hears it too, and the first one doesn't wait.
    until(&place, &second, 0, |all| has_place(all, 1)).await;
    until(&place, &first, 0, |all| has_place(all, 0)).await;

    // With room for both, only Riley's own limit is why. Older pages still have the place.
    let alex = &place.home.alex;
    let riley = person(alex, "riley").await;
    let limits = format!(
        "{}/limits/{}",
        coder.path,
        riley.replace("/people/", "person-")
    );
    let one = json!({ "atOnce": 1, "perMinute": null });
    done(alex.send(Method::PUT, &limits, one).await).await;
    let is_limited = |entries: &[Value]| {
        let last = entries.iter().rfind(|one| one["place"].is_number());
        last.is_some_and(|one| one["place"] == 1 && one["limited"] == true)
    };
    place.places_at_once(&tower, 2).await;
    until(&place, &second, 0, is_limited).await;
    place.places_at_once(&tower, 1).await;
    until(&place, &second, 0, |all| {
        has_place(all, 1) && !is_limited(all)
    })
    .await;

    place.asked.hold(false);
    let entries = turn(&place, &second, 0).await;
    assert_eq!(of(&entries, "text")[0]["text"], "Here I am");
    until(&place, &second, 0, |all| has_place(all, 0)).await;
}

#[tokio::test]
async fn an_older_host_needs_an_update_for_shared_models() {
    let place = Place::new().await;
    let tower = place.model_server(&place.service).await;
    let coder = place.publish(&tower, "Coder", true).await;
    let older = "UPDATE hosts SET protocol = 37";
    place.home.database.run(older).await;
    let offered = place.home.riley.json("/agent-models").await;
    assert_eq!(offered["machines"], json!([]));
    // People read it before they choose anything. They don't hear which host a machine is on.
    assert!(!offered.to_string().contains("Tower"), "{offered}");
    let outdated = &offered["outdated"][0];
    assert_eq!(outdated["machine"], id(&place.home.machine));
    let why = outdated["why"].as_str().unwrap();
    assert_eq!(
        why,
        "Shared local models don't work on \"Linux containers\" yet. An administrator has to \
         update its host."
    );
    let refusal = place.try_to_use(coder.id(), "say: Hello").await;
    assert_eq!(refused(refusal, StatusCode::CONFLICT).await, why);
    place
        .home
        .database
        .run("UPDATE hosts SET protocol = 38")
        .await;
    let offered = place.home.riley.json("/agent-models").await;
    assert_eq!(offered["outdated"], json!([]));
}
