//! People's conversations with agents. The database has a copy of everything in them,
//! so they can be read without the host.

use std::collections::VecDeque;

use futures_util::{Stream, stream::unfold};
use serde_json::{Value, json};
use sqlx::PgPool;
use time::OffsetDateTime;
use tokio::sync::broadcast::{Receiver, error::RecvError};
use uuid::Uuid;

use crate::{
    access::usable_machine,
    agents::{Agents, Update},
    hosts::lock_host_of_machine,
    identity::SignedIn,
    name::Name,
    sandboxes::{Denied, Sandboxes},
};

/// What an agent daemon may use.
const AGENT_CPU_MILLIS: i32 = 1000;
const AGENT_MEMORY_MB: i32 = 1024;

const MOST_LISTED: i64 = 200;
const ENTRIES_AT_ONCE: i64 = 200;

#[derive(Clone)]
pub struct Sessions {
    pool: PgPool,
    sandboxes: Sandboxes,
    agents: Agents,
}

pub struct NewSession {
    pub machine: Uuid,
    pub ai_connection: Uuid,
    pub model: String,
    pub text: String,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Session {
    id: Uuid,
    title: String,
    machine_id: Option<Uuid>,
    machine_name: String,
    sandbox_id: Option<Uuid>,
    ai_connection_id: Option<Uuid>,
    model: String,
    #[serde(with = "time::serde::rfc3339")]
    created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    active_at: OffsetDateTime,
    state: State,
    /// What keeps the agent from working right now.
    problem: Option<String>,
    /// Why it can never continue, if so.
    ended_because: Option<&'static str>,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "lowercase")]
enum State {
    /// A prompt waits for its machine.
    Starting,
    Working,
    Idle,
}

#[derive(sqlx::FromRow)]
struct Row {
    id: Uuid,
    title: String,
    machine_id: Option<Uuid>,
    machine_name: String,
    sandbox_id: Option<Uuid>,
    ai_connection_id: Option<Uuid>,
    model: String,
    created_at: OffsetDateTime,
    active_at: OffsetDateTime,
    working: bool,
    lost: bool,
    waiting: bool,
    host_id: Option<Uuid>,
    agent_reported: Option<String>,
    agent_problem: Option<String>,
    sandbox_wanted: Option<String>,
    sandbox_reported: Option<String>,
    sandbox_problem: Option<String>,
}

const SESSION: &str = "SELECT s.*, host_id,
        EXISTS (SELECT 1 FROM session_prompts p WHERE p.session_id = s.id) AS waiting,
        a.reported AS agent_reported, a.problem AS agent_problem, b.wanted AS sandbox_wanted,
        b.reported AS sandbox_reported, b.problem AS sandbox_problem
    FROM sessions s LEFT JOIN agents a ON a.id = agent_id
        LEFT JOIN sandboxes b ON b.id = sandbox_id";

impl Row {
    fn ended_because(&self) -> Option<&'static str> {
        if self.lost {
            Some("The agent's files on this machine are gone, so this session can't continue.")
        } else if self.machine_id.is_none() || self.host_id.is_none() {
            Some("Its machine was removed, so this session can't continue.")
        } else if self
            .sandbox_wanted
            .as_deref()
            .is_none_or(|wanted| wanted == "deleted")
        {
            Some("Its sandbox was deleted, so this session can't continue.")
        } else if self.ai_connection_id.is_none() {
            Some("Its AI connection was disconnected, so this session can't continue.")
        } else {
            None
        }
    }

    fn describe(self, is_online: impl Fn(Uuid) -> bool) -> Session {
        let row = self;
        let ended_because = row.ended_because();
        let state = match (row.waiting, row.working) {
            _ if ended_because.is_some() => State::Idle,
            (_, true) => State::Working,
            (true, false) => State::Starting,
            (false, false) => State::Idle,
        };
        let failed = |reported: &Option<String>| reported.as_deref() == Some("failed");
        let problem = match state {
            State::Idle => None,
            _ if !row.host_id.is_some_and(is_online) => {
                Some("This machine is offline. The session continues once it is back.".into())
            }
            _ if row.sandbox_wanted.as_deref() == Some("stopped") => {
                Some("The sandbox of this session was stopped.".into())
            }
            _ if failed(&row.sandbox_reported) => row.sandbox_problem,
            _ if failed(&row.agent_reported) => row.agent_problem,
            _ => None,
        };
        Session {
            id: row.id,
            title: row.title,
            machine_id: row.machine_id,
            machine_name: row.machine_name,
            sandbox_id: row.sandbox_id,
            ai_connection_id: row.ai_connection_id,
            model: row.model,
            created_at: row.created_at,
            active_at: row.active_at,
            state,
            problem,
            ended_because,
        }
    }
}

/// A prompt that hasn't reached the agent yet.
#[derive(sqlx::FromRow, serde::Serialize)]
pub struct Waiting {
    id: String,
    text: String,
}

impl Sessions {
    pub fn new(pool: PgPool, sandboxes: Sandboxes, agents: Agents) -> Self {
        Self {
            pool,
            sandboxes,
            agents,
        }
    }

    /// The person's own sessions, the latest first.
    pub async fn list(&self, of: &SignedIn) -> sqlx::Result<Vec<Session>> {
        let query = format!("{SESSION} WHERE s.owner_id = $1 ORDER BY active_at DESC LIMIT $2");
        let rows: Vec<Row> = sqlx::query_as(sqlx::AssertSqlSafe(query))
            .bind(of.user_id)
            .bind(MOST_LISTED)
            .fetch_all(&self.pool)
            .await?;
        let is_online = |host| self.sandboxes.hosts.is_online(host);
        let sessions = rows.into_iter().map(|row| row.describe(is_online));
        Ok(sessions.collect())
    }

    async fn find(&self, of: &SignedIn, id: Uuid) -> sqlx::Result<Option<Row>> {
        let query = format!("{SESSION} WHERE s.id = $1 AND s.owner_id = $2");
        sqlx::query_as(sqlx::AssertSqlSafe(query))
            .bind(id)
            .bind(of.user_id)
            .fetch_optional(&self.pool)
            .await
    }

    /// Finds one of the person's own sessions, with the prompts that still wait.
    pub async fn get(
        &self,
        of: &SignedIn,
        id: Uuid,
    ) -> sqlx::Result<Option<(Session, Vec<Waiting>)>> {
        // First, so that a prompt which arrives in between isn't missing from both.
        let waiting = sqlx::query_as(
            "SELECT id, text FROM session_prompts WHERE session_id = $1 ORDER BY created_at, id",
        )
        .bind(id)
        .fetch_all(&self.pool)
        .await?;
        let row = self.find(of, id).await?;
        let is_online = |host| self.sandboxes.hosts.is_online(host);
        Ok(row.map(|row| (row.describe(is_online), waiting)))
    }

    /// Creates a session with a sandbox of its own. Returns its ID.
    pub async fn create(
        &self,
        by: &SignedIn,
        new: &NewSession,
    ) -> sqlx::Result<Result<Uuid, Denied>> {
        let mut change = self.pool.begin().await?;
        let Some(host) = lock_host_of_machine(&mut change, new.machine).await? else {
            return Ok(Err(Denied::Missing));
        };
        let connection =
            sqlx::query("SELECT 1 FROM ai_connections WHERE id = $1 AND owner_id = $2 FOR SHARE")
                .bind(new.ai_connection)
                .bind(by.user_id)
                .fetch_optional(&mut *change)
                .await?;
        if connection.is_none() {
            return Ok(Err(Denied::Missing));
        }
        let agent = needs_agent(&mut change, host, by.user_id).await?;
        let name = Name::fixed("Session sandbox");
        let created = self
            .sandboxes
            .create_in(&mut change, by, new.machine, &name, agent)
            .await?;
        let (sandbox, machine) = match created {
            Ok(created) => created,
            Err(denied) => return Ok(Err(denied)),
        };
        let id: Uuid = sqlx::query_scalar(
            "WITH agent AS (
                 INSERT INTO agents (host_id, owner_id, backend, cpu_millis, memory_mb)
                 VALUES ($1, $2, $3, $4, $5)
                 ON CONFLICT (host_id, owner_id) DO UPDATE SET backend = agents.backend
                 RETURNING id)
             INSERT INTO sessions (owner_id, agent_id, machine_id, machine_name, sandbox_id,
                 ai_connection_id, model)
             SELECT $2, id, $6, $7, $8, $9, $10 FROM agent RETURNING id",
        )
        .bind(host)
        .bind(by.user_id)
        .bind(&machine.sandboxes.backend)
        .bind(AGENT_CPU_MILLIS)
        .bind(AGENT_MEMORY_MB)
        .bind(machine.id)
        .bind(&machine.name)
        .bind(sandbox)
        .bind(new.ai_connection)
        .bind(&new.model)
        .fetch_one(&mut *change)
        .await?;
        add_prompt(&mut change, id, &new.text).await?;
        change.commit().await?;
        self.sandboxes.hosts.sync(host);
        Ok(Ok(id))
    }

    /// Continues one of the person's own sessions. It starts its sandbox if needed.
    pub async fn prompt(
        &self,
        by: &SignedIn,
        id: Uuid,
        text: &str,
    ) -> sqlx::Result<Result<(), Denied>> {
        let Some(row) = self.find(by, id).await? else {
            return Ok(Err(Denied::Missing));
        };
        if let Some(reason) = row.ended_because() {
            return Ok(Denied::unavailable(reason));
        }
        let (Some(machine), Some(sandbox)) = (row.machine_id, row.sandbox_id) else {
            return Ok(Err(Denied::Missing));
        };
        let mut change = self.pool.begin().await?;
        let Some(host) = lock_host_of_machine(&mut change, machine).await? else {
            return Ok(Err(Denied::Missing));
        };
        if usable_machine(&mut *change, by.user_id, machine)
            .await?
            .is_none()
        {
            return Ok(Denied::unavailable("You can't use this machine any more."));
        }
        if !self.sandboxes.hosts.is_online(host) {
            return Ok(Denied::unavailable("This machine is offline."));
        }
        let agent = needs_agent(&mut change, host, by.user_id).await?;
        let started = self
            .sandboxes
            .set_running_in(&mut change, by, sandbox, true, agent)
            .await?;
        if let Err(denied) = started {
            return Ok(Err(denied));
        }
        add_prompt(&mut change, id, text).await?;
        change.commit().await?;
        self.sandboxes.hosts.sync(host);
        self.agents.look(host).await?;
        Ok(Ok(()))
    }

    /// Everything after an entry, and then whatever happens, as lines of JSON.
    pub async fn follow(
        &self,
        of: &SignedIn,
        id: Uuid,
        after: i64,
    ) -> sqlx::Result<Option<impl Stream<Item = String> + Send + use<>>> {
        if self.find(of, id).await?.is_none() {
            return Ok(None);
        }
        let follower = Follower {
            pool: self.pool.clone(),
            session: id,
            // Before reading what is saved, so that nothing falls in between.
            updates: self.agents.watch(id),
            after,
            behind: true,
            ready: false,
            lines: VecDeque::new(),
        };
        Ok(Some(unfold(follower, Follower::next)))
    }
}

struct Follower {
    pool: PgPool,
    session: Uuid,
    updates: Receiver<Update>,
    after: i64,
    /// There may be more in the database.
    behind: bool,
    /// Has said that it is up to date.
    ready: bool,
    lines: VecDeque<String>,
}

impl Follower {
    async fn next(mut self) -> Option<(String, Self)> {
        loop {
            if let Some(line) = self.lines.pop_front() {
                return Some((line, self));
            }
            if self.behind {
                let saved: Vec<(i64, Value)> = sqlx::query_as(
                    "SELECT number, entry FROM session_entries
                     WHERE session_id = $1 AND number > $2 ORDER BY number LIMIT $3",
                )
                .bind(self.session)
                .bind(self.after)
                .bind(ENTRIES_AT_ONCE)
                .fetch_all(&self.pool)
                .await
                .ok()?;
                self.behind = saved.len() as i64 == ENTRIES_AT_ONCE;
                for (number, entry) in saved {
                    self.after = number;
                    self.lines.push_back(line(Some(number), entry));
                }
                if !self.behind && !self.ready {
                    self.ready = true;
                    self.lines.push_back(line(None, json!({ "type": "ready" })));
                }
                continue;
            }
            match self.updates.recv().await {
                Ok(Update { number, entry }) => {
                    if let Some(number) = number {
                        if number <= self.after {
                            continue;
                        }
                        self.after = number;
                    }
                    self.lines.push_back(line(number, entry));
                }
                Err(RecvError::Lagged(_)) => self.behind = true,
                Err(RecvError::Closed) => return None,
            }
        }
    }
}

fn line(number: Option<i64>, mut entry: Value) -> String {
    if let Some(number) = number {
        entry["number"] = number.into();
    }
    format!("{entry}\n")
}

/// What the person's agent daemon takes on this host, unless it runs already.
async fn needs_agent(
    change: &mut sqlx::PgConnection,
    host: Uuid,
    owner: Uuid,
) -> sqlx::Result<Option<(i32, i32)>> {
    let runs = sqlx::query(
        "SELECT 1 FROM agents a JOIN active_sessions s ON agent_id = a.id
         WHERE host_id = $1 AND owner_id = $2 LIMIT 1",
    )
    .bind(host)
    .bind(owner)
    .fetch_optional(change)
    .await?;
    Ok(runs
        .is_none()
        .then_some((AGENT_CPU_MILLIS, AGENT_MEMORY_MB)))
}

async fn add_prompt(
    change: &mut sqlx::PgConnection,
    session: Uuid,
    text: &str,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE sessions SET active_at = now() WHERE id = $1")
        .bind(session)
        .execute(&mut *change)
        .await?;
    sqlx::query("INSERT INTO session_prompts (id, session_id, text) VALUES ($1, $2, $3)")
        .bind(message_id(OffsetDateTime::now_utc(), Uuid::new_v4()))
        .bind(session)
        .bind(text)
        .execute(change)
        .await?;
    Ok(())
}

/// In OpenCode's form, which sorts by time. Choosing it here lets us send a prompt
/// twice without the agent seeing it twice.
fn message_id(now: OffsetDateTime, random: Uuid) -> String {
    let millis = now.unix_timestamp_nanos() / 1_000_000;
    let time = (millis as u64 * 0x1000) & 0xffff_ffff_ffff;
    let random = &random.simple().to_string()[..14];
    format!("msg_{time:012x}{random}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn message_ids_sort_among_those_of_opencode() {
        // One that OpenCode made at this time.
        let now = OffsetDateTime::from_unix_timestamp_nanos(1_798_351_832_439 * 1_000_000).unwrap();
        let id = message_id(now, Uuid::nil());
        assert_eq!(id.len(), "msg_2b61f40a70017QPFYVw1TC10x4".len());
        assert!(id.starts_with("msg_2b61f4"), "{id}");
    }
}
