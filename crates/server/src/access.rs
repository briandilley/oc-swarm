//! Who may use which machine. Pages, the API and host connections all ask here.

use std::str::FromStr;

use sqlx::{PgConnection, PgExecutor, PgPool};
use uuid::Uuid;

use crate::{
    audit::{Action, Entry},
    hosts::{Hosts, MACHINE, Machine},
    identity::SignedIn,
    stops::stop_without_access,
};

#[derive(Clone)]
pub struct Access {
    pub(crate) pool: PgPool,
    hosts: Hosts,
}

/// Holds on to a person's access to the machine of a sandbox, so that nobody takes it away before `change` is done.
/// Returns false if they have none. Needs [`crate::people::lock_owner`] first.
///
/// For what has to end together with that access. Whoever takes it away deletes one of these rows before they look
/// for what ends, so they either wait and find it, or this waits and finds no access. The rows are in the order in
/// which removing a machine or a group deletes them, so that none wait for each other.
pub async fn hold_access(
    change: &mut PgConnection,
    user: Uuid,
    sandbox: Uuid,
) -> sqlx::Result<bool> {
    let machine: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM machines
         WHERE id = (SELECT machine_id FROM sandboxes WHERE id = $1) FOR KEY SHARE",
    )
    .bind(sandbox)
    .fetch_optional(&mut *change)
    .await?;
    sqlx::query("SELECT 1 FROM group_members WHERE user_id = $1 ORDER BY group_id FOR SHARE")
        .bind(user)
        .execute(&mut *change)
        .await?;
    let grants = sqlx::query(
        "SELECT 1 FROM runner_grants WHERE machine_id = $1 AND (user_id = $2
             OR group_id IN (SELECT group_id FROM group_members WHERE user_id = $2))
         FOR SHARE",
    )
    .bind(machine)
    .bind(user)
    .execute(change)
    .await?;
    Ok(grants.rows_affected() > 0)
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
    pub fn ids(self) -> (Option<Uuid>, Option<Uuid>) {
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

#[derive(sqlx::FromRow, serde::Serialize)]
pub struct PersonOn {
    pub id: Uuid,
    username: String,
    /// They may have lost it, and still have sandboxes there.
    access: bool,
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

    /// Everyone who can use a machine, has sandboxes there or isn't treated like the others.
    pub async fn people_on(&self, machine: Uuid) -> sqlx::Result<Vec<PersonOn>> {
        sqlx::query_as(
            "SELECT id, username, id IN (SELECT user_id FROM runners WHERE machine_id = $1) AS access
             FROM users WHERE id IN (
                 SELECT user_id FROM runners WHERE machine_id = $1
                 UNION SELECT user_id FROM machine_exceptions WHERE machine_id = $1
                 UNION SELECT coalesce(b.owner_id, s.owner_id)
                     FROM sandboxes s LEFT JOIN bots b ON b.id = s.owner_id
                     WHERE s.machine_id = $1 AND wanted <> 'deleted')
                 -- What these have counts for their owners.
                 AND NOT bot
             ORDER BY lower(username)",
        )
        .bind(machine)
        .fetch_all(&self.pool)
        .await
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
                 (SELECT username FROM users WHERE id = $2 AND NOT bot FOR SHARE),
                 (SELECT 'Group ' || name FROM groups WHERE id = $3 FOR SHARE))
             FROM machines m WHERE id = $1
                 -- A bot can use what its owner can, but not everywhere.
                 AND (EXISTS (SELECT 1 FROM users WHERE id = $2 AND NOT bot)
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
