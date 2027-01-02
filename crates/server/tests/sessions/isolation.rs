//! Whether two people on one host can reach each other's work: every route with the other's IDs,
//! what shows without access, and what a sandbox or an agent daemon can try from inside.

#[path = "isolation/accounts.rs"]
mod accounts;
#[path = "isolation/helper.rs"]
mod helper;
#[path = "isolation/inside.rs"]
mod inside;
#[path = "isolation/leaks.rs"]
mod leaks;
#[path = "isolation/lies.rs"]
mod lies;
#[path = "isolation/plans.rs"]
mod plans;
#[path = "isolation/routes.rs"]
mod routes;

use std::{
    cell::RefCell,
    collections::{BTreeSet, HashMap},
};

use reqwest::{Client, Response, header::HeaderMap, redirect::Policy};
use tempfile::NamedTempFile;
use uuid::Uuid;

use super::{
    shared::Laptop,
    support::{
        TestDatabase,
        browser::{add, invite, set_up_with, sign_in_device, zeros},
        commands::Running,
        github::{self as git_hub, GitHub},
        home::only,
        models::{Kind, ModelServer},
        phone::Phone,
        terminals::{self, Page},
    },
    *,
};
use routes::{ADMINISTRATORS, CHOSEN, THEIRS, fill, parts, signed_in};

/// Sends a request in the way that belongs to its path, with whatever proves who it is.
async fn send(by: &Browser, token: Option<&str>, route: &str, body: &str) -> Response {
    try_send(by, token, route, body).await.unwrap()
}

/// Fails if the answer isn't one that a browser would take.
async fn try_send(
    by: &Browser,
    token: Option<&str>,
    route: &str,
    body: &str,
) -> reqwest::Result<Response> {
    let (method, path) = parts(route);
    let request = by.client.request(method, format!("{}{path}", by.url));
    let request = request.header("sec-fetch-site", "same-origin");
    let request = match token {
        Some(token) => request.bearer_auth(token),
        None => request,
    };
    let request = if route.ends_with("/connection") {
        request
            .header("connection", "upgrade")
            .header("upgrade", "swarm-forward")
    } else if body.starts_with('{') {
        request.header("content-type", "application/json")
    } else {
        request
    };
    request.body(body.to_owned()).send().await
}

#[tokio::test]
async fn every_route_is_known_and_asks_who_it_is() {
    let file = NamedTempFile::new().unwrap();
    let settings = [
        ("SWARM_TEST_ROUTES", file.path().to_str().unwrap()),
        ("SWARM_PREVIEW_PORTS", "0"),
        // Nothing is there, but the server then has what pages need for phones.
        ("SWARM_PHONES", "/nowhere/keeper.sock"),
    ];
    let (_database, server, alex) = set_up_with(&settings).await;
    routes::check(&std::fs::read_to_string(file.path()).unwrap());
    routes::check_ids();

    let (_, riley) = invite(&server, &alex, "riley").await;
    let nobody = Browser {
        client: Client::new(),
        url: server.url.clone(),
    };
    let device = sign_in_device(&riley, "Laptop").await;
    let made_up = |_: &str| Uuid::new_v4().to_string();
    for (route, body) in signed_in() {
        let (route, body) = (&fill(route, made_up), &fill(body, made_up));
        let of_devices = route.contains(" /api/device/");
        // A browser's cookie is worth nothing for a device's routes, and the other way round.
        let others: [(&Browser, Option<&str>); 4] = [
            (&nobody, None),
            (&nobody, Some("made-up")),
            if of_devices {
                (&riley, None)
            } else {
                (&nobody, Some(&device))
            },
            if of_devices {
                (&riley, Some("made-up"))
            } else {
                (&nobody, Some(""))
            },
        ];
        for (by, token) in others {
            let answer = send(by, token, route, body).await;
            assert_eq!(answer.status(), StatusCode::UNAUTHORIZED, "{route}");
        }
    }
    for route in ADMINISTRATORS {
        let answer = send(&riley, None, &fill(route, made_up), "{}").await;
        assert_eq!(answer.status(), StatusCode::FORBIDDEN, "{route}");
    }
}

/// What a name in braces stands for in [`routes::THEIRS`], and what it is for one person.
type Ids = HashMap<&'static str, String>;

/// One person's work of every kind on the host that both share.
struct Work {
    browser: Browser,
    laptop: Arc<Laptop>,
    /// The IDs of all calls that arrived at the laptop.
    calls: Arc<Mutex<Vec<Value>>>,
    /// Another device, which forwards a port.
    device: String,
    /// In every name, file, prompt, key and process of theirs, and nowhere else.
    word: &'static str,
    /// The person's own ID.
    owner: String,
    ids: Ids,
    sandbox: String,
    terminal: Page,
    phone: Phone,
    /// Asks for more work, as OpenCode does all the time. Otherwise its calls would be lost.
    _asking: JoinSet<()>,
}

/// What a plan has in the database that was signed in to on the only host of whoever owns it.
fn plan_rows(id: &str, owner: &str, name: &str, provider: &str, own_folder: bool) -> String {
    format!(
        "INSERT INTO ai_connections (id, owner_id, name, provider)
         VALUES ('{id}', '{owner}', '{name}', '{provider}');
         INSERT INTO plan_logins (id, plan_id, agent_id, own_folder, login)
         SELECT gen_random_uuid(), '{id}', id, {own_folder}, false FROM agents
         WHERE owner_id = '{owner}';"
    )
}

/// The names of what [`Work::gives_bot_plans`] makes.
const OF_BOT: [&str; 5] = [
    "bot_claude",
    "bot_canceled",
    "bot_chatgpt",
    "bot_other_chatgpt",
    "bot_sign_out",
];

/// Alex, who is the administrator, and Riley.
struct Two {
    place: Place,
    alex: Work,
    riley: Work,
    _models: ModelServer,
    github: GitHub,
}

const ALEX: &str = "plantedbyalex";
const RILEY: &str = "plantedbyriley";

impl Two {
    async fn new() -> Self {
        let github = GitHub::new().await;
        let models = ModelServer::start(Kind::Vllm, false).await;
        let settings = [
            ("SWARM_TEST_GITHUB", github.address.as_str()),
            ("SWARM_TEST_MODEL_SERVERS", &models.at),
            ("SWARM_PREVIEW_PORTS", "0,0"),
            // Nothing is there, but people can make codes for their phones.
            ("SWARM_PHONES", "/nowhere/keeper.sock"),
        ];
        let place = Place::with_both(&format!(",{}", github.names), &[], &settings).await;
        let home = &place.home;
        let (alex, riley) = (
            person(&home.alex, "alex").await,
            person(&home.alex, "riley").await,
        );
        set_access(&home.alex, &home.settings, &alex, true).await;
        let may = json!({ "mayAddModels": true });
        done(home.alex.patch(&riley, may).await).await;
        // Each of them also has a machine that the other can't use.
        let mut own = Vec::new();
        home.use_image(git::IMAGE).await;
        place.allow(&[git_hub::NAME]).await;
        for (who, name) in [(&alex, "First"), (&riley, "Second")] {
            let machine = add_machine(&home.alex, &home.host, name, "linux").await;
            home.use_image_for(&machine, git::IMAGE).await;
            set_access(&home.alex, &machine, who, true).await;
            own.push(id(&machine).to_owned());
        }
        let (mut alex, mut riley) = tokio::join!(
            Work::new(&place, &github, &models, &home.alex, ALEX, &own[0]),
            Work::new(&place, &github, &models, &home.riley, RILEY, &own[1]),
        );
        usage_is_counted(&place).await;
        for work in [&mut alex, &mut riley] {
            work.has_thread_of_bot(&place).await;
        }
        Self {
            place,
            alex,
            riley,
            _models: models,
            github,
        }
    }
}

/// Prints the last event of each session that has the server count what it used, as `watch` in
/// `agent/src/usage.ts` does.
const LAST_USED: &str = r"
    const { DatabaseSync } = require('node:sqlite')
    const data = new DatabaseSync('/home/agent/.swarm-daemon/opencode.db', { readOnly: true })
    const used = /^session\.(usage\.recorded|step\.(ended|failed)|execution\.(succeeded|failed|interrupted))\./
    const last = {}
    for (const { aggregate_id, seq, type } of data.prepare('SELECT * FROM event ORDER BY seq').all())
      if (used.test(type)) last[aggregate_id] = seq
    console.log(JSON.stringify(last))";

/// Waits until the server has counted all that agents used. On a busy computer, it does that some
/// seconds after their turns. Whoever looks before that would take it for something that the other
/// person did.
async fn usage_is_counted(place: &Place) {
    let database = &place.home.database;
    let missing = async || {
        let mut last = serde_json::Map::new();
        for daemon in place.daemon().await.lines() {
            let said = docker(&["exec", daemon, "node", "-e", LAST_USED]).await;
            let said: serde_json::Map<String, Value> = serde_json::from_str(&said).unwrap();
            last.extend(said);
        }
        // Or this would wait for nothing once OpenCode calls its events something else.
        let sessions = database.count("sessions").await;
        assert_eq!(last.len().to_string(), sessions, "{last:?}");
        let counted =
            "SELECT coalesce(json_object_agg(log, number), '{}')::text FROM usage_counted";
        let counted: Value = serde_json::from_str(&database.text(counted).await).unwrap();
        last.retain(|log, number| counted[log].as_i64() < number.as_i64());
        last
    };
    let all = async {
        while !missing().await.is_empty() {
            sleep(Duration::from_millis(200)).await;
        }
    };
    if timeout(Duration::from_secs(60), all).await.is_err() {
        panic!(
            "not counted: {:?}\n{}",
            missing().await,
            place.home.server.log()
        );
    }
    // Something that is wrong from the start changes nothing later.
    for table in ["usage", "usage_activity"] {
        let others = format!(
            "SELECT count(*)::text FROM {table} u JOIN sessions s ON s.id = u.session_id
             WHERE u.user_id <> s.owner_id"
        );
        assert_eq!(database.text(&others).await, "0", "{table} of someone else");
    }
}

/// Answers with the word on a port, and has it in its command.
fn programs(word: &str) -> String {
    format!(
        r#"echo {word} > words; mkdir folder; echo {word} > folder/{word}.txt
cat > /tmp/serve <<'END'
end=$(printf '\r')
while IFS= read -r line && [ -n "${{line%"$end"}}" ]; do :; done
printf 'HTTP/1.0 200 OK\r\n\r\n{word}'
END
setsid nc -lk -p 3000 -e sh /tmp/serve </dev/null >/dev/null 2>&1 &
setsid sh -c 'while sleep 1; do :; done' {word} </dev/null >/dev/null 2>&1 &"#
    )
}

impl Work {
    async fn new(
        place: &Place,
        github: &GitHub,
        models: &ModelServer,
        by: &Browser,
        word: &'static str,
        machine: &str,
    ) -> Self {
        let home = &place.home;
        let browser = Browser {
            client: by.client.clone(),
            url: by.url.clone(),
        };
        let mut ids = Ids::from([("machine", machine.to_owned())]);
        let text = |value: &Value| value.as_str().unwrap().to_owned();
        let new = json!({ "name": format!("{word} sandbox"), "personal": true });
        let sandbox = add(by, &format!("{}/sandboxes", home.machine), new).await;
        let sandbox = format!("/sandboxes/{}", id(&sandbox));
        by.wait_for(&sandbox, |one| one["state"] == "running").await;
        ids.insert("sandbox", id(&sandbox).into());
        let (_, errors, code) = Running::start(by, &sandbox, &programs(word))
            .await
            .ended()
            .await;
        assert_eq!(code, 0, "{errors}");

        let connection = json!({
            "name": format!("{word} connection"), "provider": "compatible",
            "address": "https://model.test/v1", "key": format!("sk-{word}-0123456789"),
        });
        let connection = done(by.post("/ai-connections", connection).await).await;
        ids.insert("ai", text(&connection["id"]));
        let owner = format!(
            "SELECT owner_id::text FROM ai_connections WHERE id = '{}'",
            ids["ai"]
        );
        let owner = home.database.text(&owner).await;
        let may = format!("UPDATE users SET may_have_bots = true WHERE id = '{owner}'");
        home.database.run(&may).await;
        let bot = json!({ "name": format!("{word} bot"), "service": "slack" });
        let bot = text(&done(by.post("/bots", bot).await).await["id"]);
        let connection = json!({
            "name": format!("{word} of the bot"), "provider": "compatible",
            "address": "https://model.test/v1", "key": format!("sk-{word}-0123456789"),
        });
        let path = format!("/bots/{bot}/ai-connections");
        let connection = done(by.post(&path, connection).await).await;
        ids.insert("botai", text(&connection["id"]));
        // These come from Slack and GitHub, and only the rows matter here.
        let channel = format!("C{}", word.to_uppercase());
        let rows = format!(
            "INSERT INTO bot_guests (bot, kind, id, name)
                 VALUES ('{bot}', 'channel', '{channel}', '{word} channel');
             INSERT INTO bot_apps (bot, app, client_id, owner, is_organization, person, person_name)
                 VALUES ('{bot}', '{word}-app', 'client', '{word}', false, 583, '{word}-person')"
        );
        home.database.run(&rows).await;
        ids.insert("channel", channel);
        ids.insert("bot", bot);
        // The stand-in has no certificate.
        let change = "UPDATE ai_connections SET address = 'http://model.test/v1'
             WHERE address IS NOT NULL";
        home.database.run(change).await;

        let name = format!("{word}.txt");
        let (sent, prompt) = (sent_file(by, &name, word).await, Uuid::new_v4());
        ids.insert("file", sent_file(by, &name, word).await.to_string());
        ids.insert("prompt", prompt.to_string());
        let laptop = Arc::new(Laptop::new(place, by, &format!("{word} laptop")).await);
        laptop.share().await;
        let session = |prompt: String| {
            json!({
                "machineId": id(&home.machine), "sandboxId": ids["sandbox"],
                "aiConnectionId": ids["ai"], "model": "test-model", "text": prompt,
            })
        };
        let mut new = session(format!("shell: echo {word}\nsay: {word}"));
        new["files"] = json!([sent]);
        new["promptId"] = json!(prompt);
        let asking = done(by.post("/sessions", new).await).await;
        let first = format!("/sessions/{}", text(&asking["id"]));
        ids.insert("window", laptop.window.to_string());
        let calls: Arc<Mutex<Vec<Value>>> = Arc::default();
        let mut asking = JoinSet::new();
        let (polls, arrived) = (laptop.clone(), calls.clone());
        asking.spawn(async move {
            loop {
                let known = arrived.lock().unwrap().clone();
                let next = polls.next(&known.iter().collect::<Vec<_>>()).await;
                let new = next["calls"].as_array().into_iter().flatten();
                let new = new.map(|call| call["id"].clone());
                arrived.lock().unwrap().extend(new);
            }
        });
        ids.insert("session", id(&first).into());
        ids.insert("question", text(&asks_by(place, by, &first).await["id"]));

        let shares = by.json("/shared-tools").await;
        ids.insert("laptop", text(&shares[0]["id"]));
        ids.insert("shared", laptop.server.to_string());
        let server = json!({
            "name": format!("{word} server"), "address": models.url(),
            "key": format!("model-{word}"), "mostRequests": 1,
        });
        let server = add(by, "/model-servers", server).await;
        ids.insert("server", id(&server).into());
        let model = json!({
            "name": format!("{word} model"), "model": "small", "protocol": "chat-completions",
            "context": 8192, "longestAnswer": 1024, "tools": true, "pictures": false,
            "mostRequests": null, "everyone": false,
        });
        let model = add(by, &format!("{server}/models"), model).await;
        ids.insert("model", id(&model).into());
        let owner = format!(
            "SELECT owner_id::text FROM sandboxes WHERE id = '{}'",
            ids["sandbox"]
        );
        let owner_id = home.database.text(&owner).await;
        // For themselves, and so high that it holds nothing up.
        let limits = format!("{model}/limits/person-{owner_id}");
        let most = json!({ "atOnce": null, "perMinute": 1000 });
        done(by.send(reqwest::Method::PUT, &limits, most).await).await;
        ids.insert("agents", text(&by.json("/agent-models").await["id"]));

        let version = Uuid::new_v4().to_string();
        let plan = json!({
            "id": version, "chat": word, "tasks": [{
                "title": word, "brief": format!("say: {word}"), "machineId": id(&home.machine),
                "sandboxId": ids["sandbox"], "aiConnectionId": ids["agents"], "model": ids["model"],
                "tools": [{ "device": ids["laptop"], "server": ids["shared"] }],
            }],
        });
        let plan = done(laptop.post("/delegations", plan).await).await;
        let plan = text(&plan["id"]);
        let tasks = by.json(&format!("/delegations/{plan}")).await;
        ids.insert("task", text(&tasks["tasks"][0]["id"]));
        let row =
            format!("SELECT id::text FROM delegation_versions WHERE delegation_id = '{plan}'");
        ids.insert("row", home.database.text(&row).await);
        ids.insert("plan", plan);
        ids.insert("version", version);

        let git = github.connect(by, false).await;
        ids.insert("git", id(&git).into());
        done(by.put(&format!("{git}{sandbox}")).await).await;
        let (terminal, mut page) = Page::new(by, &sandbox).await;
        page.run(by, &format!("echo {word}")).await;
        page.rest(by).await;
        ids.insert("terminal", id(&terminal).into());
        ids.insert("view", id(&page.input).into());
        let folder = json!({ "path": "folder", "hidden": true });
        let folder = done(by.post(&format!("{sandbox}/downloads"), folder).await).await;
        ids.insert("download", text(&folder["id"]));
        let attempt = Uuid::new_v4().to_string();
        let file = format!("{sandbox}/files/download?path=words&attempt={attempt}");
        assert_eq!(by.get(&file).await.text().await.unwrap().trim(), word);
        ids.insert("attempt", attempt);
        let port = json!({ "port": 3000 });
        let preview = done(by.post(&format!("{sandbox}/previews"), port.clone()).await).await;
        ids.insert("preview", text(&preview["id"]));
        done(
            by.post(&format!("{sandbox}/shared-previews"), port.clone())
                .await,
        )
        .await;
        let shared = by.json("/shared-previews").await;
        ids.insert("share", text(&shared[0]["id"]));

        let device = sign_in_device(by, &format!("{word} phone")).await;
        let forwards = format!("POST /api/device{sandbox}/forwards");
        let forward = send(&browser, Some(&device), &forwards, &port.to_string()).await;
        ids.insert("forward", text(&done(forward).await["id"]));
        let sign_ins = by.json("/sign-ins").await;
        let of_phone = sign_ins.as_array().unwrap().iter();
        let mut of_phone = of_phone.filter(|one| one.to_string().contains(" phone"));
        ids.insert("sign_in", text(&of_phone.next().unwrap()["id"]));
        let phone = Phone::added(&home.server, by).await;
        let code = json!({ "onThisPhone": false });
        let code = done(by.post("/phones/code", code).await).await;
        ids.insert("code", text(&code["id"]));

        // These need a real service or a browser with a passkey, and only the rows matter here.
        for (kind, name, own_folder) in [
            ("claude", "claude-plan", false),
            ("folder", "claude-plan", true),
            // Without a login, canceling its sign-in deletes the plan, as soon as the daemon has time for that.
            ("canceled", "claude-plan", true),
            ("chatgpt", "chatgpt-plan", true),
            ("other_chatgpt", "chatgpt-plan", true),
            // Signed out on one computer. That ends the plan once its daemon has done it, so nothing else has these.
            ("folder_there", "claude-plan", true),
            ("canceled_there", "claude-plan", true),
            ("chatgpt_there", "chatgpt-plan", true),
            ("sign_out", "", false),
            ("passkey", "", false),
        ] {
            let new = Uuid::new_v4().to_string();
            let owner = format!("'{owner_id}'");
            let insert = match kind {
                "sign_out" => format!(
                    "INSERT INTO unconfirmed_sign_outs (id, owner_id, name)
                     VALUES ('{new}', {owner}, '{word}')"
                ),
                "passkey" => format!(
                    "INSERT INTO passkeys (id, user_id, name, server_name, credential_id, credential)
                     VALUES ('{new}', {owner}, '{word}', 'localhost', '{word}', '{{}}')"
                ),
                _ => format!(
                    "BEGIN; {} COMMIT",
                    plan_rows(&new, &owner_id, &format!("{word} {kind}"), name, own_folder)
                ),
            };
            home.database.run(&insert).await;
            ids.insert(kind, new);
        }
        // Only one test needs them, see `gives_bot_plans`.
        for kind in OF_BOT {
            ids.insert(kind, Uuid::new_v4().to_string());
        }
        let mut work = Self {
            browser,
            laptop,
            calls,
            device,
            word,
            owner: owner_id,
            ids,
            sandbox,
            terminal: page,
            phone,
            _asking: asking,
        };
        let session = work.calls_laptop(place).await;
        let given = work.gives_result(place, &session).await;
        assert_eq!(given, StatusCode::NO_CONTENT);
        work.leaves_command(place).await;
        work.is_refused_a_file().await;
        work
    }

    /// Has a thread of their bot, which no agent works in. It comes from Slack, and only the rows matter here.
    async fn has_thread_of_bot(&mut self, place: &Place) {
        let [session, prompt] = [0; 2].map(|_| Uuid::new_v4().to_string());
        let (word, bot, machine) = (self.word, &self.ids["bot"], id(&place.home.machine));
        let rows = format!(
            "INSERT INTO sessions (id, owner_id, machine_id, machine_name, model, title)
                 VALUES ('{session}', '{bot}', '{machine}', '{word}', 'test-model', '{word}');
             INSERT INTO session_questions (session_id, id) VALUES ('{session}', '{word}-asks');
             INSERT INTO prompt_ids (id, owner_id, session_id, entry_id)
                 VALUES ('{prompt}', '{bot}', '{session}', '{word}-entry');
             INSERT INTO bot_threads (bot, channel, thread, direct, let_in_by, let_in_id, session_id)
                 VALUES ('{bot}', '{word}', '{word}', false, 'owner', '{word}', '{session}');
             INSERT INTO bot_written (session_id, prompt_id, text, posted)
                 VALUES ('{session}', '{prompt}', '{word}', true);
             -- The server would soon change a session that could work without asking.
             UPDATE bots SET commands = 'always' WHERE id = '{bot}';
             -- Their person has read that it can use these, and see the names of repositories.
             UPDATE sign_ins SET agreed_to = 12 WHERE device IS NOT NULL"
        );
        place.home.database.run(&rows).await;
        self.ids.insert("botsession", session);
        self.ids.insert("botprompt", prompt);
        self.ids.insert("botquestion", format!("{word}-asks"));
        // Or the rows would show nothing.
        for route in [
            "GET /api/sessions/{botsession}",
            "GET /api/device/sessions/{botsession}",
            "GET /api/device/prompts/{botprompt}",
        ] {
            let status = self.ask(route, "", &self.ids).await.status();
            assert_eq!(status, StatusCode::OK, "{route}");
        }
    }

    /// Leaves plans of their bot behind, with an agent daemon that has them. It then sleeps.
    async fn gives_bot_plans(&self, place: &Place) {
        let (by, word, bot) = (&self.browser, self.word, &self.ids["bot"]);
        let plans = format!("/bots/{bot}/claude-plans");
        let new = json!({ "machineId": id(&place.home.machine), "name": "To start it" });
        let first = done(by.post(&plans, new).await).await;
        let first = first["id"].as_str().unwrap();
        let database = &place.home.database;
        let becomes = async |what: String, count: &str| {
            let there = async {
                while database.count(&what).await != count {
                    sleep(Duration::from_millis(50)).await;
                }
            };
            let is_there = timeout(Duration::from_secs(60), there).await;
            assert!(is_there.is_ok(), "{what} isn't {count}");
        };
        let started = format!("agents WHERE owner_id = '{bot}' AND program IS NOT NULL");
        becomes(started, "1").await;
        // It would otherwise go with the first plan that someone deletes, and take the others along.
        let stays = format!("UPDATE agents SET outlived_restore = true WHERE owner_id = '{bot}'");
        database.run(&stays).await;
        // It has the place of the only Claude plan without a folder.
        done(by.delete(&format!("{plans}/{first}")).await).await;
        becomes(format!("ai_connections WHERE id = '{first}'"), "0").await;
        let mut rows = String::new();
        for kind in OF_BOT {
            let new = &self.ids[kind];
            rows += &match kind {
                "bot_sign_out" => format!(
                    "INSERT INTO unconfirmed_sign_outs (id, owner_id, name)
                     VALUES ('{new}', '{bot}', '{word}');"
                ),
                _ => {
                    let provider = match kind {
                        "bot_chatgpt" | "bot_other_chatgpt" => "chatgpt-plan",
                        _ => "claude-plan",
                    };
                    let own_folder = kind != "bot_claude";
                    plan_rows(new, bot, &format!("{word} {kind}"), provider, own_folder)
                }
            };
        }
        database.run(&format!("BEGIN; {rows} COMMIT")).await;
        let runs = format!("agents WHERE owner_id = '{bot}' AND reported = 'running'");
        becomes(runs, "0").await;
    }

    /// Has an agent of theirs leave a command in the background, which goes on after its turn.
    async fn leaves_command(&mut self, place: &Place) {
        let (by, word) = (&self.browser, self.word);
        let new = json!({
            "machineId": id(&place.home.machine), "sandboxId": self.ids["sandbox"],
            "aiConnectionId": self.ids["ai"], "model": "test-model",
            "text": format!("background: sleep 4248; echo {word}\nsay: {word}"),
        });
        let session = done(by.post("/sessions", new).await).await;
        let session = format!("/sessions/{}", session["id"].as_str().unwrap());
        let question = asks_by(place, by, &session).await;
        let answer = path(&session, &question);
        done(by.post(&answer, json!({ "answer": "once" })).await).await;
        let ends = |entries: &[Value]| !of(entries, "ended").is_empty();
        until_by(place, by, &session, 0, ends).await;
        let count = format!(
            "SELECT count(*)::text FROM session_commands WHERE session_id = '{}'",
            id(&session)
        );
        let known = async {
            while place.home.database.text(&count).await != "1" {
                sleep(Duration::from_millis(50)).await;
            }
        };
        timeout(Duration::from_secs(30), known).await.unwrap();
        let is_done = |session: &Value| session["title"] != "" && session["state"] == "idle";
        by.wait_for(&session, is_done).await;
        self.ids.insert("commands", id(&session).into());
    }

    /// Has an agent of theirs call a tool on their laptop. It waits two minutes for the result.
    async fn calls_laptop(&mut self, place: &Place) -> String {
        let (by, word) = (&self.browser, self.word);
        let new = json!({
            "machineId": id(&place.home.machine), "sandboxId": self.ids["sandbox"],
            "aiConnectionId": self.ids["ai"], "model": "test-model",
            "text": format!("shared_browser_open: {{\"of\": \"{word}\"}}\nsay: {word}"),
        });
        let session = done(by.post("/sessions", new).await).await;
        let session = format!("/sessions/{}", session["id"].as_str().unwrap());
        let question = asks_by(place, by, &session).await;
        let before = self.calls.lock().unwrap().len();
        let answer = path(&session, &question);
        done(by.post(&answer, json!({ "answer": "once" })).await).await;
        let arrived = async {
            loop {
                if let Some(call) = self.calls.lock().unwrap().get(before) {
                    return call.as_str().unwrap().to_owned();
                }
                sleep(Duration::from_millis(50)).await;
            }
        };
        let call = timeout(Duration::from_secs(30), arrived).await.unwrap();
        self.ids.insert("call", call);
        session
    }

    /// Has their laptop answer that call, and waits until the session has nothing more to do.
    async fn gives_result(&self, place: &Place, session: &str) -> StatusCode {
        let content = json!({ "content": [{ "type": "text", "text": self.word }] }).to_string();
        let route = "POST /api/device/sharing/results/{call}";
        let status = self.ask(route, &content, &self.ids).await.status();
        let ends = |entries: &[Value]| !of(entries, "ended").is_empty();
        until_by(place, &self.browser, session, 0, ends).await;
        let has_title = |session: &Value| session["title"] != "";
        self.browser.wait_for(session, has_title).await;
        status
    }

    /// Has their phone send a file that is too large, so their sessions show a note about that.
    async fn is_refused_a_file(&mut self) {
        let file = format!("/tmp/uploads/{}/{}.mov", Uuid::new_v4(), self.word);
        let folder = "location%5Bdirectory%5D=%2Fpeople%2Fx%2FLinux%20containers";
        let route = format!("/api/experimental/fs/write?{folder}&path={file}");
        let bytes = (200 << 20) + 1;
        let request = self.phone.request(reqwest::Method::POST, &route);
        let request = request.header("content-length", bytes).body(zeros(bytes));
        let answer = request.send().await.unwrap();
        assert_eq!(answer.status(), StatusCode::PAYLOAD_TOO_LARGE);
        let session = format!("/sessions/{}", self.ids["session"]);
        let note = self.browser.json(&session).await["phoneFileId"].clone();
        self.ids.insert("note", note.as_str().unwrap().to_owned());
    }

    /// Opens a new page with their terminal.
    async fn opens_terminal(&mut self) {
        let terminal = format!("{}/terminals/{}", self.sandbox, self.ids["terminal"]);
        self.terminal = Page::open(&self.browser, &terminal, terminals::show("page")).await;
        self.terminal.rest(&self.browser).await;
        self.ids.insert("view", id(&self.terminal.input).into());
    }

    fn id_in(&self, ids: &Ids, name: &str) -> String {
        if name == "me" {
            return self.owner.clone();
        }
        ids.get(name).unwrap_or_else(|| panic!("no {name}")).clone()
    }

    /// Sends a request with these in the place of the names in it.
    async fn ask(&self, route: &str, body: &str, ids: &Ids) -> Response {
        self.try_ask(route, body, ids).await.unwrap()
    }

    async fn try_ask(&self, route: &str, body: &str, ids: &Ids) -> reqwest::Result<Response> {
        let put = |name: &str| self.id_in(ids, name);
        let token = match route {
            // The one that shares its tools.
            _ if route.contains(" /api/device/sharing") => Some(&*self.laptop.token),
            _ if route.contains(" /api/device/") => Some(&*self.device),
            _ => None,
        };
        try_send(&self.browser, token, &fill(route, put), &fill(body, put)).await
    }

    /// Downloads a file as their page does, which then asks what became of that attempt.
    async fn downloads(&self) {
        let route = "GET /api/sandboxes/{sandbox}/files/download?path=words&attempt={attempt}";
        let answer = self.ask(route, "", &self.ids).await;
        assert_eq!(answer.text().await.unwrap().trim(), self.word);
    }

    /// Whether their page still shows the terminal.
    async fn shows_terminal(&self) -> bool {
        let nothing = self.terminal.typed(self.terminal.at, "");
        let answer = self.browser.post(&self.terminal.input, nothing).await;
        answer.status().is_success()
    }

    /// Whether this has anything of theirs, apart from IDs that were sent.
    fn shows_in(&self, text: &str, sent: &str) -> bool {
        let mut ids = self.ids.values();
        text.contains(self.word) || ids.any(|id| text.contains(id) && !sent.contains(id.as_str()))
    }
}

/// Like [`asks`], for anyone.
async fn asks_by(place: &Place, by: &Browser, session: &str) -> Value {
    let enough = |entries: &[Value]| !of(entries, "asks").is_empty();
    of(&until_by(place, by, session, 0, enough).await, "asks")[0].clone()
}

/// Everything that someone can tell answers apart by, except for time. Random IDs count as equal.
async fn told(answer: Response) -> (StatusCode, HeaderMap, String) {
    let (status, mut headers) = (answer.status(), answer.headers().clone());
    headers.remove("date");
    (status, headers, masked(&answer.text().await.unwrap()))
}

/// This text without IDs.
fn masked(text: &str) -> String {
    let mut masked = text.to_owned();
    for start in 0..text.len() {
        let id = text.get(start..start + 36);
        if let Some(id) = id.filter(|id| Uuid::parse_str(id).is_ok()) {
            masked = masked.replace(id, "<id>");
        }
    }
    masked
}

/// The same for a request. One answers only once there is something new, and saying nothing for
/// some seconds is all that anyone can tell apart there.
async fn tried(by: &Work, route: &str, body: &str, ids: &Ids) -> (StatusCode, HeaderMap, String) {
    let answer = async { told(by.ask(route, body, ids).await).await };
    if !route.ends_with("/sharing/next") {
        // Someone else's conversation would go on for ever.
        let on = (StatusCode::OK, HeaderMap::new(), "goes on".to_owned());
        return timeout(Duration::from_secs(30), answer).await.unwrap_or(on);
    }
    let nothing = (StatusCode::REQUEST_TIMEOUT, HeaderMap::new(), String::new());
    timeout(Duration::from_secs(3), answer)
        .await
        .unwrap_or(nothing)
}

/// Names of IDs in a line of [`THEIRS`], without the person who asks.
fn named(route: &str, body: &str) -> BTreeSet<String> {
    let names = RefCell::new(BTreeSet::new());
    for text in [route, body] {
        fill(text, |name| {
            names.borrow_mut().insert(name.to_owned());
            String::new()
        });
    }
    let mut names = names.into_inner();
    names.remove("me");
    names
}

/// Tries every route with IDs of `other`, and compares the answers with those for IDs that nobody
/// has. Returns what differs.
async fn try_all(
    place: &Place,
    by: &Work,
    other: &Work,
    which: impl Fn(&str) -> bool,
) -> Vec<String> {
    let mut wrong = Vec::new();
    let mut alive = format!("{} {}", by.word, other.word);
    for (route, body) in THEIRS {
        if !which(route) {
            continue;
        }
        let names = named(route, body);
        // All of them, and then each one alone among those that are right.
        let mut choices = vec![names.clone()];
        if names.len() > 1 {
            choices.extend(names.iter().map(|name| BTreeSet::from([name.clone()])));
        }
        for foreign in choices {
            let ids = |foreign_ids: &dyn Fn(&str) -> String| -> Ids {
                let own = |name: &str| match name {
                    // Where the rest of their work is.
                    "machine" => id(&place.home.machine).to_owned(),
                    name => by.ids[name].clone(),
                };
                let all = by.ids.keys();
                all.map(|name| {
                    let is_foreign = foreign.contains(*name);
                    (
                        *name,
                        if is_foreign {
                            foreign_ids(name)
                        } else {
                            own(name)
                        },
                    )
                })
                .collect()
            };
            let theirs = ids(&|name| other.ids[name].clone());
            let nobodys = ids(&|name| match name {
                "question" | "botquestion" => "nothing-like-that".into(),
                _ => Uuid::new_v4().to_string(),
            });
            let expected = tried(by, route, body, &nobodys).await;
            let (status, headers, text) = tried(by, route, body, &theirs).await;
            let what = format!("{route} with {foreign:?}");
            wrong.extend(ended_pages([other, by], &mut alive, &what).await);
            let sent = format!(
                "{} {}",
                fill(route, |n| by.id_in(&theirs, n)),
                fill(body, |n| by.id_in(&theirs, n))
            );
            eprintln!("{} {route} with {foreign:?}: {}", by.word, expected.0);
            if other.shows_in(&text, &sent) {
                wrong.push(format!("{route} with {foreign:?} shows {text}"));
            }
            let got = (status, headers, text);
            if got != expected {
                wrong.push(format!(
                    "{route} with {foreign:?}: {got:?}, but {expected:?} for no one's"
                ));
            }
            // Or this would only show that the request itself was wrong.
            if expected.0 == StatusCode::UNPROCESSABLE_ENTITY {
                wrong.push(format!(
                    "{route} with {foreign:?} isn't understood: {expected:?}"
                ));
            }
        }
    }
    wrong
}

/// Whatever this did, the terminals on both people's pages go on. Asking also says that
/// they showed everything, or they would end after a while.
async fn ended_pages(of: [&Work; 2], alive: &mut String, what: &str) -> Vec<String> {
    let mut ended = Vec::new();
    for one in of {
        if alive.contains(one.word) && !one.shows_terminal().await {
            *alive = alive.replace(one.word, "");
            ended.push(format!("{what} ended a page of {}", one.word));
            // What comes next needs that page, so it may not get to the list of all of them.
            eprintln!("{}", ended.last().unwrap());
        }
    }
    ended
}

/// The same while a call waits for its result, which only the laptop of `other` can give.
async fn try_a_call(place: &Place, by: &Work, other: &mut Work) -> Vec<String> {
    let session = other.calls_laptop(place).await;
    let mut wrong = try_all(place, by, other, |route| route.contains("/sharing")).await;
    let given = other.gives_result(place, &session).await;
    if given != StatusCode::NO_CONTENT {
        wrong.push(format!("the call ended before its result: {given}"));
    }
    wrong
}

/// Everything that the database keeps of someone, without what changes by itself.
async fn kept(place: &Place, of: &Work) -> Vec<String> {
    let ids = of.ids.values().chain([&of.owner]).map(String::as_str);
    rows_with(&place.home.database, &ids.collect::<Vec<_>>()).await
}

/// The rows of all tables with any of these in them, without what changes by itself.
async fn rows_with(database: &TestDatabase, ids: &[&str]) -> Vec<String> {
    let tables = "SELECT string_agg(tablename, ' ') FROM pg_tables WHERE schemaname = 'public'";
    let tables = database.text(tables).await;
    let rows: Vec<_> = (tables.split(' '))
        .map(|table| {
            format!(
                "SELECT '{table}: ' || (to_jsonb(t) - ARRAY['last_used_at', 'last_seen_at'])::text
                     AS line FROM \"{table}\" t"
            )
        })
        .collect();
    let ids: Vec<_> = ids.iter().map(|id| format!("'%{id}%'")).collect();
    let rows = format!(
        "SELECT coalesce(string_agg(line, E'\\n' ORDER BY line), '') FROM ({}) all_of_them
         WHERE line LIKE ANY (ARRAY[{}])",
        rows.join(" UNION ALL "),
        ids.join(", ")
    );
    let rows = database.text(&rows).await;
    rows.lines().map(str::to_owned).collect()
}

/// Uses everything of someone's that only the memory of the server and the sandbox have.
async fn still_works(work: &mut Work) {
    let (by, word) = (&work.browser, work.word);
    let said = work.terminal.run(by, "echo still; cat words").await;
    work.terminal.rest(by).await;
    assert!(said.contains("still") && said.contains(word), "{said}");
    let look = "ls; ls folder; cat folder/*; pgrep -f 'while slee[p]' && pgrep -f 'sleep 424[8]'";
    let (said, errors, code) = Running::start(by, &work.sandbox, look).await.ended().await;
    assert_eq!(code, 0, "{said} {errors}");
    assert!(
        !said.contains("mine") && said.matches(word).count() == 2,
        "{said}"
    );
    let previews = by.json("/previews").await.to_string();
    assert!(previews.contains(&work.ids["preview"]), "{previews}");
    let shared = by.json("/shared-previews").await.to_string();
    assert!(shared.contains(&work.ids["share"]), "{shared}");
    for route in [
        "GET /api/device/forwards/{forward}/connection",
        "GET /api/sandboxes/{sandbox}/downloads/{download}",
        "GET /api/git-connections/{git}/repositories",
        "GET /api/model-servers/{server}/found",
    ] {
        let status = work.ask(route, "", &work.ids).await.status();
        assert!(
            status.is_success() || status == StatusCode::SWITCHING_PROTOCOLS,
            "{route}: {status}"
        );
    }
    let attempt = work
        .ask("GET /api/download-attempts/{attempt}", "", &work.ids)
        .await;
    assert_eq!(done(attempt).await["state"], "started");
    let session = by.json(&format!("/sessions/{}", work.ids["session"])).await;
    assert_eq!(session["state"], "asking", "{session}");
    assert_eq!(session["phoneFileId"], work.ids["note"], "{session}");
    let plan = by.json(&format!("/delegations/{}", work.ids["plan"])).await;
    let waits = plan["approvedAt"].is_null() && plan["endedAt"].is_null();
    assert!(waits && plan["version"] == 1, "{plan}");
    assert_eq!(plan["tasks"][0]["title"], word, "{plan}");
}

/// People's own browsers and devices choose these. Whoever chooses the same as someone else
/// mustn't notice, and changes nothing of theirs.
async fn choose_the_same(place: &Place, by: &Work, other: &Work) -> Vec<String> {
    let mut wrong = Vec::new();
    let mut alive = format!("{} {}", by.word, other.word);
    let mut compare = async |what: &str, got: (StatusCode, HeaderMap, String), expected| {
        eprintln!("{what}: {}", got.0);
        if got != expected || !got.0.is_success() {
            wrong.push(format!("{what}: {got:?}, but {expected:?} for no one's"));
        }
        wrong.extend(ended_pages([other, by], &mut alive, what).await);
    };
    let mut keys = 0;
    for (chosen, route, body) in CHOSEN {
        let mut answers = Vec::new();
        for id_of in [Some(other), None] {
            let mut ids = by.ids.clone();
            let new = id_of.map_or(Uuid::new_v4().to_string(), |of| of.ids[*chosen].clone());
            ids.insert(*chosen, new);
            // Another name and key each time.
            keys += 1;
            let body = body.replace("Mine", &format!("Mine {keys}"));
            let body = body.replace("sk-mine", &format!("sk-mine{keys}"));
            answers.push(told(by.ask(route, &body, &ids).await).await);
        }
        let expected = answers.pop().unwrap();
        compare(route, answers.pop().unwrap(), expected).await;
    }
    // They stopped a prompt with that ID above, which would refuse this one.
    let forget = "DELETE FROM prompt_ids WHERE session_id IS NULL";
    place.home.database.run(forget).await;
    let prompt = async |id: String| {
        let body = json!({ "text": "say: Mine", "id": id }).to_string();
        told(
            by.ask("POST /api/sessions/{session}/prompts", &body, &by.ids)
                .await,
        )
        .await
    };
    let theirs = prompt(other.ids["prompt"].clone()).await;
    compare("a prompt", theirs, prompt(Uuid::new_v4().to_string()).await).await;
    // Refused, so it would say something else than the one before.
    let route = "GET /api/sandboxes/{sandbox}/files/download?path=nowhere&attempt=";
    let route = format!("{route}{}", other.ids["attempt"]);
    assert_eq!(
        by.ask(&route, "", &by.ids).await.status(),
        StatusCode::CONFLICT
    );
    wrong
}

/// Holds rows for a moment, and finds the routes where others have to wait for that. They must have
/// looked at the owner first, or the time shows that something exists.
async fn waits_for(place: &Place, by: &Work, other: &Work, held: &str) -> Vec<String> {
    let held = held.replace("<owner>", &format!("'{}'", other.owner));
    let database = &place.home.database;
    let mut holds = Some(database.hold(&held).await);
    let mut wrong = Vec::new();
    for (route, body) in THEIRS {
        // Machines are nobody's work, and everyone waits for a host. Only reading waits for nobody.
        let mut names = named(route, body);
        names.remove("machine");
        if names.is_empty() || route.starts_with("GET ") {
            continue;
        }
        if holds.is_none() {
            holds = Some(database.hold(&held).await);
        }
        let ids = |theirs: bool| -> Ids {
            let all = by.ids.keys().map(|name| {
                let id = match *name {
                    "machine" => id(&place.home.machine).to_owned(),
                    name if theirs => other.ids[name].clone(),
                    _ => Uuid::new_v4().to_string(),
                };
                (*name, id)
            });
            all.collect()
        };
        let quick = async |ids: Ids| {
            let answer = timeout(Duration::from_secs(2), by.ask(route, body, &ids)).await;
            // Or it says nothing, because the server itself has no connection left.
            let status = answer.as_ref().map(Response::status);
            assert_ne!(status, Ok(StatusCode::SERVICE_UNAVAILABLE), "{route}");
            answer.is_ok()
        };
        let (nobodys, theirs) = (quick(ids(false)).await, quick(ids(true)).await);
        if nobodys && !theirs {
            let what = held.lines().next().unwrap();
            wrong.push(format!("{route} waits for {what}"));
        }
        if !nobodys || !theirs {
            // The server and the worker have work of their own to do with these.
            holds = None;
            place
                .home
                .alex
                .wait_for(&place.home.host, |host| host["online"] == true)
                .await;
        }
    }
    wrong
}

const HELD: &str = "SELECT 1 FROM sandboxes WHERE owner_id = <owner> FOR UPDATE;
    SELECT 1 FROM sessions WHERE owner_id = <owner> FOR UPDATE;
    SELECT 1 FROM bots WHERE owner_id = <owner> FOR UPDATE;
    SELECT 1 FROM bot_guests WHERE bot IN (SELECT id FROM bots WHERE owner_id = <owner>) FOR UPDATE;
    SELECT 1 FROM agents WHERE owner_id = <owner> FOR UPDATE;
    SELECT 1 FROM ai_connections WHERE owner_id = <owner> FOR UPDATE;
    SELECT 1 FROM plan_logins WHERE plan_id IN
        (SELECT id FROM ai_connections WHERE owner_id = <owner>) FOR UPDATE;
    SELECT 1 FROM agents WHERE owner_id IN (SELECT id FROM bots WHERE owner_id = <owner>) FOR UPDATE;
    SELECT 1 FROM ai_connections WHERE owner_id IN
        (SELECT id FROM bots WHERE owner_id = <owner>) FOR UPDATE;
    SELECT 1 FROM plan_logins WHERE plan_id IN (SELECT c.id FROM ai_connections c JOIN bots b
        ON b.id = c.owner_id WHERE b.owner_id = <owner>) FOR UPDATE;
    SELECT 1 FROM git_connections WHERE owner_id = <owner> FOR UPDATE;
    SELECT 1 FROM delegations WHERE owner_id = <owner> FOR UPDATE;
    SELECT 1 FROM model_servers WHERE owner_id = <owner> FOR UPDATE;
    SELECT 1 FROM shared_models WHERE server_id IN
        (SELECT id FROM model_servers WHERE owner_id = <owner>) FOR UPDATE;
    SELECT 1 FROM model_limits WHERE user_id = <owner> FOR UPDATE;
    SELECT 1 FROM prompt_files WHERE owner_id = <owner> FOR UPDATE;
    SELECT 1 FROM passkeys WHERE user_id = <owner> FOR UPDATE;
    SELECT 1 FROM sign_ins WHERE user_id = <owner> FOR UPDATE;
    SELECT 1 FROM unconfirmed_sign_outs WHERE owner_id = <owner> FOR UPDATE;
    SELECT 1 FROM users WHERE id = <owner> FOR UPDATE";

/// These say the same about the person's own, so only what they do afterwards tells.
const ALIKE: &[&str] = &[
    // It may be closed in another browser already. `phones/files.rs` closes one.
    "DELETE /api/phones/files/{note}",
    // The page of a bot does these for all of its sessions, or its thread has them.
    "DELETE /api/sessions/{botsession}",
    "GET /api/sessions/{botsession}/told",
    "POST /api/sessions/{botsession}/ai-connection",
    "POST /api/sessions/{botsession}/changes",
    "POST /api/sessions/{botsession}/clone",
    "POST /api/sessions/{botsession}/without-asking",
    "POST /api/device/sessions/{botsession}/ai-connection",
    "POST /api/device/sessions/{botsession}/changes",
    "POST /api/device/sessions/{botsession}/clone",
    "POST /api/device/sessions/{botsession}/without-asking",
    // Only the plan itself has a page, so these are IDs of nothing.
    "GET /api/delegations/{task}",
    "GET /api/delegations/{version}",
    "GET /api/delegations/{row}",
    "POST /api/delegations/{task}/approve",
    "POST /api/delegations/{version}/approve",
    "POST /api/delegations/{row}/approve",
    // They have said already that it is theirs. `git_accounts.rs` tries it before that.
    "POST /api/device/git-connections/{git}/yes",
    // A bot can't use its owner's connections, and its owner not those of the bot.
    "GET /api/bots/{bot}/ai-connections/{ai}/models",
    "GET /api/ai-connections/{botai}/models",
    // Both succeed without that.
    "DELETE /api/sign-ins/{sign_in}",
    "POST /api/device/sharing/leave",
];

/// Sends requests with the person's own IDs. Each has to be answered in another way than with IDs
/// that nobody has, or its likeness for someone else's would only show that it never works.
async fn works_with_own(by: &Work, which: impl Fn(&str) -> bool) -> Vec<String> {
    // What takes something away comes last, and there the parts before the whole.
    let order = |route: &str| {
        let ends = |parts: &[&str]| parts.iter().any(|part| route.ends_with(part));
        let turn = match route {
            // A page that says nothing for a while is gone.
            _ if route.contains("/terminal-input/") => 0,
            _ if route.starts_with("GET ") => 1,
            "DELETE /api/sandboxes/{sandbox}" | "DELETE /api/sessions/{session}" => 6,
            _ if route.starts_with("DELETE ") => 5,
            _ if ends(&["/leave"]) => 4,
            _ if ends(&["/end", "/reset", "/sharing"]) => 3,
            _ => 2,
        };
        (turn, std::cmp::Reverse(route.len()))
    };
    let mut routes: Vec<_> = THEIRS.iter().filter(|(route, _)| which(route)).collect();
    routes.sort_by_key(|(route, _)| order(route));
    let mut wrong = Vec::new();
    for (route, body) in routes {
        let nobodys = by
            .ids
            .keys()
            .map(|name| (*name, Uuid::new_v4().to_string()));
        let mut answers = Vec::new();
        for ids in [&nobodys.collect(), &by.ids] {
            // Some answer only when there is something new, or go on for ever.
            let answer = timeout(Duration::from_secs(5), by.ask(route, body, ids)).await;
            answers.push(match answer {
                Ok(answer) if answer.content_length().is_some() => {
                    let (status, _, text) = told(answer).await;
                    Some((status, text))
                }
                Ok(answer) => Some((answer.status(), String::new())),
                Err(_) => None,
            });
        }
        eprintln!(
            "own {route}: {:?}",
            answers[1].as_ref().map(|(status, _)| status)
        );
        if (answers[0] == answers[1]) != ALIKE.contains(route) {
            wrong.push(format!("{route} with the person's own: {answers:?}"));
        }
    }
    wrong
}

/// Whether this row belongs to `by`, and has only an ID in common with `other` that both chose.
fn has_the_same_id(row: &str, by: &Work, other: &Work) -> bool {
    let chosen = ["ai", "file", "prompt", "version"];
    let mut others = other.ids.iter().filter(|(name, _)| !chosen.contains(name));
    let is_of = |column: &str| row.contains(&format!("\"{column}\": \"{}\"", by.owner));
    (is_of("owner_id") || is_of("proposed_by"))
        && !row.contains(&other.owner)
        && !row.contains(other.word)
        && !others.any(|(_, id)| row.contains(id.as_str()))
}

/// Whoever got at someone else's work may have ended it. Then what comes next fails, and the test
/// never gets to the list of all.
fn show(wrong: &[String]) {
    for one in wrong {
        eprintln!("wrong: {one}");
    }
}

fn changes(before: &[String], after: &[String]) -> Vec<String> {
    let lost = before.iter().filter(|row| !after.contains(row));
    let lost = lost.map(|row| format!("was changed: {row}"));
    let new = after.iter().filter(|row| !before.contains(row));
    lost.chain(new.map(|row| format!("is new: {row}")))
        .collect()
}

#[tokio::test]
async fn nobody_reaches_anything_with_someone_elses_ids() {
    let mut two = Two::new().await;
    let place = &two.place;
    two.alex.gives_bot_plans(place).await;
    two.riley.gives_bot_plans(place).await;
    let before = [kept(place, &two.alex).await, kept(place, &two.riley).await];
    for table in [
        "ai_connections",
        "bot_apps",
        "bot_guests",
        "bots",
        "delegation_tasks",
        "delegation_versions",
        "delegations",
        "git_connections",
        "known_models",
        "model_limits",
        "model_servers",
        "passkeys",
        "plan_logins",
        "prompt_files",
        "prompt_ids",
        "sandboxes",
        "session_commands",
        "session_questions",
        "sessions",
        "shared_models",
        "sign_ins",
    ] {
        let has = |all: &Vec<String>| all.iter().any(|row| row.starts_with(&format!("{table}: ")));
        assert!(before.iter().all(has), "this doesn't look at {table}");
    }
    // Riley with Alex's.
    let mut wrong = try_all(place, &two.riley, &two.alex, |route| {
        !route.contains("/sharing")
    })
    .await;
    let after = kept(place, &two.alex).await;
    wrong.extend(changes(&before[0], &after));
    wrong.extend(choose_the_same(place, &two.riley, &two.alex).await);
    let mut last = kept(place, &two.alex).await;
    last.retain(|row| !has_the_same_id(row, &two.riley, &two.alex));
    wrong.extend(changes(&after, &last));
    show(&wrong);
    still_works(&mut two.alex).await;
    wrong.extend(try_a_call(place, &two.riley, &mut two.alex).await);

    // Alex with Riley's. Administrators manage everyone's model servers, see ADR 0039.
    let others = |route: &str| !route.contains("/sharing") && !route.contains("/model-servers");
    two.riley.downloads().await;
    // It goes by itself after a while.
    two.riley.is_refused_a_file().await;
    let before = kept(place, &two.riley).await;
    wrong.extend(try_all(place, &two.alex, &two.riley, others).await);
    let after = kept(place, &two.riley).await;
    wrong.extend(changes(&before, &after));
    wrong.extend(choose_the_same(place, &two.alex, &two.riley).await);
    let mut last = kept(place, &two.riley).await;
    last.retain(|row| !has_the_same_id(row, &two.alex, &two.riley));
    wrong.extend(changes(&after, &last));
    show(&wrong);
    still_works(&mut two.riley).await;
    wrong.extend(try_a_call(place, &two.alex, &mut two.riley).await);

    wrong.extend(waits_for(place, &two.riley, &two.alex, HELD).await);
    let host = "SELECT 1 FROM hosts FOR UPDATE";
    wrong.extend(waits_for(place, &two.riley, &two.alex, host).await);

    // Whoever owns them does wait, so this would notice.
    let held = HELD.replace("<owner>", &format!("'{}'", two.riley.owner));
    let held = place.home.database.hold(&held).await;
    let own = two.riley.ask(
        "PATCH /api/sandboxes/{sandbox}",
        r#"{"running":false}"#,
        &two.riley.ids,
    );
    assert!(timeout(Duration::from_secs(2), own).await.is_err());
    drop(held);

    two.riley.opens_terminal().await;
    two.alex.calls_laptop(place).await;
    // Each does a part, because some take away what others need.
    let deletes = |route: &str| route == "DELETE /api/sandboxes/{sandbox}";
    let of_devices = |route: &str| route.contains(" /api/device/") || deletes(route);
    wrong.extend(works_with_own(&two.riley, |route| !of_devices(route)).await);
    wrong.extend(works_with_own(&two.alex, of_devices).await);
    assert!(
        wrong.is_empty(),
        "{} are wrong:\n{}",
        wrong.len(),
        wrong.join("\n")
    );
}
