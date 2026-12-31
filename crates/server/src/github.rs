//! Speaks to GitHub about people's own connections, with the login that belongs to each.
//!
//! Older ones have a GitHub App of their own, which belongs to that person. Those also get their
//! logins here. For all others, [`crate::gh`] does that.

pub mod bot;

use std::{fmt::Write, time::Duration};

use axum::body::Bytes;
use futures_util::{StreamExt, TryStreamExt, stream};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

use base64::{Engine, prelude::BASE64_URL_SAFE_NO_PAD};
use reqwest::{
    Client, Method, RequestBuilder, Response, StatusCode,
    header::{HeaderMap, LINK, LOCATION},
    redirect,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use url::Url;

use crate::{
    git::{Found, Rights},
    providers::public_tls,
    token::Token,
    vault::Secret,
};

/// The only place where `git` and `gh` may send a login.
pub const HOST: &str = "github.com";
/// What `git` sends along with it. GitHub ignores it, and people see it in some messages.
pub const USERNAME: &str = "x-access-token";
/// Where people can read what our app is.
const PROJECT: &str = "https://github.com/briandilley/oc-swarm";

const TIMEOUT: Duration = Duration::from_secs(15);
const LONGEST_ANSWER: usize = 16 * 1024 * 1024;
const PAGE: usize = 100;
/// In each account.
const MOST_PAGES: usize = 3;
const MOST_ACCOUNTS: usize = 20;
/// Whoever clones has a limit of their own, which is as long.
const LONGEST_READ: Duration = Duration::from_secs(10 * 60);
/// Of everything that an account reaches. Several hundred repositories are normal.
const MOST_PAGES_OF_ALL: usize = 20;
/// Of a repository's branches. Others can still be typed.
const MOST_PAGES_OF_BRANCHES: usize = 5;
/// GitHub asks programs not to send many requests at once.
const PAGES_AT_ONCE: usize = 5;

pub struct GitHub {
    client: Client,
    web: Url,
    api: Url,
}

/// A person's own app, as GitHub made it. It also has a private key, which we never read,
/// because it could reach the repositories without its owner.
#[derive(Deserialize)]
pub struct App {
    pub slug: String,
    pub client_id: String,
    pub client_secret: Secret,
}

/// What an app's owner uses it with.
pub struct Credentials {
    pub id: String,
    pub secret: Secret,
}

pub struct Login {
    pub access: Secret,
    pub ends_at: OffsetDateTime,
    /// What gets the next one. For `gh`, this is its whole file.
    pub renewal: Secret,
}

#[derive(Deserialize)]
pub struct Account {
    /// Stays the same if the name changes.
    pub id: i64,
    pub login: String,
    name: Option<String>,
}

impl Account {
    pub fn author_name(&self) -> &str {
        let name = self.name.as_deref().map(str::trim);
        name.filter(|name| !name.is_empty()).unwrap_or(&self.login)
    }

    /// GitHub knows whose it is, and nobody can write to it.
    pub fn private_email(&self) -> String {
        format!("{}+{}@users.noreply.github.com", self.id, self.login)
    }
}

/// What Git asks for when it clones. The version is the one that it wants to speak.
pub enum Reading {
    /// Which branches there are.
    List { version: Option<&'static str> },
    Files {
        version: Option<&'static str>,
        /// Whether `ask` is compressed.
        packed: bool,
        ask: Bytes,
    },
}

/// What a login reaches, as GitHub says.
#[derive(Default, Serialize)]
pub struct Reach {
    accounts: Vec<Installed>,
    pub repositories: Vec<Repository>,
    /// How many more there are.
    pub more: usize,
    #[serde(skip)]
    pub refusing: Refusing,
}

/// Organizations that want people to sign in there first. GitHub leaves out what they have.
#[derive(Clone, Default, Serialize)]
pub struct Refusing {
    pub names: Vec<String>,
    /// GitHub only gives their numbers, and doesn't always say what they are called.
    pub unnamed: usize,
}

#[derive(Serialize)]
struct Installed {
    name: String,
    /// Whether it reaches every repository there, also later ones.
    all: bool,
    /// Whether the app may change files in `.github/workflows`.
    workflows: bool,
}

#[derive(Serialize)]
pub struct Repository {
    pub name: String,
    pub address: String,
    pub private: bool,
    /// The branch that people get if they name none.
    #[serde(skip)]
    pub branch: Option<String>,
    #[serde(skip)]
    pub changed_at: Option<OffsetDateTime>,
}

/// The same in GitHub's words.
#[derive(Deserialize)]
struct Listed {
    full_name: String,
    private: bool,
    default_branch: Option<String>,
    pushed_at: Option<String>,
}

impl From<Listed> for Repository {
    fn from(one: Listed) -> Self {
        let changed_at = one.pushed_at.as_deref();
        Self {
            address: format!("https://{HOST}/{}", one.full_name),
            name: one.full_name,
            private: one.private,
            branch: one.default_branch,
            changed_at: changed_at.and_then(|at| OffsetDateTime::parse(at, &Rfc3339).ok()),
        }
    }
}

/// All pages of a list at GitHub, or as many as we want.
struct Pages<T> {
    all: Vec<T>,
    /// How many pages there are after these.
    left_out: usize,
    /// Of the first one.
    headers: HeaderMap,
}

pub enum Failure {
    /// GitHub knows no such login, app or code, or doesn't accept it any more.
    Refused,
    /// It didn't answer, or had some problem of its own. Whatever was asked may still have
    /// happened.
    Unclear,
}

type Answer<T> = Result<T, Failure>;

impl GitHub {
    pub fn new() -> anyhow::Result<Self> {
        let (web, api) = match stand_in() {
            Some(address) => (Url::parse(&address)?, Url::parse(&address)?.join("api/")?),
            None => (
                Url::parse(&format!("https://{HOST}/"))?,
                Url::parse("https://api.github.com/")?,
            ),
        };
        let client = Client::builder()
            .tls_backend_preconfigured(public_tls()?)
            .https_only(web.scheme() == "https")
            .no_proxy()
            // Nobody else may get what these requests have in them.
            .redirect(redirect::Policy::none())
            .user_agent("OpenCode-Swarm")
            .timeout(TIMEOUT)
            .build()?;
        Ok(Self { client, web, api })
    }

    /// Where our pages may send a form.
    pub fn origin(&self) -> String {
        self.web.origin().ascii_serialization()
    }

    /// The form that makes a new app, and where it goes. `server` is ours.
    pub fn new_app(&self, server: &Url, state: &Token, workflows: bool) -> anyhow::Result<Form> {
        let mut number = [0; 3];
        getrandom::fill(&mut number)?;
        let mut name = "OpenCode Swarm ".to_owned();
        for byte in number {
            write!(name, "{byte:02x}")?;
        }
        let mut permissions = json!({
            "metadata": "read", "contents": "write", "pull_requests": "write"
        });
        if workflows {
            permissions["workflows"] = "write".into();
        }
        let manifest = json!({
            "name": name,
            "description": "Lets one person's own OpenCode Swarm work with the repositories \
                            they choose.",
            "url": PROJECT,
            "redirect_url": server.join("git/created")?.as_str(),
            "callback_urls": [server.join("git/allowed")?.as_str()],
            "setup_url": server.join("git/installed")?.as_str(),
            // Otherwise it couldn't reach the repositories of an organization.
            "public": true,
            "default_permissions": permissions,
        });
        let mut address = self.web.join("settings/apps/new")?;
        address
            .query_pairs_mut()
            .append_pair("state", state.reveal());
        Ok(Form {
            address: address.into(),
            manifest: manifest.to_string(),
        })
    }

    /// Where the person allows their app to act for them, and then comes `back`. Only whoever has the
    /// verifier can use what comes with them.
    pub fn allow(
        &self,
        back: &Url,
        client_id: &str,
        state: &Token,
        verifier: &Token,
    ) -> anyhow::Result<Url> {
        let mut address = self.web.join("login/oauth/authorize")?;
        let challenge = BASE64_URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.reveal()));
        address
            .query_pairs_mut()
            .append_pair("client_id", client_id)
            .append_pair("redirect_uri", back.as_str())
            .append_pair("state", state.reveal())
            .append_pair("code_challenge", &challenge)
            .append_pair("code_challenge_method", "S256");
        Ok(address)
    }

    /// Where the person chooses the repositories.
    pub fn choose(&self, app: &str) -> anyhow::Result<Url> {
        Ok(self.web.join(&format!("apps/{app}/installations/new"))?)
    }

    /// Where the person can delete the app, which only they can.
    pub fn delete(&self, app: &str) -> anyhow::Result<Url> {
        Ok(self.web.join(&format!("settings/apps/{app}/advanced"))?)
    }

    pub async fn created(&self, code: &str) -> Answer<App> {
        // It becomes a part of the address.
        if code.is_empty() || !code.bytes().all(|one| one.is_ascii_alphanumeric()) {
            return Err(Failure::Refused);
        }
        let path = format!("app-manifests/{code}/conversions");
        let app: App = read(self.api(Method::POST, &path)?).await?;
        // So does this one.
        let is_plain = |one: u8| one.is_ascii_alphanumeric() || b"-_.".contains(&one);
        if app.slug.is_empty() || !app.slug.bytes().all(is_plain) {
            return Err(Failure::Unclear);
        }
        Ok(app)
    }

    pub async fn sign_in(
        &self,
        back: &Url,
        app: &Credentials,
        code: &str,
        verifier: &Token,
    ) -> Answer<Login> {
        // Without one, the person didn't allow it.
        if code.is_empty() {
            return Err(Failure::Refused);
        }
        self.login(json!({
            "client_id": app.id,
            "client_secret": app.secret.reveal(),
            "code": code,
            "redirect_uri": back.as_str(),
            "code_verifier": verifier.reveal(),
        }))
        .await
    }

    /// Gets a new login, which ends the current one. Works once with each `renewal`.
    pub async fn renew(&self, app: &Credentials, renewal: &Secret) -> Answer<Login> {
        self.login(json!({
            "client_id": app.id,
            "client_secret": app.secret.reveal(),
            "grant_type": "refresh_token",
            "refresh_token": renewal.reveal(),
        }))
        .await
    }

    async fn login(&self, ask: Value) -> Answer<Login> {
        #[derive(Deserialize)]
        struct Given {
            access_token: Secret,
            /// In seconds.
            expires_in: i64,
            refresh_token: Secret,
        }
        let address = self.web.join("login/oauth/access_token");
        let address = address.map_err(|_| Failure::Unclear)?;
        let request = self.client.post(address).body(ask.to_string());
        let request = request
            .header("accept", "application/json")
            .header("content-type", "application/json");
        // It also says no with a status that means yes.
        let answer: Value = read(request).await?;
        if let Some(error) = answer["error"].as_str() {
            let known: String = error.chars().filter(char::is_ascii).take(60).collect();
            tracing::info!(error = known, "GitHub refused a login");
            return Err(Failure::Refused);
        }
        let given: Given = serde_json::from_value(answer).map_err(|_| {
            tracing::warn!("GitHub gave a login in a form that isn't known, or one without an end");
            Failure::Unclear
        })?;
        Ok(Login {
            access: given.access_token,
            ends_at: OffsetDateTime::now_utc() + time::Duration::seconds(given.expires_in),
            renewal: given.refresh_token,
        })
    }

    /// Makes another login that can only read one repository. It ends by itself after 8 hours,
    /// whatever happens to `access`. Refused if that doesn't reach the repository.
    pub async fn narrow(
        &self,
        app: &Credentials,
        access: &Secret,
        owner: &str,
        repository: &str,
    ) -> Answer<Secret> {
        #[derive(Deserialize)]
        struct Narrowed {
            token: Secret,
        }
        let ask = json!({
            "access_token": access.reveal(),
            "target": owner,
            "repositories": [repository],
            "permissions": { "contents": "read", "metadata": "read" },
        });
        let request = self.for_app(Method::POST, app, "token/scoped", &ask)?;
        let mut answer = request.send().await.map_err(unclear)?;
        // For an account or a repository that it doesn't reach.
        if answer.status() == StatusCode::FORBIDDEN && !is_limited(&answer) {
            return Err(Failure::Refused);
        }
        let narrowed: Narrowed = parse(&body(&mut answer).await?)?;
        Ok(narrowed.token)
    }

    /// Ends only this login. Refused if it has ended already.
    pub async fn end_one(&self, app: &Credentials, access: &Secret) -> Answer<()> {
        let ask = json!({ "access_token": access.reveal() });
        send(self.for_app(Method::DELETE, app, "token", &ask)?)
            .await
            .map(drop)
    }

    /// Ends a login, along with every other one that the app has for this person.
    pub async fn end(&self, app: &Credentials, access: &Secret) -> Answer<()> {
        let ask = json!({ "access_token": access.reveal() });
        send(self.for_app(Method::DELETE, app, "grant", &ask)?)
            .await
            .map(drop)
    }

    fn for_app(
        &self,
        method: Method,
        app: &Credentials,
        what: &str,
        ask: &Value,
    ) -> Answer<RequestBuilder> {
        let request = self.api(method, &format!("applications/{}/{what}", app.id))?;
        Ok(request
            .basic_auth(&app.id, Some(app.secret.reveal()))
            .header("content-type", "application/json")
            .body(ask.to_string()))
    }

    pub async fn account(&self, access: &Secret) -> Answer<Account> {
        read(self.api(Method::GET, "user")?.bearer_auth(access.reveal())).await
    }

    /// What the owner of a login may do with a repository, such as `alex/shop`.
    pub async fn look(&self, access: &Secret, name: &str) -> Answer<Found> {
        #[derive(Deserialize)]
        struct Answered {
            full_name: String,
            private: bool,
            default_branch: Option<String>,
            #[serde(default)]
            permissions: Permissions,
        }
        #[derive(Default, Deserialize)]
        struct Permissions {
            #[serde(default)]
            push: bool,
        }
        let nothing = Found {
            rights: Rights::None,
            private: false,
            name: name.into(),
            branch: None,
        };
        let mut address = self.api.join(&format!("repos/{name}"));
        // Once, because GitHub leads to the new name of one that was renamed.
        for _ in 0..2 {
            let at = address.map_err(|_| Failure::Unclear)?;
            let request = self.api(Method::GET, at.as_str())?;
            let answer = request.bearer_auth(access.reveal()).send().await;
            let mut answer = answer.map_err(unclear)?;
            if answer.status().is_redirection() {
                let to = answer.headers().get(LOCATION);
                let to = to.and_then(|to| at.join(to.to_str().ok()?).ok());
                // The login is only for GitHub.
                let to = to.filter(|to| to.origin() == self.api.origin());
                address = Ok(to.ok_or(Failure::Unclear)?);
                continue;
            }
            if is_limited(&answer) {
                return Err(Failure::Unclear);
            }
            // Such as an organization that wants people to sign in there first.
            if answer.status() == StatusCode::FORBIDDEN {
                return Ok(nothing);
            }
            let found: Answered = match body(&mut answer).await {
                Ok(body) => parse(&body)?,
                Err(Failure::Refused) => return Ok(nothing),
                Err(failure) => return Err(failure),
            };
            return Ok(Found {
                rights: match found.private {
                    _ if found.permissions.push => Rights::Push,
                    true => Rights::Read,
                    false => Rights::Public,
                },
                private: found.private,
                name: found.full_name,
                branch: found.default_branch,
            });
        }
        Err(Failure::Unclear)
    }

    /// Reads a part of a repository like Git, with the whole login. Its answer can be large, and comes in parts.
    pub async fn read(&self, access: &Secret, name: &str, what: Reading) -> Answer<Response> {
        let (method, path, kind) = match what {
            Reading::List { .. } => (
                Method::GET,
                "info/refs?service=git-upload-pack",
                "advertisement",
            ),
            Reading::Files { .. } => (Method::POST, "git-upload-pack", "result"),
        };
        let address = self.web.join(&format!("{name}.git/{path}"));
        let kind = format!("application/x-git-upload-pack-{kind}");
        let mut request = self
            .client
            .request(method, address.map_err(|_| Failure::Unclear)?)
            .timeout(LONGEST_READ)
            .basic_auth(USERNAME, Some(access.reveal()))
            // GitHub answers with a page if it takes this for a browser.
            .header("user-agent", "git/2.0 (OpenCode-Swarm)")
            .header("accept", &kind);
        let version = match &what {
            Reading::List { version } | Reading::Files { version, .. } => *version,
        };
        if let Some(version) = version {
            request = request.header("git-protocol", version);
        }
        if let Reading::Files { packed, ask, .. } = what {
            request = request
                .header("content-type", "application/x-git-upload-pack-request")
                .body(ask);
            if packed {
                request = request.header("content-encoding", "gzip");
            }
        }
        let answer = request.send().await.map_err(unclear)?;
        let is_kind = answer.headers().get("content-type");
        match answer.status() {
            StatusCode::OK if is_kind.is_some_and(|one| *one == *kind) => Ok(answer),
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN | StatusCode::NOT_FOUND => {
                Err(Failure::Refused)
            }
            status => {
                tracing::warn!(%status, "GitHub doesn't give a repository");
                Err(Failure::Unclear)
            }
        }
    }

    /// Reads a list with the login. One page after the other, several hundred would take seconds.
    async fn pages<T: DeserializeOwned>(
        &self,
        access: &Secret,
        path: &str,
        most: usize,
    ) -> Answer<Pages<T>> {
        let page = async |number: usize| {
            let and = if path.contains('?') { '&' } else { '?' };
            let path = format!("{path}{and}per_page={PAGE}&page={number}");
            let request = self.api(Method::GET, &path)?.bearer_auth(access.reveal());
            let mut answer = request.send().await.map_err(unclear)?;
            let headers = answer.headers().clone();
            Ok((parse::<Vec<T>>(&body(&mut answer).await?)?, headers))
        };
        let (mut all, headers) = page(1).await?;
        let last = last_page(&headers).unwrap_or(1);
        let wanted = last.min(most);
        let rest = stream::iter(2..=wanted).map(async |number| Ok(page(number).await?.0));
        let rest: Vec<Vec<T>> = rest.buffered(PAGES_AT_ONCE).try_collect().await?;
        all.extend(rest.into_iter().flatten());
        Ok(Pages {
            all,
            left_out: last - wanted,
            headers,
        })
    }

    /// What the login of an account reaches, which is all that the account does. The newest changes
    /// come first.
    pub async fn reach_all(&self, access: &Secret) -> Answer<Reach> {
        let path = "user/repos?sort=pushed";
        let found: Pages<Listed> = self.pages(access, path, MOST_PAGES_OF_ALL).await?;
        let mut reach = Reach {
            more: found.left_out * PAGE,
            refusing: self.refusing(access, &found.headers).await,
            ..Reach::default()
        };
        for one in found.all {
            let owner = one.full_name.split('/').next().unwrap_or_default();
            if !reach.accounts.iter().any(|known| known.name == owner) {
                reach.accounts.push(Installed {
                    name: owner.into(),
                    all: true,
                    workflows: true,
                });
            }
            reach.repositories.push(one.into());
        }
        Ok(reach)
    }

    /// Which organizations GitHub left out of a list, as its header says.
    async fn refusing(&self, access: &Secret, headers: &HeaderMap) -> Refusing {
        #[derive(Deserialize)]
        struct Organization {
            id: u64,
            login: String,
        }
        let ids = left_out(headers);
        if ids.is_empty() {
            return Refusing::default();
        }
        // Without an answer, people still hear that something is missing.
        let known = self.pages(access, "user/orgs", 1).await;
        let known: Vec<Organization> = known.map(|known| known.all).unwrap_or_default();
        let known = known.into_iter().filter(|one| ids.contains(&one.id));
        let names: Vec<_> = known.map(|one| one.login).collect();
        Refusing {
            unnamed: ids.len().saturating_sub(names.len()),
            names,
        }
    }

    /// The names of a repository's branches, and whether there are more.
    pub async fn branches(&self, access: &Secret, name: &str) -> Answer<(Vec<String>, bool)> {
        #[derive(Deserialize)]
        struct Branch {
            name: String,
        }
        let path = format!("repos/{name}/branches");
        let found: Pages<Branch> = self.pages(access, &path, MOST_PAGES_OF_BRANCHES).await?;
        let names = found.all.into_iter().map(|one| one.name).collect();
        Ok((names, found.left_out > 0))
    }

    /// What the app of an older connection reaches.
    pub async fn reach(&self, access: &Secret) -> Answer<Reach> {
        #[derive(Deserialize)]
        struct Installations {
            installations: Vec<Installation>,
        }
        #[derive(Deserialize)]
        struct Installation {
            id: u64,
            account: Option<Named>,
            repository_selection: String,
            #[serde(default)]
            permissions: Value,
            suspended_at: Option<String>,
        }
        #[derive(Deserialize)]
        struct Named {
            login: String,
        }
        #[derive(Deserialize)]
        struct Repositories {
            total_count: usize,
            repositories: Vec<Listed>,
        }
        let get = |path: String| {
            let request = self.api(Method::GET, &path);
            request.map(|request| request.bearer_auth(access.reveal()))
        };
        let all: Installations = read(get(format!("user/installations?per_page={PAGE}"))?).await?;
        let mut reach = Reach::default();
        let works = |one: &Installation| one.suspended_at.is_none();
        for one in all
            .installations
            .into_iter()
            .filter(works)
            .take(MOST_ACCOUNTS)
        {
            let mut count = 0;
            for page in 1..=MOST_PAGES {
                let path = format!(
                    "user/installations/{}/repositories?per_page={PAGE}&page={page}",
                    one.id
                );
                let found: Repositories = read(get(path)?).await?;
                let last = found.repositories.len() < PAGE;
                count += found.repositories.len();
                reach
                    .repositories
                    .extend(found.repositories.into_iter().map(Repository::from));
                if last || page == MOST_PAGES {
                    reach.more += found.total_count.saturating_sub(count);
                    break;
                }
            }
            reach.accounts.push(Installed {
                name: one.account.map(|one| one.login).unwrap_or_default(),
                all: one.repository_selection == "all",
                workflows: one.permissions["workflows"] == "write",
            });
        }
        reach
            .repositories
            .sort_by_key(|one| one.name.to_lowercase());
        Ok(reach)
    }

    fn api(&self, method: Method, path: &str) -> Answer<RequestBuilder> {
        let address = self.api.join(path).map_err(|_| Failure::Unclear)?;
        let request = self.client.request(method, address);
        Ok(request
            .header("accept", "application/vnd.github+json")
            .header("x-github-api-version", "2022-11-28"))
    }
}

/// What a page needs to send someone to GitHub.
#[derive(Serialize)]
pub struct Form {
    address: String,
    manifest: String,
}

/// Tests have their own GitHub.
#[cfg(debug_assertions)]
fn stand_in() -> Option<String> {
    std::env::var("SWARM_TEST_GITHUB").ok()
}

#[cfg(not(debug_assertions))]
fn stand_in() -> Option<String> {
    None
}

/// Whether someone has asked too much, which says nothing about what they may do.
fn is_limited(answer: &Response) -> bool {
    let headers = answer.headers();
    let is_out = headers
        .get("x-ratelimit-remaining")
        .is_some_and(|left| left == "0");
    let refused = [StatusCode::FORBIDDEN, StatusCode::TOO_MANY_REQUESTS].contains(&answer.status());
    refused && (is_out || headers.contains_key("retry-after"))
}

/// How many pages there are, from a header such as `<https://…?page=2>; rel="next", <https://…?page=7>;
/// rel="last"`. The last one has no such part.
fn last_page(headers: &HeaderMap) -> Option<usize> {
    let links = headers.get(LINK)?.to_str().ok()?;
    let last = links.split(',').find(|one| one.contains("rel=\"last\""))?;
    let address = last.trim().strip_prefix('<')?.split('>').next()?;
    let address = Url::parse(address).ok()?;
    let (_, page) = address.query_pairs().find(|(name, _)| name == "page")?;
    page.parse().ok()
}

/// The numbers in a header such as `partial-results; organizations=21955855,20582480`.
fn left_out(headers: &HeaderMap) -> Vec<u64> {
    let said = headers
        .get("x-github-sso")
        .and_then(|one| one.to_str().ok());
    let all = said.and_then(|said| said.split("organizations=").nth(1));
    let all = all.unwrap_or_default().split(',');
    all.filter_map(|id| id.trim().parse().ok()).collect()
}

fn unclear(error: reqwest::Error) -> Failure {
    // Without the address, because that of a new app has a secret code in it.
    tracing::warn!(error = %error.without_url(), "GitHub isn't answering");
    Failure::Unclear
}

async fn send(request: RequestBuilder) -> Answer<Vec<u8>> {
    body(&mut request.send().await.map_err(unclear)?).await
}

async fn body(answer: &mut Response) -> Answer<Vec<u8>> {
    match answer.status() {
        status if status.is_success() => {}
        // What it doesn't accept, or doesn't know.
        StatusCode::UNAUTHORIZED | StatusCode::NOT_FOUND | StatusCode::UNPROCESSABLE_ENTITY => {
            return Err(Failure::Refused);
        }
        status => {
            tracing::warn!(%status, "GitHub has a problem");
            return Err(Failure::Unclear);
        }
    }
    let mut body = Vec::new();
    while let Some(part) = answer.chunk().await.map_err(unclear)? {
        body.extend(part);
        if body.len() > LONGEST_ANSWER {
            return Err(Failure::Unclear);
        }
    }
    Ok(body)
}

async fn read<T: DeserializeOwned>(request: RequestBuilder) -> Answer<T> {
    parse(&send(request).await?)
}

fn parse<T: DeserializeOwned>(body: &[u8]) -> Answer<T> {
    // An error of the parser could quote a secret.
    serde_json::from_slice(body).map_err(|_| Failure::Unclear)
}
