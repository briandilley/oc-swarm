//! Plans for several agents. A person's local agent proposes one, and they approve it as a whole.
//! Then the server starts a session for each task, from what it saved itself. So nothing else can
//! start than what they read, and their own computer isn't needed any more.
//!
//! A version never changes. Every change is locked in this order: the person, the plan, and then
//! what every other change locks: the host, sandboxes, sessions. A task comes last. Locking the
//! plan is what keeps a task from starting while its plan ends.

use std::{
    collections::{HashMap, HashSet},
    convert::Infallible,
    sync::Arc,
    time::Duration,
};

use serde::Serialize;
use sqlx::{PgConnection, PgExecutor, PgPool};
use time::OffsetDateTime;
use tokio::{
    sync::{Notify, mpsc},
    time::{Instant, sleep, sleep_until},
};
use uuid::Uuid;

use crate::{
    access::usable_machine,
    agent_models,
    devices::{self, APPROVE_FOR_SANDBOX},
    history::lock_session,
    identity::SignedIn,
    people::lock_owner,
    repositories::Repository,
    sandboxes::Denied,
    session::{Row as SessionRow, SESSION, Session},
    sessions::{Author, NewPrompt, NewSession, Sender, Sessions, take_back},
    sharing::Returned,
    stops::{Because, note_reason, stop_one},
    team,
    without_asking::{self, How, Offer, Read, UNREAD},
};

pub const MOST_TASKS: usize = 8;
pub const MOST_HOURS: i32 = 24;
pub const MOST_MESSAGES: i32 = 200;
/// What a plan has unless its owner or the local agent chooses something else.
pub const USUAL_HOURS: i32 = 4;
pub const USUAL_MESSAGES: i32 = 30;
/// Of one person, that wait for them. Their token could otherwise fill the database.
const MOST_PROPOSED: i64 = 10;
const MOST_VERSIONS: i32 = 50;
const MOST_LISTED: i64 = 100;
/// Some machines come back without anybody saying so.
const LOOK_EVERY: Duration = Duration::from_secs(10);
/// Something changes all the time where many people work.
const LOOK_AT_MOST_EVERY: Duration = Duration::from_secs(1);
const FORGET_EVERY: Duration = Duration::from_secs(60 * 60);

const NOT_CLONED: &str = "The plan ended before the repository was cloned.";
const NOT_READ: &str = "The plan ended before the agent read this.";
const CHANGED: &str = "This plan was changed in the meantime. Read it again, then approve it.";
const NOT_WAITING: &str = "This plan doesn't wait for your approval any more.";
const APPROVED_OTHERWISE: &str = "This plan was approved already, with another choice of which agents \
    ask first. You can change that in the session of each agent.";
const NO_MACHINE: &str = "You can't use this machine any more.";
const NO_CONNECTION: &str = "This AI connection was disconnected.";
const NO_MODEL: &str = "You can't use this shared model any more.";
const NO_SANDBOX: &str = "Your sandbox on this machine was reset or deleted.";
const NO_PLAN: &str = "You aren't part of a plan any more, so there is no other agent to write to.";
const NOT_IN_PLAN: &str = "There is no other agent with that number in your plan, so nothing was sent. \
    Use team_list to see who there is.";
const OFFLINE: &str = "This machine is offline. The task starts by itself once it is back.";

/// What a local agent wants its person to approve.
pub struct Proposal {
    /// Chosen by the device.
    pub id: Uuid,
    /// The plan that this changes, unless it is a new one.
    pub delegation: Option<Uuid>,
    pub chat: String,
    pub hours: i32,
    pub messages: i32,
    pub tasks: Vec<NewTask>,
}

pub struct NewTask {
    pub title: String,
    pub brief: String,
    pub machine: Uuid,
    /// A personal sandbox, or nothing for a new one.
    pub sandbox: Option<Uuid>,
    pub ai_connection: Uuid,
    pub model: String,
    pub repository: Option<Repository>,
    /// Devices and their MCP servers.
    pub tools: Vec<(Uuid, Uuid)>,
}

#[derive(Serialize)]
pub struct Proposed {
    /// Of the plan.
    pub id: Uuid,
    pub version: i32,
}

/// What the person approves along with a version.
pub struct Approval {
    pub version: i32,
    pub hours: i32,
    pub messages: i32,
    /// The tasks whose agents work without asking.
    pub without_asking: Vec<Uuid>,
    /// What they read about that in the plan.
    pub read: Vec<Read>,
}

/// Why a plan ended. The first two were never approved.
#[derive(Clone, Copy, PartialEq, Serialize, sqlx::Type)]
#[serde(rename_all = "lowercase")]
#[sqlx(type_name = "text", rename_all = "lowercase")]
pub enum Why {
    Refused,
    /// Nobody answered for a day.
    Expired,
    Owner,
    /// The local agent, which can also take back what it proposed.
    Agent,
    Time,
    Restored,
}

#[derive(Serialize, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct Delegation {
    id: Uuid,
    chat: String,
    /// The one that runs or ran, or the newest.
    version: i32,
    /// What the computer called itself where the local agent runs.
    device: String,
    #[serde(with = "time::serde::rfc3339")]
    proposed_at: OffsetDateTime,
    hours: i32,
    messages: i32,
    messages_sent: i32,
    #[serde(with = "time::serde::rfc3339::option")]
    approved_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339::option")]
    ends_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339::option")]
    ended_at: Option<OffsetDateTime>,
    ended_because: Option<Why>,
    #[sqlx(skip)]
    tasks: Vec<Task>,
    #[serde(skip)]
    version_id: Uuid,
}

#[derive(Clone, Copy, PartialEq, Serialize, sqlx::Type)]
#[serde(rename_all = "lowercase")]
#[sqlx(type_name = "text", rename_all = "lowercase")]
enum State {
    Waiting,
    Started,
    Failed,
}

/// What of a task is gone, so that it can't start.
#[derive(Clone, Copy, sqlx::Type)]
#[sqlx(type_name = "text", rename_all = "lowercase")]
enum Lost {
    Machine,
    Connection,
    /// Only a shared one.
    Model,
    Sandbox,
}

impl Lost {
    fn explain(self) -> &'static str {
        match self {
            Self::Machine => NO_MACHINE,
            Self::Connection => NO_CONNECTION,
            Self::Model => NO_MODEL,
            Self::Sandbox => NO_SANDBOX,
        }
    }
}

#[derive(Serialize, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct Task {
    id: Uuid,
    title: String,
    brief: String,
    machine_id: Option<Uuid>,
    machine_name: String,
    /// Missing if it gets a new one.
    sandbox_name: Option<String>,
    /// Whether its sandbox has its owner's Git connection right now.
    git: bool,
    connection_name: String,
    model: String,
    /// What to call it, which is only something else for shared ones.
    model_name: String,
    repository: Option<String>,
    branch: Option<String>,
    #[sqlx(json)]
    tools: Vec<Tool>,
    state: State,
    problem: String,
    /// Whether its owner approved that it works without asking. Its session says how it works now.
    without_asking: bool,
    /// What they can choose about that, while the plan waits for them.
    #[sqlx(skip)]
    #[serde(skip_serializing_if = "Option::is_none")]
    offer: Option<Offer>,
    /// What its owner chose instead after the AI connection or the shared model was gone.
    replaced_by: Option<String>,
    replaced_model: Option<String>,
    /// Missing until it started, and after its owner deleted that.
    #[sqlx(skip)]
    session: Option<Session>,
    #[serde(skip)]
    session_id: Option<Uuid>,
    #[serde(skip)]
    version_id: Uuid,
    #[serde(skip)]
    sandbox_id: Option<Uuid>,
    #[serde(skip)]
    ai_connection_id: Option<Uuid>,
    #[serde(skip)]
    lost: Option<Lost>,
}

#[derive(serde::Deserialize, Serialize)]
struct Tool {
    device: String,
    name: String,
}

impl Task {
    /// What it does, for another agent of its plan.
    fn for_others(&self) -> &'static str {
        match (&self.session, self.state) {
            (Some(session), _) => session.for_others(),
            (None, State::Waiting) => "not started yet",
            (None, State::Started) => "gone for good",
            (None, State::Failed) => "not going to start",
        }
    }
}

impl Delegation {
    /// What one of its agents hears about the others.
    fn for_agent(&self, me: usize) -> String {
        let mut lines = vec![format!(
            "You are agent {} of this plan, with the task \"{}\". The others:",
            me + 1,
            team::title(&self.tasks[me].title)
        )];
        for (index, task) in self
            .tasks
            .iter()
            .enumerate()
            .filter(|(index, _)| *index != me)
        {
            let (title, state) = (team::title(&task.title), task.for_others());
            lines.push(format!("- Agent {}, \"{title}\": {state}", index + 1));
        }
        let left = (self.messages - self.messages_sent).max(0);
        lines.push(format!(
            "All agents of this plan together can send {left} more messages."
        ));
        lines.join("\n")
    }
}

const DELEGATION: &str = "SELECT d.id, chat, v.version, v.device, v.id AS version_id,
        v.created_at AS proposed_at, coalesce(d.hours, v.hours) AS hours,
        coalesce(d.messages, v.messages) AS messages, messages_sent, approved_at, ends_at, ended_at,
        ended_because
    FROM delegations d JOIN delegation_versions v
        ON v.delegation_id = d.id AND v.version = coalesce(approved, newest)";

/// Needs the plan's owner as `$1`.
const TASK: &str = "SELECT t.*,
        EXISTS (SELECT 1 FROM git_access g WHERE g.sandbox_id = t.sandbox_id) AS git,
        (SELECT coalesce(json_agg(json_build_object('device', device_name, 'name', name)
             ORDER BY device_name, name), '[]')
         FROM delegation_tools WHERE task_id = t.id) AS tools,
        shown_model($1, t.model) AS model_name, c.name AS replaced_by,
        CASE WHEN c.id IS NOT NULL THEN shown_model($1, coalesce(n.model, s.model)) END
            AS replaced_model,
        CASE WHEN NOT EXISTS (SELECT 1 FROM runners r
                 WHERE r.machine_id = t.machine_id AND r.user_id = $1) THEN 'machine'
             WHEN t.ai_connection_id IS NULL OR EXISTS (
                 SELECT 1 FROM usable_plans p JOIN machines m ON m.host_id = p.host_id
                 WHERE plan_id = t.ai_connection_id AND m.id = t.machine_id AND signing_out)
                 THEN 'connection'
             WHEN EXISTS (SELECT 1 FROM ai_connections o
                 WHERE o.id = t.ai_connection_id AND provider = 'shared')
                 AND NOT EXISTS (SELECT 1 FROM agent_models g
                     WHERE g.user_id = $1 AND g.model = t.model) THEN 'model'
             WHEN sandbox_name IS NOT NULL AND NOT EXISTS (SELECT 1 FROM sandboxes b
                 WHERE b.id = t.sandbox_id AND wanted <> 'deleted') THEN 'sandbox'
        END AS lost
    FROM delegation_tasks t LEFT JOIN sessions s ON s.id = t.session_id
        LEFT JOIN next_models n ON n.session_id = s.id
        LEFT JOIN ai_connections c ON c.id = coalesce(n.ai_connection_id, s.ai_connection_id)
            AND (c.id IS DISTINCT FROM t.ai_connection_id
                OR c.provider = 'shared' AND coalesce(n.model, s.model) <> t.model)";

#[derive(Clone)]
pub struct Delegations {
    pool: PgPool,
    sessions: Sessions,
    /// There may be a task to start.
    more: Arc<Notify>,
}

impl Delegations {
    pub fn new(pool: PgPool, sessions: Sessions) -> Self {
        Self {
            pool,
            sessions,
            more: Arc::default(),
        }
    }

    /// The person's own plans, the newest first.
    pub async fn list(&self, of: &SignedIn) -> sqlx::Result<Vec<Delegation>> {
        let query = format!("{DELEGATION} WHERE owner_id = $1 ORDER BY d.created_at DESC LIMIT $2");
        let all = sqlx::query_as(sqlx::AssertSqlSafe(query))
            .bind(of.user_id)
            .bind(MOST_LISTED)
            .fetch_all(&self.pool)
            .await?;
        self.with_tasks(of, all).await
    }

    pub async fn get(&self, of: &SignedIn, id: Uuid) -> sqlx::Result<Option<Delegation>> {
        let query = format!("{DELEGATION} WHERE owner_id = $1 AND d.id = $2");
        let found = sqlx::query_as(sqlx::AssertSqlSafe(query))
            .bind(of.user_id)
            .bind(id)
            .fetch_all(&self.pool)
            .await?;
        let mut plan = self.with_tasks(of, found).await?.pop();
        if let Some(plan) = &mut plan
            && plan.approved_at.is_none()
            && plan.ended_at.is_none()
        {
            let mut connection = self.pool.acquire().await?;
            for task in &mut plan.tasks {
                let offer = without_asking::offer(
                    &mut connection,
                    of.user_id,
                    task.machine_id,
                    task.sandbox_id,
                );
                task.offer = Some(offer.await?);
            }
        }
        Ok(plan)
    }

    async fn with_tasks(
        &self,
        of: &SignedIn,
        mut all: Vec<Delegation>,
    ) -> sqlx::Result<Vec<Delegation>> {
        let versions: Vec<Uuid> = all.iter().map(|one| one.version_id).collect();
        let query = format!("{TASK} WHERE t.version_id = ANY($2) ORDER BY position");
        let tasks: Vec<Task> = sqlx::query_as(sqlx::AssertSqlSafe(query))
            .bind(of.user_id)
            .bind(versions)
            .fetch_all(&self.pool)
            .await?;
        let query = format!("{SESSION} WHERE s.owner_id = $1 AND s.id = ANY($2)");
        let sessions: Vec<SessionRow> = sqlx::query_as(sqlx::AssertSqlSafe(query))
            .bind(of.user_id)
            .bind(
                tasks
                    .iter()
                    .filter_map(|one| one.session_id)
                    .collect::<Vec<_>>(),
            )
            .fetch_all(&self.pool)
            .await?;
        let (hosts, agents) = (&self.sessions.sandboxes.hosts, &self.sessions.agents);
        let describe = |row: SessionRow| (row.id, row.describe(hosts, agents));
        let mut sessions: HashMap<Uuid, Session> = sessions.into_iter().map(describe).collect();
        for mut task in tasks {
            let Some(plan) = all.iter_mut().find(|one| one.version_id == task.version_id) else {
                continue;
            };
            task.session = task.session_id.and_then(|id| sessions.remove(&id));
            // Nobody can approve it like this, or it is about to fail.
            if let Some(lost) = task.lost
                && task.state == State::Waiting
                && plan.ended_at.is_none()
            {
                task.problem = lost.explain().into();
            }
            plan.tasks.push(task);
        }
        Ok(all)
    }

    /// Saves what a local agent proposes, as a new plan or as a new version of one that still
    /// waits for its owner. Proposing the same again returns what was saved before.
    pub async fn propose(
        &self,
        by: &SignedIn,
        new: &Proposal,
    ) -> sqlx::Result<Result<Proposed, Denied>> {
        let mut change = self.pool.begin().await?;
        lock_owner(&mut change, by.user_id).await?;
        if let Some(plan) = new.delegation {
            // Someone else's looks like one that doesn't exist.
            if lock(&mut change, by.user_id, plan).await?.is_none() {
                return Ok(Err(Denied::Missing));
            }
        }
        if let Some(before) = proposed(&mut *change, by, new.id).await? {
            return Ok(Ok(before));
        }
        let (id, version) = match new.delegation {
            Some(id) => {
                let version: Option<i32> = sqlx::query_scalar(
                    "UPDATE delegations SET newest = newest + 1
                     WHERE id = $1 AND approved IS NULL AND ended_at IS NULL AND newest < $2
                     RETURNING newest",
                )
                .bind(id)
                .bind(MOST_VERSIONS)
                .fetch_optional(&mut *change)
                .await?;
                let Some(version) = version else {
                    return Ok(Denied::unavailable(
                        "This plan can't be changed any more. End it if it still runs, then \
                         propose a new one.",
                    ));
                };
                (id, version)
            }
            None => {
                let waiting: i64 = sqlx::query_scalar(
                    "SELECT count(*) FROM delegations
                     WHERE owner_id = $1 AND approved IS NULL AND ended_at IS NULL",
                )
                .bind(by.user_id)
                .fetch_one(&mut *change)
                .await?;
                if waiting >= MOST_PROPOSED {
                    return Ok(Denied::unavailable(
                        "Too many plans already wait for approval. Approve or refuse some first.",
                    ));
                }
                let id = sqlx::query_scalar(
                    "INSERT INTO delegations (owner_id, chat) VALUES ($1, $2) RETURNING id",
                )
                .bind(by.user_id)
                .bind(&new.chat)
                .fetch_one(&mut *change)
                .await?;
                (id, 1)
            }
        };
        let added: Option<Uuid> = sqlx::query_scalar(
            "INSERT INTO delegation_versions
                 (chosen_id, delegation_id, version, device, hours, messages, proposed_by)
             VALUES ($1, $2, $3, coalesce((SELECT device FROM sign_ins WHERE id = $4), ''), $5, $6,
                 $7)
             ON CONFLICT (proposed_by, chosen_id) DO NOTHING RETURNING id",
        )
        .bind(new.id)
        .bind(id)
        .bind(version)
        .bind(by.id)
        .bind(new.hours)
        .bind(new.messages)
        .bind(by.user_id)
        .fetch_optional(&mut *change)
        .await?;
        let Some(added) = added else {
            // It arrived twice at the same time, and the other one is saved by now.
            change.rollback().await?;
            let first = proposed(&self.pool, by, new.id).await?;
            return Ok(first.ok_or(Denied::Missing));
        };
        for (position, task) in (0..).zip(&new.tasks) {
            if let Err(denied) = self
                .add_task(&mut change, by, added, position, task)
                .await?
            {
                return Ok(Err(denied));
            }
        }
        change.commit().await?;
        Ok(Ok(Proposed { id, version }))
    }

    /// Only takes what is this person's. Whether there is room right now doesn't matter.
    async fn add_task(
        &self,
        change: &mut PgConnection,
        by: &SignedIn,
        version: Uuid,
        position: i32,
        task: &NewTask,
    ) -> sqlx::Result<Result<(), Denied>> {
        let missing = |what: &str| Denied::unavailable(&format!("\"{}\": {what}", task.title));
        let Some(machine) = usable_machine(&mut *change, by.user_id, task.machine).await? else {
            return Ok(missing("You have no such machine."));
        };
        let connection: Option<String> =
            sqlx::query_scalar("SELECT name FROM ai_connections WHERE id = $1 AND owner_id = $2")
                .bind(task.ai_connection)
                .bind(by.user_id)
                .fetch_optional(&mut *change)
                .await?;
        let Some(connection) = connection else {
            return Ok(missing("You have no such AI connection."));
        };
        if let Some(why) =
            agent_models::why_not(change, task.ai_connection, &task.model, machine.id).await?
        {
            return Ok(missing(&why));
        }
        let sandbox: Option<String> = sqlx::query_scalar(
            "SELECT name FROM sandboxes WHERE id = $1 AND owner_id = $2 AND machine_id = $3
                 AND personal AND wanted <> 'deleted'",
        )
        .bind(task.sandbox)
        .bind(by.user_id)
        .bind(machine.id)
        .fetch_optional(&mut *change)
        .await?;
        if task.sandbox.is_some() && sandbox.is_none() {
            return Ok(missing("You have no such sandbox on this machine."));
        }
        let id: Uuid = sqlx::query_scalar(
            "INSERT INTO delegation_tasks (version_id, position, title, brief, machine_id,
                 machine_name, sandbox_id, sandbox_name, ai_connection_id, connection_name, model,
                 repository, branch)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13) RETURNING id",
        )
        .bind(version)
        .bind(position)
        .bind(&task.title)
        .bind(&task.brief)
        .bind(machine.id)
        .bind(&machine.name)
        .bind(task.sandbox)
        .bind(sandbox)
        .bind(task.ai_connection)
        .bind(connection)
        .bind(&task.model)
        .bind(task.repository.as_ref().map(|one| &one.address))
        .bind(task.repository.as_ref().and_then(|one| one.branch.as_ref()))
        .fetch_one(&mut *change)
        .await?;
        for (device, server) in &task.tools {
            let sharing = self.sessions.agents.sharing();
            let Some((device_name, name)) = sharing.names(by.user_id, *device, *server) else {
                return Ok(missing("None of your devices shares these tools now."));
            };
            sqlx::query(
                "INSERT INTO delegation_tools (task_id, device, shared, device_name, name)
                 VALUES ($1, $2, $3, $4, $5) ON CONFLICT DO NOTHING",
            )
            .bind(id)
            .bind(device)
            .bind(server)
            .bind(device_name)
            .bind(name)
            .execute(&mut *change)
            .await?;
        }
        Ok(Ok(()))
    }

    /// Has the tasks of a version start. It has to be the newest, because that is the one that
    /// its owner sees. Approving it again changes nothing.
    pub async fn approve(
        &self,
        by: &SignedIn,
        id: Uuid,
        approval: &Approval,
    ) -> sqlx::Result<Result<(), Denied>> {
        let mut change = self.pool.begin().await?;
        lock_owner(&mut change, by.user_id).await?;
        let Some(plan) = lock(&mut change, by.user_id, id).await? else {
            return Ok(Err(Denied::Missing));
        };
        if plan.ended || plan.too_old {
            return Ok(Denied::unavailable(NOT_WAITING));
        }
        if let Some(approved) = plan.approved {
            if approved != approval.version {
                return Ok(Denied::unavailable(NOT_WAITING));
            }
            // Its answer got lost, or it arrived twice.
            let mut asked = approval.without_asking.clone();
            asked.sort_unstable();
            asked.dedup();
            let chosen: Vec<Uuid> = sqlx::query_scalar(
                "SELECT id FROM delegation_tasks WHERE without_asking AND version_id =
                     (SELECT id FROM delegation_versions WHERE delegation_id = $1 AND version = $2)
                 ORDER BY id",
            )
            .bind(id)
            .bind(approved)
            .fetch_all(&mut *change)
            .await?;
            return Ok(if chosen == asked {
                Ok(())
            } else {
                Denied::unavailable(APPROVED_OTHERWISE)
            });
        }
        if plan.newest != approval.version {
            return Ok(Denied::unavailable(CHANGED));
        }
        let query = format!(
            "{TASK} WHERE t.version_id = (SELECT id FROM delegation_versions
                 WHERE delegation_id = $2 AND version = $3) ORDER BY position"
        );
        let tasks: Vec<Task> = sqlx::query_as(sqlx::AssertSqlSafe(query))
            .bind(by.user_id)
            .bind(id)
            .bind(approval.version)
            .fetch_all(&mut *change)
            .await?;
        if let Some((task, lost)) = tasks.iter().find_map(|one| Some((one, one.lost?))) {
            let why = lost.explain();
            return Ok(Err(Denied::Unavailable(format!(
                "\"{}\" can't start: {why} Have your agent propose a new plan.",
                task.title
            ))));
        }
        let sandboxes: Vec<_> = tasks.iter().filter_map(|task| task.sandbox_id).collect();
        if !devices::may_work_in(&mut change, by, &sandboxes).await? {
            return Ok(Denied::unavailable(APPROVE_FOR_SANDBOX));
        }
        let may_use_github = devices::may_use_github(&mut *change, by).await?;
        for chosen in &approval.without_asking {
            let Some(task) = tasks.iter().find(|task| task.id == *chosen) else {
                return Ok(Denied::unavailable(CHANGED));
            };
            let (machine, sandbox) = (task.machine_id, task.sandbox_id);
            let why_not =
                without_asking::approve(&mut change, task.id, machine, sandbox, &approval.read);
            if let Some(why) = why_not.await? {
                return Ok(Err(Denied::Unavailable(format!(
                    "\"{}\": {why}",
                    task.title
                ))));
            }
        }
        sqlx::query(
            "UPDATE delegations SET approved = $2, hours = $3, messages = $4, approved_at = now(),
                 ends_at = now() + make_interval(hours => $3), may_use_github = $5
             WHERE id = $1",
        )
        .bind(id)
        .bind(approval.version)
        .bind(approval.hours)
        .bind(approval.messages)
        .bind(may_use_github)
        .execute(&mut *change)
        .await?;
        change.commit().await?;
        self.more.notify_one();
        Ok(Ok(()))
    }

    /// Ends one of the person's own plans, or refuses it if nobody approved it yet. Does nothing
    /// if it has ended already.
    pub async fn end(
        &self,
        by: &SignedIn,
        id: Uuid,
        by_agent: bool,
    ) -> anyhow::Result<Result<(), Denied>> {
        let why = if by_agent { Why::Agent } else { Why::Owner };
        self.end_as(by.user_id, id, why).await
    }

    /// Stops all agents of a plan. Their sessions stay, and can go on like any other.
    async fn end_as(&self, owner: Uuid, id: Uuid, why: Why) -> anyhow::Result<Result<(), Denied>> {
        let keys = self.sessions.agents.keys(owner).await?;
        let mut change = self.pool.begin().await?;
        // Nobody waits for these, but other plans do.
        if matches!(why, Why::Time | Why::Expired) {
            wait_briefly(&mut change).await?;
        }
        lock_owner(&mut change, owner).await?;
        let Some(plan) = lock(&mut change, owner, id).await? else {
            return Ok(Err(Denied::Missing));
        };
        let why = match (why, plan.approved) {
            _ if plan.ended => return Ok(Ok(())),
            (Why::Owner, None) => Why::Refused,
            // Another version may have come meanwhile, or its owner approved it after all.
            (Why::Expired, Some(_)) => return Ok(Ok(())),
            (Why::Expired, None) if !plan.too_old => return Ok(Ok(())),
            (why, _) => why,
        };
        // No other can be added while the plan is locked.
        let sessions: Vec<(Uuid, Option<Uuid>)> = sqlx::query_as(
            "SELECT s.id, host_id FROM running_tasks t JOIN sessions s ON s.id = session_id
                 LEFT JOIN agents a ON a.id = agent_id
             WHERE delegation_id = $1 ORDER BY s.id",
        )
        .bind(id)
        .fetch_all(&mut *change)
        .await?;
        let mut dropped = Vec::new();
        for (session, _) in &sessions {
            if lock_session(&mut change, *session).await? {
                note_reason(&mut change, *session, Because::Plan).await?;
                let updates = take_back(&mut change, *session, NOT_CLONED, NOT_READ, &keys).await?;
                stop_one(&mut change, *session).await?;
                dropped.push((*session, updates));
            }
        }
        sqlx::query("UPDATE delegations SET ended_at = now(), ended_because = $2 WHERE id = $1")
            .bind(id)
            .bind(why)
            .execute(&mut *change)
            .await?;
        change.commit().await?;
        for (session, updates) in dropped {
            self.sessions.clones.stop(session);
            self.sessions.agents.check_shared_calls(session);
            self.sessions.agents.live().tell(session, updates);
        }
        let mut hosts: Vec<Uuid> = sessions.into_iter().filter_map(|(_, host)| host).collect();
        hosts.sort();
        hosts.dedup();
        for host in hosts {
            self.sessions.agents.look(host).await?;
        }
        Ok(Ok(()))
    }

    /// Starts tasks as soon as that is possible, and ends plans whose time is over. Runs for as
    /// long as the server does.
    pub async fn look_after(self) -> Infallible {
        let mut changes = self.sessions.sandboxes.hosts.changes();
        let mut forgot: Option<Instant> = None;
        if let Err(error) = self.name_sessions().await {
            tracing::warn!(%error, "can't give the agents of earlier plans their titles");
        }
        loop {
            changes.borrow_and_update();
            let next = Instant::now() + LOOK_AT_MOST_EVERY;
            if forgot.is_none_or(|at| at.elapsed() > FORGET_EVERY) {
                match self.forget_old().await {
                    Ok(()) => forgot = Some(Instant::now()),
                    Err(error) => tracing::warn!(%error, "can't delete old plans for agents"),
                }
            }
            if let Err(error) = self.go_on().await {
                tracing::warn!(
                    error = format!("{error:#}"),
                    "can't look after plans for agents"
                );
            }
            tokio::select! {
                () = self.more.notified() => {}
                _ = changes.changed() => {}
                () = sleep(LOOK_EVERY) => {}
            }
            sleep_until(next).await;
        }
    }

    /// Answers what agents ask about the others of their plan, for as long as the server runs.
    pub async fn answer_agents(self, mut requests: mpsc::Receiver<team::Request>) {
        while let Some(request) = requests.recv().await {
            let this = self.clone();
            // Each agent only has a few at once.
            tokio::spawn(async move {
                let returned = match this.for_agent(&request).await {
                    Ok(Ok(text)) => Returned::text(text),
                    Ok(Err(problem)) => Returned::problem(problem),
                    Err(error) => {
                        tracing::warn!(%error, "can't answer an agent of a plan");
                        Returned::problem("The swarm's server had a problem. Try again later.")
                    }
                };
                // Its agent may be gone.
                let _ = request.answer.send(returned);
            });
        }
    }

    async fn for_agent(&self, request: &team::Request) -> sqlx::Result<Result<String, String>> {
        let found: Option<(Uuid, Uuid, String)> = sqlx::query_as(
            "SELECT delegation_id, owner_id, username
             FROM running_tasks t JOIN users u ON u.id = owner_id WHERE session_id = $1",
        )
        .bind(request.from)
        .fetch_optional(&self.pool)
        .await?;
        let Some((plan, owner, username)) = found else {
            return Ok(Err(NO_PLAN.into()));
        };
        let owner = on_behalf_of(owner, username);
        let Some(plan) = self.get(&owner, plan).await? else {
            return Ok(Err(NO_PLAN.into()));
        };
        let itself = |task: &Task| task.session_id == Some(request.from);
        let Some(me) = plan.tasks.iter().position(itself) else {
            return Ok(Err(NO_PLAN.into()));
        };
        match request.tool.as_str() {
            team::LIST => Ok(Ok(plan.for_agent(me))),
            team::SEND => self.send(&owner, &plan, me, request).await,
            _ => Ok(Err("There is no such tool.".into())),
        }
    }

    /// Sends a message of one agent of a plan to another. Says why not in words for the agent.
    async fn send(
        &self,
        owner: &SignedIn,
        plan: &Delegation,
        me: usize,
        request: &team::Request,
    ) -> sqlx::Result<Result<String, String>> {
        let text = request.input["message"].as_str().unwrap_or_default();
        if text.trim().is_empty() || text.contains('\0') {
            return Ok(Err("Nothing was sent, because the message is empty.".into()));
        }
        if text.chars().count() > team::LONGEST_MESSAGE {
            let most = team::LONGEST_MESSAGE;
            let why = format!("Nothing was sent. A message can have {most} characters at most.");
            return Ok(Err(why));
        }
        // The same answer for whatever isn't in this plan.
        let number = request.input["agent"].as_u64().unwrap_or_default();
        let index = usize::try_from(number).ok().and_then(|n| n.checked_sub(1));
        let task = index.filter(|index| *index != me);
        let Some(task) = task.and_then(|index| plan.tasks.get(index)) else {
            return Ok(Err(NOT_IN_PLAN.into()));
        };
        let Some(to) = task.session.as_ref().map(Session::id) else {
            let why = task.for_others();
            return Ok(Err(format!("Nothing was sent. Agent {number} is {why}.")));
        };
        let prompt = NewPrompt {
            id: None,
            text: text.into(),
            files: Vec::new(),
            author: Author::Agent(Sender {
                session: request.from,
                title: team::title(&plan.tasks[me].title),
            }),
        };
        Ok(match self.sessions.prompt(owner, to, &prompt).await? {
            Ok(()) => Ok(
                "Sent. If the other agent answers, that comes to you as a message. So go \
                          on with your task, or end your turn if there is nothing left to do."
                    .into(),
            ),
            Err(Denied::Missing) => Err(NOT_IN_PLAN.into()),
            Err(Denied::Unavailable(why)) => Err(format!(
                "Nothing was sent to agent {number}. The reason: {why}"
            )),
            Err(Denied::Full(full)) => Err(format!(
                "Nothing was sent to agent {number}. The reason: {}",
                full.reason
            )),
            Err(Denied::Unread(_)) => Err(format!(
                "Nothing was sent to agent {number}. The reason: {UNREAD}"
            )),
        })
    }

    /// Older servers let the AI choose the titles of these sessions, also in a backup of one. This
    /// changes nothing the next time.
    async fn name_sessions(&self) -> sqlx::Result<()> {
        sqlx::query(
            "UPDATE sessions s SET title = found.title FROM (
                 SELECT o.id, t.title FROM sessions o JOIN delegation_tasks t ON t.session_id = o.id
                 WHERE o.title <> t.title ORDER BY o.id FOR UPDATE OF o
             ) found
             WHERE s.id = found.id",
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn forget_old(&self) -> sqlx::Result<()> {
        if !self.sessions.sandboxes.hosts.are_closed().await? {
            sqlx::query("DELETE FROM delegations WHERE ended_at < now() - interval '30 days'")
                .execute(&self.pool)
                .await?;
        }
        Ok(())
    }

    async fn go_on(&self) -> anyhow::Result<()> {
        if self.sessions.sandboxes.hosts.are_closed().await? {
            return Ok(());
        }
        let over: Vec<(Uuid, Uuid, bool)> = sqlx::query_as(
            "SELECT d.id, owner_id, approved IS NOT NULL
             FROM delegations d JOIN delegation_versions v
                 ON v.delegation_id = d.id AND version = newest
             WHERE ended_at IS NULL AND (ends_at <= now()
                 OR approved IS NULL AND v.created_at < now() - interval '1 day')",
        )
        .fetch_all(&self.pool)
        .await?;
        for (id, owner, approved) in over {
            let why = if approved { Why::Time } else { Why::Expired };
            // One that fails keeps none of the others.
            if let Err(error) = self.end_as(owner, id, why).await {
                tracing::warn!(plan = %id, error = format!("{error:#}"), "can't end a plan");
            }
        }
        let waiting: Vec<(Uuid, Uuid, String)> = sqlx::query_as(
            "SELECT t.id, owner_id, username FROM running_tasks t JOIN users u ON u.id = owner_id
             WHERE state = 'waiting' ORDER BY approved_at, position",
        )
        .fetch_all(&self.pool)
        .await?;
        let mut stuck = HashSet::new();
        for (task, user_id, username) in waiting {
            // Their other tasks would wait for the same, and those of everyone else after them.
            if stuck.contains(&user_id) {
                continue;
            }
            let owner = on_behalf_of(user_id, username);
            if let Err(error) = self.start(&owner, task).await {
                tracing::warn!(%task, error = format!("{error:#}"), "can't start a task");
                stuck.insert(user_id);
            }
        }
        Ok(())
    }

    /// Gives a task its session, or notes why that has to wait.
    async fn start(&self, owner: &SignedIn, id: Uuid) -> sqlx::Result<()> {
        let query = format!("{TASK} WHERE t.id = $2");
        let task: Option<Task> = sqlx::query_as(sqlx::AssertSqlSafe(query))
            .bind(owner.user_id)
            .bind(id)
            .fetch_optional(&self.pool)
            .await?;
        let Some(task) = task else {
            return Ok(());
        };
        let (Some(machine), Some(ai_connection), None) =
            (task.machine_id, task.ai_connection_id, task.lost)
        else {
            let why = task.lost.map_or(NO_MACHINE, Lost::explain);
            return self.note(id, State::Failed, why).await;
        };
        let host: Option<Uuid> = sqlx::query_scalar("SELECT host_id FROM machines WHERE id = $1")
            .bind(machine)
            .fetch_optional(&self.pool)
            .await?;
        // Without locking anything, because this happens again and again.
        if !host.is_some_and(|host| self.sessions.sandboxes.hosts.is_online(host)) {
            return self.note(id, State::Waiting, OFFLINE).await;
        }
        let may_use_github: bool = sqlx::query_scalar(
            "SELECT may_use_github FROM delegation_tasks t JOIN delegation_versions v ON v.id = version_id
                 JOIN delegations d ON d.id = delegation_id WHERE t.id = $1",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?
        .unwrap_or(false);
        let new = NewSession {
            machine,
            sandbox: task.sandbox_id,
            git_connection: None,
            git_account: None,
            may_use_github,
            ai_connection,
            model: task.model,
            prompt: NewPrompt {
                id: None,
                text: task.brief,
                files: Vec::new(),
                author: Author::Owner,
            },
            repository: task.repository.map(|address| Repository {
                address,
                branch: task.branch,
            }),
            task: Some(id),
            app_session: None,
            how: How::InPlan(id),
        };
        match self.sessions.create(owner, &new).await? {
            // Something is gone since we looked, or the plan ended. The next look finds out.
            Ok(_) | Err(Denied::Missing) => Ok(()),
            Err(Denied::Unavailable(why)) => self.note(id, State::Waiting, &why).await,
            Err(Denied::Full(full)) => self.note(id, State::Waiting, &full.reason).await,
            Err(Denied::Unread(_)) => self.note(id, State::Waiting, UNREAD).await,
        }
    }

    async fn note(&self, task: Uuid, state: State, problem: &str) -> sqlx::Result<()> {
        sqlx::query(
            "UPDATE delegation_tasks SET state = $2, problem = $3
             WHERE id = $1 AND state = 'waiting' AND (state, problem) <> ($2, $3)",
        )
        .bind(task)
        .bind(state)
        .bind(problem)
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}

/// For what a person approved, maybe in a browser that is signed out by now.
fn on_behalf_of(user_id: Uuid, username: String) -> SignedIn {
    SignedIn {
        id: Uuid::nil(),
        user_id,
        username,
        administrator: false,
        may_add_models: false,
    }
}

/// What became of a proposal that arrived before.
async fn proposed(
    from: impl PgExecutor<'_>,
    by: &SignedIn,
    chosen: Uuid,
) -> sqlx::Result<Option<Proposed>> {
    let found: Option<(Uuid, i32)> = sqlx::query_as(
        "SELECT delegation_id, version FROM delegation_versions
         WHERE proposed_by = $1 AND chosen_id = $2",
    )
    .bind(by.user_id)
    .bind(chosen)
    .fetch_optional(from)
    .await?;
    Ok(found.map(|(id, version)| Proposed { id, version }))
}

#[derive(sqlx::FromRow)]
struct Locked {
    newest: i32,
    approved: Option<i32>,
    ended: bool,
    /// It waited for its owner for a day.
    too_old: bool,
}

/// Holds a plan of this person, so that nothing else can start in it or end it meanwhile.
async fn lock(change: &mut PgConnection, owner: Uuid, id: Uuid) -> sqlx::Result<Option<Locked>> {
    let found = sqlx::query("SELECT 1 FROM delegations WHERE id = $1 AND owner_id = $2 FOR UPDATE")
        .bind(id)
        .bind(owner)
        .fetch_optional(&mut *change)
        .await?;
    if found.is_none() {
        return Ok(None);
    }
    // On its own, or it could still see the version from before.
    sqlx::query_as(
        "SELECT newest, approved, ended_at IS NOT NULL AS ended,
             approved IS NULL AND v.created_at < now() - interval '1 day' AS too_old
         FROM delegations d JOIN delegation_versions v ON v.delegation_id = d.id AND version = newest
         WHERE d.id = $1",
    )
    .bind(id)
    .fetch_optional(change)
    .await
}

/// Has a change fail soon if others hold what it needs, because all plans take turns. It is tried
/// again anyway.
pub async fn wait_briefly(change: &mut PgConnection) -> sqlx::Result<()> {
    sqlx::query("SET LOCAL lock_timeout = '2s'")
        .execute(change)
        .await?;
    Ok(())
}

/// Holds the plan of a task that is about to start, for a change that has locked its owner but
/// nothing else yet. Returns whether it still may.
pub async fn may_start(change: &mut PgConnection, task: Uuid) -> sqlx::Result<bool> {
    sqlx::query(
        "SELECT 1 FROM delegations WHERE id = (SELECT delegation_id FROM delegation_versions v
             JOIN delegation_tasks t ON t.version_id = v.id WHERE t.id = $1) FOR UPDATE",
    )
    .bind(task)
    .execute(&mut *change)
    .await?;
    let found = sqlx::query(
        "SELECT 1 FROM running_tasks t JOIN delegations d ON d.id = delegation_id
         WHERE t.id = $1 AND state = 'waiting' AND ends_at > now()",
    )
    .bind(task)
    .fetch_optional(change)
    .await?;
    Ok(found.is_some())
}

/// Part of the change that adds its session. Returns whether it still waited for that.
pub async fn started(change: &mut PgConnection, task: Uuid, session: Uuid) -> sqlx::Result<bool> {
    let started = sqlx::query(
        "UPDATE delegation_tasks SET state = 'started', problem = '', session_id = $2
         WHERE id = $1 AND state = 'waiting'",
    )
    .bind(task)
    .bind(session)
    .execute(change)
    .await?;
    Ok(started.rows_affected() == 1)
}

/// What a session is called because it belongs to a task. Its owner read that in the plan, so no
/// agent daemon can change it.
pub async fn title_of(change: &mut PgConnection, session: Uuid) -> sqlx::Result<Option<String>> {
    sqlx::query_scalar("SELECT title FROM delegation_tasks WHERE session_id = $1")
        .bind(session)
        .fetch_optional(change)
        .await
}

/// Whether the plan of a session was approved where its owner had allowed the use of their accounts at GitHub.
pub async fn may_use_github(change: &mut PgConnection, session: Uuid) -> sqlx::Result<bool> {
    let may: Option<bool> = sqlx::query_scalar(
        "SELECT may_use_github FROM delegations d JOIN running_tasks t ON t.delegation_id = d.id
         WHERE session_id = $1",
    )
    .bind(session)
    .fetch_optional(change)
    .await?;
    Ok(may.unwrap_or(false))
}

/// Whether an agent may send another message.
pub enum Counted {
    /// There is no plan that counts it.
    Free,
    Allowed,
    TooMany,
    /// The plan of the session has ended, and with it what the local agent may do there.
    Over,
    /// These two aren't in the same plan, or it is over.
    NotTogether,
}

/// Counts a prompt that a local agent sends to an agent of a plan, if the session belongs to one
/// that runs. Comes first in a change.
pub async fn count_message(change: &mut PgConnection, session: Uuid) -> sqlx::Result<Counted> {
    let counted: Option<bool> = sqlx::query_scalar(
        "UPDATE delegations SET messages_sent = messages_sent + 1
         WHERE id = (SELECT delegation_id FROM running_tasks WHERE session_id = $1)
             AND ended_at IS NULL
         RETURNING messages_sent <= messages",
    )
    .bind(session)
    .fetch_optional(&mut *change)
    .await?;
    if let Some(allowed) = counted {
        return Ok(match allowed {
            true => Counted::Allowed,
            false => Counted::TooMany,
        });
    }
    // On its own, so that it sees a plan that ended while the other one waited for it.
    let of_plan = sqlx::query("SELECT 1 FROM delegation_tasks WHERE session_id = $1")
        .bind(session)
        .fetch_optional(change)
        .await?;
    Ok(match of_plan {
        Some(_) => Counted::Over,
        None => Counted::Free,
    })
}

/// The same for a message from the agent of one session to another's, which locks their plan. An
/// agent that has to stop sends nothing more.
pub async fn count_message_from(
    change: &mut PgConnection,
    from: Uuid,
    to: Uuid,
) -> sqlx::Result<Counted> {
    let counted: Option<bool> = sqlx::query_scalar(
        "UPDATE delegations SET messages_sent = messages_sent + 1
         WHERE id = (SELECT f.delegation_id FROM running_tasks f JOIN running_tasks t
                 ON t.delegation_id = f.delegation_id AND t.id <> f.id
                 WHERE f.session_id = $1 AND t.session_id = $2)
             AND ended_at IS NULL
         RETURNING messages_sent <= messages",
    )
    .bind(from)
    .bind(to)
    .fetch_optional(&mut *change)
    .await?;
    let Some(allowed) = counted else {
        return Ok(Counted::NotTogether);
    };
    let goes_on = sqlx::query(
        "SELECT 1 FROM sessions WHERE id = $1 AND NOT stopping AND NOT lost
             AND stopped_by IS NULL AND stopped_because IS NULL",
    )
    .bind(from)
    .fetch_optional(change)
    .await?;
    Ok(match (goes_on, allowed) {
        (None, _) => Counted::NotTogether,
        (_, true) => Counted::Allowed,
        (_, false) => Counted::TooMany,
    })
}

/// Whether a session may use a shared MCP server. Only a plan that runs says no.
pub async fn may_use(
    pool: &PgPool,
    session: Uuid,
    device: Uuid,
    server: Uuid,
) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT NOT EXISTS (SELECT 1 FROM running_tasks t WHERE session_id = $1
             AND NOT EXISTS (SELECT 1 FROM delegation_tools
                 WHERE task_id = t.id AND device = $2 AND shared = $3))",
    )
    .bind(session)
    .bind(device)
    .bind(server)
    .fetch_one(pool)
    .await
}

/// Tasks that haven't started never do once their owner loses the machine, also if they get it
/// back. Part of taking access away.
pub async fn fail_without_access(change: &mut PgConnection) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE delegation_tasks SET state = 'failed', problem = $1 WHERE id IN (
             SELECT id FROM delegation_tasks WHERE state = 'waiting' AND id IN (
                 SELECT id FROM running_tasks t WHERE NOT EXISTS (
                     SELECT 1 FROM runners r
                     WHERE r.machine_id = t.machine_id AND r.user_id = t.owner_id))
             ORDER BY id FOR UPDATE)",
    )
    .bind(NO_MACHINE)
    .execute(change)
    .await?;
    Ok(())
}

/// The same for an AI connection that is about to go, or for a plan that loses its login in one
/// agent daemon. Then only the tasks on the machines of that host fail.
pub async fn fail_using(
    change: &mut PgConnection,
    connection: Uuid,
    only_in: Option<Uuid>,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE delegation_tasks SET state = 'failed', problem = $2 WHERE id IN (
             SELECT id FROM delegation_tasks WHERE state = 'waiting' AND ai_connection_id = $1
                 AND id IN (SELECT id FROM running_tasks)
                 AND ($3::uuid IS NULL OR machine_id IN (
                     SELECT m.id FROM machines m JOIN agents a ON a.host_id = m.host_id
                     WHERE a.id = $3))
             ORDER BY id FOR UPDATE)",
    )
    .bind(connection)
    .bind(NO_CONNECTION)
    .bind(only_in)
    .execute(change)
    .await?;
    Ok(())
}

/// Ends all plans after a restore. Their owners may have ended them since the backup, or have
/// changed their mind. Call this after the sessions were stopped.
pub async fn end_all(change: &mut PgConnection) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE delegations SET ended_at = now(), ended_because = $1 WHERE ended_at IS NULL",
    )
    .bind(Why::Restored)
    .execute(change)
    .await?;
    Ok(())
}
