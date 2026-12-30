//! OpenCode Mobile on people's phones. A stand-in for the container starts a stock OpenCode or writes
//! down what would reach one, and this plays the app, whose requests are known from its source.

mod support;

#[path = "phones/files.rs"]
mod files;
#[path = "phones/notifications.rs"]
mod notifications;
#[path = "phones/own_port.rs"]
mod own_port;
#[path = "phones/routes.rs"]
mod routes;

use std::{collections::BTreeSet, time::Duration};

use base64::{Engine, prelude::BASE64_STANDARD};
use reqwest::{Client, Method, Response, StatusCode};
use serde_json::{Value, json};
use support::{
    PATIENCE, Server, TestDatabase,
    browser::{
        Browser, PASSWORD, add_machine, audit, done, invite, person, refused, set_access, set_up,
        set_up_with, sign_in_device,
    },
    keeper::{Keeper, OpenCode, PASSWORD as INNER, VERSION, about},
    phone::{Phone, code},
    worker::add_host,
};
use swarm_phones::{Ask, Why};
use tokio::{
    io::AsyncReadExt,
    time::{Instant, sleep, timeout},
};
use uuid::Uuid;

/// A swarm with the container for phones, and two people who may use the same machines.
struct Swarm {
    database: TestDatabase,
    server: Server,
    keeper: Keeper,
    alex: Browser,
    riley: Browser,
}

const MACHINES: [&str; 2] = ["Linux containers", "Windows VMs"];

impl Swarm {
    async fn new() -> Self {
        let keeper = Keeper::start();
        let socket = keeper.socket();
        let (database, server, alex) = set_up_with(&[("SWARM_PHONES", &socket)]).await;
        let (riley_path, riley) = invite(&server, &alex, "riley").await;
        let host = add_host(&alex, "Tower").await;
        for (name, system) in MACHINES.into_iter().zip(["linux", "windows"]) {
            let machine = add_machine(&alex, &host, name, system).await;
            set_access(&alex, &machine, &riley_path, true).await;
            set_access(&alex, &machine, &person(&alex, "alex").await, true).await;
        }
        Self {
            database,
            server,
            keeper,
            alex,
            riley,
        }
    }

    async fn id_of(&self, name: &str) -> Uuid {
        let path = person(&self.alex, name).await;
        path.rsplit('/').next().unwrap().parse().unwrap()
    }

    /// With a stock OpenCode that has these sessions of the person, on their first machine.
    async fn open_code_of(&self, name: &str, titles: &[&str]) -> OpenCode {
        let id = self.id_of(name).await;
        let open_code = self.keeper.start_open_code(id, &MACHINES).await;
        let folder = self.keeper.folder(id, MACHINES[0]);
        for (n, title) in titles.iter().enumerate() {
            let session = format!("ses_{name}{n:020}");
            open_code.import(&session, &folder, title, None).await;
        }
        open_code
    }
}

async fn answer(by: &Browser, code: &Value, yes: bool, name: &str) -> Response {
    let body = json!({ "id": code["id"], "yes": yes, "name": name });
    by.post("/phones/code/answer", body).await
}

async fn wait_until_asked(by: &Browser) {
    let asks = |shown: &Value| shown["state"] == "asking";
    by.wait_for("/phones/code", asks).await;
}

#[tokio::test]
async fn a_phone_gets_in_with_a_code_once_its_person_agrees() {
    let swarm = Swarm::new().await;
    let (alex, server) = (&swarm.alex, &swarm.server);
    assert!(alex.json("/phones/code").await.is_null());
    let made = code(alex, false).await;
    // The app would still call it that once Riley uses it on the same phone.
    assert_eq!(made["name"], "Swarm");
    // The app refuses an address with a path.
    assert_eq!(made["urls"], json!(["http://localhost:8080"]));
    assert_eq!(alex.json("/phones/code").await["state"], "unused");

    // A browser that opens the link, or something that shows what is behind it, uses nothing up.
    let link = format!(
        "{}/auth/connect/{}",
        server.url,
        made["code"].as_str().unwrap()
    );
    let page = Client::new().get(&link).header("accept", "text/html,*/*");
    let page = page.send().await.unwrap();
    assert_eq!(page.headers()["content-type"], "text/html");
    assert_eq!(alex.json("/phones/code").await["state"], "unused");

    let phone = Phone::new(server);
    let asks = tokio::spawn({
        let (phone, made) = (phone.clone(), made.clone());
        async move { phone.connect(&made).await }
    });
    wait_until_asked(alex).await;
    // Neither someone else nor another browser of Alex can say so.
    let gone = StatusCode::CONFLICT;
    let nobodys = json!({ "id": Uuid::new_v4() });
    let mut told = Vec::new();
    for code in [&made, &nobodys] {
        let answer = answer(&swarm.riley, code, true, "").await;
        assert_eq!(answer.status(), gone);
        told.push(answer.text().await.unwrap());
    }
    assert_eq!(
        told[0], told[1],
        "this tells Riley that Alex has such a code"
    );
    let other = Browser::new(server, "Alex's other browser");
    done(other.sign_in("alex", PASSWORD).await).await;
    refused(answer(&other, &made, true, "").await, gone).await;
    assert!(other.json("/phones/code").await.is_null());
    // Nobody else gets in with the code meanwhile.
    assert_eq!(
        phone.connect(&made).await.status(),
        StatusCode::UNAUTHORIZED
    );
    done(answer(alex, &made, true, "Alex's \u{202e}iPhone").await).await;
    let given = done(asks.await.unwrap()).await;
    let token = given["token"].as_str().unwrap();
    // The app takes only one like this for that of a paired phone.
    let (digits, rest) = token.split_once('.').unwrap();
    assert!(digits.len() >= 10 && digits.bytes().all(|c| c.is_ascii_digit()));
    assert!(rest.len() >= 20, "{rest}");

    assert_eq!(alex.json("/phones/code").await["state"], "used");
    refused(answer(alex, &made, true, "").await, gone).await;
    assert_eq!(
        phone.connect(&made).await.status(),
        StatusCode::UNAUTHORIZED
    );
    let sign_ins = alex.json("/sign-ins").await;
    let phones = sign_ins.as_array().unwrap().iter();
    let phones: Vec<_> = phones.filter(|one| one["phone"] == true).collect();
    assert_eq!(phones.len(), 1);
    assert_eq!(phones[0]["device"], "Alex's iPhone");
    let noted = audit(alex).await;
    assert_eq!(noted.last().unwrap()[..2], ["alex", "Added a phone"]);
    let phone = Phone {
        token: token.to_owned(),
        ..phone
    };
    assert_eq!(phone.status().await, StatusCode::OK);
}

#[tokio::test]
async fn a_phone_that_nobody_agrees_to_stays_out() {
    let swarm = Swarm::new().await;
    let phone = Phone::new(&swarm.server);
    let ask = |code: &Value| {
        let (phone, code) = (phone.clone(), code.clone());
        tokio::spawn(async move { phone.connect(&code).await.status() })
    };
    let made = code(&swarm.alex, false).await;
    let asks = ask(&made);
    wait_until_asked(&swarm.alex).await;
    done(answer(&swarm.alex, &made, false, "").await).await;
    assert_eq!(asks.await.unwrap(), StatusCode::UNAUTHORIZED);

    // A new code ends the last one, also if a phone waits with it.
    let made = code(&swarm.alex, false).await;
    let asks = ask(&made);
    wait_until_asked(&swarm.alex).await;
    let newer = code(&swarm.alex, false).await;
    assert_eq!(asks.await.unwrap(), StatusCode::UNAUTHORIZED);

    // The app itself gives up after 15 seconds, and nobody may get in after that.
    let start = Instant::now();
    let asks = ask(&newer);
    assert_eq!(asks.await.unwrap(), StatusCode::UNAUTHORIZED);
    assert!((11..15).contains(&start.elapsed().as_secs()));
    let late = answer(&swarm.alex, &newer, true, "").await;
    refused(late, StatusCode::CONFLICT).await;

    // The browser that shows it signs out while the code still works.
    let made = code(&swarm.alex, true).await;
    done(swarm.alex.post("/sign-out", Value::Null).await).await;
    assert_eq!(ask(&made).await.unwrap(), StatusCode::UNAUTHORIZED);
    let phones = "sign_ins WHERE phone";
    assert_eq!(swarm.database.count(phones).await, "0");
}

#[tokio::test]
async fn a_code_lets_one_phone_in_also_if_four_come_at_once() {
    let swarm = Swarm::new().await;
    let made = code(&swarm.alex, true).await;
    let phone = Phone::new(&swarm.server);
    let all = [0; 4].map(|_| phone.connect(&made));
    let all = futures_util::future::join_all(all).await;
    let in_ = all.iter().filter(|one| one.status() == StatusCode::OK);
    assert_eq!(in_.count(), 1);
    assert_eq!(swarm.database.count("sign_ins WHERE phone").await, "1");
}

/// Nobody notices anything of phones unless the installation has the container.
#[tokio::test]
async fn without_the_container_there_are_no_phones() {
    let (_database, server, alex) = set_up().await;
    assert_eq!(alex.json("/status").await.get("phones"), None);
    let wanted = json!({ "onThisPhone": true });
    let missing = alex.post("/phones/code", wanted).await;
    refused(missing, StatusCode::NOT_FOUND).await;
    let mut phone = Phone::new(&server);
    phone.token = "9999999999.aaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into();
    // As if it had sent nothing.
    assert_eq!(phone.status().await, StatusCode::NOT_FOUND);
    let machines = phone.get("/api/machines").await;
    refused(machines, StatusCode::UNAUTHORIZED).await;

    let swarm = Swarm::new().await;
    assert_eq!(swarm.alex.json("/status").await["phones"], true);
}

#[tokio::test]
async fn an_access_only_works_for_what_it_was_given_to() {
    let swarm = Swarm::new().await;
    let phone = Phone::added(&swarm.server, &swarm.alex).await;
    let laptop = sign_in_device(&swarm.alex, "laptop").await;
    let client = Client::new();
    let ask = async |path: &str, token: &str| {
        let request = client.get(format!("{}{path}", swarm.server.url));
        request.bearer_auth(token).send().await.unwrap().status()
    };
    let device = "/api/device/machines";
    assert_eq!(ask(device, &laptop).await, StatusCode::OK);
    assert_eq!(ask(device, &phone.token).await, StatusCode::UNAUTHORIZED);
    let cookie = format!("sign-in={}", phone.token);
    let request = client.get(format!("{}/api/machines", swarm.server.url));
    let answer = request.header("cookie", cookie).send().await.unwrap();
    assert_eq!(answer.status(), StatusCode::UNAUTHORIZED);

    // With another one, or a cookie, a phone's request has nobody.
    let mut other = phone.clone();
    for token in [laptop.as_str(), "", "x", INNER] {
        other.token = token.into();
        assert_eq!(other.status().await, StatusCode::UNAUTHORIZED, "{token}");
    }
    let request = swarm
        .alex
        .client
        .get(format!("{}/api/machines", swarm.server.url));
    let answer = request.basic_auth("opencode", Some("x")).send().await;
    assert_eq!(answer.unwrap().status(), StatusCode::UNAUTHORIZED);
    // And what a phone may use has nothing of the server itself.
    for path in ["/api/machines", "/api/sign-ins", device, "/", "/live-not"] {
        let answer = phone.get(path).await;
        assert_eq!(answer.status(), StatusCode::NOT_FOUND, "{path}");
    }
    assert_eq!(swarm.keeper.heard().len(), 0);
}

/// Asks for every route that OpenCode has, and looks at what would reach it.
#[tokio::test]
async fn every_route_of_open_code_is_let_through_or_refused_by_name() {
    let swarm = Swarm::new().await;
    let alex = swarm.id_of("alex").await;
    let open_code = swarm.keeper.start_open_code(alex, &MACHINES).await;
    let described = open_code.get("/openapi.json").await.unwrap();
    assert_eq!(
        open_code.get("/api/info").await.unwrap()["version"],
        VERSION
    );
    let mut there = BTreeSet::new();
    for (path, methods) in described["paths"].as_object().unwrap() {
        // Names of IDs say nothing.
        let mut plain = String::new();
        for (n, part) in path.split('{').enumerate() {
            let rest = part.split_once('}').map(|(_, rest)| rest);
            plain += &rest.map_or(part.to_owned(), |rest| format!("{{}}{rest}"));
            assert!(n == 0 || rest.is_some(), "{path}");
        }
        for method in methods.as_object().unwrap().keys() {
            there.insert(format!("{} {plain}", method.to_uppercase()));
        }
    }
    let refused = routes::REFUSED.iter().flat_map(|(_, all)| all.iter());
    let own = routes::ANSWERED_HERE;
    let all = routes::LET_THROUGH.iter().chain(own).chain(refused);
    let mut decided = BTreeSet::new();
    for one in all {
        assert!(decided.insert((*one).to_owned()), "{one} is there twice");
    }
    let new: Vec<_> = there.difference(&decided).collect();
    let gone: Vec<_> = decided.difference(&there).collect();
    assert_eq!(
        (new, gone),
        (vec![], vec![]),
        "decide about these in routes.rs"
    );
    drop(open_code);

    // From here on, someone who only writes down what arrives.
    swarm.keeper.answer("/api/project", json!([]));
    let riley = swarm.id_of("riley").await;
    let phone = Phone::added(&swarm.server, &swarm.riley).await;
    let folder = swarm.keeper.folder(riley, MACHINES[0]);
    let place = json!({ "directory": folder });
    let bodies = [
        ("POST /api/session", json!({ "location": place })),
        ("PATCH /api/session/{}", json!({ "title": "Fish" })),
        ("POST /api/session/{}/prompt", json!({ "text": "Hi" })),
        ("POST /api/session/{}/agent", json!({ "agent": "x" })),
        ("POST /api/session/{}/view", json!({ "idle": 1 })),
    ];
    for one in there {
        let (method, path) = one.split_once(' ').unwrap();
        let path = path.replace("{}", "ses_1").replace('*', "etc/hosts");
        let body = bodies.iter().find(|(route, _)| *route == one);
        let body = body.map_or(json!({}), |(_, body)| body.clone());
        let method: Method = method.parse().unwrap();
        let answer = phone.send(method, &path, &body).await;
        let heard = swarm.keeper.heard();
        if routes::LET_THROUGH.contains(&&*one) {
            assert!(answer.status().is_success(), "{one}: {}", answer.status());
            assert_eq!(heard.len(), 1, "{one}");
            assert!(heard.iter().all(|(whose, _)| *whose == riley));
            continue;
        }
        assert_eq!(heard, [], "{one}");
        if own.contains(&&*one) {
            // Some of these have nothing in them here.
            let known = [200, 204, 400].contains(&answer.status().as_u16());
            assert!(known, "{one}: {}", answer.status());
        } else {
            // With a code that nobody has, instead of "not found".
            let connects = one == "GET /auth/connect/{}";
            let status = if connects { 401 } else { 404 };
            assert_eq!(answer.status().as_u16(), status, "{one}");
        }
    }
}

#[tokio::test]
async fn only_what_the_server_knows_reaches_open_code() {
    let swarm = Swarm::new().await;
    let riley = swarm.id_of("riley").await;
    let phone = Phone::added(&swarm.server, &swarm.riley).await;
    let own = swarm.keeper.folder(riley, MACHINES[1]);
    let alexs = swarm.keeper.folder(swarm.id_of("alex").await, MACHINES[0]);
    let agents = async |folder: &str| {
        let request = phone.request(Method::GET, &format!("/api/agent{}", about(folder)));
        let request = request.header("cookie", "a=b").header("x-more", "c");
        request.send().await.unwrap()
    };
    let answer = agents(&own).await;
    assert_eq!(answer.status(), StatusCode::OK);
    // Nothing of what OpenCode says about itself, and nothing that a browser would act on.
    let headers = answer.headers();
    assert_eq!(headers["content-type"], "application/json");
    assert_eq!(headers["x-content-type-options"], "nosniff");
    assert!(
        headers["content-security-policy"]
            .to_str()
            .unwrap()
            .starts_with("sandbox;")
    );
    for name in ["set-cookie", "access-control-allow-origin"] {
        assert!(!headers.contains_key(name), "{name}");
    }
    let [(whose, request)] = &swarm.keeper.heard()[..] else {
        panic!("not exactly one request");
    };
    assert_eq!(*whose, riley);
    let request = request.to_lowercase();
    assert!(!request.contains("cookie") && !request.contains("x-more"));
    // It gets the password that only the server knows, and not the phone's token.
    assert!(request.contains("authorization: basic ") && !request.contains("9999999999"));

    let nowhere = format!("{own}/..");
    let below = format!("{own}/src");
    for folder in ["/", "/etc", "", "..", &alexs, &nowhere, &below] {
        let status = agents(folder).await.status();
        assert_eq!(status, StatusCode::BAD_REQUEST, "{folder}");
        let new = json!({ "location": { "directory": folder } });
        let answer = phone.send(Method::POST, "/api/session", &new).await;
        assert_eq!(answer.status(), StatusCode::BAD_REQUEST, "{folder}");
    }
    let file = json!({ "text": "Look", "files": [{ "uri": "file:///etc/hosts" }] });
    let answer = phone.send(Method::POST, "/api/session/ses_1/prompt", &file);
    assert_eq!(answer.await.status(), StatusCode::BAD_REQUEST);
    let given = phone.get("/api/session?auth_token=x").await;
    assert_eq!(given.status(), StatusCode::BAD_REQUEST);
    assert_eq!(swarm.keeper.heard(), []);
}

#[tokio::test]
async fn two_people_at_the_same_moment_each_see_their_own_sessions() {
    let swarm = Swarm::new().await;
    let _alexs = swarm.open_code_of("alex", &["Fish", "Bread"]).await;
    let _rileys = swarm.open_code_of("riley", &["Boats"]).await;
    let (alex, riley) = tokio::join!(
        Phone::added(&swarm.server, &swarm.alex),
        Phone::added(&swarm.server, &swarm.riley),
    );
    // Newest first, as they were put there.
    assert_eq!(alex.titles().await, ["Bread", "Fish"]);
    assert_eq!(riley.titles().await, ["Boats"]);
    let info = riley.json("/api/info").await;
    assert_eq!(
        (&info["version"], &info["hostname"]),
        (&json!(VERSION), &json!("Swarm (riley)"))
    );
    let messages = "/api/session/ses_alex00000000000000000000/message";
    let read = alex.json(messages).await;
    assert_eq!(read["data"][0]["text"], "Fish, please.");
    // The session has the same ID for Riley's phone, and isn't there.
    assert_eq!(riley.get(messages).await.status(), StatusCode::NOT_FOUND);
    // Only machines, and not the global one that OpenCode always has.
    let projects = alex.json("/api/project").await;
    let id = swarm.id_of("alex").await;
    let all = projects.as_array().unwrap().iter();
    let all: Vec<_> = all.map(|one| one["canonical"].as_str().unwrap()).collect();
    assert_eq!(all, [swarm.keeper.folder(id, MACHINES[0])]);
}

/// These are the requests that the app's source makes, field by field.
#[tokio::test]
async fn open_code_understands_what_is_left_of_the_apps_requests() {
    let swarm = Swarm::new().await;
    let id = swarm.id_of("alex").await;
    let open_code = swarm.open_code_of("alex", &["Fish"]).await;
    let phone = Phone::added(&swarm.server, &swarm.alex).await;
    let said = async |method: Method, path: &str, body: Value| -> Value {
        let answer = phone.send(method, path, &body).await;
        let (status, text) = (answer.status(), answer.text().await.unwrap());
        assert!(status.is_success(), "{path} {body}: {status} {text}");
        serde_json::from_str(&text).unwrap_or_default()
    };

    // A lost answer has the app send it again, and that makes no second session.
    let folder = swarm.keeper.folder(id, MACHINES[1]);
    let new = json!({ "id": "ses_fromphone000000000000001", "location": { "directory": folder } });
    for _ in 0..2 {
        let made = said(Method::POST, "/api/session", new.clone()).await;
        assert_eq!(made["data"]["id"], new["id"]);
        assert_eq!(made["data"]["location"]["directory"], folder.as_str());
    }
    let all = open_code.get("/api/session").await.unwrap();
    assert_eq!(all["data"].as_array().unwrap().len(), 2);
    let session = "/api/session/ses_fromphone000000000000001";

    // With a picture, and with what the app would like to remember about it.
    let picture = b"not really a picture";
    let uri = format!("data:image/png;base64,{}", BASE64_STANDARD.encode(picture));
    let prompt = json!({
        "id": "msg_fromphone000000000000001", "text": "What is this?", "delivery": "steer",
        "files": [{ "uri": uri, "name": "fish.png" }],
        "metadata": { "displayText": "What is this?", "comments": [],
            "notification": { "callbackURL": "https://relay.example/v2/notify/x" } },
    });
    let path = format!("{session}/prompt");
    for _ in 0..2 {
        let sent = said(Method::POST, &path, prompt.clone()).await;
        assert_eq!(sent["data"]["id"], prompt["id"]);
        assert!(!sent.to_string().contains("relay.example"), "{sent}");
    }
    let next =
        json!({ "id": "msg_fromphone000000000000002", "text": "And now?", "delivery": "queue" });
    said(Method::POST, &path, next).await;

    for change in [json!({ "title": "Fishing" }), json!({ "archived": true })] {
        said(Method::PATCH, session, change).await;
    }
    let changed = open_code.get(session).await.unwrap();
    assert_eq!(changed["data"]["title"], "Fishing");
    assert!(changed["data"]["time"]["archived"].is_number(), "{changed}");
    said(
        Method::POST,
        &format!("{session}/view"),
        json!({ "idle": 1 }),
    )
    .await;
    let stopped = phone.request(Method::POST, &format!("{session}/interrupt?resume=true"));
    // The app needs this field, or it says that stopping failed.
    let stopped = done(stopped.send().await.unwrap()).await;
    assert!(stopped["interrupted"].is_boolean(), "{stopped}");

    // A question as our plugin asks it, once answered and once put away.
    let form = json!({ "title": "The remote agent asks", "fields": [
        { "key": "answer", "type": "string", "title": "Which one?" },
        { "key": "all", "type": "multiselect", "options": [{ "value": "a", "label": "A" }] },
        { "key": "sure", "type": "boolean" },
    ] });
    let forms = format!("{session}/form");
    let mut asked = Vec::new();
    for _ in 0..2 {
        let made = open_code.post(&forms, &form).await;
        asked.push(format!("{forms}/{}", made["data"]["id"].as_str().unwrap()));
    }
    let shown = phone.json(&forms).await;
    assert_eq!(shown["data"].as_array().unwrap().len(), 2);
    let answer = json!({ "answer": "The blue one", "all": ["a"], "sure": true });
    let reply = json!({ "answer": answer });
    said(Method::POST, &format!("{}/reply", asked[0]), reply).await;
    let state = phone.json(&asked[0]).await["data"]["state"].take();
    assert_eq!(state, json!({ "status": "answered", "answer": answer }));
    let away = phone.request(Method::DELETE, &format!("{}?message=Not%20now", asked[1]));
    assert!(away.send().await.unwrap().status().is_success());
    let state = phone.json(&asked[1]).await["data"]["state"].take();
    assert_eq!(
        state,
        json!({ "status": "cancelled", "message": "Not now" })
    );
}

/// OpenCode copied them just now, and would say that all of them are from then.
#[tokio::test]
async fn sessions_have_the_time_when_they_were_used() {
    let swarm = Swarm::new().await;
    let phone = Phone::added(&swarm.server, &swarm.riley).await;
    let (own, alexs) = (Uuid::new_v4(), Uuid::new_v4());
    for (id, owner) in [(own, "riley"), (alexs, "alex")] {
        let sql = format!(
            "INSERT INTO sessions (id, owner_id, machine_name, model, active_at)
             VALUES ('{id}', '{}', 'Old machine', 'm', '2026-01-02T03:04:05Z')",
            swarm.id_of(owner).await
        );
        swarm.database.run(&sql).await;
    }
    let session = |remote: Value| {
        json!({ "id": "ses_1", "time": { "created": 1, "updated": 7 },
            "metadata": { "swarm": { "remote": remote } } })
    };
    let all = [json!(own), json!(alexs), json!("x"), Value::Null].map(session);
    swarm
        .keeper
        .answer("/api/session", json!({ "data": all, "cursor": {} }));
    let one = json!({ "data": session(json!(own)) });
    swarm.keeper.answer("/api/session/ses_1", one);
    let listed = phone.json("/api/session").await;
    let times = listed["data"].as_array().unwrap().iter();
    let times: Vec<_> = times.map(|one| one["time"]["updated"].as_i64()).collect();
    let used = 1_767_323_045_000;
    assert_eq!(times, [Some(used), Some(7), Some(7), Some(7)]);
    assert!(listed["cursor"].is_object());
    let one = phone.json("/api/session/ses_1").await;
    assert_eq!(one["data"]["time"]["updated"], used);

    // A machine that Riley can't use any more still has the folder of that session.
    let riley = swarm.id_of("riley").await;
    let folder = swarm.keeper.folder(riley, "Old machine");
    let answer = phone.get(&format!("/api/agent{}", about(&folder))).await;
    assert_eq!(answer.status(), StatusCode::OK);
}

#[tokio::test]
async fn signing_out_a_phone_ends_all_of_it_at_once() {
    let swarm = Swarm::new().await;
    let id = swarm.id_of("alex").await;
    let first = Phone::added(&swarm.server, &swarm.alex).await;
    let second = Phone::added(&swarm.server, &swarm.alex).await;
    let mut one = first.get("/api/event").await;
    let mut two = second.get("/api/event").await;
    assert_eq!(one.chunk().await.unwrap().unwrap(), "data: {}\n\n");
    assert_eq!(two.chunk().await.unwrap().unwrap(), "data: {}\n\n");
    let mut plugin = swarm.keeper.plugin(id).await;
    // This one waits until an agent is done, which never happens here.
    let waits = "/api/experimental/session/ses_1/wait";
    swarm.keeper.hold(waits);
    let waiting = tokio::spawn(first.request(Method::POST, waits).send());
    swarm.keeper.wait_until_held().await;

    // The list has the last one first.
    let phones = async || {
        let all = swarm.alex.json("/sign-ins").await;
        let all = all.as_array().unwrap().iter();
        let all = all.filter(|one| one["phone"] == true);
        let mut all: Vec<_> = all.cloned().collect();
        all.sort_by_key(|one| one["createdAt"].as_str().unwrap().to_owned());
        all
    };
    let sign_out = async |phone: &Value| {
        let path = format!("/sign-ins/{}", phone["id"].as_str().unwrap());
        done(swarm.alex.delete(&path).await).await;
    };
    let all = phones().await;
    let start = Instant::now();
    sign_out(&all[0]).await;
    let ended = timeout(PATIENCE, one.chunk()).await.unwrap();
    assert!(
        ended.is_err(),
        "it looks as if there was nothing more to say"
    );
    let waited = timeout(PATIENCE, waiting).await.unwrap().unwrap();
    // Nothing of its answer was there yet, so it can still say why.
    assert_eq!(waited.unwrap().status(), StatusCode::UNAUTHORIZED);
    assert!(start.elapsed() < Duration::from_secs(2));
    assert_eq!(first.status().await, StatusCode::UNAUTHORIZED);

    // The other phone goes on, and so does the plugin for it.
    assert!(timeout(Duration::from_secs(1), two.chunk()).await.is_err());
    assert_eq!(second.status().await, StatusCode::OK);
    let (status, _) = swarm.keeper.ask_server(id, "GET", "/sessions").await;
    assert_eq!(status, 200);
    let mut byte = [0];
    let open = timeout(Duration::from_millis(200), plugin.read(&mut byte));
    assert!(open.await.is_err());

    sign_out(&all[1]).await;
    assert!(timeout(PATIENCE, two.chunk()).await.unwrap().is_err());
    let closed = timeout(PATIENCE, plugin.read(&mut byte)).await.unwrap();
    assert!(matches!(closed, Ok(0) | Err(_)));
    let (status, _) = swarm.keeper.ask_server(id, "GET", "/sessions").await;
    // The connection ends, and the request is refused by itself too. Either can be first.
    assert!(
        [0, 401].contains(&status),
        "{status}, but nobody has a phone"
    );
}

#[tokio::test]
async fn removing_a_person_ends_all_their_phones_at_once() {
    let swarm = Swarm::new().await;
    let (alex, riley) = (swarm.id_of("alex").await, swarm.id_of("riley").await);
    let phones = [
        Phone::added(&swarm.server, &swarm.riley).await,
        Phone::added(&swarm.server, &swarm.riley).await,
    ];
    let others = Phone::added(&swarm.server, &swarm.alex).await;
    let mut events = Vec::new();
    for phone in phones.iter().chain([&others]) {
        let mut one = phone.get("/api/event").await;
        assert_eq!(one.chunk().await.unwrap().unwrap(), "data: {}\n\n");
        events.push(one);
    }
    let mut of_alex = events.pop().unwrap();
    let mut plugin = swarm.keeper.plugin(riley).await;
    // One more phone is about to get in.
    let made = code(&swarm.riley, false).await;
    let late = tokio::spawn({
        let (phone, made) = (Phone::new(&swarm.server), made.clone());
        async move { phone.connect(&made).await.status() }
    });
    wait_until_asked(&swarm.riley).await;
    swarm.keeper.heard();

    let start = Instant::now();
    let path = person(&swarm.alex, "riley").await;
    done(swarm.alex.delete(&path).await).await;
    for mut one in events {
        assert!(timeout(PATIENCE, one.chunk()).await.unwrap().is_err());
    }
    let closed = timeout(PATIENCE, plugin.read(&mut [0])).await.unwrap();
    assert!(matches!(closed, Ok(0) | Err(_)));
    assert!(start.elapsed() < Duration::from_secs(2));
    for phone in &phones {
        assert_eq!(phone.status().await, StatusCode::UNAUTHORIZED);
    }
    let answer = answer(&swarm.riley, &made, true, "").await;
    refused(answer, StatusCode::UNAUTHORIZED).await;
    assert_eq!(late.await.unwrap(), StatusCode::UNAUTHORIZED);
    let (status, _) = swarm.keeper.ask_server(riley, "GET", "/sessions").await;
    assert!([0, 401].contains(&status), "{status}, but Riley is gone");
    assert_eq!(
        swarm.keeper.heard(),
        [],
        "something still got to Riley's OpenCode"
    );

    // Alex's goes on.
    assert!(
        timeout(Duration::from_millis(500), of_alex.chunk())
            .await
            .is_err()
    );
    assert_eq!(others.status().await, StatusCode::OK);
    let (status, _) = swarm.keeper.ask_server(alex, "GET", "/sessions").await;
    assert_eq!(status, 200);
}

/// A code that needs no answer is worth nothing either once its person is gone.
#[tokio::test]
async fn a_code_ends_with_its_person() {
    let swarm = Swarm::new().await;
    let made = code(&swarm.riley, true).await;
    let path = person(&swarm.alex, "riley").await;
    done(swarm.alex.delete(&path).await).await;
    let status = Phone::new(&swarm.server).connect(&made).await.status();
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(swarm.database.count("sign_ins WHERE phone").await, "0");
}

/// The plugin there needs no token, so this is all that it can do.
#[tokio::test]
async fn the_plugin_only_gets_what_sessions_need() {
    let swarm = Swarm::new().await;
    let riley = swarm.id_of("riley").await;
    let _phone = Phone::added(&swarm.server, &swarm.riley).await;
    let ask = async |method: &str, path: &str| swarm.keeper.ask_server(riley, method, path).await;
    for path in ["/machines", "/sessions", "/ai-connections", "/questions"] {
        let (status, answer) = ask("GET", path).await;
        assert_eq!(status, 200, "{path}");
        assert!(answer.to_lowercase().contains("swarm-device-version: "));
    }
    // It has no other way to know that, and names web pages for what the app can't do.
    let (_, answer) = ask("GET", "/address").await;
    assert!(answer.contains(r#"{"address":"http"#), "{answer}");
    // One of these OpenCodes can't use up what the server has for everyone.
    let mut open = Vec::new();
    for _ in 0..64 {
        open.push(swarm.keeper.plugin(riley).await);
    }
    let (status, _) = ask("GET", "/machines").await;
    assert_eq!(status, 0);
    drop(open);
    let again = async {
        while ask("GET", "/machines").await.0 != 200 {
            sleep(Duration::from_millis(50)).await;
        }
    };
    timeout(PATIENCE, again).await.unwrap();
    let (_, machines) = ask("GET", "/machines").await;
    assert!(MACHINES.iter().all(|name| machines.contains(name)));
    // The app can't show what this means, so nothing starts, whatever else is wrong with it.
    let id = Uuid::new_v4();
    let session = json!({
        "machineId": id, "aiConnectionId": id, "model": "m", "text": "Hi", "promptId": id, "withoutAsking": true,
    });
    let keeper = &swarm.keeper;
    let (status, answer) = keeper
        .send_server(riley, "POST", "/sessions", &session)
        .await;
    assert_eq!(status, 422);
    assert!(answer.contains("Choose this on the web page"), "{answer}");
    assert_eq!(swarm.database.count("sessions").await, "0");
    for (method, path) in [
        ("POST", "/ai-connections".to_owned()),
        ("POST", "/start".to_owned()),
        ("POST", "/token".to_owned()),
        ("POST", "/sign-out".to_owned()),
        ("GET", "/chatgpt-plans".to_owned()),
        ("GET", "/claude-plans".to_owned()),
        ("GET", "/delegations".to_owned()),
        ("POST", "/delegations".to_owned()),
        ("GET", "/shared-tools".to_owned()),
        ("GET", "/shared-models".to_owned()),
        ("POST", "/shared-models/v1/messages".to_owned()),
        ("POST", format!("/sessions/{id}/clone")),
        ("POST", format!("/sessions/{id}/changes")),
        // The app has no way to turn it off again.
        ("POST", format!("/sessions/{id}/without-asking")),
        ("GET", "/new-sessions".to_owned()),
        ("POST", "/new-sessions".to_owned()),
        ("GET", format!("/sandboxes/{id}/ports")),
        ("GET", "/../sign-ins".to_owned()),
    ] {
        let (status, _) = ask(method, &path).await;
        assert_eq!(status, 404, "{method} {path}");
    }
}

#[tokio::test]
async fn a_phone_hears_when_it_has_to_wait() {
    let swarm = Swarm::new().await;
    let phone = Phone::added(&swarm.server, &swarm.alex).await;
    for why in [Why::Full, Why::Broken, Why::Version] {
        swarm.keeper.refuse(Some(why));
        let answer = phone.get("/api/session").await;
        assert_eq!(answer.status(), StatusCode::SERVICE_UNAVAILABLE);
        // The app then tries again by itself.
        assert_eq!(answer.headers()["retry-after"], "30");
        let said = answer.json::<Value>().await.unwrap();
        let full = said["message"].as_str().unwrap().contains("no room");
        assert_eq!(full, why == Why::Full);
        // The page says so too, and only to them.
        let waits = if full { "full" } else { "away" };
        assert_eq!(swarm.alex.json("/phones").await["waits"], waits);
        assert_eq!(swarm.riley.json("/phones").await["waits"], Value::Null);
    }
    swarm.keeper.refuse(None);
    assert_eq!(phone.status().await, StatusCode::OK);
    assert_eq!(swarm.alex.json("/phones").await["waits"], Value::Null);

    // While a restored server is closed, nobody is told that their phone was signed out.
    let close = "UPDATE installation SET closed_for_backup = now()";
    swarm.database.run(close).await;
    let answer = phone.get("/api/session").await;
    assert_eq!(answer.status(), StatusCode::SERVICE_UNAVAILABLE);
    let made = json!({ "code": "x" });
    let answer = phone.connect(&made).await;
    assert_eq!(answer.status(), StatusCode::SERVICE_UNAVAILABLE);
    let open = "UPDATE installation SET closed_for_backup = NULL";
    swarm.database.run(open).await;
    assert_eq!(phone.status().await, StatusCode::OK);
}

/// Nothing of a person stays in the container for longer than they have a phone.
#[tokio::test]
async fn the_container_forgets_everyone_without_a_phone() {
    let mut swarm = Swarm::new().await;
    let keeper = swarm.keeper.clone();
    let (alex, riley) = (swarm.id_of("alex").await, swarm.id_of("riley").await);
    let nobody = Ask::Keep { people: vec![] };
    let only = |person: Uuid| Ask::Keep {
        people: vec![person],
    };
    // It may have something of someone who left while the server was away.
    assert_eq!(keeper.cleared().await, nobody);

    for by in [&swarm.alex, &swarm.alex, &swarm.riley] {
        let phone = Phone::added(&swarm.server, by).await;
        assert_eq!(phone.status().await, StatusCode::OK);
    }
    let sign_out = async |by: &Browser| {
        let all = by.json("/sign-ins").await;
        let mut phones = all.as_array().unwrap().iter();
        let phone = phones.find(|one| one["phone"] == true).unwrap();
        let path = format!("/sign-ins/{}", phone["id"].as_str().unwrap());
        done(by.delete(&path).await).await;
    };
    // The other phone still uses it.
    sign_out(&swarm.alex).await;
    sleep(Duration::from_millis(500)).await;
    assert!(!keeper.is_told_more());
    sign_out(&swarm.alex).await;
    assert_eq!(keeper.cleared().await, Ask::Forget { person: alex });

    // If it can't, it is told again until it did.
    let late = Phone::added(&swarm.server, &swarm.alex).await;
    keeper.delete_nothing(true);
    let path = person(&swarm.alex, "riley").await;
    done(swarm.alex.delete(&path).await).await;
    assert_eq!(keeper.cleared().await, Ask::Forget { person: riley });
    assert_eq!(keeper.cleared().await, only(alex));
    keeper.delete_nothing(false);
    assert_eq!(keeper.cleared().await, only(alex));
    sleep(Duration::from_secs(6)).await;
    assert!(!keeper.is_told_more());

    // Also if the phone did nothing since the server started.
    let settings = [("SWARM_PHONES".into(), keeper.socket())];
    swarm.server.process.kill().await.unwrap();
    swarm.server.start_again(&swarm.database, &settings).await;
    assert_eq!(keeper.cleared().await, only(alex));
    sign_out(&swarm.alex).await;
    assert_eq!(keeper.cleared().await, Ask::Forget { person: alex });
    assert_eq!(late.status().await, StatusCode::UNAUTHORIZED);

    // One that nobody used for too long counts as none.
    Phone::added(&swarm.server, &swarm.alex).await;
    let unused = "UPDATE sign_ins SET last_used_at = now() - interval '31 days' WHERE phone";
    swarm.database.run(unused).await;
    swarm.server.process.kill().await.unwrap();
    swarm.server.start_again(&swarm.database, &settings).await;
    assert_eq!(keeper.cleared().await, nobody);
}

/// The container is believed no more than anyone else, and its passwords are in no log.
#[tokio::test]
async fn odd_answers_of_the_container_lead_nowhere() {
    let swarm = Swarm::new().await;
    let phone = Phone::added(&swarm.server, &swarm.alex).await;
    let opened = |more: &str| {
        format!(r#"{{"answer":"opened","password":"{INNER}","machines":"/people/1"{more}}}"#)
    };
    let up = opened("").replace("/people/1", "/people/..");
    let endless = format!(
        "{}{}",
        opened("").trim_end_matches('}'),
        " ".repeat(1 << 20)
    );
    for odd in [
        "\n".to_owned(),
        "[]\n".to_owned(),
        format!("{}\n", opened(r#","more":1"#)),
        format!("{up}\n"),
        format!(r#"{{"answer":"{INNER}"}}{}"#, "\n"),
        format!(
            r#"{{"answer":"about","openCode":"<b>{INNER}","most":1,"running":[]}}{}"#,
            "\n"
        ),
        endless,
    ] {
        swarm.keeper.be_odd(&odd);
        for path in ["/api/session", "/api/info"] {
            let start = Instant::now();
            let answer = phone.get(path).await;
            assert_eq!(
                answer.status(),
                StatusCode::SERVICE_UNAVAILABLE,
                "{odd:.80}"
            );
            assert!(!answer.text().await.unwrap().contains(INNER));
            assert!(start.elapsed() < Duration::from_secs(5), "{odd:.80}");
        }
    }
    // One that stops in the middle of a line.
    swarm.keeper.be_odd(r#"{"answer":"#);
    let answer = phone.get("/api/info").await;
    assert_eq!(answer.status(), StatusCode::SERVICE_UNAVAILABLE);
    let log = swarm.server.log();
    assert!(log.contains("the container for phones"), "{log}");
    assert!(!log.contains(INNER), "{log}");
    let noted = format!("{:?}", audit(&swarm.alex).await);
    assert!(!noted.contains(INNER));
    // Everything else goes on.
    assert_eq!(swarm.alex.json("/status").await["phones"], true);
}

/// Only the server's log says what was wrong, without what the answer had in it.
#[tokio::test]
async fn an_answer_of_another_form_ends_only_that_request() {
    let swarm = Swarm::new().await;
    let phone = Phone::added(&swarm.server, &swarm.alex).await;
    for (path, odd) in [
        ("/api/session", json!([])),
        ("/api/session", json!("data")),
        ("/api/session", json!({})),
        ("/api/session", json!({ "data": { "id": INNER } })),
        ("/api/session/ses_1", json!([])),
        ("/api/session/ses_1", json!(null)),
        ("/api/project", json!({ "data": [] })),
    ] {
        swarm.keeper.answer(path, odd.clone());
        let answer = phone.get(path).await;
        let status = answer.status();
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{path} {odd}");
    }
    let log = swarm.server.log();
    assert!(!log.contains("panicked") && !log.contains(INNER), "{log}");
}
