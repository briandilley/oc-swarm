//! A bot's own Claude or ChatGPT plans. They are logins of its owner, so they only work for the bot while nobody
//! else may talk to it.

use sqlx::PgConnection;
use uuid::Uuid;

use super::Bots;
use crate::plans::is_plan;

pub(super) const ONLY_FOR_OWNER: &str = "Your own Claude and ChatGPT plans are only for you, but others may talk to this \
     bot. Choose another AI connection, or remove everyone else first.";
pub(super) const OTHER_CONNECTION_FIRST: &str = "Choose another AI connection for this bot first. It works with your \
     own Claude or ChatGPT plan, which is only for you.";

pub(super) async fn is_own_plan(change: &mut PgConnection, connection: Uuid) -> sqlx::Result<bool> {
    let provider: Option<String> =
        sqlx::query_scalar("SELECT provider FROM ai_connections WHERE id = $1")
            .bind(connection)
            .fetch_optional(change)
            .await?;
    Ok(provider.is_some_and(|provider| is_plan(&provider)))
}

/// Whether anyone besides its owner may talk to a bot.
pub(super) async fn has_guests(change: &mut PgConnection, bot: Uuid) -> sqlx::Result<bool> {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM bot_guests WHERE bot = $1)")
        .bind(bot)
        .fetch_one(change)
        .await
}

impl Bots {
    /// Why a bot can't work with an AI connection. Asked before each prompt, whatever its settings allowed before.
    pub(super) async fn why_not_with(
        &self,
        bot: Uuid,
        connection: Uuid,
    ) -> sqlx::Result<Option<&'static str>> {
        let mut from = self.pool.acquire().await?;
        let isnt_allowed =
            is_own_plan(&mut from, connection).await? && has_guests(&mut from, bot).await?;
        Ok(isnt_allowed.then_some(ONLY_FOR_OWNER))
    }
}
