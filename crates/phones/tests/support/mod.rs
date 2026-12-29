//! The real container, with the settings of `deploy/phones.yaml`, and a stand-in for the server.

use std::{
    collections::HashMap,
    convert::Infallible,
    fs::{self, Permissions},
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::PathBuf,
    pin::Pin,
    process::{Command as Now, Stdio},
    sync::{Arc, Mutex},
    task::{Context, Poll},
    time::Duration,
};

use base64::{Engine, prelude::BASE64_STANDARD};
use http_body_util::{BodyExt, Full, combinators::BoxBody};
use hyper::{
    Method, Request, Response, StatusCode,
    body::{Body, Bytes, Frame, Incoming},
    client, server,
    service::service_fn,
};
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use swarm_phones::{Answer, Ask, Why, ask};
use tempfile::TempDir;
use tokio::{
    net::UnixStream,
    process::Command,
    sync::oneshot,
    task::{JoinHandle, JoinSet},
    time::{Instant, sleep, timeout},
};
use uuid::Uuid;

pub const IMAGE: &str = "swarm-phones:test";
const PROBED: &str = "swarm-phones:probed";
const SETTINGS: &str = include_str!("../../../../deploy/phones.yaml");
const PATIENCE: Duration = Duration::from_secs(40);
/// How many connections wait for the plugins of all people.
const SERVING: usize = 8;

pub struct Phones {
    name: String,
    folder: TempDir,
    people: People,
    serving: Vec<JoinHandle<()>>,
}

type People = Arc<Mutex<HashMap<Uuid, Remote>>>;

/// What the server knows of one person.
#[derive(Default)]
struct Remote {
    sessions: Vec<Value>,
    entries: HashMap<String, Vec<Value>>,
    /// Code for the probe, and where its answers go.
    code: Option<String>,
    said: Option<oneshot::Sender<String>>,
}

pub struct Opened {
    pub password: String,
    pub machines: String,
    pub stream: UnixStream,
}

impl Phones {
    pub async fn start(settings: &[&str]) -> Self {
        Self::start_from(IMAGE, settings).await
    }

    /// With a plugin next to ours that does what a test says.
    pub async fn start_probed(settings: &[&str]) -> Self {
        let folder = tempfile::tempdir().unwrap();
        fs::write(folder.path().join("probe.ts"), include_str!("probe.ts")).unwrap();
        let package = r#"{ "name": "probe", "type": "module", "exports": { ".": "./probe.ts" } }"#;
        fs::write(folder.path().join("package.json"), package).unwrap();
        let both = r#"{ "update": "disable", "plugins": ["/swarm/plugin", "/swarm/probe"] }"#;
        fs::write(folder.path().join("opencode.json"), both).unwrap();
        let dockerfile = format!(
            "FROM {IMAGE}\nCOPY probe.ts package.json /swarm/probe/\nCOPY opencode.json /swarm/\n"
        );
        fs::write(folder.path().join("Dockerfile"), dockerfile).unwrap();
        {
            // Docker refuses one of two builds that make the same image at once, if it had nothing of it before.
            static ONE_AT_A_TIME: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
            let _one = ONE_AT_A_TIME.lock().await;
            docker(&["build", "-q", "-t", PROBED, folder.path().to_str().unwrap()]).await;
        }
        Self::start_from(PROBED, settings).await
    }

    async fn start_from(image: &str, settings: &[&str]) -> Self {
        let mut phones = Self::start_alone(image, settings).await;
        phones.serve();
        phones
    }

    /// Without the stand-in, for tests that have the real server.
    pub async fn start_alone(image: &str, settings: &[&str]) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let name = format!("swarm-phones-test-{}", Uuid::new_v4().simple());
        let run = folder.path().join("run");
        fs::create_dir(&run).unwrap();
        // It belongs to root in an installation. The keeper can't write to what belongs to others.
        fs::set_permissions(&run, Permissions::from_mode(0o777)).unwrap();
        // Only this test may connect, in place of the server.
        let owner = fs::metadata(&run).unwrap().uid();
        let mut arguments: Vec<String> = ["run", "-d", "--label", "swarm.host=phones-test"]
            .map(String::from)
            .into();
        arguments.extend(["--name".into(), name.clone()]);
        arguments.extend(flags());
        arguments.extend(["-v".into(), format!("{}:/run/phones", run.display())]);
        arguments.extend(["-v".into(), format!("{name}:/people")]);
        arguments.extend(["-e".into(), format!("SWARM_PHONES_SERVER={owner}")]);
        for setting in settings {
            arguments.extend(["-e".into(), setting.to_string()]);
        }
        arguments.push(image.into());
        docker(&arguments.iter().map(String::as_str).collect::<Vec<_>>()).await;
        let phones = Self {
            name,
            folder,
            people: Arc::default(),
            serving: Vec::new(),
        };
        phones.ready().await;
        phones
    }

    /// Answers the plugins from now on.
    pub fn serve(&mut self) {
        for _ in 0..SERVING {
            let (socket, people) = (self.socket(), self.people.clone());
            self.serving.push(tokio::spawn(serve(socket, people)));
        }
    }

    /// Also ends the connections that there are, like a server that ends.
    pub fn stop_serving(&mut self) {
        for one in self.serving.drain(..) {
            one.abort();
        }
    }

    async fn ready(&self) {
        let late = Instant::now() + PATIENCE;
        while !matches!(self.ask(&Ask::About).await, Some(Answer::About { .. })) {
            if Instant::now() > late {
                panic!("it never started: {}", self.logs().await);
            }
            sleep(Duration::from_millis(50)).await;
        }
    }

    pub fn socket(&self) -> PathBuf {
        self.folder.path().join("run/keeper.sock")
    }

    /// Someone with one remote session on a machine.
    pub fn person(&self, prompt: &str) -> Uuid {
        let person = Uuid::new_v4();
        self.people
            .lock()
            .unwrap()
            .insert(person, Remote::default());
        self.add_session(person, &format!("first-{person}"), prompt);
        person
    }

    pub fn add_session(&self, person: Uuid, id: &str, prompt: &str) {
        let mut people = self.people.lock().unwrap();
        let remote = people.get_mut(&person).unwrap();
        let session = json!({
            "id": id, "title": format!("About {prompt}"), "machineId": "m-1",
            "machineName": "Linux Containers", "sandboxId": "s-1", "aiConnectionId": "work",
            "model": "large", "repository": null, "branch": null, "state": "idle",
            "stopping": false, "problem": null, "stoppedBecause": null, "endedBecause": null,
            "offline": false, "behind": false, "activeAt": "2026-12-01T10:00:00Z",
            "waiting": [], "answered": [],
        });
        remote.sessions.insert(0, session);
        let entries = vec![
            json!({ "number": 1, "type": "prompt", "id": format!("p-{id}"), "text": prompt }),
            json!({ "number": 2, "type": "started" }),
            json!({ "number": 3, "type": "text", "id": format!("text-{id}"), "text": "Done." }),
            json!({ "number": 4, "type": "ended" }),
        ];
        remote.entries.insert(id.into(), entries);
    }

    /// Nothing if the keeper ended the connection or isn't there.
    pub async fn ask(&self, what: &Ask) -> Option<Answer> {
        let mut stream = UnixStream::connect(self.socket()).await.ok()?;
        let answer = timeout(PATIENCE, ask(&mut stream, what)).await;
        answer.expect("the keeper takes too long").ok()
    }

    pub async fn running(&self) -> Vec<Uuid> {
        match self.ask(&Ask::About).await {
            Some(Answer::About { running, .. }) => running,
            other => panic!("{other:?}"),
        }
    }

    pub async fn open(&self, person: Uuid) -> Result<Opened, Why> {
        let mut stream = UnixStream::connect(self.socket()).await.unwrap();
        let answer = timeout(PATIENCE, ask(&mut stream, &Ask::Open { person })).await;
        match answer.expect("the keeper takes too long").unwrap() {
            Answer::Opened { password, machines } => Ok(Opened {
                password: password.reveal().into(),
                machines,
                stream,
            }),
            Answer::Refused { why } => Err(why),
            other => panic!("{other:?}"),
        }
    }

    /// One request of this person's phone.
    pub async fn get(&self, person: Uuid, path: &str) -> (StatusCode, Value) {
        let opened = self.open(person).await.unwrap();
        let password = opened.password.clone();
        get_with(opened, &password, path).await
    }

    /// The titles of all sessions that this person's phone lists.
    pub async fn titles(&self, person: Uuid) -> Vec<String> {
        let (status, all) = self.get(person, "/api/session?limit=200").await;
        assert_eq!(status, StatusCode::OK, "{all}");
        let all = all["data"].as_array().unwrap().iter();
        all.map(|one| one["title"].as_str().unwrap().into())
            .collect()
    }

    /// Runs code in this person's OpenCode, and returns what it says.
    pub async fn runs(&self, person: Uuid, code: &str) -> String {
        let (said, heard) = oneshot::channel();
        {
            let mut people = self.people.lock().unwrap();
            let remote = people.get_mut(&person).unwrap();
            remote.code = Some(code.into());
            remote.said = Some(said);
        }
        let heard = timeout(PATIENCE, heard).await;
        heard
            .unwrap_or_else(|_| panic!("no answer to {code}"))
            .unwrap()
    }

    pub async fn logs(&self) -> String {
        docker(&["logs", &self.name]).await
    }

    /// A file in the container, or nothing if it isn't there.
    pub async fn has(&self, path: &str) -> bool {
        let from = format!("{}:{path}", self.name);
        let mut copy = Command::new("docker");
        copy.args(["cp", &from, "-"]);
        copy.stdout(Stdio::null()).stderr(Stdio::null());
        copy.status().await.unwrap().success()
    }

    /// What every process in the container is, by the numbers of their users.
    pub async fn processes(&self) -> String {
        docker(&["top", &self.name, "-eo", "uid,pid,args"]).await
    }

    /// How many threads this user has in the container.
    pub async fn threads(&self, user: &str) -> usize {
        let all = docker(&["top", &self.name, "-eo", "uid,pid,nlwp"]).await;
        let all = all.lines().map(|line| line.split_whitespace().collect());
        all.filter(|line: &Vec<_>| line[0] == user)
            .map(|line| line[2].parse::<usize>().unwrap())
            .sum()
    }

    /// Whoever comes from now on gets a Linux user that hardly any other test has at the same time.
    pub async fn use_other_numbers(&self) {
        let folder = tempfile::tempdir().unwrap();
        let taken = 100 + Uuid::new_v4().as_u128() % 800;
        for number in 20_001..20_001 + taken {
            let one = folder.path().join(number.to_string());
            fs::create_dir(&one).unwrap();
            fs::write(one.join("person"), Uuid::new_v4().to_string()).unwrap();
        }
        let from = format!("{}/.", folder.path().display());
        docker(&["cp", "-q", &from, &format!("{}:/people", self.name)]).await;
        self.restart().await;
    }

    pub async fn restart(&self) {
        docker(&["restart", "-t", "1", &self.name]).await;
        self.ready().await;
    }
}

impl Drop for Phones {
    fn drop(&mut self) {
        for one in &self.serving {
            one.abort();
        }
        if std::thread::panicking() {
            let _ = Now::new("docker").args(["logs", &self.name]).status();
        }
        for remove in [
            &["rm", "-fv", &self.name][..],
            &["volume", "rm", "-f", &self.name],
        ] {
            let _ = Now::new("docker")
                .args(remove)
                .stdout(Stdio::null())
                .status();
        }
    }
}

pub async fn get_with(opened: Opened, password: &str, path: &str) -> (StatusCode, Value) {
    let (mut sender, connection) = client::conn::http1::handshake(TokioIo::new(opened.stream))
        .await
        .unwrap();
    let connection = tokio::spawn(connection);
    let who = BASE64_STANDARD.encode(format!("opencode:{password}"));
    let request = Request::get(path)
        .header("host", "swarm")
        .header("authorization", format!("Basic {who}"))
        .body(Full::<Bytes>::default())
        .unwrap();
    let response = sender.send_request(request).await.unwrap();
    let status = response.status();
    let body = response.into_body().collect().await.unwrap().to_bytes();
    connection.abort();
    (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
}

/// Answers one plugin after the other, whoever it belongs to.
async fn serve(socket: PathBuf, people: People) {
    // They end with this.
    let mut answering = JoinSet::new();
    loop {
        while answering.try_join_next().is_some() {}
        let answered = async {
            let mut stream = UnixStream::connect(&socket).await.ok()?;
            let Answer::Asked { person } = ask(&mut stream, &Ask::Serve).await.ok()? else {
                return None;
            };
            let people = people.clone();
            // Another one waits meanwhile.
            answering.spawn(async move {
                let service = service_fn(|request| answer(request, person, people.clone()));
                let connection = server::conn::http1::Builder::new();
                let _ = connection
                    .serve_connection(TokioIo::new(stream), service)
                    .await;
            });
            Some(())
        };
        if answered.await.is_none() {
            sleep(Duration::from_millis(50)).await;
        }
    }
}

type Answered = BoxBody<Bytes, Infallible>;

async fn answer(
    request: Request<Incoming>,
    person: Uuid,
    people: People,
) -> Result<Response<Answered>, hyper::Error> {
    let (parts, body) = request.into_parts();
    let body = body.collect().await?.to_bytes();
    let path = parts.uri.path();
    let mut people = people.lock().unwrap();
    // Someone whom a test doesn't know any more.
    let Some(remote) = people.get_mut(&person) else {
        return Ok(say(StatusCode::NOT_FOUND, &Value::Null));
    };
    if path == "/probe" {
        if parts.method == Method::POST {
            let said = String::from_utf8_lossy(&body).into_owned();
            let _ = remote.said.take().map(|to| to.send(said));
        }
        let code = remote.code.take_if(|_| parts.method == Method::GET);
        return Ok(Response::new(BoxBody::new(Full::from(
            code.unwrap_or_default(),
        ))));
    }
    let path: Vec<_> = path.trim_start_matches("/api/device/").split('/').collect();
    let found = match path[..] {
        ["machines"] => json!([{
            "id": "m-1", "name": "Linux Containers", "system": "linux", "state": "online",
            "unavailable": null, "personal": [{ "id": "s-1", "unavailable": null }],
        }]),
        ["ai-connections"] => json!([{ "id": "work", "name": "Work" }]),
        ["ai-connections", _, "models"] => json!([{ "id": "large", "name": "Large" }]),
        ["sessions"] => Value::Array(remote.sessions.clone()),
        ["sessions", id] => match remote.sessions.iter().find(|one| one["id"] == id) {
            Some(session) => session.clone(),
            None => return Ok(say(StatusCode::NOT_FOUND, &json!({ "error": "no" }))),
        },
        ["sessions", id, "entries"] => {
            let after = parts.uri.query().and_then(|it| it.strip_prefix("after="));
            let after: u64 = after.and_then(|it| it.parse().ok()).unwrap_or(0);
            let all = remote.entries.get(id).into_iter().flatten();
            let new = all.filter(|one| one["number"].as_u64() > Some(after));
            let mut lines: Vec<_> = new.map(|one| format!("{one}\n")).collect();
            lines.push("{\"type\":\"ready\"}\n".into());
            return Ok(stay_open(lines.concat()));
        }
        _ => return Ok(say(StatusCode::NOT_FOUND, &json!({ "error": "no" }))),
    };
    Ok(say(StatusCode::OK, &found))
}

fn say(status: StatusCode, what: &Value) -> Response<Answered> {
    let mut response = Response::new(BoxBody::new(Full::from(what.to_string())));
    *response.status_mut() = status;
    let version = "8".parse().unwrap();
    response
        .headers_mut()
        .insert("swarm-device-version", version);
    response
}

fn stay_open(text: String) -> Response<Answered> {
    let mut response = say(StatusCode::OK, &Value::Null);
    *response.body_mut() = BoxBody::new(Endless(Some(text.into())));
    response
}

/// Never ends, because more could come at any time.
struct Endless(Option<Bytes>);

impl Body for Endless {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        _: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Infallible>>> {
        match self.0.take() {
            Some(text) => Poll::Ready(Some(Ok(Frame::data(text)))),
            None => Poll::Pending,
        }
    }
}

/// The settings of the container in `deploy/phones.yaml`, as Docker takes them. So these tests can't pass
/// with others than an installation has.
fn flags() -> Vec<String> {
    let (_, phones) = SETTINGS.split_once("\n  phones:\n").unwrap();
    let (phones, _) = phones.split_once("\nvolumes:").unwrap();
    let mut flags = Vec::new();
    for line in phones.lines() {
        let setting = line.strip_prefix("    ").unwrap_or_default();
        // Parts of what is above, and comments.
        if setting.is_empty() || setting.starts_with([' ', '#']) {
            continue;
        }
        let (name, value) = setting.split_once(':').unwrap();
        let value = value.trim();
        let flag = match name {
            // The tests have their own.
            "build" | "image" | "restart" | "environment" | "volumes" => continue,
            "init" | "read_only" => {
                assert_eq!(value, "true");
                flags.push(format!("--{}", name.replace('_', "-")));
                continue;
            }
            "network_mode" => "--network",
            "ipc" => "--ipc",
            "cap_drop" => "--cap-drop",
            "cap_add" => "--cap-add",
            "security_opt" => "--security-opt",
            "tmpfs" => "--tmpfs",
            "sysctls" => "--sysctl",
            "mem_limit" => "--memory",
            "memswap_limit" => "--memory-swap",
            "pids_limit" => "--pids-limit",
            other => panic!("the tests don't know {other}"),
        };
        let list = value.strip_prefix('[').and_then(|it| it.strip_suffix(']'));
        let values: Vec<_> = match list {
            Some(list) if list.starts_with('"') => vec![list],
            Some(list) => list.split(", ").collect(),
            // Such as `${NAME:-2g}`.
            None => vec![value.rsplit_once(":-").map_or(value, |(_, it)| it)],
        };
        for value in values {
            let value = value.trim_matches(['"', '}']);
            flags.extend([flag.to_string(), value.to_string()]);
        }
    }
    flags
}

pub async fn docker(arguments: &[&str]) -> String {
    let done = Command::new("docker")
        .args(arguments)
        .output()
        .await
        .unwrap();
    let said = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    let (output, errors) = (said(&done.stdout), said(&done.stderr));
    assert!(done.status.success(), "docker {arguments:?}: {errors}");
    output + &errors
}
