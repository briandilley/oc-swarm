//! Commands that agents left in the background. See the view `kept_commands` for those that keep
//! their agent daemon and their sandbox running.

use std::convert::Infallible;

use serde::Deserialize;
use serde_json::Value;
use sqlx::{PgConnection, PgPool};
use tokio::time::sleep;
use uuid::Uuid;

use crate::{
    history::{LONGEST_ID, lock_session},
    sessions::Sessions,
    sleep::look_every,
    stops::{Because, note_commands},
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

/// All that runs in a session.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Commands {
    commands: Vec<Command>,
    /// Another one each time that the daemon starts. Older ones don't say.
    daemon: Option<String>,
    /// Whether the daemon before it ended because its memory ran out.
    #[serde(default)]
    out_of_memory: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Command {
    id: String,
    command: String,
    on_purpose: bool,
}

/// Replaces what a session has, because an agent daemon always says all of it. One that restarted
/// has none, because they ended with the daemon before it. If the agent waited for one, its owner
/// hears that.
///
/// `went_on` is whether the agent began another turn while the server didn't hear from it. The
/// commands ended by themselves then, whatever happened later.
pub async fn save(pool: &PgPool, session: Uuid, entry: Value, went_on: bool) -> sqlx::Result<()> {
    let Ok(told) = serde_json::from_value::<Commands>(entry) else {
        tracing::warn!(%session, "an agent daemon sent a damaged list of commands");
        return Ok(());
    };
    let mut all = told.commands;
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
    let mut ended: Vec<Ended> = sqlx::query_as(
        "DELETE FROM session_commands WHERE session_id = $1 AND id <> ALL($2)
         RETURNING on_purpose, id, command, coalesce(daemon <> $3, false) AS with_daemon",
    )
    .bind(session)
    .bind(&ids)
    .bind(&told.daemon)
    .fetch_all(&mut *change)
    .await?;
    ended.sort_by(|one, other| (one.on_purpose, &one.id).cmp(&(other.on_purpose, &other.id)));
    if went_on {
        // An outage that was too long already said that it ended them.
        sqlx::query(
            "UPDATE sessions SET stopped_because = NULL, ended_commands = NULL, ended_by = NULL
             WHERE id = $1 AND NOT stopping AND stopped_because = $2
                 AND ended_commands IS NOT NULL",
        )
        .bind(session)
        .bind(Because::Outage)
        .execute(&mut *change)
        .await?;
    } else {
        let lost: Vec<&Ended> = ended.iter().filter(|one| one.with_daemon).collect();
        let awaited = lost.iter().any(|one| !one.on_purpose);
        let names: Vec<&str> = lost.iter().map(|one| &*one.command).collect();
        let because = if told.out_of_memory {
            Because::Memory
        } else {
            Because::Restart
        };
        // If the agent was at work, `stopped_by_restart` has the reason. If it was done, there is none.
        sqlx::query(
            "UPDATE sessions s SET ended_commands = $2, ended_by = $4,
                 stopped_because = CASE WHEN working OR helping OR NOT $3 THEN stopped_because
                     ELSE coalesce(stopped_because, $4) END
             WHERE id = $1 AND NOT stopping AND cardinality($2) > 0
                 AND NOT EXISTS (SELECT 1 FROM session_prompts p WHERE p.session_id = s.id)",
        )
        .bind(session)
        .bind(names)
        .bind(awaited)
        .bind(because)
        .execute(&mut *change)
        .await?;
    }
    // Those from before keep their time.
    let new: Vec<bool> = sqlx::query_scalar(
        "INSERT INTO session_commands (session_id, id, command, on_purpose, daemon)
         SELECT $1, *, $5 FROM unnest($2::text[], $3::text[], $4::boolean[])
         ON CONFLICT DO NOTHING
         RETURNING NOT on_purpose",
    )
    .bind(session)
    .bind(&ids)
    .bind(commands)
    .bind(on_purpose)
    .bind(&told.daemon)
    .fetch_all(&mut *change)
    .await?;
    if ended.iter().any(|one| !one.on_purpose) || new.contains(&true) {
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

/// For an agent daemon that just stopped. Commands on purpose don't keep it for ever, and end with it.
pub async fn end_with(pool: &PgPool, agent: Uuid) -> sqlx::Result<()> {
    // Otherwise it stopped by itself. It starts again, and then says what is left.
    let is_unused = "EXISTS (SELECT 1 FROM agents a WHERE a.id = $1 AND reported = 'stopped')
        AND NOT EXISTS (SELECT 1 FROM active_sessions a WHERE a.agent_id = $1)";
    let mut change = pool.begin().await?;
    sqlx::query("SELECT 1 FROM sessions WHERE agent_id = $1 ORDER BY id FOR UPDATE")
        .bind(agent)
        .execute(&mut *change)
        .await?;
    let end = format!(
        "WITH ended AS (
             DELETE FROM session_commands c USING sessions s
             WHERE s.id = c.session_id AND s.agent_id = $1 AND on_purpose AND {is_unused}
             RETURNING session_id, c.id, command)
         UPDATE sessions s SET ended_commands = commands, ended_by = $2
         FROM (SELECT session_id, array_agg(command ORDER BY id) AS commands
             FROM ended GROUP BY session_id) all_ended
         WHERE s.id = session_id AND stopped_because IS NULL"
    );
    sqlx::query(sqlx::AssertSqlSafe(end))
        .bind(agent)
        .bind(Because::Unused)
        .execute(&mut *change)
        .await?;
    change.commit().await
}

#[derive(sqlx::FromRow)]
struct Ended {
    id: String,
    command: String,
    on_purpose: bool,
    /// Whether that was only because its daemon ended.
    with_daemon: bool,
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
            let ended = note_commands("$2");
            let stop = format!(
                "UPDATE sessions s SET stopping = true, stopped_because = $2,
                     {ended}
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

/// What ends if someone stops a session right now, in words. Those on purpose come first, because
/// nobody expects them to end with an agent at work.
pub async fn ends_with(change: &mut PgConnection, session: Uuid) -> sqlx::Result<Option<String>> {
    let commands: Option<Vec<String>> = sqlx::query_scalar(
        "SELECT array_agg(command ORDER BY NOT on_purpose, c.id)
         FROM session_commands c JOIN sessions s ON s.id = c.session_id
             JOIN agents a ON a.id = s.agent_id
         WHERE s.id = $1 AND NOT (on_purpose AND a.reported IS NOT DISTINCT FROM 'stopped')",
    )
    .bind(session)
    .fetch_one(change)
    .await?;
    Ok(commands.map(|all| name(&all)))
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
