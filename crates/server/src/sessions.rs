//! People's conversations with agents. The database has a copy of everything in them,
//! so they can be read without the host.

use std::collections::{HashSet, VecDeque};

use futures_util::{Stream, stream::unfold};
use serde_json::{Value, json};
use sqlx::PgPool;
use time::OffsetDateTime;
use tokio::sync::broadcast::{Receiver, error::RecvError};
use uuid::Uuid;

use crate::{
    access::usable_machine,
    agents::{Agents, Changes, KeyHolder, Update, drop_prompts, lock_session},
    audit::{Action, Entry},
    hosts::{Hosts, lock_host_of_machine},
    identity::SignedIn,
    name::Name,
    redact::Keys,
    repositories::{Clones, Repository, STOPPED},
    sandboxes::{Denied, Sandboxes, want},
};

/// What an agent daemon may use.
const AGENT_CPU_MILLIS: i32 = 1000;
const AGENT_MEMORY_MB: i32 = 1024;

const NO_CONNECTION: &str =
    "The AI connection of this session was disconnected. Choose another one to continue.";

const MOST_LISTED: i64 = 200;
const ENTRIES_AT_ONCE: i64 = 200;

#[derive(Clone)]
pub struct Sessions {
    pool: PgPool,
    sandboxes: Sandboxes,
    agents: Agents,
    clones: Clones,
}

pub struct NewSession {
    pub machine: Uuid,
    pub ai_connection: Uuid,
    pub model: String,
    pub text: String,
    /// What a device calls its first prompt, if it said so.
    pub prompt: Option<Uuid>,
    pub repository: Option<Repository>,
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
    /// What it started from, unless that was an empty folder.
    repository: Option<String>,
    branch: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    active_at: OffsetDateTime,
    state: State,
    /// The agent hears about it soon.
    stopping: bool,
    /// What keeps the agent from working right now.
    problem: Option<String>,
    /// Why the agent stopped or can't work, unless its owner stopped it, and how to go on.
    stopped_because: Option<String>,
    /// Why it can never continue, if so.
    ended_because: Option<&'static str>,
    /// Its machine is, so nothing new arrives.
    offline: bool,
    /// The agent may have done more than the server knows about.
    behind: bool,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
enum State {
    /// A prompt waits for its machine.
    Starting,
    Cloning,
    /// There is no repository to work on, and the problem says why.
    NotCloned,
    Working,
    /// The agent waits for an answer.
    Asking,
    Idle,
}

#[derive(sqlx::FromRow)]
struct Row {
    id: Uuid,
    title: String,
    agent_id: Option<Uuid>,
    machine_id: Option<Uuid>,
    machine_name: String,
    sandbox_id: Option<Uuid>,
    ai_connection_id: Option<Uuid>,
    model: String,
    repository: Option<String>,
    branch: Option<String>,
    clone: Option<String>,
    clone_problem: String,
    created_at: OffsetDateTime,
    active_at: OffsetDateTime,
    working: bool,
    helping: bool,
    lost: bool,
    stopping: bool,
    stopped_because: Option<String>,
    usable: bool,
    waiting: bool,
    sent: bool,
    asking: bool,
    begun: bool,
    host_id: Option<Uuid>,
    agent_reported: Option<String>,
    agent_problem: Option<String>,
    sandbox_wanted: Option<String>,
    sandbox_reported: Option<String>,
    sandbox_problem: Option<String>,
}

const SESSION: &str = "SELECT s.*, host_id,
        EXISTS (SELECT 1 FROM runners r
            WHERE r.machine_id = s.machine_id AND r.user_id = s.owner_id) AS usable,
        EXISTS (SELECT 1 FROM session_prompts p WHERE p.session_id = s.id) AS waiting,
        EXISTS (SELECT 1 FROM session_prompts p WHERE p.session_id = s.id AND sent) AS sent,
        EXISTS (SELECT 1 FROM session_questions q
            WHERE q.session_id = s.id AND answer IS NULL) AS asking,
        EXISTS (SELECT 1 FROM session_entries e
            WHERE e.session_id = s.id AND source IS NOT NULL) AS begun,
        a.reported AS agent_reported, a.problem AS agent_problem, b.wanted AS sandbox_wanted,
        b.reported AS sandbox_reported, b.problem AS sandbox_problem
    FROM sessions s LEFT JOIN agents a ON a.id = agent_id
        LEFT JOIN sandboxes b ON b.id = sandbox_id";

impl Row {
    fn ended_because(&self) -> Option<&'static str> {
        if self.lost {
            Some("The agent's files on this machine are gone, so this session can't continue.")
        } else if self.machine_id.is_none() || self.host_id.is_none() {
            Some("You can't use its machine any more, so this session can't continue.")
        } else if self
            .sandbox_wanted
            .as_deref()
            .is_none_or(|wanted| wanted == "deleted")
        {
            Some("Its sandbox was deleted, so this session can't continue.")
        } else {
            None
        }
    }

    /// Why the agent stopped, and how it goes on. While its machine is offline, that is the
    /// next thing to know, and it shows by itself. So does a new prompt that already waits.
    fn stopped_because(&self, online: bool) -> Option<String> {
        // Someone without access to the machine only learns that.
        if !self.usable {
            let why = "You can't use this machine any more. The agent can continue once you have \
                       access again.";
            return Some(why.into());
        }
        if self.ai_connection_id.is_none() {
            return Some(NO_CONNECTION.into());
        }
        let (why, next) = match self.stopped_because.as_deref()? {
            "access" => (
                "The agent stopped because you lost access to its machine.",
                "You have it again, so send a prompt to continue.",
            ),
            "revoked" => (
                "The agent stopped because an administrator disconnected its machine.",
                "It is connected again, so send a prompt to continue.",
            ),
            "restart" => (
                "The agent was interrupted and had to be started again. Nothing it was doing goes \
                 on by itself.",
                "Send a prompt to continue.",
            ),
            _ => (
                "The agent stopped because its machine lost contact with the server or restarted.",
                "Send a prompt to continue.",
            ),
        };
        Some(if online && !self.waiting {
            format!("{why} {next}")
        } else {
            why.into()
        })
    }

    /// Whether the agent may have done something that nobody told the server yet.
    fn is_behind(&self, online: bool, agents: &Agents) -> bool {
        if online && (self.agent_id).is_some_and(|agent| agents.is_synced(agent, self.id)) {
            return false;
        }
        // After the end of a turn there is hardly ever more. Only a command that the agent
        // left in the background wakes it again.
        let unfinished = self.working || self.helping || self.stopping;
        if online {
            unfinished && self.begun
        } else {
            unfinished || self.sent
        }
    }

    fn describe(self, hosts: &Hosts, agents: &Agents) -> Session {
        let row = self;
        let ended_because = row.ended_because();
        let online = row.usable && row.host_id.is_some_and(|host| hosts.is_online(host));
        let stopped_because = match ended_because {
            None => row.stopped_because(online),
            Some(_) => None,
        };
        let behind = row.is_behind(online, agents);
        let clone = row.clone.as_deref();
        let state = match (row.waiting, row.working || row.helping) {
            _ if ended_because.is_some() || !row.usable => State::Idle,
            _ if clone == Some("failed") => State::NotCloned,
            _ if clone == Some("waiting") => match row.sandbox_reported.as_deref() {
                Some("running") => State::Cloning,
                _ => State::Starting,
            },
            // It has to stop, so it doesn't work or wait for an answer any more.
            _ if stopped_because.is_some() && row.stopping => State::Idle,
            _ if row.asking => State::Asking,
            (_, true) => State::Working,
            (true, false) => State::Starting,
            (false, false) => State::Idle,
        };
        let failed = |reported: &Option<String>| reported.as_deref() == Some("failed");
        let problem = match state {
            State::Idle => None,
            State::NotCloned => Some(row.clone_problem),
            _ if !online => {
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
            repository: row.repository,
            branch: row.branch,
            created_at: row.created_at,
            active_at: row.active_at,
            state,
            // Without access, this would tell whether the machine is online.
            stopping: row.stopping && row.usable,
            problem,
            stopped_because,
            ended_because,
            offline: !online && ended_because.is_none() && row.usable,
            behind: behind && row.usable,
        }
    }
}

/// A prompt that hasn't reached the agent yet.
#[derive(sqlx::FromRow, serde::Serialize)]
pub struct Waiting {
    id: String,
    text: String,
}

/// What the person decided about something the agent asked.
#[derive(Clone, Copy, serde::Deserialize, serde::Serialize, sqlx::Type)]
#[serde(rename_all = "lowercase")]
#[sqlx(type_name = "text", rename_all = "lowercase")]
pub enum Answer {
    /// Only this time.
    Once,
    /// Also anything similar, until the session ends.
    Session,
    Refuse,
}

/// An answer that hasn't reached the agent yet.
#[derive(sqlx::FromRow, serde::Serialize)]
pub struct Answered {
    id: String,
    answer: Answer,
}

/// Something that an agent waits for its owner to answer.
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Asking {
    id: String,
    session_id: Uuid,
    title: String,
    machine_name: String,
}

/// A session as its owner sees it when they open it.
#[derive(serde::Serialize)]
pub struct Shown {
    #[serde(flatten)]
    session: Session,
    waiting: Vec<Waiting>,
    answered: Vec<Answered>,
}

impl Sessions {
    pub fn new(pool: PgPool, sandboxes: Sandboxes, agents: Agents, clones: Clones) -> Self {
        Self {
            pool,
            sandboxes,
            agents,
            clones,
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
        let describe = |row: Row| row.describe(&self.sandboxes.hosts, &self.agents);
        Ok(rows.into_iter().map(describe).collect())
    }

    async fn find(&self, of: &SignedIn, id: Uuid) -> sqlx::Result<Option<Row>> {
        let query = format!("{SESSION} WHERE s.id = $1 AND s.owner_id = $2");
        sqlx::query_as(sqlx::AssertSqlSafe(query))
            .bind(id)
            .bind(of.user_id)
            .fetch_optional(&self.pool)
            .await
    }

    /// Finds one of the person's own sessions, with what still has to reach the agent.
    pub async fn get(&self, of: &SignedIn, id: Uuid) -> sqlx::Result<Option<Shown>> {
        // First, so that a prompt which arrives in between isn't missing from both.
        let waiting = sqlx::query_as(
            "SELECT id, text FROM session_prompts WHERE session_id = $1 ORDER BY created_at, id",
        )
        .bind(id)
        .fetch_all(&self.pool)
        .await?;
        let answered = sqlx::query_as(
            "SELECT id, answer FROM session_questions WHERE session_id = $1 AND answer IS NOT NULL",
        )
        .bind(id)
        .fetch_all(&self.pool)
        .await?;
        let row = self.find(of, id).await?;
        Ok(row.map(|row| Shown {
            session: row.describe(&self.sandboxes.hosts, &self.agents),
            waiting,
            answered,
        }))
    }

    /// What the person can answer right now, in any of their own sessions.
    pub async fn asking(&self, of: &SignedIn) -> sqlx::Result<Vec<Asking>> {
        let query = format!(
            "{SESSION} WHERE s.owner_id = $1 AND NOT stopping AND EXISTS (SELECT 1
                 FROM session_questions q WHERE q.session_id = s.id AND answer IS NULL)
             ORDER BY active_at, s.id LIMIT $2"
        );
        let rows: Vec<Row> = sqlx::query_as(sqlx::AssertSqlSafe(query))
            .bind(of.user_id)
            .bind(MOST_LISTED)
            .fetch_all(&self.pool)
            .await?;
        let mut sessions = rows;
        sessions.retain(|row| row.ended_because().is_none());
        let ids: Vec<Uuid> = sessions.iter().map(|row| row.id).collect();
        let questions: Vec<(String, i32)> = sqlx::query_as(
            "SELECT id, array_position($1, session_id) FROM session_questions
             WHERE session_id = ANY($1) AND answer IS NULL ORDER BY 2, id LIMIT $2",
        )
        .bind(&ids)
        .bind(MOST_LISTED)
        .fetch_all(&self.pool)
        .await?;
        let describe = |(id, position): (String, i32)| {
            // PostgreSQL counts from one.
            let session = &sessions[position as usize - 1];
            Asking {
                id,
                session_id: session.id,
                title: session.title.clone(),
                machine_name: session.machine_name.clone(),
            }
        };
        Ok(questions.into_iter().map(describe).collect())
    }

    /// Which of the person's own sessions got a prompt with this ID.
    pub async fn with_prompt(
        &self,
        of: &SignedIn,
        prompt: Option<Uuid>,
    ) -> sqlx::Result<Option<Uuid>> {
        let Some(prompt) = prompt else {
            return Ok(None);
        };
        sqlx::query_scalar(
            "SELECT s.id FROM prompt_ids p JOIN sessions s ON s.id = session_id
             WHERE p.id = $1 AND owner_id = $2",
        )
        .bind(prompt)
        .bind(of.user_id)
        .fetch_optional(&self.pool)
        .await
    }

    /// Creates a session with a sandbox of its own. Returns its ID, also if its first prompt
    /// arrived before.
    pub async fn create(
        &self,
        by: &SignedIn,
        new: &NewSession,
    ) -> sqlx::Result<Result<Uuid, Denied>> {
        if let Some(session) = self.with_prompt(by, new.prompt).await? {
            return Ok(Ok(session));
        }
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
        if let Some(reason) = machine.why_no_agents() {
            return Ok(Err(Denied::Unavailable(reason)));
        }
        let id: Uuid = sqlx::query_scalar(
            "WITH agent AS (
                 INSERT INTO agents (host_id, owner_id, backend, cpu_millis, memory_mb)
                 VALUES ($1, $2, $3, $4, $5)
                 ON CONFLICT (host_id, owner_id) DO UPDATE SET backend = agents.backend
                 RETURNING id)
             INSERT INTO sessions (owner_id, agent_id, machine_id, machine_name, sandbox_id,
                 ai_connection_id, model, repository, branch, clone)
             SELECT $2, id, $6, $7, $8, $9, $10, $11, $12,
                 CASE WHEN $11 IS NOT NULL THEN 'waiting' END
             FROM agent RETURNING id",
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
        .bind(new.repository.as_ref().map(|one| &one.address))
        .bind(new.repository.as_ref().and_then(|one| one.branch.as_ref()))
        .fetch_one(&mut *change)
        .await?;
        if !add_prompt(&mut change, id, &new.text, new.prompt).await? {
            // It arrived twice at the same time.
            change.rollback().await?;
            let first = self.with_prompt(by, new.prompt).await?;
            return Ok(first.ok_or(Denied::Missing));
        }
        change.commit().await?;
        self.sandboxes.hosts.sync(host);
        Ok(Ok(id))
    }

    /// Continues one of the person's own sessions. It starts its sandbox if needed. Does
    /// nothing if a prompt with the same ID arrived before.
    pub async fn prompt(
        &self,
        by: &SignedIn,
        id: Uuid,
        text: &str,
        prompt: Option<Uuid>,
    ) -> sqlx::Result<Result<(), Denied>> {
        // First, because it may be too late for another one.
        if self.with_prompt(by, prompt).await? == Some(id) {
            return Ok(Ok(()));
        }
        self.go_on(by, id, Some((text, prompt))).await
    }

    /// Tries again to clone the repository of one of the person's own sessions. The
    /// prompts that wait for it still do.
    pub async fn clone_again(&self, by: &SignedIn, id: Uuid) -> sqlx::Result<Result<(), Denied>> {
        self.go_on(by, id, None).await
    }

    async fn go_on(
        &self,
        by: &SignedIn,
        id: Uuid,
        new: Option<(&str, Option<Uuid>)>,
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
        // Disconnecting it holds this row too, so nothing starts after that.
        let connected: Option<bool> = sqlx::query_scalar(
            "SELECT ai_connection_id IS NOT NULL FROM sessions WHERE id = $1 FOR UPDATE",
        )
        .bind(id)
        .fetch_optional(&mut *change)
        .await?;
        match connected {
            Some(true) => {}
            Some(false) => return Ok(Denied::unavailable(NO_CONNECTION)),
            None => return Ok(Err(Denied::Missing)),
        }
        // The agent needs it for a new prompt as well.
        let again = sqlx::query(
            "UPDATE sessions SET clone = 'waiting', clone_tries = 0, clone_problem = '',
                 active_at = now()
             WHERE id = $1 AND clone = 'failed'",
        )
        .bind(id)
        .execute(&mut *change)
        .await?;
        if let Some((text, prompt)) = new {
            if !add_prompt(&mut change, id, text, prompt).await? {
                // It arrived twice at the same time.
                change.rollback().await?;
                let first = self.with_prompt(by, prompt).await?;
                return Ok(first
                    .filter(|one| *one == id)
                    .map(drop)
                    .ok_or(Denied::Missing));
            }
        } else if again.rows_affected() == 0 {
            return Ok(Denied::unavailable("This session isn't waiting for that."));
        }
        change.commit().await?;
        self.sandboxes.hosts.sync(host);
        self.clones.look(host).await?;
        self.agents.look(host).await?;
        Ok(Ok(()))
    }

    /// Decides about something that the agent in one of the person's own sessions asked.
    /// Only the first answer counts.
    pub async fn answer(
        &self,
        by: &SignedIn,
        id: Uuid,
        question: &str,
        answer: Answer,
        reason: &str,
    ) -> sqlx::Result<Result<(), Denied>> {
        let Some(row) = self.find(by, id).await? else {
            return Ok(Err(Denied::Missing));
        };
        if let Some(reason) = row.ended_because() {
            return Ok(Denied::unavailable(reason));
        }
        let answered = sqlx::query(
            "UPDATE session_questions SET answer = $3, reason = $4
             WHERE session_id = $1 AND id = $2 AND answer IS NULL
                 AND EXISTS (
                     SELECT 1 FROM sessions WHERE id = $1 AND owner_id = $5 AND NOT stopping)",
        )
        .bind(id)
        .bind(question)
        .bind(answer)
        .bind(reason)
        .bind(by.user_id)
        .execute(&self.pool)
        .await?;
        if answered.rows_affected() == 0 {
            return Ok(Denied::unavailable(
                "This was already answered, or the agent doesn't need an answer any more.",
            ));
        }
        self.look(&row).await?;
        Ok(Ok(()))
    }

    /// Ends what the agent does in one of the person's own sessions, and takes back the
    /// prompts it hasn't read. The session can go on with a new one.
    pub async fn stop(&self, by: &SignedIn, id: Uuid) -> anyhow::Result<Result<(), Denied>> {
        let Some(row) = self.find(by, id).await? else {
            return Ok(Err(Denied::Missing));
        };
        if let Some(reason) = row.ended_because() {
            return Ok(Denied::unavailable(reason));
        }
        let keys = self.agents.keys(by.user_id).await?;
        let mut change = self.pool.begin().await?;
        lock_session(&mut change, id).await?;
        let dropped = stop_in(&mut change, id, &keys).await?;
        change.commit().await?;
        self.clones.stop(id);
        self.agents.tell(id, dropped);
        self.look(&row).await?;
        Ok(Ok(()))
    }

    /// Has a session go on with another of the person's own AI connections, after the last
    /// one was disconnected. The agent keeps its conversation and its sandbox, and waits for
    /// a prompt.
    pub async fn choose_connection(
        &self,
        by: &SignedIn,
        id: Uuid,
        connection: Uuid,
        model: &str,
    ) -> sqlx::Result<Result<(), Denied>> {
        let Some(row) = self.find(by, id).await? else {
            return Ok(Err(Denied::Missing));
        };
        if let Some(reason) = row.ended_because() {
            return Ok(Denied::unavailable(reason));
        }
        let mut change = self.pool.begin().await?;
        lock_owner(&mut change, by.user_id).await?;
        let theirs =
            sqlx::query("SELECT 1 FROM ai_connections WHERE id = $1 AND owner_id = $2 FOR SHARE")
                .bind(connection)
                .bind(by.user_id)
                .fetch_optional(&mut *change)
                .await?;
        if theirs.is_none() {
            return Ok(Err(Denied::Missing));
        }
        let changed = sqlx::query(
            "UPDATE sessions SET ai_connection_id = $3, model = $4
             WHERE id = $1 AND owner_id = $2 AND ai_connection_id IS NULL",
        )
        .bind(id)
        .bind(by.user_id)
        .bind(connection)
        .bind(model)
        .execute(&mut *change)
        .await?;
        if changed.rows_affected() == 0 {
            return Ok(Denied::unavailable("This session has an AI connection."));
        }
        change.commit().await?;
        Ok(Ok(()))
    }

    /// Deletes one of the person's own AI connections, along with its key, and ends the work
    /// that uses it. Returns the machines where an agent may still have the key, or nothing
    /// if there is no such connection.
    pub async fn disconnect(
        &self,
        by: &SignedIn,
        connection: Uuid,
    ) -> anyhow::Result<Option<Vec<String>>> {
        let keys = self.agents.keys(by.user_id).await?;
        let mut change = self.pool.begin().await?;
        lock_owner(&mut change, by.user_id).await?;
        // Removing a host changes its sessions too.
        sqlx::query(
            "SELECT 1 FROM hosts WHERE id IN (SELECT host_id FROM agents WHERE owner_id = $1)
             ORDER BY id FOR SHARE",
        )
        .bind(by.user_id)
        .execute(&mut *change)
        .await?;
        // Before the sessions, so that none starts with it in the meantime.
        let found =
            sqlx::query("SELECT 1 FROM ai_connections WHERE id = $1 AND owner_id = $2 FOR UPDATE")
                .bind(connection)
                .bind(by.user_id)
                .fetch_optional(&mut *change)
                .await?;
        if found.is_none() {
            return Ok(None);
        }
        // All of them, because deleting it changes all. Only then look at their prompts, or
        // one that arrives right now would be missed.
        sqlx::query("SELECT 1 FROM sessions WHERE ai_connection_id = $1 ORDER BY id FOR UPDATE")
            .bind(connection)
            .execute(&mut *change)
            .await?;
        let using: Vec<Uuid> = sqlx::query_scalar(
            "SELECT id FROM sessions s WHERE ai_connection_id = $1
                 AND (id IN (SELECT id FROM active_sessions UNION SELECT id FROM open_sessions)
                     OR clone = 'waiting'
                     OR EXISTS (SELECT 1 FROM session_prompts p WHERE p.session_id = s.id))",
        )
        .bind(connection)
        .fetch_all(&mut *change)
        .await?;
        let mut dropped = Vec::new();
        for id in using {
            dropped.push((id, stop_in(&mut change, id, &keys).await?));
        }
        // All of the person's daemons, because a session that used it may be deleted already.
        let holders: Vec<KeyHolder> = sqlx::query_as(
            "SELECT a.id AS agent, host_id AS host, coalesce((
                     SELECT machine_name FROM sessions s WHERE agent_id = a.id
                     ORDER BY ai_connection_id IS NOT DISTINCT FROM $1 DESC, active_at DESC LIMIT 1
                 ), 'a machine') AS machine
             FROM agents a JOIN hosts h ON h.id = host_id
             WHERE owner_id = $2 AND reported = 'running' AND may_work_until > now()",
        )
        .bind(connection)
        .bind(by.user_id)
        .fetch_all(&mut *change)
        .await?;
        sqlx::query(
            "INSERT INTO ended_ai_keys (id, agent_id, owner_id, api_key)
             SELECT DISTINCT c.id, agent_id, c.owner_id, api_key
             FROM ai_connections c JOIN sessions s ON s.ai_connection_id = c.id
             WHERE c.id = $1 AND stopping AND agent_id IS NOT NULL",
        )
        .bind(connection)
        .execute(&mut *change)
        .await?;
        sqlx::query("DELETE FROM ai_connections WHERE id = $1")
            .bind(connection)
            .execute(&mut *change)
            .await?;
        change.commit().await?;
        for (id, dropped) in dropped {
            self.clones.stop(id);
            self.agents.tell(id, dropped);
        }
        for host in holders.iter().map(|one| one.host).collect::<HashSet<_>>() {
            self.agents.look(host).await?;
        }
        Ok(Some(
            self.agents
                .wait_until_forgotten(connection, holders)
                .await?,
        ))
    }

    /// Deletes one of the person's own sessions, along with its sandbox. What its host has
    /// goes once that is connected. Returns whether it existed.
    pub async fn delete(&self, by: &SignedIn, id: Uuid) -> sqlx::Result<bool> {
        let mut change = self.pool.begin().await?;
        let host: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM hosts WHERE id = (
                 SELECT host_id FROM agents a JOIN sessions s ON agent_id = a.id
                 WHERE s.id = $1 AND s.owner_id = $2
             ) FOR UPDATE",
        )
        .bind(id)
        .bind(by.user_id)
        .fetch_optional(&mut *change)
        .await?;
        // Before the session, like everywhere else.
        sqlx::query(
            "SELECT 1 FROM sandboxes WHERE id = (SELECT sandbox_id FROM sessions WHERE id = $1)
             FOR UPDATE",
        )
        .bind(id)
        .execute(&mut *change)
        .await?;
        let deleted: Option<(Option<Uuid>, Option<Uuid>, String)> = sqlx::query_as(
            "DELETE FROM sessions WHERE id = $1 AND owner_id = $2
             RETURNING agent_id, sandbox_id, machine_name",
        )
        .bind(id)
        .bind(by.user_id)
        .fetch_optional(&mut *change)
        .await?;
        let Some((agent, sandbox, machine)) = deleted else {
            return Ok(false);
        };
        if let Some(agent) = agent {
            // Its host deletes a daemon that has no other sessions, with all of its files.
            let last = sqlx::query(
                "DELETE FROM agents WHERE id = $1
                     AND NOT EXISTS (SELECT 1 FROM sessions WHERE agent_id = $1)",
            )
            .bind(agent)
            .execute(&mut *change)
            .await?;
            if last.rows_affected() == 0 {
                sqlx::query(
                    "INSERT INTO deleted_sessions (id, agent_id, sandbox_id) VALUES ($1, $2, $3)",
                )
                .bind(id)
                .bind(agent)
                .bind(sandbox)
                .execute(&mut *change)
                .await?;
            }
        }
        if let Some(sandbox) = sandbox {
            let shared = sqlx::query("SELECT 1 FROM sessions WHERE sandbox_id = $1 LIMIT 1")
                .bind(sandbox)
                .fetch_optional(&mut *change)
                .await?;
            if shared.is_none() {
                want(&mut change, sandbox, "deleted").await?;
            }
        }
        // Without its title, which says what it was about.
        Entry::new(Action::SessionDeleted)
            .by(&by.username)
            .detail(&format!("Machine {machine}"))
            .record(&mut *change)
            .await?;
        change.commit().await?;
        self.clones.stop(id);
        self.agents.forget(id);
        if let Some(host) = host {
            self.sandboxes.hosts.sync(host);
            self.agents.look(host).await?;
        }
        Ok(true)
    }

    /// Lets the agent daemon of a session know at once that something waits for it.
    async fn look(&self, row: &Row) -> sqlx::Result<()> {
        match row.host_id {
            Some(host) => self.agents.look(host).await,
            None => Ok(()),
        }
    }

    /// What changed in the sandbox of one of the person's own sessions since it started.
    /// Starts the agent daemon if it stopped, because only that knows.
    pub async fn changes(
        &self,
        by: &SignedIn,
        id: Uuid,
    ) -> anyhow::Result<Result<Changes, Denied>> {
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
        let usable = usable_machine(&mut *change, by.user_id, machine).await?;
        if usable.is_none() {
            return Ok(Denied::unavailable("You can't use this machine any more."));
        }
        if !self.sandboxes.hosts.is_online(host) {
            return Ok(Denied::unavailable("This machine is offline."));
        }
        if row.sandbox_wanted.as_deref() != Some("running")
            || row.sandbox_reported.as_deref() != Some("running")
        {
            return Ok(Denied::unavailable(
                "The sandbox of this session isn't running. Start it to see its changes.",
            ));
        }
        let started: bool = sqlx::query_scalar(
            "SELECT EXISTS (
                 SELECT 1 FROM session_entries WHERE session_id = $1 AND source IS NOT NULL
             )",
        )
        .bind(id)
        .fetch_one(&mut *change)
        .await?;
        if !started {
            return Ok(Denied::unavailable("The agent hasn't started yet."));
        }
        let agent = needs_agent(&mut change, host, by.user_id).await?;
        let asleep = agent.is_some();
        // The sandbox runs already, but there has to be room for the agent daemon.
        let room = self
            .sandboxes
            .set_running_in(&mut change, by, sandbox, true, agent)
            .await?;
        if let Err(denied) = room {
            return Ok(Err(denied));
        }
        sqlx::query("UPDATE sessions SET active_at = now() WHERE id = $1")
            .bind(id)
            .execute(&mut *change)
            .await?;
        change.commit().await?;
        if asleep {
            self.sandboxes.hosts.sync(host);
        }
        Ok(match self.agents.changes(id, sandbox).await {
            Ok(changes) => changes.map_err(Denied::Unavailable),
            Err(error) => {
                tracing::warn!(session = %id, error = format!("{error:#}"), "can't compare");
                Denied::unavailable("The changes couldn't be compared. Try again.")
            }
        })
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
        // Before reading what is saved, so that nothing falls in between.
        let (writing, updates) = self.agents.watch(id);
        let follower = Follower {
            pool: self.pool.clone(),
            agents: self.agents.clone(),
            session: id,
            updates,
            writing: Some(writing),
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
    agents: Agents,
    session: Uuid,
    updates: Receiver<Update>,
    /// What was being written when the updates began. Follows what is saved.
    writing: Option<Update>,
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
                // Its owner may have deleted it just now.
                sqlx::query("SELECT 1 FROM sessions WHERE id = $1")
                    .bind(self.session)
                    .fetch_optional(&self.pool)
                    .await
                    .ok()??;
                self.behind = saved.len() as i64 == ENTRIES_AT_ONCE;
                for (number, entry) in saved {
                    self.after = number;
                    self.lines.push_back(line(Some(number), entry));
                }
                if !self.behind && !self.ready {
                    self.ready = true;
                    self.lines.push_back(line(None, json!({ "type": "ready" })));
                }
                if !self.behind
                    && let Some(writing) = self.writing.take()
                {
                    self.lines.push_back(line(None, writing.entry));
                }
                continue;
            }
            match self.updates.recv().await {
                Ok(Update { number, entry }) => {
                    if let Some(number) = number {
                        if number <= self.after {
                            continue;
                        }
                        // Another one is still on its way.
                        if number > self.after + 1 {
                            self.behind = true;
                            continue;
                        }
                        self.after = number;
                    }
                    self.lines.push_back(line(number, entry));
                }
                Err(RecvError::Lagged(_)) => {
                    let (writing, updates) = self.agents.watch(self.session);
                    (self.writing, self.updates) = (Some(writing), updates);
                    self.behind = true;
                }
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
        "SELECT 1 FROM agents WHERE host_id = $1 AND owner_id = $2
             AND id IN (SELECT id FROM active_agents)",
    )
    .bind(host)
    .bind(owner)
    .fetch_optional(change)
    .await?;
    Ok(runs
        .is_none()
        .then_some((AGENT_CPU_MILLIS, AGENT_MEMORY_MB)))
}

/// Comes first, because removing a person changes their sessions and AI connections too.
async fn lock_owner(change: &mut sqlx::PgConnection, id: Uuid) -> sqlx::Result<()> {
    sqlx::query("SELECT 1 FROM users WHERE id = $1 FOR SHARE")
        .bind(id)
        .execute(change)
        .await?;
    Ok(())
}

/// Ends the work in a session that is locked. Returns what to show on open pages.
async fn stop_in(
    change: &mut sqlx::PgConnection,
    id: Uuid,
    keys: &Keys,
) -> sqlx::Result<Vec<Update>> {
    let unsent: Vec<String> = sqlx::query_scalar(
        "SELECT id FROM session_prompts WHERE session_id = $1 AND NOT sent FOR UPDATE",
    )
    .bind(id)
    .fetch_all(&mut *change)
    .await?;
    let dropped = drop_prompts(change, id, &unsent, keys).await?;
    sqlx::query(
        "UPDATE sessions SET clone = 'failed', clone_problem = $2
         WHERE id = $1 AND clone = 'waiting'",
    )
    .bind(id)
    .bind(STOPPED)
    .execute(&mut *change)
    .await?;
    // Unless its agent daemon can't be doing anything, such as before the first prompt.
    sqlx::query(
        "UPDATE sessions s SET stopping = stopping OR working OR helping
             OR EXISTS (SELECT 1 FROM session_prompts p WHERE p.session_id = s.id)
             OR id IN (SELECT id FROM open_sessions)
         WHERE id = $1",
    )
    .bind(id)
    .execute(&mut *change)
    .await?;
    Ok(dropped)
}

/// Returns whether it is new. Roll back if not.
async fn add_prompt(
    change: &mut sqlx::PgConnection,
    session: Uuid,
    text: &str,
    id: Option<Uuid>,
) -> sqlx::Result<bool> {
    if let Some(id) = id {
        let new = sqlx::query(
            "INSERT INTO prompt_ids (id, session_id) VALUES ($1, $2) ON CONFLICT DO NOTHING",
        )
        .bind(id)
        .bind(session)
        .execute(&mut *change)
        .await?;
        if new.rows_affected() == 0 {
            return Ok(false);
        }
    }
    sqlx::query("UPDATE sessions SET active_at = now(), stopped_because = NULL WHERE id = $1")
        .bind(session)
        .execute(&mut *change)
        .await?;
    sqlx::query("INSERT INTO session_prompts (id, session_id, text) VALUES ($1, $2, $3)")
        .bind(message_id(OffsetDateTime::now_utc(), Uuid::new_v4()))
        .bind(session)
        .bind(text)
        .execute(change)
        .await?;
    Ok(true)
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
