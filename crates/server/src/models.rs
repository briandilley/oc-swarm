//! Self-hosted model servers, the models that people share from them, and who may use those.

use std::sync::Arc;

use sqlx::{PgConnection, PgPool};
use time::OffsetDateTime;
use url::Url;
use uuid::Uuid;

use crate::{
    access::Holder,
    audit::{Action, Entry, listed},
    hosts::{Hosts, Saved},
    identity::SignedIn,
    model_server::{At, Listing, ModelServers, Protocol},
    model_use::Room,
    name::{Name, name_taken},
    people::lock_owner,
    turns::Turns,
    vault::{Secret, Vault},
};

#[derive(Clone)]
pub struct Models {
    pub pool: PgPool,
    vault: Arc<Vault>,
    /// Hears of changes, for answers that have to end then.
    pub hosts: Hosts,
    pub servers: Arc<ModelServers>,
    pub turns: Turns,
    pub room: Room,
}

/// As whoever manages it sees it.
#[derive(sqlx::FromRow, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelServer {
    pub id: Uuid,
    name: String,
    address: String,
    has_key: bool,
    /// Nobody if they were removed. Administrators manage it either way.
    owner: Option<String>,
    most_requests: i32,
    #[serde(with = "time::serde::rfc3339")]
    created_at: OffsetDateTime,
    #[sqlx(json)]
    models: Vec<SharedModel>,
}

/// In the form in which the database makes it.
#[derive(serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct SharedModel {
    id: Uuid,
    model: String,
    name: String,
    protocol: Protocol,
    context: i32,
    longest_answer: i32,
    tools: bool,
    pictures: bool,
    published: bool,
    most_requests: Option<i32>,
    access: Vec<ModelGrant>,
}

#[derive(serde::Deserialize, serde::Serialize)]
pub struct ModelGrant {
    holder: Audience,
    name: String,
}

/// Whom a model can be shared with.
#[derive(Clone, Copy, serde::Deserialize, serde::Serialize)]
#[serde(try_from = "String", into = "String")]
pub enum Audience {
    Everyone,
    Only(Holder),
}

impl From<Audience> for String {
    fn from(audience: Audience) -> Self {
        match audience {
            Audience::Everyone => "everyone".into(),
            Audience::Only(holder) => holder.into(),
        }
    }
}

impl TryFrom<String> for Audience {
    type Error = String;

    fn try_from(key: String) -> Result<Self, String> {
        if key == "everyone" {
            return Ok(Self::Everyone);
        }
        Holder::try_from(key).map(Self::Only)
    }
}

impl Audience {
    fn ids(self) -> (Option<Uuid>, Option<Uuid>) {
        match self {
            Self::Everyone => (None, None),
            Self::Only(holder) => holder.ids(),
        }
    }
}

/// As people see it who may use it. Has nothing of its server.
#[derive(sqlx::FromRow, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UsableModel {
    id: Uuid,
    pub name: String,
    #[sqlx(try_from = "String")]
    pub protocol: Protocol,
    pub context: i32,
    longest_answer: i32,
    tools: bool,
    pictures: bool,
}

pub struct ServerSettings {
    pub name: Name,
    pub address: Url,
    pub key: NewKey,
    pub most_requests: i32,
}

pub enum NewKey {
    /// The saved one, which only works for the same address.
    Keep,
    None,
    Set(Secret),
}

pub struct ModelSettings {
    /// What its server calls it. Stays the same.
    pub model: String,
    pub name: Name,
    pub protocol: Protocol,
    pub context: i32,
    pub longest_answer: i32,
    pub tools: bool,
    pub pictures: bool,
    pub most_requests: Option<i32>,
}

pub enum AddedModel {
    Done(Uuid),
    /// Somebody else removed the server.
    Missing,
    NameTaken,
    /// It is in the list already.
    Known,
}

const KEY_AGAIN: &str = "Enter the key again, or say that it needs none, because the address is \
    another one now.";
/// Administrators manage all, and others what they added. `$1` and `$2` say who asks.
const MANAGES: &str = "($1 OR s.owner_id = $2)";

impl Models {
    pub fn new(pool: PgPool, vault: Arc<Vault>, hosts: Hosts) -> anyhow::Result<Self> {
        Ok(Self {
            servers: Arc::new(ModelServers::new(pool.clone())?),
            pool,
            vault,
            hosts,
            turns: Turns::default(),
            room: Room::default(),
        })
    }

    /// The model servers that this person manages, or only one of them.
    pub async fn servers(
        &self,
        by: &SignedIn,
        only: Option<Uuid>,
    ) -> sqlx::Result<Vec<ModelServer>> {
        let query = format!(
            "SELECT s.id, s.name, address, api_key IS NOT NULL AS has_key, u.username AS owner,
                 s.most_requests, s.created_at,
                 coalesce((SELECT json_agg(json_build_object(
                     'id', m.id, 'model', model, 'name', m.name, 'protocol', protocol,
                     'context', context, 'longestAnswer', longest_answer, 'tools', tools,
                     'pictures', pictures, 'published', published,
                     'mostRequests', m.most_requests,
                     'access', coalesce((SELECT json_agg(json_build_object(
                         'holder', coalesce('person-' || g.user_id, 'group-' || g.group_id,
                             'everyone'),
                         'name', coalesce(p.username, groups.name, 'Everyone'))
                         ORDER BY num_nonnulls(g.user_id, g.group_id), g.group_id IS NOT NULL,
                             p.username, lower(groups.name))
                         FROM model_grants g LEFT JOIN users p ON p.id = g.user_id
                             LEFT JOIN groups ON groups.id = g.group_id
                         WHERE g.model_id = m.id), '[]')) ORDER BY lower(m.name))
                     FROM shared_models m WHERE m.server_id = s.id), '[]') AS models
             FROM model_servers s LEFT JOIN users u ON u.id = s.owner_id
             WHERE {MANAGES} AND ($3 IS NULL OR s.id = $3) ORDER BY lower(s.name), s.created_at"
        );
        sqlx::query_as(sqlx::AssertSqlSafe(query))
            .bind(by.administrator)
            .bind(by.user_id)
            .bind(only)
            .fetch_all(&self.pool)
            .await
    }

    /// Returns its ID, or nothing if the person already uses that name.
    pub async fn add_server(
        &self,
        by: &SignedIn,
        new: &ServerSettings,
    ) -> anyhow::Result<Option<Uuid>> {
        let id = Uuid::new_v4();
        let key = match &new.key {
            NewKey::Set(key) => Some(self.vault.encrypt(key, &belongs_to(id, &new.address))?),
            NewKey::Keep | NewKey::None => None,
        };
        let mut change = self.pool.begin().await?;
        let added = sqlx::query(
            "INSERT INTO model_servers (id, owner_id, name, address, api_key, most_requests)
             VALUES ($1, $2, $3, $4, $5, $6)",
        )
        .bind(id)
        .bind(by.user_id)
        .bind(new.name.as_str())
        .bind(new.address.as_str())
        .bind(key)
        .bind(new.most_requests)
        .execute(&mut *change)
        .await;
        if name_taken(added)? {
            return Ok(None);
        }
        Entry::new(Action::ModelServerAdded)
            .by(&by.username)
            .about(new.name.as_str())
            .record(&mut *change)
            .await?;
        change.commit().await?;
        Ok(Some(id))
    }

    pub async fn change_server(
        &self,
        by: &SignedIn,
        id: Uuid,
        new: &ServerSettings,
    ) -> anyhow::Result<Saved> {
        let mut change = self.pool.begin().await?;
        let Some(old) = lock_server(&mut change, by, id).await? else {
            return Ok(Saved::Missing);
        };
        let moved = old.address != new.address.as_str();
        let key = match &new.key {
            NewKey::Set(key) => Some(self.vault.encrypt(key, &belongs_to(id, &new.address))?),
            NewKey::None => None,
            // Otherwise anyone who manages it could have the key sent to themselves.
            NewKey::Keep if moved && old.api_key.is_some() => {
                return Ok(Saved::Refused(KEY_AGAIN.into()));
            }
            NewKey::Keep => old.api_key,
        };
        let changed = sqlx::query(
            "UPDATE model_servers SET name = $2, address = $3, api_key = $4, most_requests = $5
             WHERE id = $1",
        )
        .bind(id)
        .bind(new.name.as_str())
        .bind(new.address.as_str())
        .bind(key)
        .bind(new.most_requests)
        .execute(&mut *change)
        .await;
        if name_taken(changed)? {
            return Ok(Saved::NameTaken);
        }
        let mut what = Vec::new();
        if old.name != new.name.as_str() {
            what.push(format!("Was {}", old.name));
        }
        if moved {
            what.push("Has another address".into());
        }
        if old.most_requests != new.most_requests {
            what.push(format!("Handles {} at once", new.most_requests));
        }
        match new.key {
            NewKey::Set(_) => what.push("Has a new key".into()),
            NewKey::None if old.has_key => what.push("Has no key any more".into()),
            _ => {}
        }
        if !what.is_empty() {
            Entry::new(Action::ModelServerChanged)
                .by(&by.username)
                .about(new.name.as_str())
                .detail(&what.join(". "))
                .record(&mut *change)
                .await?;
        }
        change.commit().await?;
        self.hosts.say_changed();
        Ok(Saved::Done)
    }

    /// Also stops sharing all of its models.
    pub async fn remove_server(&self, by: &SignedIn, id: Uuid) -> sqlx::Result<Saved> {
        let mut change = self.pool.begin().await?;
        let Some(server) = lock_server(&mut change, by, id).await? else {
            return Ok(Saved::Missing);
        };
        let models: Vec<String> = sqlx::query_scalar(
            "SELECT name FROM shared_models WHERE server_id = $1 ORDER BY lower(name)",
        )
        .bind(id)
        .fetch_all(&mut *change)
        .await?;
        sqlx::query("DELETE FROM model_servers WHERE id = $1")
            .bind(id)
            .execute(&mut *change)
            .await?;
        Entry::new(Action::ModelServerRemoved)
            .by(&by.username)
            .about(&server.name)
            .detail(&listed("Models", &models))
            .record(&mut *change)
            .await?;
        change.commit().await?;
        self.hosts.say_changed();
        Ok(Saved::Done)
    }

    /// Asks a server which models it has. Otherwise says why there is no list.
    pub async fn found(
        &self,
        by: &SignedIn,
        id: Uuid,
    ) -> anyhow::Result<Option<Result<Listing, String>>> {
        let query =
            format!("SELECT address, api_key FROM model_servers s WHERE {MANAGES} AND id = $3");
        let server: Option<(String, Option<Vec<u8>>)> = sqlx::query_as(sqlx::AssertSqlSafe(query))
            .bind(by.administrator)
            .bind(by.user_id)
            .bind(id)
            .fetch_optional(&self.pool)
            .await?;
        let Some((address, key)) = server else {
            return Ok(None);
        };
        let at = self.open(id, &address, key)?;
        Ok(Some(self.servers.list(&at).await?))
    }

    /// From what is saved.
    pub fn open(&self, id: Uuid, address: &str, key: Option<Vec<u8>>) -> anyhow::Result<At> {
        let address = Url::parse(address)?;
        let key = key.map(|key| self.vault.decrypt(&key, &belongs_to(id, &address)));
        Ok(At {
            key: key.transpose()?,
            address,
        })
    }

    /// Publishes a model of a server, for everyone or only for whoever does this.
    pub async fn publish(
        &self,
        by: &SignedIn,
        server: Uuid,
        new: &ModelSettings,
        everyone: bool,
    ) -> sqlx::Result<AddedModel> {
        let mut change = self.pool.begin().await?;
        lock_owner(&mut change, by.user_id).await?;
        if lock_server(&mut change, by, server).await?.is_none() {
            return Ok(AddedModel::Missing);
        }
        let known: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM shared_models WHERE server_id = $1 AND model = $2)",
        )
        .bind(server)
        .bind(&new.model)
        .fetch_one(&mut *change)
        .await?;
        if known {
            return Ok(AddedModel::Known);
        }
        let added = sqlx::query_scalar(
            "INSERT INTO shared_models (server_id, model, name, protocol, context,
                 longest_answer, tools, pictures, most_requests, published)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, true)
             ON CONFLICT DO NOTHING RETURNING id",
        )
        .bind(server)
        .bind(&new.model)
        .bind(new.name.as_str())
        .bind(new.protocol.key())
        .bind(new.context)
        .bind(new.longest_answer)
        .bind(new.tools)
        .bind(new.pictures)
        .bind(new.most_requests)
        .fetch_optional(&mut *change)
        .await?;
        let Some(id) = added else {
            return Ok(AddedModel::NameTaken);
        };
        sqlx::query("INSERT INTO model_grants (model_id, user_id) VALUES ($1, $2)")
            .bind(id)
            .bind((!everyone).then_some(by.user_id))
            .execute(&mut *change)
            .await?;
        Entry::new(Action::ModelPublished)
            .by(&by.username)
            .about(new.name.as_str())
            .detail(if everyone { "For everyone" } else { "" })
            .record(&mut *change)
            .await?;
        change.commit().await?;
        Ok(AddedModel::Done(id))
    }

    pub async fn change_model(
        &self,
        by: &SignedIn,
        server: Uuid,
        id: Uuid,
        new: &ModelSettings,
    ) -> sqlx::Result<Saved> {
        let mut change = self.pool.begin().await?;
        let Some(old) = lock_model(&mut change, by, server, id).await? else {
            return Ok(Saved::Missing);
        };
        let changed = sqlx::query(
            "UPDATE shared_models SET name = $2, protocol = $3, context = $4,
                 longest_answer = $5, tools = $6, pictures = $7, most_requests = $8
             WHERE id = $1 AND (name, protocol, context, longest_answer, tools, pictures,
                 most_requests) IS DISTINCT FROM ($2, $3, $4, $5, $6, $7, $8)",
        )
        .bind(id)
        .bind(new.name.as_str())
        .bind(new.protocol.key())
        .bind(new.context)
        .bind(new.longest_answer)
        .bind(new.tools)
        .bind(new.pictures)
        .bind(new.most_requests)
        .execute(&mut *change)
        .await;
        if matches!(&changed, Ok(done) if done.rows_affected() == 0) {
            return Ok(Saved::Done);
        }
        if name_taken(changed)? {
            return Ok(Saved::NameTaken);
        }
        let was = (old != new.name.as_str()).then(|| format!("Was {old}"));
        Entry::new(Action::ModelChanged)
            .by(&by.username)
            .about(new.name.as_str())
            .detail(&was.unwrap_or_default())
            .record(&mut *change)
            .await?;
        change.commit().await?;
        self.hosts.say_changed();
        Ok(Saved::Done)
    }

    /// Hiding one keeps its settings and who may use it.
    pub async fn set_published(
        &self,
        by: &SignedIn,
        server: Uuid,
        id: Uuid,
        published: bool,
    ) -> sqlx::Result<Saved> {
        let mut change = self.pool.begin().await?;
        let Some(name) = lock_model(&mut change, by, server, id).await? else {
            return Ok(Saved::Missing);
        };
        let changed = sqlx::query(
            "UPDATE shared_models SET published = $2 WHERE id = $1 AND published <> $2",
        )
        .bind(id)
        .bind(published)
        .execute(&mut *change)
        .await?;
        if changed.rows_affected() == 1 {
            let action = if published {
                Action::ModelPublished
            } else {
                Action::ModelHidden
            };
            Entry::new(action)
                .by(&by.username)
                .about(&name)
                .record(&mut *change)
                .await?;
        }
        change.commit().await?;
        self.hosts.say_changed();
        Ok(Saved::Done)
    }

    pub async fn remove_model(&self, by: &SignedIn, server: Uuid, id: Uuid) -> sqlx::Result<Saved> {
        let mut change = self.pool.begin().await?;
        let Some(name) = lock_model(&mut change, by, server, id).await? else {
            return Ok(Saved::Missing);
        };
        sqlx::query("DELETE FROM shared_models WHERE id = $1")
            .bind(id)
            .execute(&mut *change)
            .await?;
        Entry::new(Action::ModelRemoved)
            .by(&by.username)
            .about(&name)
            .record(&mut *change)
            .await?;
        change.commit().await?;
        self.hosts.say_changed();
        Ok(Saved::Done)
    }

    /// Lets someone use a model, or takes that away.
    pub async fn set_grant(
        &self,
        by: &SignedIn,
        server: Uuid,
        model: Uuid,
        audience: Audience,
        granted: bool,
    ) -> sqlx::Result<Saved> {
        let (user, group) = audience.ids();
        let mut change = self.pool.begin().await?;
        // Holding this row keeps them from being removed halfway through. It comes first, as
        // when they are removed.
        let holder: Option<String> = match audience {
            Audience::Everyone => Some("Everyone".into()),
            Audience::Only(Holder::Person(id)) => {
                sqlx::query_scalar("SELECT username FROM users WHERE id = $1 FOR SHARE")
                    .bind(id)
                    .fetch_optional(&mut *change)
                    .await?
            }
            Audience::Only(Holder::Group(id)) => {
                sqlx::query_scalar("SELECT 'Group ' || name FROM groups WHERE id = $1 FOR SHARE")
                    .bind(id)
                    .fetch_optional(&mut *change)
                    .await?
            }
        };
        let name = lock_model(&mut change, by, server, model).await?;
        let (Some(holder), Some(name)) = (holder, name) else {
            return Ok(Saved::Missing);
        };
        let query = if granted {
            "INSERT INTO model_grants VALUES ($1, $2, $3) ON CONFLICT DO NOTHING"
        } else {
            "DELETE FROM model_grants WHERE model_id = $1
                 AND user_id IS NOT DISTINCT FROM $2 AND group_id IS NOT DISTINCT FROM $3"
        };
        let changed = sqlx::query(query)
            .bind(model)
            .bind(user)
            .bind(group)
            .execute(&mut *change)
            .await?;
        if changed.rows_affected() == 1 {
            let action = if granted {
                Action::ModelGiven
            } else {
                Action::ModelTaken
            };
            Entry::new(action)
                .by(&by.username)
                .about(&holder)
                .detail(&format!("Model {name}"))
                .record(&mut *change)
                .await?;
        }
        change.commit().await?;
        self.hosts.say_changed();
        Ok(Saved::Done)
    }

    /// Everyone whom a model could be shared with, people first.
    pub async fn audiences(&self) -> sqlx::Result<Vec<ModelGrant>> {
        let rows: Vec<(bool, Uuid, String)> = sqlx::query_as(
            "SELECT false, id, username FROM users UNION ALL SELECT true, id, name FROM groups
             ORDER BY 1, 3",
        )
        .fetch_all(&self.pool)
        .await?;
        let all = rows.into_iter().map(|(is_group, id, name)| {
            let holder = if is_group {
                Holder::Group(id)
            } else {
                Holder::Person(id)
            };
            ModelGrant {
                holder: Audience::Only(holder),
                name,
            }
        });
        Ok(all.collect())
    }

    /// The models that this person may use right now. They shouldn't learn of any others.
    pub async fn usable(&self, person: Uuid) -> sqlx::Result<Vec<UsableModel>> {
        sqlx::query_as(
            "SELECT id, name, protocol, context, longest_answer, tools, pictures
             FROM shared_models JOIN model_users ON model_id = id
             WHERE user_id = $1 ORDER BY lower(name)",
        )
        .bind(person)
        .fetch_all(&self.pool)
        .await
    }
}

/// A key only opens for the address that it was entered for.
fn belongs_to(id: Uuid, address: &Url) -> String {
    format!("key of model server {id} at {address}")
}

#[derive(sqlx::FromRow)]
struct Locked {
    name: String,
    address: String,
    api_key: Option<Vec<u8>>,
    has_key: bool,
    most_requests: i32,
}

/// Comes first in each change to a server or its models. Finds nothing that the person doesn't
/// manage.
async fn lock_server(
    change: &mut PgConnection,
    by: &SignedIn,
    id: Uuid,
) -> sqlx::Result<Option<Locked>> {
    let query = format!(
        "SELECT name, address, api_key, api_key IS NOT NULL AS has_key, most_requests
         FROM model_servers s WHERE {MANAGES} AND id = $3 FOR UPDATE"
    );
    sqlx::query_as(sqlx::AssertSqlSafe(query))
        .bind(by.administrator)
        .bind(by.user_id)
        .bind(id)
        .fetch_optional(change)
        .await
}

/// Returns its name.
async fn lock_model(
    change: &mut PgConnection,
    by: &SignedIn,
    server: Uuid,
    id: Uuid,
) -> sqlx::Result<Option<String>> {
    if lock_server(change, by, server).await?.is_none() {
        return Ok(None);
    }
    sqlx::query_scalar("SELECT name FROM shared_models WHERE id = $1 AND server_id = $2")
        .bind(id)
        .bind(server)
        .fetch_optional(change)
        .await
}
