//! Who may use which machine. Pages, the API and host connections all ask here.

use std::str::FromStr;

use sqlx::{PgConnection, PgExecutor, PgPool};
use uuid::Uuid;

use crate::{
    audit::{Action, Entry},
    hosts::{Hosts, MACHINE, Machine},
    identity::SignedIn,
};

#[derive(Clone)]
pub struct Access {
    pool: PgPool,
    hosts: Hosts,
}

/// Someone who can be given the Runner role.
#[derive(Clone, Copy, serde::Deserialize, serde::Serialize)]
#[serde(try_from = "String", into = "String")]
pub enum Holder {
    Person(Uuid),
    Group(Uuid),
}

impl From<Holder> for String {
    fn from(holder: Holder) -> Self {
        match holder {
            Holder::Person(id) => format!("person-{id}"),
            Holder::Group(id) => format!("group-{id}"),
        }
    }
}

impl Holder {
    fn ids(self) -> (Option<Uuid>, Option<Uuid>) {
        match self {
            Self::Person(id) => (Some(id), None),
            Self::Group(id) => (None, Some(id)),
        }
    }
}

impl TryFrom<String> for Holder {
    type Error = String;

    fn try_from(key: String) -> Result<Self, String> {
        let (kind, id) = key.split_once('-').ok_or("invalid holder")?;
        let id = Uuid::from_str(id).map_err(|error| error.to_string())?;
        match kind {
            "person" => Ok(Self::Person(id)),
            "group" => Ok(Self::Group(id)),
            _ => Err("invalid holder".into()),
        }
    }
}

#[derive(serde::Serialize)]
pub struct Grant {
    pub holder: Holder,
    pub name: String,
}

/// Names everyone with the Runner role on a machine, people first.
pub async fn holders(change: &mut PgConnection, machine: Uuid) -> sqlx::Result<Vec<String>> {
    sqlx::query_scalar(
        "SELECT coalesce(u.username, 'Group ' || g.name)
         FROM runner_grants r LEFT JOIN users u ON u.id = r.user_id
             LEFT JOIN groups g ON g.id = r.group_id
         WHERE machine_id = $1 ORDER BY r.group_id IS NOT NULL, 1",
    )
    .bind(machine)
    .fetch_all(change)
    .await
}

/// Stops the sandboxes of everyone who may no longer use the machine they are on, and the
/// agents that lost their machine or sandbox. Without this, an agent would go on asking its
/// AI service while its daemon runs for another session.
/// Call this with every change that takes access away, then [`Hosts::sync_all`].
/// It also runs before a host gets its list, in case two changes just missed each other.
pub async fn stop_without_access(change: &mut PgConnection) -> sqlx::Result<()> {
    let stopped: Vec<Uuid> = sqlx::query_scalar(
        "UPDATE sandboxes SET wanted = 'stopped', stopped_because = 'access',
             reported = NULL, problem = ''
         WHERE id IN (
             SELECT id FROM sandboxes s WHERE wanted = 'running' AND NOT EXISTS (
                 SELECT 1 FROM runners r
                 WHERE r.machine_id = s.machine_id AND r.user_id = s.owner_id)
             ORDER BY id FOR UPDATE)
         RETURNING id",
    )
    .fetch_all(&mut *change)
    .await?;
    sqlx::query(
        "UPDATE sessions s SET working = false, helping = false, stopping = true,
             stopped_because = CASE WHEN unfinished THEN coalesce(stopped_because, 'access')
                 ELSE stopped_because END
         FROM (
             SELECT id, id IN (SELECT id FROM working_sessions) AS unfinished
             FROM sessions one
             WHERE NOT stopping AND NOT lost AND agent_id IS NOT NULL
                 AND (sandbox_id = ANY($1) AND id IN (SELECT id FROM open_sessions)
                     OR id IN (SELECT id FROM working_sessions)
                         AND (NOT EXISTS (
                                 SELECT 1 FROM runners r
                                 WHERE r.machine_id = one.machine_id AND r.user_id = one.owner_id)
                             OR NOT EXISTS (
                                 SELECT 1 FROM sandboxes b
                                 WHERE b.id = one.sandbox_id AND wanted <> 'deleted')))
             ORDER BY id FOR UPDATE
         ) found
         WHERE found.id = s.id",
    )
    .bind(stopped)
    .execute(change)
    .await?;
    Ok(())
}

/// Finds a machine, if this person may use it. During a change, ask on its own
/// connection. Waiting for a second one could block everyone.
pub async fn usable_machine(
    change: impl PgExecutor<'_>,
    user: Uuid,
    id: Uuid,
) -> sqlx::Result<Option<Machine>> {
    let query =
        format!("{MACHINE} JOIN runners ON machine_id = m.id WHERE user_id = $1 AND m.id = $2");
    sqlx::query_as(sqlx::AssertSqlSafe(query))
        .bind(user)
        .bind(id)
        .fetch_optional(change)
        .await
}

impl Access {
    pub fn new(pool: PgPool, hosts: Hosts) -> Self {
        Self { pool, hosts }
    }

    /// The machines this person may use. They shouldn't learn of any others.
    pub async fn machines(&self, user: Uuid) -> sqlx::Result<Vec<Machine>> {
        let query = format!(
            "{MACHINE} JOIN runners ON machine_id = m.id WHERE user_id = $1 ORDER BY lower(m.name)"
        );
        sqlx::query_as(sqlx::AssertSqlSafe(query))
            .bind(user)
            .fetch_all(&self.pool)
            .await
    }

    /// Finds a machine, if this person may use it.
    pub async fn machine(&self, user: Uuid, id: Uuid) -> sqlx::Result<Option<Machine>> {
        usable_machine(&self.pool, user, id).await
    }

    /// Who has the Runner role on a machine, people first.
    pub async fn grants(&self, machine: Uuid) -> sqlx::Result<Vec<Grant>> {
        let rows: Vec<(Option<Uuid>, Option<Uuid>, String)> = sqlx::query_as(
            "SELECT r.user_id, r.group_id, coalesce(u.username, g.name)
             FROM runner_grants r LEFT JOIN users u ON u.id = r.user_id
                 LEFT JOIN groups g ON g.id = r.group_id
             WHERE machine_id = $1 ORDER BY r.group_id IS NOT NULL, 3",
        )
        .bind(machine)
        .fetch_all(&self.pool)
        .await?;
        let grants = rows.into_iter().filter_map(|(user, group, name)| {
            let holder = user.map(Holder::Person).or(group.map(Holder::Group))?;
            Some(Grant { holder, name })
        });
        Ok(grants.collect())
    }

    /// Gives or takes the Runner role on a machine.
    pub async fn set_grant(
        &self,
        by: &SignedIn,
        machine: Uuid,
        holder: Holder,
        granted: bool,
    ) -> sqlx::Result<()> {
        let (user, group) = holder.ids();
        let mut change = self.pool.begin().await?;
        // Holding these rows keeps them from being removed halfway through.
        let names: Option<(String, String)> = sqlx::query_as(
            "SELECT m.name, coalesce(
                 (SELECT username FROM users WHERE id = $2 FOR SHARE),
                 (SELECT 'Group ' || name FROM groups WHERE id = $3 FOR SHARE))
             FROM machines m WHERE id = $1
                 AND (EXISTS (SELECT 1 FROM users WHERE id = $2)
                     OR EXISTS (SELECT 1 FROM groups WHERE id = $3))
             FOR SHARE",
        )
        .bind(machine)
        .bind(user)
        .bind(group)
        .fetch_optional(&mut *change)
        .await?;
        let Some((machine_name, holder_name)) = names else {
            return Ok(());
        };
        let query = if granted {
            "INSERT INTO runner_grants VALUES ($1, $2, $3) ON CONFLICT DO NOTHING"
        } else {
            "DELETE FROM runner_grants WHERE machine_id = $1
                 AND user_id IS NOT DISTINCT FROM $2 AND group_id IS NOT DISTINCT FROM $3"
        };
        let changed = sqlx::query(query)
            .bind(machine)
            .bind(user)
            .bind(group)
            .execute(&mut *change)
            .await?;
        if changed.rows_affected() == 1 {
            let action = if granted {
                Action::RunnerGiven
            } else {
                Action::RunnerTaken
            };
            Entry::new(action)
                .by(&by.username)
                .about(&holder_name)
                .detail(&format!("Machine {machine_name}"))
                .record(&mut *change)
                .await?;
        }
        stop_without_access(&mut change).await?;
        change.commit().await?;
        self.hosts.sync_all();
        Ok(())
    }
}
