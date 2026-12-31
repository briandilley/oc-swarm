//! Ports of sandboxes on a person's own computer: the real server, worker and sandboxes, and a
//! device that does what the plugin does.

mod support;

use std::time::Duration;

use reqwest::{Client, RequestBuilder, Response, StatusCode};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use support::{
    browser::{Browser, done, person, refused, set_access},
    home::Home,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    time::{sleep, timeout},
};

const SOON: Duration = Duration::from_secs(2);
const PATIENCE: Duration = Duration::from_secs(20);

/// Riley's computer.
struct Device {
    client: Client,
    url: String,
    token: String,
}

impl Device {
    async fn of(person: &Browser) -> Self {
        let mut device = Self {
            client: Client::new(),
            url: person.url.clone(),
            token: String::new(),
        };
        let started = done(device.post("/start", json!({ "name": "Laptop" })).await).await;
        let answer = json!({ "code": started["code"], "approve": true });
        done(person.post("/device-requests/answer", answer).await).await;
        let secret = json!({ "secret": started["secret"] });
        let told = done(device.post("/token", secret).await).await;
        device.token = told["token"].as_str().unwrap().into();
        device
    }

    async fn send(&self, request: RequestBuilder) -> Response {
        request.bearer_auth(&self.token).send().await.unwrap()
    }

    async fn post(&self, path: &str, body: Value) -> Response {
        let address = format!("{}/api/device{path}", self.url);
        self.send(self.client.post(address).json(&body)).await
    }

    async fn get(&self, path: &str) -> Response {
        let address = format!("{}/api/device{path}", self.url);
        self.send(self.client.get(address)).await
    }

    async fn open(&self, sandbox: &str, port: u16) -> String {
        let path = format!("{sandbox}/forwards");
        let opened = done(self.post(&path, json!({ "port": port })).await).await;
        opened["id"].as_str().unwrap().into()
    }

    async fn close(&self, id: &str) -> StatusCode {
        let address = format!("{}/api/device/forwards/{id}", self.url);
        self.send(self.client.delete(address)).await.status()
    }

    /// A connection of its own, and what the server answered.
    async fn connect(&self, id: &str) -> (TcpStream, String) {
        let host = self.url.strip_prefix("http://").unwrap();
        let mut stream = TcpStream::connect(host).await.unwrap();
        let request = format!(
            "GET /api/device/forwards/{id}/connection HTTP/1.1\r\nHost: {host}\r\n\
             Authorization: Bearer {}\r\nConnection: Upgrade\r\nUpgrade: swarm-forward\r\n\r\n",
            self.token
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

    async fn reach(&self, id: &str) -> TcpStream {
        let (stream, status) = self.connect(id).await;
        assert!(status.contains(" 101 "), "{status}");
        stream
    }

    /// Waits until the port is closed. Returns why.
    async fn closed(&self, id: &str) -> String {
        let state = done(self.get(&format!("/forwards/{id}")).await).await;
        assert_eq!(state["open"], false);
        state["because"].as_str().unwrap_or_default().into()
    }
}

async fn all(mut stream: TcpStream) -> Vec<u8> {
    let mut all = Vec::new();
    let read = timeout(PATIENCE * 3, stream.read_to_end(&mut all)).await;
    read.expect("the connection goes on").unwrap();
    all
}

/// Fails if the connection doesn't end now.
async fn cut(mut stream: TcpStream) {
    let read = timeout(SOON, stream.read(&mut [0; 16])).await;
    let read = read.expect("the connection goes on");
    assert!(matches!(read, Ok(0) | Err(_)), "{read:?}");
}

/// A running sandbox where each connection to a port runs a script.
async fn place(scripts: &[(u16, &str)]) -> (Home, String) {
    let home = Home::new().await;
    home.use_image("alpine:3.20").await;
    let sandbox = home.create("Tests").await;
    home.wait_until(&sandbox, "running").await;
    for (port, script) in scripts {
        listen(&home, &sandbox, *port, script).await;
    }
    (home, sandbox)
}

async fn listen(home: &Home, sandbox: &str, port: u16, script: &str) {
    let script = format!(
        "cat > /tmp/{port} <<'END'\n{script}\nEND\n\
         setsid nc -lk -s 127.0.0.1 -p {port} -e sh /tmp/{port} </dev/null >/dev/null 2>&1 &"
    );
    home.inside(sandbox, &script).await;
    let listens = |list: &Value| {
        let mut ports = list["ports"].as_array().unwrap().iter();
        ports.any(|one| one["number"] == port)
    };
    let path = format!("{sandbox}/ports");
    home.riley.wait_for(&path, listens).await;
}

#[tokio::test]
async fn anything_passes_in_both_directions() {
    let greets = "echo welcome; exec cat";
    let sums = "sha256sum";
    let sends = "seq 5000000";
    let (home, sandbox) = place(&[(5432, greets), (7000, sums), (7001, sends)]).await;
    let laptop = Device::of(&home.riley).await;
    let list = done(laptop.get(&format!("{sandbox}/ports")).await).await;
    assert_eq!(list["ports"].as_array().unwrap().len(), 3);

    let database = laptop.open(&sandbox, 5432).await;
    let mut stream = laptop.reach(&database).await;
    let mut heard = [0; 8];
    stream.read_exact(&mut heard).await.unwrap();
    assert_eq!(&heard, b"welcome\n");
    stream.write_all(b"\x00\xff\r\n").await.unwrap();
    stream.read_exact(&mut heard[..4]).await.unwrap();
    assert_eq!(&heard[..4], b"\x00\xff\r\n");
    // Several at once don't get in each other's way.
    let mut other = laptop.reach(&database).await;
    other.read_exact(&mut heard).await.unwrap();
    assert_eq!(&heard, b"welcome\n");

    // The program answers only once it knows that nothing more comes.
    let large: String = (1..=5_000_000).map(|line| format!("{line}\n")).collect();
    let mut stream = laptop.reach(&laptop.open(&sandbox, 7000).await).await;
    stream.write_all(large.as_bytes()).await.unwrap();
    stream.shutdown().await.unwrap();
    let sum: String = Sha256::digest(&large)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    assert_eq!(all(stream).await, format!("{sum}  -\n").as_bytes());
    let stream = laptop.reach(&laptop.open(&sandbox, 7001).await).await;
    let answer = all(stream).await;
    assert!(answer == large.as_bytes(), "{} bytes", answer.len());

    // Nothing listens there yet, and then something does.
    let later = laptop.open(&sandbox, 9000).await;
    let (stream, status) = laptop.connect(&later).await;
    assert!(status.contains(" 502 "), "{status}");
    drop(stream);
    listen(&home, &sandbox, 9000, greets).await;
    laptop.reach(&later).await;

    let audit = home.alex.json("/audit").await.to_string();
    assert!(!audit.contains("orward"), "{audit}");
}

#[tokio::test]
async fn a_browsers_sign_in_never_reaches_the_program() {
    let keeps = "exec tee -a /tmp/got";
    let (home, sandbox) = place(&[(3000, keeps)]).await;
    let laptop = Device::of(&home.riley).await;
    let id = laptop.open(&sandbox, 3000).await;

    let mut stream = laptop.reach(&id).await;
    let first = "GET /1 HTTP/1.1\r\nHost: 127.0.0.1\r\nCookie: a=1; preview=7777\r\n\r\n";
    stream.write_all(first.as_bytes()).await.unwrap();
    let mut echo = vec![0; first.len()];
    stream.read_exact(&mut echo).await.unwrap();
    assert_eq!(echo, first.replace("7777", "xxxx").as_bytes());
    // Later on the same connection, one byte at a time.
    for byte in "GET /2 HTTP/1.1\r\nCookie: a=1; sign-in=7777\r\n\r\n".bytes() {
        if stream.write_all(&[byte]).await.is_err() {
            break;
        }
        sleep(Duration::from_millis(5)).await;
    }
    let _ = timeout(PATIENCE, stream.read_to_end(&mut Vec::new())).await;

    let mut stream = laptop.reach(&id).await;
    let request = b"GET /3 HTTP/1.1\r\nCookie: sign-in=7777\r\n\r\n";
    stream.write_all(request).await.unwrap();
    let answer = String::from_utf8(all(stream).await).unwrap();
    assert!(
        answer.contains("the address that OpenCode shows"),
        "{answer}"
    );

    let got = home.inside(&sandbox, "cat /tmp/got").await;
    assert!(got.contains("GET /2") && !got.contains("77"), "{got}");
}

#[tokio::test]
async fn only_the_device_that_opened_a_port_uses_it() {
    let (home, sandbox) = place(&[(3000, "exec cat")]).await;
    let laptop = Device::of(&home.riley).await;
    let id = laptop.open(&sandbox, 3000).await;

    let phone = Device::of(&home.riley).await;
    let alex = Device::of(&home.alex).await;
    let nobody = Device {
        client: Client::new(),
        url: laptop.url.clone(),
        token: String::new(),
    };
    for (other, status) in [(&phone, "404"), (&alex, "404"), (&nobody, "401")] {
        let (_, answer) = other.connect(&id).await;
        assert!(answer.contains(status), "{answer}");
        assert_eq!(other.close(&id).await.as_str(), status);
    }
    // Administrators can't open one either.
    let path = format!("{sandbox}/forwards");
    refused(
        alex.post(&path, json!({ "port": 3000 })).await,
        StatusCode::NOT_FOUND,
    )
    .await;
    refused(
        alex.get(&format!("{sandbox}/ports")).await,
        StatusCode::NOT_FOUND,
    )
    .await;
    // Browsers have no use for this.
    let address = format!("/device{path}");
    let browser = home.riley.post(&address, json!({ "port": 3000 })).await;
    refused(browser, StatusCode::UNAUTHORIZED).await;
    let plain = laptop.get(&format!("/forwards/{id}/connection")).await;
    refused(plain, StatusCode::UNPROCESSABLE_ENTITY).await;

    let stream = laptop.reach(&id).await;
    assert_eq!(laptop.close(&id).await, StatusCode::NO_CONTENT);
    cut(stream).await;
    let (_, answer) = laptop.connect(&id).await;
    assert!(answer.contains("404"), "{answer}");
}

#[tokio::test]
async fn losing_the_sandbox_closes_ports_at_once_and_says_why() {
    let (home, sandbox) = place(&[(3000, "exec cat")]).await;
    let riley = &home.riley;

    let laptop = Device::of(riley).await;
    let id = laptop.open(&sandbox, 3000).await;
    let stream = laptop.reach(&id).await;
    let stop = async {
        sleep(Duration::from_millis(500)).await;
        done(riley.patch(&sandbox, json!({ "running": false })).await).await;
    };
    let (because, ()) = tokio::join!(laptop.closed(&id), stop);
    assert_eq!(because, "This sandbox isn't running.");
    cut(stream).await;

    home.wait_until(&sandbox, "stopped").await;
    done(riley.patch(&sandbox, json!({ "running": true })).await).await;
    home.wait_until(&sandbox, "running").await;
    listen(&home, &sandbox, 3000, "exec cat").await;
    // Starting it again opens nothing.
    let (_, answer) = laptop.connect(&id).await;
    assert!(answer.contains("404"), "{answer}");

    let id = laptop.open(&sandbox, 3000).await;
    let stream = laptop.reach(&id).await;
    assert_eq!(
        laptop.post("/sign-out", json!({})).await.status(),
        StatusCode::NO_CONTENT
    );
    cut(stream).await;

    let laptop = Device::of(riley).await;
    let id = laptop.open(&sandbox, 3000).await;
    let stream = laptop.reach(&id).await;
    let lose = async {
        sleep(Duration::from_millis(500)).await;
        let account = person(&home.alex, "riley").await;
        set_access(&home.alex, &home.settings, &account, false).await;
    };
    let (because, ()) = tokio::join!(laptop.closed(&id), lose);
    assert_ne!(because, "");
    cut(stream).await;
}

#[tokio::test]
async fn a_port_closes_at_once_while_nobody_reads() {
    let (home, sandbox) = place(&[(3000, "exec yes"), (3001, "exec cat")]).await;
    let mut laptop = Device::of(&home.riley).await;
    for by_closing in [true, false] {
        let id = laptop.open(&sandbox, 3000).await;
        let mut stream = laptop.reach(&id).await;
        stream.read_u8().await.unwrap();
        home.wait_until_stuck(&sandbox, "yes").await;
        let status = if by_closing {
            laptop.close(&id).await
        } else {
            laptop.post("/sign-out", json!({})).await.status()
        };
        assert_eq!(status, StatusCode::NO_CONTENT);
        if !by_closing {
            laptop = Device::of(&home.riley).await;
        }
        // It gave its place back, although nobody reads from it. So all places are free.
        let other = laptop.open(&sandbox, 3001).await;
        let mut all = Vec::new();
        for _ in 0..64 {
            all.push(laptop.reach(&other).await);
        }
        laptop.close(&other).await;
        drop(stream);
    }
}
