//! What happens when an agent uses a tool that its person shares from a device. The server
//! asks that person, passes the call on once, and notes for them that it happened.
//!
//! The server asks this itself instead of OpenCode in the agent daemon, so that a daemon which
//! somebody took over can't skip it.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool};
use time::OffsetDateTime;
use tokio::{
    sync::watch,
    time::{interval, timeout},
};
use uuid::Uuid;

use crate::{
    ai::AiConnections,
    delegations,
    history::{add_entry, lock_session},
    identity::SignedIn,
    live::{Live, Update},
    redact::Keys,
    sessions::Answer,
    sharing::{Failed, Order, Returned, Sharing, Target},
    usage,
};

/// The web page and the plugin know what this question is about.
pub const KIND: &str = "shared";
const STOPPED: &str = "This was stopped.";
/// The agent daemons say the same.
pub const HAS_KEY: &str = "Nothing happened, because this has an AI key or another login in it, and \
    those can't go to other tools or agents. Leave it out and try again. If it is an ordinary word, \
    someone saved it as the key of an AI service. The person you work for can say on the swarm's web \
    page, under AI connections, that this service needs no key.";
const LARGEST_INPUT: usize = 256 * 1024;
/// How much of one text people see when they decide, and of everything.
const LONGEST_SHOWN: usize = 2_000;
const LARGEST_SHOWN: usize = 20_000;
/// For each session, with those that wait for an answer. The same as in the agent daemon.
const MOST_CALLS: usize = 4;
/// What a daemon can hear about at once after the server lost its calls.
const MOST_LOST: usize = 100;
/// Claude Code gives up after 27 hours.
const LONGEST_QUESTION: Duration = Duration::from_secs(24 * 60 * 60);
/// Finds what nobody announced, such as a machine that the person may not use any more.
const LOOK_EVERY: Duration = Duration::from_secs(1);
/// How long a call goes on if the database can't say whether it may.
const MOST_FAILURES: u32 = 10;
const FORGET_EVERY: Duration = Duration::from_secs(60 * 60);

/// What an agent wants to do, as its daemon says. Nothing in here can be trusted.
#[derive(Deserialize)]
pub struct Wanted {
    /// Chosen by the daemon.
    pub id: Uuid,
    pub device: Uuid,
    server: Uuid,
    pub tool: String,
    /// The same in the session's entries.
    call: String,
    /// What the agent calls the tool.
    name: String,
    pub input: Value,
    subagent: bool,
}

/// Whose agent it is.
#[derive(Clone, Copy)]
pub struct Agent {
    pub id: Uuid,
    pub owner: Uuid,
}

/// A call that somebody waits for.
struct Going {
    session: Uuid,
    /// The agent doesn't wait for it any more.
    ended: bool,
    /// Says that something may be different now.
    look: watch::Sender<()>,
}

pub struct SharedCalls {
    pool: PgPool,
    ai: AiConnections,
    live: Arc<Live>,
    sharing: Sharing,
    /// By agent daemon, and by what that calls them.
    going: Mutex<HashMap<(Uuid, Uuid), Going>>,
}

/// How a call was allowed.
struct Approval {
    question: String,
    on_device: bool,
}

enum Outcome {
    Asking,
    Running,
    Done,
    Failed,
    Refused,
    Stopped,
    Unknown,
}

impl Outcome {
    fn key(&self) -> &'static str {
        match self {
            Self::Asking => "asking",
            Self::Running => "running",
            Self::Done => "done",
            Self::Failed => "failed",
            Self::Refused => "refused",
            Self::Stopped => "stopped",
            Self::Unknown => "unknown",
        }
    }
}

/// Why a call ended, and what the agent hears.
struct Ended(Outcome, String);

impl From<sqlx::Error> for Ended {
    fn from(error: sqlx::Error) -> Self {
        failed(error.into())
    }
}

impl From<Failed> for Ended {
    fn from(failed: Failed) -> Self {
        match failed {
            Failed::NotSent(text) => Self(Outcome::Failed, text),
            Failed::Unknown(text) => Self(Outcome::Unknown, text),
        }
    }
}

impl SharedCalls {
    pub fn new(pool: PgPool, ai: AiConnections, live: Arc<Live>, sharing: Sharing) -> Self {
        Self {
            pool,
            ai,
            live,
            sharing,
            going: Mutex::default(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<(Uuid, Uuid), Going>> {
        self.going.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Returns whether this call may begin. The daemon has the same limit and never repeats
    /// one, so there is nothing to tell it if not. Call [`Self::finish`] once it has the answer.
    pub fn begin(&self, agent: Agent, session: Uuid, call: Uuid) -> bool {
        let mut going = self.lock();
        let others = going.iter().filter(|((of, _), _)| *of == agent.id);
        let others = others.filter(|(_, one)| one.session == session && !one.ended);
        if going.contains_key(&(agent.id, call)) || others.count() >= MOST_CALLS {
            tracing::warn!(agent = %agent.id, "an agent daemon sent a call that it may not");
            return false;
        }
        let new = Going {
            session,
            ended: false,
            look: watch::Sender::new(()),
        };
        going.insert((agent.id, call), new);
        true
    }

    /// The daemon has the answer, or doesn't want one any more.
    pub fn finish(&self, agent: Uuid, call: Uuid) {
        self.lock().remove(&(agent, call));
    }

    /// The agent doesn't wait for this call any more.
    pub fn end(&self, agent: Uuid, call: Uuid) {
        if let Some(one) = self.lock().get_mut(&(agent, call)) {
            one.ended = true;
            one.look.send_replace(());
        }
    }

    /// Whether the agent still waits for this call.
    pub fn is_going(&self, agent: Uuid, call: Uuid) -> bool {
        let going = self.lock();
        going.get(&(agent, call)).is_some_and(|one| !one.ended)
    }

    /// Compares with what a daemon still waits for after it was away. Ends the others, and
    /// returns those that nobody here knows.
    pub fn compare(&self, agent: Uuid, waiting: &[Uuid]) -> Vec<Uuid> {
        let mut going = self.lock();
        for ((of, call), one) in going.iter_mut() {
            if *of == agent && !waiting.contains(call) {
                one.ended = true;
                one.look.send_replace(());
            }
        }
        let is_unknown = |call: &&Uuid| !going.contains_key(&(agent, **call));
        waiting
            .iter()
            .filter(is_unknown)
            .take(MOST_LOST)
            .copied()
            .collect()
    }

    /// Has the calls of a session look at once whether they may go on, or were answered.
    pub fn look(&self, session: Uuid) {
        let going = self.lock();
        for one in going.values().filter(|one| one.session == session) {
            one.look.send_replace(());
        }
    }

    /// Uses a tool for an agent, if its owner allows that. Always has an answer for it.
    pub async fn run(&self, agent: Agent, session: Uuid, wanted: Wanted) -> Returned {
        let found = self
            .sharing
            .find(agent.owner, wanted.device, wanted.server, &wanted.tool);
        let target = match found {
            Ok(target) => target,
            Err(problem) => return Returned::problem(problem),
        };
        if wanted.input.to_string().len() > LARGEST_INPUT || !wanted.input.is_object() {
            return Returned::problem("This input is too long for a shared tool.");
        }
        // Not the daemon's, which could repeat one.
        let id = Uuid::new_v4();
        let look = {
            let going = self.lock();
            let one = going.get(&(agent.id, wanted.id));
            match one {
                Some(one) => one.look.clone(),
                None => return Returned::problem(STOPPED),
            }
        };
        let call = wanted.id;
        let work = self.work(id, agent, session, wanted, &target, look.subscribe());
        let done = tokio::select! {
            biased;
            why = self.lost(agent, session, call, target.device, look.subscribe()) => Err(why),
            done = work => done,
        };
        // Whatever ended it, nobody has to answer any more.
        if let Err(error) = self.settle(session, id).await {
            tracing::warn!(%error, "can't close a question about a shared tool");
        }
        let (outcome, returned) = match done {
            Ok(returned) if returned.failed => (Outcome::Failed, returned),
            Ok(returned) => (Outcome::Done, returned),
            Err(Ended(outcome, text)) => (outcome, Returned::problem(text)),
        };
        if let Err(error) = self.note(id, outcome).await {
            tracing::warn!(%error, "can't note what became of a shared tool");
        }
        returned
    }

    async fn work(
        &self,
        id: Uuid,
        agent: Agent,
        session: Uuid,
        wanted: Wanted,
        target: &Target,
        look: watch::Receiver<()>,
    ) -> Result<Returned, Ended> {
        // Only then is there anything to find for others, or in the list of its owner.
        if !self.may_go_on(agent, session, target.device).await? {
            return Err(stopped());
        }
        if !delegations::may_use(&self.pool, session, target.device, target.server).await? {
            let text = "This tool isn't part of the plan that the person you work for approved.";
            return Err(Ended(Outcome::Refused, text.into()));
        }
        let before = self.approval(session, target).await?;
        let (outcome, answer) = match before {
            Some(_) => (Outcome::Running, Some("before")),
            None => (Outcome::Asking, None),
        };
        let mut change = self.pool.begin().await?;
        // First. Adding the call holds its owner and then this session. Whoever removes the owner has the
        // session and waits for them, so PostgreSQL could end the removal.
        let is_there = sqlx::query("SELECT 1 FROM sessions WHERE id = $1 FOR KEY SHARE")
            .bind(session)
            .fetch_optional(&mut *change)
            .await?;
        if is_there.is_none() {
            return Err(stopped());
        }
        sqlx::query(
            "INSERT INTO shared_calls
                 (id, owner_id, session_id, device, server, tool, outcome, answer)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
        )
        .bind(id)
        .bind(agent.owner)
        .bind(session)
        .bind(&target.device_name)
        .bind(&target.server_name)
        .bind(&target.tool)
        .bind(outcome.key())
        .bind(answer)
        .execute(&mut *change)
        .await?;
        change.commit().await?;
        let approval = match before {
            Some(approval) => approval,
            None => {
                let mut keys = Keys::default();
                keys.add(self.ai.keys(agent.owner).await.map_err(failed)?);
                self.ask(id, session, &wanted, target, &keys).await?;
                let answered = self.answered(id, session, target, look);
                let approval = timeout(LONGEST_QUESTION, answered).await.map_err(|_| {
                    let text = "Nobody answered for a day, so this didn't happen.";
                    Ended(Outcome::Refused, text.into())
                })??;
                self.settle(session, id).await?;
                self.note(id, Outcome::Running).await?;
                approval
            }
        };
        // Something may have ended while that was saved.
        if !self.may_go_on(agent, session, target.device).await? {
            return Err(stopped());
        }
        let order = Order {
            id,
            session,
            server: target.server,
            tool: wanted.tool,
            input: wanted.input,
            question: approval.question,
            on_device: approval.on_device,
        };
        Ok(self.sharing.call(target, order).await?)
    }

    /// What the owner allowed for the whole session, if that is about exactly these tools.
    async fn approval(&self, session: Uuid, target: &Target) -> sqlx::Result<Option<Approval>> {
        let found: Option<(String, bool)> = sqlx::query_as(
            "SELECT question, on_device FROM shared_approvals
             WHERE session_id = $1 AND device = $2 AND shared = $3 AND tools = $4",
        )
        .bind(session)
        .bind(target.device)
        .bind(target.server)
        .bind(&target.tools)
        .fetch_optional(&self.pool)
        .await?;
        Ok(found.map(|(question, on_device)| Approval {
            question,
            on_device,
        }))
    }

    async fn ask(
        &self,
        id: Uuid,
        session: Uuid,
        wanted: &Wanted,
        target: &Target,
        keys: &Keys,
    ) -> sqlx::Result<()> {
        let (input, shortened) = shorten(&wanted.input);
        // The rest is what the person called it on their device. Calls with a key in the input don't
        // get this far.
        let mut said = json!({ "tool": wanted.call, "name": wanted.name, "input": input });
        keys.clean(&mut said);
        let mut entry = json!({
            "type": "asks", "kind": KIND, "id": id, "tool": said["tool"], "name": said["name"],
            "input": said["input"], "shortened": shortened, "similar": [],
            "subagent": wanted.subagent, "device": target.device_name,
            "server": target.server_name, "does": target.tool,
        });
        if let Some(address) = &target.address {
            entry["address"] = address.as_str().into();
        }
        let mut change = self.pool.begin().await?;
        if !lock_session(&mut change, session).await? {
            return Ok(());
        }
        sqlx::query(
            "INSERT INTO session_questions (session_id, id, device, shared, tools)
             VALUES ($1, $2, $3, $4, $5)",
        )
        .bind(session)
        .bind(id.to_string())
        .bind(target.device)
        .bind(target.server)
        .bind(&target.tools)
        .execute(&mut *change)
        .await?;
        let added = add_entry(&mut change, session, None, entry).await?;
        usage::wait(&mut change, session).await?;
        change.commit().await?;
        self.live.tell(session, added);
        Ok(())
    }

    /// Waits for the owner.
    async fn answered(
        &self,
        id: Uuid,
        session: Uuid,
        target: &Target,
        mut look: watch::Receiver<()>,
    ) -> Result<Approval, Ended> {
        loop {
            let found: Option<(Option<String>, String, bool)> = sqlx::query_as(
                "SELECT answer, reason, on_device FROM session_questions
                 WHERE session_id = $1 AND id = $2",
            )
            .bind(session)
            .bind(id.to_string())
            .fetch_optional(&self.pool)
            .await?;
            let Some((answer, reason, on_device)) = found else {
                return Err(stopped());
            };
            match answer.as_deref() {
                Some("once") => {
                    let question = id.to_string();
                    return Ok(Approval {
                        question,
                        on_device,
                    });
                }
                Some("session") => {
                    let approval = self.approval(session, target).await?;
                    return approval.ok_or_else(stopped);
                }
                Some(_) => {
                    let mut text = "The person you work for refused this.".to_owned();
                    if !reason.is_empty() {
                        text += " They say: ";
                        text += &reason;
                    }
                    return Err(Ended(Outcome::Refused, text));
                }
                None => {}
            }
            let _ = timeout(LOOK_EVERY, look.changed()).await;
        }
    }

    /// Takes a question away, and shows what became of it.
    async fn settle(&self, session: Uuid, id: Uuid) -> sqlx::Result<()> {
        let mut change = self.pool.begin().await?;
        if !lock_session(&mut change, session).await? {
            return Ok(());
        }
        let id = id.to_string();
        let found: Option<(Option<String>, String)> = sqlx::query_as(
            "DELETE FROM session_questions WHERE session_id = $1 AND id = $2
             RETURNING answer, reason",
        )
        .bind(session)
        .bind(&id)
        .fetch_optional(&mut *change)
        .await?;
        let Some((answer, reason)) = found else {
            return Ok(());
        };
        sqlx::query("UPDATE shared_calls SET answer = $2 WHERE id = $1::uuid")
            .bind(&id)
            .bind(&answer)
            .execute(&mut *change)
            .await?;
        let entry = settled(&id, answer.as_deref(), &reason);
        let added = add_entry(&mut change, session, None, entry).await?;
        usage::wait(&mut change, session).await?;
        change.commit().await?;
        self.live.tell(session, added);
        Ok(())
    }

    async fn note(&self, id: Uuid, outcome: Outcome) -> sqlx::Result<()> {
        sqlx::query("UPDATE shared_calls SET outcome = $2 WHERE id = $1")
            .bind(id)
            .bind(outcome.key())
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Whether the agent may work, and the device still belongs to its owner.
    async fn may_go_on(&self, agent: Agent, session: Uuid, device: Uuid) -> sqlx::Result<bool> {
        let found = sqlx::query(
            "SELECT 1 FROM sessions s JOIN active_sessions a ON a.id = s.id
                 JOIN current_sign_ins d ON d.user_id = s.owner_id
             WHERE s.id = $1 AND s.agent_id = $2 AND s.owner_id = $3 AND NOT stopping
                 AND d.id = $4 AND d.device IS NOT NULL",
        )
        .bind(session)
        .bind(agent.id)
        .bind(agent.owner)
        .bind(device)
        .fetch_optional(&self.pool)
        .await?;
        Ok(found.is_some())
    }

    /// Returns once a call may not go on, and says why.
    async fn lost(
        &self,
        agent: Agent,
        session: Uuid,
        call: Uuid,
        device: Uuid,
        mut look: watch::Receiver<()>,
    ) -> Ended {
        let mut failures = 0;
        loop {
            if !self.is_going(agent.id, call) {
                return stopped();
            }
            match self.may_go_on(agent, session, device).await {
                Ok(true) => failures = 0,
                Ok(false) => return stopped(),
                Err(error) => {
                    failures += 1;
                    if failures == MOST_FAILURES {
                        return error.into();
                    }
                }
            }
            let _ = timeout(LOOK_EVERY, look.changed()).await;
        }
    }
}

/// The server's own problem. The agent only hears that there is one.
fn failed(error: anyhow::Error) -> Ended {
    let error = format!("{error:#}");
    tracing::warn!(error, "can't go on with a call of a shared tool");
    let text = "The swarm's server has a problem, so this was stopped. Try again later.";
    Ended(Outcome::Unknown, text.into())
}

fn stopped() -> Ended {
    Ended(Outcome::Stopped, STOPPED.into())
}

/// Whether this browser or device can give this answer. A device can refuse anything, but only
/// allow what it shares itself. Otherwise a stolen token of one could use the tools of another.
pub async fn may_answer(
    change: &mut PgConnection,
    by: &SignedIn,
    session: Uuid,
    question: &str,
    answer: Answer,
) -> sqlx::Result<bool> {
    if matches!(answer, Answer::Refuse) {
        return Ok(true);
    }
    let elsewhere = sqlx::query(
        "SELECT 1 FROM session_questions q JOIN sign_ins s ON s.id = $3
         WHERE session_id = $1 AND q.id = $2
             AND s.device IS NOT NULL AND q.device <> s.id",
    )
    .bind(session)
    .bind(question)
    .bind(by.id)
    .fetch_optional(change)
    .await?;
    Ok(elsewhere.is_none())
}

/// Remembers an answer that counts for the whole session, if the server asked. It also
/// answers what else waits for the same.
pub async fn allow_for_session(
    change: &mut PgConnection,
    session: Uuid,
    question: &str,
) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO shared_approvals (session_id, device, shared, tools, question, on_device)
         SELECT session_id, q.device, shared, tools, q.id, on_device
         FROM session_questions q JOIN sign_ins s ON s.id = q.device
         WHERE session_id = $1 AND q.id = $2
         ON CONFLICT (session_id, device, shared) DO UPDATE SET tools = excluded.tools,
             question = excluded.question, on_device = excluded.on_device",
    )
    .bind(session)
    .bind(question)
    .execute(&mut *change)
    .await?;
    sqlx::query(
        "UPDATE session_questions q SET answer = 'session', on_device = one.on_device
         FROM session_questions one
         WHERE one.session_id = $1 AND one.id = $2 AND q.session_id = $1 AND q.answer IS NULL
             AND q.device = one.device AND q.shared = one.shared AND q.tools = one.tools",
    )
    .bind(session)
    .bind(question)
    .execute(change)
    .await?;
    Ok(())
}

fn settled(id: &str, answer: Option<&str>, reason: &str) -> Value {
    let mut entry = json!({ "type": "settled", "id": id, "answer": answer.unwrap_or("none") });
    if !reason.is_empty() {
        entry["reason"] = reason.into();
    }
    entry
}

/// What people see of an input when they decide. Also returns whether there is more.
fn shorten(input: &Value) -> (Value, bool) {
    fn cut(value: &mut Value, any: &mut bool) {
        match value {
            Value::String(text) => {
                let count = text.chars().count();
                if count > LONGEST_SHOWN {
                    let start: String = text.chars().take(LONGEST_SHOWN).collect();
                    let more = count - LONGEST_SHOWN;
                    *text = format!("{start} [and {more} more characters]");
                    *any = true;
                }
            }
            Value::Array(items) => items.iter_mut().for_each(|item| cut(item, any)),
            Value::Object(fields) => fields.values_mut().for_each(|item| cut(item, any)),
            _ => {}
        }
    }
    let mut shown = input.clone();
    let mut any = false;
    cut(&mut shown, &mut any);
    let text = shown.to_string();
    let count = text.chars().count();
    if count > LARGEST_SHOWN {
        let start: String = text.chars().take(LARGEST_SHOWN).collect();
        let more = count - LARGEST_SHOWN;
        let shown = json!({ "input": format!("{start} [and {more} more characters]") });
        return (shown, true);
    }
    (shown, any)
}

/// For a server that starts. Nobody waits for the questions and calls of the last one.
pub async fn close_all(pool: &PgPool) -> sqlx::Result<()> {
    let open: Vec<(Uuid, String)> = sqlx::query_as(
        "SELECT session_id, id FROM session_questions WHERE device IS NOT NULL ORDER BY 1, 2",
    )
    .fetch_all(pool)
    .await?;
    for (session, id) in open {
        let mut change = pool.begin().await?;
        if !lock_session(&mut change, session).await? {
            continue;
        }
        sqlx::query("DELETE FROM session_questions WHERE session_id = $1 AND id = $2")
            .bind(session)
            .bind(&id)
            .execute(&mut *change)
            .await?;
        let _: Option<Update> =
            add_entry(&mut change, session, None, settled(&id, None, "")).await?;
        usage::wait(&mut change, session).await?;
        change.commit().await?;
    }
    sqlx::query(
        "UPDATE shared_calls SET outcome = CASE outcome WHEN 'asking' THEN 'stopped'
             ELSE 'unknown' END WHERE outcome IN ('asking', 'running')",
    )
    .execute(pool)
    .await?;
    Ok(())
}

pub const PAGE_SIZE: usize = 50;

/// What an agent did with a shared tool, as its owner sees it.
#[derive(Serialize, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct Past {
    id: Uuid,
    #[serde(with = "time::serde::rfc3339")]
    at: OffsetDateTime,
    device: String,
    server: String,
    tool: String,
    answer: Option<String>,
    outcome: String,
    /// Missing once the session was deleted.
    session_id: Option<Uuid>,
    title: Option<String>,
}

/// Newest first, with one more than a page if there are older ones. Only ever for the owner.
pub async fn list(pool: &PgPool, owner: Uuid, before: Option<Uuid>) -> sqlx::Result<Vec<Past>> {
    sqlx::query_as(
        "SELECT c.id, at, c.device, c.server, c.tool, c.answer, c.outcome, session_id, title
         FROM shared_calls c LEFT JOIN sessions s ON s.id = session_id
         WHERE c.owner_id = $1 AND at > now() - interval '30 days' AND ($2 IS NULL OR
             (at, c.id) < (SELECT at, id FROM shared_calls WHERE id = $2 AND owner_id = $1))
         ORDER BY at DESC, c.id DESC LIMIT $3",
    )
    .bind(owner)
    .bind(before)
    .bind(PAGE_SIZE as i64 + 1)
    .fetch_all(pool)
    .await
}

/// Deletes what people can't look up any more, for as long as the server runs.
pub async fn forget_old(pool: &PgPool) {
    let mut again = interval(FORGET_EVERY);
    loop {
        again.tick().await;
        let old = "DELETE FROM shared_calls WHERE at < now() - interval '30 days'";
        if let Err(error) = sqlx::query(old).execute(pool).await {
            tracing::warn!(%error, "can't delete old notes about shared tools");
        }
    }
}

#[cfg(test)]
mod tests {
    use sqlx::{AssertSqlSafe, Connection, PgConnection};
    use tempfile::NamedTempFile;

    use super::*;
    use crate::{database::Database, vault::Vault};

    /// [`Agents`](crate::agents::Agents) already ignores calls for sessions of others. This doesn't
    /// rely on that, so an agent daemon can't find out here either whether one exists, or is in a
    /// plan that runs.
    #[tokio::test]
    async fn sessions_of_others_all_look_the_same() {
        let postgres = std::env::var("TEST_POSTGRES")
            .expect("run the tests with ./check, which starts PostgreSQL");
        let url = |name: &str| format!("postgres://postgres:test@{postgres}/{name}");
        let name = format!("test_calls_{}", std::process::id());
        let run = async |on: &str, sql: String| {
            let mut connection = PgConnection::connect(&url(on)).await.unwrap();
            let done = sqlx::raw_sql(AssertSqlSafe(sql)).execute(&mut connection);
            done.await.unwrap();
        };
        run("postgres", format!("CREATE DATABASE {name}")).await;
        let database = Database::new(url(&name).parse().unwrap());
        database.migrate().await.unwrap();

        let [in_plan, alone, unknown] = [(); 3].map(|()| Uuid::new_v4());
        let [alex, their_agent, plan, version] = [(); 4].map(|()| Uuid::new_v4());
        // Only what the queries look at, without the hosts and people that it belongs to.
        let rows = format!(
            "SET session_replication_role = replica;
             INSERT INTO sessions (id, owner_id, agent_id, machine_name, model)
                 SELECT id, '{alex}', '{their_agent}', 'Tower', 'test-model'
                 FROM unnest(ARRAY['{in_plan}', '{alone}']::uuid[]) AS id;
             INSERT INTO delegations (id, owner_id, chat, approved, hours, messages, approved_at,
                     ends_at)
                 VALUES ('{plan}', '{alex}', '', 1, 4, 30, now(), now() + interval '4 hours');
             INSERT INTO delegation_versions
                     (id, proposed_by, chosen_id, delegation_id, version, device, hours, messages)
                 VALUES ('{version}', '{alex}', '{version}', '{plan}', 1, 'Laptop', 4, 30);
             INSERT INTO delegation_tasks (version_id, position, title, brief, machine_name,
                     connection_name, model, state, session_id)
                 VALUES ('{version}', 0, 'Look', 'Look', 'Tower', 'Work', 'test-model', 'started',
                     '{in_plan}');"
        );
        run(&name, rows).await;
        let runs: Uuid = sqlx::query_scalar("SELECT session_id FROM running_tasks")
            .fetch_one(&database.pool)
            .await
            .unwrap();
        assert_eq!(runs, in_plan);

        let key = NamedTempFile::new().unwrap();
        std::fs::write(key.path(), "5a".repeat(32)).unwrap();
        let vault = Arc::new(Vault::open(Some(key.path())).unwrap());
        let ai = AiConnections::new(database.pool.clone(), vault).unwrap();
        let calls = SharedCalls::new(
            database.pool.clone(),
            ai,
            Arc::default(),
            Sharing::default(),
        );
        let rileys = Agent {
            id: Uuid::new_v4(),
            owner: Uuid::new_v4(),
        };
        let target = Target {
            device: Uuid::new_v4(),
            device_name: "Laptop".into(),
            server: Uuid::new_v4(),
            server_name: "Browser".into(),
            address: None,
            tool: "open".into(),
            tools: Vec::new(),
        };
        // Not through `run`, where something else looks too, and the faster one answers.
        for session in [in_plan, alone, unknown] {
            let wanted = Wanted {
                id: Uuid::new_v4(),
                device: target.device,
                server: target.server,
                tool: target.tool.clone(),
                call: String::new(),
                name: String::new(),
                input: json!({}),
                subagent: false,
            };
            let look = watch::Sender::new(()).subscribe();
            let done = calls
                .work(Uuid::new_v4(), rileys, session, wanted, &target, look)
                .await;
            let Err(Ended(outcome, text)) = done else {
                panic!("it used a tool");
            };
            assert_eq!((outcome.key(), &*text), ("stopped", STOPPED));
        }

        database.pool.close().await;
        run("postgres", format!("DROP DATABASE {name} WITH (FORCE)")).await;
    }

    #[test]
    fn people_see_the_start_of_long_inputs() {
        let short = json!({ "url": "https://example.com", "wait": 3 });
        assert_eq!(shorten(&short), (short, false));
        let long = json!({ "all": ["é".repeat(LONGEST_SHOWN + 5)] });
        let (shown, shortened) = shorten(&long);
        let text = shown["all"][0].as_str().unwrap();
        assert!(shortened && text.ends_with("é [and 5 more characters]"));
        let many = json!({ "all": vec!["x".repeat(LONGEST_SHOWN); 20] });
        let (shown, shortened) = shorten(&many);
        assert!(
            shortened
                && shown["input"]
                    .as_str()
                    .unwrap()
                    .ends_with("more characters]")
        );
        assert!(shown.to_string().len() < LARGEST_SHOWN + 1_000);
    }
}
