//! A stand-in for GitHub, as the bot in Slack uses it: with an app that signs its requests, and with
//! logins that are each for one thing. Git does the rest.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard},
};

use aws_lc_rs::{
    encoding::AsDer,
    rsa::{KeyPair, KeySize},
    signature::KeyPair as _,
};
use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post, put},
};
use base64::{Engine, prelude::BASE64_STANDARD};
use jsonwebtoken::{Algorithm, DecodingKey, Validation, decode};
use serde_json::{Value, json};
use tokio::{net::TcpListener, task::JoinSet};
use url::Url;

use super::git::GitHost;

/// What administrators get to know as its name.
pub const APP: &str = "swarm-bot-abc";
const CLIENT: &str = "Iv23SLACK";
/// What comes before the key itself, in the form that `aws-lc-rs` makes. GitHub's has none.
const BEFORE_KEY: usize = 26;

pub struct SlackGitHub {
    pub address: String,
    pub git: GitHost,
    shared: Shared,
    _service: JoinSet<()>,
}

#[derive(Clone)]
struct Shared {
    known: Arc<Mutex<Known>>,
    key: Arc<KeyPair>,
}

#[derive(Default)]
pub struct Known {
    installed: bool,
    /// By ID, in the order in which they came.
    repositories: Vec<(i64, String)>,
    /// Which repository each is for, and what it may do.
    logins: HashMap<String, (Vec<i64>, Value)>,
    pub pull_requests: Vec<Value>,
    /// Of the main branch.
    pub rules: Vec<Value>,
    /// What it says to the next tries to merge, instead of doing it.
    pub refusals: Vec<(StatusCode, &'static str)>,
    /// Whether it can't show any pull request.
    pub is_away: bool,
    /// The main branch of all, if it isn't `main`.
    pub main: Option<&'static str>,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Known> {
        self.known.lock().unwrap()
    }

    /// Whether the app itself asks.
    fn is_app(&self, headers: &HeaderMap) -> bool {
        let mut checks = Validation::new(Algorithm::RS256);
        checks.set_issuer(&[CLIENT]);
        let key = DecodingKey::from_rsa_der(self.key.public_key().as_ref());
        decode::<Value>(bearer(headers), &key, &checks).is_ok()
    }
}

impl Known {
    pub fn forget_last(&mut self) {
        self.repositories.pop();
    }

    fn may(&self, login: &str, repository: &str, what: &str, how: &str) -> bool {
        let known = self
            .repositories
            .iter()
            .find(|(_, name)| name == repository);
        let given = self.logins.get(login);
        known.zip(given).is_some_and(|((id, _), (only, may))| {
            only.contains(id) && (may[what] == how || may[what] == "write")
        })
    }
}

fn bearer(headers: &HeaderMap) -> &str {
    let given = headers["authorization"].to_str().unwrap();
    given.strip_prefix("Bearer ").unwrap()
}

impl SlackGitHub {
    pub async fn start() -> Self {
        let key = KeyPair::generate(KeySize::Rsa2048).unwrap();
        let shared = Shared {
            known: Arc::default(),
            key: Arc::new(key),
        };
        let known = shared.clone();
        let accepts = move |login: &str, repository: &str, change: bool| {
            let how = if change { "write" } else { "read" };
            known.lock().may(login, repository, "contents", how)
        };
        let (git, router) = GitHost::part(Arc::new(accepts)).await;
        let app = Router::new()
            .route("/api/app-manifests/{code}/conversions", post(make))
            .route("/api/app/installations", get(installations))
            .route("/api/app/installations/7/access_tokens", post(login))
            .route("/api/installation/repositories", get(repositories))
            .route("/api/repositories/{id}", get(repository))
            .route("/api/users/{name}", get(user))
            .route("/api/repos/{owner}/{name}/pulls", get(pulls).post(propose))
            .route(
                "/api/repos/{owner}/{name}/pulls/{number}",
                get(pull).patch(change),
            )
            .route("/api/repos/{owner}/{name}/pulls/{number}/merge", put(merge))
            .route(
                "/api/repos/{owner}/{name}/rules/branches/{branch}",
                get(rules),
            )
            .route("/api/graphql", post(end_draft))
            .with_state(shared.clone())
            .merge(router);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}/", listener.local_addr().unwrap());
        let mut service = JoinSet::new();
        service.spawn(async { axum::serve(listener, app).await.unwrap() });
        Self {
            address,
            git,
            shared,
            _service: service,
        }
    }

    pub fn lock(&self) -> MutexGuard<'_, Known> {
        self.shared.lock()
    }

    pub async fn add(&self, repository: &str, files: &[(&str, &str)]) -> i64 {
        self.git.commit(repository, "main", files).await;
        let mut known = self.lock();
        let id = 100 + known.repositories.len() as i64;
        known.repositories.push((id, repository.into()));
        id
    }

    pub fn rename(&self, id: i64, name: &str) {
        let mut known = self.lock();
        let found = known.repositories.iter_mut().find(|(one, _)| *one == id);
        found.unwrap().1 = name.into();
    }

    pub fn install(&self, installed: bool) {
        self.lock().installed = installed;
    }

    /// Someone sends our form and makes the app. Returns where that leads them.
    pub fn create(&self, form: &Value, path: &str) -> String {
        let address = Url::parse(form["address"].as_str().unwrap()).unwrap();
        assert_eq!(address.path(), path);
        let manifest: Value = serde_json::from_str(form["manifest"].as_str().unwrap()).unwrap();
        let may = json!({ "metadata": "read", "contents": "write", "pull_requests": "write" });
        assert_eq!(manifest["default_permissions"], may);
        assert_eq!(manifest["public"], false);
        let back = Url::parse(manifest["redirect_url"].as_str().unwrap()).unwrap();
        let query = address.query().unwrap();
        format!("{}?code=once&{query}", back.path())
    }
}

async fn make(State(shared): State<Shared>, Path(code): Path<String>) -> Response {
    assert_eq!(code, "once");
    let key = shared.key.as_der().unwrap();
    let key = BASE64_STANDARD.encode(&key.as_ref()[BEFORE_KEY..]);
    let lines: Vec<&str> = (0..key.len())
        .step_by(64)
        .map(|at| &key[at..key.len().min(at + 64)])
        .collect();
    let (start, end) = (
        "-----BEGIN RSA PRIVATE KEY-----",
        "-----END RSA PRIVATE KEY-----",
    );
    let made = json!({
        "id": 1, "slug": APP, "client_id": CLIENT, "client_secret": "SECRETunused",
        "webhook_secret": null, "pem": format!("{start}\n{}\n{end}\n", lines.join("\n")),
        "owner": { "login": "greenhouse-team", "type": "Organization" }
    });
    (StatusCode::CREATED, Json(made)).into_response()
}

async fn installations(State(shared): State<Shared>, headers: HeaderMap) -> Response {
    if !shared.is_app(&headers) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let installed = shared.lock().installed;
    let all = installed.then(|| json!({ "id": 7, "suspended_at": null }));
    Json(json!(all.as_slice())).into_response()
}

async fn login(
    State(shared): State<Shared>,
    headers: HeaderMap,
    Json(ask): Json<Value>,
) -> Response {
    if !shared.is_app(&headers) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let mut known = shared.lock();
    let only = ask["repository_ids"].as_array().into_iter().flatten();
    let only: Vec<i64> = only.map(|id| id.as_i64().unwrap()).collect();
    let login = format!("ghs_SECRET{:036}", known.logins.len());
    let given = (only, ask["permissions"].clone());
    known.logins.insert(login.clone(), given);
    (StatusCode::CREATED, Json(json!({ "token": login }))).into_response()
}

fn shown((id, name): &(i64, String), main: Option<&str>) -> Value {
    json!({
        "id": id, "full_name": name, "private": true, "archived": false,
        "default_branch": main.unwrap_or("main"),
        "allow_merge_commit": true, "allow_squash_merge": true
    })
}

async fn repositories(State(shared): State<Shared>, headers: HeaderMap) -> Response {
    let known = shared.lock();
    if !known.logins.contains_key(bearer(&headers)) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let all: Vec<Value> = known
        .repositories
        .iter()
        .map(|one| shown(one, known.main))
        .collect();
    Json(json!({ "total_count": all.len(), "repositories": all })).into_response()
}

async fn repository(
    State(shared): State<Shared>,
    Path(id): Path<i64>,
    headers: HeaderMap,
) -> Response {
    let known = shared.lock();
    let found = known.repositories.iter().find(|(one, _)| *one == id);
    match found {
        Some(one) if known.may(bearer(&headers), &one.1, "contents", "read") => {
            Json(shown(one, known.main)).into_response()
        }
        _ => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn user(Path(name): Path<String>) -> Json<Value> {
    assert_eq!(name, format!("{APP}[bot]"));
    Json(json!({ "id": 4242 }))
}

fn may_propose(known: &Known, headers: &HeaderMap, repository: &str) -> bool {
    known.may(bearer(headers), repository, "pull_requests", "write")
}

async fn pulls(
    State(shared): State<Shared>,
    Path((owner, name)): Path<(String, String)>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Response {
    let known = shared.lock();
    let repository = format!("{owner}/{name}");
    if !may_propose(&known, &headers, &repository) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let is_asked = |one: &&Value| {
        let head = format!("{owner}:{}", one["head"]["ref"].as_str().unwrap());
        one["repository"] == repository && query["head"] == head && one["state"] == "open"
    };
    let found: Vec<&Value> = known.pull_requests.iter().filter(is_asked).collect();
    Json(json!(found)).into_response()
}

async fn propose(
    State(shared): State<Shared>,
    Path((owner, name)): Path<(String, String)>,
    headers: HeaderMap,
    Json(mut new): Json<Value>,
) -> Response {
    let mut known = shared.lock();
    let repository = format!("{owner}/{name}");
    if !may_propose(&known, &headers, &repository) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let id = known
        .repositories
        .iter()
        .find(|(_, name)| *name == repository);
    new["head"] = json!({
        "ref": new["head"], "sha": "abc123", "repo": { "id": id.unwrap().0 }
    });
    new["repository"] = repository.into();
    new["base"] = json!({ "ref": new["base"] });
    new["state"] = "open".into();
    new["merged"] = false.into();
    new["mergeable"] = Value::Null;
    new["node_id"] = format!("PR_{}", known.pull_requests.len() + 1).into();
    new["number"] = json!(known.pull_requests.len() + 1);
    known.pull_requests.push(new.clone());
    (StatusCode::CREATED, Json(new)).into_response()
}

async fn rules(
    State(shared): State<Shared>,
    Path((owner, name, branch)): Path<(String, String, String)>,
    headers: HeaderMap,
) -> Response {
    let known = shared.lock();
    if branch != known.main.unwrap_or("main")
        || !known.may(
            bearer(&headers),
            &format!("{owner}/{name}"),
            "metadata",
            "read",
        )
    {
        return StatusCode::NOT_FOUND.into_response();
    }
    Json(json!(known.rules)).into_response()
}

async fn pull(
    State(shared): State<Shared>,
    Path((owner, name, number)): Path<(String, String, usize)>,
    headers: HeaderMap,
) -> Response {
    let known = shared.lock();
    if known.is_away {
        return StatusCode::BAD_GATEWAY.into_response();
    }
    if !may_propose(&known, &headers, &format!("{owner}/{name}")) {
        return StatusCode::FORBIDDEN.into_response();
    }
    Json(known.pull_requests[number - 1].clone()).into_response()
}

/// Like GitHub, it says 200 also when it refuses.
async fn end_draft(
    State(shared): State<Shared>,
    headers: HeaderMap,
    Json(ask): Json<Value>,
) -> Json<Value> {
    let query = ask["query"].as_str().unwrap();
    assert!(query.contains("markPullRequestReadyForReview"), "{query}");
    let mut known = shared.lock();
    let wanted = &ask["variables"]["id"];
    let at = known
        .pull_requests
        .iter()
        .position(|one| one["node_id"] == *wanted);
    let at = at.unwrap();
    let repository = known.pull_requests[at]["repository"]
        .as_str()
        .unwrap()
        .to_owned();
    if !may_propose(&known, &headers, &repository) {
        return Json(json!({ "errors": [{ "message": "Resource not accessible" }] }));
    }
    known.pull_requests[at]["draft"] = false.into();
    let ready = json!({ "pullRequest": { "isDraft": false } });
    Json(json!({ "data": { "markPullRequestReadyForReview": ready } }))
}

async fn merge(
    State(shared): State<Shared>,
    Path((owner, name, number)): Path<(String, String, usize)>,
    headers: HeaderMap,
    Json(ask): Json<Value>,
) -> Response {
    let mut known = shared.lock();
    if !known.may(
        bearer(&headers),
        &format!("{owner}/{name}"),
        "contents",
        "write",
    ) {
        return StatusCode::FORBIDDEN.into_response();
    }
    if !known.refusals.is_empty() {
        let (status, why) = known.refusals.remove(0);
        return (status, Json(json!({ "message": why }))).into_response();
    }
    let one = &mut known.pull_requests[number - 1];
    if one["draft"] == true {
        let why = json!({ "message": "Pull Request is still a draft" });
        return (StatusCode::METHOD_NOT_ALLOWED, Json(why)).into_response();
    }
    assert_eq!(
        (&ask["sha"], &ask["merge_method"]),
        (&one["head"]["sha"], &json!("squash"))
    );
    // What everyone who can read the main branch sees of it.
    one["commit"] = json!([ask["commit_title"], ask["commit_message"]]);
    one["merged"] = true.into();
    one["state"] = "closed".into();
    Json(json!({ "merged": true })).into_response()
}

async fn change(
    State(shared): State<Shared>,
    Path((owner, name, number)): Path<(String, String, usize)>,
    headers: HeaderMap,
    Json(change): Json<Value>,
) -> Response {
    let mut known = shared.lock();
    if !may_propose(&known, &headers, &format!("{owner}/{name}")) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let one = &mut known.pull_requests[number - 1];
    for (name, value) in change.as_object().unwrap() {
        one[name] = value.clone();
    }
    Json(one.clone()).into_response()
}
