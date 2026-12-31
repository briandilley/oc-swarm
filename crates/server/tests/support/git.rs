//! A Git host for sandboxes to clone from, with a certificate that only the test image
//! accepts. Git itself does the work.

use std::{
    collections::HashMap,
    path::Path,
    process::Stdio,
    sync::{Arc, Mutex},
};

use axum::{
    Router,
    body::Bytes,
    extract::{Query, State},
    http::{HeaderMap, StatusCode, Uri},
    response::{IntoResponse, Response},
};
use axum_server::tls_rustls::RustlsConfig;
use base64::{Engine, prelude::BASE64_STANDARD};
use tempfile::TempDir;
use tokio::{io::AsyncWriteExt, net::TcpListener, process::Command, sync::watch, task::JoinSet};

/// What the sandboxes call it.
pub const NAME: &str = "git.test";
/// Has Git, unlike the usual test image. `./check` downloads what it is made from.
pub const IMAGE: &str = "swarm-test-git-hosts";

/// Whether a password gets someone into a repository, maybe to change it.
type Accepts = Arc<dyn Fn(&str, &str, bool) -> bool + Send + Sync>;

pub struct GitHost {
    /// Where the worker finds it.
    pub address: String,
    shared: Shared,
    _service: JoinSet<()>,
}

#[derive(Clone)]
struct Shared {
    folder: Arc<TempDir>,
    asked: Arc<Mutex<Vec<String>>>,
    /// If only some may do anything here.
    accepts: Option<Accepts>,
    /// Every password that somebody sent.
    received: Arc<Mutex<Vec<String>>>,
    /// Whether to leave everyone waiting.
    held: watch::Sender<bool>,
    /// Repositories where those have to wait who sent a password that works.
    held_inside: watch::Sender<Vec<String>>,
}

impl GitHost {
    pub async fn new() -> Self {
        Self::at("127.0.0.1").await
    }

    /// Listens on one of this computer's addresses.
    pub async fn at(address: &str) -> Self {
        Self::named(NAME, address, None).await
    }

    /// Only lets those in, and lets them change its repositories.
    pub async fn private(name: &str, accepts: Accepts) -> Self {
        Self::named(name, "127.0.0.1", Some(accepts)).await
    }

    /// Answers without a name of its own, for whoever has an address already.
    pub async fn part(accepts: Accepts) -> (Self, Router) {
        let host = Self::named(NAME, "127.0.0.1", Some(accepts)).await;
        let router = Router::new()
            .fallback(answer)
            .with_state(host.shared.clone());
        (host, router)
    }

    async fn named(name: &str, address: &str, accepts: Option<Accepts>) -> Self {
        make_image("git", IMAGE).await;
        let shared = Shared {
            folder: Arc::new(tempfile::tempdir().unwrap()),
            asked: Arc::default(),
            accepts,
            received: Arc::default(),
            held: watch::Sender::new(false),
            held_inside: watch::Sender::default(),
        };
        let app = Router::new().fallback(answer).with_state(shared.clone());
        let mut service = JoinSet::new();
        let (address, _) = serve(name, address, app, &mut service).await;
        Self {
            address,
            shared,
            _service: service,
        }
    }

    /// The same without a name and a certificate of its own, as a part of something else.
    pub fn app(&self) -> Router {
        Router::new()
            .fallback(answer)
            .with_state(self.shared.clone())
    }

    /// Adds a commit with these files to a branch, which starts from the last one if it is
    /// new. Those whose contents start with `->` are links.
    pub async fn commit(&self, repository: &str, branch: &str, files: &[(&str, &str)]) {
        let folder = self.shared.folder.path().join(repository);
        if !folder.exists() {
            std::fs::create_dir_all(&folder).unwrap();
            git(&folder, &["init", "-q", "-b", branch], b"").await;
        } else {
            git(&folder, &["checkout", "-q", "-B", branch], b"").await;
        }
        for (path, contents) in files {
            let path = folder.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            match contents.strip_prefix("->") {
                Some(target) => std::os::unix::fs::symlink(target, path).unwrap(),
                None => std::fs::write(path, contents).unwrap(),
            }
        }
        git(&folder, &["add", "-Af"], b"").await;
        git(&folder, &["commit", "-qm", "Change something"], b"").await;
    }

    /// Lets nobody finish until this is undone.
    pub fn hold(&self, held: bool) {
        self.shared.held.send_replace(held);
    }

    /// Lets nobody finish who is already in one of these repositories, only in others.
    pub fn hold_inside(&self, repositories: &[&str]) {
        let held = repositories.iter().map(|one| (*one).to_owned()).collect();
        self.shared.held_inside.send_replace(held);
    }

    /// The repositories that someone asked for, once for each clone.
    pub fn asked(&self) -> Vec<String> {
        self.shared.asked.lock().unwrap().clone()
    }

    pub fn received(&self) -> Vec<String> {
        self.shared.received.lock().unwrap().clone()
    }

    /// What Git says about a repository here.
    pub async fn look(&self, repository: &str, args: &[&str]) -> String {
        let folder = self.shared.folder.path().join(repository);
        String::from_utf8(git(&folder, args, b"").await).unwrap()
    }
}

/// Answers under a name over HTTPS. Returns where, and the certificate.
pub async fn serve(
    name: &str,
    address: &str,
    app: Router,
    service: &mut JoinSet<()>,
) -> (String, String) {
    let made = rcgen::generate_simple_self_signed([name.to_owned()]).unwrap();
    let (certificate, key) = (made.cert.pem(), made.signing_key.serialize_pem());
    let tls = RustlsConfig::from_pem(certificate.clone().into(), key.into());
    let listener = TcpListener::bind((address, 0)).await.unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let listener = listener.into_std().unwrap();
    let server = axum_server::from_tcp_rustls(listener, tls.await.unwrap()).unwrap();
    service.spawn(async { server.serve(app.into_make_service()).await.unwrap() });
    (address, certificate)
}

fn password(headers: &HeaderMap) -> Option<String> {
    let given = headers.get("authorization")?.to_str().ok()?;
    let given = BASE64_STANDARD.decode(given.strip_prefix("Basic ")?).ok()?;
    let given = String::from_utf8(given).ok()?;
    Some(given.split_once(':')?.1.to_owned())
}

async fn answer(
    State(shared): State<Shared>,
    uri: Uri,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let path = &uri.path()[1..];
    let actions = ["info/refs", "git-upload-pack", "git-receive-pack"];
    let action = actions.into_iter().find(|action| path.ends_with(action));
    let Some(action) = action else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let repository = path[..path.len() - action.len()].trim_end_matches('/');
    // GitHub takes both.
    let repository = repository.strip_suffix(".git").unwrap_or(repository);
    let folder = shared.folder.path().join(repository);
    if action == "info/refs" {
        shared.asked.lock().unwrap().push(repository.into());
    }
    let mut held = shared.held.subscribe();
    held.wait_for(|held| !held).await.unwrap();
    let given = password(&headers);
    shared.received.lock().unwrap().extend(given.clone());
    let refused = match &shared.accepts {
        Some(accepts) => {
            let push = "git-receive-pack";
            let change = action == push || query.get("service").is_some_and(|one| one == push);
            !given.is_some_and(|given| accepts(&given, repository, change))
        }
        None => repository == "private",
    };
    if refused {
        let ask = [("www-authenticate", "Basic realm=\"Git\"")];
        return (StatusCode::UNAUTHORIZED, ask).into_response();
    }
    let mut held = shared.held_inside.subscribe();
    let go_on = |held: &Vec<String>| held.iter().all(|one| one != repository);
    held.wait_for(go_on).await.unwrap();
    // To another host, where nobody should send the same password.
    if let Some(repository) = repository.strip_prefix("moved/") {
        let query = uri.query().unwrap_or_default();
        let to = format!("https://{NAME}/{repository}/{action}?{query}");
        return (StatusCode::FOUND, [("location", to)]).into_response();
    }
    if !folder.exists() {
        return StatusCode::NOT_FOUND.into_response();
    }
    let folder = folder.join(".git");
    let folder = folder.to_str().unwrap();
    let service = match action {
        "info/refs" => query["service"].as_str(),
        action => action,
    };
    // Without that, nobody here may change anything.
    assert!(service == "git-upload-pack" || shared.accepts.is_some());
    let command = service.strip_prefix("git-").unwrap();
    if action == "info/refs" {
        let ask = [command, "--stateless-rpc", "--advertise-refs", folder];
        let refs = git(Path::new("/"), &ask, b"").await;
        let start = format!("# service={service}\n");
        let start = format!("{:04x}{start}0000", start.len() + 4).into_bytes();
        let kind = format!("application/x-{service}-advertisement");
        ([("content-type", kind)], [start, refs].concat()).into_response()
    } else {
        let ask = [command, "--stateless-rpc", folder];
        let pack = git(Path::new("/"), &ask, &body).await;
        let kind = format!("application/x-{service}-result");
        ([("content-type", kind)], pack).into_response()
    }
}

/// Without the settings of whoever runs the tests.
async fn git(folder: &Path, args: &[&str], input: &[u8]) -> Vec<u8> {
    let mut child = Command::new("git")
        .args(["-c", "user.name=Alex", "-c", "user.email=alex@swarm.test"])
        .args(args)
        .current_dir(folder)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(input).await.unwrap();
    drop(stdin);
    let output = child.wait_with_output().await.unwrap();
    assert!(output.status.success(), "git {args:?}");
    output.stdout
}

pub async fn make_image(from: &str, name: &str) {
    // Docker refuses one of two builds that make the same image at once, if it had nothing of it before.
    static ONE_AT_A_TIME: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _one = ONE_AT_A_TIME.lock().await;
    let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/support");
    let file = format!("{folder}/{from}.Dockerfile");
    let built = Command::new("docker")
        .args(["build", "-q", "-t", name, "-"])
        .stdin(std::fs::File::open(file).unwrap())
        .output()
        .await
        .unwrap();
    assert!(built.status.success(), "{built:?}");
}
