//! What agents get of the files that people add to prompts.

use std::{collections::HashSet, fs, io::Write};

use super::*;
use base64::{Engine, prelude::BASE64_STANDARD};
use flate2::{Compression, Crc, write::ZlibEncoder};
use support::{Peak, browser::sent_file};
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

    pub(super) async fn prompt_with(&self, session: &str, text: &str, files: &[Uuid]) {
        let prompt = json!({ "text": text, "files": files });
        let path = format!("{session}/prompts");
        done(self.home.riley.post(&path, prompt).await).await;
    }

    /// Whether the server still has something of a file.
    fn waits(&self) -> bool {
        let folder = self.home.database.waiting_files();
        fs::read_dir(folder).unwrap().count() != 0
    }

    /// Changes the only file that waits.
    fn damage(&self, contents: Option<&[u8]>) {
        let folder = self.home.database.waiting_files();
        let [file] = &fs::read_dir(folder).unwrap().collect::<Vec<_>>()[..] else {
            panic!("there isn't one file");
        };
        let path = file.as_ref().unwrap().path();
        match contents {
            Some(contents) => fs::write(path, contents).unwrap(),
            None => fs::remove_file(path).unwrap(),
        }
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
    assert!(!place.waits());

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
    // As a recording from a phone.
    let contents: Vec<u8> = (0..199 * MB).map(|n| (n % 251) as u8).collect();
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
    let peak = Peak::of(&place.home.server.process);
    place.home.start_worker_again().await;

    let entries = allowed_turn(&place, &session, 0).await;
    let most = peak.so_far();
    assert!((1..150 * MB as u64).contains(&most), "{most}");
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
    assert!(!place.waits());
}

/// The server is updated before a sandbox was ready for them. Until then, files of prompts were in
/// the database.
#[tokio::test]
async fn files_that_waited_in_the_database_reach_their_agent() {
    let mut place = Place::new().await;
    let contents: Vec<u8> = (0..3 * MB + 1).map(|n| (n % 251) as u8).collect();
    let files = [
        sent_file(&place.home.riley, "large.bin", contents.clone()).await,
        sent_file(&place.home.riley, "small", "small").await,
        sent_file(&place.home.riley, "empty", "").await,
    ];
    let prompt = "shell: cd .swarm-files/*/ && cat small && wc -c * && od -An -tx1 -j3145720 large.bin\nsay: Read";
    let session = place.start_with(prompt, &files, json!({})).await;
    place.home.kill_worker().await;
    place.home.server.process.kill().await.unwrap();

    let database = &place.home.database;
    let waiting = "prompt_files WHERE saved_as IS NULL AND prompt_id IS NOT NULL";
    assert_eq!(database.count(waiting).await, "3");
    database.keep_files_inside().await;
    // As if the first try had ended in the middle of a file, and just after another one.
    let attempts = "SELECT string_agg(attempt::text, ' ' ORDER BY position) FROM prompt_files";
    let attempts = database.text(attempts).await;
    for attempt in attempts.split(' ').take(2) {
        let half = vec![7; MB / 2];
        fs::write(database.waiting_files().join(attempt), half).unwrap();
    }
    // The host is there before the files are where they belong, and has to wait.
    let held = database
        .hold("LOCK TABLE prompt_file_parts IN ACCESS EXCLUSIVE MODE")
        .await;
    let home = &mut place.home;
    (home.worker, home.worker_files.log) = home.worker_files.run_logged();
    let release = async {
        sleep(Duration::from_secs(8)).await;
        drop(held);
    };
    tokio::join!(place.home.start_server_again(), release);

    let entries = allowed_turn(&place, &session, 0).await;
    assert_eq!(of(&entries, "prompt").len(), 1);
    let read = of(&entries, "result")[0]["text"].as_str().unwrap();
    let last = contents[3_145_720..]
        .iter()
        .map(|byte| format!("{byte:02x}"));
    let last = last.collect::<Vec<_>>().join(" ");
    for expected in ["small", "3145729 large.bin", "0 empty", &last] {
        assert!(read.contains(expected), "{expected}: {read}");
    }
    assert!(!place.waits());
    assert_eq!(place.home.database.count("prompt_file_parts").await, "0");
}

#[tokio::test]
async fn a_prompt_whose_files_dont_fit_says_so() {
    let place = Place::new().await;
    let riley = &place.home.riley;
    // Root could write to every folder.
    let ordinary = json!({ "root": false });
    done(place.home.alex.patch(&place.home.settings, ordinary).await).await;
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
    for damage in [Some(&[1; 30][..]), Some(&b"short"[..]), None] {
        let file = sent_file(riley, "photo.png", "x").await;
        place.damage(damage);
        place
            .prompt_with(&session, "say: Never said", &[file])
            .await;
        let entries = until(&place, &session, after, |entries| {
            !of(entries, "dropped").is_empty()
        })
        .await;
        let reason = of(&entries, "dropped")[0]["problem"].as_str().unwrap();
        assert_eq!(reason, "The server can't read its files any more.");
        after = last_number(&entries);
    }
    // The session goes on.
    let file = sent_file(riley, "photo.png", "x").await;
    place.prompt_with(&session, "say: Better", &[file]).await;
    let entries = turn(&place, &session, after).await;
    assert_eq!(of(&entries, "text")[0]["text"], "Better");
}

/// A gray picture, which differs by its shade.
pub(super) fn png(width: u32, height: u32, shade: u8) -> Vec<u8> {
    let mut row = vec![shade; width as usize + 1];
    row[0] = 0;
    let mut pixels = ZlibEncoder::new(Vec::new(), Compression::fast());
    for _ in 0..height {
        pixels.write_all(&row).unwrap();
    }
    let head = [
        &width.to_be_bytes()[..],
        &height.to_be_bytes(),
        &[8, 0, 0, 0, 0],
    ]
    .concat();
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    let parts = [
        ("IHDR", head),
        ("IDAT", pixels.finish().unwrap()),
        ("IEND", vec![]),
    ];
    for (kind, data) in parts {
        let body = [kind.as_bytes(), &data].concat();
        let mut sum = Crc::new();
        sum.update(&body);
        png.extend((data.len() as u32).to_be_bytes());
        png.extend(body);
        png.extend(sum.sum().to_be_bytes());
    }
    png
}

/// The pictures in what the AI service heard last, as they arrived there.
pub(super) fn pictures(place: &Place) -> Vec<Vec<u8>> {
    let asked = place.last_question();
    let parts = asked.split(";base64,").skip(1);
    let data = parts.map(|part| part.split('"').next().unwrap());
    data.map(|data| BASE64_STANDARD.decode(data).unwrap())
        .collect()
}

/// How many different pictures the AI service got in all, and how many at most in one question.
pub(super) fn arrived(place: &Place) -> (usize, usize) {
    let mut different = HashSet::new();
    let mut most = 0;
    for (_, question) in place.asked.all() {
        let question = question.to_string();
        let parts = question.split(";base64,").skip(1);
        let data = parts.map(|part| part.split('"').next().unwrap().to_owned());
        let shown: Vec<_> = data.collect();
        most = most.max(shown.len());
        different.extend(shown);
    }
    (different.len(), most)
}

#[tokio::test]
async fn an_agent_sees_pictures() {
    let place = Place::new().await;
    let riley = &place.home.riley;
    let small = png(64, 48, 10);
    let heic = b"\0\0\0\x18ftypheic\0\0\0\0mif1heic".to_vec();
    let files = [
        sent_file(riley, "shot one.png", small.clone()).await,
        // Its name doesn't matter.
        sent_file(riley, "photo", png(3000, 1500, 20)).await,
        sent_file(riley, "huge.png", png(6000, 5000, 30)).await,
        sent_file(riley, "damaged.png", png(64, 48, 40)[..60].to_vec()).await,
        sent_file(riley, "phone.heic", heic).await,
        sent_file(riley, "fake.png", "just words").await,
    ];
    let session = place.start_with("say: Seen", &files, json!({})).await;
    let first = turn(&place, &session, 0).await;
    let listed = &of(&first, "prompt")[0]["files"];
    let kinds: Vec<_> = listed
        .as_array()
        .unwrap()
        .iter()
        .map(|file| (file["name"].as_str().unwrap(), file["picture"].as_str()))
        .collect();
    let expected = [
        ("shot one.png", Some("shown")),
        ("photo", Some("shown")),
        ("huge.png", Some("large")),
        ("damaged.png", Some("damaged")),
        ("phone.heic", Some("kind")),
        ("fake.png", None),
    ];
    assert_eq!(kinds, expected);
    assert_eq!(listed[0]["bytes"], small.len());

    // The service gets them as large as it takes, and hears where all of them are.
    let seen = pictures(&place);
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[0], small);
    // The height and width of a JPEG.
    let size = [&[0xff, 0xc0, 0, 17, 8][..], &[3, 232, 7, 208]].concat();
    assert!(seen[1].windows(size.len()).any(|part| part == size));
    let asked = place.last_question();
    let names = ["shot%20one.png", "shot one.png"];
    assert!(names.iter().any(|name| asked.contains(name)), "{asked}");
    for name in ["photo", "huge.png", "damaged.png", "phone.heic", "fake.png"] {
        assert!(asked.contains(&format!("/{name}")), "{name}: {asked}");
    }
    assert!(asked.contains("too many pixels") && asked.contains("make a copy as a JPEG"));

    // An agent that opens a huge one by itself doesn't take the daemon down either.
    place
        .prompt(&session, "shell: ls -d /workspace/.swarm-files/*/huge.png")
        .await;
    let second = allowed_turn(&place, &session, last_number(&first)).await;
    let path = of(&second, "result")[0]["text"].as_str().unwrap();
    let path = path.split_whitespace().next().unwrap();
    place
        .prompt(&session, &format!("read: {path}\nsay: Alive"))
        .await;
    let third = turn(&place, &session, last_number(&second)).await;
    let read = of(&third, "result")[0]["text"].as_str().unwrap();
    assert!(read.contains("1 image omitted"), "{read}");
    assert_eq!(of(&third, "text")[0]["text"], "Alive");
}

/// Older daemons take every prompt, and would leave out the files without a word.
const NO_FILES: &str = r#"
import { Server as WithoutFiles } from "node:http"
{
    const emit = WithoutFiles.prototype.emit
    WithoutFiles.prototype.emit = function (name, request, response) {
        if (name === "request" && request.url.endsWith("/prompts-with-files"))
            return response.writeHead(404).end()
        return emit.apply(this, arguments)
    }
}
"#;

#[tokio::test]
async fn an_older_worker_never_loses_files_silently() {
    let daemon = usage::changed_daemon(NO_FILES);
    let folder = daemon.path().to_str().unwrap();
    let place = Place::with("", &[("SWARM_HELPER_DIR", folder)]).await;
    let riley = &place.home.riley;
    let refused = async |session: &str, after: i64| {
        let entries = until(&place, session, after, |entries| {
            !of(entries, "dropped").is_empty()
        })
        .await;
        let problem = of(&entries, "dropped")[0]["problem"].as_str().unwrap();
        assert!(problem.contains("update the worker"), "{problem}");
        assert_eq!(of(&entries, "prompt")[0]["files"][0]["name"], "notes.txt");
        assert!(of(&entries, "started").is_empty(), "{entries:?}");
        assert_eq!(place.home.database.count("prompt_files").await, "0");
        last_number(&entries)
    };
    // As the first prompt, and in a session that goes on without files.
    let file = sent_file(riley, "notes.txt", "x").await;
    let session = place.start_with("say: Never", &[file], json!({})).await;
    let mut after = refused(&session, 0).await;
    place.prompt(&session, "say: Without").await;
    let entries = turn(&place, &session, after).await;
    assert_eq!(of(&entries, "text")[0]["text"], "Without");
    after = last_number(&entries);
    let file = sent_file(riley, "notes.txt", "x").await;
    place.prompt_with(&session, "say: Never", &[file]).await;
    refused(&session, after).await;
}

/// Making one of these smaller takes almost half of the daemon's memory, and one daemon has all
/// sessions of a person. So they wait for each other, also with one that an agent reads itself.
#[tokio::test]
async fn large_pictures_take_turns() {
    let place = Place::new().await;
    let large = async |shade: u8| {
        let picture = png(5000, 5000, shade);
        sent_file(&place.home.riley, "large.png", picture).await
    };
    let list = "shell: ls -d /workspace/.swarm-files/*/large.png";
    let reads = place.start_with(list, &[large(10).await], json!({})).await;
    let first = allowed_turn(&place, &reads, 0).await;
    let path = of(&first, "result")[0]["text"].as_str().unwrap().trim();
    let mut sessions = vec![(reads.clone(), last_number(&first))];
    for _ in 0..2 {
        let session = place.start("say: Ready").await;
        let after = last_number(&turn(&place, &session, 0).await);
        sessions.push((session, after));
    }
    let daemon = place.daemon().await;
    let started = ["inspect", "-f", "{{.State.StartedAt}}", &daemon];
    let before = docker(&started).await;

    let files = [large(20).await, large(30).await];
    let read = format!("read: {path}\nsay: Done");
    tokio::join!(
        place.prompt(&reads, &read),
        place.prompt_with(&sessions[1].0, "say: Done", &files[..1]),
        place.prompt_with(&sessions[2].0, "say: Done", &files[1..]),
    );
    let mut turns = Vec::new();
    for (session, after) in &sessions {
        turns.push(turn(&place, session, *after).await);
    }
    // Without memory it would have ended, and started again by itself.
    let events = ["exec", &daemon, "cat", "/sys/fs/cgroup/memory.events"];
    let events = docker(&events).await;
    assert!(events.contains("oom_kill 0"), "{events}");
    assert_eq!(docker(&started).await, before);
    for (number, entries) in turns.iter().enumerate() {
        assert_eq!(of(entries, "text")[0]["text"], "Done", "{entries:?}");
        if number == 0 {
            let read = of(entries, "result")[0]["text"].as_str().unwrap();
            assert!(!read.contains("omitted"), "{read}");
        } else {
            let file = &of(entries, "prompt")[0]["files"][0];
            assert_eq!(file["picture"], "shown");
        }
    }
    // The agent that read one had it in its prompt too.
    assert_eq!(arrived(&place), (3, 2));
}

/// OpenCode sends all pictures of a session in each turn, so one of them could end it for good.
#[tokio::test]
async fn a_refused_picture_ends_no_session() {
    let place = Place::new().await;
    let riley = &place.home.riley;
    let (good, bad) = (png(64, 48, 10), png(64, 48, 99));
    let file = sent_file(riley, "good.png", good.clone()).await;
    let session = place.start_with("say: One", &[file], json!({})).await;
    let first = turn(&place, &session, 0).await;
    assert!(of(&first, "retry").is_empty());

    let refused = BASE64_STANDARD.encode(&bad);
    place.asked.3.lock().unwrap().push(refused);
    let file = sent_file(riley, "bad.png", bad).await;
    place.prompt_with(&session, "say: Two", &[file]).await;
    let second = turn(&place, &session, last_number(&first)).await;
    let retries = of(&second, "retry");
    assert_eq!(retries.len(), 1, "{second:?}");
    let problem = retries[0]["problem"].as_str().unwrap();
    assert!(problem.starts_with("Could not process image"), "{problem}");
    assert_eq!(retries[0]["pictures"], true);
    assert_eq!(of(&second, "text")[0]["text"], "Two");
    assert_eq!(pictures(&place), std::slice::from_ref(&good));
    let asked = place.last_question();
    assert!(
        asked.contains("/bad.png\\n\\n[A picture was here"),
        "{asked}"
    );

    // It stays out from now on.
    place.prompt(&session, "say: Three").await;
    let third = turn(&place, &session, last_number(&second)).await;
    assert!(of(&third, "retry").is_empty());

    // What the service refuses for another reason costs the agent no picture.
    place.prompt(&session, "reject: No such thing").await;
    let fourth = turn(&place, &session, last_number(&third)).await;
    let ended = of(&fourth, "ended")[0]["problem"].as_str().unwrap();
    assert!(ended.contains("No such thing"), "{ended}");
    place.prompt(&session, "say: Five").await;
    let fifth = turn(&place, &session, last_number(&fourth)).await;
    assert_eq!(of(&fifth, "text")[0]["text"], "Five");
    assert_eq!(pictures(&place), [good]);
}

/// Nobody knows that before its service says so.
#[tokio::test]
async fn a_model_that_cannot_see_still_gets_the_files() {
    let place = Place::new().await;
    place.asked.3.lock().unwrap().push("image_url".into());
    let mut after = 0;
    let mut session = String::new();
    for name in ["one.png", "two.png"] {
        let file = sent_file(&place.home.riley, name, png(64, 48, 10)).await;
        let prompt = format!("shell: ls .swarm-files/*/{name}\nsay: Found");
        if session.is_empty() {
            session = place.start_with(&prompt, &[file], json!({})).await;
        } else {
            place.prompt_with(&session, &prompt, &[file]).await;
        }
        let entries = allowed_turn(&place, &session, after).await;
        after = last_number(&entries);
        assert!(of(&entries, "result")[0]["text"].to_string().contains(name));
        assert_eq!(of(&entries, "text")[0]["text"], "Found");
    }
    assert!(pictures(&place).is_empty());
}
