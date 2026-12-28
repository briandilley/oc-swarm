//! Commands that agents left in the background. See the view `kept_commands` for those that keep
//! their agent daemon and their sandbox running.

use std::convert::Infallible;

use serde::Deserialize;
use serde_json::Value;
use sqlx::PgPool;
use tokio::time::sleep;
use uuid::Uuid;

use crate::{
    history::{LONGEST_ID, lock_session},
    sessions::Sessions,
    sleep::look_every,
    stops::Because,
};

/// Agent daemons send no more than this.
const MOST_COMMANDS: usize = 100;
const LONGEST_COMMAND: usize = 200;

/// Sessions `s` where a command that the agent waits for ran for a day, and nothing else goes on.
/// Another one that isn't that old may still end by itself, and an agent at work may need them.
const LATE: &str = "NOT stopping AND NOT behind AND NOT lost
    AND s.id NOT IN (SELECT id FROM working_sessions)
    AND NOT EXISTS (SELECT 1 FROM session_prompts p WHERE p.session_id = s.id)
    AND (SELECT max(since) < now() - interval '1 day' FROM session_commands c
        WHERE c.session_id = s.id AND NOT on_purpose)";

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

impl Sessions {
    /// Ends commands that never end by themselves, while their host is connected. Not right after it
    /// connects, because the server first has to hear what happened there.
    pub async fn end_late_always(&self, host: Uuid) -> Infallible {
        loop {
            sleep(look_every()).await;
            if let Err(error) = self.end_late(host).await {
                tracing::warn!(%host, %error, "can't look for commands that run for too long");
            }
        }
    }

    async fn end_late(&self, host: Uuid) -> sqlx::Result<()> {
        if self.sandboxes.hosts.are_closed().await? {
            return Ok(());
        }
        let find = format!(
            "SELECT s.id FROM sessions s JOIN agents a ON a.id = agent_id
             WHERE host_id = $1 AND {LATE} ORDER BY s.id"
        );
        let late: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(find))
            .bind(host)
            .fetch_all(&self.pool)
            .await?;
        let mut stopped = false;
        for session in late {
            let mut change = self.pool.begin().await?;
            // Look again only then, or this could stop an agent that just got a prompt.
            lock_session(&mut change, session).await?;
            let stop = format!(
                "UPDATE sessions s SET stopping = true, stopped_because = $2, ended_commands = (
                     SELECT array_agg(command ORDER BY on_purpose, id) FROM session_commands c
                     WHERE c.session_id = s.id)
                 WHERE id = $1 AND {LATE}"
            );
            let done = sqlx::query(sqlx::AssertSqlSafe(stop))
                .bind(session)
                .bind(Because::Command)
                .execute(&mut *change)
                .await?;
            change.commit().await?;
            if done.rows_affected() > 0 {
                tracing::info!(%session, "a command ran for a day, so its agent stops");
                self.agents.check_shared_calls(session);
                stopped = true;
            }
        }
        if stopped {
            self.agents.look(host).await?;
        }
        Ok(())
    }
}

/// Names the first command, which is the oldest, and says how many more there are.
pub fn name(commands: &[String]) -> String {
    let first = commands.first().map_or("", |first| first);
    let first = first.split_whitespace().collect::<Vec<_>>().join(" ");
    match commands.len() {
        0 | 1 => first,
        all => format!("{first} and {} more", all - 1),
    }
}
