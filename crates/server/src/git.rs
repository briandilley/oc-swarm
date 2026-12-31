//! People's own connections to Git hosts, and which of their sandboxes may use them. `git` and
//! `gh` there ask for a login each time, through their host's worker. Only the owner may learn
//! that a connection exists, so nothing here goes to the audit log.
//!
//! A login works for a few hours, wherever someone may have copied it. So once a sandbox that
//! got it may not have it any more, the server gets the next one, which ends it early.
//!
//! People connect an account with a short code, and `gh` beside the server gets its logins. Those who
//! connected before that have an app of their own at GitHub, which goes on until they connect again.

mod choosing;
mod cloning;
mod connecting;
mod listing;

use std::{
    borrow::Cow,
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use sqlx::{PgConnection, PgPool};
use swarm_protocol::{
    streams::{self, Stream},
    v1::{self, LoginRequest},
};
use time::OffsetDateTime;
use tokio::{
    sync::OwnedMutexGuard,
    time::{Instant, sleep, timeout},
};
use url::Url;
use uuid::Uuid;

pub use choosing::{Choices, Found, Rights};
pub use cloning::{Waiting, Way};
pub use connecting::Now;
pub use listing::{Branches, Checked, List};

use connecting::Connecting;

use crate::{
    gh::{self, Held, Keeper},
    github::{self, Credentials, Failure, Form, GitHub, Login, Reach},
    hosts::Hosts,
    identity::SignedIn,
    people::lock_owner,
    sandboxes::Denied,
    token::Token,
    vault::{Secret, Vault},
};

const GITHUB: &str = "github";
/// Where GitHub sends people back to.
const ALLOWED: &str = "git/allowed";
/// Of a login that a sandbox gets. A long `git push` has to finish with it.
const LEAST_LEFT: time::Duration = time::Duration::minutes(30);
/// If there is no new one, the old one still works for whatever takes less.
const LEAST_WITHOUT_ANSWER: time::Duration = time::Duration::minutes(1);
const ASK_TIMEOUT: Duration = Duration::from_secs(10);
/// How soon a login ends after its sandbox lost it in some way that nobody announced.
const LOOK_EVERY: Duration = Duration::from_secs(5);
/// While the Git host isn't answering.
const TRY_AGAIN_AFTER: Duration = Duration::from_secs(60);
/// How often the server tries to save a new login, once a second. Losing it would mean that its
/// owner has to sign in again.
const SAVE_TRIES: u32 = 30;
const LONGEST_AUTHOR: usize = 200;

const SIGN_IN_AGAIN: &str = "You have to sign in to GitHub again. Open \"Git connections\" on the \
    page of your OpenCode Swarm server.";
const NOT_ANSWERING: &str = "GitHub didn't give the server a new login. Try again shortly.";
const BROKEN: &str = "The server can't do that right now. Try again shortly.";

#[derive(Clone)]
pub struct GitConnections(Arc<Inner>);

struct Inner {
    pool: PgPool,
    vault: Arc<Vault>,
    hosts: Hosts,
    github: GitHub,
    keeper: Keeper,
    /// Who is at GitHub with a code, or was. One for each person.
    connecting: Mutex<HashMap<Uuid, Connecting>>,
    known: Mutex<choosing::Known>,
    lists: listing::Lists,
    /// For clones that go through the server.
    places: cloning::Places,
    /// Where people may open this server, the main address first.
    addresses: Vec<Url>,
    /// Whoever uses or changes the login of a connection takes a turn. Each of them can get a
    /// new one, which ends the one before.
    turns: Mutex<HashMap<Uuid, Arc<tokio::sync::Mutex<()>>>>,
    /// What the server clones right now in sandboxes that have no connection, by the secret
    /// that this one attempt has.
    cloning: Mutex<HashMap<String, Cloning>>,
}

#[derive(Clone)]
struct Cloning {
    /// Of the login that only this attempt gets.
    id: Uuid,
    sandbox: Uuid,
    connection: Uuid,
    /// Whose it is at GitHub, and what it is called there.
    repository: (String, String),
    /// Only if the server passes it on. Then no program in the sandbox gets a login for it.
    passing: Option<Arc<cloning::Passing>>,
}

/// A connection as its owner sees it.
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Connection {
    #[serde(flatten)]
    saved: Saved,
    sandboxes: Vec<Choice>,
    /// Where they choose its repositories, and where they delete its app. Only if it has one.
    choose_at: Option<String>,
    delete_at: Option<String>,
}

/// Where its logins come from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, sqlx::Type)]
#[serde(rename_all = "camelCase")]
#[sqlx(type_name = "text", rename_all = "lowercase")]
enum Kind {
    /// An app of its owner at GitHub. Nobody can add these any more once the page doesn't offer it.
    App,
    /// GitHub's own program.
    Gh,
}

#[derive(sqlx::FromRow, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct Saved {
    id: Uuid,
    provider: String,
    kind: Kind,
    name: String,
    #[serde(skip)]
    app: Option<String>,
    /// Missing until they have signed in once.
    account: Option<String>,
    signed_in: bool,
    /// Whether they said that this account is theirs. No sandbox gets it before.
    confirmed: bool,
    /// Whether it is the one to take if nothing says which.
    usual: bool,
    personal: bool,
    author_name: String,
    author_email: String,
    #[serde(with = "time::serde::rfc3339")]
    created_at: OffsetDateTime,
}

/// Whether one of the owner's sandboxes has a connection.
#[derive(sqlx::FromRow, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct Choice {
    id: Uuid,
    name: String,
    machine_name: String,
    personal: bool,
    /// Of the only session that works there, if that isn't a personal one.
    title: Option<String>,
    allowed: bool,
}

/// What to change about a connection.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Change {
    /// Only yes. Whoever sees another account than theirs disconnects it.
    #[serde(default)]
    confirmed: bool,
    #[serde(default)]
    usual: bool,
    personal: Option<bool>,
    author: Option<Author>,
    /// Only if nobody has said yet whose it is. Devices can't change anything after that.
    #[serde(skip)]
    only_first: bool,
}

impl Change {
    /// The account is theirs, and maybe all their personal sandboxes get it.
    pub fn yes(personal: bool) -> Self {
        Self {
            confirmed: true,
            usual: false,
            personal: Some(personal),
            author: None,
            only_first: true,
        }
    }
}

/// What devices see of a connection. The rest is only on the web page.
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Shown {
    id: Uuid,
    kind: Kind,
    account: Option<String>,
    signed_in: bool,
    confirmed: bool,
    usual: bool,
}

impl From<Connection> for Shown {
    fn from(Connection { saved, .. }: Connection) -> Self {
        Self {
            id: saved.id,
            kind: saved.kind,
            account: saved.account,
            signed_in: saved.signed_in,
            confirmed: saved.confirmed,
            usual: saved.usual,
        }
    }
}

#[derive(serde::Deserialize)]
struct Author {
    name: String,
    email: String,
}

/// Why someone who comes back from the Git host isn't connected.
#[derive(Clone, Copy)]
pub enum Trouble {
    /// They took too long, came back twice, or began in another browser.
    Expired,
    Refused,
    Unclear,
    AlreadyConnected,
    /// They made the app of a bot in another account than the link was for.
    Elsewhere,
}

impl From<Failure> for Trouble {
    fn from(failure: Failure) -> Self {
        match failure {
            Failure::Refused => Self::Refused,
            Failure::Unclear => Self::Unclear,
        }
    }
}

/// Everything that a login needs.
#[derive(sqlx::FromRow)]
struct Tokens {
    id: Uuid,
    owner_id: Uuid,
    /// Only for an app.
    client_id: Option<String>,
    client_secret: Option<Vec<u8>>,
    access_token: Vec<u8>,
    access_ends_at: OffsetDateTime,
    renewal_token: Vec<u8>,
}

/// What there is to use right now.
enum Current {
    Login(Secret, OffsetDateTime),
    SignedOut,
    Unclear,
}

/// It doesn't say whether there is such a repository. Nobody asked GitHub about it.
const UNAPPROVED: &str = "There is no public repository at this address. If it is private: this session may have been \
     started on a device that you hadn't allowed to use your GitHub accounts. In OpenCode, run /swarm-github, approve the \
     device again, and then run /swarm-clone here. If it doesn't know that command, update the plugin first. Or choose \
     \"Try again\" on the web page. A phone has to be signed out and added again.";

impl GitConnections {
    pub fn new(
        pool: PgPool,
        vault: Arc<Vault>,
        hosts: Hosts,
        addresses: Vec<Url>,
        keeper: Keeper,
    ) -> anyhow::Result<Self> {
        Ok(Self(Arc::new(Inner {
            pool,
            vault,
            hosts,
            github: GitHub::new()?,
            keeper,
            connecting: Mutex::default(),
            known: Mutex::default(),
            lists: listing::Lists::default(),
            places: cloning::Places::default(),
            addresses,
            turns: Mutex::default(),
            cloning: Mutex::default(),
        })))
    }

    pub fn github(&self) -> &GitHub {
        &self.0.github
    }

    /// Whether nothing may change at Git hosts, because this server was restored.
    pub async fn is_closed(&self) -> sqlx::Result<bool> {
        self.0.hosts.are_closed().await
    }

    /// Where our pages may send a form.
    pub fn origin(&self) -> String {
        self.0.github.origin()
    }

    pub async fn list(&self, of: &SignedIn) -> anyhow::Result<Vec<Connection>> {
        let saved: Vec<Saved> = sqlx::query_as(
            "SELECT *, access_token IS NOT NULL AS signed_in FROM git_connections
             WHERE owner_id = $1 ORDER BY usual DESC, created_at",
        )
        .bind(of.user_id)
        .fetch_all(&self.0.pool)
        .await?;
        let mut all = Vec::new();
        for saved in saved {
            let sandboxes: Vec<Choice> = sqlx::query_as(
                "SELECT s.id, s.name, m.name AS machine_name, s.personal,
                     (SELECT title FROM sessions WHERE sandbox_id = s.id AND folder IS NULL
                         ORDER BY created_at LIMIT 1) AS title,
                     EXISTS (SELECT 1 FROM git_access
                         WHERE connection_id = $1 AND sandbox_id = s.id) AS allowed
                 FROM sandboxes s JOIN machines m ON m.id = machine_id
                 WHERE owner_id = $2 AND wanted <> 'deleted'
                 ORDER BY s.personal DESC, lower(m.name), s.created_at DESC",
            )
            .bind(saved.id)
            .bind(of.user_id)
            .fetch_all(&self.0.pool)
            .await?;
            let github = &self.0.github;
            let at = |address: anyhow::Result<Url>| address.map(String::from);
            let app = saved.app.as_deref();
            all.push(Connection {
                sandboxes,
                choose_at: app.map(|app| at(github.choose(app))).transpose()?,
                delete_at: app.map(|app| at(github.delete(app))).transpose()?,
                saved,
            });
        }
        Ok(all)
    }

    /// All addresses of this server.
    pub fn addresses(&self) -> &[Url] {
        &self.0.addresses
    }

    /// The address where someone has this server open. They are only signed in there, so GitHub
    /// has to send them back to it. Never one that isn't the server's own.
    pub fn opened_at(&self, origin: Option<&str>) -> Result<&Url, Denied> {
        let main = &self.0.addresses[0];
        // Browsers always say it.
        let Some(origin) = origin else {
            return Ok(main);
        };
        let mut all = self.0.addresses.iter();
        let found = all.find(|one| shown(one) == origin);
        found.ok_or_else(|| {
            Denied::Unavailable(format!(
                "GitHub can't send you back to the address where you opened this page. Open {} \
                 and connect there.",
                shown(main)
            ))
        })
    }

    /// Prepares the form with which someone makes their own app at GitHub. `origin` is where
    /// they opened our page.
    pub async fn begin(
        &self,
        by: &SignedIn,
        origin: Option<&str>,
        personal: bool,
        workflows: bool,
    ) -> anyhow::Result<Result<Form, Denied>> {
        let connected = sqlx::query("SELECT 1 FROM git_connections WHERE owner_id = $1")
            .bind(by.user_id)
            .fetch_optional(&self.0.pool)
            .await?;
        if connected.is_some() {
            return Ok(Denied::unavailable("You have connected GitHub already."));
        }
        let server = match self.opened_at(origin) {
            Ok(server) => server.clone(),
            Err(denied) => return Ok(Err(denied)),
        };
        let step = Step::Create {
            personal,
            server: server.clone(),
        };
        let state = self.0.expect(by, step).await?;
        let form = self.0.github.new_app(&server, &state, workflows)?;
        Ok(Ok(form))
    }

    /// Someone comes back from GitHub with their new app. Returns where they allow it to act
    /// for them. Goes on if the browser leaves, because the code works only once, and an app
    /// that nobody here knows would stay at GitHub.
    pub async fn created(
        self,
        by: SignedIn,
        state: Token,
        code: String,
    ) -> anyhow::Result<Result<Url, Trouble>> {
        tokio::spawn(async move { self.0.add(&by, &state, &code).await }).await?
    }

    /// Where someone signs in to GitHub for a connection that has no login, because they didn't
    /// finish or because GitHub ended it.
    pub async fn sign_in(
        &self,
        by: &SignedIn,
        origin: Option<&str>,
        id: Uuid,
    ) -> anyhow::Result<Result<Url, Denied>> {
        let found: Option<(Option<String>, Option<String>, bool)> = sqlx::query_as(
            "SELECT client_id, server, access_token IS NOT NULL FROM git_connections
             WHERE id = $1 AND owner_id = $2",
        )
        .bind(id)
        .bind(by.user_id)
        .fetch_optional(&self.0.pool)
        .await?;
        let Some((client, server, signed_in)) = found else {
            return Ok(Err(Denied::Missing));
        };
        if signed_in {
            return Ok(Denied::unavailable("This connection works already."));
        }
        let (Some(client), Some(server)) = (client, server) else {
            return Ok(Denied::unavailable(
                "This account has no app at GitHub. Connect it again with a code.",
            ));
        };
        let server = Url::parse(&server)?;
        if !self.0.addresses.contains(&server) {
            return Ok(Err(Denied::Unavailable(format!(
                "GitHub would send you back to {}, which isn't an address of this server any \
                 more. So disconnect, and connect GitHub again.",
                shown(&server)
            ))));
        }
        if !matches!(self.opened_at(origin), Ok(opened) if *opened == server) {
            return Ok(Err(Denied::Unavailable(format!(
                "GitHub only sends you back to the address where you connected. Open {} and sign \
                 in to GitHub from there.",
                shown(&server)
            ))));
        }
        Ok(Ok(self.0.allow_at(by, id, &server, &client).await?))
    }

    /// Someone comes back after they allowed their app to act for them. Returns where they go
    /// next, if they still have to choose repositories. Goes on if the browser leaves, or the
    /// login could get lost.
    pub async fn allowed(
        self,
        by: SignedIn,
        state: Token,
        code: String,
    ) -> anyhow::Result<Result<Option<Url>, Trouble>> {
        let work = async move {
            let expected = self.0.expected(&by, &state, true).await?;
            let Some(Step::Allow {
                connection,
                verifier,
            }) = expected
            else {
                return Ok(Err(Trouble::Expired));
            };
            let _turn = self.0.turn(connection).await;
            self.0
                .finish_sign_in(connection, by.user_id, &code, &verifier)
                .await
        };
        tokio::spawn(work).await?
    }

    /// What a connection reaches, as GitHub says now. Otherwise says why nobody knows.
    pub async fn reach(
        &self,
        of: &SignedIn,
        id: Uuid,
    ) -> anyhow::Result<Option<Result<Reach, &'static str>>> {
        let kind: Option<Kind> =
            sqlx::query_scalar("SELECT kind FROM git_connections WHERE id = $1 AND owner_id = $2")
                .bind(id)
                .bind(of.user_id)
                .fetch_optional(&self.0.pool)
                .await?;
        let Some(kind) = kind else {
            return Ok(None);
        };
        let login = match self.0.clone().current(id, None).await? {
            Some(Current::Login(login, _)) => login,
            Some(Current::SignedOut) => return Ok(Some(Err("Sign in to GitHub first."))),
            Some(Current::Unclear) => return Ok(Some(Err(UNKNOWN))),
            None => return Ok(None),
        };
        let reach = self.0.reach(kind, &login).await;
        Ok(Some(reach.map_err(|_| UNKNOWN)))
    }

    /// Returns whether earlier logins have ended where they had to, or nothing if there is no
    /// such connection. Otherwise says what is wrong with the change.
    pub async fn change(
        &self,
        by: &SignedIn,
        id: Uuid,
        change: &Change,
    ) -> anyhow::Result<Result<Option<bool>, &'static str>> {
        let author = match change.author.as_ref().map(Author::tidy).transpose() {
            Ok(author) => author,
            Err(problem) => return Ok(Err(problem)),
        };
        let (name, email) = author.unzip();
        let mut work = self.0.pool.begin().await?;
        lock_owner(&mut work, by.user_id).await?;
        let confirmed: Option<bool> = sqlx::query_scalar(
            "UPDATE git_connections SET personal = coalesce($3, personal),
                 author_name = coalesce($4, author_name),
                 author_email = coalesce($5, author_email), confirmed = confirmed OR $6
             WHERE id = $1 AND owner_id = $2
                 AND (NOT $7 OR NOT confirmed AND account IS NOT NULL)
             RETURNING confirmed AND account IS NOT NULL",
        )
        .bind(id)
        .bind(by.user_id)
        .bind(change.personal)
        .bind(name)
        .bind(email)
        .bind(change.confirmed)
        .bind(change.only_first)
        .fetch_optional(&mut *work)
        .await?;
        match confirmed {
            None => return Ok(Ok(None)),
            Some(true) if change.usual => use_usually(&mut work, by.user_id, id).await?,
            Some(false) if change.usual => {
                return Ok(Err("Say first that this account is yours."));
            }
            Some(_) => {}
        }
        have_usual(&mut work, by.user_id).await?;
        work.commit().await?;
        self.0.hosts.sync_all();
        Ok(Ok(Some(self.0.clone().take_back(id).await?)))
    }

    /// Lets one of the person's own sandboxes use a connection, or not any more. That counts at
    /// once. Returns whether an earlier login has ended there too, or nothing if there is no
    /// such connection or sandbox.
    pub async fn choose(
        &self,
        by: &SignedIn,
        id: Uuid,
        sandbox: Uuid,
        allowed: bool,
    ) -> anyhow::Result<Option<bool>> {
        let mut change = self.0.pool.begin().await?;
        // Waits for a login that is just being given to this sandbox.
        let chosen = sqlx::query(
            "WITH c AS (
                 SELECT id, owner_id FROM git_connections WHERE id = $1 AND owner_id = $2
                 FOR UPDATE)
             INSERT INTO git_choices (connection_id, sandbox_id, allowed)
             SELECT c.id, s.id, $4 FROM c JOIN sandboxes s ON s.owner_id = c.owner_id
             WHERE s.id = $3 AND wanted <> 'deleted'
             ON CONFLICT (connection_id, sandbox_id) DO UPDATE SET allowed = excluded.allowed",
        )
        .bind(id)
        .bind(by.user_id)
        .bind(sandbox)
        .bind(allowed)
        .execute(&mut *change)
        .await?;
        change.commit().await?;
        if chosen.rows_affected() == 0 {
            return Ok(None);
        }
        if !allowed {
            self.stop_passing(id, Some(sandbox));
        }
        self.0.hosts.sync_all();
        Ok(Some(self.0.clone().take_back(id).await?))
    }

    /// Ends one of the person's own connections, here at once. Returns whether GitHub said that
    /// it has ended there too, or nothing if there is no such connection.
    pub async fn disconnect(&self, by: &SignedIn, id: Uuid) -> anyhow::Result<Option<bool>> {
        let (git, inner, owner) = (self.clone(), self.0.clone(), by.user_id);
        let work = async move {
            // Before the turn, because a sandbox that asks now must not get anything.
            let mut change = inner.pool.begin().await?;
            lock_owner(&mut change, owner).await?;
            let had_login: Option<bool> = sqlx::query_scalar(
                "SELECT access_token IS NOT NULL FROM git_connections
                 WHERE id = $1 AND owner_id = $2 FOR UPDATE",
            )
            .bind(id)
            .bind(owner)
            .fetch_optional(&mut *change)
            .await?;
            let Some(had_login) = had_login else {
                return anyhow::Ok(None);
            };
            leave(&mut change, owner, Some(id)).await?;
            sqlx::query("DELETE FROM git_connections WHERE id = $1")
                .bind(id)
                .execute(&mut *change)
                .await?;
            have_usual(&mut change, owner).await?;
            change.commit().await?;
            inner.lists.forget(id);
            git.stop_passing(id, None);
            inner.hosts.sync_all();
            let ended = !had_login || inner.end(id).await?;
            Ok(Some(ended))
        };
        tokio::spawn(work).await?
    }

    /// Answers a program in a sandbox that needs a login.
    pub async fn answer(self, host: Uuid, sandbox: Uuid, mut stream: Stream) {
        let request = streams::read::<LoginRequest>(&mut stream);
        let Ok(Ok(request)) = timeout(ASK_TIMEOUT, request).await else {
            return;
        };
        let login = self.login(host, sandbox, &request).await;
        let login = login.unwrap_or_else(|error| {
            let error = format!("{error:#}");
            tracing::error!(%sandbox, error, "can't give a login to a sandbox");
            v1::Login {
                problem: BROKEN.into(),
                ..Default::default()
            }
        });
        // Whoever asked may have left.
        let _ = streams::write(&mut stream, &login).await;
    }

    /// A host can only ask for its own sandboxes.
    async fn login(
        &self,
        host: Uuid,
        sandbox: Uuid,
        request: &LoginRequest,
    ) -> anyhow::Result<v1::Login> {
        let nothing = v1::Login::default();
        if !request.host.eq_ignore_ascii_case(github::HOST) {
            return Ok(nothing);
        }
        let problem = |problem: &str| v1::Login {
            problem: problem.into(),
            ..Default::default()
        };
        let connection = match self.pick(host, sandbox, request).await? {
            Ok(connection) => connection,
            Err(why) => return Ok(problem(why)),
        };
        let current = if let Some(connection) = connection {
            self.0.clone().current(connection, Some(sandbox)).await?
        } else if let Some(cloning) = self.0.what_clones(sandbox, &request.clone)
            && cloning.passing.is_none()
        {
            let connection: Option<Uuid> = sqlx::query_scalar(FOR_CLONE)
                .bind(sandbox)
                .bind(host)
                .bind(GITHUB)
                .bind(cloning.connection)
                .fetch_optional(&self.0.pool)
                .await?;
            let Some(connection) = connection else {
                return Ok(nothing);
            };
            let attempt = request.clone.clone();
            let login = self.0.clone().clone_login(connection, sandbox, attempt);
            login.await?
        } else {
            return Ok(nothing);
        };
        Ok(match current {
            Some(Current::Login(login, ends_at)) => v1::Login {
                username: github::USERNAME.into(),
                password: login.reveal().into(),
                expires_at: ends_at.unix_timestamp().try_into().unwrap_or_default(),
                problem: String::new(),
            },
            Some(Current::SignedOut) => problem(SIGN_IN_AGAIN),
            Some(Current::Unclear) => problem(NOT_ANSWERING),
            None => nothing,
        })
    }

    /// Lets a sandbox that has no connection get a login for one attempt to clone a repository,
    /// for as long as the result lives. It is only for that, and can only read. Nothing from the
    /// repository may run there meanwhile. Nothing if the address can't be one at GitHub.
    fn for_clone(
        &self,
        waiting: &Waiting<'_>,
        connection: Uuid,
        passing: Option<Arc<cloning::Passing>>,
    ) -> Option<CloneLogin> {
        let (attempt, sandbox) = (waiting.attempt, waiting.sandbox);
        let mut parts = waiting.address.path().trim_matches('/').split('/');
        let (Some(owner), Some(name), None) = (parts.next(), parts.next(), parts.next()) else {
            return None;
        };
        let name = name.strip_suffix(".git").unwrap_or(name);
        let id = Uuid::new_v4();
        let cloning = Cloning {
            id,
            sandbox,
            connection,
            repository: (owner.into(), name.into()),
            passing,
        };
        self.0.cloning().insert(attempt.into(), cloning);
        Some(CloneLogin {
            git: self.0.clone(),
            attempt: attempt.into(),
            id,
        })
    }

    /// What to tell someone if GitHub didn't let their sandbox clone a repository.
    pub async fn why_refused(
        &self,
        session: Uuid,
        owner: Uuid,
        sandbox: Uuid,
        address: &Url,
    ) -> sqlx::Result<Cow<'static, str>> {
        let is_unapproved: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM sessions s JOIN sandboxes b ON b.id = s.sandbox_id
                 JOIN git_connections c ON c.owner_id = s.owner_id
                 LEFT JOIN git_choices o ON o.connection_id = c.id AND o.sandbox_id = b.id
                 WHERE s.id = $1 AND without_github AND kind = 'gh' AND confirmed
                     AND NOT b.personal AND coalesce(o.allowed, true))",
        )
        .bind(session)
        .fetch_one(&self.0.pool)
        .await?;
        if is_unapproved {
            return Ok(Cow::Borrowed(UNAPPROVED));
        }
        let found: Option<(bool, bool, bool)> = sqlx::query_as(
            "SELECT kind = 'app', s.personal, coalesce((SELECT allowed FROM git_choices
                     WHERE connection_id = c.id AND sandbox_id = s.id), NOT s.personal OR c.personal)
             FROM git_connections c JOIN sandboxes s ON s.owner_id = c.owner_id
             WHERE c.owner_id = $1 AND s.id = $2 AND provider = $3 AND account IS NOT NULL
                 AND confirmed ORDER BY 3 DESC, usual DESC LIMIT 1",
        )
        .bind(owner)
        .bind(sandbox)
        .bind(GITHUB)
        .fetch_optional(&self.0.pool)
        .await?;
        Ok(Cow::Borrowed(match found {
            Some((false, _, true)) => {
                let first = address.path().trim_start_matches('/').split('/').next();
                let is_name = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
                let whose = first.filter(|name| !name.is_empty() && name.chars().all(is_name));
                let whose = whose.unwrap_or("NAME");
                return Ok(Cow::Owned(format!(
                    "None of your GitHub accounts that this sandbox may use reaches a repository at this address. \
                     Check the address. {} Then try again.",
                    organization(whose)
                )));
            }
            Some((true, _, true)) => {
                "Your GitHub connection doesn't reach a repository at this address. Check the \
                 address, or let the connection reach it on the page \"Git connections\". Then try \
                 again."
            }
            Some((_, false, false)) => {
                "There is no public repository at this address, and you turned off GitHub for this \
                 sandbox. If the repository is private, turn it on again on the page \"Git \
                 connections\". Then try again."
            }
            Some((_, true, false)) => {
                "There is no public repository at this address. If it is private, turn on GitHub \
                 for this sandbox on the page \"Git connections\". Then try again."
            }
            None => {
                "There is no public repository at this address. If it is private, connect GitHub on \
                 the page \"Git connections\". Then try again."
            }
        }))
    }

    /// Gets new logins where the old ones have to end or would become too old, and ends
    /// connections at GitHub that have ended here. Runs for as long as the server does.
    pub async fn keep_up(self) {
        let mut later: HashMap<Uuid, Instant> = HashMap::new();
        loop {
            later.retain(|_, at| *at > Instant::now());
            self.0.lists.forget_old();
            if let Err(error) = self.0.clone().keep_up_once(&mut later).await {
                let error = format!("{error:#}");
                tracing::warn!(error, "can't look after Git connections, trying again");
            }
            sleep(LOOK_EVERY).await;
        }
    }
}

const UNKNOWN: &str = "GitHub isn't answering, so nobody knows what this connection reaches right \
    now. Try again later.";

impl Author {
    fn tidy(&self) -> Result<(String, String), &'static str> {
        let (name, email) = (self.name.trim(), self.email.trim());
        let wrong = |text: &str| {
            text.is_empty()
                || text.len() > LONGEST_AUTHOR
                || text.contains(|one: char| one.is_control() || "<>".contains(one))
        };
        if wrong(name) {
            return Err("Enter a name for your commits, without < or >.");
        }
        let parts = email.split_once('@');
        if wrong(email)
            || email.contains(char::is_whitespace)
            || parts.is_none_or(|(before, after)| before.is_empty() || after.is_empty())
        {
            return Err("Enter an email address for your commits.");
        }
        Ok((name.into(), email.into()))
    }
}

/// What to do if a repository belongs to one that lets no program in yet. The name has to be plain.
fn organization(name: &str) -> String {
    format!(
        "If {name} is an organization with a sign-in of its own, open github.com/orgs/{name}/sso, sign in there, and \
         connect your account again. Its owners may also have to allow GitHub CLI first."
    )
}

/// As browsers say it, without a slash at the end.
fn shown(address: &Url) -> String {
    address.origin().ascii_serialization()
}

/// What someone does at the Git host before they come back.
enum Step {
    Create { personal: bool, server: Url },
    Allow { connection: Uuid, verifier: Token },
}

/// Ends what [`GitConnections::for_clone`] allowed.
pub struct CloneLogin {
    git: Arc<Inner>,
    attempt: String,
    id: Uuid,
}

impl Drop for CloneLogin {
    fn drop(&mut self) {
        // The server soon notices that the login is still there.
        self.git.cloning().remove(&self.attempt);
    }
}

impl CloneLogin {
    /// Also ends the login itself, unless GitHub isn't answering, before anything from the
    /// repository runs. Nobody else has it, so this disturbs nobody.
    pub async fn end(self) -> anyhow::Result<()> {
        let (git, id) = (self.git.clone(), self.id);
        drop(self);
        git.end_clone_login(id).await?;
        Ok(())
    }
}

impl Inner {
    fn cloning(&self) -> MutexGuard<'_, HashMap<String, Cloning>> {
        self.cloning.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn what_clones(&self, sandbox: Uuid, attempt: &str) -> Option<Cloning> {
        let cloning = self.cloning().get(attempt).cloned();
        cloning.filter(|one| one.sandbox == sandbox)
    }

    /// The login for one attempt to clone a repository. Nothing if the connection doesn't reach
    /// it, or if the attempt is over.
    async fn clone_login(
        self: Arc<Self>,
        connection: Uuid,
        sandbox: Uuid,
        attempt: String,
    ) -> anyhow::Result<Option<Current>> {
        // Goes on if whoever asked leaves, or the server couldn't end a new login.
        let work = async move {
            let _turn = self.turn(connection).await;
            let Some(cloning) = self.what_clones(sandbox, &attempt) else {
                return Ok(None);
            };
            let given: Option<(Vec<u8>, OffsetDateTime)> =
                sqlx::query_as("SELECT access_token, ends_at FROM git_clone_logins WHERE id = $1")
                    .bind(cloning.id)
                    .fetch_optional(&self.pool)
                    .await?;
            if let Some((login, ends_at)) = given {
                let login = self.vault.decrypt(&login, &clone_login(cloning.id))?;
                return Ok(Some(Current::Login(login, ends_at)));
            }
            let whole = match self.refresh(connection, false).await? {
                Current::Login(login, _) => login,
                other => return Ok(Some(other)),
            };
            let Some(credentials) = self.credentials_of(connection).await? else {
                return Ok(None);
            };
            let (owner, name) = &cloning.repository;
            let narrowed = self.github.narrow(&credentials, &whole, owner, name);
            let login = match narrowed.await {
                Ok(login) => login,
                Err(Failure::Refused) => return Ok(None),
                Err(Failure::Unclear) => return Ok(Some(Current::Unclear)),
            };
            let save = async {
                let secret = self.vault.encrypt(&login, &clone_login(cloning.id))?;
                let ends_at: OffsetDateTime = sqlx::query_scalar(
                    "INSERT INTO git_clone_logins (id, connection_id, access_token)
                     VALUES ($1, $2, $3) RETURNING ends_at",
                )
                .bind(cloning.id)
                .bind(connection)
                .bind(secret)
                .fetch_one(&self.pool)
                .await?;
                anyhow::Ok(ends_at)
            };
            let ends_at = match save.await {
                Ok(ends_at) => ends_at,
                Err(error) => {
                    // Such as when its owner just disconnected. Nobody would end it later.
                    let _ = self.github.end_one(&credentials, &login).await;
                    return Err(error);
                }
            };
            // Otherwise the server soon notices.
            let still = self.what_clones(sandbox, &attempt).is_some();
            Ok(still.then_some(Current::Login(login, ends_at)))
        };
        tokio::spawn(work).await?
    }

    /// Returns whether it has ended at GitHub.
    async fn end_clone_login(&self, id: Uuid) -> anyhow::Result<bool> {
        let found: Option<(Uuid, Vec<u8>)> = sqlx::query_as(
            "SELECT connection_id, access_token FROM git_clone_logins WHERE id = $1",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?;
        let Some((connection, login)) = found else {
            return Ok(true);
        };
        let Some(credentials) = self.credentials_of(connection).await? else {
            return Ok(true);
        };
        let login = self.vault.decrypt(&login, &clone_login(id))?;
        if let Err(Failure::Unclear) = self.github.end_one(&credentials, &login).await {
            return Ok(false);
        }
        sqlx::query("DELETE FROM git_clone_logins WHERE id = $1")
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(true)
    }

    async fn credentials_of(&self, connection: Uuid) -> anyhow::Result<Option<Credentials>> {
        let found: Option<(Uuid, String, Vec<u8>)> = sqlx::query_as(
            "SELECT owner_id, client_id, client_secret FROM git_connections
             WHERE id = $1 AND kind = 'app'",
        )
        .bind(connection)
        .fetch_optional(&self.pool)
        .await?;
        let read = |(owner, id, secret): (Uuid, String, Vec<u8>)| {
            let secret = self
                .vault
                .decrypt(&secret, &client_secret(connection, owner))?;
            Ok(Credentials { id, secret })
        };
        found.map(read).transpose()
    }

    async fn turn(&self, id: Uuid) -> OwnedMutexGuard<()> {
        let turn = {
            let mut turns = self.turns.lock().unwrap_or_else(PoisonError::into_inner);
            // Those that nobody holds or waits for.
            turns.retain(|_, turn| Arc::strong_count(turn) > 1);
            turns.entry(id).or_default().clone()
        };
        turn.lock_owned().await
    }

    /// Remembers that someone goes to the Git host. Only the browser where they do that can
    /// come back with the result, once and within an hour.
    async fn expect(&self, by: &SignedIn, step: Step) -> anyhow::Result<Token> {
        let state = Token::new();
        let (new, connection, verifier) = match &step {
            Step::Create { personal, server } => (Some((*personal, server.as_str())), None, None),
            Step::Allow {
                connection,
                verifier,
            } => {
                let verifier = Secret::new(verifier.reveal());
                let verifier = self
                    .vault
                    .encrypt(&verifier, &step_of(*connection, by.id))?;
                (None, Some(*connection), Some(verifier))
            }
        };
        sqlx::query("DELETE FROM git_steps WHERE expires_at < now()")
            .execute(&self.pool)
            .await?;
        sqlx::query(
            "INSERT INTO git_steps
                 (state_hash, sign_in_id, provider, personal, server, connection_id, verifier,
                  expires_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, now() + interval '1 hour')",
        )
        .bind(state.hash())
        .bind(by.id)
        .bind(GITHUB)
        .bind(new.map(|(personal, _)| personal))
        .bind(new.map(|(_, server)| server))
        .bind(connection)
        .bind(verifier)
        .execute(&self.pool)
        .await?;
        Ok(state)
    }

    /// Uses up what someone came back with.
    async fn expected(
        &self,
        by: &SignedIn,
        state: &Token,
        allowing: bool,
    ) -> anyhow::Result<Option<Step>> {
        type Row = (Option<bool>, Option<String>, Option<Uuid>, Option<Vec<u8>>);
        let row: Option<Row> = sqlx::query_as(
            "DELETE FROM git_steps
             WHERE state_hash = $1 AND sign_in_id = $2 AND expires_at > now()
                 AND (connection_id IS NOT NULL) = $3
             RETURNING personal, server, connection_id, verifier",
        )
        .bind(state.hash())
        .bind(by.id)
        .bind(allowing)
        .fetch_optional(&self.pool)
        .await?;
        Ok(match row {
            Some((Some(personal), Some(server), ..)) => Some(Step::Create {
                personal,
                server: Url::parse(&server)?,
            }),
            Some((.., Some(connection), Some(verifier))) => {
                let verifier = self.vault.decrypt(&verifier, &step_of(connection, by.id))?;
                Some(Step::Allow {
                    connection,
                    verifier: Token::received(verifier.reveal()),
                })
            }
            _ => None,
        })
    }

    /// Makes a connection from the app that someone comes back with.
    async fn add(
        &self,
        by: &SignedIn,
        state: &Token,
        code: &str,
    ) -> anyhow::Result<Result<Url, Trouble>> {
        let Some(Step::Create { personal, server }) = self.expected(by, state, false).await? else {
            return Ok(Err(Trouble::Expired));
        };
        let app = match self.github.created(code).await {
            Ok(app) => app,
            Err(failure) => return Ok(Err(failure.into())),
        };
        let id = Uuid::new_v4();
        let secret = client_secret(id, by.user_id);
        let secret = self.vault.encrypt(&app.client_secret, &secret)?;
        let mut change = self.pool.begin().await?;
        lock_owner(&mut change, by.user_id).await?;
        let added = sqlx::query(
            "INSERT INTO git_connections (id, owner_id, provider, kind, name, app, server,
                 client_id, client_secret, personal)
             SELECT $1, $2, $3, 'app', 'GitHub', $4, $5, $6, $7, $8
             WHERE NOT EXISTS (SELECT 1 FROM git_connections WHERE owner_id = $2)
             ON CONFLICT DO NOTHING",
        )
        .bind(id)
        .bind(by.user_id)
        .bind(GITHUB)
        .bind(&app.slug)
        .bind(server.as_str())
        .bind(&app.client_id)
        .bind(secret)
        .bind(personal)
        .execute(&mut *change)
        .await?;
        change.commit().await?;
        if added.rows_affected() == 0 {
            return Ok(Err(Trouble::AlreadyConnected));
        }
        Ok(Ok(self.allow_at(by, id, &server, &app.client_id).await?))
    }

    async fn allow_at(
        &self,
        by: &SignedIn,
        connection: Uuid,
        server: &Url,
        client: &str,
    ) -> anyhow::Result<Url> {
        let verifier = Token::new();
        let step = Step::Allow {
            connection,
            verifier: Token::received(verifier.reveal()),
        };
        let state = self.expect(by, step).await?;
        self.github
            .allow(&server.join(ALLOWED)?, client, &state, &verifier)
    }

    /// In a turn.
    async fn finish_sign_in(
        &self,
        id: Uuid,
        owner: Uuid,
        code: &str,
        verifier: &Token,
    ) -> anyhow::Result<Result<Option<Url>, Trouble>> {
        type Row = (String, String, String, Vec<u8>, bool, bool);
        let found: Option<Row> = sqlx::query_as(
            "SELECT app, server, client_id, client_secret, account IS NULL,
                 access_token IS NOT NULL
             FROM git_connections WHERE id = $1 AND owner_id = $2 AND kind = 'app'",
        )
        .bind(id)
        .bind(owner)
        .fetch_optional(&self.pool)
        .await?;
        let Some((app, server, client_id, secret, first, signed_in)) = found else {
            return Ok(Err(Trouble::Expired));
        };
        if signed_in {
            return Ok(Err(Trouble::AlreadyConnected));
        }
        let credentials = Credentials {
            id: client_id,
            secret: self.vault.decrypt(&secret, &client_secret(id, owner))?,
        };
        let server = Url::parse(&server)?;
        let back = server.join(ALLOWED)?;
        let signed_in = self.github.sign_in(&back, &credentials, code, verifier);
        let login = match signed_in.await {
            Ok(login) => login,
            Err(failure) => return Ok(Err(failure.into())),
        };
        let account = match self.github.account(&login.access).await {
            Ok(account) => account,
            Err(failure) => {
                // Nobody would ever use it.
                let _ = self.github.end(&credentials, &login.access).await;
                return Ok(Err(failure.into()));
            }
        };
        let mut change = self.pool.begin().await?;
        lock_owner(&mut change, owner).await?;
        // First, because only a connection with an account can have a login.
        sqlx::query(
            "UPDATE git_connections SET account = $2,
                 author_name = CASE WHEN author_name = '' THEN $3 ELSE author_name END,
                 author_email = CASE WHEN author_email = '' THEN $4 ELSE author_email END
             WHERE id = $1",
        )
        .bind(id)
        .bind(&account.login)
        .bind(account.author_name())
        .bind(account.private_email())
        .execute(&mut *change)
        .await?;
        let saved = self.save(&mut change, id, owner, &login).await?;
        have_usual(&mut change, owner).await?;
        change.commit().await?;
        if !saved {
            // Disconnected in the meantime.
            let _ = self.github.end(&credentials, &login.access).await;
            return Ok(Err(Trouble::Expired));
        }
        self.hosts.sync_all();
        Ok(Ok(first.then(|| self.github.choose(&app)).transpose()?))
    }

    async fn reach(&self, kind: Kind, login: &Secret) -> Result<Reach, Failure> {
        match kind {
            Kind::App => self.github.reach(login).await,
            Kind::Gh => self.github.reach_all(login).await,
        }
    }

    /// The login of a connection, with a new one if it is too old. It is for the owner
    /// themselves, or for a sandbox, if that may still have it. Nothing if it may not, or if there
    /// is no such connection any more.
    async fn current(
        self: Arc<Self>,
        id: Uuid,
        sandbox: Option<Uuid>,
    ) -> anyhow::Result<Option<Current>> {
        // Goes on if whoever asked leaves, or a new login could get lost.
        let work = async move {
            let _turn = self.turn(id).await;
            // One that is about to end would fail while the sandbox uses it.
            let due = sandbox.is_some() && self.is_due(id).await?;
            let mut current = self.refresh(id, due).await?;
            if due && matches!(current, Current::Unclear) {
                // It works until GitHub answers again.
                current = self.refresh(id, false).await?;
            }
            let (Current::Login(..), Some(sandbox)) = (&current, sandbox) else {
                return Ok(Some(current));
            };
            let mut change = self.pool.begin().await?;
            sqlx::query("SELECT 1 FROM git_connections WHERE id = $1 FOR SHARE")
                .bind(id)
                .execute(&mut *change)
                .await?;
            let given = sqlx::query(
                "INSERT INTO git_given (connection_id, sandbox_id)
                 SELECT c.id, $2 FROM git_connections c
                 WHERE id = $1 AND EXISTS (SELECT 1 FROM git_access
                     WHERE connection_id = $1 AND sandbox_id = $2)
                 ON CONFLICT (connection_id, sandbox_id)
                     DO UPDATE SET sandbox_id = excluded.sandbox_id",
            )
            .bind(id)
            .bind(sandbox)
            .execute(&mut *change)
            .await?;
            change.commit().await?;
            Ok((given.rows_affected() == 1).then_some(current))
        };
        tokio::spawn(work).await?
    }

    /// In a turn. Gets a new login if there is little time left, or anyway.
    async fn refresh(&self, id: Uuid, anyway: bool) -> anyhow::Result<Current> {
        let tokens: Option<Tokens> = sqlx::query_as(
            "SELECT * FROM git_connections WHERE id = $1 AND access_token IS NOT NULL",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?;
        let Some(tokens) = tokens else {
            return Ok(Current::SignedOut);
        };
        let left = tokens.access_ends_at - OffsetDateTime::now_utc();
        if !anyway && left > LEAST_LEFT {
            let access = self
                .vault
                .decrypt(&tokens.access_token, &access(id, tokens.owner_id))?;
            return Ok(Current::Login(access, tokens.access_ends_at));
        }
        let renewal = self.renewal(&tokens)?;
        let renewed = match self.credentials(&tokens)? {
            Some(credentials) => self.github.renew(&credentials, &renewal).await,
            None => self.keeper.renew(id, &renewal).await,
        };
        match renewed {
            Ok(login) => Ok(match self.save_surely(id, tokens.owner_id, &login).await {
                Some(true) => Current::Login(login.access, login.ends_at),
                Some(false) => Current::SignedOut,
                // What `gh` got is still in its container.
                None => Current::Unclear,
            }),
            Err(Failure::Refused) => {
                let mut change = self.pool.begin().await?;
                sign_out(&mut change, id).await?;
                change.commit().await?;
                self.lists.forget(id);
                Ok(Current::SignedOut)
            }
            Err(Failure::Unclear) if !anyway && left > LEAST_WITHOUT_ANSWER => {
                let access = self
                    .vault
                    .decrypt(&tokens.access_token, &access(id, tokens.owner_id))?;
                Ok(Current::Login(access, tokens.access_ends_at))
            }
            Err(Failure::Unclear) => Ok(Current::Unclear),
        }
    }

    /// Nothing if it has no app, because `gh` got its login.
    fn credentials(&self, tokens: &Tokens) -> anyhow::Result<Option<Credentials>> {
        let (Some(id), Some(secret)) = (&tokens.client_id, &tokens.client_secret) else {
            return Ok(None);
        };
        let of = client_secret(tokens.id, tokens.owner_id);
        Ok(Some(Credentials {
            id: id.clone(),
            secret: self.vault.decrypt(secret, &of)?,
        }))
    }

    fn renewal(&self, tokens: &Tokens) -> anyhow::Result<Secret> {
        let of = renewal(tokens.id, tokens.owner_id);
        self.vault.decrypt(&tokens.renewal_token, &of)
    }

    /// Returns whether there still is such a connection. The one before has ended, so it doesn't
    /// matter any more who got that.
    async fn save(
        &self,
        change: &mut PgConnection,
        id: Uuid,
        owner: Uuid,
        login: &Login,
    ) -> anyhow::Result<bool> {
        let saved = sqlx::query(
            "UPDATE git_connections SET access_token = $2, access_ends_at = $3,
                 renewal_token = $4, renewed_at = now() WHERE id = $1",
        )
        .bind(id)
        .bind(self.vault.encrypt(&login.access, &access(id, owner))?)
        .bind(login.ends_at)
        .bind(self.vault.encrypt(&login.renewal, &renewal(id, owner))?)
        .execute(&mut *change)
        .await?;
        sqlx::query("DELETE FROM git_given WHERE connection_id = $1")
            .bind(id)
            .execute(change)
            .await?;
        Ok(saved.rows_affected() == 1)
    }

    /// The same for a connection that has ended here, to end it at the Git host.
    async fn save_ended(&self, id: Uuid, owner: Uuid, login: &Login) -> anyhow::Result<()> {
        sqlx::query(
            "UPDATE ended_git_connections SET access_token = $2, access_ends_at = $3,
                 renewal_token = $4 WHERE id = $1",
        )
        .bind(id)
        .bind(self.vault.encrypt(&login.access, &access(id, owner))?)
        .bind(login.ends_at)
        .bind(self.vault.encrypt(&login.renewal, &renewal(id, owner))?)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Nobody else has this login, so it is worth trying for a while. Returns whether there
    /// still is such a connection, or nothing if it couldn't be saved.
    async fn save_surely(&self, id: Uuid, owner: Uuid, login: &Login) -> Option<bool> {
        for _ in 0..SAVE_TRIES {
            let save = async {
                let mut change = self.pool.begin().await?;
                let saved = self.save(&mut change, id, owner, login).await?;
                change.commit().await?;
                if !saved {
                    // It was disconnected in the meantime, or its owner removed.
                    self.save_ended(id, owner, login).await?;
                }
                anyhow::Ok(saved)
            };
            match save.await {
                Ok(saved) => {
                    // Only `gh` got one that somebody holds.
                    self.keeper.saved(id).await;
                    return Some(saved);
                }
                Err(error) => {
                    let error = format!("{error:#}");
                    tracing::warn!(error, "can't save a new login, trying again");
                }
            }
            sleep(Duration::from_secs(1)).await;
        }
        None
    }

    /// Takes logins that `gh` got while nobody could save them, such as when the server ended in
    /// the middle.
    async fn take_held(&self) -> anyhow::Result<()> {
        for one in self.keeper.held().await {
            let id = one.connection;
            let _turn = self.turn(id).await;
            // Whoever had the turn may have saved it, and may even have got the next one.
            let held = self.keeper.held().await.into_iter();
            let Some(Held { login, file, .. }) = held.into_iter().find(|one| one.connection == id)
            else {
                continue;
            };
            let known: Option<(Uuid, Option<Vec<u8>>)> = sqlx::query_as(
                "SELECT owner_id, renewal_token FROM git_connections WHERE id = $1 AND kind = 'gh'
                 UNION ALL SELECT owner_id, renewal_token FROM ended_git_connections
                 WHERE id = $1 AND kind = 'gh'",
            )
            .bind(id)
            .fetch_optional(&self.pool)
            .await?;
            let (owner, saved) = known.unzip();
            if let (Some(owner), Some(saved)) = (owner, saved.flatten())
                && let Ok(saved) = self.vault.decrypt(&saved, &renewal(id, owner))
                && saved.reveal() == file.reveal()
            {
                // Only the keeper hasn't heard of it. Saving it again would forget which sandboxes got it since.
                self.keeper.saved(id).await;
                continue;
            }
            match (owner, login) {
                (Some(owner), Some(login)) => _ = self.save_surely(id, owner, &login).await,
                (Some(_), None) => {
                    tracing::error!(connection = %id, "gh got a login that makes no sense");
                }
                // Someone signed in, and the server doesn't know any more who that was.
                (None, _) if !self.is_connecting(id) => _ = self.keeper.end(id, &file).await,
                (None, _) => {}
            }
        }
        Ok(())
    }

    /// Ends the current login if a sandbox got it that may not have it any more. Returns whether
    /// none has one now.
    async fn take_back(self: Arc<Self>, id: Uuid) -> anyhow::Result<bool> {
        let work = async move {
            let _turn = self.turn(id).await;
            let due = self.is_due(id).await?;
            Ok(!due || !matches!(self.refresh(id, true).await?, Current::Unclear))
        };
        tokio::spawn(work).await?
    }

    /// Whether the current login has to end, because a sandbox got it that may not have it now.
    async fn is_due(&self, id: Uuid) -> sqlx::Result<bool> {
        let query =
            format!("SELECT EXISTS (SELECT 1 FROM git_connections c WHERE id = $1 AND {TOO_MANY})");
        let due = sqlx::query_scalar(sqlx::AssertSqlSafe(query)).bind(id);
        due.fetch_one(&self.pool).await
    }

    async fn keep_up_once(
        self: Arc<Self>,
        later: &mut HashMap<Uuid, Instant>,
    ) -> anyhow::Result<()> {
        // It may be the wrong backup.
        if self.hosts.are_closed().await? {
            return Ok(());
        }
        self.take_held().await?;
        // One that nobody uses for half a year would end.
        let old: Vec<Uuid> = sqlx::query_scalar(
            "SELECT id FROM git_connections WHERE renewed_at < now() - interval '30 days'",
        )
        .fetch_all(&self.pool)
        .await?;
        let query = format!("SELECT id FROM git_connections c WHERE {TOO_MANY}");
        let due: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(query))
            .fetch_all(&self.pool)
            .await?;
        // From clones that are over, maybe since before the server started.
        let cloning: Vec<Uuid> = self.cloning().values().map(|one| one.id).collect();
        let cloned: Vec<Uuid> = sqlx::query_scalar(
            "WITH old AS (DELETE FROM git_clone_logins WHERE ends_at < now())
             SELECT id FROM git_clone_logins WHERE ends_at >= now() AND id <> ALL ($1)",
        )
        .bind(cloning)
        .fetch_all(&self.pool)
        .await?;
        let ended: Vec<Uuid> =
            sqlx::query_scalar("SELECT id FROM ended_git_connections WHERE try_at <= now()")
                .fetch_all(&self.pool)
                .await?;
        // Taking a login back renews it too.
        let old = old.into_iter().filter(|id| !due.contains(id));
        let old: Vec<_> = old.map(|id| (id, Task::Renew)).collect();
        let due = due.into_iter().map(|id| (id, Task::TakeBack));
        let ended = ended.into_iter().map(|id| (id, Task::End));
        let cloned = cloned.into_iter().map(|id| (id, Task::EndClone));
        for (id, task) in due.chain(old).chain(ended).chain(cloned) {
            if later.contains_key(&id) {
                continue;
            }
            // Trouble with one must not keep the others from their turn.
            let done = match self.clone().look_after(id, task).await {
                Ok(done) => done,
                Err(error) => {
                    let error = format!("{error:#}");
                    tracing::warn!(connection = %id, error, "can't look after a Git connection");
                    false
                }
            };
            if !done {
                later.insert(id, Instant::now() + TRY_AGAIN_AFTER);
            }
        }
        Ok(())
    }

    /// Returns whether that is done, or has to be tried again.
    async fn look_after(self: Arc<Self>, id: Uuid, task: Task) -> anyhow::Result<bool> {
        match task {
            Task::TakeBack => self.take_back(id).await,
            Task::Renew => {
                let _turn = self.turn(id).await;
                Ok(!matches!(self.refresh(id, true).await?, Current::Unclear))
            }
            Task::End => self.end(id).await,
            Task::EndClone => self.end_clone_login(id).await,
        }
    }

    /// Ends a connection at GitHub that has ended here. Returns whether GitHub said so. If it
    /// isn't answering, the server tries again later.
    async fn end(&self, id: Uuid) -> anyhow::Result<bool> {
        let _turn = self.turn(id).await;
        let tokens: Option<Tokens> =
            sqlx::query_as("SELECT * FROM ended_git_connections WHERE id = $1")
                .bind(id)
                .fetch_optional(&self.pool)
                .await?;
        let Some(tokens) = tokens else {
            // Someone else just did it.
            return Ok(true);
        };
        let owner = tokens.owner_id;
        let Some(credentials) = self.credentials(&tokens)? else {
            let ended = match self.keeper.end(id, &self.renewal(&tokens)?).await {
                gh::End::Ended => true,
                gh::End::Renewed(login) => {
                    // That one has to end now.
                    self.save_ended(id, owner, &login).await?;
                    self.keeper.saved(id).await;
                    false
                }
                gh::End::Unclear => false,
            };
            return self.has_ended(id, ended).await;
        };
        // GitHub only takes one that still works.
        let working = if tokens.access_ends_at > OffsetDateTime::now_utc() {
            Ok(self
                .vault
                .decrypt(&tokens.access_token, &access(id, owner))?)
        } else {
            let renewed = self
                .github
                .renew(&credentials, &self.renewal(&tokens)?)
                .await;
            if let Ok(login) = &renewed {
                self.save_ended(id, owner, login).await?;
            }
            renewed.map(|login| login.access)
        };
        let ended = match working {
            Ok(access) => self.github.end(&credentials, &access).await,
            Err(failure) => Err(failure),
        };
        let is_clear = !matches!(ended, Err(Failure::Unclear));
        Ok(self.has_ended(id, is_clear).await? && ended.is_ok())
    }

    /// Notes whether GitHub has ended a connection, or tries again later. Returns the same.
    async fn has_ended(&self, id: Uuid, ended: bool) -> anyhow::Result<bool> {
        if !ended {
            // Its owner knows where to do it themselves. After half a year nothing works anyway.
            sqlx::query(
                "WITH old AS (DELETE FROM ended_git_connections
                     WHERE id = $1 AND ended_at < now() - interval '180 days')
                 UPDATE ended_git_connections SET try_at = now() + interval '10 minutes'
                 WHERE id = $1 AND ended_at >= now() - interval '180 days'",
            )
            .bind(id)
            .execute(&self.pool)
            .await?;
            return Ok(false);
        }
        sqlx::query("DELETE FROM ended_git_connections WHERE id = $1")
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(true)
    }
}

/// What the server does for a connection by itself.
enum Task {
    TakeBack,
    Renew,
    End,
    EndClone,
}

/// The connection for a sandbox that has none, unless its owner turned it off there.
const FOR_CLONE: &str = "SELECT c.id FROM sandboxes s JOIN machines m ON m.id = machine_id
        JOIN git_connections c ON c.owner_id = s.owner_id
    WHERE s.id = $1 AND host_id = $2 AND provider = $3 AND account IS NOT NULL
        AND c.id = $4 AND kind = 'app' AND NOT s.personal AND NOT EXISTS (SELECT 1 FROM git_choices
            WHERE connection_id = c.id AND sandbox_id = s.id AND NOT allowed)";

/// Whether a sandbox got the login of connection `c` that may not have it now.
const TOO_MANY: &str = "access_token IS NOT NULL AND EXISTS (
    SELECT 1 FROM git_given g WHERE g.connection_id = c.id AND NOT EXISTS (
        SELECT 1 FROM git_access a
        WHERE a.connection_id = g.connection_id AND a.sandbox_id = g.sandbox_id))";

/// Makes a connection the one that is taken if nothing says which. In a change that has locked the
/// person.
async fn use_usually(change: &mut PgConnection, owner: Uuid, id: Uuid) -> sqlx::Result<()> {
    // Never two at once, not even for a moment.
    for query in [
        "UPDATE git_connections SET usual = false WHERE owner_id = $1 AND id <> $2 AND usual",
        "UPDATE git_connections SET usual = true WHERE owner_id = $1 AND id = $2",
    ] {
        let set = sqlx::query(query).bind(owner).bind(id);
        set.execute(&mut *change).await?;
    }
    Ok(())
}

/// The oldest one that works becomes that if there is none. In a change that has locked the person.
async fn have_usual(change: &mut PgConnection, owner: Uuid) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE git_connections SET usual = true
         WHERE id = (SELECT id FROM git_connections WHERE owner_id = $1
                 AND confirmed AND account IS NOT NULL ORDER BY created_at LIMIT 1)
             AND NOT EXISTS (SELECT 1 FROM git_connections WHERE owner_id = $1 AND usual)",
    )
    .bind(owner)
    .execute(change)
    .await?;
    Ok(())
}

/// Has the server end a person's connections at their Git hosts too, all of them or only one.
/// Part of a change that deletes them, and has locked the person.
pub async fn leave(change: &mut PgConnection, owner: Uuid, only: Option<Uuid>) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO ended_git_connections
             (id, owner_id, provider, kind, client_id, client_secret, access_token,
              access_ends_at, renewal_token)
         SELECT id, owner_id, provider, kind, client_id, client_secret, access_token,
             access_ends_at, renewal_token
         FROM git_connections
         WHERE owner_id = $1 AND id = coalesce($2, id) AND access_token IS NOT NULL",
    )
    .bind(owner)
    .bind(only)
    .execute(change)
    .await?;
    Ok(())
}

/// Lets a sandbox use one of its owner's connections, as part of a change that makes the
/// sandbox. Returns whether there is such a connection.
pub async fn allow_in(
    change: &mut PgConnection,
    owner: Uuid,
    connection: Uuid,
    sandbox: Uuid,
) -> sqlx::Result<bool> {
    let allowed = sqlx::query(
        "INSERT INTO git_choices (connection_id, sandbox_id, allowed)
         SELECT id, $2, true FROM git_connections
         WHERE id = $1 AND owner_id = $3 AND confirmed",
    )
    .bind(connection)
    .bind(sandbox)
    .bind(owner)
    .execute(change)
    .await?;
    Ok(allowed.rows_affected() == 1)
}

/// Whose name is in commits that are made in the sandboxes on a host.
pub async fn authors_on(pool: &PgPool, host: Uuid) -> sqlx::Result<HashMap<Uuid, v1::Author>> {
    let found: Vec<(Uuid, String, String)> = sqlx::query_as(
        "SELECT a.sandbox_id, author_name, author_email
         FROM git_access a JOIN git_connections c ON c.id = connection_id
         WHERE host_id = $1 AND account IS NOT NULL
         ORDER BY EXISTS (SELECT 1 FROM sessions s WHERE s.sandbox_id = a.sandbox_id
             AND folder IS NULL AND git_connection_id = c.id), usual, created_at DESC",
    )
    .bind(host)
    .fetch_all(pool)
    .await?;
    // The last one of each sandbox counts: that of its only session, the usual one, or else the oldest.
    let author = |(sandbox, name, email)| (sandbox, v1::Author { name, email });
    Ok(found.into_iter().map(author).collect())
}

/// The same for the folders of sessions that share a sandbox, if they have an account of their own.
pub async fn folder_authors_on(
    pool: &PgPool,
    host: Uuid,
) -> sqlx::Result<HashMap<Uuid, Vec<v1::FolderAuthor>>> {
    let found: Vec<(Uuid, String, String, String)> = sqlx::query_as(
        "SELECT a.sandbox_id, folder, author_name, author_email
         FROM git_access a JOIN git_connections c ON c.id = connection_id
             JOIN sessions s ON s.sandbox_id = a.sandbox_id AND s.git_connection_id = c.id
         WHERE host_id = $1 AND account IS NOT NULL AND folder IS NOT NULL ORDER BY s.id",
    )
    .bind(host)
    .fetch_all(pool)
    .await?;
    let mut all: HashMap<Uuid, Vec<v1::FolderAuthor>> = HashMap::new();
    for (sandbox, folder, name, email) in found {
        let author = Some(v1::Author { name, email });
        let one = v1::FolderAuthor { folder, author };
        all.entry(sandbox).or_default().push(one);
    }
    Ok(all)
}

/// Its owner has to sign in at the Git host again.
async fn sign_out(change: &mut PgConnection, id: Uuid) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE git_connections SET access_token = NULL, access_ends_at = NULL,
             renewal_token = NULL, renewed_at = NULL WHERE id = $1",
    )
    .bind(id)
    .execute(&mut *change)
    .await?;
    sqlx::query("DELETE FROM git_given WHERE connection_id = $1")
        .bind(id)
        .execute(change)
        .await?;
    Ok(())
}

fn client_secret(id: Uuid, owner: Uuid) -> String {
    format!("client secret of Git connection {id} of {owner}")
}

fn access(id: Uuid, owner: Uuid) -> String {
    format!("login of Git connection {id} of {owner}")
}

fn renewal(id: Uuid, owner: Uuid) -> String {
    format!("renewal of Git connection {id} of {owner}")
}

fn clone_login(id: Uuid) -> String {
    format!("login of clone {id}")
}

fn step_of(connection: Uuid, sign_in: Uuid) -> String {
    format!("step to Git connection {connection} in sign-in {sign_in}")
}
