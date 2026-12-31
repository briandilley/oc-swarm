//! A stand-in for GitHub, as bots use it: with an app that signs its requests, and with
//! logins that are each for one thing. Git does the rest.

use std::{
    collections::{BTreeSet, HashMap},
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
    routing::{delete, get, post, put},
};
use base64::{
    Engine,
    prelude::{BASE64_STANDARD, BASE64_URL_SAFE_NO_PAD},
};
use jsonwebtoken::{Algorithm, DecodingKey, Validation, decode};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::{net::TcpListener, task::JoinSet};
use url::Url;

use super::git::GitHost;

/// What the owner of the first bot gets to know as its name. The next ones have a number.
pub const APP: &str = "swarm-bot-abc";
/// The owner of the bots, as GitHub knows them.
pub const OWNER: (i64, &str) = (77, "riley-at-github");
/// What comes before the key itself, in the form that `aws-lc-rs` makes. GitHub's has none.
const BEFORE_KEY: usize = 26;

pub struct BotGitHub {
    pub address: String,
    pub git: GitHost,
    shared: Shared,
    _service: JoinSet<()>,
}

#[derive(Clone)]
struct Shared {
    known: Arc<Mutex<Known>>,
}

/// One that someone made with our form.
struct App {
    key: KeyPair,
    /// Whose it is, and whether that is an organization.
    owner: (String, bool),
    callbacks: Value,
    is_fetched: bool,
    /// Which repositories it was given, if not all.
    only: Option<Vec<i64>>,
    /// Of whoever shows who they are.
    challenge: String,
}

impl App {
    fn slug(n: usize) -> String {
        match n {
            0 => APP.into(),
            n => format!("{APP}-{n}"),
        }
    }

    fn client(n: usize) -> String {
        format!("Iv23BOT{n}")
    }

    fn secret(n: usize) -> String {
        format!("SECRETof{n}")
    }
}

/// Of an app.
struct Login {
    app: usize,
    /// For all repositories, if none is here.
    only: Vec<i64>,
    may: Value,
}

#[derive(Default)]
pub struct Known {
    installed: bool,
    apps: Vec<App>,
    /// What the owner of the bots may do in each repository. Everything, if it isn't here.
    pub rights: HashMap<i64, &'static str>,
    /// Whether it can't say that.
    pub keeps_rights: bool,
    /// How often it was asked for that.
    pub asked_rights: usize,
    /// The names that people have now.
    pub people: HashMap<i64, String>,
    /// The apps whose logins came with something of `git`.
    used: BTreeSet<usize>,
    /// How many logins of people the server ended.
    pub ended: usize,
    /// By ID, in the order in which they came.
    repositories: Vec<(i64, String)>,
    logins: HashMap<String, Login>,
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

    /// The app that asks, if it is one itself.
    fn app(&self, headers: &HeaderMap) -> Option<usize> {
        self.lock().apps.iter().enumerate().position(|(n, app)| {
            let mut checks = Validation::new(Algorithm::RS256);
            checks.set_issuer(&[App::client(n)]);
            let key = DecodingKey::from_rsa_der(app.key.public_key().as_ref());
            decode::<Value>(bearer(headers), &key, &checks).is_ok()
        })
    }
}

impl Known {
    pub fn forget_last(&mut self) {
        self.repositories.pop();
    }

    /// The apps that `git` came with since the last time.
    pub fn used(&mut self) -> Vec<usize> {
        std::mem::take(&mut self.used).into_iter().collect()
    }

    /// Gives an app only some repositories.
    pub fn give(&mut self, app: usize, only: &[i64]) {
        self.apps[app].only = Some(only.into());
    }

    fn reaches(&self, app: usize, id: i64) -> bool {
        let only = self.apps[app].only.as_ref();
        only.is_none_or(|only| only.contains(&id))
    }

    fn may(&self, login: &str, repository: &str, what: &str, how: &str) -> bool {
        let known = self
            .repositories
            .iter()
            .find(|(_, name)| name == repository);
        let given = self.logins.get(login);
        known
            .zip(given)
            .is_some_and(|((id, _), Login { app, only, may })| {
                only.contains(id)
                    && self.reaches(*app, *id)
                    && (may[what] == how || may[what] == "write")
            })
    }
}

fn bearer(headers: &HeaderMap) -> &str {
    let given = headers["authorization"].to_str().unwrap();
    given.strip_prefix("Bearer ").unwrap()
}

impl BotGitHub {
    pub async fn start() -> Self {
        let shared = Shared {
            known: Arc::default(),
        };
        let people = [(OWNER.0, OWNER.1.to_owned())];
        shared.lock().people = people.into();
        let known = shared.clone();
        let accepts = move |login: &str, repository: &str, change: bool| {
            let how = if change { "write" } else { "read" };
            let mut known = known.lock();
            let app = known.logins.get(login).map(|login| login.app);
            known.used.extend(app);
            known.may(login, repository, "contents", how)
        };
        let (git, router) = GitHost::part(Arc::new(accepts)).await;
        let app = Router::new()
            .route("/api/app-manifests/{code}/conversions", post(make))
            .route("/api/app/installations", get(installations))
            .route("/api/app/installations/{id}/access_tokens", post(login))
            .route("/login/oauth/access_token", post(sign_in))
            .route("/api/user", get(account))
            .route("/api/user/{id}", get(person))
            .route("/api/applications/{client}/grant", delete(end))
            .route(
                "/api/repos/{owner}/{name}/collaborators/{who}/permission",
                get(right),
            )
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

    /// Someone sends our form and makes the app there. Returns where that leads them.
    pub fn create(&self, form: &Value, path: &str) -> String {
        let address = Url::parse(form["address"].as_str().unwrap()).unwrap();
        assert_eq!(address.path(), path);
        let parts: Vec<&str> = path.split('/').collect();
        let owner = match parts[1] {
            "organizations" => (parts[2].to_owned(), true),
            _ => (OWNER.1.to_owned(), false),
        };
        self.create_for(form, owner)
    }

    /// Wherever the form wants it.
    pub fn create_for(&self, form: &Value, owner: (String, bool)) -> String {
        let address = Url::parse(form["address"].as_str().unwrap()).unwrap();
        let manifest: Value = serde_json::from_str(form["manifest"].as_str().unwrap()).unwrap();
        let may = json!({ "metadata": "read", "contents": "write", "pull_requests": "write" });
        assert_eq!(manifest["default_permissions"], may);
        assert_eq!(manifest["public"], false);
        let name = manifest["name"].as_str().unwrap();
        assert!(name.len() <= 34 && name.starts_with("Fern "), "{name}");
        let back = Url::parse(manifest["redirect_url"].as_str().unwrap()).unwrap();
        let query = address.query().unwrap();
        let mut known = self.lock();
        known.apps.push(App {
            key: KeyPair::generate(KeySize::Rsa2048).unwrap(),
            owner,
            callbacks: manifest["callback_urls"].clone(),
            is_fetched: false,
            only: None,
            challenge: String::new(),
        });
        format!("{}?code=once{}&{query}", back.path(), known.apps.len() - 1)
    }

    /// The owner of the bots lets an app know who they are. Returns where that leads them.
    pub fn allow(&self, address: &str) -> String {
        let address = Url::parse(address).unwrap();
        assert_eq!(address.path(), "/login/oauth/authorize");
        let query: HashMap<String, String> = address.query_pairs().into_owned().collect();
        let mut known = self.lock();
        let mut apps = known.apps.iter_mut().enumerate();
        let (_, app) = apps
            .find(|(n, _)| App::client(*n) == query["client_id"])
            .unwrap();
        let back = &query["redirect_uri"];
        assert!(app.callbacks.as_array().unwrap().contains(&json!(back)));
        assert_eq!(query["code_challenge_method"], "S256");
        app.challenge = query["code_challenge"].clone();
        let path = Url::parse(back).unwrap().path().to_owned();
        format!("{path}?code=me&state={}", query["state"])
    }
}

async fn make(State(shared): State<Shared>, Path(code): Path<String>) -> Response {
    let mut known = shared.lock();
    let n: usize = code.strip_prefix("once").unwrap().parse().unwrap();
    let app = &mut known.apps[n];
    if std::mem::replace(&mut app.is_fetched, true) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let key = app.key.as_der().unwrap();
    let key = BASE64_STANDARD.encode(&key.as_ref()[BEFORE_KEY..]);
    let lines: Vec<&str> = (0..key.len())
        .step_by(64)
        .map(|at| &key[at..key.len().min(at + 64)])
        .collect();
    let (start, end) = (
        "-----BEGIN RSA PRIVATE KEY-----",
        "-----END RSA PRIVATE KEY-----",
    );
    let (owner, is_organization) = &app.owner;
    let made = json!({
        "id": n + 1, "slug": App::slug(n), "client_id": App::client(n),
        "client_secret": App::secret(n), "webhook_secret": null,
        "pem": format!("{start}\n{}\n{end}\n", lines.join("\n")),
        "owner": {
            "login": owner, "type": if *is_organization { "Organization" } else { "User" }
        }
    });
    (StatusCode::CREATED, Json(made)).into_response()
}

async fn sign_in(State(shared): State<Shared>, Json(ask): Json<Value>) -> Json<Value> {
    let known = shared.lock();
    let is_it = |(n, app): (usize, &App)| {
        let challenge = Sha256::digest(ask["code_verifier"].as_str().unwrap());
        ask["client_id"] == App::client(n)
            && ask["client_secret"] == App::secret(n)
            && ask["code"] == "me"
            && app.challenge == BASE64_URL_SAFE_NO_PAD.encode(challenge)
            && app
                .callbacks
                .as_array()
                .unwrap()
                .contains(&ask["redirect_uri"])
    };
    Json(match known.apps.iter().enumerate().any(is_it) {
        true => json!({
            "access_token": "ghu_SECRETme", "expires_in": 28800, "refresh_token": "ghr_SECRETme"
        }),
        false => json!({ "error": "bad_verification_code" }),
    })
}

async fn account(State(shared): State<Shared>, headers: HeaderMap) -> Response {
    if bearer(&headers) != "ghu_SECRETme" {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let name = &shared.lock().people[&OWNER.0];
    Json(json!({ "id": OWNER.0, "login": name, "name": null })).into_response()
}

async fn end(State(shared): State<Shared>, Json(ask): Json<Value>) -> StatusCode {
    assert_eq!(ask["access_token"], "ghu_SECRETme");
    shared.lock().ended += 1;
    StatusCode::NO_CONTENT
}

async fn person(State(shared): State<Shared>, Path(id): Path<i64>, headers: HeaderMap) -> Response {
    let known = shared.lock();
    if !known.logins.contains_key(bearer(&headers)) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    match known.people.get(&id) {
        Some(name) => Json(json!({ "id": id, "login": name })).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

/// As GitHub's documentation says it. It counts `maintain` as `write`, and `triage` as `read`.
async fn right(
    State(shared): State<Shared>,
    Path((owner, name, who)): Path<(String, String, String)>,
    headers: HeaderMap,
) -> Response {
    let mut known = shared.lock();
    known.asked_rights += 1;
    if known.keeps_rights {
        return StatusCode::BAD_GATEWAY.into_response();
    }
    let repository = format!("{owner}/{name}");
    let id = known
        .repositories
        .iter()
        .find(|(_, name)| *name == repository);
    let Some((id, _)) = id.cloned() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let login = &known.logins[bearer(&headers)];
    let is_for = login.only.is_empty() || login.only.contains(&id);
    let person = known.people.iter().find(|(_, name)| **name == who);
    let Some((person, _)) = person.filter(|_| is_for && known.reaches(login.app, id)) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let right = known.rights.get(&id).copied().unwrap_or("admin");
    let right = if *person == OWNER.0 { right } else { "none" };
    Json(json!({ "permission": right, "role_name": right, "user": { "id": person, "login": who } }))
        .into_response()
}

async fn installations(State(shared): State<Shared>, headers: HeaderMap) -> Response {
    let Some(n) = shared.app(&headers) else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    let installed = shared.lock().installed;
    let all = installed.then(|| json!({ "id": 7 + n, "suspended_at": null }));
    Json(json!(all.as_slice())).into_response()
}

async fn login(
    State(shared): State<Shared>,
    Path(installation): Path<usize>,
    headers: HeaderMap,
    Json(ask): Json<Value>,
) -> Response {
    let Some(app) = shared.app(&headers).filter(|n| 7 + n == installation) else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    let mut known = shared.lock();
    let only = ask["repository_ids"].as_array().into_iter().flatten();
    let only: Vec<i64> = only.map(|id| id.as_i64().unwrap()).collect();
    if only.iter().any(|id| !known.reaches(app, *id)) {
        return StatusCode::UNPROCESSABLE_ENTITY.into_response();
    }
    let login = format!("ghs_SECRET{:036}", known.logins.len());
    let may = ask["permissions"].clone();
    known.logins.insert(login.clone(), Login { app, only, may });
    (StatusCode::CREATED, Json(json!({ "token": login }))).into_response()
}

fn shown((id, name): &(i64, String), main: Option<&str>) -> Value {
    json!({
        "id": id, "full_name": name, "private": !name.contains("public"), "archived": false,
        "default_branch": main.unwrap_or("main"),
        "allow_merge_commit": true, "allow_squash_merge": true
    })
}

async fn repositories(State(shared): State<Shared>, headers: HeaderMap) -> Response {
    let known = shared.lock();
    let Some(login) = known.logins.get(bearer(&headers)) else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    let all: Vec<Value> = known
        .repositories
        .iter()
        .filter(|(id, _)| known.reaches(login.app, *id))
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
    let n = (0..9).find(|n| name == format!("{}[bot]", App::slug(*n)));
    Json(json!({ "id": 4242 + n.unwrap() }))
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
