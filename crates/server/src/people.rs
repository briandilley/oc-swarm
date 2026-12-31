//! The people administrators invite, and the groups they belong to.

use sqlx::{PgConnection, PgPool};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{
    audit::{Action, Entry, listed, sentences},
    git,
    hosts::{Hosts, Saved, deleted_sandboxes},
    identity::{
        Identity, SignedIn, has_administrator, lock_administrators, new_link, stays_managed,
    },
    name::{Name, name_taken},
    stops::stop_without_access,
    token::Token,
};

const LINK_HOURS: u32 = 3 * 24;

#[derive(Clone)]
pub struct People {
    pool: PgPool,
    hosts: Hosts,
    identity: Identity,
}

#[derive(sqlx::FromRow, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Person {
    pub id: Uuid,
    pub username: String,
    pub administrator: bool,
    /// May add model servers without being an administrator.
    pub may_add_models: bool,
    pub may_have_bots: bool,
    /// Can sign in at the address that the server has now.
    pub active: bool,
    #[serde(with = "time::serde::rfc3339::option")]
    pub link_expires_at: Option<OffsetDateTime>,
}

#[derive(sqlx::FromRow, serde::Serialize, serde::Deserialize)]
pub struct Member {
    pub id: Uuid,
    pub username: String,
}

#[derive(sqlx::FromRow, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Group {
    pub id: Uuid,
    pub name: String,
    #[sqlx(json)]
    pub members: Vec<Member>,
}

pub enum Changed {
    Done,
    Missing,
    /// Nobody could manage the server afterward.
    LastAdministrator,
}

const PERSON: &str = "SELECT u.id, username, administrator, may_add_models, may_have_bots,
        u.id IN (SELECT id FROM able_to_sign_in) AS active,
        l.expires_at AS link_expires_at
    FROM users u LEFT JOIN setup_links l ON l.user_id = u.id AND l.expires_at > now()
    WHERE NOT bot";
const GROUP: &str = "SELECT g.id, g.name,
        coalesce(json_agg(json_build_object('id', u.id, 'username', u.username) ORDER BY u.username)
            FILTER (WHERE u.id IS NOT NULL), '[]') AS members
    FROM groups g LEFT JOIN group_members m ON m.group_id = g.id
        LEFT JOIN users u ON u.id = m.user_id";

impl People {
    pub fn new(pool: PgPool, hosts: Hosts, identity: Identity) -> Self {
        Self {
            pool,
            hosts,
            identity,
        }
    }

    pub async fn list(&self) -> sqlx::Result<Vec<Person>> {
        let query = format!("{PERSON} ORDER BY username");
        sqlx::query_as(sqlx::AssertSqlSafe(query))
            .fetch_all(&self.pool)
            .await
    }

    pub async fn get(&self, id: Uuid) -> sqlx::Result<Option<Person>> {
        let query = format!("{PERSON} AND u.id = $1");
        sqlx::query_as(sqlx::AssertSqlSafe(query))
            .bind(id)
            .fetch_optional(&self.pool)
            .await
    }

    /// Returns the new person's ID, or nothing if the username is taken. They
    /// can't sign in until they use a link.
    pub async fn add(&self, by: &SignedIn, username: &str) -> sqlx::Result<Option<Uuid>> {
        let mut change = self.pool.begin().await?;
        let id: Option<Uuid> = sqlx::query_scalar(
            "INSERT INTO users (username, administrator) VALUES ($1, false)
             ON CONFLICT DO NOTHING RETURNING id",
        )
        .bind(username)
        .fetch_optional(&mut *change)
        .await?;
        if id.is_some() {
            Entry::new(Action::PersonAdded)
                .by(&by.username)
                .about(username)
                .record(&mut *change)
                .await?;
        }
        change.commit().await?;
        Ok(id)
    }

    /// Creates a private link where the person chooses how to sign in, replacing any
    /// earlier link. What they use now works until they do.
    pub async fn create_link(&self, by: &SignedIn, id: Uuid) -> sqlx::Result<Option<Token>> {
        let mut change = self.pool.begin().await?;
        let Some((username, _)) = lock_person(&mut change, id).await? else {
            return Ok(None);
        };
        let link = new_link(&mut change, id, LINK_HOURS).await?;
        Entry::new(Action::LinkCreated)
            .by(&by.username)
            .about(&username)
            .record(&mut *change)
            .await?;
        change.commit().await?;
        Ok(Some(link))
    }

    pub async fn cancel_link(&self, by: &SignedIn, id: Uuid) -> sqlx::Result<()> {
        let mut change = self.pool.begin().await?;
        let username: Option<String> = sqlx::query_scalar(
            "DELETE FROM setup_links l USING users u WHERE u.id = $1 AND l.user_id = u.id
             RETURNING u.username",
        )
        .bind(id)
        .fetch_optional(&mut *change)
        .await?;
        if let Some(username) = username {
            Entry::new(Action::LinkCanceled)
                .by(&by.username)
                .about(&username)
                .record(&mut *change)
                .await?;
        }
        change.commit().await
    }

    pub async fn set_administrator(
        &self,
        by: &SignedIn,
        id: Uuid,
        administrator: bool,
    ) -> sqlx::Result<Changed> {
        let mut change = self.pool.begin().await?;
        lock_administrators(&mut change).await?;
        let Some((username, before)) = lock_person(&mut change, id).await? else {
            return Ok(Changed::Missing);
        };
        if before == administrator {
            return Ok(Changed::Done);
        }
        let managed = has_administrator(&mut change).await?;
        sqlx::query("UPDATE users SET administrator = $2 WHERE id = $1")
            .bind(id)
            .bind(administrator)
            .execute(&mut *change)
            .await?;
        if before && !stays_managed(&mut change, managed).await? {
            return Ok(Changed::LastAdministrator);
        }
        let action = if administrator {
            Action::AdministratorGiven
        } else {
            Action::AdministratorTaken
        };
        Entry::new(action)
            .by(&by.username)
            .about(&username)
            .record(&mut *change)
            .await?;
        change.commit().await?;
        Ok(Changed::Done)
    }

    /// Lets someone add model servers, or stops that. What they added before stays, and
    /// administrators manage it.
    pub async fn set_may_add_models(
        &self,
        by: &SignedIn,
        id: Uuid,
        may: bool,
    ) -> sqlx::Result<Changed> {
        let mut change = self.pool.begin().await?;
        let Some((username, _)) = lock_person(&mut change, id).await? else {
            return Ok(Changed::Missing);
        };
        let changed = sqlx::query(
            "UPDATE users SET may_add_models = $2 WHERE id = $1 AND may_add_models <> $2",
        )
        .bind(id)
        .bind(may)
        .execute(&mut *change)
        .await?;
        if changed.rows_affected() == 1 {
            let action = if may {
                Action::AddingModelsAllowed
            } else {
                Action::AddingModelsStopped
            };
            Entry::new(action)
                .by(&by.username)
                .about(&username)
                .record(&mut *change)
                .await?;
        }
        change.commit().await?;
        Ok(Changed::Done)
    }

    /// Lets someone have bots, or stops that. Their bots stay, and just can't work until they may again.
    pub async fn set_may_have_bots(
        &self,
        by: &SignedIn,
        id: Uuid,
        may: bool,
    ) -> sqlx::Result<Changed> {
        let mut change = self.pool.begin().await?;
        let Some((username, _)) = lock_person(&mut change, id).await? else {
            return Ok(Changed::Missing);
        };
        let changed = sqlx::query(
            "UPDATE users SET may_have_bots = $2 WHERE id = $1 AND may_have_bots <> $2",
        )
        .bind(id)
        .bind(may)
        .execute(&mut *change)
        .await?;
        if changed.rows_affected() == 0 {
            return Ok(Changed::Done);
        }
        let action = if may {
            Action::BotsAllowed
        } else {
            Action::BotsNotAllowed
        };
        Entry::new(action)
            .by(&by.username)
            .about(&username)
            .record(&mut *change)
            .await?;
        stop_without_access(&mut change).await?;
        change.commit().await?;
        self.hosts.sync_all();
        Ok(Changed::Done)
    }

    /// Removes a person along with their sign-ins, access and sandboxes.
    pub async fn remove(&self, by: &SignedIn, id: Uuid) -> sqlx::Result<Changed> {
        let mut change = self.pool.begin().await?;
        lock_administrators(&mut change).await?;
        let Some((username, administrator)) = lock_person(&mut change, id).await? else {
            return Ok(Changed::Missing);
        };
        let groups = names(
            &mut change,
            "SELECT name FROM groups JOIN group_members ON group_id = id
             WHERE user_id = $1 ORDER BY lower(name)",
            id,
        )
        .await?;
        let machines = names(
            &mut change,
            "SELECT name FROM machines JOIN runner_grants ON machine_id = id
             WHERE user_id = $1 ORDER BY lower(name)",
            id,
        )
        .await?;
        let model_servers = names(
            &mut change,
            "SELECT name FROM model_servers WHERE owner_id = $1 ORDER BY lower(name)",
            id,
        )
        .await?;
        let bots = names(
            &mut change,
            "SELECT name FROM bots WHERE owner_id = $1 ORDER BY lower(name)",
            id,
        )
        .await?;
        // All that changes below, in the same order as everywhere else. Otherwise this and someone who writes to
        // one of their agents could wait for each other.
        for query in [
            // As above, so that agents can go on until their host is locked.
            "SELECT 1 FROM users WHERE id IN (SELECT id FROM bots WHERE owner_id = $1)
             ORDER BY id FOR NO KEY UPDATE",
            // Someone may be removing one of their groups.
            "SELECT 1 FROM group_members WHERE user_id = $1 ORDER BY group_id FOR UPDATE",
            "WITH owners AS (SELECT $1 AS id UNION SELECT id FROM bots WHERE owner_id = $1)
             SELECT 1 FROM hosts WHERE id IN (
                 SELECT host_id FROM agents JOIN owners o ON o.id = owner_id
                 UNION SELECT host_id FROM sandboxes s JOIN machines m ON m.id = machine_id
                     JOIN owners o ON o.id = owner_id)
             ORDER BY id FOR SHARE",
            "SELECT 1 FROM sandboxes WHERE owner_id = $1
                 OR owner_id IN (SELECT id FROM bots WHERE owner_id = $1)
             ORDER BY id FOR NO KEY UPDATE",
            "SELECT 1 FROM sessions WHERE owner_id = $1
                 OR owner_id IN (SELECT id FROM bots WHERE owner_id = $1)
             ORDER BY id FOR UPDATE",
        ] {
            sqlx::query(query).bind(id).execute(&mut *change).await?;
        }
        // Not earlier, because this locks out everything that names a bot as its owner. Someone else may get this
        // username, and call a bot the same.
        sqlx::query(
            "UPDATE users u
             SET username = format('%s (bot without an owner, %s)', b.name, left(b.id::text, 8))
             FROM bots b WHERE b.id = u.id AND owner_id = $1",
        )
        .bind(id)
        .execute(&mut *change)
        .await?;
        let sandboxes = deleted_sandboxes(&mut change, id).await?;
        git::leave(&mut change, id, None).await?;
        let managed = has_administrator(&mut change).await?;
        sqlx::query("DELETE FROM users WHERE id = $1")
            .bind(id)
            .execute(&mut *change)
            .await?;
        if administrator && !stays_managed(&mut change, managed).await? {
            return Ok(Changed::LastAdministrator);
        }
        if !bots.is_empty() {
            stop_without_access(&mut change).await?;
        }
        let role = if administrator { "Administrator" } else { "" };
        Entry::new(Action::PersonRemoved)
            .by(&by.username)
            .about(&username)
            .detail(&sentences([
                role.into(),
                listed("Groups", &groups),
                listed("Machines", &machines),
                listed("Model servers, which stay", &model_servers),
                listed("Bots, which stay but can't work", &bots),
                sandboxes,
            ]))
            .record(&mut *change)
            .await?;
        change.commit().await?;
        self.identity.check_sign_ins();
        self.hosts.sync_all();
        Ok(Changed::Done)
    }

    pub async fn groups(&self) -> sqlx::Result<Vec<Group>> {
        let query = format!("{GROUP} GROUP BY g.id ORDER BY lower(g.name)");
        sqlx::query_as(sqlx::AssertSqlSafe(query))
            .fetch_all(&self.pool)
            .await
    }

    pub async fn group(&self, id: Uuid) -> sqlx::Result<Option<Group>> {
        let query = format!("{GROUP} WHERE g.id = $1 GROUP BY g.id");
        sqlx::query_as(sqlx::AssertSqlSafe(query))
            .bind(id)
            .fetch_optional(&self.pool)
            .await
    }

    pub async fn add_group(&self, by: &SignedIn, name: &Name) -> sqlx::Result<Option<Uuid>> {
        let mut change = self.pool.begin().await?;
        let id: Option<Uuid> = sqlx::query_scalar(
            "INSERT INTO groups (name) VALUES ($1) ON CONFLICT DO NOTHING RETURNING id",
        )
        .bind(name.as_str())
        .fetch_optional(&mut *change)
        .await?;
        if id.is_some() {
            Entry::new(Action::GroupAdded)
                .by(&by.username)
                .about(name.as_str())
                .record(&mut *change)
                .await?;
        }
        change.commit().await?;
        Ok(id)
    }

    pub async fn rename_group(&self, by: &SignedIn, id: Uuid, name: &Name) -> sqlx::Result<Saved> {
        let mut change = self.pool.begin().await?;
        let Some(old) = lock_group(&mut change, id).await? else {
            return Ok(Saved::Missing);
        };
        let renamed = sqlx::query("UPDATE groups SET name = $2 WHERE id = $1")
            .bind(id)
            .bind(name.as_str())
            .execute(&mut *change)
            .await;
        if name_taken(renamed)? {
            return Ok(Saved::NameTaken);
        }
        if old != name.as_str() {
            Entry::new(Action::GroupRenamed)
                .by(&by.username)
                .about(name.as_str())
                .detail(&format!("Was {old}"))
                .record(&mut *change)
                .await?;
        }
        change.commit().await?;
        Ok(Saved::Done)
    }

    pub async fn remove_group(&self, by: &SignedIn, id: Uuid) -> sqlx::Result<()> {
        let mut change = self.pool.begin().await?;
        let Some(name) = lock_group(&mut change, id).await? else {
            return Ok(());
        };
        let members = names(
            &mut change,
            "SELECT username FROM users JOIN group_members ON user_id = id
             WHERE group_id = $1 ORDER BY username",
            id,
        )
        .await?;
        let machines = names(
            &mut change,
            "SELECT name FROM machines JOIN runner_grants ON machine_id = id
             WHERE group_id = $1 ORDER BY lower(name)",
            id,
        )
        .await?;
        let models = names(
            &mut change,
            "SELECT name FROM shared_models JOIN model_grants ON model_id = id
             WHERE group_id = $1 ORDER BY lower(name)",
            id,
        )
        .await?;
        sqlx::query("DELETE FROM groups WHERE id = $1")
            .bind(id)
            .execute(&mut *change)
            .await?;
        Entry::new(Action::GroupRemoved)
            .by(&by.username)
            .about(&name)
            .detail(&sentences([
                listed("Members", &members),
                listed("Machines", &machines),
                listed("Models", &models),
            ]))
            .record(&mut *change)
            .await?;
        stop_without_access(&mut change).await?;
        change.commit().await?;
        self.hosts.sync_all();
        Ok(())
    }

    pub async fn set_member(
        &self,
        by: &SignedIn,
        group: Uuid,
        person: Uuid,
        member: bool,
    ) -> sqlx::Result<()> {
        let mut change = self.pool.begin().await?;
        let Some((username, _)) = lock_person(&mut change, person).await? else {
            return Ok(());
        };
        let Some(group_name) = lock_group(&mut change, group).await? else {
            return Ok(());
        };
        let query = if member {
            "INSERT INTO group_members VALUES ($1, $2) ON CONFLICT DO NOTHING"
        } else {
            "DELETE FROM group_members WHERE group_id = $1 AND user_id = $2"
        };
        let changed = sqlx::query(query)
            .bind(group)
            .bind(person)
            .execute(&mut *change)
            .await?;
        if changed.rows_affected() == 1 {
            let action = if member {
                Action::MemberAdded
            } else {
                Action::MemberRemoved
            };
            Entry::new(action)
                .by(&by.username)
                .about(&username)
                .detail(&format!("Group {group_name}"))
                .record(&mut *change)
                .await?;
        }
        stop_without_access(&mut change).await?;
        change.commit().await?;
        self.hosts.sync_all();
        Ok(())
    }
}

/// Comes first in a person's own changes, also in those that only add something of theirs.
/// Removing the person changes all of that too.
pub async fn lock_owner(change: &mut PgConnection, id: Uuid) -> sqlx::Result<()> {
    sqlx::query("SELECT 1 FROM users WHERE id = $1 FOR SHARE")
        .bind(id)
        .execute(change)
        .await?;
    Ok(())
}

async fn lock_person(change: &mut PgConnection, id: Uuid) -> sqlx::Result<Option<(String, bool)>> {
    sqlx::query_as(
        // Bots have pages of their own.
        "SELECT username, administrator FROM users WHERE id = $1 AND NOT bot FOR NO KEY UPDATE",
    )
    .bind(id)
    .fetch_optional(change)
    .await
}

async fn lock_group(change: &mut PgConnection, id: Uuid) -> sqlx::Result<Option<String>> {
    sqlx::query_scalar("SELECT name FROM groups WHERE id = $1 FOR UPDATE")
        .bind(id)
        .fetch_optional(change)
        .await
}

async fn names(
    change: &mut PgConnection,
    query: &'static str,
    id: Uuid,
) -> sqlx::Result<Vec<String>> {
    sqlx::query_scalar(query).bind(id).fetch_all(change).await
}
