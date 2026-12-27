//! People's own Claude plans. Each is a login of the unmodified Claude Code, which only the
//! person's agent daemon on one host has. This knows whether it is there, but never sees it.

use std::collections::HashMap;

use serde::Serialize;
use serde_json::Value;
use sqlx::{PgConnection, PgPool, types::Json};
use swarm_protocol::v1;
use time::{OffsetDateTime, macros::format_description};
use uuid::Uuid;

use crate::{
    access::usable_machine,
    agents::Agents,
    audit::{Action, Entry},
    hosts::{Hosts, lock_host, lock_host_of_machine},
    identity::SignedIn,
    limits::Capacity,
    people::lock_owner,
    providers::Model,
    repositories::{Clones, PLANS_TURNED_OFF, SIGNED_OUT as SIGNED_OUT_FIRST},
    sandboxes::Denied,
    sessions::{AGENT, needs_agent, stop_using},
};

/// What Claude Code connects to, for answers and for signing in.
pub const DESTINATIONS: [&str; 3] = ["api.anthropic.com", "platform.claude.com", "claude.ai"];

pub const NAME: &str = "Your Claude plan";
const SIGN_IN_MINUTES: i32 = 15;
const MOST_MODELS: usize = 100;
const LONGEST_TEXT: usize = 200;
const LONGEST_PROBLEM: usize = 1000;

const OFF: &str = "Claude plans are turned off on this machine. Ask an administrator to turn them on again, or \
     choose another AI connection to continue.";
const SIGNED_OUT: &str = "You aren't signed in to Claude on this machine. Sign in there again, or choose another AI \
     connection to continue.";
const ELSEWHERE: &str = "Your Claude login is on another machine. Choose one where you are signed in to Claude, or \
     another AI connection.";

#[derive(Clone)]
pub struct ClaudePlans {
    pool: PgPool,
    hosts: Hosts,
    agents: Agents,
    clones: Clones,
}

/// Whether a session can use a plan right now.
#[derive(Clone, sqlx::FromRow)]
pub struct Usable {
    pub allowed: bool,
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
        if !self.allowed {
            Some(OFF.into())
        } else if self.signed_in && !self.signing_out {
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

/// A person's plan, as they see it.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Plan {
    pub id: Uuid,
    /// The person's machines where it works.
    machines: Vec<PlanMachine>,
    signed_in: bool,
    signing_out: bool,
    /// Whether sessions can start with it.
    pub usable: bool,
    /// Why it can't be used right now, and what to do.
    problem: Option<String>,
    #[serde(with = "time::serde::rfc3339::option")]
    limited_until: Option<OffsetDateTime>,
}

#[derive(serde::Deserialize, Serialize)]
pub struct PlanMachine {
    pub id: Uuid,
    name: String,
}

impl Plan {
    pub fn machine_ids(&self) -> Vec<Uuid> {
        self.machines.iter().map(|machine| machine.id).collect()
    }
}

impl ClaudePlans {
    pub fn new(pool: PgPool, hosts: Hosts, agents: Agents, clones: Clones) -> Self {
        Self {
            pool,
            hosts,
            agents,
            clones,
        }
    }

    /// The person's own.
    pub async fn list(&self, of: &SignedIn) -> sqlx::Result<Vec<Plan>> {
        #[derive(sqlx::FromRow)]
        struct Row {
            id: Uuid,
            machines: Json<Vec<PlanMachine>>,
            #[sqlx(flatten)]
            usable: Usable,
        }
        let rows: Vec<Row> = sqlx::query_as(
            "SELECT p.*, coalesce((
                 SELECT jsonb_agg(jsonb_build_object('id', m.id, 'name', m.name)
                     ORDER BY lower(m.name))
                 FROM machines m JOIN runners r ON r.machine_id = m.id
                 WHERE m.host_id = p.host_id AND r.user_id = p.owner_id), '[]') AS machines
             FROM usable_plans p WHERE owner_id = $1 ORDER BY created_at",
        )
        .bind(of.user_id)
        .fetch_all(&self.pool)
        .await?;
        let plan = |row: Row| Plan {
            id: row.id,
            machines: row.machines.0,
            signed_in: row.usable.signed_in,
            signing_out: row.usable.signing_out,
            usable: row.usable.refusal().is_none(),
            problem: row.usable.problem(),
            limited_until: row.usable.limited_until,
        };
        Ok(rows.into_iter().map(plan).collect())
    }

    /// What one of the person's own plans offers, or nothing if this isn't one.
    pub async fn models(&self, of: &SignedIn, id: Uuid) -> sqlx::Result<Option<Vec<Model>>> {
        let models: Option<Json<Vec<Model>>> = sqlx::query_scalar(
            "SELECT models FROM claude_plans JOIN ai_connections USING (id)
             WHERE id = $1 AND owner_id = $2",
        )
        .bind(id)
        .bind(of.user_id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(models.map(|Json(models)| models))
    }

    /// Gets the person's agent daemon on a machine's host ready for them to sign in, and
    /// keeps it running for a while. Returns the ID of the plan.
    ///
    /// Signing in itself is `node ~/.swarm-daemon.mjs claude auth login` in that daemon's
    /// container. It runs the unmodified Claude Code, which has to be shown to the person as
    /// it is. The daemon notices when that is done, and [`heard`] then learns of it.
    pub async fn start(&self, by: &SignedIn, machine: Uuid) -> sqlx::Result<Result<Uuid, Denied>> {
        let mut change = self.pool.begin().await?;
        lock_owner(&mut change, by.user_id).await?;
        let Some(host) = lock_host_of_machine(&mut change, machine).await? else {
            return Ok(Err(Denied::Missing));
        };
        let Some(machine) = usable_machine(&mut *change, by.user_id, machine).await? else {
            return Ok(Err(Denied::Missing));
        };
        let (allowed, ready, problem): (bool, bool, String) = sqlx::query_as(
            "SELECT claude_plans, claude_ready, claude_problem FROM hosts WHERE id = $1",
        )
        .bind(host)
        .fetch_one(&mut *change)
        .await?;
        if !allowed {
            return Ok(Denied::unavailable(
                "Claude plans are turned off on this machine. An administrator can turn them on.",
            ));
        }
        if !self.hosts.is_online(host) {
            return Ok(Denied::unavailable("This machine is offline."));
        }
        if let Some(reason) = machine.why_no_agents() {
            return Ok(Err(Denied::Unavailable(reason)));
        }
        if !ready {
            return Ok(Denied::unavailable(if problem.is_empty() {
                "This machine is still downloading Claude Code. Try again in a few minutes."
            } else {
                "This machine can't download Claude Code. Ask an administrator to look at its host."
            }));
        }
        // Before it counts as one that runs.
        if let Some(agent) = needs_agent(&mut change, host, by.user_id).await? {
            let capacity = Capacity::measure(&mut change, &self.hosts, &[host]).await?;
            if let Some(reason) = capacity.agent_refusal(host, &agent) {
                return Ok(Err(Denied::Unavailable(reason)));
            }
        }
        let agent: Uuid = sqlx::query_scalar(
            "INSERT INTO agents (host_id, owner_id, backend, cpu_millis, memory_mb)
             VALUES ($1, $2, $3, $4, $5)
             ON CONFLICT (host_id, owner_id) DO UPDATE SET backend = agents.backend RETURNING id",
        )
        .bind(host)
        .bind(by.user_id)
        .bind(&machine.sandboxes.backend)
        .bind(AGENT.cpu_millis.cast_signed())
        .bind(AGENT.memory_mb.cast_signed())
        .fetch_one(&mut *change)
        .await?;
        let id: Uuid = sqlx::query_scalar(
            "INSERT INTO ai_connections (id, owner_id, name, provider, agent_id)
             VALUES ($1, $2, $3, 'claude-plan', $4)
             ON CONFLICT (agent_id) DO UPDATE SET name = excluded.name RETURNING id",
        )
        .bind(Uuid::new_v4())
        .bind(by.user_id)
        .bind(NAME)
        .bind(agent)
        .fetch_one(&mut *change)
        .await?;
        let started = sqlx::query(
            "INSERT INTO claude_plans (id, signing_in_until)
             VALUES ($1, now() + make_interval(mins => $2))
             ON CONFLICT (id) DO UPDATE SET signing_in_until = excluded.signing_in_until
                 WHERE NOT claude_plans.signing_out",
        )
        .bind(id)
        .bind(SIGN_IN_MINUTES)
        .execute(&mut *change)
        .await?;
        if started.rows_affected() == 0 {
            return Ok(Denied::unavailable(
                "Claude is still being signed out on this machine. Try again shortly.",
            ));
        }
        change.commit().await?;
        self.hosts.sync(host);
        self.agents.look(host).await?;
        Ok(Ok(id))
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
        sqlx::query("UPDATE claude_plans SET signing_out = true WHERE id = $1")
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

    /// Lets people use their own plans on a host, or ends all work there that does. Their
    /// logins stay, so that they can go on once it is allowed again.
    pub async fn allow(&self, by: &SignedIn, host: Uuid, allowed: bool) -> anyhow::Result<()> {
        // To keep them out of prompts that go back to their owners.
        let owners: Vec<(Uuid, Uuid)> = sqlx::query_as(
            "SELECT c.id, c.owner_id FROM ai_connections c JOIN agents a ON a.id = agent_id
             WHERE host_id = $1",
        )
        .bind(host)
        .fetch_all(&self.pool)
        .await?;
        let mut keys = HashMap::new();
        for (plan, owner) in owners {
            keys.insert(plan, self.agents.keys(owner).await?);
        }
        let mut change = self.pool.begin().await?;
        let Some(name) = lock_host(&mut change, host).await? else {
            return Ok(());
        };
        let changed =
            sqlx::query("UPDATE hosts SET claude_plans = $2 WHERE id = $1 AND claude_plans <> $2")
                .bind(host)
                .bind(allowed)
                .execute(&mut *change)
                .await?;
        if changed.rows_affected() == 0 {
            return Ok(());
        }
        let mut dropped = Vec::new();
        if !allowed {
            let plans: Vec<Uuid> = sqlx::query_scalar(
                "SELECT c.id FROM ai_connections c JOIN agents a ON a.id = agent_id
                 WHERE host_id = $1 ORDER BY c.id FOR UPDATE OF c",
            )
            .bind(host)
            .fetch_all(&mut *change)
            .await?;
            // All at once, or two changes could wait for each other.
            sqlx::query(
                "SELECT 1 FROM sessions WHERE ai_connection_id = ANY($1) ORDER BY id FOR UPDATE",
            )
            .bind(&plans)
            .execute(&mut *change)
            .await?;
            for plan in plans {
                // One from just now has no sessions yet.
                let keys = keys.remove(&plan).unwrap_or_default();
                dropped.extend(stop_using(&mut change, plan, PLANS_TURNED_OFF, &keys).await?);
            }
        }
        let action = if allowed {
            Action::ClaudePlansAllowed
        } else {
            Action::ClaudePlansStopped
        };
        let entry = Entry::new(action).by(&by.username).about(&name);
        entry.record(&mut *change).await?;
        change.commit().await?;
        for (session, dropped) in dropped {
            self.clones.stop(session);
            self.agents.live().tell(session, dropped);
        }
        self.hosts.sync(host);
        self.agents.look(host).await?;
        Ok(())
    }

    /// Saves what a host says about Claude Code.
    pub async fn report(&self, host: Uuid, told: &v1::ClaudeCode) -> sqlx::Result<()> {
        sqlx::query("UPDATE hosts SET claude_ready = $2, claude_problem = $3 WHERE id = $1")
            .bind(host)
            .bind(told.ready)
            .bind(shorten(&told.problem, LONGEST_PROBLEM))
            .execute(&self.pool)
            .await?;
        Ok(())
    }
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
        "UPDATE claude_plans SET signing_out = true WHERE id IN (
             SELECT p.id FROM claude_plans p JOIN ai_connections c ON c.id = p.id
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

/// Saves what an agent daemon says about its plan. It can only speak for its own. While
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
        "UPDATE claude_plans SET signed_in = coalesce($2, signed_in),
             -- Somebody may have signed in since there was none.
             login = CASE WHEN $6 IS NULL THEN nullif(login, false) ELSE $6 END,
             limited_until = $3, problem = $4,
             -- Kept to choose from while it is signed out.
             models = CASE WHEN $2 THEN $5 ELSE models END
         WHERE id = (SELECT id FROM ai_connections WHERE agent_id = $1)",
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

/// Whether an agent daemon may use its plan now. It keeps it a little longer if it has to
/// stop work with it first, because that then ends in order.
pub async fn is_wanted(pool: &PgPool, agent: Uuid, has: bool) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (
             SELECT 1 FROM usable_plans p
             WHERE agent_id = $1 AND (allowed AND NOT signing_out
                 OR $2 AND EXISTS (SELECT 1 FROM sessions
                     WHERE ai_connection_id = p.id AND stopping AND NOT lost)))",
    )
    .bind(agent)
    .bind(has)
    .fetch_one(pool)
    .await
}

/// The plan whose login an agent daemon has to delete now, after the work with it ended.
pub async fn to_sign_out(pool: &PgPool, agent: Uuid) -> sqlx::Result<Option<Uuid>> {
    sqlx::query_scalar(
        "SELECT id FROM usable_plans p WHERE agent_id = $1 AND signing_out AND NOT EXISTS (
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
             AND NOT EXISTS (SELECT 1 FROM sessions WHERE agent_id = $1)",
    )
    .bind(agent)
    .execute(&mut *change)
    .await?;
    change.commit().await
}

fn shorten(text: &str, longest: usize) -> String {
    text.chars()
        .filter(|c| !c.is_control())
        .take(longest)
        .collect()
}
