//! Keys that are ordinary words, because services that need none take any.

use super::{
    delegations::texts,
    shared::{Laptop, results},
    *,
};

/// Each is also a word of our own, in what an agent daemon says.
const WORDS: [&str; 4] = ["thinking", "commands", "sessions", "completed"];

impl Place {
    /// Adds a connection with this key, and uses it for new sessions. The agent daemon only knows the
    /// keys of those that sessions use.
    async fn use_key(&mut self, key: &str) {
        let new = json!({
            "name": key, "provider": "compatible", "address": "https://model.test/v1", "key": key
        });
        let added = done(self.home.riley.post("/ai-connections", new).await).await;
        self.connection = added["id"].as_str().unwrap().into();
        let change = "UPDATE ai_connections SET address = 'http://model.test/v1'
             WHERE address IS NOT NULL";
        self.home.database.run(change).await;
    }
}

#[tokio::test]
async fn an_ordinary_word_as_key_only_disappears_from_free_text() {
    let mut place = Place::new().await;
    for word in WORDS {
        place.use_key(word).await;
    }
    let all = place.home.riley.json("/ai-connections").await;
    let used = all.as_array().unwrap().iter();
    let used = used.filter(|one| one["name"] != "Work");
    // One session for each, so that the agent daemon knows all of them too.
    for connection in used {
        place.connection = connection["id"].as_str().unwrap().into();
        place.asked.hold(true);
        let prompt = "background: echo commands; sleep 600\nthink: My sessions |are done";
        let session = place.start(prompt).await;
        let question = asks(&place, &session, 0).await;
        let answer = json!({ "answer": "once" });
        done(
            place
                .home
                .riley
                .post(&path(&session, &question), answer)
                .await,
        )
        .await;
        // Someone watches while the agent thinks. What it wrote so far comes first, and then the rest
        // for the same ID.
        let is_thinking = |entries: &[Value]| {
            let begun = of(entries, "writing").into_iter();
            let begun = begun.flat_map(|one| one["texts"].as_array().unwrap());
            let all = begun.chain(of(entries, "more"));
            let all = all.filter(|one| one["id"].as_str().unwrap().starts_with("thinking-msg_"));
            let texts: String = all.map(|one| one["text"].as_str().unwrap()).collect();
            texts == "My [key removed] "
        };
        until(&place, &session, 0, is_thinking).await;
        let mut followed = place.home.riley.get(&format!("{session}/entries")).await;
        let mut shown = String::new();
        while !shown.contains("\"writing\"") {
            let chunk = timeout(Duration::from_secs(20), followed.chunk()).await;
            shown += &String::from_utf8_lossy(&chunk.unwrap().unwrap().unwrap());
        }
        place.asked.hold(false);
        while !shown.contains("\"ended\"") {
            let chunk = timeout(Duration::from_secs(20), followed.chunk()).await;
            shown += &String::from_utf8_lossy(&chunk.unwrap().unwrap().unwrap());
        }
        // The rest of the thought found its beginning.
        assert!(shown.contains("\"more\""), "{shown}");

        let entries = turn(&place, &session, 0).await;
        let thought = of(&entries, "thinking")[0];
        assert_eq!(thought["text"], "My [key removed] are done", "{thought}");
        assert!(
            thought["id"].as_str().unwrap().starts_with("thinking-msg_"),
            "{thought}"
        );
        assert_eq!(
            of(&entries, "input")[0]["input"]["command"],
            "echo [key removed]; sleep 600"
        );
        assert_eq!(texts(&entries), ["Thought"]);
        // The server knows what still runs.
        let running = format!(
            "SELECT string_agg(command, '') FROM session_commands WHERE session_id = '{}'",
            id(&session)
        );
        let running = place.home.database.text(&running).await;
        assert_eq!(running, "echo [key removed]; sleep 600");
    }
}

#[tokio::test]
async fn agents_go_on_without_a_key_that_nobody_needs() {
    let mut place = Place::new().await;
    place.use_key("password").await;
    let last_key = |place: &Place| place.asked.all().last().unwrap().0.clone();
    let session = place.start("say: Your password").await;
    let first = turn(&place, &session, 0).await;
    assert_eq!(texts(&first), ["Your [key removed]"]);
    assert_eq!(last_key(&place), "Bearer password");

    // Riley says so while the agent daemon has the key.
    let riley = &place.home.riley;
    let key = format!("/ai-connections/{}/key", place.connection);
    done(riley.delete(&key).await).await;
    place.prompt(&session, "say: My password").await;
    let second = turn(&place, &session, last_number(&first)).await;
    assert_eq!(texts(&second), ["My password"]);
    assert_eq!(last_key(&place), "");
    // The other key of Riley's still disappears.
    place.prompt(&session, "say: Not <key> though").await;
    let third = turn(&place, &session, last_number(&second)).await;
    assert_eq!(texts(&third), ["Not [key removed] though"]);

    // The same for one that never had a key.
    let new = json!({
        "name": "Own", "provider": "compatible", "address": "https://model.test/v1", "key": "",
        "needsNoKey": true
    });
    let added = done(riley.post("/ai-connections", new).await).await;
    let change = "UPDATE ai_connections SET address = 'http://model.test/v1'
         WHERE address IS NOT NULL";
    place.home.database.run(change).await;
    place.connection = added["id"].as_str().unwrap().into();
    let session = place.start("say: Hello").await;
    assert_eq!(texts(&turn(&place, &session, 0).await), ["Hello"]);
    assert_eq!(last_key(&place), "");
}

#[tokio::test]
async fn a_key_that_nobody_needs_is_gone_even_if_the_host_never_comes_back() {
    let mut place = Place::new().await;
    place.use_key("completed").await;
    let ended = place.connection.clone();
    let other = turn(&place, &place.start("say: Hello").await, 0).await;
    assert_eq!(texts(&other), ["Hello"]);
    place.use_key("password").await;
    let kept = place.connection.clone();
    let session = place.start("say: Your password").await;
    let first = turn(&place, &session, 0).await;
    assert_eq!(texts(&first), ["Your [key removed]"]);

    place.home.kill_worker().await;
    let riley = &place.home.riley;
    for connection in [&ended, &kept] {
        done(
            riley
                .delete(&format!("/ai-connections/{connection}/key"))
                .await,
        )
        .await;
    }
    // Nor does the server keep it for what the agent may still say, as it does with a key that
    // someone disconnects.
    done(riley.delete(&format!("/ai-connections/{ended}")).await).await;
    let database = &place.home.database;
    let left = "ai_connections WHERE api_key IS NOT NULL AND name <> 'Work'";
    assert_eq!(database.count(left).await, "0");
    assert_eq!(database.count("ended_ai_keys").await, "0");

    // If it does come back, the agent daemon forgets the key before anything else.
    place.home.start_worker_again().await;
    place.prompt(&session, "say: My password").await;
    let second = turn(&place, &session, last_number(&first)).await;
    assert_eq!(texts(&second), ["My password"]);
    assert_eq!(place.asked.all().last().unwrap().0, "");
}

#[tokio::test]
async fn a_shared_tool_never_gets_an_input_that_was_changed() {
    let mut place = Place::new().await;
    // The agent daemon only knows the second one, so the server has to find the first.
    place.use_key("completed").await;
    place.use_key("password").await;
    let laptop = Laptop::new(&place, &place.home.riley, "Laptop").await;
    laptop.share().await;
    let steps = [
        r#"shared_browser_open: {"text": "It is completed"}"#,
        r#"shared_browser_open: {"password": 1}"#,
        // What an older agent daemon makes of a key.
        r#"shared_browser_open: {"text": "It is [key removed]"}"#,
        r#"shared_browser_open: {"text": "It is done"}"#,
        "say: Done",
    ];
    let session = place.start(&steps.join("\n")).await;
    // Nobody is asked about the others.
    let question = laptop.asks(&place, &session, 0).await;
    assert_eq!(question["input"], json!({ "text": "It is done" }));
    done(
        place
            .home
            .riley
            .post(&path(&session, &question), json!({ "answer": "once" }))
            .await,
    )
    .await;
    let call = laptop.call().await;
    assert_eq!(call["input"], json!({ "text": "It is done" }));
    let given = json!({ "content": [{ "type": "text", "text": "Opened" }] });
    let give = format!("/sharing/results/{}", call["id"].as_str().unwrap());
    done(laptop.post(&give, given).await).await;
    let entries = turn(&place, &session, 0).await;
    assert_eq!(of(&entries, "asks").len(), 1);
    let results = results(&entries);
    let why = "Nothing happened, because this has an AI key or another login in it";
    for refused in &results[..3] {
        assert!(refused.contains(why), "{results:?}");
    }
    assert_eq!(results[3], "Opened");
    // The agent hears it too, so that it can do something else.
    assert!(place.last_question().contains(why));
}
