//! Terminals in sandboxes: the real server, worker and sandboxes, and requests as a page sends
//! them.

mod support;

use std::{
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use ed25519_dalek::SigningKey;
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};
use support::{
    browser::{
        Browser, PASSWORD, add_machine, choice, create_link, done, invite, person, refused,
        set_access, set_up,
    },
    commands::Running,
    git::make_image,
    home::{Home, id},
    terminals::{Page, end, prompt, show, size, start},
    worker::{FakeWorker, add_host, create_code},
};
use swarm_protocol::{
    streams,
    v1::{
        Backend, Done, HelperReply, HelperRequest, OpenSandbox, Opened,
        helper_reply::Body as Reply, helper_request::Body as Request,
    },
};
use tokio::{
    sync::{mpsc, watch},
    task::JoinSet,
    time::{Instant, sleep, timeout},
};

/// What Riley's sandbox runs, to recognize what ended.
const SLEEPING: &str = "ps -o args | grep '^sleep 1[0-9][0-9][0-9]$' | sort | tr '\n' ' '";

/// Riley's running sandbox.
async fn place() -> (Home, String) {
    let home = Home::new().await;
    let sandbox = ready(&home, "Tests").await;
    (home, sandbox)
}

async fn ready(home: &Home, name: &str) -> String {
    home.use_image("alpine:3.20").await;
    let sandbox = home.create(name).await;
    home.wait_until(&sandbox, "running").await;
    home.inside(&sandbox, "echo ready").await;
    sandbox
}

async fn wait_until_sleeping(home: &Home, sandbox: &str, expected: &str) {
    let wait = async {
        while home.inside(sandbox, SLEEPING).await != expected {
            sleep(Duration::from_millis(100)).await;
        }
    };
    let waited = timeout(Duration::from_secs(10), wait).await;
    assert!(waited.is_ok(), "never only {expected:?}");
}

#[tokio::test]
async fn riley_works_in_a_terminal_and_nobody_else_can() {
    let (home, sandbox) = place().await;
    let riley = &home.riley;
    home.inside(&sandbox, "mkdir -p project").await;
    let terminals = format!("{sandbox}/terminals");
    assert_eq!(riley.json(&terminals).await, json!([]));
    let (terminal, mut page) = Page::new(riley, &sandbox).await;
    assert_eq!(page.start["fresh"], true);
    assert!(
        page.run(riley, "stty size; pwd")
            .await
            .starts_with("24 80\n/workspace\n")
    );
    let other = start(riley, &sandbox, "project").await;
    let list = riley.json(&terminals).await;
    let of = |n: usize| (list[n]["number"].as_u64(), list[n]["folder"].as_str());
    assert_eq!(of(0), (Some(1), Some("/workspace")));
    assert_eq!(of(1), (Some(2), Some("/workspace/project")));
    assert!(list[1]["idleSeconds"].as_u64().unwrap() < 60);
    assert_eq!(list[1]["id"], id(&other));

    // Closing asks first if something runs.
    page.type_in(riley, "sleep 1001\r").await;
    page.until(riley, "\r\n").await;
    wait_until_sleeping(&home, &sandbox, "sleep 1001").await;
    assert_eq!(end(riley, &terminal, true).await, false);

    // An administrator, a stranger, and Riley's own token as a device.
    let new = json!({ "size": size() });
    let input = page.typed(page.at, "echo mine\r");
    for stranger in [&home.alex, &Browser::new(&home.server, "")] {
        for (path, body) in [
            (terminals.clone(), new.clone()),
            (format!("{terminal}/show"), show("page")),
            (format!("{terminal}/end"), json!({ "unlessBusy": false })),
            (page.input.clone(), input.clone()),
        ] {
            let status = stranger.post(&path, body).await.status().as_u16();
            assert!([401, 404, 410].contains(&status), "{status} for {path}");
        }
        assert!(!stranger.get(&terminals).await.status().is_success());
    }
    let device = riley
        .client
        .post(format!("{}/api/device{terminals}", riley.url));
    let device = device.json(&new).send().await.unwrap();
    assert!(!device.status().is_success());
    // Another site that Riley has open, also without a header.
    for site in [Some("cross-site"), Some("same-site"), None] {
        for path in [&terminals, &format!("{terminal}/show"), &page.input] {
            let mut request = riley.client.post(format!("{}/api{path}", riley.url));
            if let Some(site) = site {
                request = request.header("sec-fetch-site", site);
            }
            let answer = request.json(&new).send().await.unwrap();
            assert_eq!(answer.status(), StatusCode::FORBIDDEN, "{path}");
        }
    }
    let answer = riley.get("/status").await;
    let policy = answer.headers()["content-security-policy"]
        .to_str()
        .unwrap();
    assert!(policy.contains("frame-ancestors 'none'"));

    // None of that did anything.
    assert_eq!(home.inside(&sandbox, SLEEPING).await, "sleep 1001");
    assert_eq!(riley.json(&terminals).await.as_array().unwrap().len(), 2);
    assert_eq!(end(riley, &terminal, false).await, true);
    assert!(page.end().await.unwrap()["exit"].is_number());
    assert_eq!(home.inside(&sandbox, SLEEPING).await, "");
    let gone = Page::open(riley, &terminal, show("page")).await.start;
    let gone = gone["problem"].as_str().unwrap();
    assert!(gone.contains("isn't running any more"), "{gone}");
    let missing = json!({ "folder": "missing", "size": size() });
    let answer = riley.post(&terminals, missing).await;
    let problem = refused(answer, StatusCode::CONFLICT).await;
    assert_eq!(problem, "/workspace/missing doesn't exist.");

    // Like a command, this isn't for the audit log.
    let audit = home.alex.json("/audit").await.to_string();
    assert!(!audit.to_lowercase().contains("terminal"), "{audit}");
}

#[tokio::test]
async fn typing_arrives_once_and_in_order() {
    let (home, sandbox) = place().await;
    let riley = &home.riley;
    let (_, mut page) = Page::new(riley, &sandbox).await;
    let mut line = String::from("echo ");
    line.extend((0..60).map(|n| char::from(b'a' + n % 26)));
    let bytes = line.len() as u64;
    // Every request twice, each with some that were sent before, and all at once.
    let start = page.at;
    let page_now = &page;
    let mut sent = Vec::new();
    for from in (0..line.len()).step_by(5) {
        let part = &line[from..(from + 9).min(line.len())];
        for _ in 0..2 {
            sent.push(page_now.send(riley, start + from as u64, part));
        }
    }
    sent.reverse();
    let mut taken = futures_util::future::join_all(sent).await;
    // Those that were too early did nothing, so a page sends them again.
    let mut last = taken.iter().filter_map(Value::as_u64).max().unwrap();
    while last < start + bytes {
        let from = usize::try_from(last - start).unwrap();
        taken = vec![page.send(riley, last, &line[from..]).await];
        last = taken[0].as_u64().unwrap();
    }
    // Something from the future waits for nothing.
    assert_eq!(page.send(riley, last + 7, "rm -rf\r").await, last);
    page.at = last;
    let seen = page.run(riley, "").await;
    assert!(seen.starts_with(&line[5..]), "{seen}");
}

#[tokio::test]
async fn a_terminal_goes_on_without_its_page_or_the_server() {
    let (mut home, sandbox) = place().await;
    let (terminal, mut page) = Page::new(&home.riley, &sandbox).await;
    let count = "for i in 1 2 3 4 5 6 7 8 9; do echo step $i; sleep 1; done";
    page.type_in(&home.riley, &format!("{count}\r")).await;
    page.until(&home.riley, "step 1\r\n").await;
    let have = page.place;
    let old = page.input.clone();
    home.restart_server().await;
    let riley = &home.riley;
    assert_eq!(page.end().await, None);
    // Whatever a page still sends there is lost, and it hears that.
    let late = riley.post(&old, page.typed(page.at, "x")).await;
    assert_eq!(late.status(), StatusCode::GONE);

    let again = json!({ "size": size(), "page": "page", "again": true, "have": have });
    let mut page = Page::open(riley, &terminal, again.clone()).await;
    assert_eq!(
        (&page.start["fresh"], &page.start["from"]),
        (&json!(false), &json!(have))
    );
    assert!(
        page.until(riley, "step 9\r\n")
            .await
            .starts_with("step 2\r\n")
    );
    page.until(riley, prompt()).await;

    // Another page takes over, and the first one doesn't fight for it.
    let mut other = Page::open(riley, &terminal, show("phone")).await;
    other.until(riley, "step 1\r\n").await;
    other.until(riley, "step 9\r\n").await;
    assert_eq!(page.end().await, Some(json!({ "moved": true })));
    let refused = Page::open(riley, &terminal, again).await;
    assert_eq!(refused.start, json!({ "moved": true }));
    other.until(riley, prompt()).await;
    assert!(other.run(riley, "echo here").await.starts_with("here\n"));
}

#[tokio::test]
async fn nothing_is_typed_twice_or_lost_while_connections_break() {
    let (home, sandbox) = place().await;
    let riley = &home.riley;
    let (terminal, mut page) = Page::new(riley, &sandbox).await;
    page.type_in(riley, "stty -echo; echo Go; cat > typed\r")
        .await;
    page.until(riley, "Go\r\n").await;
    let start = page.at;
    let all: String = (0..3000).fold(String::new(), |all, n| all + &format!("line {n}\r"));
    let all_of_it = start + all.len() as u64;
    let show = json!({ "size": size(), "page": "page", "again": true, "have": page.place });
    let mut breaks = 0;
    while page.at < all_of_it {
        let from = usize::try_from(page.at - start).unwrap();
        let part = &all[from..(from + 500).min(all.len())];
        // The request, or the answer that shows the terminal, breaks before anyone knows whether
        // this arrived.
        let patience = Duration::from_micros(breaks * 37 % 4000);
        let sent = timeout(patience, page.send(riley, page.at, part)).await;
        if let Ok(taken) = sent {
            page.at = taken.as_u64().unwrap();
        }
        breaks += 1;
        if breaks % 2 == 0 {
            // Says how much arrived.
            page = Page::open(riley, &terminal, show.clone()).await;
        }
    }
    assert!(breaks > 40, "{breaks}");
    // Another page starts from the beginning.
    let mut page = Page::open(riley, &terminal, self::show("other")).await;
    assert_eq!(page.at, 0);
    page.type_in(riley, "\u{4}").await;
    page.until(riley, prompt()).await;
    assert_eq!(
        home.inside(&sandbox, "cat typed").await,
        all.replace('\r', "\n").trim()
    );
}

/// Opens a terminal that prints without end, and one where little happens.
async fn busy_terminals(by: &Browser, sandbox: &str) -> Vec<Page> {
    let (_, mut endless) = Page::new(by, sandbox).await;
    endless.type_in(by, "sleep 1001 & yes 0123456789\r").await;
    endless.until(by, "0123456789\r\n").await;
    let (_, mut quiet) = Page::new(by, sandbox).await;
    quiet.type_in(by, "setsid sleep 1002 &\r").await;
    quiet.until(by, "\r\n").await;
    vec![endless, quiet]
}

/// Checks that both pages are cut off at once, although one is in the middle of its output.
async fn all_closed(pages: Vec<Page>, since: Instant, reason: Option<&str>) {
    for mut page in pages {
        let last = timeout(Duration::from_secs(5), page.end()).await;
        let last = last.expect("it still shows the terminal");
        let problem = last.as_ref().and_then(|last| last["problem"].as_str());
        if let Some(reason) = reason {
            assert!(
                problem.is_some_and(|problem| problem.contains(reason)),
                "{last:?}"
            );
        } else {
            // Its programs may end before the answer does.
            let ended = last.is_none() || last.as_ref().unwrap()["exit"].is_number();
            assert!(ended, "{last:?}");
        }
        assert!(
            since.elapsed() < Duration::from_secs(2),
            "{:?}",
            since.elapsed()
        );
    }
}

#[tokio::test]
async fn signing_out_closes_and_ends_the_terminals_of_that_browser() {
    let (home, sandbox) = place().await;
    let riley = &home.riley;
    let sign_in = async |name: &str| {
        let browser = Browser::new(&home.server, name);
        done(browser.sign_in("riley", PASSWORD).await).await;
        browser
    };
    let laptop = sign_in("laptop").await;
    let (_, mut kept) = Page::new(riley, &sandbox).await;
    kept.run(riley, "sleep 1100 &").await;
    let pages = busy_terminals(&laptop, &sandbox).await;
    let since = Instant::now();
    done(laptop.post("/sign-out", Value::Null).await).await;
    all_closed(pages, since, None).await;
    wait_until_sleeping(&home, &sandbox, "sleep 1100").await;

    // From another browser, on the page about the account.
    let phone = sign_in("phone").await;
    let pages = busy_terminals(&phone, &sandbox).await;
    let all = riley.json("/sign-ins").await;
    let mut all = all.as_array().unwrap().iter();
    let phone = all.find(|one| one["userAgent"] == "phone").unwrap();
    let phone = format!("/sign-ins/{}", phone["id"].as_str().unwrap());
    let since = Instant::now();
    done(riley.delete(&phone).await).await;
    all_closed(pages, since, None).await;
    wait_until_sleeping(&home, &sandbox, "sleep 1100").await;
    assert!(kept.run(riley, "echo here").await.starts_with("here\n"));

    // A new password that Riley chooses here ends those in other browsers.
    let tablet = sign_in("tablet").await;
    let pages = busy_terminals(&tablet, &sandbox).await;
    let since = Instant::now();
    done(riley.choose_password(PASSWORD).await).await;
    all_closed(pages, since, None).await;
    wait_until_sleeping(&home, &sandbox, "sleep 1100").await;
    assert!(kept.run(riley, "echo here").await.starts_with("here\n"));

    // So does removing the service that they came through.
    let visitor = sign_in("visitor").await;
    let pages = busy_terminals(&visitor, &sandbox).await;
    let came = "
        INSERT INTO sign_in_provider
                (id, name, issuer, client_id, client_secret, certificates, returns_to)
            VALUES (gen_random_uuid(), 'Authentik', '', '', '', '{}', '');
        UPDATE sign_ins SET provider_id = p.id FROM sign_in_provider p
            WHERE user_agent = 'visitor'";
    home.database.run(came).await;
    let since = Instant::now();
    let nobody = json!({ "losing": [] });
    let removed = home.alex.send(Method::DELETE, "/sign-in-provider", nobody);
    done(removed.await).await;
    all_closed(pages, since, None).await;
    wait_until_sleeping(&home, &sandbox, "sleep 1100").await;
    assert!(kept.run(riley, "echo here").await.starts_with("here\n"));

    // One that they choose with a link ends everything, wherever it was.
    let mut pages = busy_terminals(riley, &sandbox).await;
    pages.push(kept);
    let account = person(&home.alex, "riley").await;
    let link = create_link(&home.alex, &account).await;
    let new = Browser::new(&home.server, "new");
    let since = Instant::now();
    done(new.post(&link, choice("", PASSWORD)).await).await;
    all_closed(pages, since, None).await;
    let list = format!("{sandbox}/terminals");
    new.wait_for(&list, |all| all == &json!([])).await;
}

#[tokio::test]
async fn losing_the_sandbox_closes_its_terminals_at_once() {
    let (home, sandbox) = place().await;
    let riley = &home.riley;
    let account = person(&home.alex, "riley").await;

    let pages = busy_terminals(riley, &sandbox).await;
    let input = pages[1].input.clone();
    let since = Instant::now();
    done(riley.patch(&sandbox, json!({ "running": false })).await).await;
    all_closed(pages, since, Some("isn't running")).await;
    let late = json!({ "at": 0, "typed": "", "size": size(), "shown": 0, "active": false });
    assert_eq!(riley.post(&input, late).await.status(), StatusCode::GONE);
    home.wait_until(&sandbox, "stopped").await;
    let answer = riley.get(&format!("{sandbox}/terminals")).await;
    assert_eq!(answer.status(), StatusCode::CONFLICT);
    let restart = async || {
        done(riley.patch(&sandbox, json!({ "running": true })).await).await;
        home.wait_until(&sandbox, "running").await;
        // It has nothing of before.
        assert_eq!(home.inside(&sandbox, SLEEPING).await, "");
        assert_eq!(riley.json(&format!("{sandbox}/terminals")).await, json!([]));
    };
    restart().await;

    let pages = busy_terminals(riley, &sandbox).await;
    let since = Instant::now();
    set_access(&home.alex, &home.settings, &account, false).await;
    all_closed(pages, since, Some("can't use this machine any more")).await;
    home.wait_until(&sandbox, "stopped").await;
    set_access(&home.alex, &home.settings, &account, true).await;
    restart().await;

    let deleted = ready(&home, "Deleted").await;
    let pages = busy_terminals(riley, &deleted).await;
    let since = Instant::now();
    done(riley.delete(&deleted).await).await;
    all_closed(pages, since, Some("")).await;

    // Together with the person.
    let pages = busy_terminals(riley, &sandbox).await;
    let since = Instant::now();
    done(home.alex.delete(&account).await).await;
    for mut page in pages {
        page.end().await;
        assert!(since.elapsed() < Duration::from_secs(2));
    }
    home.wait_until_nothing_runs().await;
}

/// A stand-in for the worker says when it is asked for the way to the sandbox, and opens it only
/// once Riley may not use it any more.
#[tokio::test]
async fn nobody_gets_a_terminal_that_opens_after_they_lost_access() {
    let (_database, server, alex) = set_up().await;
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
    let (open, is_open) = watch::channel(true);
    let (asked, mut asks) = mpsc::unbounded_channel();
    let (arrived, mut arrivals) = mpsc::unbounded_channel();
    tokio::spawn(worker.serve(move |mut stream| {
        let (mut is_open, asked, arrived) = (is_open.clone(), asked.clone(), arrived.clone());
        async move {
            let _: OpenSandbox = streams::read(&mut stream).await.unwrap();
            asked.send(()).unwrap();
            is_open.wait_for(|open| *open).await.unwrap();
            let _ = streams::write(&mut stream, &Opened::default()).await;
            let Ok(request) = streams::read::<HelperRequest>(&mut stream).await else {
                return;
            };
            // Signing out also ends terminals.
            if !matches!(request.body, Some(Request::EndTerminals(_))) {
                arrived.send(request).unwrap();
            }
            let body = Some(Reply::Done(Done {}));
            let _ = streams::write(&mut stream, &HelperReply { body }).await;
        }
    }));

    let settings = add_machine(&alex, &host, "Linux containers", "linux").await;
    let sandboxes =
        json!({ "backend": "docker", "image": "alpine:3.20", "cpuMillis": 500, "memoryMb": 192 });
    let change = json!({ "sandboxes": sandboxes, "network": { "network": "proxy" } });
    done(alex.patch(&settings, change).await).await;
    set_access(&alex, &settings, &account, true).await;
    let machine = format!("/machines/{}/sandboxes", id(&settings));
    let sandbox = done(riley.post(&machine, json!({ "name": "Tests" })).await).await;
    let sandbox = format!("/sandboxes/{}", sandbox["id"].as_str().unwrap());
    let until = async |state: &str| {
        riley.wait_for(&sandbox, |one| one["state"] == state).await;
    };
    until("running").await;
    let terminal = start(&riley, &sandbox, "").await;
    asks.recv().await.unwrap();
    assert!(arrivals.recv().await.is_some());

    let (all, page) = (format!("{sandbox}/terminals"), format!("{terminal}/show"));
    for signs_out in [false, true] {
        open.send_replace(false);
        let lose = async {
            for _ in 0..3 {
                asks.recv().await.unwrap();
            }
            if signs_out {
                done(riley.post("/sign-out", Value::Null).await).await;
            } else {
                set_access(&alex, &settings, &account, false).await;
            }
            Instant::now()
        };
        let requests = async {
            tokio::join!(
                riley.post(&all, json!({ "folder": "", "size": size() })),
                riley.post(&page, show("page")),
                riley.get(&all),
                lose,
            )
        };
        let ended = timeout(Duration::from_secs(20), requests).await;
        let (new, shown, listed, lost) = ended.expect("they go on without access");
        assert!(
            lost.elapsed() < Duration::from_secs(2),
            "{:?}",
            lost.elapsed()
        );
        for answer in [new, shown, listed] {
            let reason = refused(answer, StatusCode::CONFLICT).await;
            let expected = if signs_out {
                "You are signed out"
            } else {
                "You can't use this machine any more."
            };
            assert!(reason.starts_with(expected), "{reason}");
        }
        // The way opens too late.
        open.send_replace(true);
        sleep(Duration::from_millis(500)).await;
        assert!(arrivals.try_recv().is_err());
        if !signs_out {
            set_access(&alex, &settings, &account, true).await;
            until("stopped").await;
            done(riley.patch(&sandbox, json!({ "running": true })).await).await;
            until("running").await;
        }
    }
}

#[tokio::test]
async fn a_host_that_locks_ends_all_terminals() {
    let (home, sandbox) = place().await;
    let pages = busy_terminals(&home.riley, &sandbox).await;
    let since = Instant::now();
    done(
        home.alex
            .post(&format!("{}/revoke", home.host), Value::Null)
            .await,
    )
    .await;
    for mut page in pages {
        page.end().await;
        assert!(
            since.elapsed() < Duration::from_secs(2),
            "{:?}",
            since.elapsed()
        );
    }
    home.wait_until_nothing_runs().await;
}

/// How long someone waits for a short command, usually.
async fn usual_wait(by: &Browser, sandbox: &str) -> Duration {
    let mut times = Vec::new();
    for _ in 0..30 {
        let start = Instant::now();
        assert_eq!(
            Running::start(by, sandbox, "echo x").await.output().await,
            "x\n"
        );
        times.push(start.elapsed());
    }
    times.sort();
    times[times.len() / 2]
}

#[tokio::test(flavor = "multi_thread")]
async fn endless_output_slows_down_nobody() {
    let (home, sandbox) = place().await;
    let other = ready(&home, "Other").await;
    let riley = &home.riley;
    let quiet = [
        usual_wait(riley, &sandbox).await,
        usual_wait(riley, &other).await,
    ];

    // Six that a page reads as fast as it can, one of them in tiny pieces, and one that nobody
    // looks at.
    let total = Arc::new(AtomicU64::new(0));
    let mut reading = JoinSet::new();
    for number in 0..7 {
        let (_, mut page) = Page::new(riley, &other).await;
        let endless = match number {
            0 => "while :; do echo 0123456789; done\r",
            _ => "yes 01234567890123456789\r",
        };
        page.type_in(riley, endless).await;
        if number == 6 {
            continue;
        }
        let by = Browser {
            client: riley.client.clone(),
            url: riley.url.clone(),
        };
        let total = total.clone();
        reading.spawn(async move {
            loop {
                let before = page.place;
                assert!(page.next().await.unwrap()["output"].is_string());
                total.fetch_add(page.place - before, Ordering::Relaxed);
                page.text.clear();
                page.send(&by, page.at, "").await;
            }
        });
    }
    sleep(Duration::from_secs(1)).await;
    let (since, before) = (Instant::now(), total.load(Ordering::Relaxed));
    // In another sandbox of this host, and in the same one over the same connection.
    let busy = [
        usual_wait(riley, &sandbox).await,
        usual_wait(riley, &other).await,
    ];
    // Typing in a quiet terminal next to them shows at once too.
    let (_, mut page) = Page::new(riley, &other).await;
    let typing = Instant::now();
    for _ in 0..20 {
        page.type_in(riley, "x").await;
        page.until(riley, "x").await;
    }
    let typing = typing.elapsed() / 20;
    let rate = (total.load(Ordering::Relaxed) - before) as f64 / since.elapsed().as_secs_f64();
    println!("commands {quiet:?}, with endless output {busy:?}, keys {typing:?}, {rate} bytes/s");
    assert!(rate > 300_000.0 && rate < 1_300_000.0, "{rate}");
    for (quiet, busy) in quiet.into_iter().zip(busy) {
        let longest = quiet * 3 + Duration::from_millis(30);
        assert!(busy < longest, "{quiet:?} {busy:?}");
    }
    assert!(typing < Duration::from_millis(50), "{typing:?}");
    assert_eq!(reading.len(), 6);
    assert!(reading.try_join_next().is_none());
}

#[tokio::test]
async fn nothing_that_is_typed_or_shown_is_kept_anywhere() {
    let (home, sandbox) = place().await;
    let riley = &home.riley;
    let (terminal, mut page) = Page::new(riley, &sandbox).await;
    // Typed without being shown, and shown without being typed.
    let ask = "stty -echo; echo Password; read typed; stty echo\r";
    page.type_in(riley, ask).await;
    page.until(riley, "Password\r\n").await;
    page.type_in(riley, "marker-4711\r").await;
    page.until(riley, prompt()).await;
    let seen = page.run(riley, "echo $typed | tr a-z A-Z").await;
    assert!(seen.starts_with("MARKER-4711\n"), "{seen}");
    page.run(riley, "printf 'shown-%s\\n' 0815").await;
    // Also where something goes wrong.
    let odd = json!({ "at": "marker-4711", "typed": "shown-0815" });
    assert!(!riley.post(&page.input, odd).await.status().is_success());
    let mut other = Page::open(riley, &terminal, show("other")).await;
    other.until(riley, "shown-0815").await;
    assert!(page.end().await.is_some());
    other.type_in(riley, "marker-4711").await;
    end(riley, &terminal, false).await;

    let tables = home
        .database
        .text(
            "SELECT string_agg(query_to_xml('SELECT * FROM ' || quote_ident(tablename),
                 true, true, '')::text, '')
             FROM pg_tables WHERE schemaname = 'public'",
        )
        .await;
    assert!(tables.contains("riley"));
    let state = home.worker_files.state.path().to_str().unwrap();
    for marker in ["marker-4711", "MARKER-4711", "shown-0815"] {
        assert!(!tables.contains(marker), "{marker} is in the database");
        assert!(
            !home.server.log().contains(marker),
            "{marker} is in the server's log"
        );
        let log = home.worker_files.log.text();
        assert!(!log.contains(marker), "{marker} is in the worker's log");
        // Without the disks of virtual machines, where people write what they want.
        let found = tokio::process::Command::new("grep")
            .args(["-rlaF", "--exclude=*.qcow2", marker, state])
            .output()
            .await
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&found.stdout), "");
    }
}

#[tokio::test]
async fn one_person_can_only_open_so_many() {
    let (home, sandbox) = place().await;
    let other = ready(&home, "Other").await;
    let third = ready(&home, "Third").await;
    let mut pages = Vec::new();
    for sandbox in [&sandbox, &other] {
        for _ in 0..8 {
            pages.push(Page::new(&home.riley, sandbox).await);
        }
    }
    let new = json!({ "size": size() });
    let answer = home.riley.post(&format!("{other}/terminals"), new).await;
    let problem = refused(answer, StatusCode::CONFLICT).await;
    assert!(problem.contains("8 terminals already"), "{problem}");
    let more = start(&home.riley, &third, "").await;
    let answer = home.riley.post(&format!("{more}/show"), show("page")).await;
    let problem = refused(answer, StatusCode::CONFLICT).await;
    assert!(problem.contains("16 terminals open"), "{problem}");
    // A page that closed makes room.
    drop(pages.pop());
    sleep(Duration::from_secs(1)).await;
    Page::open(&home.riley, &more, show("page")).await;
}

/// Stand-ins for npm and `gh`. They do what the files in `/tmp` say, and note what they are
/// asked.
const TOOLS: &str = r#"
cat > /usr/local/bin/npm <<'END'
#!/bin/sh
echo "$PWD npm $*" >> /tmp/asked
if [ "$1" = login ]; then
  echo "Login at: https://www.npmjs.com/login?next=/login/cli/1"; read -r key
  echo "$key" > /tmp/key; exit 0
fi
echo riley-at-npm; echo note > "$npm_config_cache/note"; cat /tmp/errors >&2; exit "$(cat /tmp/code)"
END
cat > /usr/local/bin/gh <<'END'
#!/bin/sh
echo "$PWD gh $*" >> /tmp/asked
case "$PATH $*" in
  /.swarm/bin:*) echo works; exit 0 ;;
  *--help) cat /tmp/help; exit 0 ;;
  *--no-refresh*) cat /tmp/word; exit 0 ;;
esac
cat /tmp/errors >&2; exit "$(cat /tmp/code)"
END
chmod +x /usr/local/bin/npm /usr/local/bin/gh"#;

#[tokio::test]
async fn riley_signs_in_to_tools_and_sees_whether_that_still_works() {
    let home = Home::new().await;
    make_image("tools", "swarm-test-tools").await;
    home.use_image("swarm-test-tools").await;
    let sandbox = home.create("Tests").await;
    home.wait_until(&sandbox, "running").await;
    let riley = &home.riley;
    let [npm, gh] = ["npm", "gh"].map(|tool| format!("{sandbox}/logins/{tool}"));
    assert_eq!(riley.json(&npm).await, "missing");
    assert_eq!(riley.json(&gh).await, "missing");
    home.inside(&sandbox, TOOLS).await;
    let ours = home.inside(&sandbox, "command -v gh").await;
    assert_eq!(ours, "/.swarm/bin/gh");

    let says = async |code: u8, errors: &str| {
        let script = format!("echo {code} > /tmp/code; echo '{errors}' > /tmp/errors");
        home.inside(&sandbox, &script).await;
    };
    for (code, errors, login) in [
        (0, "npm http fetch GET 200 https://a.test/-/whoami", "works"),
        // It only read a name from its settings.
        (0, "", "unknown"),
        (1, "npm error code ENEEDAUTH", "none"),
        (1, "npm error code E401", "ended"),
        (1, "npm error code ENOTFOUND", "unknown"),
    ] {
        says(code, errors).await;
        assert_eq!(riley.json(&npm).await, login, "{errors}");
    }
    // One that never renews anything by itself.
    home.inside(&sandbox, "echo Display > /tmp/help").await;
    for (code, errors, login) in [
        (0, "", "works"),
        (4, "please run: gh auth login", "none"),
        (1, "gh: Bad credentials (HTTP 401)", "ended"),
        (1, "error connecting to api.github.com", "unknown"),
    ] {
        says(code, errors).await;
        assert_eq!(riley.json(&gh).await, login, "{errors}");
    }
    // One that renews logins, and may lose one if that is cut off.
    let ask = "echo 'It is refreshed, unless --no-refresh' > /tmp/help; echo ended > /tmp/word";
    home.inside(&sandbox, ask).await;
    assert_eq!(riley.json(&gh).await, "ended");
    home.inside(&sandbox, "echo riley-at-github > /tmp/word")
        .await;
    assert_eq!(riley.json(&gh).await, "unknown");
    let cant = "echo 'It is refreshed' > /tmp/help; echo > /tmp/asked";
    home.inside(&sandbox, cant).await;
    assert_eq!(riley.json(&gh).await, "unknown");
    let asked = home.inside(&sandbox, "cat /tmp/asked").await;
    assert_eq!(asked, "/ gh auth status --help");
    // The folders for the notes of the tools are gone again.
    let left = home.inside(&sandbox, "ls -A /tmp | tr '\\n' ' '").await;
    assert_eq!(left, "asked code errors help word");

    // Starting again leads to the same terminal.
    let size = json!({ "size": size() });
    let mut id = Value::Null;
    for _ in 0..2 {
        id = done(riley.post(&npm, size.clone()).await).await["id"].clone();
    }
    start(riley, &sandbox, "").await;
    let list = riley.json(&format!("{sandbox}/terminals")).await;
    assert_eq!(list.as_array().unwrap().len(), 2);
    assert_eq!((&list[0]["id"], &list[0]["login"]), (&id, &json!("npm")));
    assert_eq!(
        (&list[0]["folder"], &list[1]["login"]),
        (&json!("/"), &json!(null))
    );
    let terminal = format!("{sandbox}/terminals/{}", id.as_str().unwrap());
    let mut page = Page::open(riley, &terminal, show("page")).await;
    page.until(riley, "/login/cli/1").await;
    page.type_in(riley, "done\r").await;
    assert_eq!(page.end().await.unwrap()["exit"], 0);
    assert_eq!(home.inside(&sandbox, "cat /tmp/key").await, "done");

    // Nothing else can be started like that, and nobody else can ask.
    let other = format!("{sandbox}/logins/sh");
    refused(riley.get(&other).await, StatusCode::NOT_FOUND).await;
    let answer = riley.post(&other, size.clone()).await;
    refused(answer, StatusCode::NOT_FOUND).await;
    for stranger in [&home.alex, &Browser::new(&home.server, "")] {
        assert!(!stranger.get(&npm).await.status().is_success());
        let answer = stranger.post(&npm, size.clone()).await;
        assert!(!answer.status().is_success());
    }
    done(riley.patch(&sandbox, json!({ "running": false })).await).await;
    refused(riley.get(&npm).await, StatusCode::CONFLICT).await;
}
