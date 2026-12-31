//! A stand-in for GitHub. It keeps to what matters about logins there: codes work once, a login
//! ends after a while or when there is a next one, and only a login that works gets in.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::{Arc, Mutex, MutexGuard},
};

use axum::{
    Json, Router,
    body::Bytes,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{delete, get, post},
};
use base64::{
    Engine,
    prelude::{BASE64_STANDARD, BASE64_URL_SAFE_NO_PAD},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use tokio::{net::TcpListener, sync::watch, task::JoinSet};
use url::Url;

use super::{
    browser::{Browser, done},
    git::{self, GitHost},
};

/// What sandboxes call it.
pub const NAME: &str = "github.com";
/// What `gh` in them calls.
pub const API: &str = "api.github.com";
/// Like the one from `git`, with the real `gh`.
pub const GH_IMAGE: &str = "swarm-test-gh";
/// Whoever signs in with an app.
const NAMES: (&str, &str) = ("riley-example", "Riley Example");
const HOURS_8: i64 = 8 * 60 * 60;

pub struct GitHub {
    /// Where the server finds it.
    pub address: String,
    /// What sandboxes clone from. It accepts the same logins.
    pub git: GitHost,
    /// What the worker needs to find both.
    pub names: String,
    /// `gh` has to trust this one. `git` is told to trust any.
    pub certificate: String,
    shared: Shared,
    _service: JoinSet<()>,
}

#[derive(Clone, Default)]
struct Shared(Arc<Mutex<Known>>);

/// Whose login this is, if it works.
type Whose = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

#[derive(Default)]
struct Known {
    made: usize,
    /// Logins that `gh` got elsewhere. They reach everything here.
    others: Option<Whose>,
    /// By client ID, the newest last.
    apps: BTreeMap<String, App>,
    /// Each works once.
    new_apps: HashMap<String, String>,
    allowed: HashMap<String, Allowed>,
    logins: Vec<Login>,
    repositories: Vec<String>,
    /// What single accounts may do with a repository: `None` for nothing, or whether they may push. All
    /// others may push everywhere.
    rights: HashMap<(String, String), Option<bool>>,
    /// Repositories that everyone may read.
    public: HashSet<String>,
    /// Accounts that have asked too much for now.
    limited: HashSet<String>,
    /// Which repositories someone asked about.
    looked: Vec<String>,
    /// How often someone asked for a list of all, or for its next page.
    listed: usize,
    /// Whether these lists have to wait.
    lists_wait: watch::Sender<bool>,
    /// Beside `main`.
    branches: HashMap<String, Vec<String>>,
    /// The usual branch, if it isn't `main`.
    usual_branches: HashMap<String, String>,
    /// Organizations that want people to sign in there first: their number, and the name if GitHub gives it.
    refusing: Vec<(u64, Option<String>)>,
    /// From which branch, and with which title.
    pull_requests: Vec<(String, String)>,
    down: bool,
    lose_next: bool,
    /// Whether new apps have to wait.
    held: watch::Sender<bool>,
}

struct App {
    secret: String,
    slug: String,
    manifest: Value,
}

struct Allowed {
    client: String,
    challenge: String,
    redirect: String,
}

struct Login {
    client: String,
    access: String,
    renewal: String,
    works: bool,
    /// The only repository that it can read, and it can't do anything else.
    only: Option<String>,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Known> {
        self.0.lock().unwrap()
    }
}

impl Known {
    /// Long enough to be recognized as a secret of GitHub's.
    fn secret(&mut self, start: &str) -> String {
        self.made += 1;
        format!("{start}{:036}", self.made)
    }

    fn accepts(&self, access: &str) -> bool {
        self.whose(access).is_some()
    }

    fn whose(&self, access: &str) -> Option<String> {
        let mut logins = self.logins.iter();
        if logins.any(|one| one.works && one.access == access) {
            return Some(NAMES.0.into());
        }
        self.others.as_ref()?(access)
    }

    fn lets_in(&self, access: &str, repository: &str, change: bool) -> bool {
        let fits = |one: &Login| match &one.only {
            Some(only) => only == repository && !change,
            None => true,
        };
        let mut logins = self.logins.iter();
        logins.any(|one| one.works && one.access == access && fits(one))
            || self.others.as_ref().is_some_and(|of| of(access).is_some())
    }

    /// Only the app itself can say this.
    fn check_app(&self, client: &str, headers: &HeaderMap) {
        let secret = &self.apps[client].secret;
        let expected = BASE64_STANDARD.encode(format!("{client}:{secret}"));
        assert_eq!(headers["authorization"], format!("Basic {expected}"));
    }

    fn give(&mut self, client: &str) -> Value {
        let (access, renewal) = (self.secret("ghu_SECRET"), self.secret("ghr_SECRET"));
        self.logins.push(Login {
            client: client.into(),
            access: access.clone(),
            renewal: renewal.clone(),
            works: true,
            only: None,
        });
        json!({
            "access_token": access, "expires_in": HOURS_8, "refresh_token": renewal,
            "refresh_token_expires_in": 15_897_600, "scope": "", "token_type": "bearer"
        })
    }
}

impl GitHub {
    pub async fn new() -> Self {
        let shared = Shared::default();
        let known = shared.clone();
        let accepts = move |password: &str, repository: &str, change: bool| {
            known.lock().lets_in(password, repository, change)
        };
        let git = GitHost::private(NAME, Arc::new(accepts)).await;
        let app = Router::new()
            .route("/api/app-manifests/{code}/conversions", post(make_app))
            .route("/api/applications/{client}/grant", delete(end))
            .route("/api/applications/{client}/token", delete(end_one))
            .route("/api/applications/{client}/token/scoped", post(narrow))
            .route("/api/user", get(user))
            .route("/api/user/repos", get(all_repositories))
            .route("/api/user/orgs", get(organizations))
            .route("/api/repos/{owner}/{name}", get(repository))
            .route("/api/repos/{owner}/{name}/branches", get(branches))
            .route("/api/user/installations", get(installations))
            .route("/api/user/installations/7/repositories", get(repositories))
            .route("/login/oauth/access_token", post(login))
            .with_state(shared.clone())
            // Where the server itself reads repositories.
            .fallback_service(git.app());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}/", listener.local_addr().unwrap());
        let mut service = JoinSet::new();
        service.spawn(async { axum::serve(listener, app).await.unwrap() });
        let api = Router::new()
            .route("/user", get(user_for_gh))
            .route("/graphql", post(graphql))
            .with_state(shared.clone());
        let (api, certificate) = git::serve(API, "127.0.0.1", api, &mut service).await;
        Self {
            address,
            names: format!("{NAME}={},{API}={api}", git.address),
            certificate,
            git,
            shared,
            _service: service,
        }
    }

    /// Everything that someone does in their browser to connect. Returns the connection's path.
    pub async fn connect(&self, browser: &Browser, personal: bool) -> String {
        let list = "/git-connections";
        let form = done(browser.post(list, json!({ "personal": personal })).await).await;
        let next = browser.open(&self.create(&form)).await;
        let next = browser.open(&self.allow(&next)).await;
        assert!(next.ends_with("/installations/new"), "{next}");
        let all = browser.json(list).await;
        format!("{list}/{}", all[0]["id"].as_str().unwrap())
    }

    /// Someone sends our form and makes the app. Returns where that leads them.
    pub fn create(&self, form: &Value) -> String {
        let address = Url::parse(form["address"].as_str().unwrap()).unwrap();
        assert_eq!(address.path(), "/settings/apps/new");
        let manifest: Value = serde_json::from_str(form["manifest"].as_str().unwrap()).unwrap();
        // GitHub refuses the whole form because of these, if it can't reach the server.
        assert!(
            manifest.get("hook_attributes").is_none() && manifest.get("default_events").is_none()
        );
        let mut known = self.shared.lock();
        let (code, client) = (known.secret("code"), known.secret("Iv23"));
        let app = App {
            secret: known.secret("SECRETclient"),
            slug: format!("opencode-swarm-{}", known.made),
            manifest: manifest.clone(),
        };
        known.apps.insert(client.clone(), app);
        known.new_apps.insert(code.clone(), client);
        back(&manifest["redirect_url"], &code, &address)
    }

    /// Someone allows the app to act for them.
    pub fn allow(&self, address: &str) -> String {
        let address = Url::parse(address).unwrap();
        assert_eq!(address.path(), "/login/oauth/authorize");
        let query: HashMap<_, _> = address.query_pairs().into_owned().collect();
        assert_eq!(query["code_challenge_method"], "S256");
        let mut known = self.shared.lock();
        let app = &known.apps[&query["client_id"]];
        let callbacks = app.manifest["callback_urls"].as_array().unwrap();
        let redirect = json!(query["redirect_uri"]);
        assert!(callbacks.contains(&redirect), "{redirect}");
        let code = known.secret("code");
        let allowed = Allowed {
            client: query["client_id"].clone(),
            challenge: query["code_challenge"].clone(),
            redirect: query["redirect_uri"].clone(),
        };
        known.allowed.insert(code.clone(), allowed);
        back(&redirect, &code, &address)
    }

    /// What the app of the last connection may do.
    pub fn permissions(&self) -> Value {
        let known = self.shared.lock();
        let mut apps = known.apps.values();
        apps.next_back().unwrap().manifest["default_permissions"].clone()
    }

    pub fn pull_requests(&self) -> Vec<(String, String)> {
        self.shared.lock().pull_requests.clone()
    }

    pub fn accepts(&self, login: &str) -> bool {
        self.shared.lock().accepts(login)
    }

    /// How many logins still work.
    pub fn working(&self) -> usize {
        let known = self.shared.lock();
        known.logins.iter().filter(|one| one.works).count()
    }

    /// How many there ever were.
    pub fn given(&self) -> usize {
        self.shared.lock().logins.len()
    }

    /// Ends all logins without telling anyone, as someone can on its pages.
    pub fn forget(&self) {
        self.shared.lock().logins.clear();
    }

    /// Has it accept logins that `gh` got elsewhere, too.
    pub fn also_accept(&self, whose: impl Fn(&str) -> Option<String> + Send + Sync + 'static) {
        self.shared.lock().others = Some(Arc::new(whose));
    }

    /// What an account may do with a repository: nothing, or whether it may push.
    pub fn set_rights(&self, account: &str, repository: &str, rights: Option<bool>) {
        let key = (account.into(), repository.into());
        self.shared.lock().rights.insert(key, rights);
    }

    /// Everyone may read it.
    pub fn set_public(&self, repository: &str) {
        self.shared.lock().public.insert(repository.into());
    }

    /// Whether this account has asked too much for now.
    pub fn set_limited(&self, account: &str, limited: bool) {
        let all = &mut self.shared.lock().limited;
        if limited {
            all.insert(account.into());
        } else {
            all.remove(account);
        }
    }

    /// Which repositories someone has asked about since the last time.
    pub fn looked(&self) -> Vec<String> {
        std::mem::take(&mut self.shared.lock().looked)
    }

    /// Adds repositories that can only be listed.
    pub fn add_names(&self, names: impl Iterator<Item = String>) {
        self.shared.lock().repositories.extend(names);
    }

    pub fn add_branches(&self, repository: &str, names: impl Iterator<Item = String>) {
        let mut known = self.shared.lock();
        let branches = known.branches.entry(repository.into()).or_default();
        branches.extend(names);
    }

    /// It doesn't get into the list of branches, as if there were too many before it.
    pub fn set_usual_branch(&self, repository: &str, name: &str) {
        let mut known = self.shared.lock();
        known.usual_branches.insert(repository.into(), name.into());
    }

    /// Has these organizations want people to sign in there first.
    pub fn refuse_for(&self, organizations: &[(u64, Option<&str>)]) {
        let all = organizations.iter();
        let all = all.map(|(id, name)| (*id, name.map(str::to_owned)));
        self.shared.lock().refusing = all.collect();
    }

    pub fn listed(&self) -> usize {
        self.shared.lock().listed
    }

    /// Lets no list of repositories through until this is undone.
    pub fn hold_lists(&self, held: bool) {
        self.shared.lock().lists_wait.send_replace(held);
    }

    pub fn set_down(&self, down: bool) {
        self.shared.lock().down = down;
    }

    /// Lets nobody finish making an app until this is undone.
    pub fn hold(&self, held: bool) {
        self.shared.lock().held.send_replace(held);
    }

    /// Does what it is asked to next, but the answer gets lost.
    pub fn lose_next_answer(&self) {
        self.shared.lock().lose_next = true;
    }

    /// Adds a private repository that every login reaches.
    pub async fn add(&self, repository: &str, files: &[(&str, &str)]) {
        self.git.commit(repository, "main", files).await;
        self.shared.lock().repositories.push(repository.into());
    }
}

/// Where GitHub sends the browser, without the server that this is on.
fn back(to: &Value, code: &str, from: &Url) -> String {
    let mut to = Url::parse(to.as_str().unwrap()).unwrap();
    let state = from.query_pairs().find(|(name, _)| name == "state");
    let state = state.unwrap().1.into_owned();
    to.query_pairs_mut()
        .append_pair("code", code)
        .append_pair("state", &state);
    format!("{}?{}", to.path(), to.query().unwrap())
}

fn answer(known: &mut Known, status: StatusCode, body: &Value) -> Response {
    if std::mem::take(&mut known.lose_next) {
        return StatusCode::BAD_GATEWAY.into_response();
    }
    (status, body.to_string()).into_response()
}

const DOWN: StatusCode = StatusCode::SERVICE_UNAVAILABLE;

async fn make_app(State(shared): State<Shared>, Path(code): Path<String>) -> Response {
    let mut held = shared.lock().held.subscribe();
    held.wait_for(|held| !held).await.unwrap();
    let mut known = shared.lock();
    if known.down {
        return DOWN.into_response();
    }
    let Some(client) = known.new_apps.remove(&code) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let app = &known.apps[&client];
    let made = json!({
        "id": 1, "slug": app.slug, "client_id": client, "client_secret": app.secret,
        "webhook_secret": null, "pem": "-----BEGIN RSA PRIVATE KEY-----\nSECRET"
    });
    answer(&mut known, StatusCode::CREATED, &made)
}

async fn login(State(shared): State<Shared>, body: Bytes) -> Response {
    let ask: Value = serde_json::from_slice(&body).unwrap();
    let text = |name: &str| ask[name].as_str().unwrap_or_default().to_owned();
    let mut known = shared.lock();
    if known.down {
        return DOWN.into_response();
    }
    let client = text("client_id");
    let refused = |error: &str| (StatusCode::OK, json!({ "error": error }).to_string());
    if known
        .apps
        .get(&client)
        .is_none_or(|app| app.secret != text("client_secret"))
    {
        return refused("incorrect_client_credentials").into_response();
    }
    if text("grant_type") == "refresh_token" {
        let renewal = text("refresh_token");
        let mut logins = known.logins.iter_mut();
        let Some(old) = logins.find(|one| one.renewal == renewal && one.client == client) else {
            return refused("bad_refresh_token").into_response();
        };
        old.works = false;
        // Works once.
        old.renewal.clear();
    } else {
        let challenge = BASE64_URL_SAFE_NO_PAD.encode(Sha256::digest(text("code_verifier")));
        let allowed = known.allowed.remove(&text("code"));
        let fits = |one: &Allowed| {
            one.client == client
                && one.challenge == challenge
                && one.redirect == text("redirect_uri")
        };
        if !allowed.is_some_and(|one| fits(&one)) {
            return refused("bad_verification_code").into_response();
        }
    }
    let given = known.give(&client);
    answer(&mut known, StatusCode::OK, &given)
}

/// Ends every login of an app, if one is given that still works.
async fn end(
    State(shared): State<Shared>,
    Path(client): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let ask: Value = serde_json::from_slice(&body).unwrap();
    let mut known = shared.lock();
    if known.down {
        return DOWN.into_response();
    }
    known.check_app(&client, &headers);
    if !known.accepts(ask["access_token"].as_str().unwrap()) {
        return StatusCode::NOT_FOUND.into_response();
    }
    known.logins.retain(|one| one.client != client);
    answer(&mut known, StatusCode::NO_CONTENT, &Value::Null)
}

/// Ends only one login.
async fn end_one(
    State(shared): State<Shared>,
    Path(client): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let ask: Value = serde_json::from_slice(&body).unwrap();
    let mut known = shared.lock();
    if known.down {
        return DOWN.into_response();
    }
    known.check_app(&client, &headers);
    let access = ask["access_token"].as_str().unwrap();
    if !known.accepts(access) {
        return StatusCode::NOT_FOUND.into_response();
    }
    known.logins.retain(|one| one.access != access);
    answer(&mut known, StatusCode::NO_CONTENT, &Value::Null)
}

/// Makes a login for one repository out of a whole one. Neither ends with the other.
async fn narrow(
    State(shared): State<Shared>,
    Path(client): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let ask: Value = serde_json::from_slice(&body).unwrap();
    let mut known = shared.lock();
    if known.down {
        return DOWN.into_response();
    }
    known.check_app(&client, &headers);
    let mut logins = known.logins.iter();
    let whole = logins.find(|one| one.works && one.access == ask["access_token"]);
    let Some(whole) = whole else {
        return StatusCode::NOT_FOUND.into_response();
    };
    assert!(whole.only.is_none());
    let only = json!({ "contents": "read", "metadata": "read" });
    assert_eq!(ask["permissions"], only);
    assert_eq!(ask["repositories"].as_array().unwrap().len(), 1);
    let text = |value: &Value| value.as_str().unwrap().to_owned();
    let only = format!("{}/{}", text(&ask["target"]), text(&ask["repositories"][0]));
    if !known.repositories.contains(&only) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let access = known.secret("ghu_SECRET");
    known.logins.push(Login {
        client,
        access: access.clone(),
        renewal: String::new(),
        works: true,
        only: Some(only),
    });
    let given = json!({ "id": 1, "token": access, "expires_at": "2099-01-01T00:00:00Z" });
    answer(&mut known, StatusCode::OK, &given)
}

/// Returns whose login it is.
fn may_ask(known: &Known, headers: &HeaderMap) -> Result<String, StatusCode> {
    // GitHub refuses programs that don't say what they are.
    assert_eq!(headers["user-agent"], "OpenCode-Swarm");
    let given = headers
        .get("authorization")
        .and_then(|one| one.to_str().ok());
    let given = given.and_then(|one| one.strip_prefix("Bearer "));
    if known.down {
        return Err(DOWN);
    }
    given
        .and_then(|login| known.whose(login))
        .ok_or(StatusCode::UNAUTHORIZED)
}

async fn user(State(shared): State<Shared>, headers: HeaderMap) -> Result<String, StatusCode> {
    let who = may_ask(&shared.lock(), &headers)?;
    // Names of accounts can change, and their number can't.
    let id: i64 = match &*who {
        "riley-example" | "riley-renamed" => 583,
        "riley-third" => 8,
        "riley-fourth" => 9,
        _ => 7,
    };
    let name = if id == 583 { NAMES.1 } else { "Someone" };
    Ok(json!({ "id": id, "login": who, "name": name }).to_string())
}

async fn repository(
    State(shared): State<Shared>,
    Path((owner, name)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, StatusCode> {
    let mut known = shared.lock();
    let who = may_ask(&known, &headers)?;
    let name = format!("{owner}/{name}");
    known.looked.push(name.clone());
    if known.limited.contains(&who) {
        return Ok((StatusCode::FORBIDDEN, [("x-ratelimit-remaining", "0")]).into_response());
    }
    let rights = known.rights.get(&(who, name.clone()));
    // GitHub never says that there is one which someone may not see.
    let push = rights.copied().unwrap_or(Some(true));
    let push = push.filter(|_| known.repositories.contains(&name));
    let push = push.ok_or(StatusCode::NOT_FOUND)?;
    let private = !known.public.contains(&name);
    let permissions = json!({ "admin": false, "push": push, "pull": true });
    let usual = known.usual_branches.get(&name).map_or("main", |name| name);
    let about = json!({
        "full_name": name, "private": private, "permissions": permissions, "default_branch": usual
    });
    Ok(Json(about).into_response())
}

/// Everything that an account reaches, a page at a time.
async fn all_repositories(
    State(shared): State<Shared>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Result<Response, StatusCode> {
    let mut waits = {
        let mut known = shared.lock();
        known.listed += 1;
        known.lists_wait.subscribe()
    };
    waits.wait_for(|waits| !waits).await.unwrap();
    let known = shared.lock();
    let who = may_ask(&known, &headers)?;
    if known.limited.contains(&who) {
        return Ok((StatusCode::FORBIDDEN, [("x-ratelimit-remaining", "0")]).into_response());
    }
    let reaches = |name: &&String| {
        let rights = known.rights.get(&(who.clone(), (*name).clone()));
        rights != Some(&None)
    };
    let all: Vec<_> = known.repositories.iter().filter(reaches).collect();
    let about = |(number, name): (usize, &&String)| {
        // The newest first.
        let at = OffsetDateTime::from_unix_timestamp(1_790_000_000 - number as i64 * 60).unwrap();
        json!({
            "full_name": name, "private": !known.public.contains(*name), "default_branch": "main",
            "pushed_at": at.format(&Rfc3339).unwrap()
        })
    };
    let all: Vec<_> = all.iter().enumerate().map(about).collect();
    let (mut headers, page) = page_of("user/repos", all, &query);
    if !known.refusing.is_empty() {
        let ids: Vec<_> = known
            .refusing
            .iter()
            .map(|(id, _)| id.to_string())
            .collect();
        let said = format!("partial-results; organizations={}", ids.join(","));
        headers.insert("x-github-sso", said.parse().unwrap());
    }
    Ok((headers, page).into_response())
}

/// One page of a list, and where the others are.
fn page_of(
    path: &str,
    all: Vec<Value>,
    query: &HashMap<String, String>,
) -> (HeaderMap, Json<Vec<Value>>) {
    let number = |name: &str| query[name].parse::<usize>().unwrap();
    let (page, size) = (number("page"), number("per_page"));
    assert!(size <= 100, "GitHub gives no more at once");
    let last = all.len().div_ceil(size);
    let at = |page: usize| format!("<https://{API}/{path}?per_page={size}&page={page}>");
    let mut links = HeaderMap::new();
    if page < last {
        let link = format!("{}; rel=\"next\", {}; rel=\"last\"", at(page + 1), at(last));
        links.insert("link", link.parse().unwrap());
    }
    let some = all.into_iter().skip((page - 1) * size).take(size);
    (links, Json(some.collect()))
}

async fn organizations(
    State(shared): State<Shared>,
    headers: HeaderMap,
) -> Result<Json<Vec<Value>>, StatusCode> {
    let known = shared.lock();
    may_ask(&known, &headers)?;
    let other = json!({ "id": 1, "login": "lets-everyone-in" });
    let named = known.refusing.iter();
    let named = named.filter_map(|(id, name)| Some(json!({ "id": id, "login": name.as_ref()? })));
    Ok(Json([other].into_iter().chain(named).collect()))
}

async fn branches(
    State(shared): State<Shared>,
    Path((owner, name)): Path<(String, String)>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Result<Response, StatusCode> {
    let known = shared.lock();
    let who = may_ask(&known, &headers)?;
    let name = format!("{owner}/{name}");
    let hidden = known.rights.get(&(who, name.clone())) == Some(&None);
    if hidden || !known.repositories.contains(&name) {
        return Err(StatusCode::NOT_FOUND);
    }
    let more = known.branches.get(&name).into_iter().flatten();
    let all = std::iter::once("main").chain(more.map(String::as_str));
    let all = all.map(|name| json!({ "name": name, "protected": false }));
    let path = format!("repos/{name}/branches");
    Ok(page_of(&path, all.collect(), &query).into_response())
}

type Refused = (StatusCode, Json<Value>);

/// `gh` sends its login in another way than our server, and shows why it is refused.
fn may_use_gh(known: &Known, headers: &HeaderMap) -> Result<(), Refused> {
    let refused = Json(json!({ "message": "Bad credentials" }));
    let given = headers.get("authorization");
    let given = given.and_then(|one| one.to_str().ok()?.strip_prefix("token "));
    let mut logins = known.logins.iter();
    let fits = |one: &Login| one.works && one.only.is_none() && Some(&*one.access) == given;
    logins
        .any(fits)
        .then_some(())
        .ok_or((StatusCode::UNAUTHORIZED, refused))
}

async fn user_for_gh(
    State(shared): State<Shared>,
    headers: HeaderMap,
) -> Result<Json<Value>, Refused> {
    may_use_gh(&shared.lock(), &headers)?;
    Ok(Json(json!({ "id": 583, "login": "riley-example" })))
}

/// The three questions of `gh pr create`.
async fn graphql(
    State(shared): State<Shared>,
    headers: HeaderMap,
    Json(ask): Json<Value>,
) -> Result<Json<Value>, Refused> {
    let mut known = shared.lock();
    may_use_gh(&known, &headers)?;
    let (query, given) = (ask["query"].as_str().unwrap(), &ask["variables"]);
    let text = |value: &Value| value.as_str().unwrap().to_owned();
    let main = json!({ "name": "main" });
    let data = if query.contains("query RepositoryInfo") {
        let (owner, name) = (text(&given["owner"]), text(&given["name"]));
        let id = format!("{owner}/{name}");
        assert!(known.repositories.contains(&id), "{id}");
        json!({ "repository": {
            "id": id, "name": name, "owner": { "login": owner }, "viewerPermission": "WRITE",
            "defaultBranchRef": main, "parent": null
        } })
    } else if query.contains("query PullRequestForBranch") {
        json!({ "repository": { "pullRequests": { "nodes": [] }, "defaultBranchRef": main } })
    } else {
        assert!(query.contains("mutation PullRequestCreate"), "{query}");
        let input = &given["input"];
        let one = (text(&input["headRefName"]), text(&input["title"]));
        known.pull_requests.push(one);
        let number = known.pull_requests.len();
        let url = format!(
            "https://{NAME}/{}/pull/{number}",
            text(&input["repositoryId"])
        );
        json!({ "createPullRequest": { "pullRequest": { "id": "PR_1", "url": url } } })
    };
    Ok(Json(json!({ "data": data })))
}

async fn installations(
    State(shared): State<Shared>,
    headers: HeaderMap,
) -> Result<String, StatusCode> {
    let known = shared.lock();
    may_ask(&known, &headers)?;
    let one = json!({
        "id": 7, "account": { "login": "riley-example" }, "repository_selection": "selected",
        "permissions": { "contents": "write" }, "suspended_at": null
    });
    let all = if known.repositories.is_empty() {
        vec![]
    } else {
        vec![one]
    };
    Ok(json!({ "total_count": all.len(), "installations": all }).to_string())
}

async fn repositories(
    State(shared): State<Shared>,
    headers: HeaderMap,
) -> Result<String, StatusCode> {
    let known = shared.lock();
    may_ask(&known, &headers)?;
    let all = known.repositories.iter();
    let all: Vec<_> = all
        .map(|name| json!({ "full_name": name, "private": true }))
        .collect();
    Ok(json!({ "total_count": all.len(), "repositories": all }).to_string())
}
