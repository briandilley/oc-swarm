//! Sessions that share the personal sandbox of their owner.

use tokio::time::Instant;

use super::*;
use crate::support::terminals::{self, Page};

impl Home {
    /// Riley's personal sandbox, which they may have already.
    pub async fn set_up_machine(&self) -> String {
        let path = format!("{}/set-up", self.machine);
        let made = done(self.riley.post(&path, Value::Null).await).await;
        format!("/sandboxes/{}", made["id"].as_str().unwrap())
    }
}

impl Place {
    /// Starts a session in a personal sandbox, with more of what a new one can have.
    pub(super) async fn start_in(&self, sandbox: &str, prompt: &str, more: Value) -> String {
        let mut new = self.new_session(prompt);
        new["sandboxId"] = id(sandbox).into();
        let fields = more.as_object().unwrap().clone();
        new.as_object_mut().unwrap().extend(fields);
        let added = done(self.home.riley.post("/sessions", new).await).await;
        format!("/sessions/{}", added["id"].as_str().unwrap())
    }

    pub(super) async fn changes(&self, session: &str) -> Value {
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
    let name = "Personal sandbox";
    let known = json!([{ "id": id(&one), "name": name, "direct": false, "unavailable": null, "full": null }]);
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

/// The other tests with repositories do the same through the proxy.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_session_starts_from_a_repository_with_the_normal_network() {
    // Docker's own network, because sandboxes can't reach what only this computer should.
    let gateway = "{{range .IPAM.Config}}{{.Gateway}}{{end}}";
    let address = docker(&["network", "inspect", "-f", gateway, "bridge"]).await;
    let host = GitHost::at(&address).await;
    host.commit("shop", "main", &[("page.txt", "Hello")]).await;
    let place = Place::with("", &[("SWARM_TEST_NETWORK_CHECK", "on")]).await;
    place.home.use_image(git::IMAGE).await;
    place.home.choose_normal_network().await;
    let sandbox = place.home.set_up_machine().await;
    place.home.wait_until(&sandbox, "running").await;
    // Stands in for a name server.
    let known = format!(
        "git config --global url.https://{0}/.insteadOf https://{1}/;
         git config --global http.https://{0}/.sslVerify false",
        host.address,
        git::NAME
    );
    place.home.inside(&sandbox, &known).await;

    let prompt = "write: new.txt x\nshell: cat page.txt; env | grep -ic _proxy\nsay: Done";
    let shop = json!({ "repository": format!("https://{}/shop", git::NAME) });
    let session = place.start_in(&sandbox, prompt, shop).await;
    let entries = allowed_turn(&place, &session, 0).await;
    let results = of(&entries, "result");
    let said = results[1]["text"].as_str().unwrap();
    assert!(said.contains("Hello0"), "{said}");
    assert_eq!(place.changes(&session).await, json!(["new.txt"]));
    assert_eq!(host.asked(), ["shop"]);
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
        assert_eq!(riley.json(session).await["folder"], folder(session));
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
async fn a_session_never_gets_the_guidance_of_another() {
    let (place, host) = Place::with_git().await;
    let guidance = |animal: &str| {
        let skill = format!("---\ndescription: To release\n---\nAsk the {animal}.");
        (format!("Always greet the {animal}s."), skill)
    };
    let sandbox = place.home.set_up_machine().await;
    let mut sessions = Vec::new();
    for (name, animal) in [("shop", "penguin"), ("blog", "ostrich")] {
        let (instructions, skill) = guidance(animal);
        let files = [
            ("AGENTS.md", instructions.as_str()),
            (".agents/skills/release/SKILL.md", skill.as_str()),
        ];
        host.commit(name, "main", &files).await;
        let from = json!({ "repository": format!("https://{}/{name}", git::NAME) });
        let session = place.start_in(&sandbox, "say: Hello", from).await;
        turn(&place, &session, 0).await;
        sessions.push((session, animal));
    }
    let plain = place.start_in(&sandbox, "say: Hello", json!({})).await;
    turn(&place, &plain, 0).await;
    sessions.push((plain, "nobody"));

    // By now, the daemon knows all of them.
    for (session, own) in &sessions {
        let after = latest_in(&place, session).await;
        let asked = place.asked.all().len();
        place.prompt(session, "skill: release\nsay: Done").await;
        allowed_turn(&place, session, after).await;
        let told = format!("{:?}", place.asked.all().split_off(asked));
        for animal in ["penguin", "ostrich"] {
            for text in ["Always greet the", "Ask the"] {
                let there = told.contains(&format!("{text} {animal}"));
                assert_eq!(there, animal == *own, "{text} {animal}: {told}");
            }
        }
    }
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
    assert_eq!(log.matches("a sandbox\"").count(), 1, "{log}");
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

#[tokio::test]
async fn resetting_says_what_is_lost_and_keeps_the_conversations() {
    let (place, host) = Place::with_git().await;
    let (alex, riley) = (&place.home.alex, &place.home.riley);
    host.commit("shop", "main", &[("a.txt", "a"), ("b.txt", "b")])
        .await;
    let sandbox = place.home.set_up_machine().await;
    place
        .home
        .inside(&sandbox, "echo planted > ~/sign-in")
        .await;
    let shop = json!({ "repository": format!("https://{}/shop", git::NAME) });
    let edited = place.start_in(&sandbox, "say: Hello", shop.clone()).await;
    let clean = place.start_in(&sandbox, "say: Hello", shop).await;
    let plain = "write: notes.txt x\nsay: Hello";
    let plain = place.start_in(&sandbox, plain, json!({})).await;
    for session in [&edited, &clean, &plain] {
        turn(&place, session, 0).await;
    }
    let edit = format!(
        "cd {}; git config user.name Riley; git config user.email riley@swarm.test
         echo 1 > a.txt; git stash -q; echo 2 > a.txt; git commit -qam Two; echo 3 > a.txt; touch c",
        folder(&edited)
    );
    place.home.inside(&sandbox, &edit).await;
    // One repository in the folder, and something beside it.
    let nested = format!("cp -r {} {}/shop", folder(&edited), folder(&plain));
    place.home.inside(&sandbox, &nested).await;
    let work = "shell: env -i setsid sleep 4241 >/dev/null 2>&1 & sleep 4242\nsay: Never said";
    let working = place.start_in(&sandbox, work, json!({})).await;
    let question = asks(&place, &working, 0).await;
    allow(&place, &working, &question).await;
    wait_for_sleeping(&place, &sandbox, "2").await;
    place.prompt(&working, "say: Never read").await;
    let asking = place
        .start_in(&sandbox, "shell: sleep 4243", json!({}))
        .await;
    let question = asks(&place, &asking, 0).await;

    let list = format!("{sandbox}/sessions");
    let affected = riley.json(&list).await;
    let unsaved = |session: &str| {
        let mut all = affected.as_array().unwrap().iter();
        all.find(|one| one["id"] == id(session)).unwrap()["unsaved"].clone()
    };
    let count =
        |files, commits, stashes| json!({ "files": files, "commits": commits, "stashes": stashes });
    assert_eq!(unsaved(&edited), count(2, 1, 1));
    assert_eq!(unsaved(&clean), count(0, 0, 0));
    assert_eq!(unsaved(&plain), count(3, 1, 1));
    assert_eq!(unsaved(&working), count(0, 0, 0));
    assert_eq!(alex.get(&list).await.status(), StatusCode::NOT_FOUND);

    // It does nothing if there is more than the person saw, or for someone else.
    let reset = format!("{sandbox}/reset");
    let all = [&edited, &clean, &plain, &working, &asking].map(|one| id(one));
    let sessions = |shown: &[&str]| json!({ "sessions": shown });
    let refusal = refused(
        riley.post(&reset, sessions(&all[1..])).await,
        StatusCode::CONFLICT,
    );
    assert!(refusal.await.contains("Another session started"));
    let theirs = alex.post(&reset, sessions(&all)).await;
    assert_eq!(theirs.status(), StatusCode::NOT_FOUND);
    assert_eq!(sleeping(&place, &sandbox).await, "2");

    // Prompts and answers arrive at the same moment, and so does another reset.
    let asked = place.asked.all().len();
    let prompts = format!("{plain}/prompts");
    let answers = path(&asking, &question);
    let (first, second, prompted, _) = tokio::join!(
        riley.post(&reset, sessions(&all)),
        riley.post(&reset, sessions(&all)),
        riley.post(&prompts, json!({ "text": "shell: sleep 4244" })),
        riley.post(&answers, json!({ "answer": "once" })),
    );
    let made: Vec<_> = [first, second]
        .into_iter()
        .filter(|answer| answer.status() == StatusCode::OK)
        .collect();
    let [made] = <[_; 1]>::try_from(made).unwrap();
    let made: Value = made.json().await.unwrap();
    let new = format!("/sandboxes/{}", made["id"].as_str().unwrap());
    assert_ne!(new, sandbox);
    let accepted = prompted.status() == StatusCode::NO_CONTENT;
    if !accepted {
        let reason = refused(prompted, StatusCode::CONFLICT).await;
        assert!(reason.contains("reset or deleted"), "{reason}");
    }
    place.home.wait_until_gone(&sandbox).await;
    place.home.wait_until(&new, "running").await;
    let empty = "ls -A /workspace; ls ~/sign-in 2>/dev/null; true";
    assert_eq!(place.home.inside(&new, empty).await, "");
    assert_eq!(sleeping(&place, &new).await, "0");
    let known = riley.json(&place.home.machine).await["personal"].clone();
    let name = "Personal sandbox";
    let only =
        json!({ "id": id(&new), "name": name, "direct": false, "unavailable": null, "full": null });
    assert_eq!(known, json!([only]));

    // Nothing waits or works any more, and all of it can still be read.
    for session in [&edited, &clean, &plain, &working, &asking] {
        let over = |one: &Value| one["stopping"] == false && one["waiting"] == json!([]);
        let shown = riley.wait_for(session, over).await;
        assert_eq!(shown["state"], "idle");
        let reason = shown["endedBecause"].as_str().unwrap();
        assert!(
            reason.contains("reset") && reason.contains("still read"),
            "{reason}"
        );
        let entries = until(&place, session, 0, |all| !of(all, "ready").is_empty()).await;
        assert!(!of(&entries, "prompt").is_empty());
        let prompts = format!("{session}/prompts");
        let late = riley.post(&prompts, json!({ "text": "say: Hi" })).await;
        let late = refused(late, StatusCode::CONFLICT).await;
        assert!(late.contains("reset or deleted"), "{late}");
    }
    let late = riley.post(&answers, json!({ "answer": "once" })).await;
    refused(late, StatusCode::CONFLICT).await;
    let read = |entries: &[Value]| of(entries, "dropped").len();
    let entries = until(&place, &working, 0, |all| !of(all, "ready").is_empty()).await;
    assert_eq!(read(&entries), 1, "{entries:?}");
    // No agent took another step. A prompt that came before the reset may have begun its first.
    let later: Vec<_> = place.asked.all().split_off(asked);
    let later: Vec<_> = later.iter().map(|(_, one)| &one["messages"]).collect();
    let begins = |messages: &&Value| {
        let last = messages.as_array().unwrap().last().unwrap();
        last["role"] == "user" && last["content"].to_string().contains("sleep 4244")
    };
    println!(
        "prompt accepted: {accepted}, asked about it: {}",
        later.len()
    );
    assert!(later.len() <= usize::from(accepted), "{later:?}");
    assert!(later.iter().all(begins), "{later:?}");

    // Sessions start in the new one, and the old ones can go.
    let next = place
        .start_in(&new, "write: x y\nsay: Fresh", json!({}))
        .await;
    turn(&place, &next, 0).await;
    done(riley.delete(&working).await).await;
    place.host_deleted_all().await;
    assert_eq!(place.changes(&next).await, json!(["x"]));

    // Deleting it without a new one ends its sessions in the same way.
    done(delete_shown(&place, &new, &[&next]).await).await;
    let shown = riley.json(&next).await;
    assert!(shown["endedBecause"].is_string());
    assert_eq!(riley.json(&place.home.machine).await["personal"], json!([]));
    let log = format!("{:?}", audit(alex).await).to_lowercase();
    assert!(!log.contains("session") && !log.contains("reset"), "{log}");
}

#[tokio::test]
async fn a_personal_sandbox_follows_the_access_to_its_machine() {
    let mut place = Place::new().await;
    let sandbox = place.home.set_up_machine().await;
    let work = "shell: sleep 4241\nsay: Never said";
    let start = async |place: &Place| {
        let mut sessions = Vec::new();
        for count in ["1", "2"] {
            let session = place.start_in(&sandbox, work, json!({})).await;
            let question = asks(place, &session, 0).await;
            allow(place, &session, &question).await;
            wait_for_sleeping(place, &sandbox, count).await;
            sessions.push(session);
        }
        sessions
    };
    let sessions = start(&place).await;
    let me = person(&place.home.alex, "riley").await;
    let access = async |place: &Place, given: bool| {
        set_access(&place.home.alex, &place.home.settings, &me, given).await;
    };
    let reset = format!("{sandbox}/reset");
    let shown = json!({ "sessions": sessions.iter().map(|one| id(one)).collect::<Vec<_>>() });

    // Losing access ends the work of all of them. They keep everything.
    access(&place, false).await;
    place.home.wait_until(&sandbox, "stopped").await;
    for session in &sessions {
        assert!(stopped_because(&place, session).await.contains("access"));
        assert_eq!(
            place.home.riley.json(session).await["endedBecause"],
            Value::Null
        );
    }
    let late = place.home.riley.post(&reset, shown.clone()).await;
    let late = refused(late, StatusCode::CONFLICT).await;
    assert!(late.contains("can't use this machine"), "{late}");
    access(&place, true).await;
    place.prompt(&sessions[0], "say: Back").await;
    let back = until(&place, &sessions[0], 0, |all| !of(all, "text").is_empty()).await;
    assert_eq!(of(&back, "text")[0]["text"], "Back");
    let known = place.home.riley.json(&place.home.machine).await["personal"].clone();
    assert_eq!(known[0]["id"], id(&sandbox));

    // On a draining machine, they can go on while the sandbox runs, but nothing new starts.
    let drain = async |place: &Place, draining: bool| {
        let change = json!({ "draining": draining });
        done(place.home.alex.patch(&place.home.settings, change).await).await;
    };
    drain(&place, true).await;
    place.prompt(&sessions[1], "say: Still").await;
    until(&place, &sessions[1], 0, |all| !of(all, "text").is_empty()).await;
    let late = place.home.riley.post(&reset, shown.clone()).await;
    assert!(
        refused(late, StatusCode::CONFLICT)
            .await
            .contains("draining")
    );
    drain(&place, false).await;

    // Nor can it be reset while its machine is offline, but nothing is lost.
    place.home.kill_worker().await;
    let late = place.home.riley.post(&reset, shown).await;
    assert!(
        refused(late, StatusCode::CONFLICT)
            .await
            .contains("offline")
    );
    let affected = place.home.riley.json(&format!("{sandbox}/sessions")).await;
    assert_eq!(affected[0]["unsaved"], Value::Null);
    place.home.start_worker_again().await;
    assert_eq!(place.home.set_up_machine().await, sandbox);
}

/// The number of the last entry in one session. Others count for themselves.
pub async fn latest_in(place: &Place, session: &str) -> i64 {
    let all = until(place, session, 0, |all| !of(all, "ready").is_empty());
    last_number(&all.await)
}

#[tokio::test]
async fn interruptions_end_all_work_in_a_shared_sandbox_and_nothing_else() {
    let mut place = Place::new().await;
    let sandbox = place.home.set_up_machine().await;
    let work = "shell: echo ran >> runs.txt; (env -i setsid sleep 4241 &) ; sleep 4242\nsay: Never";
    let mut sessions = Vec::new();
    for _ in 0..2 {
        let session = place.start_in(&sandbox, "say: Hello", json!({})).await;
        turn(&place, &session, 0).await;
        sessions.push(session);
    }
    for ends in ["daemon", "host", "stopped"] {
        for (session, count) in sessions.iter().zip(["2", "4"]) {
            let after = latest_in(&place, session).await;
            place.prompt(session, work).await;
            let question = asks(&place, session, after).await;
            allow(&place, session, &question).await;
            wait_for_sleeping(&place, &sandbox, count).await;
        }
        let daemon = place.daemon().await;
        match ends {
            "daemon" => drop(docker(&["kill", &daemon]).await),
            "host" => {
                // Only what has reached the disk outlives this.
                let sync = "sync /workspace/*/runs.txt /workspace/* /workspace";
                place.home.inside(&sandbox, sync).await;
                // So that it can't react, because all of this ends at once.
                signal(&place.home.worker, "-STOP").await;
                docker(&["kill", &daemon]).await;
                place.home.kill_sandbox(&sandbox).await;
                place.home.kill_worker().await;
                place.home.start_worker_again().await;
            }
            // Its owner can do that too, and then all agents in there stop.
            _ => {
                let stop = json!({ "running": false });
                done(place.home.riley.patch(&sandbox, stop).await).await;
                place.home.wait_until(&sandbox, "stopped").await;
            }
        }
        for session in &sessions {
            let reason = stopped_because(&place, session).await;
            let by_owner = reason.contains("you stopped its sandbox");
            assert_eq!(by_owner, ends == "stopped", "{reason}");
            place.wait_for_state(session, "idle").await;
        }

        // One of them goes on, in the same files. That starts the sandbox, but not the other.
        let asked = place.asked.all().len();
        let after = latest_in(&place, &sessions[0]).await;
        let next = "shell: echo ran >> runs.txt; wc -l < runs.txt\nsay: Back";
        place.prompt(&sessions[0], next).await;
        let entries = allowed_turn(&place, &sessions[0], after).await;
        assert_eq!(of(&entries, "text").last().unwrap()["text"], "Back");
        assert_eq!(sleeping(&place, &sandbox).await, "0", "{ends}");
        assert_eq!(place.asked.all().len(), asked + 2, "{ends}");
        place.wait_for_state(&sessions[1], "idle").await;
    }
    let runs = "cat /workspace/*/runs.txt | wc -l; ls /workspace | wc -l";
    assert_eq!(place.home.inside(&sandbox, runs).await, "9\n2");
}

#[tokio::test]
async fn a_revoked_host_keeps_no_one_from_deleting_their_sandbox() {
    let place = Place::new().await;
    let riley = &place.home.riley;
    let sandbox = place.home.set_up_machine().await;
    let session = place.start_in(&sandbox, "say: Hello", json!({})).await;
    turn(&place, &session, 0).await;
    let revoke = format!("{}/revoke", place.home.host);
    done(place.home.alex.post(&revoke, json!({})).await).await;
    let reset = json!({ "sessions": [id(&session)] });
    let late = riley.post(&format!("{sandbox}/reset"), reset).await;
    refused(late, StatusCode::CONFLICT).await;
    assert_eq!(riley.json(&session).await["endedBecause"], Value::Null);
    let set_up = format!("{}/set-up", place.home.machine);
    let same = done(riley.post(&set_up, json!({})).await).await;
    assert_eq!(same["id"], id(&sandbox));
    done(delete_shown(&place, &sandbox, &[&session]).await).await;
    assert!(riley.json(&session).await["endedBecause"].is_string());
}

/// Deletes a personal sandbox after its owner saw these sessions.
async fn delete_shown(place: &Place, sandbox: &str, shown: &[&str]) -> reqwest::Response {
    let shown: Vec<_> = shown.iter().map(|one| id(one)).collect();
    let body = json!({ "sessions": shown });
    let riley = &place.home.riley;
    riley.send(reqwest::Method::DELETE, sandbox, body).await
}

#[tokio::test]
async fn deleting_a_personal_sandbox_needs_what_its_owner_saw() {
    let mut place = Place::new().await;
    let sandbox = place.home.set_up_machine().await;
    let seen = place.start_in(&sandbox, "say: Hello", json!({})).await;
    turn(&place, &seen, 0).await;
    // Starts while the page shows the list.
    let work = "write: notes.txt x\nshell: sleep 4241\nsay: Never";
    let unseen = place.start_in(&sandbox, work, json!({})).await;
    let question = asks(&place, &unseen, 0).await;
    allow(&place, &unseen, &question).await;
    wait_for_sleeping(&place, &sandbox, "1").await;

    // Nobody can leave that out, and nothing happened.
    let blind = place.home.riley.delete(&sandbox).await;
    let blind = refused(blind, StatusCode::CONFLICT).await;
    assert!(blind.contains("see which"), "{blind}");
    let early = delete_shown(&place, &sandbox, &[&seen]).await;
    let early = refused(early, StatusCode::CONFLICT).await;
    assert!(early.contains("Another session started"), "{early}");
    let broken = json!({ "sessions": "all" });
    let broken = place
        .home
        .riley
        .send(reqwest::Method::DELETE, &sandbox, broken);
    assert!(broken.await.status().is_client_error());
    assert_eq!(sleeping(&place, &sandbox).await, "1");
    for session in [&seen, &unseen] {
        let shown = place.home.riley.json(session).await;
        assert_eq!(shown["endedBecause"], Value::Null);
    }

    // Someone who lost the machine sees the same list, and can still delete it.
    let me = person(&place.home.alex, "riley").await;
    let access = async |place: &Place, given: bool| {
        set_access(&place.home.alex, &place.home.settings, &me, given).await;
    };
    access(&place, false).await;
    place.home.wait_until(&sandbox, "stopped").await;
    let blind = place.home.riley.delete(&sandbox).await;
    refused(blind, StatusCode::CONFLICT).await;
    let listed = place.home.riley.json(&format!("{sandbox}/sessions")).await;
    let listed: Vec<_> = listed.as_array().unwrap().iter().collect();
    assert_eq!(listed.len(), 2);
    let listed: Vec<_> = listed
        .iter()
        .map(|one| one["id"].as_str().unwrap())
        .collect();
    done(delete_shown(&place, &sandbox, &listed).await).await;
    // Without access, it is only in the list of all their sandboxes.
    let gone = |all: &Value| !all.to_string().contains(id(&sandbox));
    place.home.riley.wait_for("/sandboxes", gone).await;

    // So can someone whose host is offline.
    access(&place, true).await;
    let sandbox = place.home.set_up_machine().await;
    let session = place.start_in(&sandbox, "say: Hello", json!({})).await;
    turn(&place, &session, 0).await;
    place.home.kill_worker().await;
    let early = delete_shown(&place, &sandbox, &[]).await;
    refused(early, StatusCode::CONFLICT).await;
    done(delete_shown(&place, &sandbox, &[&session]).await).await;
    assert!(place.home.riley.json(&session).await["endedBecause"].is_string());
    place.home.start_worker_again().await;
    place.home.wait_until_gone(&sandbox).await;
}

/// Undoes the migration that added personal sandboxes, and the later one that needs them, for a
/// server that wasn't updated yet.
const BEFORE: &str = "
    DROP TABLE git_connections, git_choices, git_given, git_steps, git_clone_logins,
        ended_git_connections CASCADE;
    DROP TABLE left_folders;
    DROP INDEX sessions_sandbox;
    ALTER TABLE deleted_sessions DROP COLUMN folder;
    ALTER TABLE sessions DROP COLUMN folder, DROP COLUMN git_connection_id, DROP COLUMN without_github;
    ALTER TABLE delegations DROP COLUMN may_use_github;
    ALTER TABLE sandboxes DROP COLUMN personal;
    DELETE FROM _sqlx_migrations WHERE version IN (27, 35, 98, 99)";

#[tokio::test]
async fn sessions_from_before_keep_their_own_sandboxes() {
    let mut place = Place::new().await;
    let idle = place.start("write: notes.txt x\nsay: Hello").await;
    turn(&place, &idle, 0).await;
    let ended = place.start("say: Hello").await;
    turn(&place, &ended, 0).await;
    let gone = place.sandbox(&ended).await;
    done(place.home.riley.delete(&gone).await).await;
    let asking = place.start("shell: pwd; ls -A\nsay: Done").await;
    let question = asks(&place, &asking, 0).await;
    let working = place.start("shell: sleep 4241\nsay: Never").await;
    let first = asks(&place, &working, 0).await;
    allow(&place, &working, &first).await;
    let busy = place.sandbox(&working).await;
    wait_for_sleeping(&place, &busy, "1").await;
    place.prompt(&working, "say: Later").await;

    place.home.server.process.kill().await.unwrap();
    place.home.database.run(BEFORE).await;
    place.home.start_server_again().await;

    let riley = &place.home.riley;
    riley.wait_for(&asking, |one| one["offline"] == false).await;
    let seen = place.wait_for_state(&working, "working").await;
    assert_eq!(seen["sharesSandbox"], false);
    assert_eq!(seen["folder"], "/workspace");
    assert_eq!(sleeping(&place, &busy).await, "1");
    allow(&place, &asking, &question).await;
    let entries = turn(&place, &asking, 0).await;
    assert_eq!(of(&entries, "result")[0]["text"], "/workspace\n");
    assert_eq!(place.changes(&idle).await, json!(["notes.txt"]));
    assert!(riley.json(&ended).await["endedBecause"].is_string());
    done(riley.post(&format!("{working}/stop"), json!({})).await).await;
    let has_stopped = |session: &Value| session["state"] == "idle" && session["stopping"] == false;
    riley.wait_for(&working, has_stopped).await;
    assert_eq!(sleeping(&place, &busy).await, "0");

    // They stay out of the personal sandbox, and deleting one still deletes all it had.
    let sandbox = place.home.set_up_machine().await;
    assert_eq!(riley.json(&format!("{sandbox}/sessions")).await, json!([]));
    done(riley.delete(&idle).await).await;
    let own = place.sandbox(&asking).await;
    done(riley.delete(&asking).await).await;
    place.home.wait_until_gone(&own).await;
    assert_eq!(place.home.inside(&sandbox, "ls -A /workspace").await, "");
}

/// OpenCode has to know where that is before anything in the sandbox has told it.
#[tokio::test]
async fn an_agent_finds_the_home_folder_right_after_its_daemon_restarted() {
    let place = Place::new().await;
    let session = place.start("say: Ready").await;
    let after = last_number(&turn(&place, &session, 0).await);
    let sandbox = place.sandbox(&session).await;
    place.home.inside(&sandbox, "echo at home > ~/note").await;
    docker(&["kill", &place.daemon().await]).await;
    place.prompt(&session, "read: ~/note\nsay: Read").await;
    let entries = turn(&place, &session, after).await;
    let result = of(&entries, "result")[0]["text"].as_str().unwrap();
    assert!(result.contains("at home"), "{result}");
}

#[tokio::test]
async fn people_work_in_a_terminal_next_to_their_agents() {
    let place = Place::new().await;
    let riley = &place.home.riley;
    let sandbox = place.home.set_up_machine().await;
    let work = "shell: sleep 4241\nsay: Never said";
    let working = place.start_in(&sandbox, work, json!({})).await;
    let question = asks(&place, &working, 0).await;
    allow(&place, &working, &question).await;
    wait_for_sleeping(&place, &sandbox, "1").await;

    // It starts in the folder of the session, as the same person with the same programs.
    let terminal = terminals::start(riley, &sandbox, id(&working)).await;
    let mut page = Page::open(riley, &terminal, terminals::show("page")).await;
    page.until(riley, terminals::prompt()).await;
    let seen = page.run(riley, "pwd; pgrep -x sleep | wc -l").await;
    let expected = format!("{}\n1\n", folder(&working));
    assert!(seen.starts_with(&expected), "{seen}");
    let tools = "id -u; echo $HOME; echo $PATH";
    let in_terminal = page.run(riley, tools).await;
    let other = place
        .start_in(&sandbox, &format!("shell: {tools}\nsay: Done"), json!({}))
        .await;
    let entries = allowed_turn(&place, &other, 0).await;
    let of_agent = of(&entries, "result")[0]["text"].as_str().unwrap();
    let lines: Vec<_> = in_terminal.lines().collect();
    // Without the next prompt.
    let (_, lines) = lines.split_last().unwrap();
    assert!(lines.len() >= 3, "{in_terminal}");
    for line in lines {
        assert!(of_agent.contains(line), "{line} isn't in {of_agent}");
    }

    // Terminals that print without end don't hold up an agent.
    let quick = "say: Quick";
    let turn_takes = async |after: i64| {
        let start = Instant::now();
        place.prompt(&other, quick).await;
        let all = turn(&place, &other, after).await;
        (start.elapsed(), last_number(&all))
    };
    let (quiet, after) = turn_takes(last_number(&entries)).await;
    for _ in 0..3 {
        let (_, mut endless) = Page::new(riley, &sandbox).await;
        endless.type_in(riley, "yes 0123456789\r").await;
    }
    let (busy, _) = turn_takes(after).await;
    println!("a turn takes {quiet:?}, and {busy:?} next to endless output");
    assert!(
        busy < quiet * 2 + Duration::from_secs(1),
        "{quiet:?} {busy:?}"
    );

    // They don't need the agent daemon.
    let daemon = place.daemon().await;
    docker(&["pause", &daemon]).await;
    assert!(page.run(riley, "echo here").await.starts_with("here\n"));
    // A reset waits for the agents, and terminals don't wait for that.
    let shown = json!({ "sessions": [id(&working), id(&other)] });
    done(riley.post(&format!("{sandbox}/reset"), shown).await).await;
    let last = timeout(Duration::from_secs(2), page.end()).await;
    let last = last.expect("it still shows the terminal").unwrap();
    assert_eq!(last["problem"], "This sandbox was reset or deleted.");
    let new = json!({ "size": terminals::size() });
    let late = riley.post(&format!("{sandbox}/terminals"), new).await;
    refused(late, StatusCode::CONFLICT).await;
    docker(&["unpause", &daemon]).await;
    place.home.wait_until_gone(&sandbox).await;
}

#[tokio::test]
async fn someone_can_have_several_and_choose_between_them() {
    let place = Place::new().await;
    let riley = &place.home.riley;
    let change = json!({ "shares": shares(2, 2) });
    done(place.home.alex.patch(&place.home.settings, change).await).await;
    let first = place.home.set_up_machine().await;
    let list = format!("{}/sandboxes", place.home.machine);
    let add = async |name: &str| {
        let new = json!({ "name": name, "personal": true });
        riley.post(&list, new).await
    };
    let reason = refused(add("personal SANDBOX").await, StatusCode::CONFLICT).await;
    assert!(reason.contains("already have"), "{reason}");
    let second = done(add("Games").await).await;
    let second = format!("/sandboxes/{}", second["id"].as_str().unwrap());
    let reason = refused(add("Third").await, StatusCode::CONFLICT).await;
    assert!(reason.contains("your sandbox limit"), "{reason}");
    let machine = riley.json(&place.home.machine).await;
    let names = machine["personal"].as_array().unwrap();
    let names: Vec<_> = names.iter().map(|one| &one["name"]).collect();
    assert_eq!(names, ["Personal sandbox", "Games"]);
    let share = json!({ "sandboxes": 2, "running": 2, "exception": false, "takenSandboxes": 2,
        "takenRunning": 2, "botSandboxes": 0 });
    assert_eq!(machine["share"], share);

    // Each has its own files. Asking to set up the machine again doesn't add one.
    assert_eq!(place.home.set_up_machine().await, first);
    let write = "shell: echo kept > ~/kept\nsay: Done";
    let one = place.start_in(&first, write, json!({})).await;
    allowed_turn(&place, &one, 0).await;
    let look = "shell: ls ~/kept || echo nothing\nsay: Done";
    let other = place.start_in(&second, look, json!({})).await;
    let entries = allowed_turn(&place, &other, 0).await;
    let said = of(&entries, "result")[0]["text"].as_str().unwrap();
    assert!(said.contains("nothing"), "{said}");

    // A new one keeps the name, and the other one stays.
    let reset = json!({ "sessions": [id(&other)] });
    let new = done(riley.post(&format!("{second}/reset"), reset).await).await;
    let new = format!("/sandboxes/{}", new["id"].as_str().unwrap());
    assert_eq!(riley.json(&new).await["name"], "Games");
    let after = last_number(&turn(&place, &one, 0).await);
    place.prompt(&one, "shell: cat ~/kept\nsay: Done").await;
    let entries = allowed_turn(&place, &one, after).await;
    let said = of(&entries, "result")[0]["text"].as_str().unwrap();
    assert!(said.contains("kept"), "{said}");
}
