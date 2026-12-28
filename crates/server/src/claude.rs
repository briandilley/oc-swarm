//! People's own Claude plans. Each is a login of the unmodified Claude Code. See also
//! [`crate::plans`].

use serde::Serialize;
use sqlx::types::Json;
use swarm_protocol::v1;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{
    claude_sign_in::Daemon,
    identity::SignedIn,
    plans::{LONGEST_PROBLEM, PlanMachine, Plans, SIGN_IN_MINUTES, Usable, shorten},
    sandboxes::Denied,
};

/// What Claude Code connects to, for answers and for signing in.
pub const DESTINATIONS: [&str; 3] = ["api.anthropic.com", "platform.claude.com", "claude.ai"];

pub const NAME: &str = "Your Claude plan";
/// Including the time that the download of Claude Code may take before that.
const DOWNLOAD_MINUTES: i32 = 60;

const OFFLINE: &str =
    "This machine is offline. It goes on getting Claude Code ready once it is back.";

/// A person's plan, as they see it.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Plan {
    pub id: Uuid,
    /// The person's machines where it works.
    machines: Vec<PlanMachine>,
    signed_in: bool,
    /// Whether there is any login, also one that can't be used.
    login: bool,
    signing_out: bool,
    /// How much of Claude Code has arrived, in percent, while the person waits to sign in.
    preparing: Option<i32>,
    /// Whether Claude Code waits for them to sign in.
    can_sign_in: bool,
    /// Whether sessions can start with it.
    pub usable: bool,
    /// Why it can't be used right now, and what to do.
    problem: Option<String>,
    #[serde(with = "time::serde::rfc3339::option")]
    limited_until: Option<OffsetDateTime>,
}

impl Plan {
    /// Whether signing in is all that it lacks.
    pub const fn needs_sign_in(&self) -> bool {
        !self.signed_in && !self.signing_out
    }

    pub fn machine_ids(&self) -> Vec<Uuid> {
        self.machines.iter().map(|machine| machine.id).collect()
    }
}

#[derive(sqlx::FromRow)]
struct PlanRow {
    id: Uuid,
    host_id: Uuid,
    machines: Json<Vec<PlanMachine>>,
    #[sqlx(flatten)]
    usable: Usable,
    login: Option<bool>,
    signing_in: bool,
    /// Whether Claude Code is there and has answered.
    prepared: bool,
    percent: i32,
    claude_problem: String,
    agent_problem: String,
}

impl PlanRow {
    fn describe(self, online: bool) -> Plan {
        let Usable {
            signed_in,
            signing_out,
            ..
        } = self.usable;
        let can_sign_in = self.signing_in && self.prepared && online;
        let waits = self.signing_in && !can_sign_in && !signed_in;
        let obstacle = self.obstacle(waits, online);
        let preparing = (waits && obstacle.is_none()).then_some(self.percent);
        let problem = match preparing {
            Some(_) => None,
            None => obstacle.or_else(|| self.usable.problem()),
        };
        Plan {
            id: self.id,
            machines: self.machines.0,
            signed_in,
            login: self.login == Some(true),
            signing_out,
            preparing,
            can_sign_in,
            usable: self.usable.refusal().is_none(),
            problem,
            limited_until: self.usable.limited_until,
        }
    }

    /// Why the person can't even sign in, and what to do.
    fn obstacle(&self, waits: bool, online: bool) -> Option<String> {
        let plan = &self.usable;
        if plan.signed_in || plan.signing_out {
            None
        } else if !self.claude_problem.is_empty() {
            Some(format!(
                "This machine couldn't download Claude Code. Try again. If that doesn't help, ask \
                 an administrator to look at its host, which says: {}",
                self.claude_problem
            ))
        } else if !waits {
            None
        } else if !online {
            Some(OFFLINE.into())
        } else if !self.agent_problem.is_empty() {
            Some(self.agent_problem.clone())
        } else {
            // It can't tell yet whether there is a login.
            let broken = self.login.is_none() && !plan.plan_problem.is_empty();
            broken.then(|| plan.plan_problem.clone())
        }
    }
}

impl Plans {
    /// The person's own.
    pub async fn claude(&self, of: &SignedIn) -> sqlx::Result<Vec<Plan>> {
        let rows: Vec<PlanRow> = sqlx::query_as(
            "SELECT p.*, coalesce((
                 SELECT jsonb_agg(jsonb_build_object('id', m.id, 'name', m.name)
                     ORDER BY lower(m.name))
                 FROM machines m JOIN runners r ON r.machine_id = m.id
                 WHERE m.host_id = p.host_id AND r.user_id = p.owner_id), '[]') AS machines
             FROM usable_plans p WHERE owner_id = $1 AND provider = 'claude-plan'
             ORDER BY created_at",
        )
        .bind(of.user_id)
        .fetch_all(&self.pool)
        .await?;
        let describe = |row: PlanRow| {
            let online = self.hosts.is_online(row.host_id);
            row.describe(online)
        };
        Ok(rows.into_iter().map(describe).collect())
    }

    /// Gets the person's agent daemon on a machine's host ready for them to sign in, and
    /// keeps it running for a while. The host downloads Claude Code if it doesn't have it yet.
    /// Doing this again tries again, or gives them more time. Returns the ID of the plan.
    ///
    /// Signing in itself is for [`crate::claude_sign_in`]. The daemon notices when that is
    /// done, and [`crate::plans::heard`] then learns of it.
    pub async fn start_claude(
        &self,
        by: &SignedIn,
        machine: Uuid,
    ) -> sqlx::Result<Result<Uuid, Denied>> {
        let mut change = self.pool.begin().await?;
        let (host, agent) = match self.prepare(&mut change, by, machine).await? {
            Ok(ready) => ready,
            Err(denied) => return Ok(Err(denied)),
        };
        // Before it downloads Claude Code for nothing.
        if let Some(reason) = self.hosts.refuses_sign_ins(host) {
            return Ok(Err(Denied::Unavailable(reason)));
        }
        let id: Uuid = sqlx::query_scalar(
            "INSERT INTO ai_connections (id, owner_id, name, provider, agent_id)
             VALUES ($1, $2, $3, 'claude-plan', $4)
             ON CONFLICT (agent_id) WHERE provider = 'claude-plan'
                 DO UPDATE SET name = excluded.name RETURNING id",
        )
        .bind(Uuid::new_v4())
        .bind(by.user_id)
        .bind(NAME)
        .bind(agent)
        .fetch_one(&mut *change)
        .await?;
        // What went wrong before doesn't count for this try.
        let ready: bool = sqlx::query_scalar(
            "UPDATE hosts SET claude_problem = '' WHERE id = $1 RETURNING claude_ready",
        )
        .bind(host)
        .fetch_one(&mut *change)
        .await?;
        let started = sqlx::query(
            "INSERT INTO plans (id, signing_in_until)
             VALUES ($1, now() + make_interval(mins => $2))
             ON CONFLICT (id) DO UPDATE SET signing_in_until = excluded.signing_in_until
                 WHERE NOT plans.signing_out",
        )
        .bind(id)
        .bind(if ready {
            SIGN_IN_MINUTES
        } else {
            DOWNLOAD_MINUTES
        })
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

    /// The daemon where the person may sign in to one of their own plans right now.
    pub async fn signing_in(
        &self,
        by: &SignedIn,
        id: Uuid,
    ) -> sqlx::Result<Result<Daemon, Denied>> {
        #[derive(sqlx::FromRow)]
        struct Row {
            #[sqlx(flatten)]
            daemon: Daemon,
            signing_out: bool,
            signing_in: bool,
            has_access: bool,
        }
        let row: Option<Row> = sqlx::query_as(
            "SELECT host_id, agent_id, owner_id, signing_out, signing_in, EXISTS (
                 SELECT 1 FROM machines m JOIN runners r ON r.machine_id = m.id
                 WHERE m.host_id = p.host_id AND r.user_id = p.owner_id) AS has_access
             FROM usable_plans p
             WHERE id = $1 AND owner_id = $2 AND provider = 'claude-plan'",
        )
        .bind(id)
        .bind(by.user_id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(match row {
            None => Err(Denied::Missing),
            Some(row) if !row.has_access => {
                Denied::unavailable("You can't use this machine any more.")
            }
            Some(row) if row.signing_out => {
                Denied::unavailable("Claude is being signed out on this machine.")
            }
            Some(row) if !row.signing_in => {
                Denied::unavailable("This sign-in is over. Start again.")
            }
            Some(row) => Ok(row.daemon),
        })
    }

    /// Gives someone who signs in right now their full time again.
    pub async fn extend_sign_in(&self, id: Uuid) -> sqlx::Result<()> {
        sqlx::query(
            "UPDATE plans SET signing_in_until =
                 greatest(signing_in_until, now() + make_interval(mins => $2))
             WHERE id = $1 AND NOT signing_out AND signing_in_until > now()",
        )
        .bind(id)
        .bind(SIGN_IN_MINUTES)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Lets nobody go on signing in to one of the person's own plans that has a login from
    /// before, which stays. Returns its daemon, or nothing without such a login.
    pub async fn keep_old_login(&self, by: &SignedIn, id: Uuid) -> sqlx::Result<Option<Daemon>> {
        let daemon: Option<Daemon> = sqlx::query_as(
            "UPDATE plans p SET signing_in_until = NULL
             FROM ai_connections c JOIN agents a ON a.id = agent_id
             WHERE p.id = $1 AND c.id = p.id AND c.owner_id = $2 AND login
                 AND c.provider = 'claude-plan'
             RETURNING host_id, agent_id, c.owner_id",
        )
        .bind(id)
        .bind(by.user_id)
        .fetch_optional(&self.pool)
        .await?;
        if let Some(daemon) = &daemon {
            self.hosts.sync(daemon.host_id);
        }
        Ok(daemon)
    }

    /// Where a person has a Claude plan, or is signing in to one.
    pub async fn claude_daemons_of(&self, owner: Uuid) -> sqlx::Result<Vec<Daemon>> {
        sqlx::query_as(
            "SELECT host_id, agent_id, owner_id FROM usable_plans
             WHERE owner_id = $1 AND provider = 'claude-plan'",
        )
        .bind(owner)
        .fetch_all(&self.pool)
        .await
    }

    /// Saves what a host says about Claude Code.
    pub async fn report_claude(&self, host: Uuid, told: &v1::ClaudeCode) -> sqlx::Result<()> {
        let failed = !told.problem.is_empty();
        let mut change = self.pool.begin().await?;
        sqlx::query(
            "UPDATE hosts SET claude_ready = $2, claude_percent = $3, claude_problem = $4
             WHERE id = $1",
        )
        .bind(host)
        .bind(told.ready)
        .bind(told.percent.min(100).cast_signed())
        .bind(shorten(&told.problem, LONGEST_PROBLEM))
        .execute(&mut *change)
        .await?;
        if told.ready || failed {
            // People get their time once they can sign in. After a problem they try again
            // themselves, so that the host doesn't go on downloading for nobody.
            sqlx::query(
                "UPDATE plans
                 SET signing_in_until = CASE WHEN $2 THEN now() + make_interval(mins => $3) END
                 WHERE id IN (
                     SELECT p.id FROM plans p JOIN ai_connections c ON c.id = p.id
                         JOIN agents a ON a.id = agent_id
                     WHERE host_id = $1 AND provider = 'claude-plan' AND signing_in_until > now()
                     ORDER BY p.id FOR UPDATE OF p)",
            )
            .bind(host)
            .bind(told.ready)
            .bind(SIGN_IN_MINUTES)
            .execute(&mut *change)
            .await?;
        }
        change.commit().await?;
        if failed {
            self.hosts.sync(host);
        }
        Ok(())
    }
}
