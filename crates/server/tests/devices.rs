mod support;

use reqwest::{Client, Method, Response, StatusCode, header};
use serde_json::{Value, json};
use support::{
    Server,
    browser::{
        Browser, PASSWORD, add_machine, audit, choice, create_link, done, invite, person, refused,
        set_access, set_up, sign_in_device,
    },
    home::{Home, id},
    worker::add_host,
};
use tokio::time::{Duration, timeout};
use uuid::Uuid;

/// OpenCode with our plugin on someone's computer. It sends no cookies, and nothing
/// that says where a request came from.
struct Device {
    client: Client,
    url: String,
    token: String,
}

/// A device that shows a code and waits.
struct Waiting {
    device: Device,
    code: String,
    secret: String,
}

impl Device {
    async fn start(server: &Server, name: &str) -> Waiting {
        let mut device = Self {
            client: Client::new(),
            url: format!("{}/api/device", server.url),
            token: String::new(),
        };
        let started = done(device.post("/start", json!({ "name": name })).await).await;
        let text = |field: &str| started[field].as_str().unwrap().to_owned();
        device.token.clear();
        Waiting {
            code: text("code"),
            secret: text("secret"),
            device,
        }
    }

    /// One that this person approved.
    async fn signed_in(server: &Server, by: &Browser, name: &str) -> Self {
        let mut waiting = Self::start(server, name).await;
        done(answer(by, &waiting.code, true).await).await;
        assert_eq!(waiting.ask().await["state"], "approved");
        waiting.device
    }

    async fn post(&self, path: &str, body: Value) -> Response {
        let request = self.client.post(format!("{}{path}", self.url)).json(&body);
        request.bearer_auth(&self.token).send().await.unwrap()
    }

    async fn get(&self, path: &str) -> Response {
        let request = self.client.get(format!("{}{path}", self.url));
        request.bearer_auth(&self.token).send().await.unwrap()
    }

    async fn machines(&self) -> Response {
        self.get("/machines").await
    }

    async fn works(&self) -> bool {
        self.machines().await.status() == StatusCode::OK
    }
}

impl Waiting {
    /// Asks whether it was approved, and keeps the token if so.
    async fn ask(&mut self) -> Value {
        let body = json!({ "secret": self.secret });
        let told = done(self.device.post("/token", body).await).await;
        if let Some(token) = told["token"].as_str() {
            self.device.token = token.to_owned();
        }
        told
    }
}

async fn find(by: &Browser, code: &str) -> Response {
    let path = "/device-requests/find";
    by.post(path, json!({ "code": code })).await
}

async fn answer(by: &Browser, code: &str, approve: bool) -> Response {
    let path = "/device-requests/answer";
    by.post(path, json!({ "code": code, "approve": approve }))
        .await
}

#[tokio::test]
async fn an_approved_device_sees_its_owners_machines() {
    let (_database, server, alex) = set_up().await;
    let (_, riley) = invite(&server, &alex, "riley").await;
    let host = add_host(&alex, "Home server").await;
    let linux = add_machine(&alex, &host, "Linux containers", "linux").await;
    add_machine(&alex, &host, "Windows VMs", "windows").await;
    set_access(&alex, &linux, &person(&alex, "riley").await, true).await;

    let mut laptop = Device::start(&server, "Riley's \u{202e}<laptop>").await;
    assert_eq!(laptop.ask().await, json!({ "state": "waiting" }));
    assert!(!laptop.device.works().await);
    // Its secret isn't a token.
    laptop.device.token = laptop.secret.clone();
    assert!(!laptop.device.works().await);

    // However the code is typed.
    let typed = laptop.code.to_lowercase().replace('-', " ");
    let found = done(find(&riley, &typed).await).await;
    assert_eq!(found, json!({ "name": "Riley's laptop" }));
    assert_eq!(laptop.ask().await["state"], "waiting");
    done(answer(&riley, &typed, true).await).await;
    let told = laptop.ask().await;
    assert_eq!(
        (&told["state"], &told["username"]),
        (&json!("approved"), &json!("riley"))
    );

    let machines = done(laptop.device.machines().await).await;
    let machines = machines.as_array().unwrap();
    assert_eq!(machines.len(), 1);
    assert_eq!(machines[0]["name"], "Linux containers");
    assert_eq!(machines[0]["state"], "offline");
}

/// Agents run in containers of their own, whatever the machine's sandboxes are.
#[tokio::test]
async fn a_host_without_containers_says_so_before_a_session_starts() {
    let mut home = Home::new().await;
    home.use_image("alpine:3.20").await;
    let laptop = Device::signed_in(&home.server, &home.riley, "laptop").await;
    let new = json!({
        "name": "Work", "provider": "compatible", "address": "https://model.test/v1", "key": "sk"
    });
    let connection = done(home.riley.post("/ai-connections", new).await).await;
    let new = json!({
        "machineId": id(&home.machine), "aiConnectionId": connection["id"],
        "model": "test-model", "text": "Hello"
    });
    let shown = home.riley.json(&home.machine).await;
    assert_eq!(shown["noAgents"], Value::Null);
    // Only a browser can give a sandbox a Git connection.
    let mut with_git = new.clone();
    with_git["gitConnectionId"] = connection["id"].clone();
    let answer = laptop.post("/sessions", with_git).await;
    let reason = refused(answer, StatusCode::UNPROCESSABLE_ENTITY).await;
    assert!(reason.contains("web page"), "{reason}");

    home.kill_worker().await;
    let nowhere = ("DOCKER_HOST".into(), "unix:///nowhere/docker.sock".into());
    home.worker_files.settings.push(nowhere);
    home.start_worker_again().await;
    let shown = home.riley.json(&home.machine).await;
    let reason = shown["noAgents"].as_str().unwrap();
    assert!(reason.contains("can't run containers"), "{reason}");
    assert!(reason.contains("Docker"), "{reason}");
    // Sandboxes of another kind would still work there.
    assert_eq!(shown["unavailable"], Value::Null);
    let machines = done(laptop.machines().await).await;
    assert_eq!(machines[0]["unavailable"], reason);
    for answer in [
        home.riley.post("/sessions", new.clone()).await,
        laptop.post("/sessions", new.clone()).await,
    ] {
        assert_eq!(refused(answer, StatusCode::CONFLICT).await, reason);
    }
    let list = format!("{}/sandboxes", home.machine);
    assert_eq!(home.riley.json(&list).await, json!([]));

    home.kill_worker().await;
    home.worker_files.settings.pop();
    home.start_worker_again().await;
    let machines = done(laptop.machines().await).await;
    assert_eq!(machines[0]["unavailable"], Value::Null);
    done(home.riley.post("/sessions", new).await).await;
}

/// It can do more since then, and its owner hasn't read that on the page where they approved it.
#[tokio::test]
async fn a_device_from_before_can_be_approved_once_more() {
    let (_database, server, alex) = set_up().await;
    let (_, riley) = invite(&server, &alex, "riley").await;
    // As from a page that was open since before the update, which sends no number.
    let mut laptop = Device::signed_in(&server, &riley, "laptop").await;
    let sign_ins = riley.json("/sign-ins").await;
    let path = "/new-sessions";
    let shown = done(laptop.get(path).await).await;
    assert_eq!(shown["withoutAsking"], false);
    assert_eq!(shown["mayTurnOn"], false);
    let all = json!([{ "part": "general", "version": 1 }]);
    let on = json!({ "withoutAsking": true, "read": all });
    let reason = refused(laptop.post(path, on.clone()).await, StatusCode::CONFLICT).await;
    assert!(reason.starts_with("Approve this device again"), "{reason}");
    // The careful way needs no approval.
    done(laptop.post(path, json!({ "withoutAsking": false })).await).await;

    let again = async |laptop: &Device| {
        let started = laptop.post("/start", json!({ "name": "Something else" }));
        let started = done(started.await).await;
        let text = |field: &str| started[field].as_str().unwrap().to_owned();
        (text("code"), json!({ "secret": text("secret") }))
    };
    let allow = async |by: &Browser, code: &str, page: i32| {
        let body = json!({ "code": code, "approve": true, "page": page });
        by.post("/device-requests/answer", body).await
    };
    let (code, secret) = again(&laptop).await;
    let found = done(find(&riley, &code).await).await;
    let expected = json!({ "name": "laptop", "again": true, "agreedTo": 8 });
    assert_eq!(found, expected);
    // Nobody else can, also not an administrator, and that isn't a wrong code.
    for answer in [find(&alex, &code).await, allow(&alex, &code, 9).await] {
        let reason = refused(answer, StatusCode::CONFLICT).await;
        assert!(reason.contains("someone else"), "{reason}");
    }
    let asks = async |laptop: &Device, secret: &Value| {
        done(laptop.post("/token", secret.clone()).await).await["state"].clone()
    };
    assert_eq!(asks(&laptop, &secret).await, "waiting");
    // Refusing takes nothing away.
    done(answer(&riley, &code, false).await).await;
    assert_eq!(asks(&laptop, &secret).await, "refused");
    assert!(laptop.works().await);

    // Neither does a page that doesn't say what is new.
    let (code, _) = again(&laptop).await;
    done(answer(&riley, &code, true).await).await;
    assert_eq!(done(laptop.get(path).await).await["mayTurnOn"], false);

    let (code, secret) = again(&laptop).await;
    done(allow(&riley, &code, 9).await).await;
    // The answer may get lost, so it can ask twice.
    for _ in 0..2 {
        assert_eq!(asks(&laptop, &secret).await, "renewed");
    }
    // It has the same sign-in, which the tools that it shares belong to.
    let now = riley.json("/sign-ins").await;
    let ids = |all: &Value| {
        let all = all.as_array().unwrap().iter();
        let mut ids: Vec<_> = all.map(|one| one["id"].to_string()).collect();
        ids.sort();
        ids
    };
    assert_eq!(ids(&now), ids(&sign_ins));
    assert_eq!(done(laptop.get(path).await).await["mayTurnOn"], true);
    let left = done(laptop.post(path, on).await).await;
    assert_eq!(left, json!({ "unread": [] }));
    assert_eq!(riley.json(path).await["withoutAsking"], true);
    assert_eq!(alex.json(path).await["withoutAsking"], false);

    // A new one gets all of it at once.
    let mut other = Device::start(&server, "desktop").await;
    let found = done(find(&riley, &other.code).await).await;
    assert_eq!(found, json!({ "name": "desktop" }));
    done(allow(&riley, &other.code, 9).await).await;
    assert_eq!(other.ask().await["state"], "approved");
    assert_eq!(done(other.device.get(path).await).await["mayTurnOn"], true);

    // One that was signed out meanwhile asks as a new one.
    done(laptop.post("/sign-out", Value::Null).await).await;
    let (code, secret) = again(&laptop).await;
    let found = done(find(&alex, &code).await).await;
    assert_eq!(found, json!({ "name": "Something else" }));
    laptop.token.clear();
    assert_eq!(asks(&laptop, &secret).await, "waiting");

    let log: Vec<String> = audit(&alex)
        .await
        .into_iter()
        .map(|event| event[1].clone())
        .collect();
    let count = |what: &str| log.iter().filter(|action| *action == what).count();
    assert_eq!(count("Approved a device again"), 2, "{log:?}");
    assert_eq!(count("Chose to have new sessions work without asking"), 1);
    assert_eq!(count("Chose to have new sessions ask first"), 0);
}

#[tokio::test]
async fn a_code_works_once_and_expires() {
    let (database, server, alex) = set_up().await;
    let mut laptop = Device::start(&server, "laptop").await;
    done(answer(&alex, &laptop.code, true).await).await;
    // Nobody can approve or refuse it again, before or after the device has its token.
    refused(find(&alex, &laptop.code).await, StatusCode::NOT_FOUND).await;
    refused(
        answer(&alex, &laptop.code, false).await,
        StatusCode::NOT_FOUND,
    )
    .await;
    assert_eq!(laptop.ask().await["state"], "approved");
    refused(
        answer(&alex, &laptop.code, true).await,
        StatusCode::NOT_FOUND,
    )
    .await;
    // Neither can someone who saw the secret get another token.
    assert_eq!(laptop.ask().await, json!({ "state": "gone" }));
    assert!(laptop.device.works().await);

    let mut stranger = Device::start(&server, "stranger").await;
    done(answer(&alex, &stranger.code, false).await).await;
    assert_eq!(stranger.ask().await, json!({ "state": "refused" }));
    refused(
        answer(&alex, &stranger.code, true).await,
        StatusCode::NOT_FOUND,
    )
    .await;

    let (mut unseen, mut late) = (
        Device::start(&server, "unseen").await,
        Device::start(&server, "late").await,
    );
    done(answer(&alex, &late.code, true).await).await;
    database
        .run("UPDATE device_requests SET expires_at = expires_at - interval '10 minutes'")
        .await;
    refused(find(&alex, &unseen.code).await, StatusCode::NOT_FOUND).await;
    refused(
        answer(&alex, &unseen.code, true).await,
        StatusCode::NOT_FOUND,
    )
    .await;
    assert_eq!(unseen.ask().await["state"], "gone");
    assert_eq!(late.ask().await["state"], "gone");
}

#[tokio::test]
async fn asking_at_the_same_time_gives_one_token() {
    let (_database, server, alex) = set_up().await;
    let laptop = Device::start(&server, "laptop").await;
    done(answer(&alex, &laptop.code, true).await).await;
    let mut asking = tokio::task::JoinSet::new();
    for _ in 0..10 {
        let mut copy = Waiting {
            device: Device {
                client: Client::new(),
                url: laptop.device.url.clone(),
                token: String::new(),
            },
            code: String::new(),
            secret: laptop.secret.clone(),
        };
        asking.spawn(async move { copy.ask().await["state"] == "approved" });
    }
    let answers = asking.join_all().await;
    assert_eq!(answers.iter().filter(|approved| **approved).count(), 1);
}

#[tokio::test]
async fn codes_cannot_be_guessed() {
    let (database, server, alex) = set_up().await;
    let (_, riley) = invite(&server, &alex, "riley").await;
    let laptop = Device::start(&server, "laptop").await;

    // Guessing in parallel doesn't help, and neither does mixing both requests.
    let mut guesses = Vec::new();
    for n in 0..15 {
        let (alex, guess) = (&alex, format!("BBBB-BBB{n}"));
        guesses.push(async move {
            let guessed = if n % 2 == 0 {
                find(alex, &guess).await
            } else {
                answer(alex, &guess, true).await
            };
            guessed.status()
        });
    }
    let answers = futures_util::future::join_all(guesses).await;
    let checked = answers.iter().filter(|one| **one == StatusCode::NOT_FOUND);
    assert_eq!(checked.count(), 10);
    // Even the right code has to wait, but only for the person who guessed.
    let early = answer(&alex, &laptop.code, true).await;
    refused(early, StatusCode::TOO_MANY_REQUESTS).await;
    done(find(&riley, &laptop.code).await).await;
    database
        .run("UPDATE wrong_device_codes SET since = since - interval '11 minutes'")
        .await;
    done(answer(&alex, &laptop.code, true).await).await;

    // Only someone who is signed in can try at all.
    let stranger = Browser::new(&server, "");
    refused(find(&stranger, "BBBB-BBBB").await, StatusCode::UNAUTHORIZED).await;
}

#[tokio::test]
async fn a_flood_of_devices_stays_small() {
    let (database, server, alex) = set_up().await;
    database
        .run(
            "INSERT INTO device_requests (secret_hash, code_hash, name, created_at, expires_at)
             SELECT sha256(n::text::bytea), sha256(n::text::bytea), 'flood',
                 now() - interval '1 minute', now() + interval '9 minutes'
             FROM generate_series(1, 3000) n",
        )
        .await;
    let laptop = Device::start(&server, "laptop").await;
    assert_eq!(database.count("device_requests").await, "1000");
    done(find(&alex, &laptop.code).await).await;
}

#[tokio::test]
async fn ending_a_device_takes_effect_at_once() {
    let (_database, server, alex) = set_up().await;
    let (_, riley) = invite(&server, &alex, "riley").await;
    let laptop = Device::signed_in(&server, &alex, "Alex's laptop").await;
    let desktop = Device::signed_in(&server, &alex, "Desktop").await;

    let sign_ins = alex.json("/sign-ins").await;
    let listed = |name: Value| {
        let mut all = sign_ins.as_array().unwrap().iter();
        all.find(|one| one["device"] == name).unwrap().clone()
    };
    assert_eq!(listed(Value::Null)["current"], true);
    let one = listed(json!("Alex's laptop"));
    assert_eq!(one["current"], false);
    let path = format!("/sign-ins/{}", one["id"].as_str().unwrap());
    done(riley.delete(&path).await).await;
    assert!(laptop.works().await);
    done(alex.delete(&path).await).await;
    let reason = refused(laptop.machines().await, StatusCode::UNAUTHORIZED).await;
    assert_eq!(reason, "Sign in first.");

    // The device can end itself too, and nothing else ends with it.
    assert!(desktop.works().await);
    done(desktop.post("/sign-out", Value::Null).await).await;
    assert!(!desktop.works().await);
    assert!(alex.is_signed_in().await);

    done(answer(&alex, &Device::start(&server, "").await.code, false).await).await;
    let events = audit(&alex).await;
    let expected = [
        "Signed in a device",
        "Signed in a device",
        "Signed out a device",
        "Signed out a device",
        "Refused a device",
    ];
    let events = &events[events.len() - expected.len()..];
    assert!(events.iter().all(|event| event[0] == "alex"));
    assert_eq!(
        events.iter().map(|event| &*event[1]).collect::<Vec<_>>(),
        expected
    );
}

#[tokio::test]
async fn devices_end_with_a_new_link_and_with_the_person() {
    let (_database, server, alex) = set_up().await;
    let (path, riley) = invite(&server, &alex, "riley").await;
    let laptop = Device::signed_in(&server, &riley, "laptop").await;
    let mut approved = Device::start(&server, "just approved").await;
    done(answer(&riley, &approved.code, true).await).await;

    // Riley can choose a new password and go on working.
    done(riley.choose_password(PASSWORD).await).await;
    let link = create_link(&alex, &path).await;
    assert!(laptop.works().await);
    done(riley.post(&link, choice("", PASSWORD)).await).await;
    assert!(!laptop.works().await);
    // An approval from before the link was used no longer counts.
    assert_eq!(approved.ask().await["state"], "gone");

    let laptop = Device::signed_in(&server, &riley, "laptop").await;
    let mut approved = Device::start(&server, "just approved").await;
    done(answer(&riley, &approved.code, true).await).await;
    done(alex.delete(&path).await).await;
    assert!(!laptop.works().await);
    assert_eq!(approved.ask().await["state"], "gone");
}

#[tokio::test]
async fn devices_stay_signed_in_until_unused() {
    let (database, server, alex) = set_up().await;
    let laptop = Device::signed_in(&server, &alex, "laptop").await;
    database
        .run("UPDATE sign_ins SET created_at = now() - interval '1 year', last_used_at = now() - interval '29 days'")
        .await;
    assert!(!alex.is_signed_in().await);
    assert!(laptop.works().await);
    database
        .run("UPDATE sign_ins SET last_used_at = now() - interval '31 days'")
        .await;
    assert!(!laptop.works().await);
}

/// Alex is an administrator, and still Alex's device can only do what the list says.
#[tokio::test]
async fn a_device_token_works_nowhere_else() {
    let (_database, server, alex) = set_up().await;
    let laptop = Device::signed_in(&server, &alex, "laptop").await;
    let waiting = Device::start(&server, "another").await;
    let api = format!("{}/api", server.url);
    let cookie = format!("sign-in={}", laptop.token);
    let same_site = ("sec-fetch-site", "same-origin");
    for (method, path) in [
        (Method::GET, "/machines"),
        (Method::GET, "/sign-ins"),
        (Method::GET, "/sessions"),
        (Method::GET, "/ai-connections"),
        (Method::GET, "/audit"),
        (Method::GET, "/people"),
        (Method::GET, "/hosts"),
        (Method::POST, "/people"),
        (Method::POST, "/ai-connections"),
        (Method::POST, "/sign-out"),
        (Method::POST, "/device-requests/find"),
        (Method::POST, "/device-requests/answer"),
        // Whoever has the token must never get a way in that stays.
        (Method::GET, "/ways-to-sign-in"),
        (Method::POST, "/confirm"),
        (Method::POST, "/confirm/passkey/start"),
        (Method::POST, "/confirm/passkey"),
        (Method::POST, "/passkeys/start"),
        (Method::POST, "/passkeys"),
        (
            Method::PATCH,
            "/passkeys/00000000-0000-0000-0000-000000000000",
        ),
        (
            Method::DELETE,
            "/passkeys/00000000-0000-0000-0000-000000000000",
        ),
        (Method::PUT, "/password"),
        (Method::DELETE, "/password"),
        // Claude Code's own sign-in is only for a person at a browser.
        (
            Method::GET,
            "/claude-plans/00000000-0000-0000-0000-000000000000/sign-in",
        ),
        (
            Method::POST,
            "/claude-plans/00000000-0000-0000-0000-000000000000/sign-in",
        ),
        (
            Method::POST,
            "/claude-plans/00000000-0000-0000-0000-000000000000/sign-in/show",
        ),
    ] {
        let request = || {
            let body = json!({ "code": waiting.code, "approve": true, "username": "eve" });
            let request = laptop
                .client
                .request(method.clone(), format!("{api}{path}"));
            request.header(same_site.0, same_site.1).json(&body)
        };
        for request in [
            request().bearer_auth(&laptop.token),
            request().header(header::COOKIE, &cookie),
        ] {
            let status = request.send().await.unwrap().status();
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {path}");
        }
        // Where devices send their requests, most of these don't exist.
        let listed = [
            (Method::GET, "/machines"),
            (Method::GET, "/sessions"),
            (Method::GET, "/ai-connections"),
            (Method::POST, "/ai-connections"),
            (Method::POST, "/sign-out"),
        ];
        if !listed.contains(&(method.clone(), path)) {
            let request = laptop
                .client
                .request(method.clone(), format!("{api}/device{path}"));
            let response = request.bearer_auth(&laptop.token).send().await.unwrap();
            assert_eq!(response.status(), StatusCode::NOT_FOUND, "{path}");
        }
    }
    assert!(laptop.works().await);
}

const KEY: &str = "sk-planted-0123456789";

async fn connect_ai(by: &Browser, name: &str) -> String {
    let new = json!({
        "name": name, "provider": "compatible", "address": "https://model.test/v1", "key": KEY
    });
    let added = done(by.post("/ai-connections", new).await).await;
    added["id"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn a_device_adds_an_ai_connection_once() {
    let (database, server, alex) = set_up().await;
    let (_, riley) = invite(&server, &alex, "riley").await;
    let laptop = Device::signed_in(&server, &riley, "Riley's laptop").await;
    let other = Device::signed_in(&server, &alex, "Alex's laptop").await;
    let before = audit(&alex).await;
    let path = "/ai-connections";
    let new = |id: Uuid, change: Value| {
        let mut new = json!({ "id": id, "name": "Work", "provider": "anthropic", "key": KEY });
        let fields = new.as_object_mut().unwrap();
        fields.extend(change.as_object().unwrap().clone());
        new
    };

    // Each time as if the answer had got lost, also all at once.
    let work = Uuid::new_v4();
    let send = || laptop.post(path, new(work, json!({})));
    let sent = tokio::join!(send(), send(), send(), send());
    let list = riley.json(path).await;
    assert_eq!(list.as_array().unwrap().len(), 1);
    let connection = list[0]["id"].as_str().unwrap();
    // Each answer has the ID to use it by.
    for answer in [sent.0, sent.1, sent.2, sent.3, send().await] {
        assert_eq!(done(answer).await, json!({ "id": connection }));
    }
    assert_eq!(list[0]["device"], "Riley's laptop");

    let id = Uuid::new_v4();
    for (change, reason) in [
        (json!({ "name": "Again" }), "is called Work"),
        (json!({ "key": "sk-other", "name": "work" }), "already a"),
        (json!({ "key": "sk-other", "name": " " }), "Enter a name"),
        (json!({ "key": "" }), "Enter the key"),
        (json!({ "key": "planted 01234" }), "Copy it again"),
        (json!({ "key": "planted".repeat(999) }), "too long"),
        (json!({ "provider": "claude-plan" }), "on the web page"),
        (json!({ "provider": "groq" }), "on the web page"),
        (
            json!({ "provider": "compatible", "address": "https://model.test/v1" }),
            "on the web page",
        ),
        (json!({ "key": ["planted"] }), "didn't understand"),
    ] {
        let refusal = laptop.post(path, new(id, change.clone())).await;
        let text = refused(refusal, StatusCode::UNPROCESSABLE_ENTITY).await;
        assert!(text.contains(reason), "{change}: {text}");
        assert!(!text.contains("planted"), "{text}");
    }

    // Nobody learns anything about someone else's. The same ID, name and key are new to them.
    assert_eq!(alex.json(path).await, json!([]));
    let mine = done(other.post(path, new(work, json!({}))).await).await;
    let theirs = alex.json(path).await;
    assert_eq!(theirs.as_array().unwrap().len(), 1);
    assert_eq!(theirs[0]["id"], mine["id"]);
    assert_ne!(mine["id"], *connection);
    assert_eq!(riley.json(path).await, list);
    assert_eq!(audit(&alex).await, before);

    // That is all that a device can do with one.
    for (method, rest) in [
        (Method::PATCH, ""),
        (Method::DELETE, ""),
        (Method::GET, ""),
        (Method::POST, "/check"),
    ] {
        let url = format!("{}{path}/{connection}{rest}", laptop.url);
        let request = laptop.client.request(method.clone(), url);
        let request = request.json(&json!({ "name": "Mine" }));
        let answer = request.bearer_auth(&laptop.token).send().await.unwrap();
        assert_eq!(answer.status(), StatusCode::NOT_FOUND, "{method} {rest}");
    }
    let seen = done(laptop.get(path).await).await;
    assert_eq!(
        seen,
        json!([{ "id": connection, "name": "Work", "chosenId": work }])
    );

    // It stays without the device, and still says where it came from.
    done(laptop.post("/sign-out", Value::Null).await).await;
    assert_eq!(riley.json(path).await, list);
    connect_ai(&riley, "From the browser").await;
    assert_eq!(riley.json(path).await[0]["device"], Value::Null);
    let rows = "SELECT string_agg(c::text || encode(api_key, 'escape'), ' ') FROM ai_connections c";
    let rows = database.text(rows).await;
    assert!(rows.contains("Riley's laptop") && !rows.contains("planted"));
    assert!(!server.output().contains("planted"));
}

/// Everything else about sessions is the same as in the web pages.
#[tokio::test]
async fn a_device_works_only_with_its_owners_sessions() {
    let home = Home::new().await;
    home.use_image("alpine:3.20").await;
    // Alex manages the machine, but may not use it.
    let theirs = connect_ai(&home.alex, "Alex's").await;
    let connection = connect_ai(&home.riley, "Work").await;
    let laptop = Device::signed_in(&home.server, &home.riley, "Riley's laptop").await;
    let other = Device::signed_in(&home.server, &home.alex, "Alex's laptop").await;

    // Enough to choose one, and nothing about how it works.
    let choices = done(laptop.get("/ai-connections").await).await;
    assert_eq!(choices, json!([{ "id": connection, "name": "Work" }]));
    let models = |id: &str| format!("/ai-connections/{id}/models");
    let status = laptop.get(&models(&theirs)).await.status();
    assert_eq!(status, StatusCode::NOT_FOUND);
    let status = other.get(&models(&connection)).await.status();
    assert_eq!(status, StatusCode::NOT_FOUND);

    let new = |machine: &str, connection: &str| {
        json!({
            "machineId": id(machine), "aiConnectionId": connection,
            "model": "test-model", "text": "Look around"
        })
    };
    for (device, connection) in [(&laptop, &theirs), (&other, &connection), (&other, &theirs)] {
        let sent = device.post("/sessions", new(&home.machine, connection));
        assert_eq!(sent.await.status(), StatusCode::NOT_FOUND);
    }
    let added = done(
        laptop
            .post("/sessions", new(&home.machine, &connection))
            .await,
    )
    .await;
    let session = format!("/sessions/{}", added["id"].as_str().unwrap());

    // The browser and the device see the same one.
    for shown in [
        home.riley.json(&session).await,
        done(laptop.get(&session).await).await,
    ] {
        assert_eq!(shown["machineName"], "Linux containers");
        assert_eq!(shown["waiting"][0]["text"], "Look around");
    }
    let listed = done(laptop.get("/sessions").await).await;
    assert_eq!(listed.as_array().unwrap().len(), 1);
    assert_eq!(done(other.get("/sessions").await).await, json!([]));
    let prompts = format!("{session}/prompts");
    let entries = format!("{session}/entries");
    for sent in [
        other.get(&session).await,
        other.get(&entries).await,
        other.post(&prompts, json!({ "text": "Mine now" })).await,
    ] {
        assert_eq!(sent.status(), StatusCode::NOT_FOUND);
    }
    done(laptop.post(&prompts, json!({ "text": "And there" })).await).await;
    let shown = home.riley.json(&session).await;
    assert_eq!(shown["waiting"].as_array().unwrap().len(), 2);

    // The agent never starts here, so this asks in its place.
    let ask = |question: &str| {
        let (session, question) = (id(&session).to_owned(), question.to_owned());
        let database = &home.database;
        async move {
            let new = format!(
                "INSERT INTO session_questions (session_id, id) VALUES ('{session}', '{question}')"
            );
            database.run(&new).await;
        }
    };
    ask("first").await;
    ask("second").await;
    let asked = done(laptop.get("/questions").await).await;
    let expected = |question: &str| {
        json!({
            "id": question, "sessionId": id(&session),
            "title": "", "machineName": "Linux containers"
        })
    };
    assert_eq!(asked, json!([expected("first"), expected("second")]));
    let answers = |question: &str| format!("{session}/questions/{question}");
    let (stop, changes) = (format!("{session}/stop"), format!("{session}/changes"));
    let clone = format!("{session}/clone");

    // Alex manages the machine, and still can't decide anything here or look at files.
    assert_eq!(done(other.get("/questions").await).await, json!([]));
    for answer in ["once", "session", "refuse"] {
        let path = answers("first");
        let sent = other.post(&path, json!({ "answer": answer })).await;
        assert_eq!(sent.status(), StatusCode::NOT_FOUND);
    }
    for path in [&stop, &changes, &clone] {
        let sent = other.post(path, json!({})).await;
        assert_eq!(sent.status(), StatusCode::NOT_FOUND, "{path}");
    }
    let asked = done(laptop.get("/questions").await).await;
    assert_eq!(asked.as_array().unwrap().len(), 2);
    let shown = done(laptop.get(&session).await).await;
    assert_eq!(shown["stopping"], false);

    // Whoever answers first decides, in a browser or on a device.
    let once = json!({ "answer": "once" });
    done(laptop.post(&answers("first"), once.clone()).await).await;
    done(home.riley.post(&answers("second"), once.clone()).await).await;
    for question in ["first", "second"] {
        let late = laptop.post(&answers(question), once.clone()).await;
        let reason = refused(late, StatusCode::CONFLICT).await;
        assert!(reason.starts_with("This was already answered"), "{reason}");
    }
    assert_eq!(done(laptop.get("/questions").await).await, json!([]));
    // Neither has anything to work on here.
    for path in [&changes, &clone] {
        let reason = refused(laptop.post(path, json!({})).await, StatusCode::CONFLICT).await;
        assert!(!reason.is_empty(), "{path}");
    }
    // Nobody can answer an agent that has to stop.
    ask("third").await;
    let working = "UPDATE sessions SET working = true";
    home.database.run(working).await;
    done(laptop.post(&stop, json!({})).await).await;
    assert_eq!(home.riley.json(&session).await["stopping"], true);
    assert_eq!(done(laptop.get("/questions").await).await, json!([]));

    // Following one ends soon after the device was signed out.
    let mut following = laptop.get(&entries).await;
    assert_eq!(following.status(), StatusCode::OK);
    done(laptop.post("/sign-out", Value::Null).await).await;
    let ended = async { while let Ok(Some(_)) = following.chunk().await {} };
    timeout(Duration::from_secs(20), ended).await.unwrap();
}

/// A device that lost the connection while it sent something can't know whether that arrived.
#[tokio::test]
async fn a_prompt_that_is_sent_again_counts_once() {
    let home = Home::new().await;
    home.use_image("alpine:3.20").await;
    let connection = connect_ai(&home.riley, "Work").await;
    let laptop = Device::signed_in(&home.server, &home.riley, "Riley's laptop").await;
    set_access(
        &home.alex,
        &home.settings,
        &person(&home.alex, "alex").await,
        true,
    )
    .await;
    let theirs = connect_ai(&home.alex, "Alex's").await;
    let other = Device::signed_in(&home.server, &home.alex, "Alex's laptop").await;
    let new = |connection: &str, prompt: &str| {
        json!({
            "machineId": id(&home.machine), "aiConnectionId": connection,
            "model": "test-model", "text": "Look around", "promptId": prompt
        })
    };
    let (first, second) = (Uuid::new_v4().to_string(), Uuid::new_v4().to_string());
    let arrived = |prompt: &str| format!("/prompts/{prompt}");
    let missing = laptop.get(&arrived(&first)).await.status();
    assert_eq!(missing, StatusCode::NOT_FOUND);

    // Also when both arrive together.
    let create = || async { done(laptop.post("/sessions", new(&connection, &first)).await).await };
    let started = tokio::join!(create(), create(), create());
    assert!(started.0 == started.1 && started.1 == started.2);
    assert_eq!(create().await, started.0);
    let listed = done(laptop.get("/sessions").await).await;
    assert_eq!(listed.as_array().unwrap().len(), 1);
    let session = started.0["id"].clone();
    let told = done(laptop.get(&arrived(&first)).await).await;
    assert_eq!(told["sessionId"], session);

    let path = format!("/sessions/{}", session.as_str().unwrap());
    let prompts = format!("{path}/prompts");
    let body = json!({ "text": "And there", "id": second });
    let send = || async { done(laptop.post(&prompts, body.clone()).await).await };
    tokio::join!(send(), send(), send());
    // Even if it is too late for another one.
    let sandbox = sandbox_of(&home.riley, &path).await;
    done(home.riley.delete(&sandbox).await).await;
    send().await;
    let late = laptop.post(&prompts, json!({ "text": "Another" })).await;
    refused(late, StatusCode::CONFLICT).await;
    let shown = done(laptop.get(&path).await).await;
    assert_eq!(shown["waiting"], json!([]));
    // Both are there once, as prompts that no agent read.
    let mut history = laptop.get(&format!("{path}/entries?after=0")).await;
    let mut said = Vec::new();
    let mut entries: Vec<Value> = Vec::new();
    while entries
        .iter()
        .filter(|one| one["type"] == "dropped")
        .count()
        < 2
    {
        let next = timeout(Duration::from_secs(10), history.chunk()).await;
        said.extend(next.unwrap().unwrap().expect("it ended early"));
        let whole = said.split_inclusive(|byte| *byte == b'\n');
        let whole = whole.filter(|line| line.ends_with(b"\n"));
        entries = whole
            .map(|line| serde_json::from_slice(line).unwrap())
            .collect();
    }
    let prompts_read = entries.iter().filter(|one| one["type"] == "prompt");
    let mut texts: Vec<_> = prompts_read
        .map(|one| one["text"].as_str().unwrap())
        .collect();
    texts.sort_unstable();
    assert_eq!(texts, ["And there", "Look around"]);
    // Each device recognizes its own ones by their entries.
    for (prompt, text) in [(&first, "Look around"), (&second, "And there")] {
        let told = done(laptop.get(&arrived(prompt)).await).await;
        let entry = entries.iter().find(|one| one["id"] == told["entryId"]);
        assert_eq!(entry.expect("no such entry")["text"], text);
    }
    // Those from before 0054 have none.
    home.database
        .run("UPDATE prompt_ids SET entry_id = NULL")
        .await;
    let told = done(laptop.get(&arrived(&first)).await).await;
    assert_eq!(told, json!({ "sessionId": session, "entryId": null }));

    // Nobody else learns about them, also not by choosing the same ID.
    let theirs_too = other.get(&arrived(&first)).await.status();
    assert_eq!(theirs_too, StatusCode::NOT_FOUND);
    let same = done(other.post("/sessions", new(&theirs, &first)).await).await;
    assert_ne!(same["id"], session);
    let told = done(other.get(&arrived(&first)).await).await;
    assert_eq!(told["sessionId"], same["id"]);
    let told = done(laptop.get(&arrived(&first)).await).await;
    assert_eq!(told["sessionId"], session);
    for wrong in ["none", ""] {
        let sent = laptop.post("/sessions", new(&connection, wrong)).await;
        refused(sent, StatusCode::UNPROCESSABLE_ENTITY).await;
    }
}

/// Someone stops an agent while their device is still sending a prompt.
#[tokio::test]
async fn a_stopped_prompt_starts_nothing_when_it_arrives() {
    let home = Home::new().await;
    home.use_image("alpine:3.20").await;
    let connection = connect_ai(&home.riley, "Work").await;
    let laptop = Device::signed_in(&home.server, &home.riley, "Riley's laptop").await;
    let other = Device::signed_in(&home.server, &home.alex, "Alex's laptop").await;
    let new = |prompt: Uuid| {
        json!({
            "machineId": id(&home.machine), "aiConnectionId": connection,
            "model": "test-model", "text": "Look around", "promptId": prompt
        })
    };
    let first = Uuid::new_v4();
    let session = done(laptop.post("/sessions", new(first)).await).await;
    let path = format!("/sessions/{}", session["id"].as_str().unwrap());
    let send = async |prompt: Uuid| {
        let body = json!({ "text": "And there", "id": prompt });
        laptop.post(&format!("{path}/prompts"), body).await
    };
    let stop = async |body: Value| done(laptop.post(&format!("{path}/stop"), body).await).await;
    let idle = async || {
        let shown = done(laptop.get(&path).await).await;
        (shown["state"] == "idle", shown["waiting"].clone())
    };
    let arrived = async |prompt: Uuid| laptop.get(&format!("/prompts/{prompt}")).await.status();

    let late = Uuid::new_v4();
    stop(json!({ "lastPrompt": late })).await;
    // OpenCode sends it again after a restart.
    for _ in 0..2 {
        let reason = refused(send(late).await, StatusCode::CONFLICT).await;
        assert!(reason.contains("stopped before it arrived"), "{reason}");
    }
    assert_eq!(arrived(late).await, StatusCode::NOT_FOUND);
    assert_eq!(idle().await, (true, json!([])));

    // One that arrived is taken back as always, and still counts as sent.
    let known = Uuid::new_v4();
    done(send(known).await).await;
    assert_ne!(idle().await, (true, json!([])));
    // Nobody stops anything with the ID of someone else's prompt.
    done(
        other
            .post(&format!("/prompts/{known}/stop"), json!({}))
            .await,
    )
    .await;
    assert_ne!(idle().await, (true, json!([])));
    stop(json!({ "lastPrompt": known })).await;
    assert_eq!(idle().await, (true, json!([])));
    assert_eq!(arrived(known).await, StatusCode::OK);

    // Older plugins don't say what they sent.
    stop(json!({})).await;
    done(send(Uuid::new_v4()).await).await;
    stop(json!({})).await;

    // The first prompt of a session, before and after it arrived.
    let begun = async || {
        done(laptop.get("/sessions").await)
            .await
            .as_array()
            .unwrap()
            .len()
    };
    let stop_first = async |prompt: Uuid| {
        done(
            laptop
                .post(&format!("/prompts/{prompt}/stop"), Value::Null)
                .await,
        )
        .await;
    };
    let never = Uuid::new_v4();
    stop_first(never).await;
    refused(
        laptop.post("/sessions", new(never)).await,
        StatusCode::CONFLICT,
    )
    .await;
    assert_eq!(begun().await, 1);
    let at_once = Uuid::new_v4();
    let created = done(laptop.post("/sessions", new(at_once)).await).await;
    stop_first(at_once).await;
    let created = format!("/sessions/{}", created["id"].as_str().unwrap());
    let shown = done(laptop.get(&created).await).await;
    assert_eq!(
        (&shown["state"], &shown["waiting"]),
        (&json!("idle"), &json!([]))
    );
}

/// A stop got lost with the connection, and the device sends it once more. No agent runs here, so all prompts wait.
#[tokio::test]
async fn a_repeated_stop_leaves_what_came_after_it() {
    let home = Home::new().await;
    home.use_image("alpine:3.20").await;
    let connection = connect_ai(&home.riley, "Work").await;
    let laptop = Device::signed_in(&home.server, &home.riley, "Riley's laptop").await;
    let phone = Device::signed_in(&home.server, &home.riley, "Riley's phone").await;
    let new = |prompt: Uuid| {
        json!({
            "machineId": id(&home.machine), "aiConnectionId": connection,
            "model": "test-model", "text": "Look around", "promptId": prompt
        })
    };
    let begin = async || {
        let prompt = Uuid::new_v4();
        let session = done(laptop.post("/sessions", new(prompt)).await).await;
        (
            prompt,
            format!("/sessions/{}", session["id"].as_str().unwrap()),
        )
    };
    let (first, path) = begin().await;
    let post = async |device: &Device, prompt: Uuid| {
        let body = json!({ "text": "And there", "id": prompt });
        device.post(&format!("{path}/prompts"), body).await
    };
    let send = async |device: &Device| {
        let prompt = Uuid::new_v4();
        done(post(device, prompt).await).await;
        prompt
    };
    let waiting = async || {
        let shown = done(laptop.get(&path).await).await;
        shown["waiting"].as_array().unwrap().len()
    };
    // Returns whether it was too late.
    let again = async |last: Uuid, seen: i64, prompts: &[Uuid]| {
        let about = json!({ "seen": seen, "prompts": prompts });
        let body = json!({ "lastPrompt": last, "ifNothingAfter": about });
        let answer = done(laptop.post(&format!("{path}/stop"), body).await).await;
        assert_eq!(answer["ends"], Value::Null);
        answer["late"].as_bool().unwrap()
    };

    // Nothing came after it. If only the answer got lost, the next one changes nothing either.
    assert_eq!(waiting().await, 1);
    for _ in 0..2 {
        assert!(!again(first, 0, &[first]).await);
        assert_eq!(waiting().await, 0);
    }

    // The device doesn't have to name all of its own.
    let mut own = Vec::new();
    for _ in 0..21 {
        own.push(send(&laptop).await);
    }
    assert!(!again(own[20], 0, &own[1..]).await);
    assert_eq!(waiting().await, 0);
    // Also if the last ones never arrived.
    let (arrived, never) = (send(&laptop).await, Uuid::new_v4());
    assert!(!again(never, 0, &[arrived, never]).await);
    assert_eq!(waiting().await, 0);

    // One from the phone came before the last one of the laptop, and then another one after it.
    let mut own = vec![send(&laptop).await];
    send(&phone).await;
    own.push(send(&laptop).await);
    assert!(!again(own[1], 0, &own).await);
    assert_eq!(waiting().await, 0);
    own.push(send(&laptop).await);
    send(&phone).await;
    let never = Uuid::new_v4();
    own.push(never);
    for _ in 0..2 {
        assert!(again(never, 0, &own).await);
        assert_eq!(waiting().await, 2);
    }
    // What was on its way at the stop still starts nothing.
    refused(post(&laptop, never).await, StatusCode::CONFLICT).await;

    // Nothing that a device says leads any further than this.
    let (elsewhere, other) = begin().await;
    for seen in [i64::MIN, -1, 1, 1_000_000, i64::MAX] {
        for prompts in [&own[..], &[], &[elsewhere], &[Uuid::new_v4()]] {
            assert!(again(never, seen, prompts).await, "{seen} {prompts:?}");
        }
    }
    assert_eq!(waiting().await, 2);
    let shown = done(laptop.get(&other).await).await;
    assert_eq!(shown["waiting"].as_array().unwrap().len(), 1);

    // Once the phone took back what it sent, nothing of that goes on.
    done(phone.post(&format!("{path}/stop"), json!({})).await).await;
    assert_eq!(waiting().await, 0);
    assert!(!again(never, 0, &own).await);

    // The first prompt of a session.
    let stop = format!("/prompts/{elsewhere}/stop");
    let stop_first = async || done(laptop.post(&stop, Value::Null).await).await["late"].clone();
    let more = json!({ "text": "And there", "id": Uuid::new_v4() });
    done(phone.post(&format!("{other}/prompts"), more).await).await;
    assert_eq!(stop_first().await, true);
    let shown = done(laptop.get(&other).await).await;
    assert_eq!(shown["waiting"].as_array().unwrap().len(), 2);
    done(phone.post(&format!("{other}/stop"), json!({})).await).await;
    assert_eq!(stop_first().await, false);
}

async fn sandbox_of(by: &Browser, session: &str) -> String {
    let shown = by.json(session).await;
    format!("/sandboxes/{}", shown["sandboxId"].as_str().unwrap())
}

#[tokio::test]
async fn a_device_sends_files_only_for_its_owners_prompts() {
    let home = Home::new().await;
    home.use_image("alpine:3.20").await;
    let connection = connect_ai(&home.riley, "Work").await;
    let laptop = Device::signed_in(&home.server, &home.riley, "Riley's laptop").await;
    let other = Device::signed_in(&home.server, &home.alex, "Alex's laptop").await;
    let send = async |device: &Device, file: Uuid| {
        let url = format!("{}/prompt-files/{file}?name=notes.txt", device.url);
        let request = device.client.put(url).bearer_auth(&device.token);
        request.body("hello").send().await.unwrap()
    };
    let new = |file: Uuid| {
        json!({
            "machineId": id(&home.machine), "aiConnectionId": connection,
            "model": "test-model", "text": "Look", "files": [file]
        })
    };
    let (mine, theirs) = (Uuid::new_v4(), Uuid::new_v4());
    done(send(&laptop, mine).await).await;
    done(send(&other, theirs).await).await;
    // With the same ID, it is another file.
    done(send(&other, mine).await).await;
    let taken = laptop.post("/sessions", new(theirs)).await;
    refused(taken, StatusCode::CONFLICT).await;
    // Nobody gets it back from there.
    let path = format!("/prompt-files/{mine}");
    let asked = laptop.get(&path).await.status();
    assert_eq!(asked, StatusCode::NOT_FOUND);

    let started = done(laptop.post("/sessions", new(mine)).await).await;
    let session = format!("/sessions/{}", started["id"].as_str().unwrap());
    let shown = done(laptop.get(&session).await).await;
    let files = json!([{ "name": "notes.txt", "bytes": 5 }]);
    assert_eq!(shown["waiting"][0]["files"], files);
    let stranger = Device {
        token: "none".into(),
        ..other
    };
    let status = send(&stranger, Uuid::new_v4()).await.status();
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn the_server_and_devices_say_which_version_they_speak() {
    let (_database, server, alex) = set_up().await;
    let laptop = Device::signed_in(&server, &alex, "laptop").await;
    let ask = |method: Method, path: &str, version: Option<&'static str>| {
        let url = format!("{}{path}", laptop.url);
        let mut request = laptop
            .client
            .request(method, url)
            .bearer_auth(&laptop.token);
        if let Some(version) = version {
            request = request.header("swarm-device-version", version);
        }
        async move { request.send().await.unwrap() }
    };
    // One without a number is from before there was one. Newer ones know themselves which
    // servers are too old for them.
    for version in [
        None,
        Some("1"),
        Some("2"),
        Some("3"),
        Some("4"),
        Some("5"),
        Some("6"),
        Some("7"),
        Some("8"),
        Some("9"),
        Some("10"),
        Some("999"),
    ] {
        let answer = ask(Method::GET, "/machines", version).await;
        assert_eq!(answer.status(), StatusCode::OK, "{version:?}");
        assert_eq!(answer.headers()["swarm-device-version"], "13");
    }
    for version in ["0", "", "-1", "two", "99999999999"] {
        for path in ["/machines", "/sessions", "/questions"] {
            let answer = ask(Method::GET, path, Some(version)).await;
            assert_eq!(answer.headers()["swarm-device-version"], "13");
            let reason = refused(answer, StatusCode::UPGRADE_REQUIRED).await;
            assert!(reason.contains("Update the plugin"), "{reason}");
        }
    }
    // Whatever it asks for.
    let nothing = Uuid::nil();
    for (method, path) in [
        (Method::POST, "/sessions".into()),
        (Method::GET, format!("/prompts/{nothing}")),
        (Method::POST, format!("/sessions/{nothing}/prompts")),
        (Method::POST, format!("/sessions/{nothing}/questions/q")),
        (Method::POST, format!("/sessions/{nothing}/ai-connection")),
        (Method::PUT, format!("/prompt-files/{nothing}?name=a")),
    ] {
        let answer = ask(method, &path, Some("0")).await;
        assert_eq!(answer.status(), StatusCode::UPGRADE_REQUIRED, "{path}");
    }
    // Which version of the swarm it is only matters to people, and nobody else hears it.
    let answer = ask(Method::GET, "/version", Some("12")).await;
    let swarm: Value = answer.json().await.unwrap();
    assert_eq!(swarm, json!({ "version": "development" }));
    let stranger = laptop.client.get(format!("{}/version", laptop.url));
    let status = stranger.send().await.unwrap().status();
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    // It can still leave.
    done(ask(Method::POST, "/sign-out", Some("0")).await).await;
    assert!(!laptop.works().await);
}

/// Plans name them. Whatever else a device said about them stays on the server.
#[tokio::test]
async fn devices_only_see_the_names_of_what_their_own_person_shares() {
    let (_database, server, alex) = set_up().await;
    let (_, riley) = invite(&server, &alex, "riley").await;
    let laptop = Device::signed_in(&server, &alex, "Alex's laptop").await;
    let desk = Device::signed_in(&server, &alex, "Desk").await;
    let others = Device::signed_in(&server, &riley, "Riley's laptop").await;
    let shared = Uuid::new_v4();
    let tool = json!({ "name": "open_page", "description": "Opens it",
        "input": { "type": "object", "properties": { "url": { "type": "string" } } } });
    let browser = json!({ "id": shared, "name": "Browser",
        "address": "https://mcp.example.com", "tools": [tool] });
    let body = json!({ "window": Uuid::new_v4(), "servers": [browser] });
    done(laptop.post("/sharing", body).await).await;

    let names = async |device: &Device| done(device.get("/shared-tools").await).await;
    let listed = names(&desk).await;
    // Nothing else is in there, such as its address or its tools.
    let expected = json!([{ "device": listed[0]["device"], "deviceName": "Alex's laptop",
        "server": shared, "name": "Browser", "away": listed[0]["away"] }]);
    assert_eq!(listed, expected);
    assert!(listed[0]["device"].is_string() && listed[0]["away"].is_boolean());
    assert_eq!(names(&others).await, json!([]));

    // Those that can't start a session don't get them either.
    let waiting = Device::start(&server, "Not approved").await.device;
    done(desk.post("/sign-out", Value::Null).await).await;
    for device in [&waiting, &desk] {
        for answer in [
            device.post("/sessions", json!({})).await,
            device.get("/shared-tools").await,
        ] {
            refused(answer, StatusCode::UNAUTHORIZED).await;
        }
    }
}

/// Devices from before can do more now than their owner agreed to.
#[tokio::test]
async fn an_update_asks_to_approve_devices_again() {
    let (database, server, alex) = set_up().await;
    let laptop = Device::signed_in(&server, &alex, "laptop").await;
    let mut approved = Device::start(&server, "just approved").await;
    done(answer(&alex, &approved.code, true).await).await;
    server.stop().await;

    // As if the server had been older until now.
    database
        .run("DELETE FROM _sqlx_migrations WHERE version = 55")
        .await;
    let server = Server::start(&database.url()).await;
    server.wait_for_ready(200).await;
    let moved = |device: Device| Device {
        url: format!("{}/api/device", server.url),
        ..device
    };
    let laptop = moved(laptop);
    assert!(!laptop.works().await);
    refused(laptop.get("/shared-tools").await, StatusCode::UNAUTHORIZED).await;
    approved.device = moved(approved.device);
    assert_eq!(approved.ask().await["state"], "gone");
    let alex = Browser {
        url: server.url.clone(),
        ..alex
    };
    assert!(alex.is_signed_in().await);
    assert!(
        Device::signed_in(&server, &alex, "laptop")
            .await
            .works()
            .await
    );
}

#[tokio::test]
async fn cookies_and_device_tokens_stay_apart() {
    let (_database, server, alex) = set_up().await;
    let laptop = Device::signed_in(&server, &alex, "laptop").await;

    // Alex's browser isn't a device, so another site can't use its cookie here, where
    // the server doesn't check which site a request came from.
    let request = |path: &str| alex.client.post(format!("{}/api{path}", server.url));
    let sent = request("/device/sign-out").send().await.unwrap();
    assert_eq!(sent.status(), StatusCode::UNAUTHORIZED);
    let sent = alex.get("/device/machines").await;
    assert_eq!(sent.status(), StatusCode::UNAUTHORIZED);
    // Adding a device's token doesn't get around that check for the rest.
    let sent = request("/sign-out").bearer_auth(&laptop.token);
    assert_eq!(sent.send().await.unwrap().status(), StatusCode::FORBIDDEN);
    assert!(alex.is_signed_in().await);

    // Without HTTPS, devices elsewhere can't use the server either.
    let request = laptop.client.get(format!("{}/machines", laptop.url));
    let request = request.header(header::HOST, "192.168.1.20:8080");
    let sent = request.bearer_auth(&laptop.token).send().await.unwrap();
    assert_eq!(sent.status(), StatusCode::MISDIRECTED_REQUEST);
}

#[tokio::test]
async fn the_database_and_log_never_hold_codes_or_tokens() {
    let (database, server, alex) = set_up().await;
    let laptop = Device::signed_in(&server, &alex, "laptop").await;
    let waiting = Device::start(&server, "another").await;
    let tables = "SELECT (SELECT json_agg(d) FROM device_requests d)::text
                      || (SELECT json_agg(s) FROM sign_ins s)::text";
    let saved = database.text(tables).await;
    let bare_code = waiting.code.replace('-', "");
    for secret in [&laptop.token, &waiting.secret, &waiting.code, &bare_code] {
        assert!(secret.len() >= 8);
        assert!(!saved.contains(secret.as_str()) && !server.output().contains(secret.as_str()));
    }
}

/// Their owners may have disconnected them since the backup.
#[tokio::test]
async fn devices_connect_again_after_a_restore() {
    let (database, mut server, alex) = set_up().await;
    let laptop = Device::signed_in(&server, &alex, "Laptop").await;
    let mut tablet = Device::start(&server, "Tablet").await;
    assert!(laptop.works().await);
    server.process.kill().await.unwrap();
    database.finish_restore().await;
    server.start_again(&database, &[]).await;
    assert!(!laptop.works().await);
    let ask = json!({ "secret": tablet.secret });
    let refusal = tablet.device.post("/token", ask).await;
    refused(refusal, StatusCode::CONFLICT).await;

    done(alex.sign_in("alex", PASSWORD).await).await;
    refused(
        answer(&alex, &tablet.code, true).await,
        StatusCode::CONFLICT,
    )
    .await;
    done(alex.post("/open", Value::Null).await).await;
    assert!(!laptop.works().await);
    assert_ne!(tablet.ask().await["state"], "waiting");
    let laptop = Device::signed_in(&server, &alex, "Laptop").await;
    assert!(laptop.works().await);

    // Alex is an administrator, but devices never are.
    let close = "UPDATE installation SET closed_for_backup = now()";
    database.run(close).await;
    assert!(alex.is_signed_in().await);
    refused(laptop.machines().await, StatusCode::UNAUTHORIZED).await;
}

/// Its owner agreed to less, whatever else the device could do before.
#[tokio::test]
async fn a_device_uses_accounts_at_github_only_since_its_owner_agreed_to_that() {
    let (_database, server, alex) = set_up().await;
    let laptop = Device::signed_in(&server, &alex, "laptop").await;
    let one = format!("/git-connections/{}", Uuid::new_v4());
    let answers = async || {
        let ask = async |method: Method, path: &str, body: Value| {
            let request = laptop
                .client
                .request(method, format!("{}{path}", laptop.url));
            let request = request.bearer_auth(&laptop.token).json(&body);
            request.send().await.unwrap()
        };
        let new = json!({
            "machineId": Uuid::new_v4(), "aiConnectionId": Uuid::new_v4(), "gitAccountId": Uuid::new_v4(),
            "model": "test-model", "text": "Hello"
        });
        let list = "/git-connections";
        [
            ask(Method::GET, list, Value::Null).await,
            ask(
                Method::GET,
                "/git-connections/for?repository=x",
                Value::Null,
            )
            .await,
            ask(Method::GET, "/git-connections/new", Value::Null).await,
            ask(Method::POST, "/git-connections/new", json!({})).await,
            ask(Method::DELETE, "/git-connections/new", Value::Null).await,
            ask(Method::DELETE, &one, Value::Null).await,
            ask(
                Method::POST,
                &format!("{one}/yes"),
                json!({ "personal": true }),
            )
            .await,
            ask(Method::POST, "/sessions", new).await,
        ]
    };
    // 0 stands for a page without a number, and 9 only allowed what came before this.
    for page in [0, 9] {
        let started = done(laptop.post("/start", json!({ "name": "" })).await).await;
        let body = json!({ "code": started["code"], "approve": true, "page": page });
        done(alex.post("/device-requests/answer", body).await).await;
        for answer in answers().await {
            let reason = refused(answer, StatusCode::FORBIDDEN).await;
            assert!(
                reason.starts_with("Approve this device again"),
                "{page}: {reason}"
            );
        }
    }
    let may_turn_on = done(laptop.get("/new-sessions").await).await["mayTurnOn"].clone();
    assert_eq!(may_turn_on, true);
    let started = done(laptop.post("/start", json!({ "name": "" })).await).await;
    let code = started["code"].as_str().unwrap();
    assert_eq!(done(find(&alex, code).await).await["agreedTo"], 9);
    let body = json!({ "code": code, "approve": true, "page": 10 });
    done(alex.post("/device-requests/answer", body).await).await;
    for answer in answers().await {
        assert_ne!(answer.status(), StatusCode::FORBIDDEN, "{}", answer.url());
    }

    // That said nothing about the names of all repositories.
    let names = async || {
        let list = laptop.get("/git-connections/repositories").await;
        let of = json!({ "repository": "https://github.com/alex/shop" });
        [list, laptop.post("/git-connections/branches", of).await]
    };
    for page in [11, 12] {
        for answer in names().await {
            let reason = refused(answer, StatusCode::FORBIDDEN).await;
            assert!(
                reason.starts_with("Approve this device again to see your repositories"),
                "{reason}"
            );
        }
        let of = json!({ "repository": "https://github.com/alex/shop" });
        done(laptop.post("/git-connections/for", of).await).await;
        let started = done(laptop.post("/start", json!({ "name": "" })).await).await;
        let body = json!({ "code": started["code"], "approve": true, "page": page });
        done(alex.post("/device-requests/answer", body).await).await;
    }
    for answer in names().await {
        done(answer).await;
    }
}

/// Any program on a device can use its token, so it can't open more sandboxes to an account later.
#[tokio::test]
async fn a_device_only_says_once_whose_an_account_is() {
    let (database, server, alex) = set_up().await;
    let (_, riley) = invite(&server, &alex, "riley").await;
    let mut laptop = Device::start(&server, "laptop").await.device;
    let mut others = Device::start(&server, "Riley's laptop").await.device;
    laptop.token = sign_in_device(&alex, "laptop").await;
    others.token = sign_in_device(&riley, "Riley's laptop").await;
    let id = Uuid::new_v4();
    let add = format!(
        "INSERT INTO git_connections (id, owner_id, provider, kind, name, account, account_id, confirmed,
             personal, author_name, author_email)
         SELECT '{id}', id, 'github', 'gh', 'GitHub', 'alex-example', 1, false, false, 'Alex', 'a@swarm.test'
         FROM users WHERE username = 'alex'"
    );
    database.run(&add).await;
    let listed = done(laptop.get("/git-connections").await).await;
    let expected = json!([{ "id": id, "kind": "gh", "account": "alex-example", "signedIn": false,
        "confirmed": false, "usual": false }]);
    assert_eq!(listed, expected);
    assert_eq!(done(others.get("/git-connections").await).await, json!([]));

    let yes = format!("/git-connections/{id}/yes");
    let missing = StatusCode::NOT_FOUND;
    refused(
        others.post(&yes, json!({ "personal": true })).await,
        missing,
    )
    .await;
    done(laptop.post(&yes, json!({ "personal": false })).await).await;
    refused(
        laptop.post(&yes, json!({ "personal": true })).await,
        missing,
    )
    .await;
    let now = alex.json("/git-connections").await[0].clone();
    assert_eq!(now["confirmed"], true);
    assert_eq!(now["personal"], false);
    // What only the web page can do has no address here.
    for path in [
        format!("/git-connections/{id}/repositories"),
        format!("/git-connections/{id}/sandboxes/{id}"),
        format!("/git-connections/{id}/sign-in"),
    ] {
        refused(laptop.get(&path).await, missing).await;
    }
}
