//! People's own plans of AI services. Each is a login that only the person's agent daemon on one
//! host has. This knows whether it is there, but never sees it. What is different for each
//! service is in a module of its own, such as [`crate::claude`].

use serde::Serialize;
use serde_json::Value;
use sqlx::{PgConnection, PgPool, types::Json};
use time::{OffsetDateTime, macros::format_description};
use uuid::Uuid;

use crate::{
    access::usable_machine,
    agents::Agents,
    hosts::{Hosts, Machine, lock_host_of_machine},
    identity::SignedIn,
    limits::Capacity,
    people::lock_owner,
    providers::Model,
    repositories::{Clones, SIGNED_OUT as SIGNED_OUT_FIRST},
    sandboxes::Denied,
    sessions::{AGENT, needs_agent, stop_using},
};

/// How long the agent daemon runs for someone who signs in.
pub const SIGN_IN_MINUTES: i32 = 15;
const MOST_MODELS: usize = 100;
const LONGEST_TEXT: usize = 200;
pub const LONGEST_PROBLEM: usize = 1000;

const SIGNED_OUT: &str = "You aren't signed in to Claude on this machine. Sign in there again, or choose another AI \
     connection to continue.";
const ELSEWHERE: &str = "Your Claude login is on another machine. Choose one where you are signed in to Claude, or \
     another AI connection.";

#[derive(Clone)]
pub struct Plans {
    pub pool: PgPool,
    pub hosts: Hosts,
    pub agents: Agents,
    clones: Clones,
}

/// Whether a session can use a plan right now.
#[derive(Clone, sqlx::FromRow)]
pub struct Usable {
    pub signed_in: bool,
    pub signing_out: bool,
    pub limited_until: Option<OffsetDateTime>,
    pub plan_problem: String,
}

impl Usable {
    /// Why it can't be used right now, and what to do.
    pub fn problem(&self) -> Option<String> {
        let passing = Some(&self.plan_problem).filter(|problem| !problem.is_empty());
        self.refusal().or_else(|| passing.cloned())
    }

    /// The same, but only if that doesn't pass by itself. Prompts can wait for anything else,
    /// and even have to, because that starts the agent daemon, which then looks again.
    pub fn refusal(&self) -> Option<String> {
        if self.signed_in && !self.signing_out {
            None
        } else if self.plan_problem.is_empty() || self.signing_out {
            Some(SIGNED_OUT.into())
        } else {
            Some(self.plan_problem.clone())
        }
    }

    /// Why its next answer would fail. It still can be asked.
    pub fn limit(&self) -> Option<String> {
        let until = self.limited_until?;
        let format = format_description!("[year]-[month]-[day] [hour]:[minute] UTC");
        let until = until.format(format).ok()?;
        Some(format!(
            "Your Claude plan has reached its limit until {until}. Send a prompt then, or choose \
             another AI connection to continue sooner."
        ))
    }
}

#[derive(serde::Deserialize, Serialize)]
pub struct PlanMachine {
    pub id: Uuid,
    pub name: String,
}

impl Plans {
    pub fn new(pool: PgPool, hosts: Hosts, agents: Agents, clones: Clones) -> Self {
        Self {
            pool,
            hosts,
            agents,
            clones,
        }
    }

    /// What one of the person's own plans offers, or nothing if this isn't one.
    pub async fn models(&self, of: &SignedIn, id: Uuid) -> sqlx::Result<Option<Vec<Model>>> {
        let models: Option<Json<Vec<Model>>> = sqlx::query_scalar(
            "SELECT models FROM plans JOIN ai_connections USING (id)
             WHERE id = $1 AND owner_id = $2",
        )
        .bind(id)
        .bind(of.user_id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(models.map(|Json(models)| models))
    }

    /// Begins to sign someone in on a machine's host. Makes sure that their agent daemon will be
    /// there, which has to do that, and returns the host and the daemon.
    pub async fn prepare(
        &self,
        change: &mut PgConnection,
        by: &SignedIn,
        machine: Uuid,
    ) -> sqlx::Result<Result<(Uuid, Uuid), Denied>> {
        lock_owner(change, by.user_id).await?;
        let Some(host) = lock_host_of_machine(change, machine).await? else {
            return Ok(Err(Denied::Missing));
        };
        let machine = match may_sign_in(change, by, machine).await? {
            Ok(machine) => machine,
            Err(denied) => return Ok(Err(denied)),
        };
        if !self.hosts.is_online(host) {
            return Ok(Denied::unavailable("This machine is offline."));
        }
        // Before it counts as one that runs.
        if let Some(agent) = needs_agent(change, host, by.user_id).await? {
            let capacity = Capacity::measure(change, &self.hosts, &[host]).await?;
            if let Some(reason) = capacity.agent_refusal(host, &agent) {
                return Ok(Err(Denied::Unavailable(reason)));
            }
        }
        let agent = sqlx::query_scalar(
            "INSERT INTO agents (host_id, owner_id, backend, cpu_millis, memory_mb)
             VALUES ($1, $2, $3, $4, $5)
             ON CONFLICT (host_id, owner_id) DO UPDATE SET backend = agents.backend RETURNING id",
        )
        .bind(host)
        .bind(by.user_id)
        .bind(&machine.sandboxes.backend)
        .bind(AGENT.cpu_millis.cast_signed())
        .bind(AGENT.memory_mb.cast_signed())
        .fetch_one(change)
        .await?;
        Ok(Ok((host, agent)))
    }

    /// Ends the work that uses one of the person's own plans, and has its host delete the
    /// login once it is connected and has room for the daemon, which has to do that. Until
    /// then the plan stays, as one that is signing out. Returns whether there is such a plan.
    pub async fn sign_out(&self, by: &SignedIn, id: Uuid) -> anyhow::Result<bool> {
        let keys = self.agents.keys(by.user_id).await?;
        let mut change = self.pool.begin().await?;
        lock_owner(&mut change, by.user_id).await?;
        let host: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM hosts WHERE id = (
                 SELECT host_id FROM agents a JOIN ai_connections c ON agent_id = a.id
                 WHERE c.id = $1 AND c.owner_id = $2) FOR SHARE",
        )
        .bind(id)
        .bind(by.user_id)
        .fetch_optional(&mut *change)
        .await?;
        let Some(host) = host else {
            return Ok(false);
        };
        // Before the sessions, so that none starts with it in the meantime.
        sqlx::query("SELECT 1 FROM ai_connections WHERE id = $1 FOR UPDATE")
            .bind(id)
            .execute(&mut *change)
            .await?;
        let dropped = stop_using(&mut change, id, SIGNED_OUT_FIRST, &keys).await?;
        sqlx::query("UPDATE plans SET signing_out = true WHERE id = $1")
            .bind(id)
            .execute(&mut *change)
            .await?;
        change.commit().await?;
        for (session, dropped) in dropped {
            self.clones.stop(session);
            self.agents.live().tell(session, dropped);
        }
        self.hosts.sync(host);
        self.agents.look(host).await?;
        Ok(true)
    }
}

/// Decides who may sign in to their own plans on a machine's host: everyone who may use that
/// machine, because their agents run there. Nothing else decides this.
async fn may_sign_in(
    change: &mut PgConnection,
    by: &SignedIn,
    machine: Uuid,
) -> sqlx::Result<Result<Machine, Denied>> {
    let Some(machine) = usable_machine(change, by.user_id, machine).await? else {
        return Ok(Err(Denied::Missing));
    };
    Ok(match machine.why_no_agents() {
        Some(reason) => Err(Denied::Unavailable(reason)),
        None => Ok(machine),
    })
}

/// Why a session on this machine's host can't use an AI connection, if it is a plan. Lock
/// that first.
pub async fn why_not(
    change: &mut PgConnection,
    connection: Uuid,
    host: Uuid,
) -> sqlx::Result<Option<String>> {
    #[derive(sqlx::FromRow)]
    struct Row {
        host_id: Uuid,
        #[sqlx(flatten)]
        usable: Usable,
    }
    let row: Option<Row> = sqlx::query_as("SELECT * FROM usable_plans WHERE id = $1")
        .bind(connection)
        .fetch_optional(change)
        .await?;
    Ok(row.and_then(|row| {
        if row.host_id == host {
            row.usable.refusal()
        } else {
            Some(ELSEWHERE.into())
        }
    }))
}

/// Has the logins deleted of everyone who can't use any machine of that host any more. Part
/// of taking access away.
pub async fn sign_out_without_access(change: &mut PgConnection) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE plans SET signing_out = true WHERE id IN (
             SELECT p.id FROM plans p JOIN ai_connections c ON c.id = p.id
                 JOIN agents a ON a.id = c.agent_id
             WHERE NOT signing_out AND NOT EXISTS (
                 SELECT 1 FROM machines m JOIN runners r ON r.machine_id = m.id
                 WHERE m.host_id = a.host_id AND r.user_id = c.owner_id)
             ORDER BY p.id FOR UPDATE OF p)",
    )
    .execute(change)
    .await?;
    Ok(())
}

/// Saves what an agent daemon says about its Claude plan. It can only speak for its own. While
/// Claude Code doesn't answer, it can't tell whether there is a login, and then this keeps
/// what it said before.
pub async fn heard(pool: &PgPool, agent: Uuid, told: &Value) -> sqlx::Result<()> {
    let text = |value: &Value| shorten(value.as_str().unwrap_or_default(), LONGEST_TEXT);
    let models = told["models"].as_array().into_iter().flatten();
    let models = models.take(MOST_MODELS).map(|model| Model {
        id: text(&model["id"]),
        name: text(&model["name"]),
    });
    let limited_until = told["limitedUntil"].as_i64();
    sqlx::query(
        "UPDATE plans SET signed_in = coalesce($2, signed_in),
             -- Somebody may have signed in since there was none.
             login = CASE WHEN $6 IS NULL THEN nullif(login, false) ELSE $6 END,
             limited_until = $3, problem = $4,
             -- Kept to choose from while it is signed out.
             models = CASE WHEN $2 THEN $5 ELSE models END
         WHERE id = (SELECT id FROM ai_connections
             WHERE agent_id = $1 AND provider = 'claude-plan')",
    )
    .bind(agent)
    .bind(told["signedIn"].as_bool())
    .bind(limited_until.and_then(|at| OffsetDateTime::from_unix_timestamp(at).ok()))
    .bind(shorten(
        told["problem"].as_str().unwrap_or_default(),
        LONGEST_PROBLEM,
    ))
    .bind(Json(models.collect::<Vec<_>>()))
    .bind(told["login"].as_bool())
    .execute(pool)
    .await?;
    Ok(())
}

/// Whether an agent daemon may use its Claude plan now. It keeps it a little longer if it has to
/// stop work with it first, because that then ends in order.
pub async fn is_wanted(pool: &PgPool, agent: Uuid, has: bool) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (
             SELECT 1 FROM usable_plans p
             WHERE agent_id = $1 AND provider = 'claude-plan' AND (NOT signing_out
                 OR $2 AND EXISTS (SELECT 1 FROM sessions
                     WHERE ai_connection_id = p.id AND stopping AND NOT lost)))",
    )
    .bind(agent)
    .bind(has)
    .fetch_one(pool)
    .await
}

/// The Claude plan whose login an agent daemon has to delete now, after the work with it ended.
pub async fn to_sign_out(pool: &PgPool, agent: Uuid) -> sqlx::Result<Option<Uuid>> {
    sqlx::query_scalar(
        "SELECT id FROM usable_plans p
         WHERE agent_id = $1 AND provider = 'claude-plan' AND signing_out AND NOT EXISTS (
             SELECT 1 FROM sessions WHERE ai_connection_id = p.id AND stopping AND NOT lost)",
    )
    .bind(agent)
    .fetch_optional(pool)
    .await
}

/// Forgets a plan whose login is gone, and its agent daemon if nothing else needs that.
pub async fn forget(pool: &PgPool, agent: Uuid, plan: Uuid) -> sqlx::Result<()> {
    let mut change = pool.begin().await?;
    sqlx::query(
        "SELECT 1 FROM hosts WHERE id = (SELECT host_id FROM agents WHERE id = $1) FOR UPDATE",
    )
    .bind(agent)
    .execute(&mut *change)
    .await?;
    for query in [
        "SELECT 1 FROM ai_connections WHERE id = $1 FOR UPDATE",
        "SELECT 1 FROM sessions WHERE ai_connection_id = $1 ORDER BY id FOR UPDATE",
    ] {
        sqlx::query(query).bind(plan).execute(&mut *change).await?;
    }
    sqlx::query("DELETE FROM ai_connections WHERE id = $1")
        .bind(plan)
        .execute(&mut *change)
        .await?;
    sqlx::query(
        "DELETE FROM agents WHERE id = $1
             AND NOT EXISTS (SELECT 1 FROM sessions WHERE agent_id = $1)
             -- It may have the logins of other plans.
             AND NOT EXISTS (
                 SELECT 1 FROM ai_connections JOIN plans USING (id)
                 WHERE agent_id = $1 AND (login IS DISTINCT FROM false
                     OR signing_in_until > now()))",
    )
    .bind(agent)
    .execute(&mut *change)
    .await?;
    change.commit().await
}

pub fn shorten(text: &str, longest: usize) -> String {
    text.chars()
        .filter(|c| !c.is_control())
        .take(longest)
        .collect()
}
