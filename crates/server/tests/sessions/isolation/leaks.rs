//! What shows without access: in lists, numbers, errors, the audit log and the logs of programs.

use super::*;
use routes::{MODEL_ADDERS, OWN};

/// Everything that one person can read without an ID of someone's.
async fn readable(place: &Place, by: &Work, except: &[&str]) -> Vec<(String, String)> {
    let home = &place.home;
    let shared = |name: &str| match name {
        "host" => id(&home.host).to_owned(),
        "settings" => id(&home.settings).to_owned(),
        _ => panic!("no {name}"),
    };
    let mut all = Vec::new();
    let own = [OWN, MODEL_ADDERS].into_iter().flatten();
    let of_administrators = [
        "GET /api/all-bots",
        "GET /api/audit",
        "GET /api/groups",
        "GET /api/hosts",
        "GET /api/hosts/{host}",
        "GET /api/hosts/{host}/machines/{settings}",
        "GET /api/people",
        "GET /api/people/usage?days=30",
    ];
    for route in own.chain(&of_administrators) {
        // One isn't for reading, one says nothing without a cookie, see `accounts.rs`, and one needs the secret
        // of a link, see `previews.rs`.
        let others = ["/web-socket", "/linked-account", "/{link}"];
        let is_other = others.iter().any(|end| route.ends_with(end));
        if !route.starts_with("GET ") || is_other || except.iter().any(|one| route.contains(one)) {
            continue;
        }
        let token = route.contains(" /api/device/").then_some(&*by.device);
        let answer = send(&by.browser, token, &fill(route, shared), "").await;
        let status = answer.status();
        let refused = by.word == RILEY && of_administrators.contains(route);
        assert!(refused || status.is_success(), "{route}: {status}");
        all.push(((*route).to_owned(), answer.text().await.unwrap()));
    }
    all
}

/// What has neither names nor IDs of anyone's work.
const NOTHING_OWN: &[&str] = &[
    "GET /api/sessions/missing",
    "GET /api/model-audiences",
    "GET /api/model-hosts",
    "GET /api/hosts/{host}/machines/{settings}",
    "GET /api/groups",
    "GET /api/people",
    // Only whether their own phones wait. `tests/phones.rs` has Alex's wait, and Riley sees nothing of it.
    "GET /api/phones",
    // Nobody connects an account here. `tests/git_accounts.rs` has Riley do that, and Alex sees nothing of it.
    "GET /api/git-connections/new",
    "GET /api/device/git-connections/new",
    // Only the version of the swarm.
    "GET /api/device/version",
    // Only whether they want their new sessions to work without asking, and the text about that.
    "GET /api/new-sessions",
    "GET /api/device/new-sessions",
    // Only a number. `long_work.rs` has an agent that worked for hours, and Alex sees nothing of it.
    "GET /api/long-work-hours",
    "GET /api/device/long-work",
];

/// Where one answer differs from an earlier one.
fn differences(before: &Value, now: &Value, at: &str) -> Vec<String> {
    let inside = |key: &dyn std::fmt::Display| format!("{at} {key}");
    match (before, now) {
        (Value::Object(old), Value::Object(new)) if old.len() == new.len() => (old.iter())
            .flat_map(|(key, one)| differences(one, &now[key], &inside(key)))
            .collect(),
        (Value::Array(old), Value::Array(new)) if old.len() == new.len() => (old.iter().zip(new))
            .enumerate()
            .flat_map(|(n, (one, other))| differences(one, other, &inside(&n)))
            .collect(),
        _ if before == now => Vec::new(),
        _ => vec![format!("{at}: {before}, then {now}")],
    }
}

#[tokio::test]
async fn nothing_shows_without_access() {
    let two = Two::new().await;
    let (place, alex, riley) = (&two.place, &two.alex, &two.riley);
    let home = &place.home;
    let mut wrong = Vec::new();
    // Administrators manage everyone's model servers, see ADR 0039.
    let managed = ["/model-"];
    for (by, other, except) in [(riley, alex, &[][..]), (alex, riley, &managed[..])] {
        for (route, text) in readable(place, by, except).await {
            let (mut left, mut known) = (text.clone(), String::new());
            if by.word == ALEX {
                // Administrators give people machines, and manage everyone's models, see ADR 0039. They also know
                // which bots there are, and where they work.
                for what in ["model", "server", "bot", "machine"] {
                    left = left.replace(&format!("{} {what}", other.word), "");
                }
                known = ["machine", "model", "server", "bot"]
                    .map(|what| other.ids[what].clone())
                    .join(" ");
            }
            // The person's own has to be there, or it would prove nothing that the other's isn't.
            let is_refused =
                by.word == RILEY && !route.contains("/model-") && !OWN.contains(&&*route);
            if !is_refused && by.shows_in(&text, "") == NOTHING_OWN.contains(&&*route) {
                wrong.push(format!("{} and their own at {route}: {text}", by.word));
            }
            if other.shows_in(&left, &known) {
                wrong.push(format!(
                    "{} sees {} at {route}: {text}",
                    by.word, other.word
                ));
            }
            let keys =
                [by, other].map(|one| [format!("sk-{}", one.word), format!("model-{}", one.word)]);
            if keys.as_flattened().iter().any(|key| text.contains(key)) {
                wrong.push(format!("a key is at {route}: {text}"));
            }
        }
    }
    // What an administrator sees of one person.
    let person = person(&home.alex, "riley").await;
    for path in [
        person.clone(),
        format!("{person}/shares"),
        format!("{person}/usage?days=30"),
    ] {
        let text = home.alex.json(&path).await.to_string();
        // They know which bots there are, and see what each used next to its owner.
        let text = match path.contains("/usage?") {
            true => text.replace(&format!("{} bot", riley.word), ""),
            false => text,
        };
        if riley.shows_in(&text, &riley.ids["machine"]) {
            wrong.push(format!("{path}: {text}"));
        }
    }
    for (what, log) in [
        ("server", home.server.log()),
        ("worker", home.worker_files.log.text()),
    ] {
        for line in log.lines().filter(|line| line.contains("plantedby")) {
            wrong.push(format!("the {what} logged {line}"));
        }
    }
    assert!(
        wrong.is_empty(),
        "{} are wrong:\n{}",
        wrong.len(),
        wrong.join("\n")
    );

    // Names that someone else uses are free, and nothing looks different after more work.
    let list = [
        "/machines",
        "/usage?days=30",
        "/sandboxes",
        "/sessions",
        "/shared-models",
    ];
    let look = async || {
        let mut all = Vec::new();
        for path in list {
            all.push(riley.browser.json(path).await);
        }
        all
    };
    let before = look().await;
    let more = json!({ "name": format!("{RILEY} second") });
    let more = add(&alex.browser, &format!("{}/sandboxes", home.machine), more).await;
    let more = format!("/sandboxes/{}", id(&more));
    alex.browser
        .wait_for(&more, |one| one["state"] == "running")
        .await;
    for (path, (now, before)) in list.iter().zip(look().await.iter().zip(&before)) {
        let mut differs = differences(before, now, path);
        // How busy their own sandbox is.
        differs.retain(|one| !one.contains(" usage "));
        assert!(differs.is_empty(), "{differs:#?}");
    }
    let same = json!({ "name": format!("{RILEY} second") });
    let same = add(&riley.browser, &format!("{}/sandboxes", home.machine), same).await;
    let same = format!("/sandboxes/{}", id(&same));
    riley
        .browser
        .wait_for(&same, |one| one["state"] == "running")
        .await;

    // That a machine is full may show, but not who fills it. See ADR 0036.
    done(
        riley
            .browser
            .patch(&same, json!({ "running": false }))
            .await,
    )
    .await;
    riley
        .browser
        .wait_for(&same, |one| one["state"] == "stopped")
        .await;
    let full = json!({ "limits": only(json!({ "maxRunning": 1 })) });
    done(home.alex.patch(&home.host, full).await).await;
    let answer = riley.browser.patch(&same, json!({ "running": true })).await;
    assert_eq!(answer.status(), StatusCode::CONFLICT);
    let text = answer.text().await.unwrap();
    assert!(
        !text.to_lowercase().contains("alex") && !alex.shows_in(&text, ""),
        "{text}"
    );
}

/// The one known exception. Programs choose a shared model by its name, so names are unique for
/// everyone, and whoever may add models can work out that one is in use. See ADR 0039. They hear
/// nothing else about it.
#[tokio::test]
async fn only_the_name_of_a_shared_model_shows_that_it_is_in_use() {
    let two = Two::new().await;
    let (alex, riley) = (&two.alex, &two.riley);
    let theirs = format!("{ALEX} model");
    let mut model = json!({
        "name": theirs, "model": "other", "protocol": "chat-completions", "context": 8192,
        "longestAnswer": 1024, "tools": true, "pictures": false, "mostRequests": null,
        "everyone": false,
    });
    let models = format!("/model-servers/{}/models", riley.ids["server"]);
    let added = riley.browser.post(&models, model.clone()).await;
    let own = format!("{models}/{}", riley.ids["model"]);
    let renamed = riley.browser.patch(&own, model.clone()).await;
    for answer in [added, renamed] {
        let reason = refused(answer, StatusCode::UNPROCESSABLE_ENTITY).await;
        assert_eq!(reason, "This name isn't free. Choose another one.");
    }
    // A model server's name only has to differ from its owner's others.
    let address = json!({
        "name": format!("{ALEX} server"), "address": two._models.url(), "key": "model-another",
        "mostRequests": 1,
    });
    add(&riley.browser, "/model-servers", address).await;
    model["name"] = json!("Free");
    done(riley.browser.post(&models, model).await).await;
    assert!(
        !riley
            .browser
            .json("/shared-models")
            .await
            .to_string()
            .contains(alex.word)
    );
}

/// What the script of a machine and its programs say can have anything in it, such as an address or a password
/// that somebody put there by mistake.
#[tokio::test]
async fn only_administrators_read_what_a_script_says() {
    const SAID: &str = "said-by-the-script";
    // Only containers have scripts.
    if on_qemu() {
        return;
    }
    let two = Two::new().await;
    let (place, riley) = (&two.place, &two.riley);
    let home = &place.home;
    let machine = add_machine(&home.alex, &home.host, "Third", "linux").await;
    let riley_path = person(&home.alex, "riley").await;
    set_access(&home.alex, &machine, &riley_path, true).await;
    let script = format!("echo {SAID}-first; echo {SAID}-last >&2; exit 3 # {SAID}-never");
    let image = home.alex.json(&home.settings).await["image"].take();
    let change = json!({
        "network": { "network": "proxy" }, "shares": shares(100, 100),
        "sandboxes": {
            "backend": "docker", "image": image, "script": script, "cpuMillis": 500, "memoryMb": 192,
        },
    });
    done(home.alex.patch(&machine, change).await).await;
    let shown = home
        .alex
        .wait_for(&machine, |one| {
            one["setup"]["progress"]["state"] == "failed"
        })
        .await;
    let progress = &shown["setup"]["progress"];
    let output = progress["output"].as_str().unwrap();
    for part in ["first", "last"] {
        assert!(output.contains(&format!("{SAID}-{part}")), "{progress}");
    }
    assert!(!progress["problem"].to_string().contains(SAID));

    let theirs = format!("/machines/{}", id(&machine));
    let new = json!({ "name": "Third", "personal": true });
    let sandbox = add(&riley.browser, &format!("{theirs}/sandboxes"), new).await;
    let sandbox = format!("/sandboxes/{}", id(&sandbox));
    let failed = |one: &Value| one["state"] == "failed";
    let failed = riley.browser.wait_for(&sandbox, failed).await;
    assert!(
        failed["problem"]
            .as_str()
            .unwrap()
            .contains("set up the image"),
        "{failed}"
    );
    let new = json!({
        "machineId": id(&machine), "aiConnectionId": riley.ids["ai"], "model": "test-model",
        "text": "say: Hello",
    });
    let session = done(riley.browser.post("/sessions", new).await).await;
    let session = format!("/sessions/{}", session["id"].as_str().unwrap());
    let has_problem = |one: &Value| one["problem"] == failed["problem"];
    riley.browser.wait_for(&session, has_problem).await;

    let mut seen = readable(place, riley, &[]).await;
    for path in [&sandbox, &session, &theirs, &machine] {
        let answer = riley.browser.get(path).await;
        seen.push((path.clone(), answer.text().await.unwrap()));
    }
    // Not even other administrators need it there.
    let audit = home.alex.json("/audit").await.to_string();
    seen.push(("the audit log".into(), audit));
    seen.push(("the server's log".into(), home.server.log()));
    seen.push(("the worker's log".into(), home.worker_files.log.text()));
    for (at, text) in seen {
        assert!(!text.contains(SAID), "{at}: {text}");
    }
}
