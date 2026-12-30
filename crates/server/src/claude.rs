//! People's own Claude plans. Each is a login of the unmodified Claude Code. See also
//! [`crate::plans`].

use serde::Serialize;
use sqlx::{PgConnection, types::Json};
use swarm_protocol::v1;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{
    claude_sign_in::Daemon,
    identity::SignedIn,
    name::{Name, name_taken},
    plans::{
        CLAUDE, LONGEST_PROBLEM, OnComputer, PlanMachine, Plans, SIGN_IN_MINUTES, Usable, lock_own,
        shorten,
    },
    sandboxes::Denied,
};

/// What Claude Code connects to, for answers and for signing in.
pub const DESTINATIONS: [&str; 3] = ["api.anthropic.com", "platform.claude.com", "claude.ai"];

/// What a plan is called unless its owner says something else.
pub const NAME: &str = "Your Claude plan";
/// Including the time that the download of Claude Code may take before that.
const DOWNLOAD_MINUTES: i32 = 60;

const OFFLINE: &str =
    "This machine is offline. It goes on getting Claude Code ready once it is back.";
const LEAVING: &str = "Claude is still being signed out on this machine. Try again shortly.";
const TOO_OLD_FOR_ANOTHER: &str =
    "This host is too old for a second Claude plan. Ask an administrator to update it.";
const TOO_OLD_FOR_THIS: &str =
    "This host is too old for this Claude plan. Ask an administrator to update it.";

/// A person's plan on one computer, as they see it.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Plan {
    /// The same for each computer where they have a login of it.
    id: Uuid,
    /// The person chose it, to tell their plans apart.
    name: String,
    /// The person's machines where it works.
    machines: Vec<PlanMachine>,
    signed_in: bool,
    /// Whether there is any login, also one that can't be used.
    login: bool,
    signing_out: bool,
    /// Whether the time for signing in still runs, also while something is in the way.
    signing_in: bool,
    /// How much of Claude Code has arrived, in percent, while the person waits to sign in.
    preparing: Option<i32>,
    /// Whether Claude Code waits for them to sign in.
    can_sign_in: bool,
    /// Whether sessions can start with it.
    usable: bool,
    /// Whether the person still has to say that it is the same account as on their other computers.
    unsure: bool,
    /// Why it can't be used right now, and what to do.
    problem: Option<String>,
    #[serde(with = "time::serde::rfc3339::option")]
    limited_until: Option<OffsetDateTime>,
}

impl OnComputer for Plan {
    fn plan(&self) -> Uuid {
        self.id
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn is_usable(&self) -> bool {
        self.usable
    }

    fn needs_sign_in(&self) -> bool {
        !self.signed_in && !self.signing_out
    }

    fn machines(&self) -> &[PlanMachine] {
        &self.machines
    }

    fn add_machines(&mut self, more: &[PlanMachine]) {
        self.machines.extend_from_slice(more);
    }
}

/// Where someone signs in right now.
pub struct SigningIn {
    pub daemon: Daemon,
    /// Whether the daemon has a folder for this login, with its ID.
    pub own_folder: bool,
}

#[derive(sqlx::FromRow)]
struct PlanRow {
    #[sqlx(rename = "plan_id")]
    id: Uuid,
    #[sqlx(rename = "plan_name")]
    name: String,
    host_id: Uuid,
    machines: Json<Vec<PlanMachine>>,
    #[sqlx(flatten)]
    usable: Usable,
    login: Option<bool>,
    signing_in: bool,
    unsure: bool,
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
            name: self.name,
            machines: self.machines.0,
            signed_in,
            login: self.login == Some(true),
            signing_out,
            signing_in: self.signing_in && !signed_in,
            preparing,
            can_sign_in,
            usable: self.usable.refusal().is_none(),
            unsure: self.unsure,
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
    /// The person's own, with an entry for each computer where they have a login.
    pub async fn claude(&self, of: &SignedIn) -> sqlx::Result<Vec<Plan>> {
        let rows: Vec<PlanRow> = sqlx::query_as(
            "SELECT p.*, coalesce((
                 SELECT jsonb_agg(jsonb_build_object('id', m.id, 'name', m.name)
                     ORDER BY lower(m.name))
                 FROM machines m JOIN runners r ON r.machine_id = m.id
                 WHERE m.host_id = p.host_id AND r.user_id = p.owner_id), '[]') AS machines
             FROM usable_plans p WHERE owner_id = $1 AND provider = 'claude-plan'
             ORDER BY lower(plan_name), login_id",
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

    /// Adds another plan on a machine's host, and gets the person's agent daemon there ready for
    /// them to sign in. The host downloads Claude Code if it doesn't have it yet. Returns the ID of
    /// the plan, or nothing if they already use the name.
    ///
    /// Signing in itself is for [`crate::claude_sign_in`]. The daemon notices when that is
    /// done, and [`crate::plans::heard`] then learns of it.
    pub async fn add_claude(
        &self,
        by: &SignedIn,
        machine: Uuid,
        name: &Name,
    ) -> sqlx::Result<Result<Option<Uuid>, Denied>> {
        let mut change = self.pool.begin().await?;
        let (host, agent) = match self.prepare_claude(&mut change, by, machine).await? {
            Ok(ready) => ready,
            Err(denied) => return Ok(Err(denied)),
        };
        let id = Uuid::new_v4();
        let added = sqlx::query(
            "INSERT INTO ai_connections (id, owner_id, name, provider)
             VALUES ($1, $2, $3, 'claude-plan')",
        )
        .bind(id)
        .bind(by.user_id)
        .bind(name.as_str())
        .execute(&mut *change)
        .await;
        if name_taken(added)? {
            return Ok(Ok(None));
        }
        let login = match self
            .add_claude_login(&mut change, by, id, (host, agent))
            .await?
        {
            Ok(login) => login,
            Err(denied) => return Ok(Err(denied)),
        };
        let_sign_in(&mut change, login, host).await?;
        change.commit().await?;
        self.hosts.sync(host);
        self.agents.look(host).await?;
        Ok(Ok(Some(id)))
    }

    /// Adds a login of a plan on a host where it has none.
    async fn add_claude_login(
        &self,
        change: &mut PgConnection,
        by: &SignedIn,
        plan: Uuid,
        (host, agent): (Uuid, Uuid),
    ) -> sqlx::Result<Result<Uuid, Denied>> {
        let too_old = self
            .hosts
            .is_too_old_for_claude_plans(&mut *change, host, by.user_id);
        let own_folder = !too_old.await?;
        if !own_folder {
            let leaving: Option<bool> = sqlx::query_scalar(
                "SELECT signing_out FROM usable_plans
                 WHERE agent_id = $1 AND provider = 'claude-plan' AND NOT own_folder",
            )
            .bind(agent)
            .fetch_optional(&mut *change)
            .await?;
            if let Some(leaving) = leaving {
                return Ok(Denied::unavailable(match leaving {
                    true => LEAVING,
                    false => TOO_OLD_FOR_ANOTHER,
                }));
            }
        }
        let login = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO plan_logins (id, plan_id, agent_id, own_folder) VALUES ($1, $2, $3, $4)",
        )
        .bind(login)
        .bind(plan)
        .bind(agent)
        .bind(own_folder)
        .execute(change)
        .await?;
        Ok(Ok(login))
    }

    /// Gets ready for signing in to one of the person's own plans, tries again after a problem, or
    /// gives them more time. They choose one of their machines. If the plan has no login on its
    /// host yet, it gets another one there.
    pub async fn start_claude(
        &self,
        by: &SignedIn,
        id: Uuid,
        machine: Uuid,
    ) -> sqlx::Result<Result<(), Denied>> {
        let mut change = self.pool.begin().await?;
        let (host, agent) = match self.prepare_claude(&mut change, by, machine).await? {
            Ok(ready) => ready,
            Err(denied) => return Ok(Err(denied)),
        };
        if !lock_own(&mut change, by, CLAUDE, id).await? {
            return Ok(Err(Denied::Missing));
        }
        let found: Option<(Uuid, bool, bool)> = sqlx::query_as(
            "SELECT id, signing_out, own_folder FROM plan_logins
             WHERE plan_id = $1 AND agent_id = $2 FOR UPDATE",
        )
        .bind(id)
        .bind(agent)
        .fetch_optional(&mut *change)
        .await?;
        let too_old = matches!(found, Some((.., true)))
            && self
                .hosts
                .is_too_old_for_claude_plans(&mut *change, host, by.user_id)
                .await?;
        let login = match found {
            None => match self
                .add_claude_login(&mut change, by, id, (host, agent))
                .await?
            {
                Ok(login) => login,
                Err(denied) => return Ok(Err(denied)),
            },
            Some((_, true, _)) => return Ok(Denied::unavailable(LEAVING)),
            Some(_) if too_old => return Ok(Denied::unavailable(TOO_OLD_FOR_THIS)),
            Some((login, ..)) => login,
        };
        let_sign_in(&mut change, login, host).await?;
        change.commit().await?;
        self.hosts.sync(host);
        self.agents.look(host).await?;
        Ok(Ok(()))
    }

    /// As for any plan, but not where nobody can sign in to Claude, before that host downloads
    /// Claude Code for nothing.
    async fn prepare_claude(
        &self,
        change: &mut PgConnection,
        by: &SignedIn,
        machine: Uuid,
    ) -> sqlx::Result<Result<(Uuid, Uuid), Denied>> {
        let ready = self.prepare(change, by, machine).await?;
        Ok(
            ready.and_then(|(host, agent)| match self.hosts.refuses_sign_ins(host) {
                Some(reason) => Err(Denied::Unavailable(reason)),
                None => Ok((host, agent)),
            }),
        )
    }

    /// The daemon where the person may make one of their own logins right now.
    pub async fn signing_in(
        &self,
        by: &SignedIn,
        login: Uuid,
    ) -> sqlx::Result<Result<SigningIn, Denied>> {
        #[derive(sqlx::FromRow)]
        struct Row {
            #[sqlx(flatten)]
            daemon: Daemon,
            own_folder: bool,
            signing_out: bool,
            signing_in: bool,
            has_access: bool,
        }
        let row: Option<Row> = sqlx::query_as(
            "SELECT host_id, agent_id, owner_id, own_folder, signing_out, signing_in, EXISTS (
                 SELECT 1 FROM machines m JOIN runners r ON r.machine_id = m.id
                 WHERE m.host_id = p.host_id AND r.user_id = p.owner_id) AS has_access
             FROM usable_plans p
             WHERE login_id = $1 AND owner_id = $2 AND provider = 'claude-plan'",
        )
        .bind(login)
        .bind(by.user_id)
        .fetch_optional(&self.pool)
        .await?;
        let too_old = match &row {
            Some(row) => {
                let host = row.daemon.host_id;
                let hosts = &self.hosts;
                hosts
                    .is_too_old_for_claude_plans(&self.pool, host, by.user_id)
                    .await?
            }
            None => false,
        };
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
            // It would sign in over the login of another one.
            Some(row) if row.own_folder && too_old => Denied::unavailable(TOO_OLD_FOR_THIS),
            Some(row) => Ok(SigningIn {
                daemon: row.daemon,
                own_folder: row.own_folder,
            }),
        })
    }

    /// Gives someone who signs in right now their full time again.
    pub async fn extend_sign_in(&self, login: Uuid) -> sqlx::Result<()> {
        sqlx::query(
            "UPDATE plan_logins SET signing_in_until =
                 greatest(signing_in_until, now() + make_interval(mins => $2))
             WHERE id = $1 AND NOT signing_out AND signing_in_until > now()",
        )
        .bind(login)
        .bind(SIGN_IN_MINUTES)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Lets nobody go on replacing one of the person's own logins if it was there before, and
    /// then it stays. Returns its daemon, or nothing without such a login.
    pub async fn keep_old_login(&self, by: &SignedIn, login: Uuid) -> sqlx::Result<Option<Daemon>> {
        let daemon: Option<Daemon> = sqlx::query_as(
            "UPDATE plan_logins l SET signing_in_until = NULL, new_sign_in = false
             FROM ai_connections c, agents a
             WHERE l.id = $1 AND c.id = plan_id AND a.id = agent_id AND c.owner_id = $2 AND login
                 AND c.provider = 'claude-plan'
             RETURNING host_id, agent_id, c.owner_id",
        )
        .bind(login)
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
            "SELECT DISTINCT host_id, agent_id, owner_id FROM usable_plans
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
                "UPDATE plan_logins
                 SET signing_in_until = CASE WHEN $2 THEN now() + make_interval(mins => $3) END
                 WHERE id IN (
                     SELECT l.id FROM plan_logins l JOIN ai_connections c ON c.id = plan_id
                         JOIN agents a ON a.id = agent_id
                     WHERE host_id = $1 AND provider = 'claude-plan' AND signing_in_until > now()
                     ORDER BY l.id FOR UPDATE OF l)",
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

/// Gives someone time to sign in, also for what comes first. What went wrong before doesn't
/// count for this try.
async fn let_sign_in(change: &mut PgConnection, login: Uuid, host: Uuid) -> sqlx::Result<()> {
    let ready: bool = sqlx::query_scalar(
        "UPDATE hosts SET claude_problem = '' WHERE id = $1 RETURNING claude_ready",
    )
    .bind(host)
    .fetch_one(&mut *change)
    .await?;
    sqlx::query(
        "UPDATE plan_logins SET signing_in_until = now() + make_interval(mins => $2),
             new_sign_in = new_sign_in OR NOT signed_in
         WHERE id = $1",
    )
    .bind(login)
    .bind(if ready {
        SIGN_IN_MINUTES
    } else {
        DOWNLOAD_MINUTES
    })
    .execute(change)
    .await?;
    Ok(())
}
