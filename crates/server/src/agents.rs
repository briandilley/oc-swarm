//! Talks to the agent daemons on hosts. Each has its own connection, which brings
//! everything that happens in its sessions and takes the prompts for them.

use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use anyhow::{Context, bail};
use axum::body::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::{Request, Response, StatusCode, body::Incoming, client::conn::http1, header};
use hyper_util::rt::TokioIo;
use serde::Serialize;
use serde_json::{Value, json};
use sqlx::PgPool;
use swarm_protocol::v1::{self, sandbox::Wanted};
use tokio::{
    sync::{Notify, broadcast},
    time::{Instant, interval, timeout},
};
use uuid::Uuid;

use crate::{ai::AiConnections, hosts::Hosts, providers::Service};

const ANSWER_TIMEOUT: Duration = Duration::from_secs(20);
/// Daemons say something every 5 seconds.
const SILENCE_TIMEOUT: Duration = Duration::from_secs(20);
/// Finds what nobody announced, such as a sandbox that is ready now.
const DELIVER_EVERY: Duration = Duration::from_secs(2);
const LONGEST_LINE: usize = 4 * 1024 * 1024;
/// How far a page may fall behind before it has to load the rest again.
const MOST_WAITING: usize = 1024;

#[derive(Clone)]
pub struct Agents(Arc<Inner>);

struct Inner {
    pool: PgPool,
    hosts: Hosts,
    ai: AiConnections,
    /// The daemons it is connected to, and how to say that there is more to deliver.
    followed: Mutex<HashMap<Uuid, Arc<Notify>>>,
    /// Pages that show a session right now.
    watched: Mutex<HashMap<Uuid, broadcast::Sender<Update>>>,
}

/// Something that just happened in a session.
#[derive(Clone)]
pub struct Update {
    /// Missing for parts of a text that is still being written.
    pub number: Option<i64>,
    pub entry: Value,
}

#[derive(Clone, sqlx::FromRow)]
struct Agent {
    id: Uuid,
    host_id: Uuid,
    owner_id: Uuid,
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
            watched: Mutex::default(),
        }))
    }

    /// Everything that happens in a session from now on.
    pub fn watch(&self, session: Uuid) -> broadcast::Receiver<Update> {
        let mut watched = lock(&self.0.watched);
        let updates = watched.entry(session);
        updates
            .or_insert_with(|| broadcast::channel(MOST_WAITING).0)
            .subscribe()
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
            if let Some(more) = followed.get(&agent.id) {
                more.notify_one();
                continue;
            }
            let more = Arc::new(Notify::new());
            followed.insert(agent.id, more.clone());
            let inner = self.0.clone();
            tokio::spawn(async move {
                if let Err(error) = inner.follow(&agent, &more).await {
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
    async fn follow(&self, agent: &Agent, more: &Notify) -> anyhow::Result<()> {
        let mut sent = Needed::new();
        self.send_connections(agent, &mut sent).await?;
        let positions: Vec<(Uuid, i64)> = sqlx::query_as(
            "SELECT id, coalesce((SELECT max(number) FROM session_entries WHERE session_id = s.id), 0)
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
                    self.receive(agent, &mut known, &line).await?;
                }
                () = more.notified() => self.deliver(agent, &mut sent).await?,
                _ = deliver.tick() => {
                    if heard.elapsed() > SILENCE_TIMEOUT {
                        bail!("it stopped answering");
                    }
                    self.deliver(agent, &mut sent).await?;
                }
            }
        }
    }

    async fn receive(
        &self,
        agent: &Agent,
        known: &mut HashSet<Uuid>,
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
        // It can only speak for its own sessions.
        if !known.contains(&session) {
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
        clean(&mut entry);
        if let Some(number) = number
            && !self.store(session, number, &entry).await?
        {
            return Ok(());
        }
        let mut watched = lock(&self.watched);
        if let Some(updates) = watched.get(&session)
            && updates.send(Update { number, entry }).is_err()
        {
            watched.remove(&session);
        }
        Ok(())
    }

    /// Returns whether it was new.
    async fn store(&self, session: Uuid, number: i64, entry: &Value) -> sqlx::Result<bool> {
        let text = |field: &str| entry[field].as_str().unwrap_or_default();
        let mut change = self.pool.begin().await?;
        let kind = text("type");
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
        .bind((kind == "title").then(|| text("title")))
        .execute(&mut *change)
        .await?;
        if exists.rows_affected() == 0 {
            return Ok(false);
        }
        let added =
            sqlx::query("INSERT INTO session_entries VALUES ($1, $2, $3) ON CONFLICT DO NOTHING")
                .bind(session)
                .bind(number)
                .bind(entry)
                .execute(&mut *change)
                .await?;
        if kind == "prompt" {
            sqlx::query("DELETE FROM session_prompts WHERE id = $1 AND session_id = $2")
                .bind(text("id"))
                .bind(session)
                .execute(&mut *change)
                .await?;
        }
        change.commit().await?;
        Ok(added.rows_affected() == 1)
    }

    /// Sends the prompts whose sandboxes are ready. Until they come back as entries they
    /// are sent again, which the daemon notices.
    async fn deliver(&self, agent: &Agent, sent: &mut Needed) -> anyhow::Result<()> {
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
        self.send_connections(agent, sent).await?;
        let waiting: Vec<Waiting> = sqlx::query_as(
            "SELECT p.id, p.session_id, p.text, s.sandbox_id, s.ai_connection_id, s.model,
                 NOT EXISTS (SELECT 1 FROM session_entries e WHERE e.session_id = s.id) AS first
             FROM session_prompts p JOIN sessions s ON s.id = p.session_id
                 JOIN active_sessions a ON a.id = s.id
                 JOIN sandboxes b ON b.id = s.sandbox_id
             WHERE s.agent_id = $1 AND b.wanted = 'running' AND b.reported = 'running'
             ORDER BY p.created_at, p.id",
        )
        .bind(agent.id)
        .fetch_all(&self.pool)
        .await?;
        for prompt in waiting {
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
                StatusCode::GONE => {
                    let mut change = self.pool.begin().await?;
                    sqlx::query("UPDATE sessions SET lost = true, working = false WHERE id = $1")
                        .bind(prompt.session_id)
                        .execute(&mut *change)
                        .await?;
                    sqlx::query("DELETE FROM session_prompts WHERE session_id = $1")
                        .bind(prompt.session_id)
                        .execute(&mut *change)
                        .await?;
                    change.commit().await?;
                }
                status => bail!("it answered a prompt with {status}"),
            }
        }
        Ok(())
    }

    /// Gives the daemon exactly the keys that its active sessions use, if that changed.
    async fn send_connections(&self, agent: &Agent, sent: &mut Needed) -> anyhow::Result<()> {
        let needed: Needed = sqlx::query_as(
            "SELECT ai_connection_id, array_agg(DISTINCT model ORDER BY model)
             FROM active_sessions WHERE agent_id = $1 GROUP BY ai_connection_id
             ORDER BY ai_connection_id",
        )
        .bind(agent.id)
        .fetch_all(&self.pool)
        .await?;
        if needed == *sent {
            return Ok(());
        }
        let ids: Vec<Uuid> = needed.iter().map(|(id, _)| *id).collect();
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
        *sent = needed;
        Ok(())
    }

    async fn ask(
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
        let answer = async {
            let (mut sender, connection) = http1::handshake(TokioIo::new(stream)).await?;
            // Ends along with the answer.
            tokio::spawn(connection);
            sender.send_request(request).await
        };
        let answer = timeout(ANSWER_TIMEOUT, answer).await;
        Ok(answer.context("it isn't answering")??)
    }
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

/// The database refuses this one character, which output may contain.
fn clean(value: &mut Value) {
    let fix = |text: &str| text.replace('\0', "\u{fffd}");
    match value {
        Value::String(text) if text.contains('\0') => *text = fix(text),
        Value::Array(items) => items.iter_mut().for_each(clean),
        Value::Object(fields) => {
            if fields.keys().any(|name| name.contains('\0')) {
                let old = std::mem::take(fields);
                fields.extend(old.into_iter().map(|(name, value)| (fix(&name), value)));
            }
            fields.values_mut().for_each(clean);
        }
        _ => {}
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
             EXISTS (SELECT 1 FROM active_sessions WHERE agent_id = a.id) AS active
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
