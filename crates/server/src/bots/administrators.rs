//! What administrators may do about bots of others. They never learn what a bot hears, says or is told.

use uuid::Uuid;

use super::Bots;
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

impl Bots {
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
