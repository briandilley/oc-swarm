//! Sessions that share the personal sandbox of their owner.

use super::*;

impl Home {
    /// Riley's personal sandbox, which they may have already.
    async fn set_up_machine(&self) -> String {
        let path = format!("{}/set-up", self.machine);
        let made = done(self.riley.post(&path, Value::Null).await).await;
        format!("/sandboxes/{}", made["id"].as_str().unwrap())
    }
}

impl Place {
    /// Starts a session in a personal sandbox, with more of what a new one can have.
    async fn start_in(&self, sandbox: &str, prompt: &str, more: Value) -> String {
        let mut new = self.new_session(prompt);
        new["sandboxId"] = id(sandbox).into();
        let fields = more.as_object().unwrap().clone();
        new.as_object_mut().unwrap().extend(fields);
        let added = done(self.home.riley.post("/sessions", new).await).await;
        format!("/sessions/{}", added["id"].as_str().unwrap())
    }

    async fn changes(&self, session: &str) -> Value {
        let path = format!("{session}/changes");
        let changes = done(self.home.riley.post(&path, json!({})).await).await;
        let files = changes["files"].as_array().unwrap().iter();
        files.map(|file| file["path"].clone()).collect()
    }
}

/// Where a session works.
fn folder(session: &str) -> String {
    format!("/workspace/{}", id(session))
}

#[tokio::test]
async fn a_person_sets_up_a_machine_once() {
    let home = Home::new().await;
    home.use_image(IMAGE).await;
    let before = home.riley.json(&home.machine).await;
    assert_eq!(before["personal"], json!([]));

    // Also if they ask twice at once.
    let (one, other) = tokio::join!(home.set_up_machine(), home.set_up_machine());
    assert_eq!(one, other);
    assert_eq!(home.set_up_machine().await, one);
    let sandbox = home.wait_until(&one, "running").await;
    assert_eq!(sandbox["personal"], true);
    let theirs = format!("{}/sandboxes", home.machine);
    assert_eq!(home.riley.json(&theirs).await.as_array().unwrap().len(), 1);
    let known = json!([{ "id": id(&one), "unavailable": null }]);
    assert_eq!(home.riley.json(&home.machine).await["personal"], known);
    assert_eq!(home.riley.json("/machines").await[0]["personal"], known);

    // Others are only for one purpose, and don't count.
    let own = home.create("Try").await;
    assert_eq!(home.riley.json(&own).await["personal"], false);
    assert_eq!(home.riley.json(&home.machine).await["personal"], known);

    // Alex may not use this machine, and learns nothing from trying.
    let path = format!("{}/set-up", home.machine);
    let answer = home.alex.post(&path, Value::Null).await;
    assert_eq!(answer.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn sessions_have_their_own_copy_of_the_code_and_share_the_rest() {
    let (place, host) = Place::with_git().await;
    let riley = &place.home.riley;
    let files = [
        ("AGENTS.md", "Always greet the penguins."),
        ("web/page.txt", "Hello"),
        (
            ".agents/skills/release/SKILL.md",
            "---\ndescription: To release\n---\nAsk the ostrich.",
        ),
    ];
    host.commit("shop", "main", &files).await;
    let sandbox = place.home.set_up_machine().await;
    place.home.wait_until(&sandbox, "running").await;
    let sign_in = "mkdir -p ~/.config/gh ~/bin; echo planted > ~/.config/gh/hosts.yml;
        printf '#!/bin/sh\necho planted tool' > ~/bin/tool; chmod +x ~/bin/tool";
    place.home.inside(&sandbox, sign_in).await;
    done(riley.patch(&sandbox, json!({ "running": false })).await).await;
    place.home.wait_until(&sandbox, "stopped").await;

    // Both start the sandbox, and both clone the same repository at the same time.
    let work = |name: &str| {
        format!(
            "skill: release\nwrite: {name}.txt x\n\
             shell: pwd; cat ~/.config/gh/hosts.yml; ~/bin/tool; echo {name} > web/page.txt\nsay: Done"
        )
    };
    let shop = json!({ "repository": format!("https://{}/shop", git::NAME) });
    let prompts = ["one", "other"].map(work);
    let (one, other) = tokio::join!(
        place.start_in(&sandbox, &prompts[0], shop.clone()),
        place.start_in(&sandbox, &prompts[1], shop)
    );
    let (first, second) = tokio::join!(
        allowed_turn(&place, &one, 0),
        allowed_turn(&place, &other, 0)
    );
    for (session, entries, name) in [(&one, &first, "one"), (&other, &second, "other")] {
        let results = of(entries, "result");
        let skill = results[0]["text"].as_str().unwrap();
        assert!(skill.contains("Ask the ostrich"), "{skill}");
        let said = results[2]["text"].as_str().unwrap();
        let expected = format!("{}\nplanted\nplanted tool", folder(session));
        assert!(said.contains(&expected), "{said}");
        let changed = json!([format!("{name}.txt"), "web/page.txt"]);
        assert_eq!(place.changes(session).await, changed);
        assert_eq!(place.sandbox(session).await, sandbox);
        let page = format!("cat {}/web/page.txt", folder(session));
        assert_eq!(place.home.inside(&sandbox, &page).await, name);
        let instructions = format!("Instructions from: {}/AGENTS.md", folder(session));
        let asked = place.asked.all();
        let told = asked.iter().any(|(_, one)| {
            let one = one.to_string();
            one.contains(&instructions) && one.contains("greet the penguins")
        });
        assert!(told);
    }
    assert_eq!(host.asked().len(), 2);
    let top = place.home.inside(&sandbox, "ls -A /workspace | wc -l");
    assert_eq!(top.await, "2");

    // A clone that starts over leaves those of others alone.
    host.hold(true);
    let again = json!({ "repository": format!("https://{}/shop", git::NAME) });
    let (third, fourth) = tokio::join!(
        place.start_in(&sandbox, "say: Third", again.clone()),
        place.start_in(&sandbox, "say: Fourth", again)
    );
    let enough = async {
        while host.asked().len() < 4 {
            sleep(Duration::from_millis(50)).await;
        }
    };
    timeout(Duration::from_secs(30), enough).await.unwrap();
    let end_one = format!(
        "for process in /proc/[0-9]*; do grep -qa SWARM_CLONE={} $process/environ && \
         kill -9 ${{process#/proc/}}; done; true",
        id(&third)
    );
    place.home.inside(&sandbox, &end_one).await;
    host.hold(false);
    let last = turn(&place, &fourth, 0).await;
    assert_eq!(of(&last, "text")[0]["text"], "Fourth");
    assert_eq!(
        place.wait_for_state(&third, "notCloned").await["sandboxId"],
        id(&sandbox)
    );
    done(riley.post(&format!("{third}/clone"), json!({})).await).await;
    let last = turn(&place, &third, 0).await;
    assert_eq!(of(&last, "text")[0]["text"], "Third");
    assert_eq!(
        place.changes(&one).await,
        json!(["one.txt", "web/page.txt"])
    );
}

#[tokio::test]
async fn stopping_a_session_ends_only_its_own_commands() {
    let place = Place::new().await;
    let riley = &place.home.riley;
    let second = place.connect("Second").await;
    let sandbox = place.home.set_up_machine().await;
    // Nothing leads back from some of them, and one runs in a subagent.
    let work = [
        "shell: env -i setsid sleep 4241 >/dev/null 2>&1 &",
        "subagent: shell: sleep 4242; say: Helped",
        "shell: (setsid sleep 4243 &) ; sleep 4244",
        "say: Never said",
    ];
    let one = place.start_in(&sandbox, &work.join("\n"), json!({})).await;
    let theirs = json!({ "aiConnectionId": second });
    let other = place.start_in(&sandbox, &work.join("\n"), theirs).await;
    for (session, count) in [(&one, "4"), (&other, "8")] {
        let first = asks(&place, session, 0).await;
        allow(&place, session, &first).await;
        let all_ask = |entries: &[Value]| of(entries, "asks").len() == 3;
        let entries = until(&place, session, 0, all_ask).await;
        for question in &of(&entries, "asks")[1..] {
            allow(&place, session, question).await;
        }
        wait_for_sleeping(&place, &sandbox, count).await;
    }
    // Each asks its own AI service.
    let keys = [KEY, NEW_KEY].map(|key| format!("Bearer {key}"));
    for (session, key) in [(&one, &keys[0]), (&other, &keys[1])] {
        let asked = place.asked.all();
        let folder = folder(session);
        let mut its = asked
            .iter()
            .filter(|(_, one)| one.to_string().contains(&folder));
        assert!(its.clone().count() > 1 && its.all(|(used, _)| used == key));
    }

    done(riley.post(&format!("{one}/stop"), json!({})).await).await;
    let has_stopped = |session: &Value| session["state"] == "idle" && session["stopping"] == false;
    riley.wait_for(&one, has_stopped).await;
    assert_eq!(sleeping(&place, &sandbox).await, "4");
    assert_eq!(riley.json(&other).await["state"], "working");
    place.prompt(&one, "say: Back").await;
    let entries = until(&place, &one, 0, |all| !of(all, "text").is_empty()).await;
    assert_eq!(of(&entries, "text")[0]["text"], "Back");
    assert_eq!(sleeping(&place, &sandbox).await, "4");

    // When the daemon ends, it ends what every session did, and all can go on.
    docker(&["kill", &place.daemon().await]).await;
    let reason = stopped_because(&place, &other).await;
    assert!(reason.contains("interrupted"), "{reason}");
    assert_eq!(sleeping(&place, &sandbox).await, "0");
    let after = last_number(&until(&place, &other, 0, |all| !of(all, "ready").is_empty()).await);
    place.prompt(&other, "shell: pwd\nsay: Fine").await;
    let next = allowed_turn(&place, &other, after).await;
    let said = of(&next, "result")[0]["text"].as_str().unwrap();
    assert!(said.contains(&folder(&other)), "{said}");
}

#[tokio::test]
async fn sessions_only_start_in_personal_sandboxes_of_their_owner() {
    let place = Place::new().await;
    let (alex, riley) = (&place.home.alex, &place.home.riley);
    let sandbox = place.home.set_up_machine().await;
    let own = place.home.create("Try").await;
    let mut new = place.new_session("say: Hello");
    for other in [id(&own), "00000000-0000-4000-8000-000000000000"] {
        new["sandboxId"] = other.into();
        let reason = refused(
            riley.post("/sessions", new.clone()).await,
            StatusCode::CONFLICT,
        );
        assert!(reason.await.contains("Choose the machine again"));
    }
    // Alex may use the machine too, but not Riley's sandbox or AI connection.
    let me = person(alex, "alex").await;
    set_access(alex, &place.home.settings, &me, true).await;
    new["sandboxId"] = id(&sandbox).into();
    let answer = alex.post("/sessions", new.clone()).await;
    assert_eq!(answer.status(), StatusCode::NOT_FOUND);

    // It takes nothing new on a draining machine, even while it runs.
    place.home.wait_until(&sandbox, "running").await;
    let drain = json!({ "draining": true });
    done(alex.patch(&place.home.settings, drain).await).await;
    let reason = refused(riley.post("/sessions", new).await, StatusCode::CONFLICT);
    assert!(reason.await.contains("draining"));
    let machine = riley.json(&place.home.machine).await;
    let why = machine["personal"][0]["unavailable"].as_str().unwrap();
    assert!(why.contains("draining"), "{why}");
}

#[tokio::test]
async fn deleting_a_session_deletes_only_its_folder() {
    let place = Place::new().await;
    let riley = &place.home.riley;
    let sandbox = place.home.set_up_machine().await;
    let work = "shell: mkdir -p a/b; ln -s /home/agent out; ln -s .. up; echo x > a/b/x; \
         chmod 500 a/b; echo kept > ~/kept; env -i setsid sleep 4241 >/dev/null 2>&1 &\nsay: Done";
    let start = async || {
        let session = place.start_in(&sandbox, work, json!({})).await;
        allowed_turn(&place, &session, 0).await;
        session
    };
    let folders = async || place.home.inside(&sandbox, "ls -A /workspace").await;
    let folders_are = async |sessions: &[&str]| {
        let mut expected: Vec<_> = sessions.iter().map(|one| id(one)).collect();
        expected.sort_unstable();
        let done = async {
            while folders().await.lines().collect::<Vec<_>>() != expected {
                sleep(Duration::from_millis(200)).await;
            }
        };
        timeout(Duration::from_secs(60), done).await.unwrap();
    };
    let one = start().await;
    let other = start().await;
    wait_for_sleeping(&place, &sandbox, "2").await;
    done(riley.delete(&one).await).await;
    folders_are(&[&other]).await;
    assert_eq!(sleeping(&place, &sandbox).await, "1");
    assert_eq!(place.home.inside(&sandbox, "cat ~/kept").await, "kept");
    assert_eq!(place.changes(&other).await, json!(["a/b/x", "out", "up"]));

    // In a stopped sandbox, it goes once that runs again.
    let third = start().await;
    done(riley.patch(&sandbox, json!({ "running": false })).await).await;
    place.home.wait_until(&sandbox, "stopped").await;
    done(riley.delete(&third).await).await;
    place.host_deleted_all().await;
    assert_eq!(place.home.database.count("left_folders").await, "1");
    done(riley.patch(&sandbox, json!({ "running": true })).await).await;
    folders_are(&[&other]).await;

    // The last one ends its commands, and only then takes the daemon with it.
    place
        .prompt(
            &other,
            "shell: env -i setsid sleep 4242 >/dev/null 2>&1 &\nsay: Done",
        )
        .await;
    wait_for_sleeping(&place, &sandbox, "0").await;
    let question = until(&place, &other, 0, |all| of(all, "asks").len() == 2).await;
    allow(&place, &other, of(&question, "asks")[1]).await;
    wait_for_sleeping(&place, &sandbox, "1").await;
    done(riley.delete(&other).await).await;
    folders_are(&[]).await;
    assert_eq!(sleeping(&place, &sandbox).await, "0");
    let empty = async {
        while !place.daemon().await.is_empty() {
            sleep(Duration::from_millis(100)).await;
        }
    };
    timeout(Duration::from_secs(40), empty).await.unwrap();
    assert_eq!(place.home.database.count("left_folders").await, "0");
    assert_eq!(place.home.inside(&sandbox, "cat ~/kept").await, "kept");

    // Administrators learn about the sandbox, and nothing about sessions.
    let log = format!("{:?}", audit(&place.home.alex).await).to_lowercase();
    assert!(!log.contains("session"), "{log}");
    assert_eq!(log.matches("sandbox\"").count(), 1, "{log}");
}

#[tokio::test]
async fn file_tools_ask_before_they_leave_the_folder() {
    let (place, host) = Place::with_git().await;
    let riley = &place.home.riley;
    let files = [
        ("web/page.txt", "Hello"),
        ("in", "->web"),
        ("out", "->/home/agent/secret"),
        // Writing to it would make a file there.
        ("new", "->/home/agent/secret/new.txt"),
        // OpenCode reads these by itself.
        ("web/AGENTS.md", "->/home/agent/secret/notes"),
        ("api/AGENTS.md", "->../in/page.txt"),
        ("api/page.txt", "Hi"),
    ];
    host.commit("links", "main", &files).await;
    let sandbox = place.home.set_up_machine().await;
    let plant = "mkdir ~/secret; echo planted-notes > ~/secret/notes; cat ~/secret/notes";
    assert_eq!(place.home.inside(&sandbox, plant).await, "planted-notes");
    let other = place.start_in(
        &sandbox,
        "write: mine.txt planted-other\nsay: Done",
        json!({}),
    );
    let other = other.await;
    turn(&place, &other, 0).await;

    // Inside, nothing asks. Nothing from outside gets to the AI service by itself.
    let repository = json!({ "repository": format!("https://{}/links", git::NAME) });
    let inside = "read: web/page.txt\nread: in/page.txt\nread: web/../in/page.txt\n\
         write: in/new.txt x\ngrep: Hello in\nsay: Done";
    let session = place.start_in(&sandbox, inside, repository).await;
    let entries = turn(&place, &session, 0).await;
    assert!(of(&entries, "asks").is_empty(), "{entries:?}");
    let results = of(&entries, "result").into_iter();
    let results: Vec<_> = results.map(|one| one["failed"].clone()).collect();
    assert_eq!(results, vec![json!(false); 5], "{entries:?}");
    let question = place.last_question();
    assert!(!question.contains("planted"), "{question}");
    assert!(!question.contains("Instructions from: "), "{question}");
    place.prompt(&session, "read: api/page.txt").await;
    let entries = turn(&place, &session, last_number(&entries)).await;
    let question = place.last_question();
    let instructions = format!("Instructions from: {}/api/AGENTS.md", folder(&session));
    assert!(question.contains(&instructions), "{question}");

    let work = [
        "read: out/notes".into(),
        "read: /home/agent/secret/notes".into(),
        format!("read: ../{}/mine.txt", id(&other)),
        "grep: planted out".into(),
        "glob: * out".into(),
        "write: new x".into(),
        "shell: cat out/notes".into(),
        "write: out/more.txt x".into(),
        "read: out/more.txt".into(),
        "say: Done".into(),
    ];
    let mut seen = last_number(&entries);
    let begin = seen;
    place.prompt(&session, &work.join("\n")).await;
    let secret = "/home/agent/secret/*";
    let others = format!("{}/*", folder(&other));
    let expected = [
        ("read", Some(secret), "once"),
        ("read", Some(secret), "once"),
        ("read", Some(others.as_str()), "once"),
        ("grep", Some(secret), "once"),
        ("glob", Some(secret), "once"),
        ("write", Some(secret), "refuse"),
        // Its owner sees the whole command, so one question is enough.
        ("shell", None, "once"),
        ("write", Some(secret), "session"),
    ];
    for (name, outside, answer) in expected {
        let question = asks(&place, &session, seen).await;
        assert_eq!(question["name"], name, "{question}");
        let shown = question["input"].get("outside its folder");
        assert_eq!(shown, outside.map(Value::from).as_ref(), "{question}");
        seen = question["number"].as_i64().unwrap();
        let answer = json!({ "answer": answer, "reason": "Not there" });
        done(riley.post(&path(&session, &question), answer).await).await;
    }
    let entries = turn(&place, &session, begin).await;
    assert_eq!(of(&entries, "asks").len(), expected.len());
    let results = of(&entries, "result");
    let there = place.home.inside(&sandbox, "ls -la ~/secret").await;
    for (number, result) in results.iter().enumerate() {
        assert_eq!(result["failed"], number == 5, "{results:?}\n{there}");
    }
    assert!(results[2]["text"].to_string().contains("planted-other"));
    assert!(results[5]["text"].to_string().contains("Not there"));
    let left = place.home.inside(&sandbox, "ls ~/secret").await;
    assert_eq!(left, "more.txt\nnotes");

    // A session with a sandbox of its own can go anywhere there.
    let own = place.start("read: /etc/hostname\nsay: Done").await;
    let entries = turn(&place, &own, 0).await;
    assert_eq!(of(&entries, "result")[0]["failed"], false, "{entries:?}");
}
