//! People's own connections to AI services. Administrators only learn which services someone
//! used, and never of a connection itself. So nothing here goes to the audit log.

use std::sync::Arc;

use sqlx::{PgConnection, PgPool};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{
    hosts::Saved,
    identity::SignedIn,
    name::{Name, name_taken},
    providers::{Checked, Checker, Model, Provider, Service},
    vault::{Secret, Vault},
};

#[derive(Clone)]
pub struct AiConnections {
    pool: PgPool,
    vault: Arc<Vault>,
    checker: Arc<Checker>,
}

#[derive(sqlx::FromRow, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AiConnection {
    pub id: Uuid,
    pub name: String,
    #[sqlx(try_from = "String")]
    provider: Provider,
    address: Option<String>,
    /// Only compatible services may need none.
    has_key: bool,
    /// What the device called itself that added it, or nothing for a browser.
    device: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    created_at: OffsetDateTime,
    /// What that device chose, to recognize it by. Everything else goes by `id`.
    #[serde(skip)]
    pub chosen_id: Option<Uuid>,
}

/// A connection of someone with what it is for. Without a key if the service needs none.
pub type Released = (Uuid, Service, Option<Secret>);

/// What became of a key that isn't needed.
pub enum Dropped {
    Done,
    Missing,
    /// This service always needs one.
    Needed,
}

/// What became of a connection that a device wants to add.
pub enum Added {
    /// Now, or when the device sent the same before. With the ID that it has here.
    Done(Uuid),
    NameTaken,
    /// The person has this key already, as a connection with this name.
    Known(String),
}

impl AiConnections {
    pub fn new(pool: PgPool, vault: Arc<Vault>) -> anyhow::Result<Self> {
        Ok(Self {
            pool,
            vault,
            checker: Arc::new(Checker::new()?),
        })
    }

    /// Those that the person entered. Plans are in [`crate::plans`], and shared models in
    /// [`crate::agent_models`].
    pub async fn list(&self, of: &SignedIn) -> sqlx::Result<Vec<AiConnection>> {
        sqlx::query_as(
            "SELECT id, name, provider, address, api_key IS NOT NULL AS has_key, device, created_at,
                 chosen_id
             FROM ai_connections
             WHERE owner_id = $1 AND provider NOT IN ('claude-plan', 'chatgpt-plan', 'shared')
             ORDER BY lower(name)",
        )
        .bind(of.user_id)
        .fetch_all(&self.pool)
        .await
    }

    /// Returns its ID, or nothing if the person already uses that name.
    pub async fn add(
        &self,
        by: &SignedIn,
        name: &Name,
        service: &Service,
        key: Option<&Secret>,
    ) -> anyhow::Result<Option<Uuid>> {
        let mut connection = self.pool.acquire().await?;
        self.insert(&mut connection, by, None, name, service, key)
            .await
    }

    /// The same for a device, which chose an ID only for this. If its connection broke, it can't
    /// know whether this arrived, so sending it again must not add another one.
    pub async fn add_once(
        &self,
        by: &SignedIn,
        chosen: Uuid,
        name: &Name,
        service: &Service,
        key: &Secret,
    ) -> anyhow::Result<Added> {
        let mut change = self.pool.begin().await?;
        // Their devices take turns.
        sqlx::query("SELECT 1 FROM users WHERE id = $1 FOR UPDATE")
            .bind(by.user_id)
            .execute(&mut *change)
            .await?;
        let before = "SELECT id FROM ai_connections WHERE owner_id = $1 AND chosen_id = $2";
        let before = sqlx::query_scalar(before).bind(by.user_id).bind(chosen);
        if let Some(id) = before.fetch_optional(&mut *change).await? {
            return Ok(Added::Done(id));
        }
        let theirs: Vec<(Uuid, String, Vec<u8>)> = sqlx::query_as(
            "SELECT id, name, api_key FROM ai_connections
             WHERE owner_id = $1 AND provider = $2 AND api_key IS NOT NULL",
        )
        .bind(by.user_id)
        .bind(service.provider.key())
        .fetch_all(&mut *change)
        .await?;
        for (known, name, saved) in theirs {
            let saved = self.open(known, by.user_id, &saved);
            if saved.is_some_and(|saved| saved.reveal() == key.reveal()) {
                return Ok(Added::Known(name));
            }
        }
        let added = self
            .insert(&mut change, by, Some(chosen), name, service, Some(key))
            .await?;
        let Some(id) = added else {
            return Ok(Added::NameTaken);
        };
        change.commit().await?;
        Ok(Added::Done(id))
    }

    /// Returns its ID, or nothing if the name is taken.
    async fn insert(
        &self,
        change: &mut PgConnection,
        by: &SignedIn,
        chosen: Option<Uuid>,
        name: &Name,
        service: &Service,
        key: Option<&Secret>,
    ) -> anyhow::Result<Option<Uuid>> {
        let id = Uuid::new_v4();
        let encrypt = |key: &Secret| self.vault.encrypt(key, &belongs_to(id, by.user_id));
        let key = key.map(encrypt).transpose()?;
        let added = sqlx::query(
            "INSERT INTO ai_connections
                 (id, owner_id, name, provider, address, api_key, device, chosen_id)
             VALUES ($1, $2, $3, $4, $5, $6, (SELECT device FROM sign_ins WHERE id = $7), $8)",
        )
        .bind(id)
        .bind(by.user_id)
        .bind(name.as_str())
        .bind(service.provider.key())
        .bind(service.address.as_ref().map(|address| address.as_str()))
        .bind(key)
        .bind(by.id)
        .bind(chosen)
        .execute(change)
        .await;
        Ok((!name_taken(added)?).then_some(id))
    }

    /// Also plans.
    pub async fn rename(&self, by: &SignedIn, id: Uuid, name: &Name) -> sqlx::Result<Saved> {
        let renamed = sqlx::query(
            "UPDATE ai_connections SET name = $3
                 WHERE id = $1 AND owner_id = $2 AND provider <> 'shared'",
        )
        .bind(id)
        .bind(by.user_id)
        .bind(name.as_str())
        .execute(&self.pool)
        .await;
        if matches!(&renamed, Ok(done) if done.rows_affected() == 0) {
            return Ok(Saved::Missing);
        }
        Ok(if name_taken(renamed)? {
            Saved::NameTaken
        } else {
            Saved::Done
        })
    }

    /// Forgets the key of a service that needs none. Its agents go on without it.
    pub async fn drop_key(&self, by: &SignedIn, id: Uuid) -> sqlx::Result<Dropped> {
        let found: Option<bool> = sqlx::query_scalar(
            "UPDATE ai_connections SET api_key = CASE provider WHEN 'compatible' THEN NULL
                 ELSE api_key END
             WHERE id = $1 AND owner_id = $2
                 AND provider NOT IN ('claude-plan', 'chatgpt-plan', 'shared')
             RETURNING api_key IS NULL",
        )
        .bind(id)
        .bind(by.user_id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(match found {
            Some(true) => Dropped::Done,
            Some(false) => Dropped::Needed,
            None => Dropped::Missing,
        })
    }

    /// Asks the service whether it accepts the key, without using any paid model.
    pub async fn check(&self, by: &SignedIn, id: Uuid) -> anyhow::Result<Option<Checked>> {
        let released = self.release(by.user_id, &[id]).await?;
        let Some((_, service, key)) = released.first() else {
            return Ok(None);
        };
        Ok(Some(self.checker.check(service, key.as_ref()).await?))
    }

    /// Asks the service which models the key can use. Otherwise says why it can't.
    pub async fn models(
        &self,
        by: &SignedIn,
        id: Uuid,
    ) -> anyhow::Result<Option<Result<Vec<Model>, String>>> {
        let released = self.release(by.user_id, &[id]).await?;
        let Some((_, service, key)) = released.first() else {
            return Ok(None);
        };
        Ok(Some(self.checker.models(service, key.as_ref()).await?))
    }

    /// The keys of some of a person's connections, without those that can't be read. Only for that
    /// person's own agents, or for the service itself.
    pub async fn release(&self, owner: Uuid, ids: &[Uuid]) -> anyhow::Result<Vec<Released>> {
        #[derive(sqlx::FromRow)]
        struct Found {
            id: Uuid,
            provider: String,
            address: Option<String>,
            api_key: Option<Vec<u8>>,
        }
        let found: Vec<Found> = sqlx::query_as(
            "SELECT id, provider, address, api_key FROM ai_connections
             WHERE id = ANY($1) AND owner_id = $2
                 AND provider NOT IN ('claude-plan', 'chatgpt-plan', 'shared')",
        )
        .bind(ids)
        .bind(owner)
        .fetch_all(&self.pool)
        .await?;
        let mut released = Vec::new();
        for one in found {
            let (id, service) = (one.id, Service::saved(one.provider, one.address)?);
            let Some(key) = one.api_key else {
                released.push((id, service, None));
                continue;
            };
            match self.open(id, owner, &key) {
                Some(key) => released.push((id, service, Some(key))),
                None => tracing::error!(connection = %id, "can't read the key of an AI connection"),
            }
        }
        Ok(released)
    }

    /// Whether the key of a connection is there, but damaged.
    pub async fn is_unreadable(&self, owner: Uuid, id: Uuid) -> sqlx::Result<bool> {
        let key: Option<Vec<u8>> = sqlx::query_scalar(
            "SELECT api_key FROM ai_connections
             WHERE id = $1 AND owner_id = $2 AND api_key IS NOT NULL",
        )
        .bind(id)
        .bind(owner)
        .fetch_optional(&self.pool)
        .await?;
        Ok(key.is_some_and(|key| self.open(id, owner, &key).is_none()))
    }

    /// The keys of all of a person's connections, to keep them out of their sessions, each with its
    /// connection. Also those that ended, while an agent may still repeat them. Nobody gets one that
    /// can't be read, and it must not hold up everything else that its owner does.
    pub async fn keys(&self, owner: Uuid) -> anyhow::Result<Vec<(Uuid, Secret)>> {
        let found: Vec<(Uuid, Vec<u8>)> = sqlx::query_as(
            "SELECT id, api_key FROM ai_connections WHERE owner_id = $1 AND api_key IS NOT NULL
             UNION SELECT id, api_key FROM ended_ai_keys WHERE owner_id = $1",
        )
        .bind(owner)
        .fetch_all(&self.pool)
        .await?;
        let open = |(id, key): (Uuid, Vec<u8>)| Some((id, self.open(id, owner, &key)?));
        Ok(found.into_iter().filter_map(open).collect())
    }

    /// Those of a person's connections whose services need no key.
    pub async fn without_key(&self, owner: Uuid) -> sqlx::Result<Vec<Uuid>> {
        sqlx::query_scalar(
            "SELECT id FROM ai_connections
             WHERE owner_id = $1 AND provider = 'compatible' AND api_key IS NULL",
        )
        .bind(owner)
        .fetch_all(&self.pool)
        .await
    }

    /// Nothing if the saved key is damaged. The server doesn't start with another encryption key.
    fn open(&self, id: Uuid, owner: Uuid, key: &[u8]) -> Option<Secret> {
        self.vault.decrypt(key, &belongs_to(id, owner)).ok()
    }
}

fn belongs_to(id: Uuid, owner: Uuid) -> String {
    format!("AI connection {id} of {owner}")
}
