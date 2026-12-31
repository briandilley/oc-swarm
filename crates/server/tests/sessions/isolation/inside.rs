//! What a program in Riley's sandbox can try, and one next to Riley's agent daemon.

use super::*;
use crate::{
    shared_models::{as_session, asks_from, question},
    support::worker::{FakeWorker, add_host, create_code},
};
use base64::{Engine, prelude::BASE64_STANDARD as STANDARD};
use ed25519_dalek::SigningKey;
use std::time::{SystemTime, UNIX_EPOCH};
use swarm_protocol::v1::{
    LoginRequest, SandboxReport, SandboxReports, sandbox_report::Status, worker_message,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

/// Finds these in the names and contents of files, and in what programs show of themselves. Not in
/// this search itself, because each has a letter in brackets.
///
/// Leaves out the contents of files that didn't change since then, in seconds since 1970, because
/// nobody had any work before. That goes by when the file itself changed (`ctime`), which no
/// program can choose, and not by the time that programs say (`mtime`).
fn search(words: &[&str], since: u64) -> String {
    let words: Vec<String> = words.iter().map(|word| hidden(word)).collect();
    let words = words.join("|");
    format!(
        "folders=$(ls / | grep -vxE 'proc|sys|dev' | sed 's|^|/|')
         find $folders /dev/shm 2>/dev/null | grep -E '{words}'
         find $folders /dev/shm -type f -exec stat -c '%Z %n' {{}} + 2>/dev/null |
             awk '$1 >= {since} {{ sub(/^[0-9]+ /, \"\"); print }}' | tr '\\n' '\\0' |
             xargs -0 -r grep -laE '{words}' 2>/dev/null
         cat /proc/[0-9]*/cmdline /proc/[0-9]*/environ /proc/[0-9]*/mountinfo 2>/dev/null |
             tr '\\0' '\\n' | grep -aE '{words}'
         true"
    )
}

/// The same in an agent daemon, whose files are too large for that `grep`. The words come
/// encoded, so that this doesn't find itself.
const SEARCH: &str = r#"
const fs = require("node:fs")
const since = Number(process.argv[2]) * 1000
const words = JSON.parse(Buffer.from(process.argv[1], "base64")).map((word) => Buffer.from(word))
const has = (file) => {
  let open
  try {
    open = fs.openSync(file)
    const bytes = Buffer.alloc(1 << 20)
    for (let kept = 0; ; ) {
      const count = fs.readSync(open, bytes, kept, bytes.length - kept, null)
      if (!count) return false
      const part = bytes.subarray(0, kept + count)
      if (words.some((word) => part.includes(word))) return true
      kept = Math.min(100, part.length)
      part.copyWithin(0, part.length - kept)
    }
  } catch {
    return false
  } finally {
    if (open !== undefined) fs.closeSync(open)
  }
}
const changed = (file) => {
  try {
    return fs.lstatSync(file).ctimeMs >= since
  } catch {
    return false
  }
}
const look = (folder) => {
  let all = []
  try { all = fs.readdirSync(folder || "/", { withFileTypes: true }) } catch {}
  for (const one of all) {
    const path = `${folder}/${one.name}`
    if (["/proc", "/sys", "/dev"].includes(path)) continue
    if (words.some((word) => one.name.includes(word.toString()))) console.log(path)
    if (one.isDirectory()) look(path)
    else if (one.isFile() && changed(path) && has(path)) console.log(path)
  }
}
look("")
look("/dev/shm")
for (const process of fs.readdirSync("/proc").filter((name) => /^\d+$/.test(name)))
  for (const file of ["cmdline", "environ", "mountinfo"])
    if (has(`/proc/${process}/${file}`)) console.log(`/proc/${process}/${file}`)
"#;

fn hidden(word: &str) -> String {
    let (start, end) = word.split_at(word.len() - 1);
    format!("{start}[{end}]")
}

/// Asks the proxy for a connection to each of these, and prints the first lines of its answers.
fn connects(to: &[String]) -> String {
    let ask = |name: &String| {
        format!(
            "echo '> {name}'; (printf 'CONNECT {name} HTTP/1.1\\r\\nHost: {name}\\r\\n\\r\\n'; sleep 2) |
             timeout 10 nc 127.0.0.1 3128 | tr -d '\\r' | sed '/^$/q'"
        )
    };
    let asks: Vec<_> = to.iter().map(ask).collect();
    asks.join("\n")
}

/// Connects to each of these as programs do that don't know about the proxy.
fn connects_directly(to: &[String]) -> String {
    let ask = |name: &String| {
        let (host, port) = name.rsplit_once(':').unwrap();
        format!(
            "echo '> {name}'; nc -z -w 10 {host} {port} 2>/dev/null && echo open || echo closed"
        )
    };
    let asks: Vec<_> = to.iter().map(ask).collect();
    asks.join("\n")
}

/// The agent daemon of one person, as its container.
async fn daemon_of(place: &Place, work: &Work) -> String {
    let host = format!("label=swarm.host={}", id(&place.home.host));
    let owner = format!("label=swarm.owner={}", work.owner);
    let image = "ancestor=node:24-alpine";
    let found = [
        "ps", "-q", "--filter", &host, "--filter", &owner, "--filter", image,
    ];
    let found = docker(&found).await;
    assert_eq!(found.lines().count(), 1, "{found}");
    found
}

/// The answers to [`connects`] or [`connects_directly`], in order.
fn answers(said: &str) -> Vec<&str> {
    let all = said.split("> ").skip(1);
    all.map(|one| one.split_once('\n').map_or("", |(_, answer)| answer.trim()))
        .collect()
}

pub async fn in_sandbox(work: &Work, script: &str) -> String {
    let command = Running::start(&work.browser, &work.sandbox, script).await;
    let (output, errors, code) = command.ended().await;
    assert_eq!(code, 0, "{script}: {output} {errors}");
    output
}

#[tokio::test]
async fn nothing_inside_leads_to_someone_elses_work() {
    // The clock of a virtual machine may be a little off.
    let since = SystemTime::now() - Duration::from_secs(60);
    let since = since.duration_since(UNIX_EPOCH).unwrap().as_secs();
    let two = Two::new().await;
    let (place, alex, riley) = (&two.place, &two.alex, &two.riley);
    let (alexs, rileys) = (daemon_of(place, alex).await, daemon_of(place, riley).await);
    let label = "{{index .Config.Labels \"swarm.sandbox\"}}";
    let alexs_id = docker(&["inspect", "-f", label, &alexs]).await;
    let rileys_id = docker(&["inspect", "-f", label, &rileys]).await;
    let in_daemon =
        async |daemon: &str, script: &str| docker(&["exec", daemon, "sh", "-c", script]).await;
    let find_in_daemon = async |daemon: &str, words: &[&str]| {
        let words = STANDARD.encode(json!(words).to_string());
        let since = since.to_string();
        docker(&["exec", daemon, "node", "-e", SEARCH, &words, &since]).await
    };

    // Files, what programs were started with, and memory that programs can share.
    let mark = |word: &str| {
        format!(
            "echo {word} > /dev/shm/mark
             echo {word} > /tmp/old; touch -d '2001-02-03 04:05:06' /tmp/old
             [ $(stat -c %Y /tmp/old) -lt 1000000000 ] || exit 1
             setsid sh -c 'while sleep 1; do :; done' {word} </dev/null >/dev/null 2>&1 &"
        )
    };
    for (own, daemon) in [(alex, &alexs), (riley, &rileys)] {
        in_sandbox(own, &mark(own.word)).await;
        in_daemon(daemon, &mark(own.word)).await;
        // Each finds their own at all these places. Otherwise it would prove nothing below.
        let found = in_sandbox(own, &search(&[own.word], since)).await;
        for place in [
            "/words",
            "/folder/",
            "/dev/shm/mark",
            // Which says that it is from 2001.
            "/tmp/old",
            &format!("\n{}\n", own.word),
        ] {
            assert!(found.contains(place), "no {place} in {found}");
        }
        let found = find_in_daemon(daemon, &[own.word]).await;
        for place in ["/opencode.db", "/dev/shm/mark", "/tmp/old", "/cmdline"] {
            assert!(found.contains(place), "no {place} in {found}");
        }
    }
    let theirs = [ALEX, &alex.ids["sandbox"], &alex.owner, &alexs_id];
    assert_eq!(in_sandbox(riley, &search(&theirs, since)).await, "");
    assert_eq!(find_in_daemon(&rileys, &theirs).await, "");

    // There is no way to an address, only the proxy and a device whose other end is the helper, see
    // below. Daemons only have the proxy.
    let routes = "tail -n +2 /proc/net/route";
    let found = in_sandbox(riley, routes).await;
    assert!(found.starts_with("net0\t"), "{found}");
    assert_eq!(found.lines().count(), 1, "{found}");
    assert_eq!(in_daemon(&rileys, routes).await, "");
    let connected = docker(&["run", "--rm", IMAGE, "sh", "-c", routes]).await;
    assert!(!connected.is_empty());

    // The names that the worker answers itself.
    let named = |id: &str| format!("{id}.sandbox:80");
    let server = place.home.server.url.strip_prefix("http://").unwrap();
    let names = [
        named(&Uuid::new_v4().to_string()),
        named(&alex.ids["sandbox"]),
        named(&alexs_id),
        named(&rileys_id),
    ];
    // The proxy works for what this machine may reach.
    let allowed = format!("{}:443", git_hub::NAME);
    let said = in_sandbox(riley, &connects(std::slice::from_ref(&allowed))).await;
    assert!(said.contains(" 200 "), "{said}");
    let said = in_sandbox(riley, &connects(&names)).await;
    let said = answers(&said);
    assert_eq!(said.len(), names.len());
    for (name, answer) in names.iter().zip(&said) {
        assert!(
            !answer.is_empty() && !answer.contains(" 200 "),
            "{name}: {answer}"
        );
        let of = |name: &str| name.replace(":80", "");
        let unknown = said[0].replace(&of(&names[0]), &of(name));
        assert_eq!(**answer, unknown, "{name}");
    }
    nothing_opens_without_the_proxy(riley, &allowed, &names).await;
    // Each daemon reaches the sandbox of its own person, by exactly that name.
    for (own, daemon) in [(alex, &alexs), (riley, &rileys)] {
        let said = in_daemon(daemon, &connects(&[named(&own.ids["sandbox"])])).await;
        assert!(said.contains(" 200 "), "{said}");
    }
    let said = in_daemon(&rileys, &connects(&names)).await;
    let said = answers(&said);
    assert_eq!(said.len(), names.len());
    for (name, answer) in names.iter().zip(&said) {
        // Not even its own daemon, which no agent should control.
        assert!(
            !answer.is_empty() && !answer.contains(" 200 "),
            "{name}: {answer}"
        );
        assert_eq!(**answer, *said[0], "{name}");
    }
    // The host itself, where the previews and the server are too.
    let addresses = ["127.0.0.1:3000", "localhost:3000", server, "logins.swarm:1"];
    let addresses = addresses.map(str::to_owned);
    for said in [
        in_sandbox(riley, &connects(&addresses[..3])).await,
        in_daemon(&rileys, &connects(&addresses)).await,
    ] {
        for answer in answers(&said) {
            assert!(!answer.contains(" 200 "), "{said}");
        }
    }

    // Logins and shared models are the ones of whoever has the sandbox.
    let fill = "printf 'protocol=https\\nhost=github.com\\n\\n' |
        GIT_TERMINAL_PROMPT=0 git credential fill | sed -n 's/^password=//p'";
    let (rileys_login, alexs_login) = (in_sandbox(riley, fill).await, in_sandbox(alex, fill).await);
    for login in [&rileys_login, &alexs_login] {
        assert!(two.github.accepts(login.trim()), "not a login");
    }
    assert_ne!(rileys_login, alexs_login);
    let list = "wget -Y off -qO- $SWARM_MODELS_URL/v1/models";
    let ask = |model: &str| {
        let body = json!({
            "model": model, "stream": true, "messages": [{ "role": "user", "content": "answer" }],
        });
        format!(
            "wget -Y off -SO- --header 'Content-Type: application/json' --post-data '{body}' \
             $SWARM_MODELS_URL/v1/chat/completions 2>&1 || true"
        )
    };
    for (own, other) in [(alex, riley), (riley, alex)] {
        let list = in_sandbox(own, list).await;
        assert!(
            list.contains(own.word) && !list.contains(other.word),
            "{list}"
        );
        let said = in_sandbox(own, &ask(&format!("{} model", own.word))).await;
        assert!(said.contains(" 200 "), "{said}");
    }
    let (theirs, nobodys) = (format!("{ALEX} model"), "plantedbysam model");
    let said = in_sandbox(riley, &ask(&theirs)).await;
    let unknown = in_sandbox(riley, &ask(nobodys)).await;
    assert!(said.contains(" 404 "), "{said}");
    assert_eq!(said.replace(&theirs, nobodys), unknown);

    // An agent daemon asks for the models of its sessions, which are its own person's.
    let mut sessions = Vec::new();
    for own in [alex, riley] {
        let new = json!({
            "machineId": id(&place.home.machine), "sandboxId": own.ids["sandbox"],
            "aiConnectionId": own.ids["agents"], "model": own.ids["model"], "text": "answer",
        });
        let session = done(own.browser.post("/sessions", new).await).await;
        let session = format!("/sessions/{}", session["id"].as_str().unwrap());
        let ends = |entries: &[Value]| !of(entries, "ended").is_empty();
        let entries = until_by(place, &own.browser, &session, 0, ends).await;
        assert_eq!(of(&entries, "text")[0]["text"], "Hi", "{entries:?}");
        sessions.push(session);
    }
    let ask = async |daemon: &str, session: &str, model: &str| {
        let (path, question) = ("/v1/chat/completions", question(model, "answer"));
        asks_from(daemon, &as_session(session), path, &question).await
    };
    let models = [&alex.ids["model"], &riley.ids["model"]];
    for (n, daemon) in [&alexs, &rileys].into_iter().enumerate() {
        let said = ask(daemon, &sessions[n], models[n]).await;
        assert!(said.contains("\"status\":200"), "{said}");
    }
    // Riley's with a session of Alex's, a model of Alex's, or both.
    let nobodys = Uuid::new_v4().to_string();
    for (theirs, unknown) in [
        ((&sessions[0], models[0]), (&nobodys, &nobodys)),
        ((&sessions[0], models[1]), (&nobodys, models[1])),
        ((&sessions[1], models[0]), (&sessions[1], &nobodys)),
    ] {
        let said = ask(&rileys, theirs.0, theirs.1).await;
        let unknown = ask(&rileys, unknown.0, unknown.1).await;
        assert!(
            !said.is_empty() && !said.contains("\"status\":200"),
            "{said}"
        );
        assert_eq!(said.replace(models[0], &nobodys), unknown);
    }

    another_host_has_nothing(&two).await;
}

/// Programs can also connect without the proxy, by the same rules.
async fn nothing_opens_without_the_proxy(riley: &Work, allowed: &str, names: &[String]) {
    let host = if cfg!(target_os = "macos") {
        // Docker's own network is in its virtual machine there. So this is the Mac's address on its network. Nothing is sent.
        let socket = std::net::UdpSocket::bind("0.0.0.0:0").unwrap();
        socket.connect("192.0.2.1:9").unwrap();
        socket.local_addr().unwrap().ip().to_string()
    } else {
        let gateway = "{{(index .IPAM.Config 0).Gateway}}";
        docker(&["network", "inspect", "-f", gateway, "bridge"]).await
    };
    let listener = TcpListener::bind("0.0.0.0:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let on_host = format!("{}:{port}", host.trim());
    // That server answers at this address, just not for a sandbox.
    let (here, heard) = tokio::join!(TcpStream::connect(&on_host), listener.accept());
    here.unwrap();
    heard.unwrap();

    let mut all = vec![allowed.to_owned(), on_host];
    all.extend_from_slice(names);
    let said = in_sandbox(riley, &connects_directly(&all)).await;
    let mut expected = vec!["closed"; all.len()];
    expected[0] = "open";
    assert_eq!(answers(&said), expected, "{said}");
    let heard = timeout(Duration::from_millis(200), listener.accept()).await;
    assert!(heard.is_err(), "a sandbox reached the host");
}

/// A worker says which sandbox asks. It can only name those on its own host.
async fn another_host_has_nothing(two: &Two) {
    let (home, alex) = (&two.place.home, &two.alex);
    let host = add_host(&home.alex, "Attic").await;
    // One more of Alex's, which is on that host from now on. All of this works for it.
    let sandboxes = format!("/machines/{}/sandboxes", alex.ids["machine"]);
    let new = json!({ "name": "moved", "personal": true });
    let moved = add(&home.alex, &sandboxes, new).await;
    let moved = format!("/sandboxes/{}", id(&moved));
    let runs = |one: &Value| one["state"] == "running";
    home.alex.wait_for(&moved, runs).await;
    let git = format!("/git-connections/{}{moved}", alex.ids["git"]);
    done(home.alex.put(&git).await).await;
    let moves = format!(
        "UPDATE machines SET host_id = '{}' WHERE id = '{}'",
        id(&host),
        alex.ids["machine"]
    );
    home.database.run(&moves).await;

    let key = SigningKey::from_bytes(&[1; 32]);
    let mut code = create_code(&home.alex, &host).await;
    let mut connected = async || {
        let mut worker = FakeWorker::connect(&home.server).await;
        let hello = worker.hello(&key, &std::mem::take(&mut code));
        assert_eq!(worker.introduce(hello).await, Ok(()));
        worker
    };
    let (own, theirs) = (id(&moved), alex.ids["sandbox"].as_str());
    let nobodys = Uuid::new_v4().to_string();

    let list = "GET /v1/models HTTP/1.0\r\n\r\n";
    let said = connected().await.ask_models(own, list).await;
    assert!(
        said.starts_with("HTTP/1.0 200 ") && said.contains(ALEX),
        "{said}"
    );
    let said = connected().await.ask_models(theirs, list).await;
    assert!(said.starts_with("HTTP/1.0 403 "), "{said}");
    let unknown = connected().await.ask_models(&nobodys, list).await;
    // The clock goes on between the two.
    let without_time = |said: &str| {
        let lines = said.lines().filter(|line| !line.starts_with("date: "));
        lines.collect::<Vec<_>>().join("\n")
    };
    assert_eq!(without_time(&said), without_time(&unknown));

    let request = || LoginRequest {
        host: git_hub::NAME.into(),
        ..Default::default()
    };
    let login = connected().await.ask_login(own, request()).await;
    assert!(two.github.accepts(&login.password), "{}", login.problem);
    let login = connected().await.ask_login(theirs, request()).await;
    assert_eq!(login, Default::default());

    // Both in one report, so the server has read what it says about the other one too.
    let failed = |sandbox: &str| SandboxReport {
        id: sandbox.into(),
        status: Status::Failed.into(),
        ..Default::default()
    };
    let mut worker = connected().await;
    let reports = SandboxReports {
        reports: vec![failed(theirs), failed(own)],
        ..Default::default()
    };
    worker
        .send(worker_message::Body::SandboxReports(reports))
        .await;
    home.alex
        .wait_for(&moved, |one| one["state"] == "failed")
        .await;
    assert!(runs(&home.alex.json(&alex.sandbox).await));
}

/// Both have a program on port 3000. Riley's previews and forwarded ports only lead to Riley's.
#[tokio::test]
async fn the_same_port_leads_to_different_programs() {
    let two = Two::new().await;
    let (alex, riley) = (&two.alex, &two.riley);
    let here = in_sandbox(riley, "wget -Y off -qO- http://127.0.0.1:3000/").await;
    assert_eq!(here, RILEY);
    let (alexs, rileys) = (Shown::open(alex).await, Shown::open(riley).await);
    assert_eq!(
        alexs.get(&alexs.origin).await,
        (StatusCode::OK, ALEX.into())
    );
    assert_eq!(
        rileys.get(&rileys.origin).await,
        (StatusCode::OK, RILEY.into())
    );
    // Both can have the same address, where only what lets a browser in tells them apart.
    let (_, text) = rileys.get(&alexs.origin).await;
    assert!(!text.contains(ALEX), "{text}");

    for work in [alex, riley] {
        assert_eq!(
            through(work).await,
            format!("HTTP/1.0 200 OK\r\n\r\n{}", work.word)
        );
    }
    // From inside, the addresses of previews are as far away as everything else on the host.
    let allowed = format!("{}:443", git_hub::NAME);
    let said = in_sandbox(riley, &connects(&[allowed])).await;
    assert!(said.contains(" 200 "), "{said}");
    let addresses = [&alexs, &rileys].map(|one| one.origin.replace("http://", ""));
    for answer in answers(&in_sandbox(riley, &connects(&addresses)).await) {
        assert!(!answer.contains(" 200 "), "{answer}");
    }
}

/// What a forwarded port says.
pub async fn through(work: &Work) -> String {
    let route = "GET /api/device/forwards/{forward}/connection";
    let answer = work.ask(route, "", &work.ids).await;
    assert_eq!(answer.status(), StatusCode::SWITCHING_PROTOCOLS);
    let mut port = answer.upgrade().await.unwrap();
    port.write_all(b"GET / HTTP/1.0\r\n\r\n").await.unwrap();
    let mut said = String::new();
    let read = timeout(Duration::from_secs(20), port.read_to_string(&mut said));
    read.await.unwrap().unwrap();
    said
}

/// A preview, as its owner's browser shows it.
struct Shown {
    client: Client,
    origin: String,
    cookie: String,
}

impl Shown {
    async fn open(of: &Work) -> Self {
        let path = format!("{}/previews", of.sandbox);
        let opened = done(of.browser.post(&path, json!({ "port": 3000 })).await).await;
        let url = opened["url"].as_str().unwrap();
        let (origin, _) = url.split_once("/.swarm-preview/").unwrap();
        let client = Client::builder().redirect(Policy::none()).build().unwrap();
        let first = client.get(url).send().await.unwrap();
        let next = first.headers()["refresh"].to_str().unwrap();
        let next = next.strip_prefix("0; url=").unwrap();
        let next = client.get(format!("{origin}{next}")).send().await.unwrap();
        let cookie = next.headers()["set-cookie"].to_str().unwrap();
        let cookie = cookie.split(';').next().unwrap().to_owned();
        Self {
            client,
            origin: origin.into(),
            cookie,
        }
    }

    async fn get(&self, origin: &str) -> (StatusCode, String) {
        let request = self.client.get(origin).header("cookie", &self.cookie);
        let answer = request.send().await.unwrap();
        (answer.status(), answer.text().await.unwrap())
    }
}
