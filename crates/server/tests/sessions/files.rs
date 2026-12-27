//! What agents get of the files that people add to prompts.

use super::*;
use support::browser::sent_file;
use uuid::Uuid;

const MB: usize = 1 << 20;

impl Place {
    /// Starts a session with files, in a sandbox of its own unless there is more to say.
    async fn start_with(&self, prompt: &str, files: &[Uuid], more: Value) -> String {
        let mut new = self.new_session(prompt);
        new["files"] = json!(files);
        let fields = more.as_object().unwrap().clone();
        new.as_object_mut().unwrap().extend(fields);
        let added = done(self.home.riley.post("/sessions", new).await).await;
        format!("/sessions/{}", added["id"].as_str().unwrap())
    }

    async fn prompt_with(&self, session: &str, text: &str, files: &[Uuid]) {
        let prompt = json!({ "text": text, "files": files });
        let path = format!("{session}/prompts");
        done(self.home.riley.post(&path, prompt).await).await;
    }

    /// Whether the server still has something of a file.
    async fn waits(&self) -> bool {
        self.home.database.count("prompt_file_parts").await != "0"
    }
}

#[tokio::test]
async fn an_agent_gets_the_files_of_a_prompt() {
    let (place, host) = Place::with_git().await;
    let riley = &place.home.riley;
    let files = [("a.txt", "a"), (".gitignore", "made")];
    host.commit("shop", "main", &files).await;
    let sandbox = place.home.set_up_machine().await;
    let more = json!({
        "sandboxId": id(&sandbox), "repository": format!("https://{}/shop", git::NAME)
    });
    let files = [
        sent_file(riley, "my notes.log", "planted line\n").await,
        sent_file(riley, "my notes.log", vec![7; 3 * MB]).await,
        sent_file(riley, "../\u{202e}up\n", "odd").await,
    ];
    let prompt = "shell: cd .swarm-files/*/ && cat 'my notes.log' && wc -c * .[.]*\nsay: Read";
    let session = place.start_with(prompt, &files, more).await;
    let first = allowed_turn(&place, &session, 0).await;
    let read = of(&first, "result")[0]["text"].as_str().unwrap();
    for expected in ["planted line", "3145728 my notes (1).log", "3 ..__up_"] {
        assert!(read.contains(expected), "{expected}: {read}");
    }
    assert!(!place.waits().await);

    // The prompt says where they are, and the history only what Riley wrote.
    let text = of(&first, "prompt")[0]["text"].as_str().unwrap();
    assert_eq!(text, prompt);
    let asked = place.last_question();
    let folder = format!("/workspace/{}/.swarm-files/msg_", id(&session));
    let path = asked.split("Attached file: ").nth(1).unwrap();
    let path = path.split("\\n").next().unwrap();
    assert!(
        path.starts_with(&folder) && path.ends_with("/my notes.log"),
        "{path}"
    );
    assert!(
        asked.contains("13 bytes. Its contents aren't shown"),
        "{asked}"
    );

    // Its tools can open them without asking, in later turns too.
    let file = sent_file(riley, "more.csv", "1,2,planted").await;
    let prompt = format!("read: {path}\nshell: cat .swarm-files/*/more.csv\nsay: Both");
    place.prompt_with(&session, &prompt, &[file]).await;
    let second = until(&place, &session, last_number(&first), |entries| {
        !of(entries, "asks").is_empty()
    })
    .await;
    let read = of(&second, "result")[0];
    assert_eq!(read["failed"], false, "{read}");
    assert!(read["text"].to_string().contains("planted line"), "{read}");
    allow(&place, &session, of(&second, "asks")[0]).await;
    let second = turn(&place, &session, last_number(&first)).await;
    assert!(
        of(&second, "result")[1]["text"]
            .to_string()
            .contains("1,2,planted")
    );

    // They aren't part of what changed, and nothing of the repository did for them.
    assert_eq!(place.changes(&session).await, json!([]));
    let status = format!(
        "cd /workspace/{}; git status --porcelain; cat .gitignore; git diff --no-index \
         /dev/null .git/info/exclude | grep -c swarm",
        id(&session)
    );
    let status = format!("{status}; true");
    assert_eq!(place.home.inside(&sandbox, &status).await, "made0");
    let unsaved = async || {
        let sessions = riley.json(&format!("{sandbox}/sessions")).await;
        let all = sessions.as_array().unwrap().iter();
        all.map(|one| one["unsaved"]["files"].as_i64().unwrap())
            .collect::<Vec<_>>()
    };
    assert_eq!(unsaved().await, [0]);
    // But what an agent puts next to them counts, with and without a repository.
    let own = async |session: &str| {
        let add = format!(
            "cd /workspace/{}/.swarm-files; mkdir own; touch own/x msg_x",
            id(session)
        );
        place.home.inside(&sandbox, &add).await;
    };
    own(&session).await;
    assert_eq!(unsaved().await, [2]);
    let file = sent_file(riley, "plain.txt", "x").await;
    let more = json!({ "sandboxId": id(&sandbox) });
    let plain = place.start_with("say: Hello", &[file], more).await;
    turn(&place, &plain, 0).await;
    let mut counts = unsaved().await;
    counts.sort_unstable();
    assert_eq!(counts, [0, 2]);
    own(&plain).await;
    assert_eq!(unsaved().await, [2, 2]);
    done(riley.delete(&plain).await).await;

    // Nobody else learns anything about them, and they go with the session.
    let log = place.home.server.log() + &place.home.worker_files.log.text();
    let events = format!("{:?}", audit(&place.home.alex).await);
    for planted in ["notes", "planted", "more.csv"] {
        assert!(
            !log.contains(planted) && !events.contains(planted),
            "{planted}"
        );
    }
    done(riley.delete(&session).await).await;
    place.host_deleted_all().await;
    let gone = async {
        while !place
            .home
            .inside(&sandbox, "ls -A /workspace")
            .await
            .is_empty()
        {
            sleep(Duration::from_millis(100)).await;
        }
    };
    timeout(Duration::from_secs(20), gone).await.unwrap();
}

/// Whatever restarts in the meantime, the agent gets the prompt once and with all of its files.
#[tokio::test]
async fn files_arrive_whole_after_an_interruption() {
    let mut place = Place::new().await;
    let contents: Vec<u8> = (0..19 * MB).map(|n| (n % 251) as u8).collect();
    let large = sent_file(&place.home.riley, "large.bin", contents.clone()).await;
    let small = sent_file(&place.home.riley, "small", "small").await;
    let prompt = "shell: cat .swarm-files/*/small; md5sum .swarm-files/*/large.bin\nsay: Read";
    let session = place.start_with(prompt, &[small, large], json!({})).await;
    // The first is there, so the second is on its way.
    let half = "SELECT count(*)::text FROM prompt_files WHERE saved_as IS NOT NULL";
    let started = async {
        while place.home.database.text(half).await == "0" {
            sleep(Duration::from_millis(10)).await;
        }
    };
    timeout(Duration::from_secs(60), started).await.unwrap();
    place.home.server.process.kill().await.unwrap();
    println!(
        "saved before the restart: {}",
        place.home.database.text(half).await
    );
    place.home.start_server_again().await;
    place.home.kill_worker().await;
    place.home.start_worker_again().await;

    let entries = allowed_turn(&place, &session, 0).await;
    assert_eq!(of(&entries, "prompt").len(), 1);
    let read = of(&entries, "result")[0]["text"].as_str().unwrap();
    let sandbox = place.sandbox(&session).await;
    let sum = place
        .home
        .inside(&sandbox, "md5sum .swarm-files/*/large.bin | cut -c1-32")
        .await;
    assert!(read.starts_with("small") && read.contains(&sum), "{read}");
    let size = "wc -c < $(echo .swarm-files/*/large.bin); ls -A .swarm-files/*/";
    let size = place.home.inside(&sandbox, size).await;
    assert_eq!(size, format!("{}\nlarge.bin\nsmall", contents.len()));
    // The same bytes in the same places.
    let sample = "tail -c 1000001 .swarm-files/*/large.bin | head -c 3 | od -An -tu1";
    let sample = place.home.inside(&sandbox, sample).await;
    let at = contents.len() - 1_000_001;
    let expected: Vec<_> = contents[at..at + 3].iter().map(u8::to_string).collect();
    assert_eq!(sample.split_whitespace().collect::<Vec<_>>(), expected);
    assert!(!place.waits().await);
}

#[tokio::test]
async fn a_prompt_whose_files_dont_fit_says_so() {
    let place = Place::new().await;
    let riley = &place.home.riley;
    let session = place.start("say: Hello").await;
    let first = turn(&place, &session, 0).await;
    let sandbox = place.sandbox(&session).await;
    place.home.inside(&sandbox, "chmod 555 /workspace").await;
    let file = sent_file(riley, "photo.png", "x").await;
    place
        .prompt_with(&session, "say: Never said", &[file])
        .await;
    let after = last_number(&first);
    let entries = until(&place, &session, after, |entries| {
        !of(entries, "dropped").is_empty()
    })
    .await;
    let problem = "You don't have permission to use photo.png.";
    assert_eq!(of(&entries, "dropped")[0]["problem"], problem);
    assert_eq!(place.home.database.count("prompt_files").await, "0");

    // Nor does it wait for what can't be read any more.
    place.home.inside(&sandbox, "chmod 755 /workspace").await;
    let mut after = last_number(&entries);
    for (damage, problem) in [
        (
            "UPDATE prompt_file_parts SET contents = 'x'",
            "can't read its files any more",
        ),
        (
            "DELETE FROM prompt_file_parts",
            "photo.png didn't arrive whole",
        ),
    ] {
        let file = sent_file(riley, "photo.png", "x").await;
        place.home.database.run(damage).await;
        place
            .prompt_with(&session, "say: Never said", &[file])
            .await;
        let entries = until(&place, &session, after, |entries| {
            !of(entries, "dropped").is_empty()
        })
        .await;
        let reason = of(&entries, "dropped")[0]["problem"].as_str().unwrap();
        assert!(reason.contains(problem), "{reason}");
        after = last_number(&entries);
    }
    // The session goes on.
    let file = sent_file(riley, "photo.png", "x").await;
    place.prompt_with(&session, "say: Better", &[file]).await;
    let entries = turn(&place, &session, after).await;
    assert_eq!(of(&entries, "text")[0]["text"], "Better");
}
