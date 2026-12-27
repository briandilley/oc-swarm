//! People's own connections to AI services. Only the owner may learn that one
//! exists, so nothing here goes to the audit log, which administrators read.

use std::sync::Arc;

use sqlx::PgPool;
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
    #[serde(with = "time::serde::rfc3339")]
    created_at: OffsetDateTime,
}

impl AiConnections {
    pub fn new(pool: PgPool, vault: Arc<Vault>) -> anyhow::Result<Self> {
        Ok(Self {
            pool,
            vault,
            checker: Arc::new(Checker::new()?),
        })
    }

    pub async fn list(&self, of: &SignedIn) -> sqlx::Result<Vec<AiConnection>> {
        sqlx::query_as(
            "SELECT id, name, provider, address, created_at FROM ai_connections
             WHERE owner_id = $1 ORDER BY lower(name)",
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
        key: &Secret,
    ) -> anyhow::Result<Option<Uuid>> {
        let id = Uuid::new_v4();
        let added = sqlx::query(
            "INSERT INTO ai_connections (id, owner_id, name, provider, address, api_key)
             VALUES ($1, $2, $3, $4, $5, $6)",
        )
        .bind(id)
        .bind(by.user_id)
        .bind(name.as_str())
        .bind(service.provider.key())
        .bind(service.address.as_ref().map(|address| address.as_str()))
        .bind(self.vault.encrypt(key, &belongs_to(id, by.user_id))?)
        .execute(&self.pool)
        .await;
        Ok((!name_taken(added)?).then_some(id))
    }

    pub async fn rename(&self, by: &SignedIn, id: Uuid, name: &Name) -> sqlx::Result<Saved> {
        let renamed =
            sqlx::query("UPDATE ai_connections SET name = $3 WHERE id = $1 AND owner_id = $2")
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

    /// Deletes one along with its key. Returns whether it existed.
    pub async fn disconnect(&self, by: &SignedIn, id: Uuid) -> sqlx::Result<bool> {
        let deleted = sqlx::query("DELETE FROM ai_connections WHERE id = $1 AND owner_id = $2")
            .bind(id)
            .bind(by.user_id)
            .execute(&self.pool)
            .await?;
        Ok(deleted.rows_affected() == 1)
    }

    /// Asks the service whether it accepts the key, without using any paid model.
    pub async fn check(&self, by: &SignedIn, id: Uuid) -> anyhow::Result<Option<Checked>> {
        let released = self.release(by.user_id, &[id]).await?;
        let Some((_, service, key)) = released.first() else {
            return Ok(None);
        };
        Ok(Some(self.checker.check(service, key).await?))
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
        Ok(Some(self.checker.models(service, key).await?))
    }

    /// The keys of some of a person's connections. Only for that person's own agents, or
    /// for the service itself.
    pub async fn release(
        &self,
        owner: Uuid,
        ids: &[Uuid],
    ) -> anyhow::Result<Vec<(Uuid, Service, Secret)>> {
        let found: Vec<(Uuid, String, Option<String>, Vec<u8>)> = sqlx::query_as(
            "SELECT id, provider, address, api_key FROM ai_connections
             WHERE id = ANY($1) AND owner_id = $2",
        )
        .bind(ids)
        .bind(owner)
        .fetch_all(&self.pool)
        .await?;
        let open = |(id, provider, address, key): (Uuid, String, Option<String>, Vec<u8>)| {
            let service = Service::saved(provider, address)?;
            let key = self.vault.decrypt(&key, &belongs_to(id, owner))?;
            Ok((id, service, key))
        };
        found.into_iter().map(open).collect()
    }

    /// The keys of all of a person's connections, to keep them out of their sessions.
    pub async fn keys(&self, owner: Uuid) -> anyhow::Result<Vec<Secret>> {
        let found: Vec<(Uuid, Vec<u8>)> =
            sqlx::query_as("SELECT id, api_key FROM ai_connections WHERE owner_id = $1")
                .bind(owner)
                .fetch_all(&self.pool)
                .await?;
        let open = |(id, key): (Uuid, Vec<u8>)| self.vault.decrypt(&key, &belongs_to(id, owner));
        found.into_iter().map(open).collect()
    }
}

fn belongs_to(id: Uuid, owner: Uuid) -> String {
    format!("AI connection {id} of {owner}")
}
