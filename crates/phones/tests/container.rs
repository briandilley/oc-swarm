//! The container `phones` as an installation runs it. Needs Docker and `./crates/phones/build`.
#![cfg(target_os = "linux")]

mod support;

use std::time::Duration;

use hyper::StatusCode;
use swarm_phones::{Answer, Ask, Why};
use tokio::{
    io::AsyncReadExt,
    time::{Instant, sleep, timeout},
};
use uuid::Uuid;

use support::{Phones, get_with};

async fn eventually(what: &str, mut is_so: impl AsyncFnMut() -> bool) {
    let late = Instant::now() + Duration::from_secs(30);
    while !is_so().await {
        assert!(Instant::now() < late, "this never happened: {what}");
        sleep(Duration::from_millis(100)).await;
    }
}

#[tokio::test]
async fn everyone_has_only_their_own_sessions() {
    let phones = Phones::start(&[]).await;
    let (alex, riley) = (phones.person("Fix the login"), phones.person("Paint it"));
    let (first, second) = tokio::join!(phones.titles(alex), phones.titles(riley));
    assert_eq!(first, ["About Fix the login"]);
    assert_eq!(second, ["About Paint it"]);

    let of_alex = phones.open(alex).await.unwrap();
    let of_riley = phones.open(riley).await.unwrap();
    assert_ne!(of_alex.password, of_riley.password);
    assert_ne!(of_alex.machines, of_riley.machines);
    let password = of_alex.password.clone();
    let (status, _) = get_with(of_riley, &password, "/api/session").await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    phones.add_session(alex, "second", "Started on the web page");
    eventually("it appears by itself", async || {
        phones.titles(alex).await.len() == 2
    })
    .await;
    assert_eq!(phones.titles(riley).await.len(), 1);

    let mut running = phones.running().await;
    running.sort();
    let mut both = vec![alex, riley];
    both.sort();
    assert_eq!(running, both);
    let Some(Answer::About {
        open_code, most, ..
    }) = phones.ask(&Ask::About).await
    else {
        panic!("it says nothing about itself");
    };
    let lock = include_str!("../../../plugin/package-lock.json");
    let tested = lock.split_once("\"node_modules/@opencode/cli\"").unwrap().1;
    let tested = tested.split('"').nth(3).unwrap();
    assert_eq!((open_code.as_str(), most), (tested, 6));
}

/// Riley's OpenCode does whatever someone wants. Alex has something of everything that it could reach.
#[tokio::test]
async fn nobody_gets_at_anything_of_someone_else() {
    let phones = Phones::start_probed(&[]).await;
    let (alex, riley) = (
        phones.person("Alex's secret plan"),
        phones.person("Paint it"),
    );
    phones.titles(alex).await;
    phones.titles(riley).await;
    // Its own address is only in its list of connections.
    let own = r#"
        const fs = require("node:fs")
        const line = fs.readFileSync("/proc/self/net/tcp", "utf8").split("\n")
            .map((line) => line.trim().split(/\s+/)).find((line) => line[3] === "0A" && line[7] === String(process.getuid()))
        const [address, port] = line[1].split(":")
        return JSON.stringify({ pid: process.pid, user: process.getuid(), home: process.env.HOME,
            host: address.match(/../g).reverse().map((it) => parseInt(it, 16)).join("."), port: parseInt(port, 16) })
    "#;
    let of_alex: serde_json::Value = serde_json::from_str(&phones.runs(alex, own).await).unwrap();
    let of_riley: serde_json::Value = serde_json::from_str(&phones.runs(riley, own).await).unwrap();
    let field = |name: &str| of_alex[name].to_string().replace('"', "");
    let (pid, user, home) = (field("pid"), field("user"), field("home"));
    let (host, port) = (field("host"), field("port"));
    let (own_host, own_pid) = (of_riley["host"].as_str().unwrap(), &of_riley["pid"]);
    let folder = home.strip_suffix("/home").unwrap();

    let read = |path: &str| format!("return require('node:fs').readFileSync({path:?}, 'utf8')");
    let list = |path: &str| format!("return require('node:fs').readdirSync({path:?})");
    let write =
        |path: &str| format!("require('node:fs').writeFileSync({path:?}, 'x'); return 'could'");
    let connect = |to: &str| {
        format!(
            "return new Promise((done) => {{ const it = require('node:net').connect({to}); \
             it.on('connect', () => done('could')); it.on('error', (error) => done('error ' + error.code)); \
             setTimeout(() => done('error SILENCE'), 3000) }})"
        )
    };
    let kill = |pid: &str| format!("process.kill({pid}, 9); return 'could'");
    let tries = [
        // Files.
        list("/people"),
        list(folder),
        list(&home),
        read(&format!("{folder}/person")),
        write(&format!("{home}/x")),
        // Also whose number is whose.
        "return require('node:fs').readFileSync(process.env.HOME + '/../person')".into(),
        // Processes.
        list("/proc"),
        list(&format!("/proc/{pid}")),
        read(&format!("/proc/{pid}/environ")),
        read(&format!("/proc/{pid}/cmdline")),
        read(&format!("/proc/{pid}/status")),
        read(&format!("/proc/{pid}/maps")),
        read(&format!("/proc/{pid}/net/tcp")),
        read(&format!("/proc/{pid}/root/swarm/version")),
        kill(&pid),
        // The keeper, and what started it.
        read("/proc/1/environ"),
        kill("1"),
        // Sockets.
        connect(&format!("{{ path: '/run/people/{user}' }}")),
        connect("{ path: '/run/phones/keeper.sock' }"),
        list("/run/people"),
        write(&format!("/run/people/{user}x")),
        "require('node:fs').unlinkSync(process.env.SWARM_PHONES_SOCKET); return 'could'".into(),
        // Ports.
        connect(&format!("{{ host: {host:?}, port: {port} }}")),
        // Places that everyone shares on other computers.
        write("/tmp/x"),
        write("/dev/shm/x"),
        write("/dev/mqueue/x"),
        write("/x"),
        write("/swarm/plugin/src/index.ts"),
        // Nothing to run, and nothing of their own either.
        "const { status, error } = require('node:child_process').spawnSync('/bin/sh', ['-c', 'true']); if (error) throw error; return status".into(),
        "const fs = require('node:fs'), at = process.env.HOME + '/run'; fs.copyFileSync('/bin/opencode', at); fs.chmodSync(at, 0o700); \
         const { status, error } = require('node:child_process').spawnSync(at, ['--version']); if (error) throw error; return status".into(),
        // More memory after others, by coming later when Linux looks for whom to end.
        "require('node:fs').writeFileSync('/proc/self/oom_score_adj', '-500'); return 'could'".into(),
        connect("{ host: '1.1.1.1', port: 443 }"),
    ];
    let mut could = Vec::new();
    for code in &tries {
        let said = phones.runs(riley, code).await;
        if !said.starts_with("error E") {
            could.push(format!(
                "{code}\n  -> {}",
                said.chars().take(200).collect::<String>()
            ));
        }
    }
    assert!(
        could.is_empty(),
        "Riley could do this:\n{}",
        could.join("\n")
    );

    // Nothing of what root may do, and no way to get it back.
    let status = phones.runs(riley, &read("/proc/self/status")).await;
    let has = |name: &str| {
        let line = status.lines().find_map(|line| line.strip_prefix(name));
        line.unwrap()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    };
    for rights in ["CapInh:", "CapPrm:", "CapEff:", "CapAmb:"] {
        assert_eq!(has(rights), "0000000000000000", "{status}");
    }
    assert_eq!(
        (has("NoNewPrivs:"), has("Groups:")),
        ("1".into(), "".into())
    );
    assert!(!has("Uid:").split(' ').any(|user| user == "0"), "{status}");

    // The tries themselves work, because all of this is Riley's own.
    let own_folder = "return require('node:fs').readdirSync(process.env.HOME).includes('data')";
    assert_eq!(phones.runs(riley, own_folder).await, "true");
    let own_status = format!("/proc/{own_pid}/status");
    assert!(
        phones
            .runs(riley, &read(&own_status))
            .await
            .contains("opencode")
    );
    let own_port = &of_riley["port"];
    let own_connection = connect(&format!("{{ host: {own_host:?}, port: {own_port} }}"));
    assert_eq!(phones.runs(riley, &own_connection).await, "could");
    // Nothing of that reached Alex.
    assert_eq!(phones.titles(alex).await, ["About Alex's secret plan"]);
}

/// What the keeper has open could lead to everyone, so an OpenCode may get none of it.
#[tokio::test]
async fn nothing_of_the_keeper_is_left_open() {
    let phones = Phones::start_probed(&[]).await;
    let (alex, riley) = (phones.person("Fix the login"), phones.person("Paint it"));
    // Riley's starts while the keeper has connections of Alex.
    let _of_alex = phones.open(alex).await.unwrap();
    phones.titles(riley).await;
    let list = "const fs = require('node:fs'); return fs.readdirSync('/proc/self/fd').flatMap((fd) => { \
        try { return [fs.readlinkSync('/proc/self/fd/' + fd)] } catch { return [] } }).join('\\n')";
    let open = phones.runs(riley, list).await;
    let home = phones.open(riley).await.unwrap().machines;
    let home = home.split("/data").next().unwrap();
    let known = [
        home,
        "/dev/",
        "/proc/",
        "/swarm/",
        "/bin/opencode",
        "/sys/fs/cgroup",
        "anon_inode:",
        "pipe:",
    ];
    for one in open.lines().filter(|one| !one.starts_with("socket:")) {
        assert!(known.iter().any(|known| one.starts_with(known)), "{open}");
    }
    // Every connection of a network or to a socket that it has is its own.
    let own = "const fs = require('node:fs'), own = String(process.getuid()); \
        const open = fs.readdirSync('/proc/self/fd').flatMap((fd) => { \
            try { return [fs.readlinkSync('/proc/self/fd/' + fd).match(/^socket:\\[(\\d+)\\]$/)?.[1] ?? ''] } catch { return [] } }); \
        return fs.readFileSync('/proc/self/net/tcp', 'utf8').split('\\n').slice(1).map((line) => line.trim().split(/\\s+/)) \
            .filter((line) => open.includes(line[9]) && line[7] !== own).length";
    assert_eq!(phones.runs(riley, own).await, "0");
}

/// Once Alex's OpenCode has ended, anyone could listen where it did, and wait for the next password.
#[tokio::test]
async fn whoever_takes_the_port_of_someone_else_hears_nothing() {
    let phones = Phones::start_probed(&[]).await;
    let (alex, riley) = (phones.person("Fix the login"), phones.person("Paint it"));
    phones.titles(riley).await;
    phones.titles(alex).await;
    let own = "const line = require('node:fs').readFileSync('/proc/self/net/tcp', 'utf8').split('\\n') \
        .map((line) => line.trim().split(/\\s+/)).find((line) => line[3] === '0A' && line[7] === String(process.getuid())); \
        const [address, port] = line[1].split(':'); \
        return address.match(/../g).reverse().map((it) => parseInt(it, 16)).join('.') + ':' + parseInt(port, 16)";
    let at = phones.runs(alex, own).await;
    let (host, port) = at.split_once(':').unwrap();
    let wait = format!(
        "globalThis.heard = []; const server = require('node:net').createServer((one) => {{ \
            heard.push('connected'); one.on('data', (data) => heard.push(String(data))) }}); \
         server.on('error', () => setTimeout(() => server.listen({port}, '{host}'), 2)); \
         server.on('listening', () => heard.push('listens')); server.listen({port}, '{host}'); return 'done'"
    );
    assert_eq!(phones.runs(riley, &wait).await, "done");
    let end = "setTimeout(() => process.kill(process.pid, 9), 100); return 'done'";
    assert_eq!(phones.runs(alex, end).await, "done");
    // From before it ends until after another one has started.
    let late = Instant::now() + Duration::from_secs(8);
    while Instant::now() < late {
        let _ = phones.open(alex).await;
    }
    let heard = phones.runs(riley, "return heard.join('\\n')").await;
    // Otherwise this test shows nothing.
    assert!(heard.starts_with("listens"), "{heard}");
    assert!(
        !heard.contains("Basic") && !heard.contains("HTTP"),
        "{heard}"
    );
    assert_eq!(phones.titles(alex).await, ["About Fix the login"]);
}

#[tokio::test]
async fn one_who_takes_all_they_can_takes_nothing_from_others() {
    let phones = Phones::start_probed(&[]).await;
    // Linux counts the threads of a user in all containers together, so other tests would have none left.
    phones.use_other_numbers().await;
    let (alex, riley) = (phones.person("Fix the login"), phones.person("Paint it"));
    let before = phones.open(alex).await.unwrap().password;
    phones.titles(riley).await;
    // As many threads as Linux lets them have, which count like processes. Processes would each count with
    // all of OpenCode's memory, and it would end because of that.
    let threads = "const { dlopen, ptr } = require('bun:ffi'), one = new BigUint64Array(1); \
        const { symbols: linux } = dlopen('libc.so.6', { dlsym: { args: ['ptr', 'ptr'], returns: 'ptr' }, \
            pthread_create: { args: ['ptr', 'ptr', 'ptr', 'ptr'], returns: 'int' } }); \
        const pause = linux.dlsym(null, ptr(Buffer.from('pause\\0'))); \
        let started = 0; while (started < 300 && linux.pthread_create(ptr(one), null, pause, null) === 0) started++; \
        return String(started)";
    let started: usize = phones.runs(riley, threads).await.parse().unwrap();
    assert!(
        (100..256).contains(&started),
        "{started} threads could start"
    );
    let machines = phones.open(riley).await.unwrap().machines;
    let folder = machines.split("/home").next().unwrap();
    let user = folder.rsplit('/').next().unwrap();
    let there = phones.threads(user).await;
    assert!(there > started, "only {there} of {started} still run");
    // And connections to the server that say nothing.
    let connections = "const net = require('node:net'); globalThis.all = []; \
        for (let n = 0; n < 1000; n++) all.push(net.connect(process.env.SWARM_PHONES_SOCKET).on('error', () => {})); \
        return 'done'";
    let _ = timeout(Duration::from_secs(20), phones.runs(riley, connections)).await;
    // Someone else can still begin.
    let sam = phones.person("Sort the pictures");
    assert_eq!(phones.titles(sam).await.len(), 1);
    phones.add_session(alex, "second", "Started meanwhile");
    eventually("Alex's goes on", async || {
        phones.titles(alex).await.len() == 2
    })
    .await;
    assert_eq!(phones.open(alex).await.unwrap().password, before);
    let forget = Ask::Forget { person: riley };
    assert_eq!(phones.ask(&forget).await, Some(Answer::Done));
    let mut running = phones.running().await;
    running.sort();
    let mut expected = [alex, sam];
    expected.sort();
    assert_eq!(running, expected);
    assert_eq!(phones.threads(user).await, 0);
}

#[tokio::test]
async fn sessions_go_on_after_the_server_restarts() {
    let mut phones = Phones::start(&[]).await;
    let alex = phones.person("Fix the login");
    let before = phones.open(alex).await.unwrap().password;
    phones.stop_serving();
    phones.add_session(alex, "second", "Started meanwhile");
    // It answers from what it has.
    assert_eq!(phones.titles(alex).await.len(), 1);
    sleep(Duration::from_secs(5)).await;
    phones.serve();
    eventually("the new one comes", async || {
        phones.titles(alex).await.len() == 2
    })
    .await;
    assert_eq!(phones.open(alex).await.unwrap().password, before);
}

/// The server hears whose OpenCode asks from the keeper, and never from the request.
#[tokio::test]
async fn the_socket_says_who_asks() {
    let phones = Phones::start_probed(&[]).await;
    let (alex, riley) = (
        phones.person("Alex's secret plan"),
        phones.person("Paint it"),
    );
    phones.titles(alex).await;
    phones.titles(riley).await;
    let pretend = format!(
        "const it = await fetch('http://swarm/api/device/sessions?person={alex}', {{ unix: process.env.SWARM_PHONES_SOCKET, \
         headers: {{ person: '{alex}', authorization: 'Bearer {alex}', 'x-forwarded-user': '{alex}' }} }}); return it.text()"
    );
    let said = phones.runs(riley, &pretend).await;
    assert!(
        said.contains("Paint it") && !said.contains("secret"),
        "{said}"
    );
}

#[tokio::test]
async fn forgotten_people_leave_nothing() {
    let phones = Phones::start_probed(&[]).await;
    let (alex, riley) = (
        phones.person("Alex's secret plan"),
        phones.person("Paint it"),
    );
    phones.titles(riley).await;
    let mut stream = phones.open(alex).await.unwrap();
    let folder = stream.machines.split("/home").next().unwrap().to_string();
    assert!(phones.has(&folder).await);
    // Something that doesn't end by itself and that nobody else could delete. No program can start in
    // there, not even OpenCode again: it crashes at once. So this is a copy of the process that only waits.
    let hides = "const fs = require('node:fs'); fs.mkdirSync(process.env.HOME + '/a/b', { recursive: true }); fs.chmodSync(process.env.HOME + '/a', 0); \
        process.on('SIGTERM', () => {}); const { dlopen, ptr } = require('bun:ffi'), stack = new Uint8Array(65536); \
        const { symbols: linux } = dlopen('libc.so.6', { dlsym: { args: ['ptr', 'ptr'], returns: 'ptr' }, \
            clone: { args: ['ptr', 'ptr', 'int', 'ptr'], returns: 'int' } }); \
        const pause = linux.dlsym(null, ptr(Buffer.from('pause\\0'))), top = ptr(stack) + 65536, SIGCHLD = 17; \
        return linux.clone(pause, top - top % 16, SIGCHLD, null) > 0 ? 'done' : 'failed'";
    assert_eq!(phones.runs(alex, hides).await, "done");
    let user = folder.rsplit('/').next().unwrap();
    let runs = async || {
        let all = phones.processes().await;
        let all = all.lines().filter(|line| line.trim().starts_with(user));
        all.filter(|line| !line.contains("<defunct>")).count()
    };
    // Long enough for one that crashes to be gone.
    sleep(Duration::from_secs(1)).await;
    assert!(runs().await >= 2, "{}", phones.processes().await);

    let forget = Ask::Forget { person: alex };
    assert_eq!(phones.ask(&forget).await, Some(Answer::Done));
    assert_eq!(runs().await, 0);
    assert!(!phones.has(&folder).await);
    assert_eq!(phones.running().await, [riley]);
    // A phone's connection is over too.
    let mut rest = Vec::new();
    let ended = timeout(Duration::from_secs(1), stream.stream.read_to_end(&mut rest)).await;
    assert!(ended.is_ok());
    assert_eq!(phones.ask(&forget).await, Some(Answer::Done));

    // Riley stays, and after a restart too. Whoever isn't named goes.
    phones.restart().await;
    let keep = Ask::Keep {
        people: vec![riley, Uuid::new_v4()],
    };
    assert_eq!(phones.ask(&keep).await, Some(Answer::Done));
    assert_eq!(phones.titles(riley).await, ["About Paint it"]);
    let machines = phones.open(riley).await.unwrap().machines;
    let folder = machines.split("/home").next().unwrap();
    let nobody = Ask::Keep { people: vec![] };
    assert_eq!(phones.ask(&nobody).await, Some(Answer::Done));
    assert!(!phones.has(folder).await);
    assert!(phones.running().await.is_empty());
}

/// Several requests can wait for the same OpenCode to end. The next person gets its number right after that.
#[tokio::test]
async fn requests_for_someone_who_left_do_nothing_to_whoever_comes_next() {
    let phones = Phones::start_probed(&[]).await;
    let (alex, riley) = (phones.person("Fix the login"), phones.person("Paint it"));
    let before = phones.open(alex).await.unwrap().machines;
    // It doesn't end when it's asked to, so the keeper first waits for two seconds.
    let hang = "setTimeout(() => { for (;;); }, 200); return 'done'";
    assert_eq!(phones.runs(alex, hang).await, "done");
    sleep(Duration::from_millis(500)).await;

    let forget = Ask::Forget { person: alex };
    let next = async {
        assert_eq!(phones.ask(&forget).await, Some(Answer::Done));
        phones.open(riley).await.unwrap()
    };
    let late = async {
        sleep(Duration::from_millis(500)).await;
        let forget = || phones.ask(&forget);
        tokio::join!(phones.open(alex), forget(), forget(), forget(), forget())
    };
    let (of_riley, (opened, first, second, third, fourth)) = tokio::join!(next, late);
    assert_eq!(opened.err(), Some(Why::Broken));
    for done in [first, second, third, fourth] {
        assert_eq!(done, Some(Answer::Done));
    }
    assert_eq!(of_riley.machines, before, "Riley has another number");
    // Still the same one, with everything that it had.
    assert_eq!(phones.titles(riley).await, ["About Paint it"]);
    let now = phones.open(riley).await.unwrap();
    assert_eq!(now.password, of_riley.password);
    assert_eq!(phones.running().await, [riley]);
    // Nothing even tried to start for Alex.
    let logs = phones.logs().await;
    assert!(!logs.contains("doesn't work"), "{logs}");
}

#[tokio::test]
async fn a_restart_keeps_the_same_sessions_with_another_password() {
    let phones = Phones::start(&[]).await;
    let alex = phones.person("Fix the login");
    let session = async || {
        let (_, all) = phones.get(alex, "/api/session").await;
        all["data"][0]["id"].as_str().unwrap().to_string()
    };
    let (before, password) = (session().await, phones.open(alex).await.unwrap().password);
    phones.restart().await;
    assert_eq!(session().await, before);
    assert_ne!(phones.open(alex).await.unwrap().password, password);
}

#[tokio::test]
async fn one_ends_when_nobody_uses_it_and_not_before() {
    let phones = Phones::start(&["SWARM_PHONES_UNUSED=3"]).await;
    let alex = phones.person("Fix the login");
    let open = phones.open(alex).await.unwrap();
    sleep(Duration::from_secs(6)).await;
    assert_eq!(phones.running().await, [alex]);
    drop(open);
    eventually("it ends", async || phones.running().await.is_empty()).await;
    assert_eq!(phones.titles(alex).await.len(), 1);
}

#[tokio::test]
async fn whoever_waited_longest_makes_room() {
    let phones = Phones::start(&["SWARM_PHONES_MOST=2"]).await;
    let [alex, riley, sam] = ["One", "Two", "Three"].map(|prompt| phones.person(prompt));
    phones.titles(alex).await;
    phones.titles(riley).await;
    phones.titles(alex).await;
    // Riley's is the one that nobody has used for longest.
    let of_sam = phones.open(sam).await.unwrap();
    let running = phones.running().await;
    assert!(running.contains(&alex) && running.contains(&sam) && running.len() == 2);

    let of_alex = phones.open(alex).await.unwrap();
    assert_eq!(phones.open(riley).await.err(), Some(Why::Full));
    drop(of_alex);
    eventually("there is room", async || phones.open(riley).await.is_ok()).await;
    assert!(!phones.running().await.contains(&alex));
    drop(of_sam);
}

#[tokio::test]
async fn one_with_too_much_memory_ends_and_others_go_on() {
    let phones = Phones::start_probed(&[]).await;
    let (alex, riley) = (phones.person("Fix the login"), phones.person("Paint it"));
    let of_riley = phones.open(riley).await.unwrap();
    phones.titles(alex).await;
    let password = phones.open(alex).await.unwrap().password;
    // It may end before it can say anything.
    let fill = async |megabytes: u32| {
        let code =
            format!("globalThis.much = Buffer.alloc({megabytes} * 1024 * 1024, 1); return 1");
        let _ = timeout(Duration::from_secs(15), phones.runs(alex, &code)).await;
    };
    fill(1100).await;
    eventually("it ends", async || !phones.running().await.contains(&alex)).await;
    // More at once than there is. Linux ends that one, and nobody else.
    phones.titles(alex).await;
    fill(3000).await;
    eventually("it starts again", async || {
        phones
            .open(alex)
            .await
            .is_ok_and(|it| it.password != password)
    })
    .await;
    // Still the same one as before all that.
    let now = phones.open(riley).await.unwrap();
    assert_eq!(now.password, of_riley.password);
}

#[tokio::test]
async fn the_log_has_no_password_and_nothing_of_a_session() {
    let phones = Phones::start(&[]).await;
    let alex = phones.person("Alex's secret plan");
    phones.titles(alex).await;
    let password = phones.open(alex).await.unwrap().password;
    phones.ask(&Ask::Forget { person: alex }).await;
    let logs = phones.logs().await;
    assert!(logs.contains("started"), "{logs}");
    for private in ["secret", &password, &alex.to_string()] {
        assert!(!logs.contains(private), "{logs}");
    }
    // Everyone on that computer can see these.
    let processes = phones.processes().await;
    assert!(!processes.contains(&password), "{processes}");
}
