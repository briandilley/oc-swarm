//! Looking through, downloading and uploading the files of a real sandbox.

mod support;

use std::{convert::Infallible, time::Duration};

use axum::body::Bytes;
use ed25519_dalek::SigningKey;
use futures_util::{Stream, StreamExt, future::join_all, stream};
use http_body_util::StreamBody;
use hyper::body::Frame;
use reqwest::{Body, Response, StatusCode, header};
use serde_json::{Value, json};
use support::{
    Server, TestDatabase,
    browser::{
        Browser, PASSWORD, add_machine, audit, done, invite, person, refused, set_access, set_up,
    },
    home::{Home, id},
    worker::{FakeWorker, add_host, create_code},
};
use swarm_protocol::{
    streams,
    v1::{
        Backend, HelperReply, HelperRequest, OpenSandbox, Opened, Packed,
        helper_reply::Body as Reply,
    },
};
use tokio::{
    sync::{mpsc, watch},
    time::{Instant, sleep, timeout},
};
use uuid::Uuid;

const IMAGE: &str = "alpine:3.20";

async fn home() -> (Home, String) {
    let home = Home::new().await;
    home.use_image(IMAGE).await;
    let sandbox = home.create("Tests").await;
    home.wait_until(&sandbox, "running").await;
    (home, sandbox)
}

/// Sends a file the way a page does.
async fn upload(by: &Browser, sandbox: &str, query: &str, body: impl Into<Body>) -> Response {
    let url = format!("{}/api{sandbox}/files?{query}", by.url);
    let request = by.client.post(url).header("sec-fetch-site", "same-origin");
    request.body(body).send().await.unwrap()
}

/// A file that arrives in parts, without saying how large it is.
fn in_parts(parts: impl Stream<Item = Vec<u8>> + Send + Sync + 'static) -> Body {
    Body::wrap(StreamBody::new(
        parts.map(|part| Ok::<_, Infallible>(Frame::data(Bytes::from(part)))),
    ))
}

fn names(listing: &Value) -> Vec<&str> {
    let entries = listing["entries"].as_array().unwrap().iter();
    entries
        .map(|entry| entry["name"].as_str().unwrap())
        .collect()
}

fn header<'a>(response: &'a Response, name: &str) -> &'a str {
    response.headers()[name].to_str().unwrap()
}

#[tokio::test]
async fn riley_looks_through_the_files() {
    let (home, sandbox) = home().await;
    let riley = &home.riley;
    home.inside(
        &sandbox,
        "mkdir -p src/deep .git; printf 'fn main() {}\\n' > src/main.rs; ln -s src/main.rs link; \
         touch .env \"$(printf 'odd\\377\\nname')\"; printf 'caf\\351' > latin; \
         printf '\\377\\376h\\0i\\0' > wide; head -c 2000 /dev/zero > zeros; \
         yes | head -c 1048577 > long; printf '<script>alert(1)</script>' > page.html; \
         printf '\\211PNG\\r\\n\\032\\n\\0\\0\\0\\rIHDR\\0\\0\\0\\001\\0\\0\\0\\002' > small.png; \
         printf '\\211PNG\\r\\n\\032\\n\\0\\0\\0\\rIHDR\\0\\0\\377\\377\\0\\0\\377\\377' > huge.png",
    )
    .await;
    let files = format!("{sandbox}/files");
    let all = riley.json(&format!("{files}?path=")).await;
    let expected = [
        "src",
        "huge.png",
        "latin",
        "link",
        "long",
        "odd\u{fffd}[U+000A]name",
        "page.html",
        "small.png",
        "wide",
        "zeros",
    ];
    assert_eq!(names(&all), expected);
    assert_eq!(
        (&all["hidden"], &all["total"], &all["more"]),
        (&json!(2), &json!(10), &json!(false))
    );
    // Many pages can show folders at once, and each has its turn.
    let folder = format!("{files}?path=");
    for one in join_all((0..30).map(|_| riley.json(&folder))).await {
        assert_eq!(names(&one), expected);
    }
    let link = &all["entries"][3];
    assert_eq!(
        (&link["kind"], &link["targetKind"]),
        (&json!("link"), &json!("file"))
    );
    assert_eq!(link["target"], "src/main.rs");

    // Its path leads to it, whatever is in its name.
    let odd = all["entries"][5]["path"].as_str().unwrap();
    assert_eq!(odd, "odd%FF%0Aname");
    let query = format!("{files}?path={}", odd.replace('%', "%25"));
    assert_eq!(riley.json(&query).await["file"]["kind"], "file");
    let hidden = riley
        .json(&format!("{files}?path=&hidden=true&search=E"))
        .await;
    assert_eq!(
        names(&hidden),
        [
            ".env",
            "huge.png",
            "odd\u{fffd}[U+000A]name",
            "page.html",
            "wide",
            "zeros"
        ]
    );
    let after = riley
        .json(&format!("{files}?path=&after=src&afterFolder=true"))
        .await;
    assert_eq!(names(&after), expected[1..]);
    let src = riley.json(&format!("{files}?path=/workspace/src")).await;
    assert_eq!(src["entries"][1]["path"], "/workspace/src/main.rs");

    let view = async |path: &str| riley.json(&format!("{files}/view?path={path}")).await;
    let main = view("link").await;
    assert_eq!(
        (&main["text"], &main["exact"]),
        (&json!("fn main() {}\n"), &json!(true))
    );
    let latin = view("latin").await;
    assert_eq!(
        (&latin["text"], &latin["exact"]),
        (&json!("caf\u{fffd}"), &json!(false))
    );
    assert_eq!(view("wide").await["text"], "hi");
    assert_eq!(view("page.html").await["text"], "<script>alert(1)</script>");
    assert_eq!(
        view("small.png").await["picture"],
        json!({ "width": 1, "height": 2 })
    );
    for (path, why) in [
        ("zeros", "neither text nor"),
        ("long", "up to 1 MB"),
        ("huge.png", "50 megapixels"),
    ] {
        let nothing = view(path).await["nothing"].to_string();
        assert!(nothing.contains(why), "{path}: {nothing}");
    }
    let picture = riley.get(&format!("{files}/picture?path=small.png")).await;
    assert_eq!(header(&picture, "content-type"), "image/png");
    assert_eq!(picture.bytes().await.unwrap().len(), 24);
    for path in ["page.html", "huge.png"] {
        let picture = riley.get(&format!("{files}/picture?path={path}")).await;
        refused(picture, StatusCode::UNPROCESSABLE_ENTITY).await;
    }

    let missing = riley.get(&format!("{files}?path=missing")).await;
    let reason = refused(missing, StatusCode::CONFLICT).await;
    assert_eq!(reason, "missing doesn't exist.");
    // Alex runs the server, but the files are Riley's.
    for path in [
        "?path=",
        "/view?path=latin",
        "/picture?path=small.png",
        "/download?path=latin",
    ] {
        let answer = home.alex.get(&format!("{files}{path}")).await;
        refused(answer, StatusCode::NOT_FOUND).await;
    }
    let body = json!({ "path": "", "hidden": false });
    let answer = home.alex.post(&format!("{sandbox}/downloads"), body).await;
    refused(answer, StatusCode::NOT_FOUND).await;
    let answer = upload(&home.alex, &sandbox, "path=&name=x", "x").await;
    refused(answer, StatusCode::NOT_FOUND).await;

    done(riley.patch(&sandbox, json!({ "running": false })).await).await;
    home.wait_until(&sandbox, "stopped").await;
    let reason = refused(
        riley.get(&format!("{files}?path=")).await,
        StatusCode::CONFLICT,
    )
    .await;
    assert_eq!(reason, "This sandbox isn't running.");
    // Only Riley knows what was in there.
    let events = format!("{:?}", audit(&home.alex).await);
    let log = home.server.log();
    for name in ["main.rs", "latin", "page.html", "missing"] {
        assert!(!events.contains(name) && !log.contains(name), "{name}");
    }
}

#[tokio::test]
async fn riley_downloads_a_file() {
    let (home, sandbox) = home().await;
    let riley = &home.riley;
    home.inside(
        &sandbox,
        "echo '<script>alert(1)</script>' > 'zo\u{eb} \"1\".html'; head -c 30000000 /dev/zero > large",
    )
    .await;
    let path = format!("{sandbox}/files/download");
    let page = riley.get(&format!("{path}?path=zo\u{eb} \"1\".html")).await;
    assert_eq!(page.status(), StatusCode::OK);
    assert_eq!(header(&page, "content-type"), "application/octet-stream");
    let save = "attachment; filename=\"zo_ _1_.html\"; filename*=UTF-8''zo%C3%AB%20%5F1%5F%2Ehtml";
    assert_eq!(header(&page, "content-disposition"), save);
    assert_eq!(header(&page, "x-content-type-options"), "nosniff");
    assert_eq!(header(&page, "cache-control"), "no-store");
    assert_eq!(header(&page, "cross-origin-resource-policy"), "same-origin");
    let rules: Vec<_> = page
        .headers()
        .get_all(header::CONTENT_SECURITY_POLICY)
        .iter()
        .collect();
    assert_eq!(rules.len(), 2);
    assert!(rules[0].to_str().unwrap().starts_with("default-src 'none'"));
    assert_eq!(rules[1], "sandbox");
    assert_eq!(page.content_length(), Some(26));
    assert_eq!(page.text().await.unwrap(), "<script>alert(1)</script>\n");
    let large = riley.get(&format!("{path}?path=large")).await;
    assert_eq!(large.bytes().await.unwrap().len(), 30_000_000);

    for site in ["cross-site", "same-site"] {
        let url = format!("{}/api{path}?path=large", riley.url);
        let request = riley.client.get(url).header("sec-fetch-site", site);
        refused(request.send().await.unwrap(), StatusCode::FORBIDDEN).await;
    }

    // Nobody takes half a file for a whole one.
    let half = riley.get(&format!("{path}?path=large")).await;
    home.inside(&sandbox, "echo > large").await;
    assert!(half.bytes().await.is_err());
}

#[tokio::test]
async fn riley_downloads_a_folder() {
    let (home, sandbox) = home().await;
    let riley = &home.riley;
    home.inside(
        &sandbox,
        "mkdir -p app/empty app/src app/.git; cd app; echo one > README; echo two > readme; \
         seq 1 100000 > src/numbers; echo '#!/bin/sh' > run; chmod +x run; echo key > .env; \
         ln -s /etc/passwd link; echo mine > 'NOT IN THIS DOWNLOAD.txt'",
    )
    .await;
    let downloads = format!("{sandbox}/downloads");
    let prepare = async |path: &str, hidden: bool| {
        let body = json!({ "path": path, "hidden": hidden });
        done(riley.post(&downloads, body).await).await
    };
    let ready = prepare("app", false).await;
    assert_eq!((&ready["files"], &ready["hidden"]), (&json!(5), &json!(1)));
    assert_eq!(ready["bytes"], 588_895 + 4 + 4 + 10 + 5);
    let left_out = json!([{ "name": "link", "why": "a link to /etc/passwd" }]);
    assert_eq!(
        (&ready["leftOut"], &ready["leftOutCount"]),
        (&left_out, &json!(1))
    );

    let path = format!("{downloads}/{}", ready["id"].as_str().unwrap());
    let progress = format!("{path}/progress");
    assert_eq!(riley.json(&progress).await["state"], "ready");
    // Nobody could say this before the download.
    home.inside(&sandbox, "ln -s nowhere app/late; echo made")
        .await;
    let answer = riley.get(&path).await;
    let save = "attachment; filename=\"app.zip\"; filename*=UTF-8''app%2Ezip";
    assert_eq!(header(&answer, "content-disposition"), save);
    let zip = answer.bytes().await.unwrap();
    let state = riley
        .wait_for(&progress, |state| state["state"] != "running")
        .await;
    let sent = json!({ "state": "done", "bytes": ready["bytes"], "leftOut": 2 });
    assert_eq!(state, sent);

    // Another program unpacks the same files.
    done(upload(riley, &sandbox, "path=&name=app.zip", zip).await).await;
    let script = "mkdir out; cd out; unzip -q ../app.zip; cd app; cmp README ../../app/README; \
        cmp src/numbers ../../app/src/numbers; cat 'readme (1)' 'NOT IN THIS DOWNLOAD.txt'; \
        ls -A; tail -n 2 'NOT IN THIS DOWNLOAD (1).txt'";
    let seen = home.inside(&sandbox, script).await;
    let expected = "two\nmine\nNOT IN THIS DOWNLOAD (1).txt\nNOT IN THIS DOWNLOAD.txt\nREADME\n\
        empty\nreadme (1)\nrun\nsrc\nlink: a link to /etc/passwd\n\
        Hidden files, which can contain saved logins.";
    assert_eq!(seen.trim(), expected);
    let with_hidden = prepare("app", true).await;
    assert_eq!(
        (&with_hidden["files"], &with_hidden["hidden"]),
        (&json!(6), &json!(1))
    );

    // The address is no use to anyone else, not even to Riley in another browser.
    // They hear the same as about one that never was.
    refused(home.alex.get(&path).await, StatusCode::CONFLICT).await;
    let other = Browser::new(&home.server, "Riley's phone");
    done(other.sign_in("riley", PASSWORD).await).await;
    refused(other.get(&progress).await, StatusCode::NOT_FOUND).await;
    refused(other.get(&path).await, StatusCode::CONFLICT).await;
    let second = home.create("Second").await;
    home.wait_until(&second, "running").await;
    let elsewhere = path.replace(&sandbox, &second);
    refused(riley.get(&elsewhere).await, StatusCode::CONFLICT).await;
    // Only the last few stay ready.
    for _ in 0..4 {
        prepare("app/src", false).await;
    }
    refused(riley.get(&path).await, StatusCode::CONFLICT).await;

    // A file can say that it is larger than any disk.
    home.inside(
        &sandbox,
        "truncate -s 11G holes 2>/dev/null || dd if=/dev/zero of=holes bs=1 count=0 seek=11G",
    )
    .await;
    let body = json!({ "path": "", "hidden": false });
    let reason = refused(riley.post(&downloads, body).await, StatusCode::CONFLICT).await;
    assert!(reason.contains("up to 10 GB"), "{reason}");
    let proc = json!({ "path": "/proc", "hidden": false });
    let reason = refused(riley.post(&downloads, proc).await, StatusCode::CONFLICT).await;
    assert!(reason.contains("own disk"), "{reason}");

    // One that ends early says so, to the browser and on the page.
    home.inside(
        &sandbox,
        "rm holes; mkdir big; head -c 200000000 /dev/urandom > big/random",
    )
    .await;
    let ready = prepare("big", false).await;
    let path = format!("{downloads}/{}", ready["id"].as_str().unwrap());
    let answer = riley.get(&path).await;
    home.kill_sandbox(&sandbox).await;
    assert!(answer.bytes().await.is_err());
    let cut = |state: &Value| state["state"] == "cutOff";
    let progress = format!("{path}/progress");
    riley.wait_for(&progress, cut).await;
}

#[tokio::test]
async fn riley_uploads_files() {
    let (home, sandbox) = home().await;
    let riley = &home.riley;
    home.inside(&sandbox, "mkdir up").await;
    let large = vec![b'x'; 20_000_000];
    let first = done(upload(riley, &sandbox, "path=up&name=zo\u{eb} 1.bin", large).await).await;
    let file = &first["file"];
    assert_eq!(
        (&file["path"], &file["bytes"]),
        (&json!("up/zo\u{eb} 1.bin"), &json!(20_000_000))
    );
    let seen = home
        .inside(
            &sandbox,
            "cat up/zo*.bin | wc -c; cat up/zo*.bin | tr -d x | wc -c; ls -A up | wc -l",
        )
        .await;
    assert_eq!(
        seen.split_whitespace().collect::<Vec<_>>(),
        ["20000000", "0", "1"]
    );

    // Asks before it replaces anything, and again if that changed.
    let name = "path=up&name=zo\u{eb} 1.bin";
    let exists = upload(riley, &sandbox, name, "new").await;
    assert_eq!(exists.status(), StatusCode::CONFLICT);
    let exists: Value = exists.json().await.unwrap();
    assert_eq!(exists["exists"], *file);
    let version = exists["exists"]["version"].as_str().unwrap();
    home.inside(
        &sandbox,
        "for file in up/zo*.bin; do echo theirs > \"$file\"; done",
    )
    .await;
    let replace = format!("{name}&replace={version}");
    let exists: Value = upload(riley, &sandbox, &replace, "new")
        .await
        .json()
        .await
        .unwrap();
    let version = exists["exists"]["version"].as_str().unwrap();
    assert_eq!(
        home.inside(&sandbox, "cat up/zo*.bin").await.trim(),
        "theirs"
    );
    let both = done(upload(riley, &sandbox, &format!("{name}&keepBoth=true"), "both").await).await;
    assert_eq!(both["file"]["name"], "zo\u{eb} 1 (1).bin");
    let replace = format!("{name}&replace={version}");
    done(upload(riley, &sandbox, &replace, "").await).await;
    assert_eq!(home.inside(&sandbox, "cat up/*").await, "both");

    for name in ["", ".", "..", "a/b", "a%00b", ".swarm-1-2"] {
        let answer = upload(riley, &sandbox, &format!("path=up&name={name}"), "x").await;
        refused(answer, StatusCode::UNPROCESSABLE_ENTITY).await;
    }
    let answer = upload(riley, &sandbox, "path=missing&name=x", "x").await;
    refused(answer, StatusCode::CONFLICT).await;
    // Other sites can't change anything.
    let url = format!("{}/api{sandbox}/files?path=&name=x", riley.url);
    let request = riley
        .client
        .post(url)
        .header("sec-fetch-site", "cross-site");
    refused(
        request.body("x").send().await.unwrap(),
        StatusCode::FORBIDDEN,
    )
    .await;

    // More than it may have, whether or not it says so first.
    let parts = |count| in_parts(stream::iter(0..count).map(|_| vec![0; 1 << 20]));
    let url = format!("{}/api{sandbox}/files?path=up&name=x", riley.url);
    let request = riley
        .client
        .post(&url)
        .header("sec-fetch-site", "same-origin");
    let says = request
        .try_clone()
        .unwrap()
        .header("content-length", (1_u64 << 30) + 1);
    // It may stop sending as soon as it is refused.
    if let Ok(answer) = says.body(parts(1025)).send().await {
        assert_eq!(answer.status(), StatusCode::PAYLOAD_TOO_LARGE);
    }
    if let Ok(answer) = request.body(parts(1100)).send().await {
        let reason = refused(answer, StatusCode::CONFLICT).await;
        assert_eq!(reason, "A file can have up to 1 GB.");
    }
    let left = async {
        while home.inside(&sandbox, "ls -A up").await.lines().count() != 2 {
            sleep(Duration::from_millis(100)).await;
        }
    };
    timeout(Duration::from_secs(10), left).await.unwrap();
}

#[tokio::test]
async fn transfers_end_with_their_person_and_have_a_limit() {
    let (home, sandbox) = home().await;
    let riley = &home.riley;
    home.inside(&sandbox, "head -c 100000000 /dev/zero > large")
        .await;
    let path = format!("{sandbox}/files/download?path=large");
    // Nobody reads these, so they stay.
    let mut held = Vec::new();
    for _ in 0..3 {
        let answer = riley.get(&path).await;
        assert_eq!(answer.status(), StatusCode::OK);
        held.push(answer);
    }
    let reason = refused(riley.get(&path).await, StatusCode::CONFLICT).await;
    assert!(
        reason.starts_with("You have 3 downloads and uploads"),
        "{reason}"
    );
    let answer = upload(riley, &sandbox, "path=&name=x", "x").await;
    refused(answer, StatusCode::CONFLICT).await;
    // Looking still works, and one that ends makes room.
    riley.json(&format!("{sandbox}/files?path=")).await;
    held.pop();
    held.pop();
    let room = async {
        while riley.get(&path).await.status() != StatusCode::OK {
            sleep(Duration::from_millis(50)).await;
        }
    };
    timeout(Duration::from_secs(10), room).await.unwrap();

    // An upload leaves nothing if its browser goes away, or if Riley signs out.
    let half = || {
        let parts = stream::iter([b"half".to_vec()]).chain(stream::pending());
        upload(riley, &sandbox, "path=&name=half", in_parts(parts))
    };
    let until_unfinished = async |there: bool| {
        let looks = async {
            while home.inside(&sandbox, "ls -A").await.contains(".swarm-") != there {
                sleep(Duration::from_millis(50)).await;
            }
        };
        timeout(Duration::from_secs(10), looks).await.unwrap();
    };
    tokio::select! {
        _ = half() => panic!("it can't end"),
        () = until_unfinished(true) => {}
    }
    until_unfinished(false).await;
    let sign_out = async {
        until_unfinished(true).await;
        let started = Instant::now();
        done(riley.post("/sign-out", Value::Null).await).await;
        started
    };
    let (answer, started) = tokio::join!(timeout(Duration::from_secs(60), half()), sign_out);
    assert_eq!(answer.unwrap().status(), StatusCode::CONFLICT);
    // At once, not at the next check. The answer waits a little for the browser to finish.
    assert!(
        started.elapsed() < Duration::from_secs(9),
        "{:?}",
        started.elapsed()
    );
    let download = held.pop().unwrap();
    let rest = timeout(Duration::from_secs(5), download.bytes()).await;
    assert!(rest.unwrap().is_err());
    done(riley.sign_in("riley", PASSWORD).await).await;
    assert_eq!(home.inside(&sandbox, "ls -A").await.trim(), "large");
}

#[tokio::test]
async fn transfers_end_when_riley_may_not_use_the_sandbox_any_more() {
    let home = Home::new().await;
    home.use_image(IMAGE).await;
    let riley = &home.riley;
    let set_up = format!("{}/set-up", home.machine);
    let sandbox = done(riley.post(&set_up, Value::Null).await).await;
    let sandbox = format!("/sandboxes/{}", sandbox["id"].as_str().unwrap());
    home.wait_until(&sandbox, "running").await;
    let make = "mkdir big; head -c 200000000 /dev/urandom > big/random; echo made";
    home.inside(&sandbox, make).await;
    let account = person(&home.alex, "riley").await;

    for reset in [false, true] {
        // Nobody reads the downloads, and the upload never ends.
        let file = format!("{sandbox}/files/download?path=big/random");
        let file = riley.get(&file).await;
        let body = json!({ "path": "big", "hidden": false });
        let ready = done(riley.post(&format!("{sandbox}/downloads"), body).await).await;
        let folder = format!("{sandbox}/downloads/{}", ready["id"].as_str().unwrap());
        let zip = riley.get(&folder).await;
        assert_eq!(
            (file.status(), zip.status()),
            (StatusCode::OK, StatusCode::OK)
        );
        let parts = stream::iter([b"half".to_vec()]).chain(stream::pending());
        let half = upload(riley, &sandbox, "path=&name=half", in_parts(parts));
        let lose = async {
            while !home.inside(&sandbox, "ls -A").await.contains(".swarm-") {
                sleep(Duration::from_millis(50)).await;
            }
            let started = Instant::now();
            if reset {
                let shown = json!({ "sessions": [] });
                done(riley.post(&format!("{sandbox}/reset"), shown).await).await;
            } else {
                set_access(&home.alex, &home.settings, &account, false).await;
            }
            started
        };
        let (answer, started) = tokio::join!(timeout(Duration::from_secs(60), half), lose);
        // While the old one is being deleted, and after that.
        let why: &[&str] = if reset {
            &[
                "This sandbox was reset or deleted.",
                "This sandbox was deleted.",
            ]
        } else {
            &["You can't use this machine any more."]
        };
        let seen = refused(answer.unwrap(), StatusCode::CONFLICT).await;
        assert!(why.contains(&seen.as_str()), "{seen}");
        // At once, not at the next check. The answer waits a little for the browser to finish.
        assert!(
            started.elapsed() < Duration::from_secs(9),
            "{:?}",
            started.elapsed()
        );
        for answer in [file, zip] {
            let rest = timeout(Duration::from_secs(5), answer.bytes()).await;
            assert!(rest.unwrap().is_err());
        }
        let progress = riley.json(&format!("{folder}/progress")).await;
        assert_eq!(progress["state"], "cutOff");
        let seen = progress["problem"].as_str().unwrap();
        assert!(why.contains(&seen), "{seen}");
        if !reset {
            set_access(&home.alex, &home.settings, &account, true).await;
            home.wait_until(&sandbox, "stopped").await;
            done(riley.patch(&sandbox, json!({ "running": true })).await).await;
            home.wait_until(&sandbox, "running").await;
            home.inside(&sandbox, "echo ready").await;
            // The sandbox may have stopped before it could remove the half. Looking does it.
            let all = riley
                .json(&format!("{sandbox}/files?path=&hidden=true"))
                .await;
            assert_eq!(names(&all), ["big"]);
            assert_eq!(home.inside(&sandbox, "ls -A").await, "big");
        }
    }
    let machine = riley.json(&home.machine).await;
    assert_ne!(machine["personal"][0]["id"], id(&sandbox));
}

#[derive(Clone, Copy, PartialEq)]
enum Holds {
    Nothing,
    /// It doesn't even open the way to the sandbox.
    Opening,
    /// The sandbox got the question and says nothing.
    Counting,
}

/// Riley's sandbox at a stand-in for the worker. That says when it is asked something, so nobody has
/// to guess how far the server is.
struct StandIn {
    /// They end when dropped.
    _keep: (TestDatabase, Server),
    alex: Browser,
    riley: Browser,
    account: String,
    settings: String,
    sandbox: String,
    holds: watch::Sender<Holds>,
    questions: mpsc::UnboundedReceiver<()>,
}

async fn stand_in() -> StandIn {
    let (database, server, alex) = set_up().await;
    let (account, riley) = invite(&server, &alex, "riley").await;
    let host = add_host(&alex, "Tower").await;
    let code = create_code(&alex, &host).await;
    let mut worker = FakeWorker::connect(&server).await;
    let mut hello = worker.hello(&SigningKey::from_bytes(&[1; 32]), &code);
    hello.backends = vec![Backend {
        name: "docker".into(),
        label: "Docker".into(),
        systems: vec!["linux".into()],
        containers: true,
        ..Default::default()
    }];
    assert_eq!(worker.introduce(hello).await, Ok(()));
    let (holds, held) = watch::channel(Holds::Nothing);
    let (asked, questions) = mpsc::unbounded_channel();
    tokio::spawn(worker.serve(move |mut stream| {
        let (holds, asked) = (*held.borrow(), asked.clone());
        async move {
            let _: OpenSandbox = streams::read(&mut stream).await.unwrap();
            if holds != Holds::Opening {
                let opened = Opened::default();
                streams::write(&mut stream, &opened).await.unwrap();
                let _: HelperRequest = streams::read(&mut stream).await.unwrap();
            }
            if holds == Holds::Nothing {
                let body = Some(Reply::Packed(Packed::default()));
                let _ = streams::write(&mut stream, &HelperReply { body }).await;
            } else {
                asked.send(()).unwrap();
            }
            std::future::pending::<()>().await;
        }
    }));

    let settings = add_machine(&alex, &host, "Linux containers", "linux").await;
    let sandboxes =
        json!({ "backend": "docker", "image": IMAGE, "cpuMillis": 500, "memoryMb": 192 });
    done(
        alex.patch(
            &settings,
            json!({ "sandboxes": sandboxes, "network": { "network": "proxy" } }),
        )
        .await,
    )
    .await;
    set_access(&alex, &settings, &account, true).await;
    let sandbox = format!("/machines/{}/sandboxes", id(&settings));
    let sandbox = done(riley.post(&sandbox, json!({ "name": "Tests" })).await).await;
    let sandbox = format!("/sandboxes/{}", sandbox["id"].as_str().unwrap());
    riley
        .wait_for(&sandbox, |one| one["state"] == "running")
        .await;
    StandIn {
        _keep: (database, server),
        alex,
        riley,
        account,
        settings,
        sandbox,
        holds,
        questions,
    }
}

#[tokio::test]
async fn preparing_a_download_ends_when_riley_loses_access() {
    let StandIn {
        _keep,
        alex,
        riley,
        account,
        settings,
        sandbox,
        holds,
        mut questions,
    } = stand_in().await;
    let until = async |state: &str| {
        riley.wait_for(&sandbox, |one| one["state"] == state).await;
    };
    let downloads = format!("{sandbox}/downloads");
    let prepare = || riley.post(&downloads, json!({ "path": "", "hidden": false }));
    let mut ready = Vec::new();
    for _ in 0..4 {
        let one = done(prepare().await).await;
        ready.push(format!("{downloads}/{}", one["id"].as_str().unwrap()));
    }

    for hold in [Holds::Opening, Holds::Counting] {
        holds.send_replace(hold);
        let lose = async {
            for _ in 0..3 {
                questions.recv().await.unwrap();
            }
            let reason = refused(prepare().await, StatusCode::CONFLICT).await;
            assert!(reason.starts_with("You have 3 downloads"), "{reason}");
            set_access(&alex, &settings, &account, false).await;
        };
        let ended = async { tokio::join!(join_all((0..3).map(|_| prepare())), lose).0 };
        // Otherwise they would go on for longer than this.
        let ended = timeout(Duration::from_secs(20), ended).await;
        for one in ended.expect("they go on without access") {
            let reason = refused(one, StatusCode::CONFLICT).await;
            assert_eq!(reason, "You can't use this machine any more.");
        }
        // What was ready before doesn't help either.
        for one in &ready {
            refused(riley.get(one).await, StatusCode::CONFLICT).await;
        }
        holds.send_replace(Holds::Nothing);
        set_access(&alex, &settings, &account, true).await;
        until("stopped").await;
        done(riley.patch(&sandbox, json!({ "running": true })).await).await;
        until("running").await;
    }

    // They left nothing behind: with one more there are five, and all three places are free.
    let one = done(prepare().await).await;
    ready.push(format!("{downloads}/{}", one["id"].as_str().unwrap()));
    for one in &ready {
        let progress = riley.json(&format!("{one}/progress")).await;
        assert_eq!(progress["state"], "ready");
    }
    holds.send_replace(Holds::Counting);
    let mut sent = Vec::new();
    for one in &ready[..3] {
        sent.push(riley.get(one).await);
        assert_eq!(sent.last().unwrap().status(), StatusCode::OK);
    }
}

#[tokio::test]
async fn one_person_can_only_look_at_so_much_at_once() {
    let mut home = stand_in().await;
    let folder = format!("{}/files?path=", home.sandbox);
    let look = || home.riley.get(&folder);
    // The stand-in knows no folders, so this one had its turn.
    let answered = "The sandbox gave an answer that makes no sense.";
    let busy = "This sandbox is still busy with other folders and files. Try again shortly.";
    // Many pages can wait for a sandbox that still wakes up, and take no places meanwhile.
    for (holds, many, last_holds, last) in [
        (Holds::Opening, 10, Holds::Nothing, answered),
        (Holds::Counting, 4, Holds::Counting, busy),
    ] {
        home.holds.send_replace(holds);
        let one_more = async {
            for _ in 0..many {
                home.questions.recv().await.unwrap();
            }
            home.holds.send_replace(last_holds);
            refused(look().await, StatusCode::CONFLICT).await
        };
        let reason = tokio::select! {
            _ = join_all((0..many).map(|_| look())) => panic!("they had to wait"),
            reason = one_more => reason,
        };
        assert_eq!(reason, last);
    }
    // The others have left, so their places are free.
    home.holds.send_replace(Holds::Nothing);
    let reason = refused(look().await, StatusCode::CONFLICT).await;
    assert_eq!(reason, answered);
}

#[tokio::test]
async fn a_refused_download_is_never_taken_for_the_file() {
    let (home, sandbox) = home().await;
    let riley = &home.riley;
    let download = format!("{sandbox}/files/download?path=gone.txt");
    let said = async |attempt: Uuid| riley.json(&format!("/download-attempts/{attempt}")).await;
    let missing = refused(riley.get(&download).await, StatusCode::CONFLICT).await;

    let first = Uuid::new_v4();
    assert_eq!(said(first).await, json!({ "state": "waiting" }));
    let folder = format!("{sandbox}/downloads/{}", Uuid::new_v4());
    let expired =
        "This download isn't ready any more. Go back to the folder and download it again.";
    for (attempt, path, why) in [
        (
            first,
            format!("{download}&attempt={first}"),
            missing.as_str(),
        ),
        (first, format!("{folder}?attempt={first}"), expired),
    ] {
        let answer = riley.get(&path).await;
        assert_eq!(answer.status(), StatusCode::CONFLICT);
        let name =
            "attachment; filename=\"NOT DOWNLOADED.txt\"; filename*=UTF-8''NOT%20DOWNLOADED%2Etxt";
        assert_eq!(header(&answer, "content-disposition"), name);
        let text = answer.text().await.unwrap();
        assert_eq!(
            text,
            "This download was refused. The page where you started it says why.\n"
        );
        assert_eq!(
            said(attempt).await,
            json!({ "state": "refused", "problem": why })
        );
    }
    // Nobody else hears about it.
    let seen = home.alex.json(&format!("/download-attempts/{first}")).await;
    assert_eq!(seen, json!({ "state": "waiting" }));

    home.inside(&sandbox, "echo here > gone.txt; echo made")
        .await;
    let next = Uuid::new_v4();
    let answer = riley.get(&format!("{download}&attempt={next}")).await;
    assert_eq!(answer.text().await.unwrap(), "here\n");
    assert_eq!(said(next).await, json!({ "state": "started" }));
}

/// Pages choose the number of an attempt, so two can choose the same.
#[tokio::test]
async fn an_attempt_belongs_to_whoever_made_it() {
    let (_database, server, alex) = set_up().await;
    let (_, riley) = invite(&server, &alex, "riley").await;
    let attempt = Uuid::new_v4();
    let download = format!(
        "/sandboxes/{}/files/download?path=a&attempt={attempt}",
        Uuid::new_v4()
    );
    let state = format!("/download-attempts/{attempt}");
    let refused = json!({ "state": "refused", "problem": "This doesn't exist." });
    let status = riley.get(&download).await.status();
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(riley.json(&state).await, refused);
    assert_eq!(alex.json(&state).await["state"], "waiting");
    let status = alex.get(&download).await.status();
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(alex.json(&state).await, refused);
    assert_eq!(riley.json(&state).await, refused);
}
