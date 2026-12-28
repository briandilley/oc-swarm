//! Stands in for npm's registry, with a key of its own and versions of OpenCode that don't exist.
//! Only what it says about packages is there, and no package: `builder::StandIn` doesn't need any.

use std::{
    collections::{BTreeMap, HashMap},
    sync::{Arc, Mutex},
};

use axum::{Json, Router, http::StatusCode, http::Uri, response::IntoResponse};
use base64::{Engine, prelude::BASE64_STANDARD};
use p256::{
    ecdsa::{DerSignature, SigningKey, signature::Signer},
    pkcs8::EncodePublicKey,
};
use serde_json::{Value, json};
use tokio::{net::TcpListener, task::JoinSet};

/// Where the server gets the address and the key.
pub const SETTING: &str = "SWARM_TEST_REGISTRY";
pub const PUBLISHED: &str = "2026-12-20T10:00:00Z";
const CLAUDE: &str = "@anthropic-ai/claude-agent-sdk";
const CORE: &str = "node_modules/@opencode/core";

fn ours() -> Value {
    serde_json::from_str(include_str!("../../../../agent/package-lock.json")).unwrap()
}

/// The version of OpenCode that this server was tested with.
pub fn tested() -> String {
    ours()["packages"][CORE]["version"].as_str().unwrap().into()
}

/// Of nothing real, but it has the right length.
fn integrity(name: &str) -> String {
    let sum = [name.as_bytes(), &[0; 64]].concat()[..64].to_vec();
    format!("sha512-{}", BASE64_STANDARD.encode(sum))
}

/// What npm writes for another version: ours, with that in the place of all that came with it.
pub fn lock(version: &str) -> Value {
    let (mut lock, tested) = (ours(), tested());
    for (at, about) in lock["packages"].as_object_mut().unwrap() {
        if let Some(name) = released(at, about, &tested) {
            let last = name.rsplit('/').next().unwrap();
            let archive = format!("https://registry.npmjs.org/{name}/-/{last}-{version}.tgz");
            about["version"] = json!(version);
            about["resolved"] = json!(archive);
            about["integrity"] = json!(integrity(name));
        }
    }
    for name in ["core", "plugin", "sdk"] {
        lock["packages"][""]["dependencies"][format!("@opencode/{name}")] = json!(version);
    }
    lock
}

/// The name of a package that OpenCode publishes together with all others. Some have numbers of
/// their own.
fn released<'a>(at: &'a str, about: &Value, tested: &str) -> Option<&'a str> {
    let name = at.strip_prefix("node_modules/")?;
    (name.starts_with("@opencode/") && about["version"] == tested).then_some(name)
}

#[derive(Default)]
struct Known {
    /// Answers with an error meanwhile.
    is_down: bool,
    tags: BTreeMap<String, String>,
    /// By version, and then by name.
    versions: BTreeMap<String, HashMap<String, Value>>,
    asked: Vec<String>,
}

pub struct Registry {
    pub setting: String,
    key: SigningKey,
    known: Arc<Mutex<Known>>,
    _service: JoinSet<()>,
}

impl Registry {
    pub async fn start() -> Self {
        let key = SigningKey::from_slice(&[8; 32]).unwrap();
        let public = key.verifying_key().to_public_key_der().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = listener.local_addr().unwrap();
        let known = Arc::<Mutex<Known>>::default();
        let asked = known.clone();
        let routes = Router::new().fallback(async move |uri: Uri| answer(&asked, uri.path()));
        let mut service = JoinSet::new();
        service.spawn(async move { axum::serve(listener, routes).await.unwrap() });
        Self {
            setting: format!("http://{at}/ {}", BASE64_STANDARD.encode(public.as_bytes())),
            key,
            known,
            _service: service,
        }
    }

    /// Publishes a version under one of OpenCode's names, such as `latest`.
    pub fn publish(&self, tag: &str, version: &str) {
        let claude = ours()["packages"][CORE]["peerDependencies"][CLAUDE].take();
        self.publish_for(tag, version, &claude, version);
    }

    /// `signed` is the version that the signatures are for.
    pub fn publish_for(&self, tag: &str, version: &str, claude: &Value, signed: &str) {
        let (lock, tested) = (ours(), tested());
        let packages = lock["packages"].as_object().unwrap();
        let names = packages
            .iter()
            .filter_map(|(at, about)| released(at, about, &tested));
        let describe = |name: &str| {
            let integrity = integrity(name);
            let message = format!("{name}@{signed}:{integrity}");
            let signature: DerSignature = self.key.sign(message.as_bytes());
            let about = json!({
                "dist": { "integrity": integrity, "signatures": [
                    { "keyid": "test", "sig": BASE64_STANDARD.encode(signature.as_bytes()) },
                ] },
                "peerDependencies": { CLAUDE: claude },
            });
            (name.to_owned(), about)
        };
        let described = names.map(describe).collect();
        let mut known = self.known.lock().unwrap();
        known.tags.insert(tag.into(), version.into());
        known.versions.insert(version.into(), described);
    }

    pub fn set_down(&self, is_down: bool) {
        self.known.lock().unwrap().is_down = is_down;
    }

    /// The paths that were asked for since the last time.
    pub fn asked(&self) -> Vec<String> {
        std::mem::take(&mut self.known.lock().unwrap().asked)
    }
}

fn answer(known: &Mutex<Known>, path: &str) -> impl IntoResponse + use<> {
    let mut known = known.lock().unwrap();
    known.asked.push(path.into());
    if known.is_down {
        return (StatusCode::SERVICE_UNAVAILABLE, Json(Value::Null));
    }
    match find(&known, &path.replace("%2f", "/")) {
        Some(found) => (StatusCode::OK, Json(found)),
        None => (StatusCode::NOT_FOUND, Json(Value::Null)),
    }
}

fn find(known: &Known, path: &str) -> Option<Value> {
    if path == "/-/package/@opencode/core/dist-tags" {
        return Some(json!(known.tags));
    }
    if let Some(package) = path.strip_prefix("/-/npm/v1/attestations/") {
        let (name, version) = package.rsplit_once('@')?;
        known.versions.get(version)?.get(name)?;
        return Some(json!({ "attestations": [] }));
    }
    let path = path.strip_prefix('/')?;
    if let Some((name, version)) = path.rsplit_once('/')
        && let Some(packages) = known.versions.get(version)
    {
        return packages.get(name).cloned();
    }
    let has = |packages: &HashMap<String, Value>| packages.contains_key(path);
    let versions = known.versions.iter().filter(|(_, packages)| has(packages));
    let times: BTreeMap<_, _> = versions.map(|(version, _)| (version, PUBLISHED)).collect();
    (!times.is_empty()).then(|| json!({ "time": times }))
}
