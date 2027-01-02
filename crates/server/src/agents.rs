//! Talks to the agent daemons on hosts. Each has its own connection, which brings
//! everything that happens in its sessions and takes the prompts for them.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    convert::Infallible,
    fmt,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use anyhow::{Context, anyhow, bail};
use axum::body::Bytes;
use futures_util::future::join_all;
use http_body_util::{BodyExt, Full, Limited};
use hyper::{
    Request, Response, StatusCode,
    body::{Body, Incoming},
    client::conn::http1,
    header,
};
use hyper_util::rt::TokioIo;
use serde::Serialize;
use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool};
use swarm_protocol::v1::{self, end_terminals::Which, sandbox::Wanted};
use tokio::{
    sync::{Notify, mpsc, oneshot, watch},
    task::coop,
    time::{Instant, interval, sleep, sleep_until, timeout},
};
use uuid::Uuid;

use crate::{
    agent_models,
    agent_text::{self, AgentTexts},
    ai::{AiConnections, Dropped},
    background,
    bots::{
        self, Presence,
        code::{self, Code},
    },
    chatgpt, claude,
    claude_sign_in::{Daemon, which},
    comeback, direct,
    folders::Folders,
    history::{self, drop_prompts, lock_session},
    hosts::{Hosts, lock_host},
    identity::SignedIn,
    live::Live,
    next_model,
    plans::{self, Login},
    programs::daemon_knows,
    prompt_files::{PromptFiles, Ready},
    providers::Service,
    redact::Keys,
    repeated::Repeated,
    shared_calls::{self, SharedCalls, Wanted as WantedCall},
    sharing::{Returned, Sharing, is_for_team},
    sleep::FALLS_ASLEEP,
    stops,
    team::{self, Place},
    usage,
    vault::Secret,
};

const ANSWER_TIMEOUT: Duration = Duration::from_secs(20);
/// Daemons say something every 5 seconds.
const SILENCE_TIMEOUT: Duration = Duration::from_secs(20);
/// Finds what nobody announced, such as a sandbox that is ready now.
const DELIVER_EVERY: Duration = Duration::from_secs(2);
/// How long someone waits to hear that their key is gone everywhere.
const FORGET_TIMEOUT: Duration = Duration::from_secs(10);
/// How long signing someone in may take, which asks their AI service several things.
const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(90);
/// Why a prompt with files didn't start.
const NO_FILES_YET: &str = "The host of this machine can't give files to agents yet. Ask its \
    administrator to update the worker there, or send your prompt without files.";
const UNREADABLE_KEY: &str = "The server can't read the key of this AI connection any more, so the \
    agent never read this. Disconnect it and add it again. Then choose it in this session, and send \
    your prompt again.";
const LONGEST_LINE: usize = 4 * 1024 * 1024;
/// Comparing a large workspace takes time, and so does starting a daemon for it.
const CHANGES_TIMEOUT: Duration = Duration::from_secs(90);
const LARGEST_CHANGES: usize = 32 * 1024 * 1024;
const LARGEST_USAGE: usize = 512 * 1024;
/// One portion of one session at a time, so that no daemon can keep the server busy.
const COUNT_EVERY: Duration = Duration::from_millis(250);
/// A daemon that needs long to answer gets four times as long for everything else, up to this.
const LONGEST_COUNT_PAUSE: Duration = Duration::from_secs(5);
/// When to try again if counting failed. Each time takes twice as long as the last one.
const FIRST_RETRY: Duration = Duration::from_secs(5);
const SLOWEST_RETRY: Duration = Duration::from_secs(5 * 60);

/// For a host to give back the sandboxes of sessions that are newer than a restored backup.
const LONGEST_COMEBACK: Duration = Duration::from_secs(60);

/// For the rest that a deleted session used, before the next one gets its turn.
const LONGEST_COUNT_OF_DELETED: Duration = Duration::from_secs(10);
/// Once a host is connected, its deleted sessions wait no longer than this to be counted.
const MINUTES_TO_COUNT: i32 = 3;
/// And after this, a daemon that has nothing else to do goes, even if it never answered.
const MINUTES_TO_DELETE: i32 = 5;
const GIVE_UP_EVERY: Duration = Duration::from_secs(10);

const GIVE_BACK_EVERY: Duration = Duration::from_secs(1);
/// How long the server keeps what a shared tool returned for a daemon that is away.
const LONGEST_LOSS: Duration = Duration::from_secs(60);
/// How long an agent may take to start after something that has it do so. A subagent tells the
/// server that it is done just before the agent hears that, and starts again.
const STARTS_WITHIN: Duration = Duration::from_millis(500);

const SERVER_PROBLEM: &str = "The swarm's server had a problem. Try again later.";

#[derive(Clone)]
pub struct Agents(Arc<Inner>);

struct Inner {
    pool: PgPool,
    hosts: Hosts,
    ai: AiConnections,
    folders: Folders,
    files: PromptFiles,
    texts: AgentTexts,
    /// The daemons it is connected to.
    followed: Mutex<HashMap<Uuid, Arc<Followed>>>,
    live: Arc<Live>,
    sharing: Sharing,
    shared_calls: SharedCalls,
    /// For what agents ask about others of their plan.
    team: mpsc::Sender<team::Request>,
    /// The same for bots.
    code: mpsc::Sender<team::Request>,
    /// Whether there are any.
    bots: Presence,
    /// Changes when one is done or waits for its owner, so that another can go to work.
    done: watch::Sender<()>,
}

/// The version of the tools that a daemon has, and which of its sessions can write to others.
type Offered = ((usize, u64), Vec<Place>, Option<Code>);

#[derive(Default)]
struct Followed {
    /// There is more to deliver.
    more: Arc<Notify>,
    /// Some of its agents may have to stop, also while something else is delivered.
    stops: Notify,
    /// The sessions of which the database has everything that the daemon has.
    synced: Mutex<HashSet<Uuid>>,
    /// The AI connections whose keys it has. Nothing while that isn't certain.
    held: Mutex<Option<HashSet<Uuid>>>,
    /// The sessions whose agents began a turn that the server only heard of while it caught up.
    went_on: Mutex<HashSet<Uuid>>,
    /// The sessions that it stopped, and the last entry of each. The stop is over once the
    /// server has that too.
    stopped: Mutex<HashMap<Uuid, i64>>,
    /// The sessions whose usage may not be counted yet.
    uncounted: Mutex<VecDeque<Uuid>>,
    /// There is one more of them.
    used: Notify,
    /// The sessions whose agents may start any moment, and since when.
    starting: Mutex<HashMap<Uuid, Instant>>,
    /// Calls that its agents still wait for, but that the server doesn't know any more.
    lost_calls: Mutex<Vec<Uuid>>,
}

impl Followed {
    fn is_synced(&self, session: Uuid) -> bool {
        lock(&self.synced).contains(&session)
    }

    /// An agent may start now, although nothing says so yet. Once that is over, prompts that wait
    /// for another model get their turn.
    fn may_start(&self, session: Uuid) {
        let mut starting = lock(&self.starting);
        starting.retain(|_, since| since.elapsed() < STARTS_WITHIN);
        starting.insert(session, Instant::now());
        let more = self.more.clone();
        tokio::spawn(async move {
            sleep(STARTS_WITHIN).await;
            more.notify_one();
        });
    }

    fn is_starting(&self, session: Uuid) -> bool {
        let since = lock(&self.starting).get(&session).copied();
        since.is_some_and(|since| since.elapsed() < STARTS_WITHIN)
    }

    /// Whether an agent does nothing, as far as anyone can know.
    fn is_quiet(&self, session: Uuid) -> bool {
        self.is_synced(session) && !self.is_starting(session)
    }

    /// Has the usage of a session counted, before that of others.
    fn has_used(&self, session: Uuid) {
        let mut uncounted = lock(&self.uncounted);
        uncounted.retain(|one| *one != session);
        uncounted.push_front(session);
        self.used.notify_one();
    }

    async fn next_uncounted(&self) -> Uuid {
        loop {
            let next = lock(&self.uncounted).pop_front();
            match next {
                Some(session) => return session,
                None => self.used.notified().await,
            }
        }
    }
}

/// What is different in a sandbox since its session started. The daemon compares, but
/// everything in here comes from the sandbox.
#[derive(serde::Deserialize, Serialize)]
pub struct Changes {
    files: Vec<ChangedFile>,
    /// How many more files changed.
    more: u64,
    /// How many files `.gitignore` leaves out.
    ignored: u64,
}

#[derive(serde::Deserialize, Serialize)]
struct ChangedFile {
    path: String,
    kind: ChangeKind,
    added: u64,
    removed: u64,
    /// Lines that start with `+`, `-`, a space or `@@`. Missing if the note says why.
    patch: Option<String>,
    note: Option<String>,
}

#[derive(serde::Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum ChangeKind {
    New,
    Changed,
    Deleted,
}

#[derive(Clone, sqlx::FromRow)]
struct Agent {
    id: Uuid,
    host_id: Uuid,
    owner_id: Uuid,
}

/// A daemon that may have the key of an AI connection.
#[derive(sqlx::FromRow)]
pub struct KeyHolder {
    pub agent: Uuid,
    pub host: Uuid,
    /// Of a session there, to tell its owner.
    pub machine: String,
}

/// A session whose agent has to stop.
#[derive(sqlx::FromRow)]
struct Stopping {
    id: Uuid,
    sandbox_id: Option<Uuid>,
    /// Prompts that may not have arrived.
    prompts: Vec<String>,
    /// The number of the last entry that the server has.
    last: i64,
}

/// A session that its owner deleted, but not its daemon yet.
#[derive(sqlx::FromRow)]
struct Deleted {
    id: Uuid,
    sandbox_id: Option<Uuid>,
    folder: Option<String>,
    /// Whether to count first what it used.
    counts: bool,
}

/// The connections a daemon needs, and the models used with each.
type Needed = Vec<(Uuid, Vec<String>)>;

/// What a daemon was given last.
#[derive(PartialEq)]
struct Given {
    needed: Needed,
    /// Those of them that have a key. The others lost it, or never had one.
    with_key: Vec<Uuid>,
    /// Its logins that it may use.
    plans: Vec<Login>,
    shared: Option<agent_models::Given>,
}

impl Given {
    /// Whether the daemon can use this AI connection with this model, or its login of a plan.
    fn has(&self, id: Uuid, model: &str, login: Option<Uuid>) -> bool {
        if let Some(login) = login {
            return self.plans.iter().any(|plan| plan.id == login);
        }
        let mut needed = self.needed.iter();
        needed.any(|(one, models)| *one == id && models.iter().any(|one| one == model))
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Agents {
    pub fn new(
        pool: PgPool,
        hosts: Hosts,
        ai: AiConnections,
        files: PromptFiles,
        team: mpsc::Sender<team::Request>,
        code: mpsc::Sender<team::Request>,
        bots: Presence,
    ) -> Self {
        let live = Arc::<Live>::default();
        let sharing = Sharing::default();
        let shared_calls =
            SharedCalls::new(pool.clone(), ai.clone(), live.clone(), sharing.clone());
        Self(Arc::new(Inner {
            live,
            sharing,
            shared_calls,
            team,
            code,
            bots,
            folders: Folders::new(pool.clone(), hosts.clone()),
            texts: AgentTexts::new(pool.clone(), hosts.clone()),
            pool,
            hosts,
            ai,
            files,
            followed: Mutex::default(),
            done: watch::Sender::default(),
        }))
    }

    /// Says whenever another agent may be able to go to work in a sandbox.
    pub fn done(&self) -> watch::Receiver<()> {
        self.0.done.subscribe()
    }

    /// What has to stay out of a person's sessions.
    pub async fn keys(&self, owner: Uuid) -> anyhow::Result<Keys> {
        let mut keys = Keys::default();
        keys.add(self.0.ai.keys(owner).await?);
        Ok(keys)
    }

    /// Forgets the key of an AI connection whose service needs none. The person's agents go on
    /// without it, and their daemons hear that at once.
    pub async fn drop_key(&self, by: &SignedIn, connection: Uuid) -> sqlx::Result<Dropped> {
        let dropped = self.0.ai.drop_key(by, connection).await?;
        let hosts: Vec<Uuid> = sqlx::query_scalar(
            "SELECT DISTINCT host_id FROM agents WHERE owner_id = $1 AND reported = 'running'",
        )
        .bind(by.user_id)
        .fetch_all(&self.0.pool)
        .await?;
        for host in hosts {
            self.look(host).await?;
        }
        Ok(dropped)
    }

    /// Whether the database has everything that an agent did in a session. Only certain
    /// while its host is connected.
    pub fn is_synced(&self, agent: Uuid, session: Uuid) -> bool {
        let followed = lock(&self.0.followed);
        let followed = followed.get(&agent);
        followed.is_some_and(|followed| followed.is_synced(session))
    }

    /// Waits a while until these daemons don't have an AI connection any more that was just
    /// deleted. Returns the machines where that isn't certain.
    pub async fn wait_until_forgotten(
        &self,
        connection: Uuid,
        mut holders: Vec<KeyHolder>,
    ) -> sqlx::Result<Vec<String>> {
        let deadline = Instant::now() + FORGET_TIMEOUT;
        loop {
            let ids: Vec<Uuid> = holders.iter().map(|one| one.agent).collect();
            let running: Vec<Uuid> = sqlx::query_scalar(
                "SELECT id FROM agents WHERE id = ANY($1) AND reported = 'running'",
            )
            .bind(ids)
            .fetch_all(&self.0.pool)
            .await?;
            holders
                .retain(|one| running.contains(&one.agent) && !self.has_forgotten(one, connection));
            let online = |one: &KeyHolder| self.0.hosts.is_online(one.host);
            if !holders.iter().any(online) || Instant::now() > deadline {
                let mut machines: Vec<_> = holders.into_iter().map(|one| one.machine).collect();
                machines.sort();
                machines.dedup();
                return Ok(machines);
            }
            sleep(Duration::from_millis(50)).await;
        }
    }

    fn has_forgotten(&self, holder: &KeyHolder, connection: Uuid) -> bool {
        let followed = lock(&self.0.followed);
        followed.get(&holder.agent).is_some_and(|followed| {
            let held = lock(&followed.held);
            held.as_ref()
                .is_some_and(|held| !held.contains(&connection))
        })
    }

    /// What happens in all sessions right now.
    pub fn live(&self) -> &Arc<Live> {
        &self.0.live
    }

    /// What agents are told about where they work.
    pub fn texts(&self) -> &AgentTexts {
        &self.0.texts
    }

    /// The tools that people share from their devices.
    pub fn sharing(&self) -> &Sharing {
        &self.0.sharing
    }

    /// Has the shared tools that a session uses look at once whether they may go on.
    pub fn check_shared_calls(&self, session: Uuid) {
        self.0.shared_calls.look(session);
    }

    /// Compares the workspace of a session with how it started, or says why it can't.
    pub async fn changes(
        &self,
        session: Uuid,
        sandbox: Uuid,
        folder: Option<&str>,
    ) -> anyhow::Result<Result<Changes, String>> {
        let agent: Agent = sqlx::query_as(
            "SELECT a.id, host_id, a.owner_id FROM agents a JOIN sessions s ON agent_id = a.id
             WHERE s.id = $1",
        )
        .bind(session)
        .fetch_one(&self.0.pool)
        .await?;
        let path = format!("sessions/{session}/changes");
        let body = json!({ "sandbox": sandbox, "folder": folder });
        let ask = async {
            // It may still have to start.
            let answer = loop {
                match self.0.send(&agent, &path, &body).await {
                    Ok(answer) => break answer,
                    Err(_) => sleep(Duration::from_secs(1)).await,
                }
            };
            let status = answer.status();
            Ok::<_, anyhow::Error>((status, read(answer, LARGEST_CHANGES).await?))
        };
        let (status, body) = timeout(CHANGES_TIMEOUT, ask)
            .await
            .context("comparing took too long")??;
        // The daemon only knows the keys that its agents use right now.
        let keys = self.keys(agent.owner_id).await?;
        if status == StatusCode::CONFLICT {
            let answer: Value = serde_json::from_slice(&body)?;
            let problem = keys.remove(answer["problem"].as_str().unwrap_or_default());
            return Ok(Err(problem.chars().take(300).collect()));
        }
        if status != StatusCode::OK {
            bail!("it answered with {status}");
        }
        let mut changes: Changes = serde_json::from_slice(&body)?;
        for file in &mut changes.files {
            file.path = keys.remove(&file.path);
            for text in [&mut file.patch, &mut file.note] {
                *text = text.take().map(|text| keys.remove(&text));
            }
        }
        Ok(Ok(changes))
    }

    /// Asks a daemon something about signing its owner in to a plan. Nothing of that is logged
    /// here.
    pub async fn sign_in(&self, agent: Uuid, path: &str, body: &Value) -> anyhow::Result<Value> {
        let agent: Agent = sqlx::query_as("SELECT id, host_id, owner_id FROM agents WHERE id = $1")
            .bind(agent)
            .fetch_one(&self.0.pool)
            .await?;
        let ask = async {
            let answer = self.0.send(&agent, path, body).await?;
            let status = answer.status();
            if status != StatusCode::OK {
                bail!(Unwilling(status));
            }
            read(answer, LONGEST_LINE).await
        };
        let answer = timeout(SIGN_IN_TIMEOUT, ask).await;
        let answer = answer.context("it took too long")??;
        serde_json::from_slice(&answer).map_err(|_| damaged())
    }

    /// While a host is connected, deletes its daemons that only have deleted sessions, but can't
    /// count or delete those. Nothing of a session may stay because of its numbers. Problems
    /// with that never end the connection.
    pub async fn delete_late(&self, host: Uuid) -> Infallible {
        let mut again = interval(GIVE_UP_EVERY);
        loop {
            again.tick().await;
            if let Err(error) = self.give_up(host).await {
                tracing::warn!(%host, %error, "couldn't delete agent daemons that don't answer");
            }
        }
    }

    async fn give_up(&self, host: Uuid) -> sqlx::Result<()> {
        if self.0.hosts.are_closed().await? {
            return Ok(());
        }
        let late = "SELECT DISTINCT agent_id FROM deleted_sessions JOIN agents a ON a.id = agent_id
             WHERE host_id = $1 AND uncounted AND waits_since < now() - make_interval(mins => $2)";
        let late = sqlx::query_scalar(late).bind(host).bind(MINUTES_TO_DELETE);
        let late: Vec<Uuid> = late.fetch_all(&self.0.pool).await?;
        for agent in late {
            let mut change = self.0.pool.begin().await?;
            // The host's heartbeats wait for this change.
            sqlx::query("SET LOCAL statement_timeout = '2s'")
                .execute(&mut *change)
                .await?;
            lock_host(&mut change, host).await?;
            sqlx::query("UPDATE deleted_sessions SET uncounted = false WHERE agent_id = $1")
                .bind(agent)
                .execute(&mut *change)
                .await?;
            let gone = delete_unneeded(&mut change, agent).await?;
            change.commit().await?;
            self.0.hosts.sync(host);
            tracing::warn!(%agent, gone, "an agent daemon didn't say in time what deleted sessions used");
        }
        Ok(())
    }

    /// Connects to every daemon that runs on a host, and delivers what waits for it. Also
    /// deletes what their sessions left there.
    pub async fn look(&self, host: Uuid) -> sqlx::Result<()> {
        let running: Vec<Agent> = sqlx::query_as(
            "SELECT id, host_id, owner_id FROM agents WHERE host_id = $1 AND reported = 'running'",
        )
        .bind(host)
        .fetch_all(&self.0.pool)
        .await?;
        for agent in running {
            let mut followed = lock(&self.0.followed);
            if let Some(followed) = followed.get(&agent.id) {
                followed.more.notify_one();
                followed.stops.notify_one();
                continue;
            }
            let new = Arc::new(Followed::default());
            followed.insert(agent.id, new.clone());
            let inner = self.0.clone();
            tokio::spawn(async move {
                if let Err(error) = inner.follow(&agent, &new).await {
                    let error = format!("{error:#}");
                    tracing::info!(agent = %agent.id, error, "lost an agent daemon");
                }
                lock(&inner.followed).remove(&agent.id);
            });
        }
        self.0.folders.look(host).await
    }
}

/// A daemon that runs, but doesn't do what it was asked, such as an older one.
#[derive(Debug)]
pub struct Unwilling(StatusCode);

impl fmt::Display for Unwilling {
    fn fmt(&self, out: &mut fmt::Formatter) -> fmt::Result {
        write!(out, "it answered with {}", self.0)
    }
}

impl std::error::Error for Unwilling {}

/// Instead of the reason, which can quote the answer.
fn damaged() -> anyhow::Error {
    anyhow!("it sent something damaged")
}

fn log_unseen_logins<T>(agent: &Agent, checked: &anyhow::Result<T>, logged: &mut Repeated) {
    if let Err(error) = checked
        && let Some(error) = logged.news(error, Instant::now())
    {
        tracing::warn!(agent = %agent.id, error, "can't see yet which logins an agent daemon has, trying again");
    }
}

fn log_unseen_sessions<T>(agent: &Agent, found: &anyhow::Result<T>, logged: &mut Repeated) {
    if let Err(error) = found
        && let Some(error) = logged.news(error, Instant::now())
    {
        tracing::warn!(agent = %agent.id, error, "can't see yet which sessions an agent daemon has, trying again");
    }
}

impl Inner {
    /// Ends when the connection does. The next look connects again.
    async fn follow(self: &Arc<Self>, agent: &Agent, followed: &Followed) -> anyhow::Result<()> {
        // Before it has any keys, so that nothing goes on in a deleted session.
        self.delete(agent, true).await;
        // Also before it hears of any plan, so that nobody signs in at the same time.
        let mut checked = self.check_logins(agent).await;
        let mut checks = Repeated::default();
        log_unseen_logins(agent, &checked, &mut checks);
        // And before it has any keys, because some may have to stop.
        let began = Instant::now();
        let mut found = self.find_sessions(agent, began).await;
        let mut searches = Repeated::default();
        log_unseen_sessions(agent, &found, &mut searches);
        let deleting = async {
            loop {
                sleep(DELIVER_EVERY).await;
                self.delete(agent, false).await;
                // People can work with it meanwhile. A plan is saved here before anyone signs in
                // to it, so this never takes a new login for an unknown one.
                if !matches!(checked, Ok(true)) {
                    checked = self.check_logins(agent).await;
                    log_unseen_logins(agent, &checked, &mut checks);
                }
                if !matches!(found, Ok(comeback::Taken { all: true, .. })) {
                    found = self.find_sessions(agent, began).await;
                    log_unseen_sessions(agent, &found, &mut searches);
                    if matches!(found, Ok(comeback::Taken { added: true, .. })) {
                        // The next connection follows them too.
                        self.hosts.sync(agent.host_id);
                        return;
                    }
                }
            }
        };
        tokio::select! {
            ended = self.listen(agent, followed) => ended,
            () = deleting => Ok(()),
            () = self.count(agent, followed) => Ok(()),
        }
    }

    /// Asks for the usage of sessions, one after the other. Nothing else waits for that.
    async fn count(&self, agent: &Agent, followed: &Followed) {
        // Those that failed, with the time of the next try and the pause before it.
        let mut failed: HashMap<Uuid, (Instant, Duration)> = HashMap::new();
        loop {
            let next = failed.iter().min_by_key(|(_, (at, _))| *at);
            let next = next.map(|(session, (at, _))| (*session, *at));
            let session = tokio::select! {
                () = sleep_until(next.map_or_else(Instant::now, |(_, at)| at)), if next.is_some() => {
                    next.expect("there is one").0
                }
                session = followed.next_uncounted() => session,
            };
            // The next try counts everything that it used until then.
            if failed
                .get(&session)
                .is_some_and(|(at, _)| *at > Instant::now())
            {
                continue;
            }
            let began = Instant::now();
            match self.count_one(agent, session, None).await {
                Ok(more) => {
                    failed.remove(&session);
                    if more {
                        lock(&followed.uncounted).push_back(session);
                    }
                }
                Err(error) => {
                    let pause = match failed.get(&session) {
                        Some((_, pause)) => (*pause * 2).min(SLOWEST_RETRY),
                        None => {
                            let error = format!("{error:#}");
                            tracing::warn!(%session, error, "can't count what a session used, trying again");
                            FIRST_RETRY
                        }
                    };
                    failed.insert(session, (Instant::now() + pause, pause));
                }
            }
            let pause = (began.elapsed() * 4).clamp(COUNT_EVERY, LONGEST_COUNT_PAUSE);
            sleep(pause).await;
        }
    }

    /// Returns whether there is more. If the session is `deleted`, that says whether its work
    /// still has to end first.
    async fn count_one(
        &self,
        agent: &Agent,
        session: Uuid,
        deleted: Option<bool>,
    ) -> anyhow::Result<bool> {
        let before = usage::counted(&self.pool, session).await?;
        let path = format!("sessions/{session}/usage");
        let body = json!({ "counted": before, "end": deleted.unwrap_or(false) });
        let answer = self.ask(agent, &path, &body).await?;
        if !answer.status().is_success() {
            bail!("it answered with {}", answer.status());
        }
        let answer = timeout(ANSWER_TIMEOUT, read(answer, LARGEST_USAGE)).await??;
        let portion: usage::Portion = serde_json::from_slice(&answer)?;
        let more = portion.more;
        usage::add(
            &self.pool,
            agent.owner_id,
            agent.id,
            session,
            &before,
            portion,
            deleted.is_some(),
        )
        .await?;
        Ok(more)
    }

    async fn listen(self: &Arc<Self>, agent: &Agent, followed: &Followed) -> anyhow::Result<()> {
        // Those of connections that end in the meantime stay in here, because the agent may
        // still repeat them.
        let mut keys = Keys::default();
        keys.add(self.ai.keys(agent.owner_id).await?);
        // It may still have keys from before the server lost it.
        let mut sent = None;
        let mut offered = None;
        let mut offers = self.sharing.changes();
        let positions: Vec<(Uuid, i64)> = sqlx::query_as(
            "SELECT id, coalesce((SELECT max(source) FROM session_entries WHERE session_id = s.id), 0)
             FROM sessions s WHERE agent_id = $1 AND NOT lost",
        )
        .bind(agent.id)
        .fetch_all(&self.pool)
        .await?;
        let mut known: HashSet<Uuid> = positions.iter().map(|(id, _)| *id).collect();
        let asked: Vec<Uuid> = known.iter().copied().collect();
        let mut comes_back = comeback::needs(&self.pool, agent.id).await?.is_some();
        let positions: HashMap<Uuid, i64> = positions.into_iter().collect();
        let mut lines = Lines::new(self.ask(agent, "follow", &positions).await?);
        // It may have worked without the server.
        lock(&followed.uncounted).extend(&known);
        followed.used.notify_one();
        let mut heard = Instant::now();
        let mut deliver = interval(DELIVER_EVERY);
        let mut changes = self.hosts.access_changes();
        loop {
            tokio::select! {
                line = lines.next() => {
                    let Some(line) = line? else {
                        return Ok(());
                    };
                    heard = Instant::now();
                    self.receive(agent, followed, &mut known, &keys, &line).await?;
                }
                () = followed.more.notified() => {
                    self.offer_tools(agent, &mut offered).await?;
                    self.deliver(agent, followed, &mut keys, &mut sent).await?;
                    deliver.reset();
                }
                // Its owner may have lost access. Waiting until the host reports that the sandbox
                // stopped would give the agent time to say one thing more.
                Ok(()) = changes.changed() => {
                    self.deliver(agent, followed, &mut keys, &mut sent).await?;
                    deliver.reset();
                }
                _ = offers.changed() => self.offer_tools(agent, &mut offered).await?,
                _ = deliver.tick() => {
                    if heard.elapsed() > SILENCE_TIMEOUT {
                        bail!("it stopped answering");
                    }
                    if comes_back {
                        let synced: Vec<Uuid> = lock(&followed.synced).iter().copied().collect();
                        if comeback::is_over(&self.pool, agent.id, &asked, &synced).await? {
                            comes_back = false;
                            // It may have run only for this.
                            self.hosts.sync(agent.host_id);
                        }
                    }
                    self.offer_tools(agent, &mut offered).await?;
                    self.deliver(agent, followed, &mut keys, &mut sent).await?;
                    // However long that took, what the daemon says gets its turn too.
                    deliver.reset();
                }
            }
        }
    }

    /// Has a daemon delete its part of sessions that are gone here. Those that fail stay
    /// for the next time, and so do those that still have a lot to count. At `first`, everything
    /// else waits for this.
    async fn delete(&self, agent: &Agent, first: bool) {
        let deleted: Vec<Deleted> = sqlx::query_as(
            "SELECT id, sandbox_id, folder,
                 uncounted AND waits_since > now() - make_interval(mins => $2) AS counts
             FROM deleted_sessions WHERE agent_id = $1 ORDER BY waits_since, id",
        )
        .bind(agent.id)
        .bind(MINUTES_TO_COUNT)
        .fetch_all(&self.pool)
        .await
        .unwrap_or_default();
        let mut done = false;
        let mut can_count = true;
        for session in deleted {
            if session.counts && can_count {
                match self.count_deleted(agent, session.id, first).await {
                    Ok(true) => {}
                    Ok(false) => continue,
                    Err(error) => {
                        // The others would only wait for the same problem.
                        can_count = false;
                        let error = format!("{error:#}");
                        tracing::warn!(session = %session.id, error, "can't count what a deleted session used, deleting it without");
                    }
                }
            }
            match self.delete_one(agent, &session).await {
                Ok(()) => done = true,
                Err(error) => {
                    let error = format!("{error:#}");
                    tracing::warn!(session = %session.id, error, "can't delete a session on its host yet");
                }
            }
        }
        if done {
            // It may have run only for this.
            self.hosts.sync(agent.host_id);
            if let Err(error) = self.folders.look(agent.host_id).await {
                tracing::warn!(%error, "can't look for folders to delete");
            }
        }
    }

    /// Ends the work of a deleted session and counts what it used. Returns whether that is all.
    async fn count_deleted(
        &self,
        agent: &Agent,
        session: Uuid,
        first: bool,
    ) -> anyhow::Result<bool> {
        let began = Instant::now();
        let mut end = true;
        while self.count_one(agent, session, Some(end)).await? {
            if first || began.elapsed() > LONGEST_COUNT_OF_DELETED {
                return Ok(false);
            }
            end = false;
            sleep(COUNT_EVERY).await;
        }
        Ok(true)
    }

    async fn delete_one(&self, agent: &Agent, session: &Deleted) -> anyhow::Result<()> {
        let path = format!("sessions/{}/remove", session.id);
        let body = json!({ "sandbox": session.sandbox_id, "folder": session.folder });
        let status = self.ask(agent, &path, &body).await?.status();
        if !status.is_success() {
            bail!("it answered with {status}");
        }
        let mut change = self.pool.begin().await?;
        // Nobody starts a session with this daemon in the meantime.
        lock_host(&mut change, agent.host_id).await?;
        for forget in [
            "DELETE FROM deleted_sessions WHERE id = $1",
            "DELETE FROM usage_counted WHERE session_id = $1",
        ] {
            sqlx::query(forget)
                .bind(session.id)
                .execute(&mut *change)
                .await?;
        }
        delete_unneeded(&mut change, agent.id).await?;
        change.commit().await?;
        Ok(())
    }

    /// Gives a daemon the tools that its owner shares, if they are others than before.
    async fn offer_tools(
        &self,
        agent: &Agent,
        offered: &mut Option<Offered>,
    ) -> anyhow::Result<()> {
        let owner = agent.owner_id;
        let devices = self.sharing.devices(owner);
        if !devices.is_empty() {
            let signed_in: Vec<Uuid> = sqlx::query_scalar(
                "SELECT id FROM current_sign_ins WHERE id = ANY($1) AND user_id = $2",
            )
            .bind(&devices)
            .bind(owner)
            .fetch_all(&self.pool)
            .await?;
            for device in devices.iter().filter(|one| !signed_in.contains(one)) {
                self.sharing.forget(owner, *device);
            }
        }
        let version = self.sharing.version(owner);
        let places = match self.hosts.knows_teams(agent.host_id, owner).await? {
            true => team::places(&self.pool, agent.id).await?,
            false => Vec::new(),
        };
        // Only what a bot may do now.
        let code: Option<Code> = if self.bots.is_there() {
            sqlx::query_scalar(
                "SELECT code FROM bots JOIN bot_apps ON bot = id AND private_key IS NOT NULL
                 WHERE id = $1 AND person IS NOT NULL",
            )
            .bind(owner)
            .fetch_optional(&self.pool)
            .await?
        } else {
            None
        };
        let now = Some((version, places, code));
        if *offered == now {
            return Ok(());
        }
        let mut tools = self.sharing.offers(owner);
        tools.extend(now.iter().flat_map(|(_, places, _)| team::offers(places)));
        tools.extend(code.into_iter().flat_map(code::offers));
        let body = json!({ "tools": tools });
        let answer = self.ask(agent, "tools", &body).await?;
        if !answer.status().is_success() {
            bail!("it refused the shared tools");
        }
        *offered = now;
        Ok(())
    }

    /// Lets an agent use a shared tool, in the background.
    fn use_shared(self: &Arc<Self>, agent: &Agent, session: Uuid, wanted: WantedCall) {
        let whose = shared_calls::Agent {
            id: agent.id,
            owner: agent.owner_id,
        };
        let call = wanted.id;
        if !self.shared_calls.begin(whose, session, call) {
            return;
        }
        let (inner, agent) = (self.clone(), agent.clone());
        tokio::spawn(async move {
            let returned = match inner.has_key(whose.owner, &wanted.input).await {
                Ok(true) => Returned::problem(shared_calls::HAS_KEY),
                Ok(false) if is_for_team(wanted.device) => inner.ask_team(session, wanted).await,
                Ok(false) => inner.shared_calls.run(whose, session, wanted).await,
                Err(error) => {
                    let error = format!("{error:#}");
                    tracing::warn!(error, "can't look for keys in a call of a shared tool");
                    Returned::problem(SERVER_PROBLEM)
                }
            };
            let mut away_since = None;
            // Tries again for as long as the agent waits.
            while inner.shared_calls.is_going(agent.id, call)
                && (inner.has_to_stop(&agent, Some(session)).await
                    || !inner.give_back(&agent, call, &returned).await)
            {
                if lock(&inner.followed).contains_key(&agent.id) {
                    away_since = None;
                } else if away_since.get_or_insert_with(Instant::now).elapsed() > LONGEST_LOSS {
                    // Once it is back, it asks about this and hears that nobody knows.
                    break;
                }
                sleep(GIVE_BACK_EVERY).await;
            }
            inner.shared_calls.finish(agent.id, call);
        });
    }

    /// Has a tool do something that needs no device, see `team.rs`.
    async fn ask_team(&self, from: Uuid, WantedCall { tool, input, .. }: WantedCall) -> Returned {
        let (answer, answered) = oneshot::channel();
        let request = team::Request {
            from,
            tool,
            input,
            answer,
        };
        let answers = if code::is_tool(&request.tool) {
            &self.code
        } else {
            &self.team
        };
        let sent = answers.send(request).await.is_ok();
        let returned = if sent { answered.await.ok() } else { None };
        returned.unwrap_or_else(|| Returned::problem(SERVER_PROBLEM))
    }

    /// Whether what an agent wants to send elsewhere has any of its owner's keys in it. Taking them
    /// out would have a tool do something else, and nobody would know.
    async fn has_key(&self, owner: Uuid, input: &Value) -> anyhow::Result<bool> {
        let mut keys = Keys::default();
        keys.add(self.ai.keys(owner).await?);
        Ok(keys.has_any(input))
    }

    /// Hands over what a shared tool returned. Returns whether the daemon has it.
    async fn give_back(&self, agent: &Agent, call: Uuid, returned: &Returned) -> bool {
        let given = self.ask(agent, &format!("calls/{call}"), returned).await;
        given.is_ok_and(|answer| answer.status().is_success())
    }

    /// Whether this session, or any of a daemon, still has to stop. The answer to a call looks to
    /// an agent like any other, so it would take one more step before the stop arrives. The stop
    /// itself ends its calls.
    async fn has_to_stop(&self, agent: &Agent, session: Option<Uuid>) -> bool {
        let found = sqlx::query(
            "SELECT 1 FROM sessions WHERE agent_id = $1 AND ($2::uuid IS NULL OR id = $2)
                 AND stopping AND NOT lost LIMIT 1",
        )
        .bind(agent.id)
        .bind(session)
        .fetch_optional(&self.pool)
        .await;
        // It waits if nobody can tell.
        !matches!(found, Ok(None))
    }

    /// After a daemon was away, answers the calls that the server forgot. Doing one again could
    /// do something twice. Nobody knows any more which session one belongs to, so all wait until
    /// those that have to stop have done so. After a restore, that can also be one that the server
    /// doesn't know yet.
    async fn answer_lost_calls(&self, agent: &Agent, followed: &Followed) -> anyhow::Result<()> {
        let calls = lock(&followed.lost_calls).clone();
        if calls.is_empty() {
            return Ok(());
        }
        // First, because those that it finds have to stop too.
        let needs = comeback::needs(&self.pool, agent.id).await?;
        if needs == Some(comeback::Needs::Sessions) || self.has_to_stop(agent, None).await {
            return Ok(());
        }
        for call in calls {
            let returned = Returned::problem(
                "The swarm's server lost this call. Nobody knows whether it happened, so check \
                 that before you try again.",
            );
            if !self.give_back(agent, call, &returned).await {
                // The next connection starts with this again.
                bail!("it can't take back a call that was lost");
            }
            lock(&followed.lost_calls).retain(|lost| *lost != call);
        }
        Ok(())
    }

    async fn receive(
        self: &Arc<Self>,
        agent: &Agent,
        followed: &Followed,
        known: &mut HashSet<Uuid>,
        keys: &Keys,
        line: &[u8],
    ) -> anyhow::Result<()> {
        let Ok(Value::Object(mut entry)) = serde_json::from_slice(line) else {
            tracing::warn!(agent = %agent.id, "an agent daemon sent something damaged");
            return Ok(());
        };
        let session = entry.remove("session");
        let session = session.and_then(|id| Uuid::parse_str(id.as_str()?).ok());
        let number = entry.remove("n").and_then(|number| number.as_i64());
        if session.is_none() && entry.get("type") == Some(&json!("plan")) {
            let mut told = Value::Object(entry);
            keys.clean(&mut told);
            plans::heard(&self.pool, agent.id, &told).await?;
            // Prompts may wait for that.
            followed.more.notify_one();
            return Ok(());
        }
        if session.is_none() && entry.get("type") == Some(&json!("calling")) {
            let ids = entry.remove("ids").unwrap_or_default();
            let waiting: Vec<Uuid> = serde_json::from_value(ids).unwrap_or_default();
            // This also ends the calls that the daemon forgot.
            *lock(&followed.lost_calls) = self.shared_calls.compare(agent.id, &waiting);
            followed.more.notify_one();
            return Ok(());
        }
        // Others only say that it is still there.
        let Some(session) = session else {
            return Ok(());
        };
        // It can only speak for its own sessions. Their owners may have deleted one since,
        // which matters for what is kept outside of the database.
        if !known.contains(&session) || entry.get("type") == Some(&json!("writing")) {
            let owned = sqlx::query("SELECT 1 FROM sessions WHERE id = $1 AND agent_id = $2")
                .bind(session)
                .bind(agent.id)
                .fetch_optional(&self.pool)
                .await?;
            if owned.is_none() {
                return Ok(());
            }
            known.insert(session);
        }
        let mut entry = Value::Object(entry);
        if number.is_none() && entry["type"] == "call" {
            match serde_json::from_value(entry) {
                Ok(wanted) => self.use_shared(agent, session, wanted),
                Err(_) => tracing::warn!(agent = %agent.id, "an agent daemon sent a damaged call"),
            }
            return Ok(());
        }
        if number.is_none() && entry["type"] == "call-over" {
            let call = entry["id"].as_str().and_then(|id| id.parse().ok());
            if let Some(call) = call {
                self.shared_calls.end(agent.id, call);
            }
            return Ok(());
        }
        // A key can be split between their parts, so these are cleaned as a whole.
        if number.is_none() && (entry["type"] == "writing" || entry["type"] == "more") {
            self.live.write(session, &entry, keys);
            return Ok(());
        }
        keys.clean(&mut entry);
        let kind = entry["type"].as_str().unwrap_or_default();
        let done = ["ended", "helping", "asks"].contains(&kind);
        let added = match (number, entry["type"].as_str().unwrap_or_default()) {
            (Some(number), _) => {
                let kind = entry["type"].as_str().unwrap_or_default().to_owned();
                let added = history::store(&self.pool, session, number, entry).await?;
                match &*kind {
                    "prompt" => followed.may_start(session),
                    "started" if !followed.is_synced(session) => {
                        lock(&followed.went_on).insert(session);
                    }
                    // A prompt that came right at the end gets a turn of its own.
                    "ended" if followed.is_starting(session) => followed.may_start(session),
                    "ended" => self.wake_for_model(followed, session).await?,
                    _ => {}
                }
                let waits_for = lock(&followed.stopped).get(&session).copied();
                if waits_for.is_some_and(|last| number >= last) {
                    followed.more.notify_one();
                }
                added
            }
            (None, "helping") => {
                let helping = entry["helping"] == true;
                let change = format!(
                    "UPDATE sessions SET helping = $2,
                         active_at = CASE WHEN {FALLS_ASLEEP} THEN active_at ELSE now() END
                     WHERE id = $1 AND helping <> $2 AND NOT ($2 AND {FALLS_ASLEEP})"
                );
                let changed = sqlx::query(sqlx::AssertSqlSafe(change))
                    .bind(session)
                    .bind(helping)
                    .execute(&self.pool)
                    .await?;
                if changed.rows_affected() > 0 && !helping {
                    followed.may_start(session);
                }
                Vec::new()
            }
            (None, "commands") => {
                // The daemon says this right after everything that happened before.
                let went_on = lock(&followed.went_on).remove(&session);
                background::save(&self.pool, session, entry, went_on).await?;
                Vec::new()
            }
            (None, "asks" | "settled" | "asking") => {
                let heard = history::question(&self.pool, session, entry).await?;
                if heard.answered {
                    followed.more.notify_one();
                }
                heard.added
            }
            (None, "synced") => {
                sqlx::query("UPDATE sessions SET behind = false WHERE id = $1 AND behind")
                    .bind(session)
                    .execute(&self.pool)
                    .await?;
                lock(&followed.synced).insert(session);
                if self.bots.is_there() {
                    bots::note_old(&self.pool, session).await?;
                }
                self.wake_for_model(followed, session).await?;
                Vec::new()
            }
            (None, "used") => {
                followed.has_used(session);
                // Subagents have no entries here, so this is all that tells how long they work. What
                // the agent does itself has entries. For it, this may only be about a title.
                let use_it = format!(
                    "UPDATE sessions SET active_at = now() WHERE id = $1 AND helping
                         AND active_at < now() - interval '1 minute' AND NOT {FALLS_ASLEEP}"
                );
                sqlx::query(sqlx::AssertSqlSafe(use_it))
                    .bind(session)
                    .execute(&self.pool)
                    .await?;
                Vec::new()
            }
            (None, "copied") => {
                // It takes the first prompt now.
                followed.more.notify_one();
                Vec::new()
            }
            (None, "restarted") => {
                // It takes new prompts from now on.
                followed.more.notify_one();
                let memory = entry["outOfMemory"] == true;
                stops::stopped_by_restart(&self.pool, session, memory).await?;
                Vec::new()
            }
            (None, "lost") => {
                history::lose(&self.pool, session).await?;
                Vec::new()
            }
            _ => Vec::new(),
        };
        self.live.tell(session, added);
        if done {
            self.done.send_replace(());
        }
        Ok(())
    }

    /// Has prompts delivered that waited until this agent was done, to go on with another model.
    async fn wake_for_model(&self, followed: &Followed, session: Uuid) -> sqlx::Result<()> {
        if next_model::is_waiting(&self.pool, session).await? {
            followed.more.notify_one();
        }
        Ok(())
    }

    /// Stops agents that shouldn't go on. Comes before anything newer is delivered, so doing
    /// it again can't stop more than that. Those that fail stay for the next time, so that
    /// one of them can't hold up the others. Returns whether any stopped.
    async fn deliver_stops(
        &self,
        agent: &Agent,
        followed: &Followed,
        keys: &Keys,
    ) -> anyhow::Result<bool> {
        let stopping = self.stopping(agent).await?;
        // What happened before comes first.
        let ready = stopping.iter().filter(|one| followed.is_synced(one.id));
        let stops = join_all(ready.map(|one| self.stop(agent, followed, one, keys))).await;
        let mut stopped_any = false;
        for stopped in stops {
            match stopped {
                Ok(stopped) => stopped_any |= stopped,
                Err(error) => {
                    let error = format!("{error:#}");
                    tracing::warn!(agent = %agent.id, error, "can't stop an agent yet");
                }
            }
        }
        // Nothing more is on its way that could repeat them.
        sqlx::query(
            "DELETE FROM ended_ai_keys WHERE agent_id = $1 AND NOT EXISTS (
                 SELECT 1 FROM sessions WHERE agent_id = $1 AND stopping AND NOT lost)",
        )
        .bind(agent.id)
        .execute(&self.pool)
        .await?;
        Ok(stopped_any)
    }

    async fn stopping(&self, agent: &Agent) -> sqlx::Result<Vec<Stopping>> {
        sqlx::query_as(
            "SELECT id, sandbox_id,
                 ARRAY(SELECT id FROM session_prompts p WHERE p.session_id = s.id AND sent)
                     AS prompts,
                 coalesce((SELECT max(source) FROM session_entries WHERE session_id = s.id), 0)
                     AS last
             FROM sessions s WHERE agent_id = $1 AND stopping AND NOT lost",
        )
        .bind(agent.id)
        .fetch_all(&self.pool)
        .await
    }

    /// Passes stops on while prompts and the rest are delivered, so that no agent works on while one of
    /// those takes long. Ends after `is_over` does.
    ///
    /// The stop itself isn't over with this. A prompt may still be on its way to an agent, and an older
    /// daemon could take it after the stop. So [`Self::deliver_stops`] asks again once nothing is on its
    /// way any more, and until then the session gets nothing new. That is also why this waits for each
    /// answer, or the daemon could still be busy with this when the next prompt arrives.
    async fn stop_meanwhile(
        &self,
        agent: &Agent,
        followed: &Followed,
        mut is_over: oneshot::Receiver<()>,
    ) {
        let mut changes = self.hosts.access_changes();
        let mut told = HashSet::new();
        loop {
            tokio::select! {
                biased;
                _ = &mut is_over => return,
                () = followed.stops.notified() => {}
                Ok(()) = changes.changed() => {}
            }
            // Whatever fails is up to the next time.
            let stopping = self.stopping(agent).await.unwrap_or_default();
            let is_new = |one: &&Stopping| {
                followed.is_synced(one.id)
                    && !told.contains(&one.id)
                    && !lock(&followed.stopped).contains_key(&one.id)
            };
            let new: Vec<&Stopping> = stopping.iter().filter(is_new).collect();
            let answers = join_all(new.iter().map(|one| self.ask_to_stop(agent, one))).await;
            for (one, answer) in new.iter().zip(answers) {
                if answer.is_ok_and(|answer| answer.status().is_success()) {
                    told.insert(one.id);
                }
            }
        }
    }

    async fn ask_to_stop(
        &self,
        agent: &Agent,
        one: &Stopping,
    ) -> anyhow::Result<Response<Incoming>> {
        let body = json!({ "sandbox": one.sandbox_id, "prompts": one.prompts, "after": one.last });
        self.ask(agent, &format!("sessions/{}/stop", one.id), &body)
            .await
    }

    /// Returns whether that is over. The rest of what the agent did may still be on its way.
    async fn stop(
        &self,
        agent: &Agent,
        followed: &Followed,
        one: &Stopping,
        keys: &Keys,
    ) -> anyhow::Result<bool> {
        #[derive(serde::Deserialize)]
        struct Stopped {
            missing: Vec<String>,
            /// The number of the last entry that the server doesn't have yet, or 0.
            last: i64,
        }
        let known = lock(&followed.stopped).get(&one.id).copied();
        let last = match known {
            Some(last) => last,
            None => {
                let answer = self.ask_to_stop(agent, one).await?;
                if !answer.status().is_success() {
                    bail!("it answered a stop with {}", answer.status());
                }
                let answer = timeout(ANSWER_TIMEOUT, read(answer, LONGEST_LINE)).await??;
                let Stopped { missing, last } = serde_json::from_slice(&answer)?;
                let mut change = self.pool.begin().await?;
                lock_session(&mut change, one.id).await?;
                let dropped = drop_prompts(&mut change, one.id, &missing, keys, "").await?;
                change.commit().await?;
                self.live.tell(one.id, dropped);
                lock(&followed.stopped).insert(one.id, last);
                last
            }
        };
        if last > one.last {
            return Ok(false);
        }
        stops::has_stopped(&self.pool, one.id).await?;
        self.done.send_replace(());
        lock(&followed.stopped).remove(&one.id);
        Ok(true)
    }

    /// Sends answers again until the daemon says that the question is settled. It ignores
    /// those that it had before. One that fails stays for the next time, and holds up no other.
    ///
    /// An agent that has to stop gets none, or a command could still start before the stop
    /// arrives. Stopping settles its questions, which takes their answers away.
    async fn deliver_answers(&self, agent: &Agent) -> sqlx::Result<()> {
        let answers: Vec<(Uuid, String, String, String)> = sqlx::query_as(
            "SELECT session_id, q.id, answer, reason
             FROM session_questions q JOIN sessions s ON s.id = session_id
             WHERE agent_id = $1 AND answer IS NOT NULL AND q.device IS NULL",
        )
        .bind(agent.id)
        .fetch_all(&self.pool)
        .await?;
        for (session, id, answer, reason) in answers {
            // Its owner may have just stopped it. Or they lost the machine.
            let goes_on = sqlx::query("SELECT 1 FROM sessions WHERE id = $1 AND NOT stopping")
                .bind(session)
                .fetch_optional(&self.pool)
                .await?;
            if goes_on.is_none() {
                continue;
            }
            let body = json!({ "id": id, "answer": answer, "reason": reason });
            let path = format!("sessions/{session}/answers");
            let problem = match self.ask(agent, &path, &body).await {
                Ok(taken) if taken.status().is_success() => continue,
                Ok(refused) => format!("it answered with {}", refused.status()),
                Err(error) => format!("{error:#}"),
            };
            tracing::warn!(%session, problem, "an agent daemon can't take an answer yet");
        }
        Ok(())
    }

    /// Sends the prompts whose sandboxes are ready. Until they come back as entries they
    /// are sent again, which the daemon notices.
    async fn deliver(
        &self,
        agent: &Agent,
        followed: &Followed,
        keys: &mut Keys,
        sent: &mut Option<Given>,
    ) -> anyhow::Result<()> {
        keys.add(self.ai.keys(agent.owner_id).await?);
        let without_key = self.ai.without_key(agent.owner_id).await?;
        // First, so that an agent can't use the key of a connection that ended.
        self.send_connections(agent, followed, sent).await?;
        // The daemon has none for these any more either. If it was an ordinary word, it can stay now.
        keys.forget(&without_key);
        let stopped_any = self.deliver_stops(agent, followed, keys).await?;
        let (delivers, is_over) = oneshot::channel::<()>();
        let rest = async {
            let done = self.deliver_rest(agent, followed, keys, sent, stopped_any);
            let done = done.await;
            drop(delivers);
            done
        };
        tokio::join!(rest, self.stop_meanwhile(agent, followed, is_over)).0
    }

    /// Everything that comes after the stops.
    async fn deliver_rest(
        &self,
        agent: &Agent,
        followed: &Followed,
        keys: &mut Keys,
        sent: &mut Option<Given>,
        stopped_any: bool,
    ) -> anyhow::Result<()> {
        #[derive(sqlx::FromRow)]
        struct Waiting {
            id: String,
            session_id: Uuid,
            text: String,
            sandbox_id: Uuid,
            folder: Option<String>,
            ai_connection_id: Uuid,
            model: String,
            /// What the daemon has for that, if it is a plan of any AI service, instead of a
            /// connection with a key.
            login_id: Option<Uuid>,
            /// Whether that is the Claude login that has no ID in the daemon.
            plan: bool,
            first: bool,
            /// Whether the agent may have it already.
            sent: bool,
            /// The task of the agent that wrote it, if one did.
            sender: Option<String>,
            /// The session's, if it belongs to a task of a plan.
            title: Option<String>,
            /// Whether some of its files aren't in the sandbox yet.
            waits_for_files: bool,
            /// Whether the agent may have none of its prompts yet.
            fresh: bool,
            /// What it is told about where it works. Missing until that is written.
            told: Option<String>,
            /// Whether it knows that it can reach the internet, if that is certain, and whether it can.
            told_internet: Option<bool>,
            internet: bool,
        }
        // One that just stopped can go on with another model at once.
        let is_quiet = |session| followed.is_quiet(session);
        let changed = next_model::change_ready(&self.pool, agent.id, is_quiet).await?;
        if stopped_any || !changed.is_empty() {
            self.send_connections(agent, followed, sent).await?;
        }
        if stopped_any {
            // It may have run only for this.
            self.hosts.sync(agent.host_id);
        }
        for (session, added) in changed {
            self.live.tell(session, added);
        }
        self.sign_out(agent, keys).await?;
        self.answer_lost_calls(agent, followed).await?;
        self.deliver_answers(agent).await?;
        let waiting: Vec<Waiting> = sqlx::query_as(
            "SELECT p.id, p.session_id, p.text, p.sent, p.sender, s.sandbox_id, s.folder, s.ai_connection_id,
                 s.model, l.id AS login_id, coalesce(NOT own_folder, false) AS plan,
                 NOT EXISTS (SELECT 1 FROM session_entries e
                     WHERE e.session_id = s.id AND source IS NOT NULL) AS first,
                 (SELECT title FROM delegation_tasks t WHERE t.session_id = s.id) AS title,
                 EXISTS (SELECT 1 FROM prompt_files f
                     WHERE prompt_id = p.id AND saved_as IS NULL) AS waits_for_files,
                 NOT EXISTS (SELECT 1 FROM session_prompts o
                     WHERE o.session_id = s.id AND o.sent) AS fresh,
                 told, told_internet,
                 coalesce(coalesce(b.network, m.network) = 'normal', false) OR public_internet AS internet
             FROM session_prompts p JOIN sessions s ON s.id = p.session_id
                 JOIN active_sessions a ON a.id = s.id
                 JOIN sandboxes b ON b.id = s.sandbox_id
                 JOIN machines m ON m.id = b.machine_id
                 JOIN ai_connections c ON c.id = s.ai_connection_id
                 LEFT JOIN plan_logins l ON l.plan_id = c.id AND l.agent_id = s.agent_id
             WHERE s.agent_id = $1 AND NOT stopping AND waits_since IS NULL
                 AND CASE WHEN l.id IS NULL THEN c.provider NOT IN ('claude-plan', 'chatgpt-plan')
                     ELSE signed_in AND NOT signing_out AND l.problem = '' END
                 AND coalesce(clone, 'done') = 'done'
                 AND b.wanted = 'running' AND b.reported = 'running'
                 -- They wait for the agent to finish, and then get another model. One that may
                 -- have arrived already keeps the model that it was sent with.
                 AND (sent OR NOT EXISTS (
                     SELECT 1 FROM next_models n WHERE n.session_id = s.id))
                 -- For another program. What agents write to each other doesn't wait for the others,
                 -- and neither does what comes while an agent works.
                 AND NOT EXISTS (SELECT 1 FROM held_agents h WHERE h.id = s.agent_id
                     AND (changing OR NOT sent AND p.sender IS NULL AND NOT working AND NOT helping
                         AND NOT EXISTS (SELECT 1 FROM session_prompts o
                             WHERE o.session_id = s.id AND o.sent)))
             ORDER BY p.created_at, p.id",
        )
        .bind(agent.id)
        .fetch_all(&self.pool)
        .await?;
        let since = agent_text::SINCE;
        let knows = daemon_knows(&self.pool, agent.host_id, agent.owner_id, since).await?;
        // Their sessions can't take a prompt yet. The others don't wait for that, and the next
        // prompts of the same session stay behind this one.
        let mut later = HashSet::new();
        for prompt in waiting {
            if later.contains(&prompt.session_id) {
                continue;
            }
            // The daemon loses the connections of sessions that do nothing for a while. If this
            // prompt came after the connections were given above, its own may still be missing, and
            // the agent would fail. Whoever added the prompt has this look again.
            let has =
                |given: &Given| given.has(prompt.ai_connection_id, &prompt.model, prompt.login_id);
            if !sent.as_ref().is_some_and(has) {
                later.insert(prompt.session_id);
                continue;
            }
            let connection = prompt.ai_connection_id;
            if self.ai.is_unreadable(agent.owner_id, connection).await? {
                self.drop_prompt(&prompt.id, prompt.session_id, UNREADABLE_KEY, keys)
                    .await?;
                continue;
            }
            // Once the agent has it, the server's answer to its request says so.
            if !prompt.sent && agent_models::is_gone(&self.pool, connection, &prompt.model).await? {
                self.drop_prompt(&prompt.id, prompt.session_id, agent_models::GONE, keys)
                    .await?;
                continue;
            }
            if let Some(problem) = self.files.problem(&prompt.id) {
                self.drop_prompt(&prompt.id, prompt.session_id, &problem, keys)
                    .await?;
                continue;
            }
            let is_new = prompt.first && prompt.fresh;
            if is_new && prompt.told.is_none() && knows == Some(true) {
                let new = agent_text::New {
                    session: prompt.session_id,
                    host: agent.host_id,
                    sandbox: prompt.sandbox_id,
                    owner: agent.owner_id,
                };
                self.texts.write(new, followed.more.clone());
                later.insert(prompt.session_id);
                continue;
            }
            // What it was told itself stays as it is. A daemon that doesn't know this would lose it.
            let network = knows == Some(true)
                && prompt.told.is_some()
                && prompt.told_internet != Some(prompt.internet);
            let network = network.then(|| agent_text::network_now(prompt.internet));
            // Its owner may have just taken it back. Or they lost the machine. Without its files,
            // it only finds out whether the sandbox is ready for them.
            let still = sqlx::query(
                // Its daemon doesn't change while this is locked. If it just began to, this waits and
                // then finds nothing.
                "WITH stays AS (
                     SELECT 1 FROM agents WHERE id = $5 AND (changing_since IS NULL
                         OR changing_since < now() - interval '3 minutes') FOR SHARE)
                 UPDATE session_prompts SET sent = sent OR NOT $3
                 WHERE id = $1 AND EXISTS (SELECT 1 FROM stays) AND session_id IN (
                     SELECT s.id FROM sessions s JOIN active_sessions a ON a.id = s.id
                     WHERE NOT stopping AND s.ai_connection_id = $2 AND s.model = $4)
                     AND (sent OR NOT EXISTS (SELECT 1 FROM next_models n
                         WHERE n.session_id = session_prompts.session_id))",
            )
            .bind(&prompt.id)
            .bind(prompt.ai_connection_id)
            .bind(prompt.waits_for_files)
            .bind(&prompt.model)
            .bind(agent.id)
            .execute(&self.pool)
            .await?;
            if still.rows_affected() == 0 {
                continue;
            }
            let files = match prompt.waits_for_files {
                true => None,
                false => Some(self.files.saved(&prompt.id).await?),
            };
            let (text, message) = team::from_row(&prompt.id, prompt.text, prompt.sender);
            let body = json!({
                "id": prompt.id,
                "text": text,
                "message": message,
                "files": files,
                "sandbox": prompt.sandbox_id,
                "folder": prompt.folder,
                // The daemon knows nothing of the plan that its login belongs to.
                "connection": prompt.login_id.unwrap_or(prompt.ai_connection_id),
                "model": prompt.model,
                "plan": prompt.plan,
                "first": prompt.first,
                "title": prompt.title,
                "told": prompt.told.filter(|_| prompt.first),
                "network": network,
            });
            // An older daemon takes any prompt and says nothing about files that it doesn't know.
            // It has no such address for those with files.
            let with_files = files.is_none_or(|files| !files.is_empty());
            let kind = if with_files {
                "prompts-with-files"
            } else {
                "prompts"
            };
            let path = format!("sessions/{}/{kind}", prompt.session_id);
            match self.ask(agent, &path, &body).await?.status() {
                StatusCode::NO_CONTENT => {
                    if network.is_some() {
                        sqlx::query("UPDATE sessions SET told_internet = $2 WHERE id = $1")
                            .bind(prompt.session_id)
                            .bind(prompt.internet)
                            .execute(&self.pool)
                            .await?;
                    }
                }
                StatusCode::NOT_FOUND if with_files => {
                    self.drop_prompt(&prompt.id, prompt.session_id, NO_FILES_YET, keys)
                        .await?;
                    // The next one may wait for another model, and so for this one.
                    followed.more.notify_one();
                }
                StatusCode::PRECONDITION_REQUIRED => {
                    let ready = Ready {
                        prompt: prompt.id,
                        host: agent.host_id,
                        sandbox: prompt.sandbox_id,
                        owner: agent.owner_id,
                        folder: prompt.folder,
                    };
                    self.files.put(&self.hosts, ready, followed.more.clone());
                    later.insert(prompt.session_id);
                }
                StatusCode::GONE => history::lose(&self.pool, prompt.session_id).await?,
                status => {
                    // It says this while it ends what was interrupted before, or copies the
                    // workspace of a new session.
                    if status != StatusCode::TOO_EARLY {
                        let session = prompt.session_id;
                        tracing::warn!(%session, %status, "an agent daemon can't take a prompt");
                    }
                    later.insert(prompt.session_id);
                }
            }
        }
        Ok(())
    }

    /// Takes back a prompt that can't reach its agent, and says why.
    async fn drop_prompt(
        &self,
        id: &str,
        session: Uuid,
        problem: &str,
        keys: &Keys,
    ) -> anyhow::Result<()> {
        let mut change = self.pool.begin().await?;
        lock_session(&mut change, session).await?;
        let dropped = drop_prompts(&mut change, session, &[id.into()], keys, problem).await?;
        change.commit().await?;
        self.live.tell(session, dropped);
        Ok(())
    }

    /// After a restore, has a daemon end the logins that nobody here knows any more. Returns
    /// whether that were all of them.
    async fn check_logins(&self, agent: &Agent) -> anyhow::Result<bool> {
        let unchecked: Option<bool> =
            sqlx::query_scalar("SELECT logins_unchecked FROM agents WHERE id = $1")
                .bind(agent.id)
                .fetch_optional(&self.pool)
                .await?;
        if unchecked != Some(true) {
            return Ok(true);
        }
        // Someone may have been signing in to Claude, and could finish that after this looked.
        self.end_claude_sign_in(agent, Which::All(true)).await?;
        let answer = self.ask(agent, "logins", &()).await?;
        if !answer.status().is_success() {
            bail!("it answered with {}", answer.status());
        }
        let answer = timeout(ANSWER_TIMEOUT, read(answer, LONGEST_LINE)).await??;
        let has = serde_json::from_slice(&answer).map_err(|_| damaged())?;
        let all = plans::end_unknown(&self.pool, agent.id, &has).await?;
        if all {
            // It may have run only for this.
            self.hosts.sync(agent.host_id);
        }
        Ok(all)
    }

    async fn end_claude_sign_in(&self, agent: &Agent, which: Which) -> anyhow::Result<()> {
        let daemon = Daemon {
            host_id: agent.host_id,
            agent_id: agent.id,
            owner_id: agent.owner_id,
        };
        let ended = self.hosts.end_claude_sign_in(daemon, which).await;
        ended.map_err(|error| anyhow!("can't end signing in to Claude: {error}"))
    }

    /// After a restore, has a daemon say once which sessions it has, and adds those that are
    /// missing here.
    async fn find_sessions(
        &self,
        agent: &Agent,
        began: Instant,
    ) -> anyhow::Result<comeback::Taken> {
        if comeback::needs(&self.pool, agent.id).await? != Some(comeback::Needs::Sessions) {
            return Ok(comeback::Taken {
                all: true,
                added: false,
            });
        }
        let answer = self.ask(agent, "sessions", &()).await?;
        if !answer.status().is_success() {
            bail!("it answered with {}", answer.status());
        }
        let answer = timeout(ANSWER_TIMEOUT, read(answer, LONGEST_LINE)).await??;
        let told = serde_json::from_slice(&answer).map_err(|_| damaged())?;
        let waits = began.elapsed() < LONGEST_COMEBACK;
        Ok(comeback::take(&self.pool, agent.id, told, waits).await?)
    }

    /// Has a daemon delete those of its owner's logins that it has to.
    async fn sign_out(&self, agent: &Agent, keys: &Keys) -> anyhow::Result<()> {
        let mut failed = Ok(());
        for login in plans::to_sign_out(&self.pool, agent.id).await? {
            // The others don't wait for one that fails.
            if let Err(error) = self.sign_out_of(agent, &login, keys).await {
                failed = Err(error);
            }
        }
        failed
    }

    async fn sign_out_of(&self, agent: &Agent, login: &Login, keys: &Keys) -> anyhow::Result<()> {
        let id = login.id;
        if login.is_claude() {
            // First, or it could still write a login after everything was deleted.
            self.end_claude_sign_in(agent, which(id)).await?;
        }
        let path = format!("{}/sign-out", login.path());
        let answer = self.ask(agent, &path, &()).await?;
        let status = answer.status();
        if status == StatusCode::TOO_EARLY {
            // It tells the AI service first, which nothing else should wait for.
            return Ok(());
        }
        if !status.is_success() {
            bail!("it answered with {status} when it had to sign out");
        }
        let confirmed = if login.is_claude() {
            true
        } else {
            let told = read(answer, LONGEST_LINE).await?;
            let told: Value = serde_json::from_slice(&told).unwrap_or_default();
            told["confirmed"] == true
        };
        let dropped = plans::forget(&self.pool, agent.id, id, confirmed, keys).await?;
        for (session, dropped) in dropped {
            self.live.tell(session, dropped);
        }
        if !confirmed {
            // The daemon remembers that until it is saved here. If it doesn't hear this, only a
            // note without the login stays there, so nothing has to try again.
            let path = format!("{}/settle", login.path());
            if let Err(error) = self.ask(agent, &path, &()).await {
                tracing::debug!(login = %id, "an agent daemon keeps its note about a login: {error:#}");
            }
        }
        self.hosts.sync(agent.host_id);
        Ok(())
    }

    /// Gives the daemon exactly the keys that its active sessions use, if that changed. One
    /// that only has to stop doesn't get its key back, because it needs none for that.
    async fn send_connections(
        &self,
        agent: &Agent,
        followed: &Followed,
        sent: &mut Option<Given>,
    ) -> anyhow::Result<()> {
        *lock(&followed.held) = None;
        let had = sent.iter().flat_map(|given| &given.needed);
        let has: Vec<Uuid> = had.map(|(id, _)| *id).collect();
        let had = sent.iter().flat_map(|given| &given.plans);
        let had: Vec<Uuid> = had.map(|login| login.id).collect();
        let plans = plans::wanted(&self.pool, agent.id, &had).await?;
        let needed: Needed = sqlx::query_as(
            "SELECT a.ai_connection_id, array_agg(DISTINCT a.model ORDER BY a.model)
             FROM active_sessions a JOIN sessions s ON s.id = a.id
             WHERE a.agent_id = $1 AND a.ai_connection_id IS NOT NULL GROUP BY a.ai_connection_id
             HAVING NOT bool_and(stopping) OR a.ai_connection_id = ANY($2)
             ORDER BY a.ai_connection_id",
        )
        .bind(agent.id)
        .bind(has)
        .fetch_all(&self.pool)
        .await?;
        let ids: Vec<Uuid> = needed.iter().map(|(id, _)| *id).collect();
        let held = Some(ids.iter().copied().collect());
        let shared = agent_models::given(&self.pool, agent.owner_id, &needed).await?;
        let with_key: Vec<Uuid> = sqlx::query_scalar(
            "SELECT id FROM ai_connections WHERE id = ANY($1) AND api_key IS NOT NULL ORDER BY id",
        )
        .bind(&ids)
        .fetch_all(&self.pool)
        .await?;
        let given = Given {
            needed,
            with_key,
            plans,
            shared,
        };
        if sent.as_ref() == Some(&given) {
            *lock(&followed.held) = held;
            return Ok(());
        }
        let released = self.ai.release(agent.owner_id, &ids).await?;
        let models: HashMap<_, _> = given.needed.iter().cloned().collect();
        let services: Vec<Value> = released
            .iter()
            .map(|(id, service, key)| {
                json!({
                    "id": id,
                    "provider": service.provider,
                    "address": service.address.as_ref().map(|address| address.as_str()),
                    // Not `null`, because daemons before protocol 43 always read a text.
                    "key": key.as_ref().map_or("", Secret::reveal),
                    "models": models.get(id),
                })
            })
            .collect();
        let plans = given.plans.iter();
        let (claude, chatgpt): (Vec<&Login>, Vec<_>) = plans.partition(|plan| plan.is_claude());
        let (claude, before): (Vec<_>, Vec<_>) = claude.iter().partition(|plan| plan.own_folder);
        let ids = |plans: &[&Login]| plans.iter().map(|plan| plan.id).collect::<Vec<_>>();
        let body = json!({
            "services": services,
            "plan": !before.is_empty(),
            "claude": ids(&claude),
            "chatgpt": ids(&chatgpt),
            "shared": given.shared,
        });
        let answer = self.ask(agent, "connections", &body).await?;
        if !answer.status().is_success() {
            bail!("it refused the AI connections");
        }
        *sent = Some(given);
        *lock(&followed.held) = held;
        Ok(())
    }

    async fn ask(
        &self,
        agent: &Agent,
        path: &str,
        body: &impl Serialize,
    ) -> anyhow::Result<Response<Incoming>> {
        let answer = timeout(ANSWER_TIMEOUT, self.send(agent, path, body)).await;
        answer.context("it isn't answering")?
    }

    async fn send(
        &self,
        agent: &Agent,
        path: &str,
        body: &impl Serialize,
    ) -> anyhow::Result<Response<Incoming>> {
        let stream = self
            .hosts
            .open_sandbox(agent.host_id, agent.id, agent.owner_id, true)
            .await
            .map_err(anyhow::Error::msg)?;
        let body = Bytes::from(serde_json::to_vec(body)?);
        let request = Request::post(format!("/{path}"))
            .header(header::HOST, "agent")
            .body(Full::new(body))?;
        let (mut sender, connection) = http1::handshake(TokioIo::new(stream)).await?;
        // Ends along with the answer.
        tokio::spawn(connection);
        Ok(sender.send_request(request).await?)
    }
}

async fn read(answer: Response<Incoming>, most: usize) -> anyhow::Result<Bytes> {
    let body = Limited::new(answer.into_body(), most).collect().await;
    Ok(body.map_err(anyhow::Error::from_boxed)?.to_bytes())
}

/// Reads an answer line by line. Loses nothing if interrupted.
struct Lines<B = Incoming> {
    from: B,
    buffer: Vec<u8>,
    /// How much of it was given out already.
    taken: usize,
}

impl<B: Body<Data = Bytes, Error: Into<anyhow::Error>> + Unpin> Lines<B> {
    fn new(answer: Response<B>) -> Self {
        Self {
            from: answer.into_body(),
            buffer: Vec::new(),
            taken: 0,
        }
    }

    async fn next(&mut self) -> anyhow::Result<Option<Vec<u8>>> {
        // Many can be here already. So that other tasks get their turn.
        coop::consume_budget().await;
        let mut searched = self.taken;
        loop {
            let found = self.buffer[searched..]
                .iter()
                .position(|byte| *byte == b'\n');
            if let Some(end) = found {
                let end = searched + end + 1;
                let line = self.buffer[self.taken..end].to_vec();
                self.taken = end;
                return Ok(Some(line));
            }
            self.buffer.drain(..self.taken);
            self.taken = 0;
            searched = self.buffer.len();
            if searched > LONGEST_LINE {
                bail!("it sent a line that is too long");
            }
            let Some(frame) = self.from.frame().await else {
                return Ok(None);
            };
            if let Some(data) = frame.map_err(Into::into)?.data_ref() {
                self.buffer.extend_from_slice(data);
            }
        }
    }
}

/// Has the host delete a daemon that nothing needs any more, with all of its files. The host
/// has to be locked. Returns whether it goes.
pub async fn delete_unneeded(change: &mut PgConnection, agent: Uuid) -> sqlx::Result<bool> {
    // Who deletes a session has locked it already, and plans come before sessions. So this only
    // locks plans that nobody can choose there.
    let needed: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM sessions WHERE agent_id = $1)
             OR EXISTS (SELECT 1 FROM plan_logins
                 WHERE agent_id = $1 AND (login IS DISTINCT FROM false
                     OR signing_in_until > now()))",
    )
    .bind(agent)
    .fetch_one(&mut *change)
    .await?;
    if needed {
        return Ok(false);
    }
    plans::lock_all_in(change, agent).await?;
    let deleted = sqlx::query(
        "DELETE FROM agents WHERE id = $1
             AND NOT EXISTS (SELECT 1 FROM sessions WHERE agent_id = $1)
             AND NOT EXISTS (SELECT 1 FROM deleted_sessions WHERE agent_id = $1 AND uncounted)
             -- It may have sessions that only its host knows.
             AND NOT outlived_restore
             -- One in a sandbox that goes on may still have commands there to end.
             AND NOT EXISTS (
                 SELECT 1 FROM deleted_sessions d JOIN sandboxes b ON b.id = sandbox_id
                 WHERE agent_id = $1 AND folder IS NOT NULL AND wanted = 'running')
             -- Unless it certainly has no login, and nobody signs in right now.
             AND NOT EXISTS (
                 SELECT 1 FROM plan_logins
                 WHERE agent_id = $1 AND (login IS DISTINCT FROM false
                     OR signing_in_until > now()))",
    )
    .bind(agent)
    .execute(change)
    .await?;
    Ok(deleted.rows_affected() > 0)
}

/// The daemons that should exist on a host, along with its sandboxes.
pub async fn wanted_on(pool: &PgPool, host: Uuid) -> anyhow::Result<Vec<v1::Sandbox>> {
    #[derive(sqlx::FromRow)]
    struct Row {
        id: Uuid,
        owner_id: Uuid,
        backend: String,
        cpu_millis: i32,
        memory_mb: i32,
        active: bool,
        host_direct: bool,
        logins_unchecked: bool,
        wanted_program: Option<Vec<u8>>,
        program_asked: i64,
    }
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT a.id, owner_id, backend, a.cpu_millis, a.memory_mb, logins_unchecked,
             a.id IN (SELECT id FROM active_agents) AS active, program_asked,
             h.direct AS host_direct,
             CASE WHEN NOT only_own_program THEN a.wanted_program END AS wanted_program
         FROM agents a JOIN hosts h ON h.id = host_id WHERE host_id = $1",
    )
    .bind(host)
    .fetch_all(pool)
    .await?;
    let services: Vec<(Uuid, String, Option<String>)> = sqlx::query_as(
        "SELECT DISTINCT s.agent_id, provider, address
         FROM active_sessions s JOIN agents a ON a.id = s.agent_id
             LEFT JOIN next_models n ON n.session_id = s.id
             -- Also what comes next, so that the host knows it before the agent needs it.
             JOIN ai_connections c ON c.id IN (s.ai_connection_id, n.ai_connection_id)
         WHERE host_id = $1 AND provider NOT IN ('claude-plan', 'chatgpt-plan', 'shared')",
    )
    .bind(host)
    .fetch_all(pool)
    .await?;
    let mut destinations: HashMap<Uuid, Vec<String>> = HashMap::new();
    for (agent, provider, address) in services {
        let service = Service::saved(provider, address)?;
        let all = destinations.entry(agent).or_default();
        all.push(service.destination()?);
    }
    // Signing in and out needs them too. To sign out, what is there already is enough.
    let plans: Vec<(Uuid, String, bool, i64)> = sqlx::query_as(
        "SELECT agent_id, provider, NOT signing_out, CASE WHEN signing_in
             THEN (extract(epoch FROM signing_in_until) * 1000)::bigint ELSE 0 END
         FROM usable_plans WHERE host_id = $1 AND (login OR signing_in OR signing_out)",
    )
    .bind(host)
    .fetch_all(pool)
    .await?;
    // Those that nobody knows any more have to end at their AI service too.
    for row in rows.iter().filter(|row| row.logins_unchecked) {
        let both = claude::DESTINATIONS.iter().chain(&chatgpt::DESTINATIONS);
        destinations
            .entry(row.id)
            .or_default()
            .extend(both.map(|one| String::from(*one)));
    }
    let mut claude = HashMap::new();
    for (agent, provider, needs_program, asked) in &plans {
        let needed: &[&str] = if provider == plans::CLAUDE {
            // Any of them is enough.
            let (needed, last) = claude.entry(*agent).or_insert((false, 0));
            (*needed, *last) = (*needed || *needs_program, (*last).max(*asked));
            &claude::DESTINATIONS
        } else {
            &chatgpt::DESTINATIONS
        };
        let all = destinations.entry(*agent).or_default();
        for one in needed.iter().map(|one| String::from(*one)) {
            // Several plans need the same ones.
            if !all.contains(&one) {
                all.push(one);
            }
        }
    }
    let claude = |agent: Uuid| claude.get(&agent).copied().unwrap_or_default();
    let describe = |row: Row| v1::Sandbox {
        id: row.id.to_string(),
        owner_id: row.owner_id.to_string(),
        machine_id: String::new(),
        wanted: if row.active && direct::why_not(&row.backend, row.host_direct, None).is_none() {
            Wanted::Running
        } else {
            Wanted::Stopped
        }
        .into(),
        // The server has a copy of what is lost with it, so just make a new one.
        has_run: false,
        backend: row.backend,
        image: String::new(),
        cpu_millis: row.cpu_millis.unsigned_abs(),
        memory_mb: row.memory_mb.unsigned_abs(),
        agent: Some(v1::Agent {
            destinations: destinations.remove(&row.id).unwrap_or_default(),
            claude: claude(row.id).0,
            claude_asked: claude(row.id).1,
            program: row.wanted_program.unwrap_or_default(),
            program_asked: row.program_asked,
        }),
        author: None,
        folder_authors: Vec::new(),
        replaces: false,
        wanted_number: None,
        root: false,
        root_anyway: false,
        setup: None,
    };
    let mut describe = describe;
    Ok(rows.into_iter().map(&mut describe).collect())
}

#[cfg(test)]
mod tests {
    use futures_util::stream;
    use http_body_util::StreamBody;
    use hyper::body::Frame;

    use super::*;

    fn lines(parts: Vec<Bytes>) -> Lines<impl Body<Data = Bytes, Error = Infallible> + Unpin> {
        let parts = parts.into_iter().map(|part| Ok(Frame::data(part)));
        Lines::new(Response::new(StreamBody::new(stream::iter(parts))))
    }

    #[tokio::test]
    async fn lines_stay_whole_however_they_arrive() {
        let text = b"one\n\ntwo and three\nfour\nnot the end";
        for size in 1..=text.len() {
            let parts = text.chunks(size).map(Bytes::from_static).collect();
            let mut lines = lines(parts);
            let mut all = Vec::new();
            while let Some(line) = lines.next().await.unwrap() {
                all.push(String::from_utf8(line).unwrap());
            }
            assert_eq!(all, ["one\n", "\n", "two and three\n", "four\n"], "{size}");
        }
        let long = Bytes::from(vec![b'a'; LONGEST_LINE + 1]);
        assert!(lines(vec![long]).next().await.is_err());
    }

    #[tokio::test]
    async fn other_tasks_get_their_turn_between_many_lines() {
        let mut lines = lines(vec![Bytes::from("{}\n".repeat(1_000))]);
        let other = tokio::spawn(async {});
        for _ in 0..1_000 {
            assert_eq!(lines.next().await.unwrap().unwrap(), b"{}\n");
        }
        assert!(other.is_finished());
    }
}
