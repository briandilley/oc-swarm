//! What a server that somebody took over can have a host send to model servers.

use std::{
    process::Command,
    sync::{Arc, Mutex},
    time::Duration,
};

use swarm_protocol::{
    NO_MODEL_SERVER, TO_MODEL_SERVER,
    streams::{self, End},
    v1::Opened,
};
use swarm_worker::models;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, duplex},
    net::TcpListener,
    task::JoinSet,
    time::timeout,
};
use url::Url;

/// Something that listens on this computer and writes down whatever arrives.
struct Service {
    url: String,
    heard: Arc<Mutex<Vec<String>>>,
    _work: JoinSet<()>,
}

impl Service {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let heard = Arc::new(Mutex::new(Vec::new()));
        let mut work = JoinSet::new();
        let hears = heard.clone();
        work.spawn(async move {
            loop {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut bytes = vec![0; 16 * 1024];
                let length = stream.read(&mut bytes).await.unwrap();
                let text = String::from_utf8_lossy(&bytes[..length]).to_lowercase();
                hears.lock().unwrap().push(text);
                let answer = "HTTP/1.1 307 Temporary Redirect\r\ncontent-length: 2\r\n\
                    content-type: text/plain\r\nset-cookie: a=b\r\n\
                    location: http://169.254.169.254/\r\n\r\nhi";
                let _ = stream.write_all(answer.as_bytes()).await;
            }
        });
        Self {
            url,
            heard,
            _work: work,
        }
    }

    fn heard(&self) -> Vec<String> {
        std::mem::take(&mut self.heard.lock().unwrap())
    }
}

/// Sends the worker these bytes for a model server. Returns all that comes back, or why it
/// refused the address.
async fn ask(address: &str, bytes: &str) -> Result<String, String> {
    const SERVER: &str = "https://swarm.invalid";
    ask_from(SERVER, address, bytes).await
}

async fn ask_from(server: &str, address: &str, bytes: &str) -> Result<String, String> {
    let (near, far) = duplex(64 * 1024);
    let (address, server) = (address.to_owned(), Url::parse(server).unwrap());
    let handle = move |stream| {
        let (address, server) = (address.clone(), server.clone());
        async move { models::serve(stream, &address, &server).await }
    };
    let (opener, near) = streams::connect(near, End::Near(1, 0), streams::refuse);
    let (_opener, far) = streams::connect(far, End::Far(1, 0), handle);
    let mut work = JoinSet::new();
    work.spawn(near);
    work.spawn(far);
    let ask = async {
        let mut stream = opener.open().await.unwrap();
        stream.write_all(bytes.as_bytes()).await.unwrap();
        stream.flush().await.unwrap();
        let opened: Opened = streams::read(&mut stream).await.unwrap();
        if !opened.problem.is_empty() {
            return Err(opened.problem);
        }
        let mut said = String::new();
        stream.read_to_string(&mut said).await.unwrap();
        Ok(said.to_lowercase())
    };
    timeout(Duration::from_secs(20), ask).await.unwrap()
}

#[tokio::test]
async fn a_host_only_asks_models() {
    let service = Service::start().await;
    let list = "GET /v1/models HTTP/1.1\r\nhost: x\r\nauthorization: Bearer key\r\n\
        cookie: secret\r\nx-forwarded-for: secret\r\n\r\n";
    // Only the first one counts, whatever follows.
    let said = ask(&service.url, &format!("{list}{list}")).await.unwrap();
    assert_eq!(said.matches("http/1.1 307").count(), 1, "{said}");
    assert!(said.ends_with("\r\n\r\nhi"), "{said}");
    assert!(said.contains("content-type: text/plain"), "{said}");
    for hidden in ["location", "cookie"] {
        assert!(!said.contains(hidden), "{said}");
    }
    let heard = service.heard();
    assert_eq!(heard.len(), 1, "{heard:?}");
    assert!(heard[0].starts_with("get /v1/models "), "{heard:?}");
    assert!(heard[0].contains("authorization: bearer key"), "{heard:?}");
    assert!(heard[0].contains(TO_MODEL_SERVER), "{heard:?}");
    assert!(!heard[0].contains("secret"), "{heard:?}");

    for start in [
        "POST /api/pull",
        "DELETE /api/delete",
        "POST /v1/models",
        "GET /api/chat",
        "GET /metrics",
        "GET /",
        "GET /v1/models?all=1",
        "GET /v1/models/../../api/ps",
        "GET //v1/models",
        "GET /v1%2fmodels",
        "GET http://169.254.169.254/v1/models",
        "CONNECT 169.254.169.254:80",
    ] {
        let request = format!("{start} HTTP/1.1\r\nhost: x\r\ncontent-length: 0\r\n\r\n");
        let said = ask(&service.url, &request).await.unwrap();
        assert!(said.starts_with("http/1.1 404 "), "{start}: {said}");
    }
    let said = ask(&service.url, "no HTTP\r\n\r\n").await.unwrap();
    assert!(!said.contains("307"), "{said}");
    assert_eq!(service.heard(), [""; 0]);

    // Nothing listens there any more.
    let gone = Service::start().await.url.clone();
    let said = ask(&gone, list).await.unwrap();
    assert!(said.contains(NO_MODEL_SERVER), "{said}");
}

#[tokio::test]
async fn a_host_never_connects_to_special_addresses() {
    let list = "GET /v1/models HTTP/1.1\r\nhost: x\r\n\r\n";
    let service = Service::start().await;
    for address in [
        "http://169.254.169.254",
        "http://[fd00:ec2::254]",
        "http://100.100.100.200",
        "http://0.0.0.0:80",
        "http://255.255.255.255",
        "ftp://127.0.0.1",
        "nonsense",
        &format!("{}/api", service.url),
        &format!("{}/?all=1", service.url),
        &service.url.replace("http://", "http://me:secret@"),
    ] {
        let problem = ask(address, list).await.unwrap_err();
        assert!(problem.contains("can't be at that"), "{address}: {problem}");
    }
    let problem = ask("http://1.1.1.1", list).await.unwrap_err();
    assert!(problem.contains("https://"), "{problem}");
    let problem = ask("http://nothing.invalid", list).await.unwrap_err();
    assert!(problem.contains("can't find nothing.invalid"), "{problem}");

    // The swarm's server on the same computer, however it is written.
    let mut addresses = vec![
        service.url.clone(),
        service.url.replace("127.0.0.1", "localhost"),
    ];
    // Leads nowhere on a Mac, which only has the first one.
    if cfg!(not(target_os = "macos")) {
        addresses.push(service.url.replace("127.0.0.1", "127.0.0.2"));
    }
    for address in addresses {
        let problem = ask_from(&service.url, &address, list).await.unwrap_err();
        assert!(problem.contains("swarm server itself"), "{address}");
    }

    assert_eq!(service.heard(), [""; 0]);
    // On a Mac, the next one is in Docker's virtual machine. Nothing leads there from the Mac itself, so its
    // worker doesn't know it either.
    if cfg!(target_os = "macos") {
        return;
    }

    // Docker's own network, where ports are reachable that nobody published.
    let gateway = "{{(index .IPAM.Config 0).Gateway}}";
    let mut docker = Command::new("docker");
    let found = docker.args(["network", "inspect", "bridge", "-f", gateway]);
    let gateway = String::from_utf8(found.output().unwrap().stdout).unwrap();
    let (network, _) = gateway.trim().rsplit_once('.').unwrap();
    let container = format!("http://{network}.250:80");
    let problem = ask(&container, list).await.unwrap_err();
    assert!(problem.contains("can't be at that"), "{container}");
    assert_eq!(service.heard(), [""; 0]);
}
