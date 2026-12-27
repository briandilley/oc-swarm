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
    http::{StatusCode, Uri},
    response::{IntoResponse, Response},
};
use axum_server::tls_rustls::RustlsConfig;
use tempfile::TempDir;
use tokio::{io::AsyncWriteExt, net::TcpListener, process::Command, sync::watch, task::JoinSet};

/// What the sandboxes call it.
pub const NAME: &str = "git.test";
/// Has Git, unlike the usual test image. `./check` downloads what it is made from.
pub const IMAGE: &str = "swarm-test-git";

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
    /// Whether to leave everyone waiting.
    held: watch::Sender<bool>,
}

impl GitHost {
    pub async fn new() -> Self {
        make_image().await;
        let made = rcgen::generate_simple_self_signed([NAME.to_owned()]).unwrap();
        let (certificate, key) = (made.cert.pem(), made.signing_key.serialize_pem());
        let tls = RustlsConfig::from_pem(certificate.into(), key.into());
        let shared = Shared {
            folder: Arc::new(tempfile::tempdir().unwrap()),
            asked: Arc::default(),
            held: watch::Sender::new(false),
        };
        let app = Router::new().fallback(answer).with_state(shared.clone());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let listener = listener.into_std().unwrap();
        let server = axum_server::from_tcp_rustls(listener, tls.await.unwrap()).unwrap();
        let mut service = JoinSet::new();
        service.spawn(async { server.serve(app.into_make_service()).await.unwrap() });
        Self {
            address,
            shared,
            _service: service,
        }
    }

    /// Adds a commit with these files to a branch, which starts from the last one if it is
    /// new. Those whose contents start with `->` are links.
    pub async fn commit(&self, repository: &str, branch: &str, files: &[(&str, &str)]) {
        let folder = self.shared.folder.path().join(repository);
        if !folder.exists() {
            std::fs::create_dir(&folder).unwrap();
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

    /// The repositories that someone asked for, once for each clone.
    pub fn asked(&self) -> Vec<String> {
        self.shared.asked.lock().unwrap().clone()
    }
}

async fn answer(
    State(shared): State<Shared>,
    uri: Uri,
    Query(query): Query<HashMap<String, String>>,
    body: Bytes,
) -> Response {
    let (repository, action) = uri.path()[1..].split_once('/').unwrap();
    let folder = shared.folder.path().join(repository);
    if action == "info/refs" {
        shared.asked.lock().unwrap().push(repository.into());
    }
    let mut held = shared.held.subscribe();
    held.wait_for(|held| !held).await.unwrap();
    if repository == "private" {
        let ask = [("www-authenticate", "Basic realm=\"Git\"")];
        return (StatusCode::UNAUTHORIZED, ask).into_response();
    }
    if !folder.exists() {
        return StatusCode::NOT_FOUND.into_response();
    }
    let folder = folder.join(".git");
    let folder = folder.to_str().unwrap();
    if action == "info/refs" {
        assert_eq!(query["service"], "git-upload-pack");
        let ask = ["upload-pack", "--stateless-rpc", "--advertise-refs", folder];
        let refs = git(Path::new("/"), &ask, b"").await;
        let start = b"001e# service=git-upload-pack\n0000".to_vec();
        let kind = "application/x-git-upload-pack-advertisement";
        ([("content-type", kind)], [start, refs].concat()).into_response()
    } else {
        let ask = ["upload-pack", "--stateless-rpc", folder];
        let pack = git(Path::new("/"), &ask, &body).await;
        let kind = "application/x-git-upload-pack-result";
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

async fn make_image() {
    let file = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/support/git.Dockerfile");
    let built = Command::new("docker")
        .args(["build", "-q", "-t", IMAGE, "-"])
        .stdin(std::fs::File::open(file).unwrap())
        .output()
        .await
        .unwrap();
    assert!(built.status.success(), "{built:?}");
}
