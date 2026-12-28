//! Adding self-hosted model servers, and sharing their models.

mod support;

use ed25519_dalek::SigningKey;
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};
use support::{
    browser::{Browser, add, audit, done, invite, person, refused, set_up, set_up_with},
    models::{KEY, Kind, ModelServer, SETTING},
    worker::{FakeWorker, add_host, create_code},
};
use swarm_protocol::OLDEST_WORKER;

const LIST: &str = "/model-servers";

fn server(name: &str, address: &str) -> Value {
    json!({ "name": name, "address": address, "key": "", "mostRequests": 2 })
}

fn model(model: &str, name: &str, everyone: bool) -> Value {
    json!({
        "model": model, "name": name, "protocol": "chat-completions", "context": 65536,
        "longestAnswer": 8192, "tools": true, "pictures": false, "mostRequests": null,
        "everyone": everyone,
    })
}

/// The names of the models that someone may use.
async fn usable(browser: &Browser) -> Vec<String> {
    let models = browser.json("/shared-models").await;
    let models = models.as_array().unwrap().iter();
    models
        .map(|one| one["name"].as_str().unwrap().to_owned())
        .collect()
}

/// A path like `/people/…` as those who can get access are called.
fn holder(path: &str) -> String {
    let holder = path.replace("/people/", "person-");
    holder.replace("/groups/", "group-")
}

#[tokio::test]
async fn alex_sees_what_each_kind_of_server_has() {
    let vllm = ModelServer::start(Kind::Vllm, true).await;
    let ollama = ModelServer::start(Kind::Ollama, false).await;
    let llama = ModelServer::start(Kind::LlamaCpp, false).await;
    let moved = ModelServer::start(Kind::Moved, false).await;
    let other = ModelServer::start(Kind::Other, false).await;
    let all = [&vllm, &ollama, &llama, &moved, &other].map(|one| &*one.at);
    let (database, swarm, alex) = set_up_with(&[(SETTING, &all.join(","))]).await;

    let mut new = server("Tower", &format!("{}/v1", vllm.url()));
    new["key"] = KEY.into();
    let tower = add(&alex, LIST, new).await;
    // Nothing goes there before someone asks.
    assert!(vllm.asked().is_empty());
    let found = alex.json(&format!("{tower}/found")).await;
    let none = Value::Null;
    assert_eq!(
        found,
        json!({ "protocol": "chat-completions", "models": [
            { "model": "small", "context": 8192, "mostContext": none, "tools": none,
              "pictures": none, "runsAt": none },
        ]})
    );
    assert_eq!(vllm.asked(), ["GET /api/version", "GET /v1/models"]);

    let one = add(&alex, LIST, server("Ollama", &ollama.url())).await;
    let found = alex.json(&format!("{one}/found")).await;
    assert_eq!(
        found,
        json!({ "protocol": "ollama", "models": [
            { "model": "big:cloud", "context": none, "mostContext": none, "tools": none,
              "pictures": none, "runsAt": "https://ollama.com:443" },
            { "model": "qwen3:1.7b", "context": 16384, "mostContext": 40960, "tools": true,
              "pictures": false, "runsAt": none },
        ]})
    );
    let one = add(&alex, LIST, server("llama.cpp", &llama.url())).await;
    let found = alex.json(&format!("{one}/found")).await;
    assert_eq!(
        found,
        json!({ "protocol": "chat-completions", "models": [
            { "model": "tiny.gguf", "context": 4096, "mostContext": none, "tools": none,
              "pictures": true, "runsAt": none },
        ]})
    );

    let says = async |path: &str| {
        let answer = alex.get(&format!("{path}/found")).await;
        refused(answer, StatusCode::CONFLICT).await
    };
    let one = add(&alex, LIST, server("Printer", &other.url())).await;
    assert!(says(&one).await.contains("doesn't list its models"));
    let one = add(&alex, LIST, server("Moved", &moved.url())).await;
    assert!(says(&one).await.contains("points to another address"));
    assert_eq!(moved.asked().len(), 2, "it was followed");
    // Nobody listens there.
    let gone = ModelServer::start(Kind::Vllm, false).await.at;
    let one = add(&alex, LIST, server("Gone", &format!("http://{gone}"))).await;
    assert!(says(&one).await.contains("swarm server itself"));

    // A key only goes to the address that it was entered for.
    let mut change = server("Tower", &llama.url());
    change.as_object_mut().unwrap().remove("key");
    let answer = alex.patch(&tower, change.clone()).await;
    let reason = refused(answer, StatusCode::UNPROCESSABLE_ENTITY).await;
    assert!(reason.contains("Enter the key again"), "{reason}");
    change["address"] = vllm.url().into();
    change["name"] = "Big tower".into();
    done(alex.patch(&tower, change.clone()).await).await;
    alex.json(&format!("{tower}/found")).await;
    database
        .run("UPDATE model_servers SET address = address || 'elsewhere' WHERE name = 'Big tower'")
        .await;
    let answer = alex.get(&format!("{tower}/found")).await;
    refused(answer, StatusCode::SERVICE_UNAVAILABLE).await;
    for (key, reason) in [("wrong", "doesn't accept this key"), ("", "needs a key")] {
        change["key"] = key.into();
        done(alex.patch(&tower, change.clone()).await).await;
        assert!(says(&tower).await.contains(reason));
    }

    let list = alex.json(LIST).await.to_string();
    let entries = alex.json("/audit").await.to_string();
    let rows = "SELECT string_agg(s::text || coalesce(encode(api_key, 'escape'), ''), ' ')
        FROM model_servers s";
    let rows = database.text(rows).await;
    for text in [list, entries, rows, swarm.output()] {
        assert!(!text.contains("SECRET"), "{text}");
    }
    assert!(!swarm.output().contains(&vllm.at));
    let events = audit(&alex).await;
    let changes: Vec<_> = events
        .iter()
        .filter(|[_, label, ..]| label == "Changed a model server")
        .map(|[.., detail]| &**detail)
        .collect();
    let expected = [
        "Was Tower",
        "Has another address. Has a new key",
        "Has no key any more",
    ];
    assert_eq!(changes, expected);
}

#[tokio::test]
async fn some_places_are_out_of_reach() {
    let (_database, swarm, alex) = set_up().await;
    for (name, address, reason) in [
        ("The server", &*swarm.url, "swarm server itself"),
        ("By name", "http://localhost:11434", "swarm server itself"),
        ("Written oddly", "http://2130706433", "swarm server itself"),
        (
            "Cloud",
            "http://169.254.169.254",
            "can't be at that address",
        ),
        (
            "Everyone",
            "http://255.255.255.255",
            "can't be at that address",
        ),
        ("Internet", "http://1.1.1.1", "https://"),
    ] {
        let one = add(&alex, LIST, server(name, address)).await;
        let answer = alex.get(&format!("{one}/found")).await;
        let text = refused(answer, StatusCode::CONFLICT).await;
        assert!(text.contains(reason), "{name}: {text}");
    }
    // Whichever way a request to a model server took, it ends here.
    let request = alex.client.get(format!("{}/api/status", swarm.url));
    let answer = request.header("x-swarm-to-model-server", "1").send().await;
    let text = refused(answer.unwrap(), StatusCode::LOOP_DETECTED).await;
    assert!(text.contains("the swarm itself"));

    for (change, reason) in [
        (json!({ "address": "tower:80" }), "full address"),
        (json!({ "name": "" }), "Enter a name"),
        (json!({ "name": "CLOUD" }), "already a model server"),
        (json!({ "key": "two words" }), "Copy it again"),
        (json!({ "mostRequests": 0 }), "between 1 and 1000"),
    ] {
        let mut new = server("New", "http://tower");
        let more = change.as_object().unwrap().clone();
        new.as_object_mut().unwrap().extend(more);
        let answer = alex.post(LIST, new).await;
        let text = refused(answer, StatusCode::UNPROCESSABLE_ENTITY).await;
        assert!(text.contains(reason), "{change}: {text}");
    }
}

#[tokio::test]
async fn people_only_see_models_that_are_shared_with_them() {
    let (_database, swarm, alex) = set_up().await;
    let (riley_path, riley) = invite(&swarm, &alex, "riley").await;
    let tower = add(&alex, LIST, server("Tower", "http://tower:8000")).await;
    let models = format!("{tower}/models");
    let coder = add(&alex, &models, model("qwen:30b", "Coder", false)).await;
    // For whoever published it, although they are an administrator.
    assert_eq!(usable(&alex).await, ["Coder"]);
    assert!(usable(&riley).await.is_empty());
    let chat = add(&alex, &models, model("llama", "Chat", true)).await;
    assert_eq!(usable(&alex).await, ["Chat", "Coder"]);
    let seen = riley.json("/shared-models").await;
    let id = chat.rsplit('/').next().unwrap();
    // Nothing about its server, or what that calls it.
    assert_eq!(
        seen,
        json!([{
            "id": id, "name": "Chat", "protocol": "chat-completions", "context": 65536,
            "longestAnswer": 8192, "tools": true, "pictures": false,
        }])
    );

    // Directly, through a group, or both.
    let family = add(&alex, "/groups", json!({ "name": "Family" })).await;
    done(
        alex.put(&format!("{family}/members/{}", &riley_path[8..]))
            .await,
    )
    .await;
    let direct = format!("{coder}/access/{}", holder(&riley_path));
    let grouped = format!("{coder}/access/{}", holder(&family));
    done(alex.put(&direct).await).await;
    done(alex.put(&grouped).await).await;
    assert_eq!(usable(&riley).await, ["Chat", "Coder"]);
    done(alex.delete(&direct).await).await;
    assert_eq!(usable(&riley).await, ["Chat", "Coder"]);
    let access = &alex.json(&tower).await["models"][1]["access"];
    let me = holder(&person(&alex, "alex").await);
    assert_eq!(
        access,
        &json!([{ "holder": me, "name": "alex" }, { "holder": holder(&family), "name": "Family" }])
    );
    done(
        alex.delete(&format!("{family}/members/{}", &riley_path[8..]))
            .await,
    )
    .await;
    assert_eq!(usable(&riley).await, ["Chat"]);

    // Limits are for people, also for those who can't use it right now.
    let limits = format!("{coder}/limits/{}", holder(&riley_path));
    let set = |at_once: Value, per_minute: Value| {
        alex.send(
            Method::PUT,
            &limits,
            json!({ "atOnce": at_once, "perMinute": per_minute }),
        )
    };
    for (at_once, per_minute, reason) in [
        (Value::Null, Value::Null, "at least one"),
        (json!(0), Value::Null, "requests at once"),
        (Value::Null, json!(1001), "requests per minute"),
    ] {
        let text = refused(
            set(at_once, per_minute).await,
            StatusCode::UNPROCESSABLE_ENTITY,
        )
        .await;
        assert!(text.contains(reason), "{text}");
    }
    done(set(json!(2), json!(30)).await).await;
    done(set(json!(2), Value::Null).await).await;
    done(set(json!(2), Value::Null).await).await;
    let shown = || async { alex.json(&tower).await["models"][1]["limits"].clone() };
    let riley_limited = json!([{
        "holder": holder(&riley_path), "name": "riley", "atOnce": 2, "perMinute": null
    }]);
    assert_eq!(shown().await, riley_limited);
    let of_group = format!("{coder}/limits/{}", holder(&family));
    let one = json!({ "atOnce": 1, "perMinute": null });
    let refusal = alex.send(Method::PUT, &of_group, one.clone()).await;
    refused(refusal, StatusCode::NOT_FOUND).await;
    // Riley manages nothing here.
    assert!(
        !riley
            .send(Method::PUT, &limits, one)
            .await
            .status()
            .is_success()
    );
    done(alex.delete(&limits).await).await;
    assert_eq!(shown().await, json!([]));

    // Hiding a model keeps the rest of it.
    done(alex.delete(&format!("{chat}/published")).await).await;
    assert!(usable(&riley).await.is_empty());
    assert_eq!(usable(&alex).await, ["Coder"]);
    done(alex.put(&format!("{chat}/published")).await).await;
    assert_eq!(usable(&riley).await, ["Chat"]);
    done(alex.delete(&format!("{chat}/access/everyone")).await).await;
    assert!(usable(&riley).await.is_empty());
    done(alex.put(&format!("{chat}/access/everyone")).await).await;

    let mut change = model("ignored", "Talk", false);
    change["context"] = 1000.into();
    let refusal = alex.patch(&chat, change.clone()).await;
    let reason = refused(refusal, StatusCode::UNPROCESSABLE_ENTITY).await;
    assert!(reason.contains("has to fit"), "{reason}");
    change["longestAnswer"] = 500.into();
    done(alex.patch(&chat, change.clone()).await).await;
    done(alex.patch(&chat, change).await).await;
    assert_eq!(usable(&riley).await, ["Talk"]);
    assert_eq!(alex.json(&tower).await["models"][1]["model"], "llama");
    for (new, reason) in [
        (model("llama", "Again", true), "already in the list"),
        (
            model("other", "TALK", true),
            "This name isn't free. Choose another one.",
        ),
        (model(" ", "Empty", true), "what the server calls"),
    ] {
        let answer = alex.post(&models, new).await;
        let text = refused(answer, StatusCode::UNPROCESSABLE_ENTITY).await;
        assert!(text.contains(reason), "{text}");
    }

    done(alex.delete(&chat).await).await;
    assert!(usable(&riley).await.is_empty());
    done(alex.delete(&family).await).await;
    done(alex.delete(&tower).await).await;
    assert!(usable(&alex).await.is_empty());
    refused(alex.get(&tower).await, StatusCode::NOT_FOUND).await;

    let events = audit(&alex).await;
    let about = |[_, label, subject, detail]: &[String; 4]| {
        let models = ["model", "group"].iter().any(|word| label.contains(word));
        models.then(|| format!("{label}: {subject}. {detail}"))
    };
    let events: Vec<_> = events.iter().filter_map(about).collect();
    assert_eq!(
        events,
        [
            "Added a model server: Tower. ",
            "Published a model: Coder. ",
            "Published a model: Chat. For everyone",
            "Added a group: Family. ",
            "Added someone to a group: riley. Group Family",
            "Gave access to a model: riley. Model Coder",
            "Gave access to a model: Group Family. Model Coder",
            "Removed access to a model: riley. Model Coder",
            "Removed someone from a group: riley. Group Family",
            "Changed someone's limits for a model: riley. Model Coder: 2 at once, 30 per minute",
            "Changed someone's limits for a model: riley. Model Coder: 2 at once",
            "Changed someone's limits for a model: riley. Model Coder: none",
            "Stopped sharing a model: Chat. ",
            "Published a model: Chat. ",
            "Removed access to a model: Everyone. Model Chat",
            "Gave access to a model: Everyone. Model Chat",
            "Changed a shared model: Talk. Was Chat",
            "Removed a shared model: Talk. ",
            "Removed a group: Family. Models: Coder",
            "Removed a model server: Tower. Models: Coder",
        ]
    );
}

#[tokio::test]
async fn riley_adds_model_servers_once_alex_allows_it() {
    let (_database, swarm, alex) = set_up().await;
    let (riley_path, riley) = invite(&swarm, &alex, "riley").await;
    let tower = add(&alex, LIST, server("Tower", "http://tower:8000")).await;
    let hidden = add(
        &alex,
        &format!("{tower}/models"),
        model("a", "Alex's", false),
    )
    .await;
    let forbidden = StatusCode::FORBIDDEN;
    for path in [LIST, "/model-audiences", &tower] {
        refused(riley.get(path).await, forbidden).await;
    }
    refused(
        riley.post(LIST, server("Mine", "http://mine")).await,
        forbidden,
    )
    .await;
    assert_eq!(riley.json("/status").await["user"]["mayAddModels"], false);
    assert_eq!(alex.json("/status").await["user"]["mayAddModels"], true);
    // Only administrators can give it.
    let allow = json!({ "mayAddModels": true });
    refused(riley.patch(&riley_path, allow.clone()).await, forbidden).await;

    done(alex.patch(&riley_path, allow).await).await;
    assert_eq!(alex.json(&riley_path).await["mayAddModels"], true);
    assert_eq!(alex.json(&riley_path).await["administrator"], false);
    assert_eq!(riley.json("/status").await["user"]["mayAddModels"], true);
    // The same name is free for them, and they learn nothing about Alex's.
    let mine = add(&riley, LIST, server("Tower", "http://mine")).await;
    assert_eq!(riley.json(LIST).await.as_array().unwrap().len(), 1);
    let missing = StatusCode::NOT_FOUND;
    refused(riley.get(&tower).await, missing).await;
    refused(riley.get(&format!("{tower}/found")).await, missing).await;
    refused(
        riley.patch(&tower, server("Taken", "http://mine")).await,
        missing,
    )
    .await;
    refused(riley.delete(&tower).await, missing).await;
    let theirs = format!("{tower}/models");
    refused(riley.post(&theirs, model("b", "B", true)).await, missing).await;
    let myself = format!("access/{}", holder(&riley_path));
    refused(riley.put(&format!("{hidden}/{myself}")).await, missing).await;
    refused(riley.delete(&format!("{hidden}/published")).await, missing).await;
    // Nor through a server of their own.
    let id = hidden.rsplit('/').next().unwrap();
    refused(
        riley.put(&format!("{mine}/models/{id}/{myself}")).await,
        missing,
    )
    .await;
    refused(riley.delete(&format!("{mine}/models/{id}")).await, missing).await;

    let audiences = riley.json("/model-audiences").await;
    let names = audiences.as_array().unwrap().iter();
    let names: Vec<_> = names.map(|one| one["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["alex", "riley"]);
    let models = format!("{mine}/models");
    let theirs = add(&riley, &models, model("mine", "Riley's", false)).await;
    assert!(!usable(&alex).await.contains(&"Riley's".into()));
    let with_alex = holder(&person(&alex, "alex").await);
    done(riley.put(&format!("{theirs}/access/{with_alex}")).await).await;
    assert_eq!(usable(&alex).await, ["Alex's", "Riley's"]);

    // Without the right, it stays and Alex manages it.
    done(
        alex.patch(&riley_path, json!({ "mayAddModels": false }))
            .await,
    )
    .await;
    refused(riley.get(&mine).await, forbidden).await;
    refused(riley.delete(&mine).await, forbidden).await;
    assert_eq!(usable(&riley).await, ["Riley's"]);
    assert_eq!(alex.json(&mine).await["owner"], "riley");
    done(alex.delete(&riley_path).await).await;
    assert_eq!(alex.json(&mine).await["owner"], Value::Null);
    assert_eq!(usable(&alex).await, ["Alex's", "Riley's"]);
    done(alex.delete(&mine).await).await;
    assert_eq!(usable(&alex).await, ["Alex's"]);

    let events = audit(&alex).await;
    let has = |label: &str, detail: &str| {
        let fits = |one: &&[String; 4]| one[1] == label && one[2] == "riley" && one[3] == detail;
        events.iter().filter(fits).count()
    };
    assert_eq!(has("Let someone add model servers", ""), 1);
    assert_eq!(has("Stopped someone from adding model servers", ""), 1);
    let stays = "Model servers, which stay: Tower";
    assert_eq!(has("Removed a person", stays), 1);
}

#[tokio::test]
async fn only_administrators_choose_what_a_host_reaches() {
    let (_database, swarm, alex) = set_up().await;
    let (path, riley) = invite(&swarm, &alex, "riley").await;
    let host = add_host(&alex, "Attic").await;
    let list = format!("{host}/model-addresses");
    let from = |address: &str| {
        let mut new = server("Tower", address);
        new["hostId"] = host.replace("/hosts/", "").into();
        new
    };
    let refuses = async |by: &Browser, new: Value, reason: &str| {
        let answer = by.post(LIST, new).await;
        let text = refused(answer, StatusCode::UNPROCESSABLE_ENTITY).await;
        assert!(text.contains(reason), "{text}");
    };
    assert_eq!(alex.json(&list).await, json!([]));
    refuses(&alex, from("127.0.0.1:8000"), "Choose one of the addresses").await;
    for wrong in ["127.0.0.1", "192.168.1.0/24", "169.254.169.254:80"] {
        let answer = alex.post(&list, json!({ "address": wrong })).await;
        assert_eq!(answer.status(), StatusCode::UNPROCESSABLE_ENTITY, "{wrong}");
    }
    let address = json!({ "address": "127.0.0.1:8000" });
    done(alex.post(&list, address.clone()).await).await;

    // Without the right, people don't even learn that there are any.
    assert_eq!(
        riley.get("/model-hosts").await.status(),
        StatusCode::FORBIDDEN
    );
    done(alex.patch(&path, json!({ "mayAddModels": true })).await).await;
    let hosts = riley.json("/model-hosts").await;
    let known = json!([{
        "id": host.replace("/hosts/", ""), "name": "Attic", "addresses": ["http://127.0.0.1:8000/"],
    }]);
    assert_eq!(hosts, known);
    assert_eq!(riley.get(&list).await.status(), StatusCode::FORBIDDEN);
    let answer = riley.post(&list, address).await;
    assert_eq!(answer.status(), StatusCode::FORBIDDEN);
    refuses(
        &riley,
        from("127.0.0.1:8001"),
        "Choose one of the addresses",
    )
    .await;
    let tower = add(&riley, LIST, from("127.0.0.1:8000")).await;

    // A saved key never goes to the same address from elsewhere.
    let mut new = from("127.0.0.1:8000");
    new["key"] = KEY.into();
    done(riley.patch(&tower, new).await).await;
    let mut moved = server("Tower", "http://127.0.0.1:8000");
    moved.as_object_mut().unwrap().remove("key");
    let text = refused(
        riley.patch(&tower, moved).await,
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
    assert!(text.contains("Enter the key again"), "{text}");

    // Its worker can't do that.
    let code = create_code(&alex, &host).await;
    let mut worker = FakeWorker::connect(&swarm).await;
    let mut hello = worker.hello(&SigningKey::from_bytes(&[1; 32]), &code);
    hello.protocol_version = OLDEST_WORKER;
    assert_eq!(worker.introduce(hello).await, Ok(()));
    let mut new = from("127.0.0.1:8000");
    new["name"] = "Another".into();
    refuses(&riley, new, "needs an update first").await;
    let found = riley.get(&format!("{tower}/found")).await;
    let text = refused(found, StatusCode::CONFLICT).await;
    assert!(text.contains("needs an update first"), "{text}");
}
