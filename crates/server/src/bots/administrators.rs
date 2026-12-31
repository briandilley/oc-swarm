//! What administrators may do about bots of others. They never learn what a bot hears, says or is told.

use serde::Serialize;
use uuid::Uuid;

use super::{Bots, service::Kind, settings::lock_bot};
use crate::{
    audit::{Action, Entry},
    hosts::Saved,
    identity::SignedIn,
    stops::stop_without_access,
};

/// What threads hear from a bot that may not work.
pub(super) const OFF: &str = "I'm turned off.";

/// Why a bot may not work, for its owner.
pub(super) fn why_off(stopped: bool, may_have_bots: bool) -> Option<&'static str> {
    if stopped {
        Some("An administrator stopped this bot.")
    } else if may_have_bots {
        None
    } else {
        Some("You may not have bots any more. Ask an administrator.")
    }
}

/// A bot, as administrators see it. Not what its owner says about it, or where it is.
#[derive(sqlx::FromRow, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OfAnyone {
    id: Uuid,
    name: String,
    service: Kind,
    /// Missing after that person was removed.
    owner: Option<String>,
    machine: Option<String>,
    /// What it used in the last 30 days that are over everywhere, as for people. So this doesn't say when it works.
    tokens: i64,
    /// Whether an administrator stopped it.
    stopped: bool,
    /// Whether its owner is there and may have bots.
    allowed: bool,
}

impl Bots {
    pub async fn all(&self) -> sqlx::Result<Vec<OfAnyone>> {
        sqlx::query_as(
            "SELECT b.id, b.name, service, o.username AS owner, m.name AS machine, stopped,
                 coalesce(o.may_have_bots, false) AS allowed, (
                     SELECT least(coalesce(sum(input + output + reasoning + cache_read + cache_write), 0),
                         1000000000000000)::bigint
                     FROM usage u WHERE u.user_id = b.id AND u.day < today AND u.day >= today - 30) AS tokens
             FROM bots b
             CROSS JOIN (SELECT (now() AT TIME ZONE 'Etc/GMT+12')::date AS today) d
             LEFT JOIN users o ON o.id = b.owner_id LEFT JOIN machines m ON m.id = machine_id
             ORDER BY o.username, lower(b.name), b.id",
        )
        .fetch_all(&self.pool)
        .await
    }

    /// Deletes anyone's bot, also one whose owner is gone.
    pub async fn remove_any(&self, by: &SignedIn, bot: Uuid) -> anyhow::Result<Saved> {
        let owner: Option<Option<Uuid>> =
            sqlx::query_scalar("SELECT owner_id FROM bots WHERE id = $1")
                .bind(bot)
                .fetch_optional(&self.pool)
                .await?;
        let Some(owner) = owner else {
            return Ok(Saved::Missing);
        };
        let says = "Stopped, because I was deleted.";
        self.remove_of(by, bot, owner, says).await
    }

    /// Whether a bot may not work, whatever its owner does.
    pub(super) async fn is_off(&self, bot: Uuid) -> sqlx::Result<bool> {
        sqlx::query_scalar("SELECT NOT EXISTS (SELECT 1 FROM working_bots WHERE id = $1)")
            .bind(bot)
            .fetch_one(&self.pool)
            .await
    }

    /// Stops a bot, or lets it work again. What it did doesn't go on by itself then.
    pub async fn set_stopped(
        &self,
        by: &SignedIn,
        bot: Uuid,
        stopped: bool,
    ) -> sqlx::Result<Saved> {
        let mut change = self.pool.begin().await?;
        // Its owner may delete it right now.
        lock_bot(&mut change, bot).await?;
        let found: Option<(String, bool)> = sqlx::query_as(
            "SELECT username, stopped FROM bots b JOIN users u USING (id) WHERE id = $1
             FOR NO KEY UPDATE OF b",
        )
        .bind(bot)
        .fetch_optional(&mut *change)
        .await?;
        let Some((name, before)) = found else {
            return Ok(Saved::Missing);
        };
        if before == stopped {
            return Ok(Saved::Done);
        }
        sqlx::query("UPDATE bots SET stopped = $2 WHERE id = $1")
            .bind(bot)
            .bind(stopped)
            .execute(&mut *change)
            .await?;
        let action = if stopped {
            Action::BotStopped
        } else {
            Action::BotAllowed
        };
        Entry::new(action)
            .by(&by.username)
            .about(&name)
            .record(&mut *change)
            .await?;
        stop_without_access(&mut change).await?;
        change.commit().await?;
        self.closed.notify_one();
        self.hosts().sync_all();
        Ok(Saved::Done)
    }
}
