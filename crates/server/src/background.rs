//! Commands that agents left in the background. See the view `awaited_commands` for those that keep
//! their agent daemon and their sandbox running.

use serde::Deserialize;
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

use crate::history::{LONGEST_ID, lock_session};

/// Agent daemons send no more than this.
const MOST_COMMANDS: usize = 100;
const LONGEST_COMMAND: usize = 200;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Command {
    id: String,
    command: String,
    on_purpose: bool,
}

/// Replaces what a session has, because an agent daemon always says all of it. One that restarted
/// has none, because they ended with the daemon before it.
pub async fn save(pool: &PgPool, session: Uuid, mut entry: Value) -> sqlx::Result<()> {
    let Ok(mut all) = serde_json::from_value::<Vec<Command>>(entry["commands"].take()) else {
        tracing::warn!(%session, "an agent daemon sent a damaged list of commands");
        return Ok(());
    };
    all.retain(|one| !one.id.is_empty() && one.id.len() <= LONGEST_ID);
    all.truncate(MOST_COMMANDS);
    let ids: Vec<&str> = all.iter().map(|one| &*one.id).collect();
    let shorten = |one: &Command| one.command.chars().take(LONGEST_COMMAND).collect();
    let commands: Vec<String> = all.iter().map(shorten).collect();
    let on_purpose: Vec<bool> = all.iter().map(|one| one.on_purpose).collect();

    let mut change = pool.begin().await?;
    if !lock_session(&mut change, session).await? {
        return Ok(());
    }
    // OpenCode wakes the agent right after one ended by itself, and its daemon has to be there for
    // that. So this counts as work, like the command did until then.
    let ended: Vec<bool> = sqlx::query_scalar(
        "DELETE FROM session_commands WHERE session_id = $1 AND id <> ALL($2)
         RETURNING NOT on_purpose",
    )
    .bind(session)
    .bind(&ids)
    .fetch_all(&mut *change)
    .await?;
    // Those from before keep their time.
    let new: Vec<bool> = sqlx::query_scalar(
        "INSERT INTO session_commands (session_id, id, command, on_purpose)
         SELECT $1, * FROM unnest($2::text[], $3::text[], $4::boolean[]) ON CONFLICT DO NOTHING
         RETURNING NOT on_purpose",
    )
    .bind(session)
    .bind(&ids)
    .bind(commands)
    .bind(on_purpose)
    .fetch_all(&mut *change)
    .await?;
    if ended.into_iter().chain(new).any(|awaited| awaited) {
        // If the agent has to stop, that ended them, and nobody works any more. What happened before
        // a restore doesn't count either, as in `history::store`.
        sqlx::query(
            "UPDATE sessions SET active_at = now() WHERE id = $1 AND NOT stopping AND NOT EXISTS (
                 SELECT 1 FROM agents a WHERE a.id = agent_id AND after_restore IS NOT NULL)",
        )
        .bind(session)
        .execute(&mut *change)
        .await?;
    }
    change.commit().await
}
