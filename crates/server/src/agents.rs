//! Talks to the agent daemons on hosts. Each has its own connection, which brings
//! everything that happens in its sessions and takes the prompts for them.

use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use anyhow::{Context, bail};
use axum::body::Bytes;
use futures_util::future::join_all;
use http_body_util::{BodyExt, Full, Limited};
use hyper::{Request, Response, StatusCode, body::Incoming, client::conn::http1, header};
use hyper_util::rt::TokioIo;
use serde::Serialize;
use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool};
use swarm_protocol::v1::{self, sandbox::Wanted};
use tokio::{
    sync::{Notify, broadcast},
    time::{Instant, interval, sleep, timeout},
};
use uuid::Uuid;

use crate::{ai::AiConnections, hosts::Hosts, providers::Service, redact::Keys};

const ANSWER_TIMEOUT: Duration = Duration::from_secs(20);
/// Daemons say something every 5 seconds.
const SILENCE_TIMEOUT: Duration = Duration::from_secs(20);
/// Finds what nobody announced, such as a sandbox that is ready now.
const DELIVER_EVERY: Duration = Duration::from_secs(2);
/// How long someone waits to hear that their key is gone everywhere.
const FORGET_TIMEOUT: Duration = Duration::from_secs(10);
const LONGEST_LINE: usize = 4 * 1024 * 1024;
/// Comparing a large workspace takes time, and so does starting a daemon for it.
const CHANGES_TIMEOUT: Duration = Duration::from_secs(90);
const LARGEST_CHANGES: usize = 32 * 1024 * 1024;
const LONGEST_ID: usize = 200;
const LONGEST_TITLE: usize = 200;
/// How far a page may fall behind before it has to load the rest again.
const MOST_WAITING: usize = 1024;
/// Agents write one text at a time. These limits are for daemons that misbehave.
const MOST_TEXTS: usize = 8;
const LONGEST_TEXT: usize = 512 * 1024;

#[derive(Clone)]
pub struct Agents(Arc<Inner>);

struct Inner {
    pool: PgPool,
    hosts: Hosts,
    ai: AiConnections,
    /// The daemons it is connected to.
    followed: Mutex<HashMap<Uuid, Arc<Followed>>>,
    /// Sessions that a page shows or an agent writes in right now.
    live: Mutex<HashMap<Uuid, Live>>,
}

#[derive(Default)]
struct Followed {
    /// There is more to deliver.
    more: Notify,
    /// The sessions of which the database has everything that the daemon has.
    synced: Mutex<HashSet<Uuid>>,
    /// The AI connections whose keys it has. Nothing while that isn't certain.
    held: Mutex<Option<HashSet<Uuid>>>,
    /// The sessions that it stopped, and the last entry of each. The stop is over once the
    /// server has that too.
    stopped: Mutex<HashMap<Uuid, i64>>,
}

impl Followed {
    fn is_synced(&self, session: Uuid) -> bool {
        lock(&self.synced).contains(&session)
    }
}

struct Live {
    pages: broadcast::Sender<Update>,
    /// What the agent hasn't finished writing, which isn't in the database.
    texts: Vec<Text>,
}

impl Default for Live {
    fn default() -> Self {
        Self {
            pages: broadcast::channel(MOST_WAITING).0,
            texts: Vec::new(),
        }
    }
}

impl Live {
    fn writing(&self) -> Update {
        let texts = self.texts.iter();
        let texts: Vec<_> = texts
            .map(|text| json!({ "id": text.id, "text": text.shown }))
            .collect();
        Update {
            number: None,
            entry: json!({ "type": "writing", "texts": texts }),
        }
    }
}

/// One that is still being written.
struct Text {
    id: String,
    shown: String,
    /// Could be the start of a key, so nobody sees it until more arrives.
    held: String,
}

impl Text {
    fn new(id: String) -> Self {
        Self {
            id,
            shown: String::new(),
            held: String::new(),
        }
    }

    /// Returns what can be shown now.
    fn add(&mut self, more: &str, keys: &Keys) -> String {
        if self.shown.len() + more.len() > LONGEST_TEXT {
            return String::new();
        }
        self.held.push_str(more);
        let (clean, held) = keys.remove_so_far(&self.held);
        self.held = held.to_owned();
        self.shown.push_str(&clean);
        clean
    }
}

/// Something that just happened in a session.
#[derive(Clone)]
pub struct Update {
    /// Missing for parts of a text that is still being written.
    pub number: Option<i64>,
    pub entry: Value,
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

/// The connections a daemon needs, and the models used with each.
type Needed = Vec<(Uuid, Vec<String>)>;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Agents {
    pub fn new(pool: PgPool, hosts: Hosts, ai: AiConnections) -> Self {
        Self(Arc::new(Inner {
            pool,
            hosts,
            ai,
            followed: Mutex::default(),
            live: Mutex::default(),
        }))
    }

    /// What the agent writes in a session right now, and everything that happens after that.
    pub fn watch(&self, session: Uuid) -> (Update, broadcast::Receiver<Update>) {
        let mut live = lock(&self.0.live);
        let live = live.entry(session).or_default();
        (live.writing(), live.pages.subscribe())
    }

    /// Leaves everyone who follows a session. Delete it first.
    pub fn forget(&self, session: Uuid) {
        lock(&self.0.live).remove(&session);
    }

    /// What has to stay out of a person's sessions.
    pub async fn keys(&self, owner: Uuid) -> anyhow::Result<Keys> {
        let mut keys = Keys::default();
        keys.add(self.0.ai.keys(owner).await?);
        Ok(keys)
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

    /// Shows new entries on open pages. Save them first.
    pub fn tell(&self, session: Uuid, added: impl IntoIterator<Item = Update>) {
        for update in added {
            self.0.tell(session, update);
        }
    }

    /// Compares the workspace of a session with how it started, or says why it can't.
    pub async fn changes(
        &self,
        session: Uuid,
        sandbox: Uuid,
    ) -> anyhow::Result<Result<Changes, String>> {
        let agent: Agent = sqlx::query_as(
            "SELECT a.id, host_id, a.owner_id FROM agents a JOIN sessions s ON agent_id = a.id
             WHERE s.id = $1",
        )
        .bind(session)
        .fetch_one(&self.0.pool)
        .await?;
        let path = format!("sessions/{session}/changes");
        let body = json!({ "sandbox": sandbox });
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
        if status == StatusCode::CONFLICT {
            let answer: Value = serde_json::from_slice(&body)?;
            let problem = answer["problem"].as_str().unwrap_or_default();
            return Ok(Err(problem.chars().take(300).collect()));
        }
        if status != StatusCode::OK {
            bail!("it answered with {status}");
        }
        Ok(Ok(serde_json::from_slice(&body)?))
    }

    /// Connects to every daemon that runs on a host, and delivers what waits for it.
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
        Ok(())
    }
}

impl Inner {
    /// Ends when the connection does. The next look connects again.
    async fn follow(&self, agent: &Agent, followed: &Followed) -> anyhow::Result<()> {
        // Before it has any keys, so that nothing goes on in a deleted session.
        self.delete(agent).await;
        let deleting = async {
            loop {
                sleep(DELIVER_EVERY).await;
                self.delete(agent).await;
            }
        };
        tokio::select! {
            ended = self.listen(agent, followed) => ended,
            () = deleting => Ok(()),
        }
    }

    async fn listen(&self, agent: &Agent, followed: &Followed) -> anyhow::Result<()> {
        // Those of connections that end in the meantime stay in here, because the agent may
        // still repeat them.
        let mut keys = Keys::default();
        keys.add(self.ai.keys(agent.owner_id).await?);
        // It may still have keys from before the server lost it.
        let mut sent = None;
        let positions: Vec<(Uuid, i64)> = sqlx::query_as(
            "SELECT id, coalesce((SELECT max(source) FROM session_entries WHERE session_id = s.id), 0)
             FROM sessions s WHERE agent_id = $1 AND NOT lost",
        )
        .bind(agent.id)
        .fetch_all(&self.pool)
        .await?;
        let mut known: HashSet<Uuid> = positions.iter().map(|(id, _)| *id).collect();
        let positions: HashMap<Uuid, i64> = positions.into_iter().collect();
        let mut lines = Lines::new(self.ask(agent, "follow", &positions).await?);
        let mut heard = Instant::now();
        let mut deliver = interval(DELIVER_EVERY);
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
                    self.deliver(agent, followed, &mut keys, &mut sent).await?;
                    deliver.reset();
                }
                _ = deliver.tick() => {
                    if heard.elapsed() > SILENCE_TIMEOUT {
                        bail!("it stopped answering");
                    }
                    self.deliver(agent, followed, &mut keys, &mut sent).await?;
                    // However long that took, what the daemon says gets its turn too.
                    deliver.reset();
                }
            }
        }
    }

    /// Has a daemon delete its part of sessions that are gone here. Those that fail stay
    /// for the next time.
    async fn delete(&self, agent: &Agent) {
        let deleted = sqlx::query_as::<_, (Uuid, Option<Uuid>)>(
            "SELECT id, sandbox_id FROM deleted_sessions WHERE agent_id = $1",
        );
        let deleted = deleted.bind(agent.id).fetch_all(&self.pool).await;
        let mut done = false;
        for (session, sandbox) in deleted.unwrap_or_default() {
            match self.delete_one(agent, session, sandbox).await {
                Ok(()) => done = true,
                Err(error) => {
                    let error = format!("{error:#}");
                    tracing::warn!(%session, error, "can't delete a session on its host yet");
                }
            }
        }
        if done {
            // It may have run only for this.
            self.hosts.sync(agent.host_id);
        }
    }

    async fn delete_one(
        &self,
        agent: &Agent,
        session: Uuid,
        sandbox: Option<Uuid>,
    ) -> anyhow::Result<()> {
        let path = format!("sessions/{session}/remove");
        let body = json!({ "sandbox": sandbox });
        let status = self.ask(agent, &path, &body).await?.status();
        if !status.is_success() {
            bail!("it answered with {status}");
        }
        sqlx::query("DELETE FROM deleted_sessions WHERE id = $1")
            .bind(session)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    async fn receive(
        &self,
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
        // A key can be split between their parts, so these are cleaned as a whole.
        if number.is_none() && (entry["type"] == "writing" || entry["type"] == "more") {
            self.write(session, &entry, keys);
            return Ok(());
        }
        keys.clean(&mut entry);
        let added = match (number, entry["type"].as_str().unwrap_or_default()) {
            (Some(number), _) => {
                let added = self.store(session, number, entry).await?;
                let waits_for = lock(&followed.stopped).get(&session).copied();
                if waits_for.is_some_and(|last| number >= last) {
                    followed.more.notify_one();
                }
                added
            }
            (None, "helping") => {
                sqlx::query("UPDATE sessions SET active_at = now(), helping = $2 WHERE id = $1 AND helping <> $2")
                    .bind(session)
                    .bind(entry["helping"] == true)
                    .execute(&self.pool)
                    .await?;
                Vec::new()
            }
            (None, "asks" | "settled" | "asking") => self.question(session, entry).await?,
            (None, "synced") => {
                sqlx::query("UPDATE sessions SET behind = false WHERE id = $1 AND behind")
                    .bind(session)
                    .execute(&self.pool)
                    .await?;
                lock(&followed.synced).insert(session);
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
                sqlx::query(
                    "UPDATE sessions SET working = false, helping = false, stopped_because = 'restart'
                     WHERE id = $1 AND NOT stopping AND stopped_because IS NULL",
                )
                .bind(session)
                .execute(&self.pool)
                .await?;
                Vec::new()
            }
            (None, "lost") => {
                self.lose(session).await?;
                Vec::new()
            }
            _ => Vec::new(),
        };
        for update in added {
            self.tell(session, update);
        }
        Ok(())
    }

    fn tell(&self, session: Uuid, update: Update) {
        let mut all = lock(&self.live);
        let Some(live) = all.get_mut(&session) else {
            return;
        };
        // What was written until now is an entry by itself, or will never be finished.
        match update.entry["type"].as_str() {
            Some("text" | "thinking") => live.texts.retain(|text| update.entry["id"] != text.id),
            Some("started" | "ended") => live.texts.clear(),
            _ => {}
        }
        if live.pages.send(update).is_err() && live.texts.is_empty() {
            all.remove(&session);
        }
    }

    /// Keeps what an agent is writing, for pages that open before it is finished.
    fn write(&self, session: Uuid, entry: &Value, keys: &Keys) {
        let text =
            |value: &Value, field: &str| value[field].as_str().unwrap_or_default().to_owned();
        let mut all = lock(&self.live);
        let update = if entry["type"] == "writing" {
            let live = all.entry(session).or_default();
            let texts = entry["texts"].as_array().into_iter().flatten();
            let texts = texts.take(MOST_TEXTS).map(|one| {
                let id = text(one, "id").chars().take(LONGEST_ID).collect::<String>();
                let mut new = Text::new(keys.remove(&id));
                new.add(&text(one, "text"), keys);
                new
            });
            live.texts = texts.collect();
            live.writing()
        } else {
            // It may have been finished just now.
            let id = text(entry, "id");
            let Some(live) = all.get_mut(&session) else {
                return;
            };
            let Some(found) = live.texts.iter_mut().find(|text| text.id == id) else {
                return;
            };
            let more = found.add(&text(entry, "text"), keys);
            if more.is_empty() {
                return;
            }
            Update {
                number: None,
                entry: json!({ "type": "more", "id": id, "text": more }),
            }
        };
        if let Some(live) = all.get(&session)
            && live.pages.send(update).is_err()
            && live.texts.is_empty()
        {
            all.remove(&session);
        }
    }

    /// Keeps what an agent asks, and what became of it. A daemon that restarted doesn't
    /// know its questions any more, so nobody can answer them.
    async fn question(&self, session: Uuid, entry: Value) -> sqlx::Result<Vec<Update>> {
        let mut change = self.pool.begin().await?;
        if !lock_session(&mut change, session).await? {
            return Ok(Vec::new());
        }
        let id = entry["id"].as_str().unwrap_or_default().to_owned();
        let mut added = Vec::new();
        match entry["type"].as_str() {
            Some("asks") if !id.is_empty() && id.len() <= LONGEST_ID => {
                let new = sqlx::query(
                    "INSERT INTO session_questions (session_id, id) VALUES ($1, $2)
                     ON CONFLICT DO NOTHING",
                )
                .bind(session)
                .bind(&id)
                .execute(&mut *change)
                .await?;
                if new.rows_affected() == 1 {
                    added.extend(add_entry(&mut change, session, None, entry).await?);
                }
            }
            Some("settled") => {
                let open =
                    sqlx::query("DELETE FROM session_questions WHERE session_id = $1 AND id = $2")
                        .bind(session)
                        .bind(&id)
                        .execute(&mut *change)
                        .await?;
                if open.rows_affected() == 1 {
                    added.extend(add_entry(&mut change, session, None, entry).await?);
                }
            }
            Some("asking") => {
                let ids = entry["ids"].as_array().into_iter().flatten();
                let ids: Vec<&str> = ids.filter_map(Value::as_str).collect();
                let gone: Vec<String> = sqlx::query_scalar(
                    "DELETE FROM session_questions WHERE session_id = $1 AND NOT id = ANY($2)
                     RETURNING id",
                )
                .bind(session)
                .bind(ids)
                .fetch_all(&mut *change)
                .await?;
                for id in gone {
                    let entry = json!({ "type": "settled", "id": id, "answer": "none" });
                    added.extend(add_entry(&mut change, session, None, entry).await?);
                }
            }
            _ => {}
        }
        change.commit().await?;
        Ok(added)
    }

    /// Returns it if it was new.
    async fn store(&self, session: Uuid, source: i64, entry: Value) -> sqlx::Result<Vec<Update>> {
        let text = |field: &str| entry[field].as_str().unwrap_or_default();
        let mut change = self.pool.begin().await?;
        let kind = text("type");
        let title = (kind == "title").then(|| text("title").chars().take(LONGEST_TITLE));
        let working = match kind {
            "started" => Some(true),
            "ended" => Some(false),
            _ => None,
        };
        let exists = sqlx::query(
            "UPDATE sessions SET active_at = now(), working = coalesce($2, working),
                 title = coalesce($3, title)
             WHERE id = $1",
        )
        .bind(session)
        .bind(working)
        .bind(title.map(String::from_iter))
        .execute(&mut *change)
        .await?;
        if exists.rows_affected() == 0 {
            return Ok(Vec::new());
        }
        if kind == "prompt" {
            sqlx::query("DELETE FROM session_prompts WHERE id = $1 AND session_id = $2")
                .bind(text("id"))
                .bind(session)
                .execute(&mut *change)
                .await?;
            // The agent has something new to do, unless this is from before it had to stop.
            sqlx::query(
                "UPDATE sessions SET stopped_because = NULL WHERE id = $1 AND NOT stopping",
            )
            .bind(session)
            .execute(&mut *change)
            .await?;
        }
        let added = add_entry(&mut change, session, Some(source), entry).await?;
        change.commit().await?;
        Ok(added.into_iter().collect())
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
        let stopping: Vec<Stopping> = sqlx::query_as(
            "SELECT id, sandbox_id,
                 ARRAY(SELECT id FROM session_prompts p WHERE p.session_id = s.id AND sent)
                     AS prompts,
                 coalesce((SELECT max(source) FROM session_entries WHERE session_id = s.id), 0)
                     AS last
             FROM sessions s WHERE agent_id = $1 AND stopping AND NOT lost",
        )
        .bind(agent.id)
        .fetch_all(&self.pool)
        .await?;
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
                let body = json!({
                    "sandbox": one.sandbox_id, "prompts": one.prompts, "after": one.last
                });
                let path = format!("sessions/{}/stop", one.id);
                let answer = self.ask(agent, &path, &body).await?;
                if !answer.status().is_success() {
                    bail!("it answered a stop with {}", answer.status());
                }
                let answer = timeout(ANSWER_TIMEOUT, read(answer, LONGEST_LINE)).await??;
                let Stopped { missing, last } = serde_json::from_slice(&answer)?;
                let mut change = self.pool.begin().await?;
                lock_session(&mut change, one.id).await?;
                let dropped = drop_prompts(&mut change, one.id, &missing, keys).await?;
                change.commit().await?;
                for update in dropped {
                    self.tell(one.id, update);
                }
                lock(&followed.stopped).insert(one.id, last);
                last
            }
        };
        if last > one.last {
            return Ok(false);
        }
        sqlx::query("UPDATE sessions SET stopping = false WHERE id = $1")
            .bind(one.id)
            .execute(&self.pool)
            .await?;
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
             WHERE agent_id = $1 AND answer IS NOT NULL",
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
        sent: &mut Option<Needed>,
    ) -> anyhow::Result<()> {
        #[derive(sqlx::FromRow)]
        struct Waiting {
            id: String,
            session_id: Uuid,
            text: String,
            sandbox_id: Uuid,
            ai_connection_id: Uuid,
            model: String,
            first: bool,
        }
        keys.add(self.ai.keys(agent.owner_id).await?);
        // First, so that an agent can't use the key of a connection that ended.
        self.send_connections(agent, followed, sent).await?;
        if self.deliver_stops(agent, followed, keys).await? {
            self.send_connections(agent, followed, sent).await?;
            // It may have run only for this.
            self.hosts.sync(agent.host_id);
        }
        self.deliver_answers(agent).await?;
        let waiting: Vec<Waiting> = sqlx::query_as(
            "SELECT p.id, p.session_id, p.text, s.sandbox_id, s.ai_connection_id, s.model,
                 NOT EXISTS (SELECT 1 FROM session_entries e
                     WHERE e.session_id = s.id AND source IS NOT NULL) AS first
             FROM session_prompts p JOIN sessions s ON s.id = p.session_id
                 JOIN active_sessions a ON a.id = s.id
                 JOIN sandboxes b ON b.id = s.sandbox_id
             WHERE s.agent_id = $1 AND NOT stopping AND s.ai_connection_id IS NOT NULL
                 AND coalesce(clone, 'done') = 'done'
                 AND b.wanted = 'running' AND b.reported = 'running'
             ORDER BY p.created_at, p.id",
        )
        .bind(agent.id)
        .fetch_all(&self.pool)
        .await?;
        // Their sessions can't take a prompt yet. The others don't wait for that, and the next
        // prompts of the same session stay behind this one.
        let mut later = HashSet::new();
        for prompt in waiting {
            if later.contains(&prompt.session_id) {
                continue;
            }
            // Its owner may have just taken it back. Or they lost the machine.
            let still = sqlx::query(
                "UPDATE session_prompts SET sent = true WHERE id = $1 AND session_id IN (
                     SELECT s.id FROM sessions s JOIN active_sessions a ON a.id = s.id
                     WHERE NOT stopping AND s.ai_connection_id = $2)",
            )
            .bind(&prompt.id)
            .bind(prompt.ai_connection_id)
            .execute(&self.pool)
            .await?;
            if still.rows_affected() == 0 {
                continue;
            }
            let body = json!({
                "id": prompt.id,
                "text": prompt.text,
                "sandbox": prompt.sandbox_id,
                "connection": prompt.ai_connection_id,
                "model": prompt.model,
                "first": prompt.first,
            });
            let path = format!("sessions/{}/prompts", prompt.session_id);
            match self.ask(agent, &path, &body).await?.status() {
                StatusCode::NO_CONTENT => {}
                StatusCode::GONE => self.lose(prompt.session_id).await?,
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

    /// Ends a session whose files on the host are gone. If the agent was working, nobody
    /// can know what else it did, so that stays as it is.
    async fn lose(&self, session: Uuid) -> sqlx::Result<()> {
        let mut change = self.pool.begin().await?;
        for query in [
            "UPDATE sessions SET lost = true WHERE id = $1",
            "DELETE FROM session_prompts WHERE session_id = $1",
            "DELETE FROM session_questions WHERE session_id = $1",
        ] {
            sqlx::query(query)
                .bind(session)
                .execute(&mut *change)
                .await?;
        }
        change.commit().await
    }

    /// Gives the daemon exactly the keys that its active sessions use, if that changed. One
    /// that only has to stop doesn't get its key back, because it needs none for that.
    async fn send_connections(
        &self,
        agent: &Agent,
        followed: &Followed,
        sent: &mut Option<Needed>,
    ) -> anyhow::Result<()> {
        *lock(&followed.held) = None;
        let has: Vec<Uuid> = sent.iter().flatten().map(|(id, _)| *id).collect();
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
        if sent.as_ref() == Some(&needed) {
            *lock(&followed.held) = held;
            return Ok(());
        }
        let released = self.ai.release(agent.owner_id, &ids).await?;
        let models: HashMap<_, _> = needed.iter().cloned().collect();
        let connections: Vec<Value> = released
            .iter()
            .map(|(id, service, key)| {
                json!({
                    "id": id,
                    "provider": service.provider,
                    "address": service.address.as_ref().map(|address| address.as_str()),
                    "key": key.reveal(),
                    "models": models.get(id),
                })
            })
            .collect();
        let answer = self.ask(agent, "connections", &connections).await?;
        if !answer.status().is_success() {
            bail!("it refused the AI connections");
        }
        *sent = Some(needed);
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

/// Entries get their numbers one after the other while this is locked. Returns whether the
/// session still exists.
pub async fn lock_session(change: &mut PgConnection, session: Uuid) -> sqlx::Result<bool> {
    let found = sqlx::query("SELECT 1 FROM sessions WHERE id = $1 FOR UPDATE")
        .bind(session)
        .fetch_optional(change)
        .await?;
    Ok(found.is_some())
}

/// Saves an entry of a session that is locked, unless it has this one already. Show it
/// on open pages afterward.
async fn add_entry(
    change: &mut PgConnection,
    session: Uuid,
    source: Option<i64>,
    entry: Value,
) -> sqlx::Result<Option<Update>> {
    let number: Option<i64> = sqlx::query_scalar(
        "INSERT INTO session_entries (session_id, number, source, entry)
         SELECT $1, coalesce(max(number), 0) + 1, $2, $3 FROM session_entries
         WHERE session_id = $1
         ON CONFLICT (session_id, source) DO NOTHING RETURNING number",
    )
    .bind(session)
    .bind(source)
    .bind(&entry)
    .fetch_optional(change)
    .await?;
    Ok(number.map(|number| Update {
        number: Some(number),
        entry,
    }))
}

/// Takes back prompts of a session that is locked, but keeps showing them.
pub async fn drop_prompts(
    change: &mut PgConnection,
    session: Uuid,
    ids: &[String],
    keys: &Keys,
) -> sqlx::Result<Vec<Update>> {
    let mut dropped: Vec<(String, String)> = sqlx::query_as(
        "DELETE FROM session_prompts WHERE session_id = $1 AND id = ANY($2) RETURNING id, text",
    )
    .bind(session)
    .bind(ids)
    .fetch_all(&mut *change)
    .await?;
    // They sort by time.
    dropped.sort();
    let mut added = Vec::new();
    for (id, text) in dropped {
        for entry in [
            json!({ "type": "prompt", "id": id, "text": keys.remove(&text) }),
            json!({ "type": "dropped", "id": id }),
        ] {
            added.extend(add_entry(change, session, None, entry).await?);
        }
    }
    Ok(added)
}

/// Reads an answer line by line. Loses nothing if interrupted.
struct Lines {
    from: Incoming,
    buffer: Vec<u8>,
}

impl Lines {
    fn new(answer: Response<Incoming>) -> Self {
        Self {
            from: answer.into_body(),
            buffer: Vec::new(),
        }
    }

    async fn next(&mut self) -> anyhow::Result<Option<Vec<u8>>> {
        let mut searched = 0;
        loop {
            let found = self.buffer[searched..]
                .iter()
                .position(|byte| *byte == b'\n');
            if let Some(end) = found {
                let rest = self.buffer.split_off(searched + end + 1);
                return Ok(Some(std::mem::replace(&mut self.buffer, rest)));
            }
            searched = self.buffer.len();
            if searched > LONGEST_LINE {
                bail!("it sent a line that is too long");
            }
            let Some(frame) = self.from.frame().await else {
                return Ok(None);
            };
            if let Some(data) = frame?.data_ref() {
                self.buffer.extend_from_slice(data);
            }
        }
    }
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
    }
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT id, owner_id, backend, cpu_millis, memory_mb,
             id IN (SELECT id FROM active_agents) AS active
         FROM agents a WHERE host_id = $1",
    )
    .bind(host)
    .fetch_all(pool)
    .await?;
    let services: Vec<(Uuid, String, Option<String>)> = sqlx::query_as(
        "SELECT DISTINCT agent_id, provider, address
         FROM active_sessions s JOIN agents a ON a.id = agent_id
             JOIN ai_connections c ON c.id = ai_connection_id
         WHERE host_id = $1",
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
    let describe = |row: Row| v1::Sandbox {
        id: row.id.to_string(),
        owner_id: row.owner_id.to_string(),
        machine_id: String::new(),
        wanted: if row.active {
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
        }),
    };
    let mut describe = describe;
    Ok(rows.into_iter().map(&mut describe).collect())
}
