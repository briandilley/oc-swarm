//! Phones with everything real: the server, a host with its agents, and the container with an OpenCode for
//! each person. Only the app and the AI service are ours. Needs `./crates/phones/build`.

use reqwest::Method;

use super::{support::phone::Phone, *};

#[allow(dead_code, reason = "the container's own tests use the rest")]
#[path = "../../../phones/tests/support/mod.rs"]
mod container;
use container::{IMAGE as PHONES, Phones};

/// The same list that `tests/phones.rs` compares with what OpenCode has.
#[allow(dead_code, reason = "only the routes that are let through count here")]
#[path = "../phones/routes.rs"]
mod routes;

/// One of two people who do the same things at the same moment.
struct Someone {
    name: &'static str,
    browser: Browser,
    phone: Phone,
    connection: String,
}

const LIST: &str = "/api/session?parentID=null&archived=false&order=desc&limit=50";

/// The remote session that one on a phone stands for.
fn remote(session: &Value) -> Option<&str> {
    session["metadata"]["swarm"]["remote"].as_str()
}

fn all(list: &Value) -> &[Value] {
    list["data"].as_array().map_or(&[], Vec::as_slice)
}

/// How often something is in there, such as a prompt that must not arrive twice.
fn count(value: &Value, text: &str) -> usize {
    value.to_string().matches(text).count()
}

impl Someone {
    async fn new(place: &Place, name: &'static str, browser: &Browser, connection: &str) -> Self {
        Self {
            name,
            browser: browser.clone(),
            phone: Phone::added(&place.home.server, browser).await,
            connection: connection.into(),
        }
    }

    /// Starts one on the web page, and returns its ID once the agent is done.
    async fn on_the_web(&self, place: &Place, prompt: &str) -> String {
        let mut new = place.new_session(prompt);
        new["aiConnectionId"] = self.connection.as_str().into();
        let added = done(self.browser.post("/sessions", new).await).await;
        let id = added["id"].as_str().unwrap();
        let session = format!("/sessions/{id}");
        let is_done = |entries: &[Value]| !of(entries, "ended").is_empty();
        until_by(place, &self.browser, &session, 0, is_done).await;
        id.into()
    }

    /// Waits until the phone lists exactly these remote sessions, and returns the paths that it has for them.
    async fn lists(&self, sessions: &[&String]) -> Vec<String> {
        let mut wanted: Vec<_> = sessions.iter().map(|one| Some(one.as_str())).collect();
        wanted.sort();
        let is_right = |list: &Value| {
            let mut found: Vec<_> = all(list).iter().map(remote).collect();
            found.sort();
            found == wanted
        };
        let list = self.phone.wait_for(LIST, is_right).await;
        let path = |id: &&String| {
            let mut found = all(&list).iter();
            let found = found.find(|one| remote(one) == Some(id.as_str())).unwrap();
            format!("/api/session/{}", found["id"].as_str().unwrap())
        };
        sessions.iter().map(path).collect()
    }

    /// Waits until a session on the phone says this.
    async fn reads(&self, session: &str, text: &str) -> Value {
        let path = format!("{session}/message?order=asc&limit=100");
        let said = |messages: &Value| messages.to_string().contains(text);
        self.phone.wait_for(&path, said).await
    }

    /// Waits until the agent asks something there, and returns the form for it.
    async fn is_asked(&self, session: &str) -> Value {
        let forms = format!("{session}/form");
        let late = Instant::now() + Duration::from_secs(60);
        loop {
            if let Some(form) = all(&self.phone.json(&forms).await).first() {
                return form.clone();
            }
            if Instant::now() > late {
                let messages = self.phone.json(&format!("{session}/message")).await;
                panic!("no question, only {messages}");
            }
            sleep(Duration::from_millis(100)).await;
        }
    }

    async fn prompts(&self, session: &str, id: &str, text: &str) {
        let prompt = json!({ "id": format!("msg_{id:0>26}"), "text": text, "delivery": "steer" });
        let path = format!("{session}/prompt");
        done(self.phone.send(Method::POST, &path, &prompt).await).await;
    }

    /// Goes on with a session on the phone, and checks that the agent heard it once and answered.
    async fn goes_on(&self, place: &Place, session: &str, web: &str, word: &str) {
        let answer = format!("{word}-for-{}", self.name);
        // The answer isn't in the prompt as one word.
        let (start, end) = answer.split_at(3);
        self.prompts(
            session,
            &answer.replace('-', ""),
            &format!("say: {start}|{end}"),
        )
        .await;
        self.reads(session, &answer).await;
        let path = format!("/sessions/{web}");
        let answered = |all: &[Value]| json!(all).to_string().contains(&answer);
        let entries = until_by(place, &self.browser, &path, 0, answered).await;
        let prompt = format!("say: {start}|{end}");
        assert_eq!(count(&json!(entries), &prompt), 1);
    }
}

/// Both may use the same machine, each with an AI connection of their own.
async fn two_people(phones: &Phones) -> (Place, Someone, Someone) {
    let socket = phones.socket().display().to_string();
    let place = Place::with_both("", &[], &[("SWARM_PHONES", &socket)]).await;
    let alex = &place.home.alex;
    let machine = &place.home.settings;
    set_access(alex, machine, &person(alex, "alex").await, true).await;
    let own = json!({
        "name": "Alex's", "provider": "compatible", "address": "https://model.test/v1", "key": OTHER_KEY
    });
    let own = done(alex.post("/ai-connections", own).await).await;
    let change =
        "UPDATE ai_connections SET address = 'http://model.test/v1' WHERE address IS NOT NULL";
    place.home.database.run(change).await;
    // New sessions on a phone need the person's own sandbox there.
    for browser in [alex, &place.home.riley] {
        let path = format!("{}/set-up", place.home.machine);
        done(browser.post(&path, Value::Null).await).await;
    }
    let own = own["id"].as_str().unwrap();
    let alex = Someone::new(&place, "alex", alex, own).await;
    let riley = Someone::new(&place, "riley", &place.home.riley, &place.connection).await;
    (place, alex, riley)
}

#[tokio::test]
async fn two_people_use_their_sessions_from_their_phones() {
    let phones = Phones::start_alone(PHONES, &[]).await;
    let (mut place, alex, riley) = two_people(&phones).await;

    // Both have one before they open the app for the first time, and do that at the same moment.
    let (of_alex, of_riley) = tokio::join!(
        alex.on_the_web(&place, "say: Only|Alex"),
        riley.on_the_web(&place, "say: Only|Riley"),
    );
    let (first, second) = (&[&of_alex], &[&of_riley]);
    let (alexs, rileys) = tokio::join!(alex.lists(first), riley.lists(second));
    let (alexs, rileys) = (&alexs[0], &rileys[0]);
    let (one, other) = tokio::join!(
        alex.reads(alexs, "OnlyAlex"),
        riley.reads(rileys, "OnlyRiley")
    );
    assert_eq!((count(&one, "Riley"), count(&other, "Alex")), (0, 0));

    // Neither gets at the other's, also by its ID.
    for (someone, session) in [(&alex, rileys), (&riley, alexs)] {
        for path in ["", "/message", "/form", "/inbox"] {
            let status = someone
                .phone
                .get(&format!("{session}{path}"))
                .await
                .status();
            assert_eq!(status, StatusCode::NOT_FOUND, "{} {path}", someone.name);
        }
        let prompt = json!({ "id": format!("msg_{}", "0".repeat(26)), "text": "say: Mine" });
        let path = format!("{session}/prompt");
        let refused = someone.phone.send(Method::POST, &path, &prompt).await;
        assert_eq!(refused.status(), StatusCode::NOT_FOUND);
    }

    // One from the web page shows up by itself, and an app that is open hears of it.
    let mut events = riley.phone.get("/api/event").await;
    let heard = tokio::spawn(async move {
        let mut heard = String::new();
        while let Ok(Some(part)) = events.chunk().await {
            heard.push_str(&String::from_utf8_lossy(&part));
            if heard.contains("session.created") {
                break;
            }
        }
        heard
    });
    let later = riley.on_the_web(&place, "say: Started|later").await;
    let found = riley.lists(&[&of_riley, &later]).await;
    riley.reads(&found[1], "Startedlater").await;
    let heard = timeout(Duration::from_secs(20), heard).await;
    let heard = heard.expect("the open app hears nothing of it").unwrap();
    let id = found[1].rsplit('/').next().unwrap();
    assert!(heard.contains(id), "{heard}");
    alex.lists(first).await;

    // Both go on at the same moment.
    tokio::join!(
        alex.goes_on(&place, alexs, &of_alex, "first"),
        riley.goes_on(&place, rileys, &of_riley, "first"),
    );

    // A new one on the machine, whose agent asks before it runs a command.
    let projects = riley.phone.json("/api/project").await;
    let folder = projects[0]["canonical"].as_str().unwrap();
    assert!(folder.ends_with("/Linux containers"), "{projects}");
    let new =
        json!({ "id": "ses_00000000000000000000000001", "location": { "directory": folder } });
    done(riley.phone.send(Method::POST, "/api/session", &new).await).await;
    let session = "/api/session/ses_00000000000000000000000001";
    riley
        .prompts(
            session,
            "new",
            "shell: echo from-$((6 * 7))-phones\nsay: All|done",
        )
        .await;
    let forms = format!("{session}/form");
    let form = riley.is_asked(session).await;
    assert!(form.to_string().contains("echo from-$((6 * 7))-phones"));
    let reply = format!("{forms}/{}/reply", form["id"].as_str().unwrap());
    let allowed = json!({ "answer": { "answer": "once" } });
    done(riley.phone.send(Method::POST, &reply, &allowed).await).await;
    let messages = riley.reads(session, "Alldone").await;
    assert_eq!(count(&messages, "from-42-phones"), 1, "{messages}");
    // It is the same one on the web page, and there only once.
    let on_web = riley.browser.json("/sessions").await;
    let on_web = on_web.as_array().unwrap();
    assert_eq!(on_web.len(), 3, "{on_web:?}");
    let known = [&of_riley, &later].map(String::as_str);
    let new = on_web.iter().filter_map(|one| one["id"].as_str());
    let new = new.filter(|id| !known.contains(id)).collect::<Vec<_>>()[0].to_owned();
    let before = riley.lists(&[&of_riley, &later, &new]).await;
    assert_eq!(before[2], session);

    // Neither has to do anything after a restart of the server.
    let of_both = [&of_riley, &later, &new];
    place.home.restart_server().await;
    let again = tokio::join!(alex.lists(first), riley.lists(&of_both));
    assert_eq!((&again.0[0], &again.1), (alexs, &before));
    tokio::join!(
        alex.goes_on(&place, alexs, &of_alex, "second"),
        riley.goes_on(&place, rileys, &of_riley, "second"),
    );

    // The same after one of the container. What happened meanwhile is there too.
    let (_, meanwhile) = tokio::join!(phones.restart(), alex.on_the_web(&place, "say: While|away"));
    let more = [&of_alex, &meanwhile];
    let again = tokio::join!(alex.lists(&more), riley.lists(&of_both));
    assert_eq!((&again.0[0], &again.1), (alexs, &before));
    alex.reads(&again.0[1], "Whileaway").await;
    tokio::join!(
        alex.goes_on(&place, alexs, &of_alex, "third"),
        riley.goes_on(&place, session, &new, "third"),
    );
    let messages = riley.reads(rileys, "second-for-riley").await;
    for once in ["OnlyRiley", "first-for-riley", "second-for-riley"] {
        assert_eq!(count(&messages, once), 1, "{once}: {messages}");
    }
}

/// Whoever knows every ID of someone else still gets nothing with them, on any route.
#[tokio::test]
async fn no_route_leads_to_what_someone_else_has() {
    let phones = Phones::start_alone(PHONES, &[]).await;
    let (place, alex, riley) = two_people(&phones).await;
    let asks = "shell: echo Rileys-command\nsay: Rileys-end";
    let (of_alex, _) = tokio::join!(
        alex.on_the_web(&place, "say: Only|Alex"),
        riley.on_the_web(&place, "say: Rileys-words"),
    );
    alex.lists(&[&of_alex]).await;
    let list = riley
        .phone
        .wait_for(LIST, |list| !all(list).is_empty())
        .await;
    let known = all(&list)[0]["id"].as_str().unwrap().to_owned();
    let session = format!("/api/session/{known}");
    riley.prompts(&session, "asks", asks).await;
    let form = riley.is_asked(&session).await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let messages = riley.reads(&session, "Rileys-words").await;
    let message = all(&messages)[0]["id"].as_str().unwrap().to_owned();
    let folder = async |someone: &Someone| {
        let projects = someone.phone.json("/api/project").await;
        projects[0]["canonical"].as_str().unwrap().to_owned()
    };
    let (own, others) = (folder(&alex).await, folder(&riley).await);
    assert_ne!(own, others);

    let mut tried = 0;
    for route in routes::LET_THROUGH {
        let (method, path) = route.split_once(' ').unwrap();
        let method: Method = method.parse().unwrap();
        let body = match path.rsplit('/').next().unwrap() {
            "prompt" => json!({ "id": format!("msg_{:0>26}", "x"), "text": "say: Alex was here" }),
            "agent" => json!({ "agent": "Linux containers" }),
            "model" if method == Method::POST => {
                json!({ "model": { "id": "x/test-model", "providerID": "swarm" } })
            }
            "view" => json!({ "idle": 1 }),
            "reply" if path.contains("/form/") => json!({ "answer": { "answer": "once" } }),
            "reply" => json!({ "decision": "once" }),
            _ => json!({ "title": "Alex was here" }),
        };
        if path.starts_with("/api/session/{}") {
            let part = if path.contains("/form/") {
                &form
            } else {
                &message
            };
            let path = path.replacen("{}", &known, 1).replace("{}", part);
            let answer = alex.phone.send(method, &path, &body).await;
            let (status, said) = (answer.status(), answer.text().await.unwrap());
            assert_eq!(status, StatusCode::NOT_FOUND, "{route}: {said}");
            assert!(!said.contains("Rileys"), "{route}: {said}");
            tried += 1;
        } else if method == Method::GET && !path.contains("{}") && path != "/api/event" {
            let answer = alex.phone.get(path).await;
            let (status, said) = (answer.status(), answer.text().await.unwrap());
            assert_eq!(status, StatusCode::OK, "{route}: {said}");
            for of_riley in ["Rileys", &known, &form, &others, &place.connection] {
                assert!(!said.contains(of_riley), "{route}: {said}");
            }
            // Not every route takes a folder, and none takes Riley's.
            let there = others.replace(' ', "%20");
            let there = format!("{path}?location%5Bdirectory%5D={there}");
            let status = alex.phone.get(&there).await.status();
            assert_eq!(status, StatusCode::BAD_REQUEST, "{route}");
            tried += 1;
        }
    }
    // The others are the events, one new session and pictures.
    assert_eq!(tried, routes::LET_THROUGH.len() - 3);
    let new =
        json!({ "id": "ses_00000000000000000000000002", "location": { "directory": others } });
    let new = alex.phone.send(Method::POST, "/api/session", &new).await;
    assert_eq!(new.status(), StatusCode::BAD_REQUEST);
    // With an ID that Riley's OpenCode has already, Alex gets one of their own.
    let same = json!({ "id": known, "location": { "directory": own } });
    let same = done(alex.phone.send(Method::POST, "/api/session", &same).await).await;
    assert_eq!(same["data"]["location"]["directory"], own.as_str());
    let of_same = alex.phone.json(&format!("{session}/message")).await;
    assert_eq!(all(&of_same), [] as [Value; 0]);

    // Riley's agent still waits for Riley, and nothing else changed.
    let forms = riley.phone.json(&format!("{session}/form")).await;
    assert_eq!(all(&forms)[0]["id"], form.as_str());
    let messages = riley.phone.json(&format!("{session}/message")).await;
    let now = riley.phone.json(&session).await;
    for changed in [&messages, &now] {
        assert_eq!(count(changed, "Alex was here"), 0, "{changed}");
    }
}

#[tokio::test]
async fn nothing_of_a_person_stays_after_their_last_phone() {
    let phones = Phones::start_alone(PHONES, &[]).await;
    let (place, alex, riley) = two_people(&phones).await;
    let second = Phone::added(&place.home.server, &riley.browser).await;
    let (of_alex, of_riley) = tokio::join!(
        alex.on_the_web(&place, "say: Only|Alex"),
        riley.on_the_web(&place, "say: Only|Riley"),
    );
    tokio::join!(async { alex.lists(&[&of_alex]).await }, async {
        riley.lists(&[&of_riley]).await
    });
    // Such as /people/20001 of /people/20001/home/data/oc-swarm/sessions/Linux containers.
    let folder = async |someone: &Someone| {
        let projects = someone.phone.json("/api/project").await;
        let folder = projects[0]["canonical"].as_str().unwrap();
        folder.split_once("/home/").unwrap().0.to_owned()
    };
    let (alexs, rileys) = (folder(&alex).await, folder(&riley).await);
    assert!(phones.has(&alexs).await && phones.has(&rileys).await);

    // Signed out one after the other.
    let sign_out = async || {
        let all = riley.browser.json("/sign-ins").await;
        let mut all = all.as_array().unwrap().iter();
        let phone = all.find(|one| one["phone"] == true).unwrap();
        let path = format!("/sign-ins/{}", phone["id"].as_str().unwrap());
        done(riley.browser.delete(&path).await).await;
    };
    sign_out().await;
    let still = [riley.phone.status().await, second.status().await];
    let left = still.iter().filter(|one| **one == StatusCode::OK).count();
    assert_eq!(left, 1, "{still:?}");
    assert_eq!(phones.running().await.len(), 2);
    sign_out().await;
    let gone = async |folder: &str| {
        while phones.has(folder).await {
            sleep(Duration::from_millis(100)).await;
        }
    };
    let quick = Duration::from_secs(10);
    timeout(quick, gone(&rileys))
        .await
        .expect("it is still there");
    assert_eq!(phones.running().await.len(), 1);
    for phone in [&riley.phone, &second] {
        assert_eq!(phone.status().await, StatusCode::UNAUTHORIZED);
    }

    // Riley adds one again, and has the same sessions, because the container only had copies.
    let riley = Someone::new(&place, "riley", &riley.browser, &riley.connection).await;
    riley.lists(&[&of_riley]).await;
    let rileys = folder(&riley).await;

    // Alex removes Riley, and goes on.
    let person = person(&alex.browser, "riley").await;
    done(alex.browser.delete(&person).await).await;
    timeout(quick, gone(&rileys))
        .await
        .expect("it is still there");
    assert_eq!(riley.phone.status().await, StatusCode::UNAUTHORIZED);
    assert_eq!(phones.running().await.len(), 1);
    let own = alex.lists(&[&of_alex]).await;
    alex.goes_on(&place, &own[0], &of_alex, "still").await;
}

#[tokio::test]
async fn a_phone_gets_in_once_someone_else_is_done() {
    let phones = Phones::start_alone(PHONES, &["SWARM_PHONES_MOST=1"]).await;
    let (_place, alex, riley) = two_people(&phones).await;
    let mut events = alex.phone.get("/api/event").await;
    assert!(events.chunk().await.unwrap().is_some());
    let full = riley.phone.get(LIST).await;
    assert_eq!(full.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(full.headers()["retry-after"], "30");
    assert_eq!(riley.browser.json("/phones").await["waits"], "full");
    // Alex notices nothing of it.
    assert_eq!(alex.browser.json("/phones").await["waits"], Value::Null);
    assert_eq!(alex.phone.status().await, StatusCode::OK);

    // As when Alex leaves the app.
    drop(events);
    riley.lists(&[]).await;
    assert_eq!(riley.browser.json("/phones").await["waits"], Value::Null);
    assert_eq!(phones.running().await.len(), 1);
}
