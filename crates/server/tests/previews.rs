//! Previews: the real server, worker and sandboxes, with a program in there that tells what it
//! gets and tries what a hostile one would.

mod support;

use std::time::Duration;

use reqwest::{Client, Response, StatusCode, redirect::Policy};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{Connection, Executor, PgConnection};
use support::{
    browser::{Browser, PASSWORD, done, person, refused, set_access},
    home::Home,
    terminals::Page,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    time::{Instant, sleep, timeout},
};

const PORTS: &[(&str, &str)] = &[("SWARM_PREVIEW_PORTS", "0,0,0")];
const SOON: Duration = Duration::from_secs(2);
const PATIENCE: Duration = Duration::from_secs(20);

/// Answers one request on its input and output. Shows what it got, unless the path asks for more.
const PROGRAM: &str = r#"
end=$(printf '\r')
all=
while IFS= read -r line; do
  line=${line%"$end"}
  [ -n "$line" ] || break
  all="$all$line
"
done
say() { printf '%s\r\n' "$@"; }
case $all in
  *[Uu]pgrade:\ websocket*)
    say "HTTP/1.1 101 Switching Protocols" "Connection: Upgrade" "Upgrade: websocket" ""
    case $all in
      "GET /flood "*) exec yes ;;
    esac
    exec cat ;;
  "GET /flood "*)
    say "HTTP/1.1 200 OK" "Connection: close" ""
    exec yes ;;
  "GET /endless "*)
    say "HTTP/1.1 200 OK" "Connection: close" ""
    while echo tick; do sleep 0.1; done ;;
  "GET /hostile "*)
    say "HTTP/1.1 200 OK" "Content-Length: 4" "Set-Cookie: theirs=1; Path=/" \
      "Set-Cookie: preview=planted; Path=/" "Set-Cookie:  PREVIEW =planted" \
      "Cache-Control: max-age=31536000, immutable" "Alt-Svc: h3=\"evil.test:443\"" \
      "Service-Worker-Allowed: /" "Connection: X-Secret" "X-Secret: 1" "" ok ;;
  "GET /framed "*)
    say "HTTP/1.1 200 OK" "Content-Length: 2" "X-Frame-Options: DENY" \
      "Content-Security-Policy: img-src *; frame-ancestors 'none'" \
      "Set-Cookie: preview-inside=planted; Path=/" "" ok ;;
  "GET /away "*) say "HTTP/1.1 302 Found" "Location: http://localhost:3000/next?a=b" "Content-Length: 0" "" ;;
  "GET /trick "*) say "HTTP/1.1 302 Found" "Location: http://localhost:3000//evil.test/" "Content-Length: 0" "" ;;
  "GET /nonsense "*) echo nonsense ;;
  "GET /large "*)
    say "HTTP/1.1 200 OK" "Connection: close" ""
    seq 5000000 ;;
  "POST /large "*)
    say "HTTP/1.1 200 OK" "Connection: close" ""
    head -c 38888896 | sha256sum ;;
  *) say "HTTP/1.1 200 OK" "Content-Type: text/plain" "Content-Length: ${#all}" ""; printf %s "$all" ;;
esac
"#;

async fn place() -> (Home, String) {
    let home = Home::with_both(&[], PORTS).await;
    let sandbox = ready(&home, "Tests").await;
    (home, sandbox)
}

/// A running sandbox with the program on port 3000.
async fn ready(home: &Home, name: &str) -> String {
    home.use_image("alpine:3.20").await;
    let sandbox = home.create(name).await;
    home.wait_until(&sandbox, "running").await;
    listen(home, &sandbox, 3000).await;
    sandbox
}

async fn listen(home: &Home, sandbox: &str, port: u16) {
    let script = format!(
        "cat > /tmp/program <<'END'\n{PROGRAM}\nEND\n\
         setsid nc -lk -p {port} -e sh /tmp/program </dev/null >/dev/null 2>&1 &"
    );
    home.inside(sandbox, &script).await;
    let listens = |list: &Value| {
        let mut ports = list["ports"].as_array().unwrap().iter();
        ports.any(|one| one["number"] == port)
    };
    home.riley
        .wait_for(&format!("{sandbox}/ports"), listens)
        .await;
}

/// The part of Riley's browser that shows previews.
struct Preview {
    client: Client,
    /// Without a slash at the end.
    origin: String,
    id: String,
    cookie: String,
}

async fn ask(by: &Browser, sandbox: &str, port: u16) -> (String, String) {
    ask_for(by, sandbox, json!({ "port": port })).await
}

async fn ask_for(by: &Browser, sandbox: &str, what: Value) -> (String, String) {
    let path = format!("{sandbox}/previews");
    let answer = done(by.post(&path, what).await).await;
    let text = |name: &str| answer[name].as_str().unwrap().to_owned();
    (text("id"), text("url"))
}

/// What browsers say when a page shows another one inside it.
const INSIDE: [(&str, &str); 2] = [("sec-fetch-mode", "navigate"), ("sec-fetch-dest", "iframe")];

impl Preview {
    async fn open(by: &Browser, sandbox: &str, port: u16) -> Self {
        let (id, url) = ask(by, sandbox, port).await;
        Self::follow(id, &url).await
    }

    async fn follow(id: String, url: &str) -> Self {
        let client = Client::builder().redirect(Policy::none());
        let client = client.build().unwrap();
        let (origin, _) = url.split_once("/.swarm-preview/").unwrap();
        let first = client.get(url).send().await.unwrap();
        assert_eq!(first.status(), StatusCode::OK);
        let next = first.headers()["refresh"].to_str().unwrap();
        let next = next.strip_prefix("0; url=").unwrap();
        let next = client.get(format!("{origin}{next}")).send().await.unwrap();
        assert_eq!(next.status(), StatusCode::SEE_OTHER);
        assert_eq!(next.headers()["location"], "/");
        let cookie = next.headers()["set-cookie"].to_str().unwrap();
        assert!(cookie.contains("HttpOnly; SameSite=Lax"), "{cookie}");
        Self {
            client,
            origin: origin.into(),
            id,
            cookie: cookie.split(';').next().unwrap().into(),
        }
    }

    /// Inside the swarm's page, next to a session.
    async fn open_inside(by: &Browser, sandbox: &str, port: u16) -> Self {
        let (id, url) = ask_for(by, sandbox, json!({ "port": port, "embedded": true })).await;
        let client = Client::builder().redirect(Policy::none());
        let client = client.build().unwrap();
        let (origin, _) = url.split_once("/.swarm-preview/").unwrap();
        let get = async |url: &str, site: &str| {
            let request = client.get(url).header("sec-fetch-site", site);
            let request = INSIDE
                .iter()
                .fold(request, |all, (name, value)| all.header(*name, *value));
            request.send().await.unwrap()
        };
        let first = get(&url, "cross-site").await;
        assert_eq!(first.status(), StatusCode::OK);
        assert_eq!(ancestors(&first), format!("'self' {}", by.url));
        let next = first.headers()["refresh"].to_str().unwrap();
        let next = next.strip_prefix("0; url=").unwrap();
        let next = get(&format!("{origin}{next}"), "same-origin").await;
        assert_eq!(next.status(), StatusCode::SEE_OTHER);
        let cookie = next.headers()["set-cookie"].to_str().unwrap();
        for part in ["HttpOnly", "Secure", "SameSite=None", "Partitioned"] {
            assert!(cookie.split("; ").any(|one| one == part), "{cookie}");
        }
        Self {
            origin: origin.into(),
            id,
            cookie: cookie.split(';').next().unwrap().into(),
            client,
        }
    }

    async fn get(&self, path: &str, headers: &[(&str, &str)]) -> Response {
        let request = self.client.get(format!("{}{path}", self.origin));
        let request = request.header("cookie", format!("a=1; {}; b=2", self.cookie));
        let request = headers.iter().fold(request, |request, (name, value)| {
            request.header(*name, *value)
        });
        request.send().await.unwrap()
    }

    /// A connection that goes on in both directions.
    async fn web_socket(&self, origin: &str) -> (TcpStream, String) {
        self.web_socket_at("/live", origin).await
    }

    async fn web_socket_at(&self, path: &str, origin: &str) -> (TcpStream, String) {
        let host = self.origin.strip_prefix("http://").unwrap();
        let mut stream = TcpStream::connect(host).await.unwrap();
        let request = format!(
            "GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: keep-alive, Upgrade\r\n\
             Upgrade: websocket\r\nOrigin: {origin}\r\nCookie: {}\r\n\r\n",
            self.cookie
        );
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            let next = timeout(PATIENCE, stream.read_u8()).await.unwrap();
            head.push(next.unwrap());
        }
        let head = String::from_utf8(head).unwrap();
        (stream, head.lines().next().unwrap().into())
    }

    async fn echoing(&self) -> TcpStream {
        let (mut stream, status) = self.web_socket(&self.origin).await;
        assert!(status.contains("101"), "{status}");
        stream.write_all(b"hello").await.unwrap();
        let mut answer = [0; 5];
        let echo = timeout(PATIENCE, stream.read_exact(&mut answer)).await;
        echo.unwrap().unwrap();
        assert_eq!(&answer, b"hello");
        stream
    }

    /// Opens two connections, one quiet and one in the middle of an answer.
    async fn busy(&self) -> (TcpStream, Response) {
        let mut endless = self.get("/endless", &[]).await;
        assert!(endless.chunk().await.unwrap().is_some());
        (self.echoing().await, endless)
    }

    async fn is_closed(&self) {
        let answer = self.get("/", &[]).await;
        assert_eq!(answer.status(), StatusCode::FORBIDDEN);
        assert!(answer.text().await.unwrap().contains("preview is closed"));
    }
}

/// Which pages a browser lets show this answer inside them.
fn ancestors(answer: &Response) -> String {
    let policies = answer.headers().get_all("content-security-policy");
    let rules = policies
        .iter()
        .flat_map(|one| one.to_str().unwrap().split(';'));
    let mut all = rules.filter_map(|rule| rule.trim().strip_prefix("frame-ancestors "));
    let only = all.next().expect("anyone may show this inside").to_owned();
    assert_eq!(all.next(), None);
    only
}

async fn end((mut quiet, mut endless): (TcpStream, Response)) {
    let read = quiet.read(&mut [0; 16]).await;
    assert!(matches!(read, Ok(0) | Err(_)), "{read:?}");
    while let Ok(Some(_)) = endless.chunk().await {}
}

/// Checks that both end now.
async fn cut(busy: (TcpStream, Response)) {
    let ended = timeout(SOON, end(busy)).await;
    ended.expect("connections go on");
}

#[tokio::test]
async fn riley_opens_a_preview_and_the_program_sees_a_local_browser() {
    let (home, sandbox) = place().await;
    let riley = &home.riley;
    let (id, url) = ask(riley, &sandbox, 3000).await;
    assert!(url.starts_with("http://127.0.0.1:"), "{url}");
    let first = reqwest::get(&url).await.unwrap();
    assert_eq!(
        first.headers()["clear-site-data"],
        r#""cookies", "storage", "cache""#
    );
    let preview = Preview::follow(id, &url).await;
    // The link worked once.
    let again = preview.client.get(&url).send().await.unwrap();
    assert_eq!(again.status(), StatusCode::GONE);

    let own = [
        ("origin", preview.origin.clone()),
        ("referer", format!("{}/page", preview.origin)),
        ("sec-fetch-site", "same-origin".into()),
        // From a proxy in front of the server.
        ("forwarded", "host=proxy.test".into()),
        ("via", "1.1 proxy.test".into()),
        ("x-forwarded-host", "proxy.test".into()),
        ("x-forwarded-for", "192.168.1.77, proxy.test".into()),
        ("x-real-ip", "proxy.test".into()),
        // Never belongs here, but would open the swarm.
        (
            "cookie",
            "c=3; __Host-sign-in=proxy.test; __HOST-passkey=proxy.test; __Host-provider=proxy.test"
                .into(),
        ),
    ];
    let own: Vec<_> = own.iter().map(|(name, value)| (*name, &**value)).collect();
    let answer = preview.get("/a%20b?c=d", &own).await;
    assert_eq!(answer.status(), StatusCode::OK);
    let seen = answer.text().await.unwrap().to_lowercase();
    for line in [
        "get /a%20b?c=d http/1.1",
        "host: localhost:3000",
        "origin: http://localhost:3000",
        "referer: http://localhost:3000/page",
        "cookie: a=1; b=2; c=3",
    ] {
        assert!(seen.lines().any(|one| one == line), "no {line} in\n{seen}");
    }
    assert!(!seen.contains("proxy.test"), "{seen}");
    let secret = preview.cookie.to_lowercase();
    assert!(!seen.contains(secret.split_once('=').unwrap().1), "{seen}");
    preview.echoing().await;
    let away = preview.get("/away", &[]).await;
    assert_eq!(away.headers()["location"], "/next?a=b");

    // Another port of the same sandbox is next to it, and keeps what the first one stored.
    listen(&home, &sandbox, 5173).await;
    let (_, second) = ask(riley, &sandbox, 5173).await;
    assert!(!second.starts_with(&preview.origin));
    let answer = preview.client.get(&second);
    let answer = answer.header("cookie", &preview.cookie).send().await;
    let forget = answer.unwrap().headers()["clear-site-data"].clone();
    assert_eq!(forget, r#""storage", "cache""#);
    // The same port again is the same preview.
    let (id, same) = ask(riley, &sandbox, 3000).await;
    assert!(id == preview.id && same.starts_with(&preview.origin));
    let answer = preview.client.get(&same);
    let answer = answer.header("cookie", &preview.cookie).send().await;
    let headers = answer.unwrap().headers().clone();
    assert!(!headers.contains_key("clear-site-data"));
    assert_eq!(preview.get("/", &[]).await.status(), StatusCode::OK);

    // Nobody listens there yet, so the page tries again until someone does.
    let later = Preview::open(riley, &sandbox, 8000).await;
    let page = [("sec-fetch-mode", "navigate")];
    let answer = later.get("/", &page).await;
    assert_eq!(answer.status(), StatusCode::BAD_GATEWAY);
    assert_eq!(answer.headers()["refresh"], "2");
    let text = answer.text().await.unwrap();
    assert!(text.contains("Nothing answers on port 8000."), "{text}");
    listen(&home, &sandbox, 8000).await;
    assert_eq!(later.get("/", &page).await.status(), StatusCode::OK);

    // That counts as use of the sandbox for a while.
    let is_noted = async {
        let noted = "SELECT count(previewed_at)::text FROM sandboxes";
        while home.database.text(noted).await != "1" {
            sleep(Duration::from_millis(500)).await;
        }
    };
    timeout(Duration::from_secs(30), is_noted).await.unwrap();

    // All three places are taken, until one is closed.
    let now = riley.json("/previews").await;
    assert_eq!(now["available"], true);
    let mut ports: Vec<_> = now["open"].as_array().unwrap().iter().collect();
    ports.sort_by_key(|one| one["port"].as_u64());
    assert!(
        ports
            .iter()
            .all(|one| sandbox.ends_with(one["sandboxId"].as_str().unwrap()))
    );
    let ports: Vec<_> = ports
        .iter()
        .map(|one| one["port"].as_u64().unwrap())
        .collect();
    assert_eq!(ports, [3000, 5173, 8000]);
    let none = json!({ "available": true, "open": [] });
    assert_eq!(home.alex.json("/previews").await, none);
    let path = format!("{sandbox}/previews");
    let full = riley.post(&path, json!({ "port": 9000 })).await;
    let problem = refused(full, StatusCode::CONFLICT).await;
    assert!(problem.contains("3 previews open already"), "{problem}");
    done(riley.delete(&format!("/previews/{}", later.id)).await).await;
    later.is_closed().await;
    ask(riley, &sandbox, 9000).await;

    let audit = home.alex.json("/audit").await.to_string();
    assert!(!audit.contains("review"), "{audit}");
    let log = home.server.log();
    assert!(!log.contains("a%20b") && !log.contains(&second), "{log}");
}

#[tokio::test]
async fn large_files_arrive_complete_in_both_directions() {
    let (home, sandbox) = place().await;
    let preview = Preview::open(&home.riley, &sandbox, 3000).await;
    let large: String = (1..=5_000_000).map(|line| format!("{line}\n")).collect();
    assert_eq!(large.len(), 38_888_896);

    let answer = preview.get("/large", &[]).await.bytes().await.unwrap();
    // Without showing both if they differ.
    assert!(answer == large.as_bytes(), "{} bytes", answer.len());

    let sum = Sha256::digest(&large);
    let sum: String = sum.iter().map(|byte| format!("{byte:02x}")).collect();
    let request = preview.client.post(format!("{}/large", preview.origin));
    let request = request
        .header("cookie", &preview.cookie)
        .header("origin", &preview.origin);
    let answer = request.body(large).send().await.unwrap();
    assert_eq!(answer.status(), StatusCode::OK);
    assert_eq!(answer.text().await.unwrap(), format!("{sum}  -\n"));
}

#[tokio::test]
async fn a_hostile_preview_stays_alone() {
    let (home, sandbox) = place().await;
    let riley = &home.riley;
    let preview = Preview::open(riley, &sandbox, 3000).await;

    // What the program says about more than its own page.
    let answer = preview.get("/hostile", &[]).await;
    let headers = answer.headers();
    let cookies: Vec<_> = headers.get_all("set-cookie").iter().collect();
    assert_eq!(cookies, ["theirs=1; Path=/"]);
    assert_eq!(headers["cache-control"], "private, no-cache");
    for name in ["alt-svc", "service-worker-allowed", "x-secret"] {
        assert!(!headers.contains_key(name), "{name}");
    }
    let trick = preview.get("/trick", &[]).await;
    assert_eq!(
        trick.headers()["location"],
        "http://localhost:3000//evil.test/"
    );
    let nonsense = preview.get("/nonsense", &[]).await;
    assert_eq!(nonsense.status(), StatusCode::BAD_GATEWAY);

    // Other sites, such as an old page of another sandbox at another port.
    let fetch = [("sec-fetch-mode", "cors"), ("sec-fetch-dest", "empty")];
    let frame = [("sec-fetch-mode", "navigate"), ("sec-fetch-dest", "iframe")];
    let click = [
        ("sec-fetch-mode", "navigate"),
        ("sec-fetch-dest", "document"),
    ];
    for site in ["cross-site", "same-site"] {
        let from =
            |more: [(&'static str, &'static str); 2]| [("sec-fetch-site", site), more[0], more[1]];
        for (how, expected) in [
            (fetch, StatusCode::FORBIDDEN),
            (frame, StatusCode::FORBIDDEN),
            (click, StatusCode::OK),
        ] {
            let answer = preview.get("/", &from(how)).await;
            assert_eq!(answer.status(), expected, "{site} {how:?}");
        }
    }
    for origin in ["http://127.0.0.1:1", "http://evil.test", "null"] {
        let (_, status) = preview.web_socket(origin).await;
        assert!(status.contains("403"), "{origin}: {status}");
        let answer = preview.get("/", &[("origin", origin)]).await;
        assert_eq!(answer.status(), StatusCode::FORBIDDEN);
    }
    let worker = [
        ("service-worker", "script"),
        ("sec-fetch-site", "same-origin"),
    ];
    let answer = preview.get("/worker.js", &worker).await;
    assert_eq!(answer.status(), StatusCode::FORBIDDEN);
    // A name that someone made point here, and the swarm's own.
    let port = preview.origin.rsplit(':').next().unwrap();
    for host in ["evil.test", "localhost", "192.168.1.20"] {
        let host = format!("{host}:{port}");
        let answer = preview.get("/", &[("host", &host)]).await;
        assert_eq!(answer.status(), StatusCode::MISDIRECTED_REQUEST, "{host}");
    }
    let other = Preview {
        client: preview.client.clone(),
        origin: preview.origin.clone(),
        id: String::new(),
        cookie: "preview=guessed".into(),
    };
    other.is_closed().await;

    // The swarm never answers a browser where previews are.
    let swarm = home.server.url.rsplit(':').next().unwrap();
    let there = format!("http://127.0.0.1:{swarm}");
    let sign_in = json!({ "username": "riley", "password": PASSWORD });
    let request = preview.client.post(format!("{there}/api/sign-in"));
    let request = request.header("sec-fetch-site", "same-origin");
    let request = request.header("sec-fetch-mode", "cors").json(&sign_in);
    let answer = request.send().await.unwrap();
    assert_eq!(answer.status(), StatusCode::FORBIDDEN);
    assert!(!answer.headers().contains_key("set-cookie"));
    let request = preview.client.get(format!("{there}//evil.test/?a=b"));
    let request = request.header("sec-fetch-mode", "navigate");
    let answer = request.send().await.unwrap();
    assert_eq!(answer.status(), StatusCode::SEE_OTHER);
    let to = answer.headers()["location"].to_str().unwrap();
    assert_eq!(to, format!("{}//evil.test/?a=b", home.server.url));
    // Hosts and scripts go on.
    let answer = reqwest::get(format!("{there}/api/status")).await.unwrap();
    assert_eq!(answer.status(), StatusCode::OK);
    // Nor does it tell another site anything, even with Riley's sign-in.
    for site in ["cross-site", "same-site"] {
        let request = riley.client.get(format!("{}/api{sandbox}", riley.url));
        let answer = request.header("sec-fetch-site", site).send().await.unwrap();
        assert_eq!(answer.status(), StatusCode::FORBIDDEN);
        assert_eq!(
            answer.headers()["cross-origin-opener-policy"],
            "same-origin"
        );
    }
    riley.json(&sandbox).await;
}

#[tokio::test]
async fn only_the_swarms_page_shows_a_preview_inside() {
    let (home, sandbox) = place().await;
    let riley = &home.riley;
    let swarm = format!("'self' {}", riley.url);
    let page = reqwest::get(&riley.url).await.unwrap();
    let policy = page.headers()["content-security-policy"].to_str().unwrap();
    assert!(policy.contains("frame-ancestors 'none'"), "{policy}");

    let inside = Preview::open_inside(riley, &sandbox, 3000).await;
    let port = inside.origin.rsplit(':').next().unwrap();
    assert!(policy.contains(&format!("http://*:{port}")), "{policy}");
    let is_embedded = async || {
        let now = riley.json("/previews").await;
        let open = &now["open"][0];
        assert_eq!(open["id"], *inside.id);
        (open["embedded"] == true, open["arrived"] == true)
    };
    // The browser may have refused the cookie, or stopped at the certificate.
    assert_eq!(is_embedded().await, (false, false));

    let own = |site: &'static str| [("sec-fetch-site", site), INSIDE[0], INSIDE[1]];
    let answer = inside.get("/", &own("same-origin")).await;
    assert_eq!(answer.status(), StatusCode::OK);
    assert_eq!(ancestors(&answer), swarm);
    let seen = answer.text().await.unwrap();
    let secret = inside.cookie.split_once('=').unwrap().1;
    assert!(!seen.contains(secret), "{seen}");
    assert_eq!(is_embedded().await, (true, false));
    inside.echoing().await;

    // The program is meant for elsewhere later, and may want nobody to show it inside there.
    let answer = inside.get("/framed", &own("same-origin")).await;
    assert_eq!(ancestors(&answer), swarm);
    let headers = answer.headers();
    assert!(!headers.contains_key("set-cookie"));
    let mut policies = headers.get_all("content-security-policy").iter();
    assert_eq!(policies.next().unwrap(), "img-src *");

    // Browsers may send this cookie from any site, so nothing from elsewhere gets anywhere. Not
    // even a page that shows this inside, or a click.
    let fetch = [("sec-fetch-mode", "cors"), ("sec-fetch-dest", "empty")];
    let picture = [("sec-fetch-mode", "no-cors"), ("sec-fetch-dest", "image")];
    let click = [
        ("sec-fetch-mode", "navigate"),
        ("sec-fetch-dest", "document"),
    ];
    for site in ["cross-site", "same-site", "none"] {
        for how in [fetch, picture, INSIDE, click] {
            let from = [("sec-fetch-site", site), how[0], how[1]];
            let answer = inside.get("/", &from).await;
            assert_eq!(answer.status(), StatusCode::FORBIDDEN, "{from:?}");
            assert_eq!(ancestors(&answer), "'none'");
        }
    }
    // Nor does a browser that doesn't say where it comes from.
    let answer = inside.get("/", &[]).await;
    assert_eq!(answer.status(), StatusCode::FORBIDDEN);
    for origin in ["http://evil.test", "null", &riley.url] {
        let (_, status) = inside.web_socket(origin).await;
        assert!(status.contains("403"), "{origin}: {status}");
        let answer = inside.get("/", &[("origin", origin)]).await;
        assert_eq!(answer.status(), StatusCode::FORBIDDEN);
    }

    // A tab has its own cookie, which opens nothing inside a page, and the other way round.
    let tab = Preview::open(riley, &sandbox, 3000).await;
    assert_eq!((&tab.id, &tab.origin), (&inside.id, &inside.origin));
    let name = |preview: &Preview| preview.cookie.split_once('=').unwrap().0.to_owned();
    assert_ne!(name(&tab), name(&inside));
    assert_eq!(is_embedded().await, (true, true));
    let answer = tab.get("/", &own("cross-site")).await;
    assert_eq!(answer.status(), StatusCode::FORBIDDEN);
    let answer = tab.get("/framed", &[]).await;
    let policies = answer.headers().get_all("content-security-policy");
    let policies: Vec<_> = policies.iter().collect();
    // What the program says counts there. The browser keeps to both.
    assert_eq!(
        policies,
        [
            "img-src *; frame-ancestors 'none'",
            "frame-ancestors 'self'"
        ]
    );

    // Each link only works where it is for, and is still good after that.
    let what = json!({ "port": 3000, "embedded": true });
    let (_, link) = ask_for(riley, &sandbox, what).await;
    assert_eq!(is_embedded().await, (false, true));
    let refused = tab.client.get(&link).send().await.unwrap();
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    assert_eq!(ancestors(&refused), swarm);
    assert!(refused.text().await.unwrap().contains("Open in tab"));
    let enter = link.replace("/open/", "/enter/");
    let answer = tab.client.get(&enter).send().await.unwrap();
    assert_eq!(answer.status(), StatusCode::GONE);
    let request = tab.client.get(&link).header("sec-fetch-dest", "iframe");
    let answer = request.header("cookie", &inside.cookie).send().await;
    let answer = answer.unwrap();
    assert_eq!(answer.status(), StatusCode::OK);
    // It showed this sandbox there already, so it keeps what that stored.
    assert!(!answer.headers().contains_key("clear-site-data"));
    // A link for a tab leaves the other one as it is.
    let (_, tabs) = ask(riley, &sandbox, 3000).await;
    let answer = tab.client.get(&link).header("sec-fetch-dest", "iframe");
    assert_eq!(answer.send().await.unwrap().status(), StatusCode::OK);
    let request = tab.client.get(&tabs).header("sec-fetch-dest", "iframe");
    let refused = request.send().await.unwrap();
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    assert_eq!(ancestors(&refused), "'self'");

    // Closing it there leaves a tab alone, also one that hasn't got there yet. Without one, it ends.
    let close = format!("/previews/{}/inside", inside.id);
    let still_open = async || {
        let now = riley.json("/previews").await;
        let mut open = now["open"].as_array().unwrap().iter();
        open.any(|one| one["id"] == *inside.id)
    };
    done(riley.delete(&close).await).await;
    assert!(still_open().await);
    assert_eq!(tab.get("/", &[]).await.status(), StatusCode::OK);
    let answer = home.alex.delete(&close).await;
    assert_eq!(answer.status(), StatusCode::NOT_FOUND);
    let alone = Preview::open_inside(riley, &sandbox, 9000).await;
    let (id, _) = ask(riley, &sandbox, 9000).await;
    assert_eq!(id, alone.id);
    let close = format!("/previews/{}/inside", alone.id);
    done(riley.delete(&close).await).await;
    let before = riley.json("/previews").await.to_string();
    assert!(before.contains(&alone.id), "{before}");
    done(riley.delete(&format!("/previews/{}", alone.id)).await).await;
    let alone = Preview::open_inside(riley, &sandbox, 9000).await;
    let close = format!("/previews/{}/inside", alone.id);
    done(riley.delete(&close).await).await;
    let after = riley.json("/previews").await.to_string();
    assert!(!after.contains(&alone.id), "{after}");

    // A browser that showed another sandbox only in a tab still has to forget what is inside the page.
    let other = ready(&home, "Other").await;
    let next = Preview::open(riley, &other, 3000).await;
    let answer = inside.get("/", &own("same-origin")).await;
    assert_eq!(answer.status(), StatusCode::FORBIDDEN);
    let what = json!({ "port": 3000, "embedded": true });
    let (_, link) = ask_for(riley, &other, what).await;
    assert!(link.starts_with(&next.origin));
    let request = next.client.get(&link).header("sec-fetch-dest", "iframe");
    let request = request.header("cookie", format!("{}; {}", next.cookie, inside.cookie));
    let answer = request.send().await.unwrap();
    assert_eq!(
        answer.headers()["clear-site-data"],
        r#""cookies", "storage", "cache""#
    );
}

#[tokio::test]
async fn only_the_owner_opens_previews() {
    let (home, sandbox) = place().await;
    let path = format!("{sandbox}/previews");
    let port = json!({ "port": 3000 });
    let answer = home.alex.post(&path, port.clone()).await;
    assert_eq!(answer.status(), StatusCode::NOT_FOUND);
    let stranger = Browser::new(&home.server, "");
    let answer = stranger.post(&path, port.clone()).await;
    assert_eq!(answer.status(), StatusCode::UNAUTHORIZED);
    let device = format!("{}/api/device{path}", home.riley.url);
    let answer = home.riley.client.post(device).json(&port).send().await;
    assert!(!answer.unwrap().status().is_success());
    for wrong in [json!({}), json!({ "port": 0 }), json!({ "port": 70_000 })] {
        let answer = home.riley.post(&path, wrong).await;
        assert_eq!(answer.status(), StatusCode::UNPROCESSABLE_ENTITY);
    }
    // The helper's own way to the internet, and to models.
    for (port, reason) in [
        (3128, "proxy uses port 3128"),
        (3129, "models use port 3129"),
    ] {
        let own = home.riley.post(&path, json!({ "port": port })).await;
        let problem = refused(own, StatusCode::CONFLICT).await;
        assert!(problem.contains(reason), "{problem}");
    }
    // Also not from Riley's other browser, which has its own.
    let preview = Preview::open(&home.riley, &sandbox, 3000).await;
    let phone = Browser::new(&home.server, "phone");
    done(phone.sign_in("riley", PASSWORD).await).await;
    for other in [&home.alex, &phone] {
        let answer = other.delete(&format!("/previews/{}", preview.id)).await;
        assert_eq!(answer.status(), StatusCode::NOT_FOUND);
    }
    let on_phone = Preview::open(&phone, &sandbox, 3000).await;
    assert_ne!(on_phone.cookie, preview.cookie);
    done(phone.post("/sign-out", Value::Null).await).await;
    timeout(SOON, async {
        while on_phone.get("/", &[]).await.status() != StatusCode::FORBIDDEN {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    // A new password signs out all browsers but the one that chose it.
    done(phone.sign_in("riley", PASSWORD).await).await;
    let on_phone = Preview::open(&phone, &sandbox, 3000).await;
    let busy = on_phone.busy().await;
    done(home.riley.choose_password(PASSWORD).await).await;
    cut(busy).await;
    on_phone.is_closed().await;
    assert_eq!(preview.get("/", &[]).await.status(), StatusCode::OK);
}

#[tokio::test]
async fn losing_the_sandbox_cuts_previews_at_once() {
    let (home, sandbox) = place().await;
    let riley = &home.riley;
    let account = person(&home.alex, "riley").await;
    let again = async || {
        done(riley.patch(&sandbox, json!({ "running": true })).await).await;
        home.wait_until(&sandbox, "running").await;
        listen(&home, &sandbox, 3000).await;
    };

    let preview = Preview::open(riley, &sandbox, 3000).await;
    let busy = preview.busy().await;
    set_access(&home.alex, &home.settings, &account, false).await;
    cut(busy).await;
    preview.is_closed().await;
    set_access(&home.alex, &home.settings, &account, true).await;
    home.wait_until(&sandbox, "stopped").await;
    again().await;
    // It has to be opened again.
    preview.is_closed().await;

    let preview = Preview::open(riley, &sandbox, 3000).await;
    let busy = preview.busy().await;
    done(riley.patch(&sandbox, json!({ "running": false })).await).await;
    cut(busy).await;
    preview.is_closed().await;
    home.wait_until(&sandbox, "stopped").await;
    again().await;

    // Showing another sandbox, whose program would get the cookies of this one.
    let preview = Preview::open(riley, &sandbox, 3000).await;
    let busy = preview.busy().await;
    let other = ready(&home, "Other").await;
    let next = Preview::open(riley, &other, 3000).await;
    cut(busy).await;
    preview.is_closed().await;
    assert_ne!(next.origin, preview.origin);
    assert_ne!(next.cookie, preview.cookie);

    let busy = next.busy().await;
    done(riley.delete(&format!("/previews/{}", next.id)).await).await;
    cut(busy).await;

    let preview = Preview::open(riley, &sandbox, 3000).await;
    let busy = preview.busy().await;
    done(riley.post("/sign-out", Value::Null).await).await;
    cut(busy).await;
    preview.is_closed().await;
}

#[tokio::test]
async fn a_preview_closes_at_once_while_nobody_reads() {
    let (home, sandbox) = place().await;
    let riley = &home.riley;
    for what in ["a WebSocket", "an answer"] {
        let preview = Preview::open(riley, &sandbox, 3000).await;
        let (mut stream, mut answer) = (None, None);
        if what == "a WebSocket" {
            let (mut opened, status) = preview.web_socket_at("/flood", &preview.origin).await;
            assert!(status.contains("101"), "{status}");
            opened.read_u8().await.unwrap();
            stream = Some(opened);
        } else {
            let mut flood = preview.get("/flood", &[]).await;
            assert!(flood.chunk().await.unwrap().is_some());
            answer = Some(flood);
        }
        home.wait_until_stuck(&sandbox, "yes").await;
        done(riley.delete(&format!("/previews/{}", preview.id)).await).await;
        eprintln!("closed while nobody reads {what}");
        // It gave its place back, although nobody reads from it. So all places are free.
        let again = Preview::open(riley, &sandbox, 3000).await;
        let mut all = Vec::new();
        for _ in 0..64 {
            all.push(again.echoing().await);
        }
        done(riley.delete(&format!("/previews/{}", again.id)).await).await;
        drop(stream);
        if let Some(mut answer) = answer {
            // It breaks off, and never looks complete. What still waited in the server is only seen from
            // inside, as in `closing_a_port_cuts_the_answer_of_a_program`.
            let rest = async {
                while answer.chunk().await?.is_some() {}
                Ok::<_, reqwest::Error>(())
            };
            let rest = timeout(PATIENCE, rest).await.expect("it goes on");
            assert!(rest.is_err(), "it ended well");
        }
    }
}

/// Returns the end of the link, which is its secret.
async fn share(by: &Browser, sandbox: &str, port: u16) -> String {
    let path = format!("{sandbox}/shared-previews");
    let answer = done(by.post(&path, json!({ "port": port })).await).await;
    let link = answer["link"].as_str().unwrap();
    let (_, secret) = link.split_once("/shared-previews/").unwrap();
    secret.to_owned()
}

/// Opens what someone else shared.
async fn visit(by: &Browser, secret: &str) -> Preview {
    let link = format!("/preview-links/{secret}");
    let answer = done(by.post(&link, Value::Null).await).await;
    let id = answer["id"].as_str().unwrap().to_owned();
    Preview::follow(id, answer["url"].as_str().unwrap()).await
}

async fn leads_nowhere(by: &Browser, secret: &str) {
    let link = format!("/preview-links/{secret}");
    for answer in [by.get(&link).await, by.post(&link, Value::Null).await] {
        assert_eq!(answer.status(), StatusCode::NOT_FOUND);
    }
}

#[tokio::test]
async fn only_people_with_the_link_open_a_shared_port() {
    let (home, sandbox) = place().await;
    let (riley, alex) = (&home.riley, &home.alex);
    let shares = format!("{sandbox}/shared-previews");
    let port = json!({ "port": 3000 });
    // Not theirs to share, not even for an administrator.
    let answer = alex.post(&shares, port.clone()).await;
    assert_eq!(answer.status(), StatusCode::NOT_FOUND);
    let own = riley.post(&shares, json!({ "port": 3129 })).await;
    refused(own, StatusCode::CONFLICT).await;

    let secret = share(riley, &sandbox, 3000).await;
    let link = format!("/preview-links/{secret}");
    let stranger = Browser::new(&home.server, "");
    for answer in [
        stranger.get(&link).await,
        stranger.post(&link, Value::Null).await,
    ] {
        assert_eq!(answer.status(), StatusCode::UNAUTHORIZED);
    }
    leads_nowhere(alex, "guessed").await;
    let list = riley.json("/shared-previews").await;
    assert_eq!(list.as_array().unwrap().len(), 1);
    assert!(!list.to_string().contains(&secret));
    let id = list[0]["id"].as_str().unwrap();
    // Knowing its ID is not enough.
    leads_nowhere(alex, id).await;
    assert_eq!(alex.json("/shared-previews").await, json!([]));
    let answer = alex.delete(&format!("/shared-previews/{id}")).await;
    assert_eq!(answer.status(), StatusCode::NOT_FOUND);
    let again = riley.post(&shares, port.clone()).await;
    let problem = refused(again, StatusCode::CONFLICT).await;
    assert!(problem.contains("shared already"), "{problem}");

    let invitation = alex.json(&link).await;
    let expected = [
        ("by", json!("riley")),
        ("own", json!(false)),
        ("ready", json!(true)),
    ];
    for (name, value) in expected {
        assert_eq!(invitation[name], value, "{invitation}");
    }
    // Looking opens nothing.
    assert_eq!(alex.json("/previews").await["open"], json!([]));
    let visit = visit(alex, &secret).await;
    assert_eq!(visit.get("/", &[]).await.status(), StatusCode::OK);
    // Nothing else of the sandbox comes with it.
    for path in ["", "/ports", "/files?path=/", "/terminals"] {
        let answer = alex.get(&format!("{sandbox}{path}")).await;
        assert_eq!(answer.status(), StatusCode::NOT_FOUND, "{path}");
    }
    listen(&home, &sandbox, 9000).await;
    let own = format!("{sandbox}/previews");
    let other = alex.post(&own, json!({ "port": 9000 })).await;
    assert_eq!(other.status(), StatusCode::NOT_FOUND);

    // Using it for longer than the server waits before it notes that isn't use of the sandbox.
    let busy = visit.busy().await;
    sleep(Duration::from_secs(12)).await;
    let noted = "SELECT count(*)::text FROM sandboxes WHERE previewed_at IS NOT NULL";
    assert_eq!(home.database.text(noted).await, "0");

    // Everyone has a pass of their own, and the owner's preview goes on.
    let own = Preview::open(riley, &sandbox, 3000).await;
    assert_ne!(own.cookie, visit.cookie);
    let through_link = self::visit(riley, &secret).await;
    assert_eq!(through_link.id, own.id);
    done(riley.delete(&format!("/shared-previews/{id}")).await).await;
    cut(busy).await;
    visit.is_closed().await;
    leads_nowhere(alex, &secret).await;
    assert_eq!(through_link.get("/", &[]).await.status(), StatusCode::OK);

    // A new link is for a new share. The old one stays dead, and nobody told administrators.
    let new = share(riley, &sandbox, 3000).await;
    leads_nowhere(alex, &secret).await;
    self::visit(alex, &new).await;
    let log = alex.json("/audit").await.to_string();
    assert!(
        log.contains("riley") && !log.to_lowercase().contains("preview"),
        "{log}"
    );
}

#[tokio::test]
async fn a_shared_port_ends_with_what_it_depends_on() {
    let (home, sandbox) = place().await;
    let (riley, alex) = (&home.riley, &home.alex);
    let secret = share(riley, &sandbox, 3000).await;
    let link = format!("/preview-links/{secret}");

    // Whoever visits signs out, and only they are cut off.
    let phone = Browser::new(&home.server, "phone");
    done(phone.sign_in("alex", PASSWORD).await).await;
    let on_phone = visit(&phone, &secret).await;
    let visiting = visit(alex, &secret).await;
    let busy = on_phone.busy().await;
    done(phone.post("/sign-out", Value::Null).await).await;
    cut(busy).await;
    on_phone.is_closed().await;
    assert_eq!(visiting.get("/", &[]).await.status(), StatusCode::OK);

    // It works again with the sandbox, but nobody who visits can start that.
    let busy = visiting.busy().await;
    done(riley.patch(&sandbox, json!({ "running": false })).await).await;
    cut(busy).await;
    home.wait_until(&sandbox, "stopped").await;
    assert_eq!(alex.json(&link).await["ready"], false);
    let answer = alex.post(&link, Value::Null).await;
    let problem = refused(answer, StatusCode::CONFLICT).await;
    assert!(problem.contains("right now"), "{problem}");
    assert_eq!(riley.json(&sandbox).await["state"], "stopped");
    let start = async || {
        done(riley.patch(&sandbox, json!({ "running": true })).await).await;
        home.wait_until(&sandbox, "running").await;
        listen(&home, &sandbox, 3000).await;
    };
    start().await;
    let visiting = visit(alex, &secret).await;

    // Losing the machine ends it for good.
    let busy = visiting.busy().await;
    let account = person(alex, "riley").await;
    set_access(alex, &home.settings, &account, false).await;
    cut(busy).await;
    leads_nowhere(alex, &secret).await;
    set_access(alex, &home.settings, &account, true).await;
    home.wait_until(&sandbox, "stopped").await;
    start().await;
    leads_nowhere(alex, &secret).await;
    assert_eq!(riley.json("/shared-previews").await, json!([]));

    // So does its time.
    let secret = share(riley, &sandbox, 3000).await;
    let days =
        "SELECT round(extract(epoch FROM ends_at - now()) / 86400)::text FROM shared_previews";
    assert_eq!(home.database.text(days).await, "7");
    let visiting = visit(alex, &secret).await;
    let busy = visiting.busy().await;
    home.database
        .run("UPDATE shared_previews SET ends_at = now()")
        .await;
    timeout(PATIENCE, end(busy)).await.unwrap();
    leads_nowhere(alex, &secret).await;
    assert_eq!(riley.json("/shared-previews").await, json!([]));

    // And its sandbox.
    let secret = share(riley, &sandbox, 3000).await;
    let visiting = visit(alex, &secret).await;
    let busy = visiting.busy().await;
    done(riley.delete(&sandbox).await).await;
    cut(busy).await;
    leads_nowhere(alex, &secret).await;
}

/// Until a connection to the database is like this, such as one that waits for another.
async fn until(home: &Home, activity: &str) {
    let count = format!(
        "SELECT count(*)::text FROM pg_stat_activity
         WHERE datname = current_database() AND pid <> pg_backend_pid() AND {activity}"
    );
    let comes = async {
        while home.database.text(&count).await == "0" {
            sleep(Duration::from_millis(50)).await;
        }
    };
    timeout(PATIENCE, comes).await.expect(activity);
}

#[tokio::test]
async fn whoever_loses_access_meanwhile_shares_nothing() {
    let (home, sandbox) = place().await;
    let (riley, alex) = (&home.riley, &home.alex);
    let account = person(alex, "riley").await;

    // Riley is first. This holds their change until the one that takes the machine away waits for it, or for ten
    // seconds if that one doesn't wait.
    let hold = "CREATE FUNCTION hold() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN
            FOR i IN 1..100 LOOP
                PERFORM pg_sleep(0.1), pg_stat_clear_snapshot();
                EXIT WHEN EXISTS (SELECT 1 FROM pg_stat_activity
                    WHERE datname = current_database() AND wait_event_type = 'Lock'
                        AND query LIKE 'DELETE FROM runner_grants%');
            END LOOP;
            RETURN NULL;
        END $$;
        CREATE TRIGGER hold AFTER INSERT ON shared_previews FOR EACH ROW EXECUTE FUNCTION hold()";
    home.database.run(hold).await;
    let (secret, ()) = tokio::join!(share(riley, &sandbox, 3000), async {
        until(&home, "wait_event = 'PgSleep'").await;
        set_access(alex, &home.settings, &account, false).await;
    });
    home.database.run("DROP FUNCTION hold CASCADE").await;
    set_access(alex, &home.settings, &account, true).await;
    leads_nowhere(alex, &secret).await;
    assert_eq!(riley.json("/shared-previews").await, json!([]));

    // Alex is first.
    home.wait_until(&sandbox, "stopped").await;
    done(riley.patch(&sandbox, json!({ "running": true })).await).await;
    home.wait_until(&sandbox, "running").await;
    let mut database = PgConnection::connect(&home.database.url()).await.unwrap();
    let mut taken = database.begin().await.unwrap();
    taken
        .execute(
            "DELETE FROM runner_grants WHERE user_id = (SELECT id FROM users WHERE username = 'riley')",
        )
        .await
        .unwrap();
    let shares = format!("{sandbox}/shared-previews");
    let (answer, ()) = tokio::join!(riley.post(&shares, json!({ "port": 3000 })), async {
        until(&home, "wait_event_type = 'Lock'").await;
        taken.commit().await.unwrap();
    });
    assert_eq!(answer.status(), StatusCode::NOT_FOUND);
    let shared = "SELECT count(*)::text FROM shared_previews";
    assert_eq!(home.database.text(shared).await, "0");
}

#[tokio::test]
async fn a_reset_ends_sharing() {
    let home = Home::with_both(&[], PORTS).await;
    home.use_image("alpine:3.20").await;
    let (riley, alex) = (&home.riley, &home.alex);
    let set_up = format!("{}/set-up", home.machine);
    let id = |made: &Value| format!("/sandboxes/{}", made["id"].as_str().unwrap());
    let sandbox = id(&done(riley.post(&set_up, Value::Null).await).await);
    home.wait_until(&sandbox, "running").await;
    listen(&home, &sandbox, 3000).await;
    let secret = share(riley, &sandbox, 3000).await;
    let visiting = visit(alex, &secret).await;
    let busy = visiting.busy().await;

    let reset = format!("{sandbox}/reset");
    let new = id(&done(riley.post(&reset, json!({ "sessions": [] })).await).await);
    cut(busy).await;
    visiting.is_closed().await;
    // Not even with the same port in the new sandbox.
    home.wait_until(&new, "running").await;
    listen(&home, &new, 3000).await;
    leads_nowhere(alex, &secret).await;
    assert_eq!(riley.json("/shared-previews").await, json!([]));
}

#[tokio::test]
async fn visitors_leave_room_for_the_owner() {
    let (home, sandbox) = place().await;
    let secret = share(&home.riley, &sandbox, 3000).await;
    let visiting = visit(&home.alex, &secret).await;
    let mut all = Vec::new();
    for _ in 0..32 {
        all.push(visiting.echoing().await);
    }
    let own = Preview::open(&home.riley, &sandbox, 3000).await;
    let (theirs, own) = tokio::join!(visiting.get("/", &[]), async {
        let since = Instant::now();
        (own.get("/", &[]).await.status(), since.elapsed())
    });
    assert_eq!(theirs.status(), StatusCode::BAD_GATEWAY);
    let text = theirs.text().await.unwrap();
    assert!(text.contains("Too many people"), "{text}");
    assert_eq!(own.0, StatusCode::OK);
    assert!(own.1 < Duration::from_secs(5), "{own:?}");
}

#[tokio::test]
async fn a_page_with_many_connections_leaves_room_for_the_rest() {
    let (home, sandbox) = place().await;
    let riley = &home.riley;
    let preview = Preview::open(riley, &sandbox, 3000).await;
    let mut all = Vec::new();
    for _ in 0..64 {
        all.push(preview.echoing().await);
    }
    let since = Instant::now();
    let answer = preview.get("/", &[]).await;
    assert_eq!(answer.status(), StatusCode::BAD_GATEWAY);
    let text = answer.text().await.unwrap();
    assert!(text.contains("64 connections open already"), "{text}");
    assert!(since.elapsed() >= Duration::from_secs(9));

    // Terminals and commands go on.
    let (_, mut terminal) = Page::new(riley, &sandbox).await;
    assert!(terminal.run(riley, "echo here").await.starts_with("here\n"));
    // Whoever waits gets the next free place.
    let free = async {
        sleep(Duration::from_secs(1)).await;
        all.pop();
    };
    let (answer, ()) = tokio::join!(preview.get("/", &[]), free);
    assert_eq!(answer.status(), StatusCode::OK);
}

#[tokio::test]
async fn a_restored_server_shows_nothing_until_it_is_open() {
    let (mut home, sandbox) = place().await;
    let before = Preview::open(&home.riley, &sandbox, 3000).await;
    let (_, link) = ask(&home.riley, &sandbox, 5173).await;
    let (_, link) = link.split_once("/.swarm-preview/").unwrap();
    let secret = share(&home.riley, &sandbox, 3000).await;
    let busy = before.busy().await;
    home.server.process.kill().await.unwrap();
    cut(busy).await;
    home.database.finish_restore().await;
    home.start_server_again().await;

    // An administrator may use the machine too, and gets no further.
    let alex = &home.alex;
    done(alex.sign_in("alex", PASSWORD).await).await;
    let answers = [
        alex.get(&format!("{sandbox}/ports")).await,
        alex.post(&format!("{sandbox}/previews"), json!({ "port": 3000 }))
            .await,
    ];
    for answer in answers {
        let reason = refused(answer, StatusCode::CONFLICT).await;
        assert!(
            reason.contains("until an administrator opens it"),
            "{reason}"
        );
    }
    assert_eq!(alex.json("/previews").await["open"], json!([]));
    // What Riley's browser still has leads nowhere.
    let line = home.server.wait_for_line("previews").await;
    let (_, places) = line.trim().rsplit_once('[').unwrap();
    let places: Vec<_> = places.trim_end_matches(']').split(", ").collect();
    assert_eq!(places.len(), 3, "{line}");
    for place in places {
        let origin = format!("http://127.0.0.1:{place}");
        let old = before.client.get(format!("{origin}/"));
        let old = old.header("cookie", &before.cookie).send().await.unwrap();
        assert_eq!(old.status(), StatusCode::FORBIDDEN);
        let old = format!("{origin}/.swarm-preview/{link}");
        let old = before.client.get(old).send().await.unwrap();
        assert_eq!(old.status(), StatusCode::GONE);
    }

    home.open().await;
    let start = json!({ "running": true });
    home.wait_until(&sandbox, "stopped").await;
    done(home.riley.patch(&sandbox, start).await).await;
    home.wait_until(&sandbox, "running").await;
    listen(&home, &sandbox, 3000).await;
    let preview = Preview::open(&home.riley, &sandbox, 3000).await;
    assert_eq!(preview.get("/", &[]).await.status(), StatusCode::OK);
    // Riley may have stopped sharing it after the backup.
    leads_nowhere(&home.alex, &secret).await;
}

#[tokio::test]
async fn previews_work_the_same_with_the_normal_network() {
    let home = Home::with_both(&[("SWARM_TEST_NETWORK_CHECK", "on")], PORTS).await;
    home.use_image("alpine:3.20").await;
    home.choose_normal_network().await;
    let sandbox = ready(&home, "Tests").await;
    let riley = &home.riley;
    assert_eq!(riley.json(&sandbox).await["network"], "normal");
    let preview = Preview::open(riley, &sandbox, 3000).await;
    let seen = preview.get("/", &[]).await.text().await.unwrap();
    assert!(seen.contains("localhost:3000"), "{seen}");
    // There is no proxy, so this is a port like any other.
    listen(&home, &sandbox, 3128).await;
    let list = riley.json(&format!("{sandbox}/ports")).await;
    let numbers: Vec<_> = list["ports"].as_array().unwrap().iter().collect();
    let numbers: Vec<_> = numbers.iter().map(|one| &one["number"]).collect();
    assert_eq!(numbers, [3000, 3128]);
    let other = Preview::open(riley, &sandbox, 3128).await;
    let seen = other.get("/", &[]).await.text().await.unwrap();
    assert!(seen.contains("localhost:3128"), "{seen}");
    // Models have theirs with every network.
    let previews = format!("{sandbox}/previews");
    let own = riley.post(&previews, json!({ "port": 3129 })).await;
    let problem = refused(own, StatusCode::CONFLICT).await;
    assert!(problem.contains("models use port 3129"), "{problem}");

    // Taking the network away restarts the sandbox, so its programs and connections end. Whether
    // the previews close too depends on how fast that is.
    let busy = preview.busy().await;
    let proxy = json!({ "network": { "network": "proxy" } });
    done(home.alex.patch(&home.settings, proxy).await).await;
    timeout(PATIENCE, end(busy)).await.unwrap();
    let again = |one: &Value| one["state"] == "running" && one["network"] == "proxy";
    riley.wait_for(&sandbox, again).await;
    // This port is the helper's now, also for whoever had it open.
    let answer = other.get("/", &[]).await;
    let refused_or_closed = [StatusCode::BAD_GATEWAY, StatusCode::FORBIDDEN];
    assert!(refused_or_closed.contains(&answer.status()), "{answer:?}");
    listen(&home, &sandbox, 3000).await;
    let preview = Preview::open(riley, &sandbox, 3000).await;
    assert_eq!(preview.get("/", &[]).await.status(), StatusCode::OK);
    let own = riley.post(&previews, json!({ "port": 3128 })).await;
    let problem = refused(own, StatusCode::CONFLICT).await;
    assert!(problem.contains("proxy uses port 3128"), "{problem}");
}
