//! What agents are told about where they work, up to the AI service.

use reqwest::Method;

use super::*;

const NOW: &str = "This is what counts now for the network of your sandbox:";

impl Place {
    async fn set_text(&self, path: &str, text: Option<&str>) {
        let body = json!({ "text": text });
        done(self.home.alex.send(Method::PUT, path, body).await).await;
    }

    pub(super) async fn told(&self, session: &str) -> Value {
        self.home.riley.json(&format!("{session}/told")).await
    }

    /// What comes before the conversation in the last question of an agent.
    pub(super) fn last_instructions(&self) -> String {
        let question: Value = serde_json::from_str(&self.last_question()).unwrap();
        let first = &question["messages"][0];
        assert_eq!(first["role"], "system");
        match &first["content"] {
            Value::String(text) => text.clone(),
            parts => {
                let parts = parts.as_array().unwrap().iter();
                let parts = parts.map(|part| part["text"].as_str().unwrap());
                parts.collect::<Vec<_>>().join("\n\n")
            }
        }
    }

    /// Fills the conversation, so that the agent goes on with a summary of it.
    pub(super) async fn sum_up(&self, session: &str) {
        for prompt in ["full: Enough", "say: After the summary"] {
            let before = personal::latest_in(self, session).await;
            self.prompt(session, prompt).await;
            turn(self, session, before).await;
        }
        let question = self.last_question();
        assert!(question.contains("<conversation-checkpoint>"), "{question}");
    }
}

#[tokio::test]
async fn agents_know_where_they_work() {
    let mut place = Place::new().await;
    place.allow(&["example.com"]).await;
    let (alex, riley) = (&place.home.alex, &place.home.riley);
    let machine = format!("{}/agent-text", place.home.settings);

    let session = place.start("say: Hello").await;
    let entries = turn(&place, &session, 0).await;
    let told = place.told(&session).await["told"].take();
    let told = told.as_str().unwrap();

    let name = riley.json(&place.home.machine).await["name"].take();
    let name = name.as_str().unwrap();
    let sandbox = place.sandbox(&session).await;
    let installs = match place.home.inside(&sandbox, "id -u").await.as_str() {
        "0" => {
            "You're root here, so install what you need, for example with `apk add …`. Look first"
        }
        _ => "You aren't root here, so install into your home folder. Look first",
    };
    let kind = match on_qemu() {
        true => "a virtual machine with Alpine 3.20, ",
        false => "an Alpine 3.20 container with ",
    };
    for expected in [
        &format!("on the machine {name}. Your commands run in a sandbox: {kind}"),
        "**Your folder** is /workspace",
        installs,
        "What you install stays for this session only.",
        "**Network:** You only reach approved sites.",
        "You can look at pictures.\n",
        "a web server, end if another session of the user needs this sandbox's place.",
    ] {
        assert!(told.contains(expected), "{expected}: {told}");
    }
    let instructions = place.last_instructions();
    assert!(instructions.contains(told), "{instructions}");
    assert!(instructions.contains("The repository's own instructions count more."));
    // Nobody else reads it, because it names folders and what a sandbox has.
    refused(
        alex.get(&format!("{session}/told")).await,
        StatusCode::NOT_FOUND,
    )
    .await;

    // Alex changes it. Only new sessions get that.
    place
        .set_text("/agent-text", Some("Greet the penguins of {machine}."))
        .await;
    place.prompt(&session, "say: Again").await;
    let entries = turn(&place, &session, last_number(&entries)).await;
    assert_eq!(place.last_instructions(), instructions);
    let other = place.start("say: Hello").await;
    turn(&place, &other, 0).await;
    let greets = format!("Greet the penguins of {name}.");
    assert_eq!(place.told(&other).await["told"], greets);
    assert!(place.last_instructions().contains(&greets));
    place.set_text(&machine, Some("Greet the bears.")).await;
    let other = place.start("say: Hello").await;
    turn(&place, &other, 0).await;
    assert_eq!(place.told(&other).await["told"], "Greet the bears.");
    assert!(!place.last_instructions().contains("penguins"));
    // Nothing of the standard text gets into it, neither for the agent nor where Alex wrote it.
    assert!(!place.last_instructions().contains("keep running"));
    let saved = alex.json(&machine).await;
    assert_eq!(
        (&saved["text"], &saved["own"]),
        (&json!("Greet the bears."), &json!(true))
    );

    // Its agent hears once if the sandbox can reach something else by now, and nothing changes above.
    assert!(!place.last_question().contains(NOW));
    let network = json!({ "network": { "network": "proxy", "publicInternet": true } });
    done(alex.patch(&place.home.settings, network).await).await;
    let mut after = last_number(&entries);
    for _ in 0..2 {
        place.prompt(&session, "say: Again").await;
        after = last_number(&turn(&place, &session, after).await);
        let question = place.last_question();
        let said = format!("{NOW} You can reach the internet.");
        assert_eq!(question.matches(&said).count(), 1, "{question}");
        assert_eq!(place.last_instructions(), instructions);
    }
    assert_eq!(place.told(&session).await["told"], told);

    // After a restore, nobody is sure what it heard since the backup. So it hears it once more.
    place.home.server.process.kill().await.unwrap();
    place.home.database.finish_restore().await;
    place.home.start_server_again().await;
    place.home.open().await;
    for text in ["After the restore", "And again"] {
        place.prompt(&session, &format!("say: {text}")).await;
        let answered = |all: &[Value]| of(all, "text").iter().any(|one| one["text"] == text);
        until(&place, &session, after, answered).await;
        let question = place.last_question();
        assert_eq!(question.matches(NOW).count(), 2, "{question}");
        assert_eq!(place.last_instructions(), instructions);
    }
}

#[tokio::test]
async fn the_text_is_right_without_root_and_in_a_shared_sandbox() {
    let place = Place::new().await;
    let network = json!({ "network": "proxy", "publicInternet": true });
    let change = json!({ "root": "off", "network": network });
    let settings = &place.home.settings;
    done(place.home.alex.patch(settings, change).await).await;
    let sandbox = place.home.set_up_machine().await;
    let session = place.start_in(&sandbox, "say: Hello", json!({})).await;
    turn(&place, &session, 0).await;
    assert_ne!(place.home.inside(&sandbox, "id -u").await, "0");
    let told = place.told(&session).await["told"].take();
    let told = told.as_str().unwrap();
    for expected in [
        "You aren't root here, so install into your home folder. Look first",
        "What you install stays until the user resets the sandbox.",
        "**Network:** You can reach the internet.\n",
        "a web server, end when the sandbox goes to sleep after a while without work.",
    ] {
        assert!(told.contains(expected), "{expected}: {told}");
    }
    assert!(place.last_instructions().contains(told));

    // A machine's own text counts for every new session there, each with its own folder.
    let own = Some("Greet the bears in {folder}.");
    place.set_text(&format!("{settings}/agent-text"), own).await;
    for _ in 0..2 {
        let session = place.start_in(&sandbox, "shell: pwd\nsay: Hello", json!({}));
        let session = session.await;
        let entries = allowed_turn(&place, &session, 0).await;
        let told = place.told(&session).await["told"].take();
        let told = told.as_str().unwrap();
        let folder = told.strip_prefix("Greet the bears in ").unwrap();
        let folder = folder.strip_suffix('.').unwrap();
        let output = of(&entries, "result")[0]["text"].as_str().unwrap();
        assert!(
            output.lines().any(|line| line == folder),
            "{told}: {output}"
        );
        assert!(place.last_instructions().contains(told));
    }
}

#[tokio::test]
async fn a_sandbox_that_says_nothing_holds_up_no_session() {
    // Tests with virtual machines have no container to change.
    if on_qemu() {
        return;
    }
    let place = Place::new().await;
    let sandbox = place.home.set_up_machine().await;
    let first = place.start_in(&sandbox, "say: Hello", json!({})).await;
    turn(&place, &first, 0).await;
    let first = place.told(&first).await["told"].take();
    assert!(first.as_str().unwrap().contains("root here"), "{first}");

    // Someone can change any program in there.
    let slow = "rm /usr/bin/id; printf '#!/bin/sh\necho 0; exec sleep 600' > /usr/bin/id; chmod 755 /usr/bin/id";
    let container = place.home.container(&sandbox).await;
    docker(&["exec", "-u", "0", &container, "sh", "-c", slow]).await;
    let session = place.start_in(&sandbox, "say: Hello", json!({})).await;
    turn(&place, &session, 0).await;
    let told = place.told(&session).await["told"].take();
    let told = told.as_str().unwrap();
    assert!(told.contains("an Alpine 3.20 container"), "{told}");
    assert!(
        told.contains("**Installing software:** Look first"),
        "{told}"
    );
    assert!(
        told.contains("stays until the user resets the sandbox"),
        "{told}"
    );
}

#[tokio::test]
async fn an_older_host_tells_its_agents_nothing() {
    let place = Place::new().await;
    // Its daemon would ignore the text, and then nobody may read that its agent got it.
    let older = "UPDATE hosts SET protocol = 46";
    place.home.database.run(older).await;
    let session = place.start("say: Hello").await;
    turn(&place, &session, 0).await;
    assert!(!place.last_question().contains("working in OpenCode Swarm"));
    let told = place.told(&session).await;
    assert_eq!(told["told"], Value::Null);
    let why = told["why"].as_str().unwrap();
    assert!(why.contains("its host needed an update"), "{why}");
}
