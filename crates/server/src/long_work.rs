//! Tells people when an agent has worked for hours without them.
//!
//! Once a minute, this adds a minute to every session whose agent is at work. What its owner writes or
//! answers starts that anew. Agents, their daemons and hosts know nothing of it. ADR 0085 says why.

use std::{convert::Infallible, sync::Arc, time::Duration};

use serde::Serialize;
use sqlx::{PgConnection, PgPool};
use time::OffsetDateTime;
use tokio::time::{Instant, sleep};
use uuid::Uuid;

use crate::{
    bots::{Bots, owned::About},
    hosts::Hosts,
    identity::SignedIn,
    live::Live,
    phones::notifications::{self, Notifications},
};

const LOOK_EVERY: Duration = Duration::from_secs(60);
/// What one look counts at most. The computer may have slept since the last one.
const MOST_AT_ONCE: Duration = Duration::from_secs(120);
/// What people can choose. The database enforces the same.
pub const HOURS: std::ops::RangeInclusive<i32> = 1..=24;
const MOST_LISTED: i64 = 200;

#[derive(Clone)]
pub struct LongWork {
    pool: PgPool,
    hosts: Hosts,
    live: Arc<Live>,
    notifications: Notifications,
}

/// A session that people hear of now.
#[derive(sqlx::FromRow)]
pub struct Due {
    pub session: Uuid,
    pub hours: i32,
}

/// One whose owner heard of it, and whose agent still goes on.
#[derive(sqlx::FromRow, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GoesOn {
    session_id: Uuid,
    title: String,
    machine_name: String,
    hours: i32,
    /// Another one each time that they hear of it.
    #[serde(with = "time::serde::rfc3339")]
    told_at: OffsetDateTime,
    #[serde(skip)]
    of_bot: bool,
    /// Set if it is a session of one of their bots.
    #[sqlx(skip)]
    #[serde(skip_serializing_if = "Option::is_none")]
    bot: Option<About>,
}

/// The owner of a session did something there, so the time starts anew. In a session of a bot, anyone who may
/// write there does that. The session is locked. Never call this for what an agent or the server does in their
/// place.
pub async fn begin_anew(change: &mut PgConnection, session: Uuid) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO session_work (session_id) VALUES ($1)
         ON CONFLICT (session_id) DO UPDATE SET seconds = 0, told = 0, told_at = NULL",
    )
    .bind(session)
    .execute(&mut *change)
    .await?;
    // Whoever holds one of these right now deletes it, such as for a phone that is signed out.
    sqlx::query(
        "DELETE FROM phones_to_tell WHERE (sign_in_id, session_id) IN (
             SELECT sign_in_id, session_id FROM phones_to_tell
             WHERE session_id = $1 FOR UPDATE SKIP LOCKED)",
    )
    .bind(session)
    .execute(change)
    .await?;
    Ok(())
}

impl LongWork {
    pub fn new(pool: PgPool, hosts: Hosts, live: Arc<Live>, notifications: Notifications) -> Self {
        Self {
            pool,
            hosts,
            live,
            notifications,
        }
    }

    /// After how many hours someone hears of it, or nothing if they never do.
    pub async fn hours(&self, of: &SignedIn) -> sqlx::Result<Option<i32>> {
        sqlx::query_scalar("SELECT long_work_hours FROM users WHERE id = $1")
            .bind(of.user_id)
            .fetch_one(&self.pool)
            .await
    }

    /// Also counts for agents that are at work.
    pub async fn choose(&self, by: &SignedIn, hours: Option<i32>) -> sqlx::Result<()> {
        sqlx::query("UPDATE users SET long_work_hours = $2 WHERE id = $1")
            .bind(by.user_id)
            .bind(hours)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// The person's own sessions that they have heard of, as long as their agents go on, and those of `bots`
    /// that they may use. None if they don't want to hear of it any more.
    pub async fn going_on(&self, of: &SignedIn, bots: Option<&Bots>) -> sqlx::Result<Vec<GoesOn>> {
        let mut all: Vec<GoesOn> = sqlx::query_as(
            "SELECT s.id AS session_id, title, machine_name, w.told / 3600 AS hours, told_at,
                 s.owner_id <> u.id AS of_bot
             FROM sessions s JOIN session_work w ON w.session_id = s.id
                 JOIN users u ON u.id = $1 AND long_work_hours IS NOT NULL
             WHERE (s.owner_id = $1
                     OR $5 AND s.owner_id IN (SELECT b.id FROM bots b WHERE b.owner_id = $1))
                 AND w.told > 0
                 AND s.id IN (SELECT id FROM sessions_at_work
                     WHERE host_id = ANY($2) AND (NOT tries_again OR id = ANY($3)))
             ORDER BY w.told DESC, s.id LIMIT $4",
        )
        .bind(of.user_id)
        .bind(self.hosts.online())
        .bind(self.live.writing())
        .bind(MOST_LISTED)
        .bind(bots.is_some())
        .fetch_all(&self.pool)
        .await?;
        let Some(bots) = bots.filter(|_| all.iter().any(|one| one.of_bot)) else {
            return Ok(all);
        };
        let of_bots = all.iter().filter(|one| one.of_bot);
        let ids: Vec<Uuid> = of_bots.map(|one| one.session_id).collect();
        let mut whose = bots.whose(of, &ids).await?;
        all.retain_mut(|one| {
            one.bot = whose.remove(&one.session_id);
            !one.of_bot || one.bot.is_some()
        });
        Ok(all)
    }

    /// Counts for as long as the server runs. The time while it doesn't is lost, because nobody knows
    /// what agents did then.
    pub async fn count(self) -> Infallible {
        let mut last = Instant::now();
        loop {
            sleep(look_every()).await;
            let passed = last.elapsed();
            last = Instant::now();
            if let Err(error) = self.look(counts_for(passed)).await {
                tracing::warn!(%error, "can't count how long agents work");
            }
            // Also if nothing is new, because some may be left from before a restart.
            self.notifications.tell_long_work();
        }
    }

    async fn look(&self, seconds: i32) -> sqlx::Result<()> {
        let online = self.hosts.online();
        if online.is_empty() || self.hosts.are_closed().await? {
            return Ok(());
        }
        let mut change = self.pool.begin().await?;
        // Whoever holds a row right now sets it back or deletes it. So this never waits, and nobody waits
        // for this for long.
        let due: Vec<Due> = sqlx::query_as(
            "WITH counted AS (
                 UPDATE session_work w SET seconds = seconds + $1,
                     told = CASE WHEN is_due THEN seconds + $1 ELSE told END,
                     told_at = CASE WHEN is_due THEN now() ELSE told_at END
                 FROM (
                     SELECT session_id,
                         coalesce(seconds + $1 - told >= long_work_hours * 3600, false) AS is_due
                     FROM sessions_at_work s JOIN session_work ON session_id = s.id
                         -- What a bot's owner chose counts for the bot.
                         JOIN users u ON u.id = coalesce(
                             (SELECT b.owner_id FROM bots b WHERE b.id = s.owner_id), s.owner_id)
                     WHERE host_id = ANY($2) AND s.id <> ALL($3)
                         AND (NOT tries_again OR s.id = ANY($4))
                     FOR NO KEY UPDATE OF session_work SKIP LOCKED
                 ) found
                 WHERE w.session_id = found.session_id
                 RETURNING w.session_id, told, is_due)
             SELECT session_id AS session, told / 3600 AS hours FROM counted
             WHERE is_due ORDER BY told DESC, session_id",
        )
        .bind(seconds)
        .bind(online)
        .bind(self.live.in_line())
        .bind(self.live.writing())
        .fetch_all(&mut *change)
        .await?;
        notifications::note_long_work(&mut change, &due).await?;
        change.commit().await?;
        Ok(())
    }
}

/// Tests can't wait for hours. With this setting, the server looks every second, and each look counts for
/// that many seconds.
#[cfg(debug_assertions)]
fn faster() -> Option<i32> {
    std::env::var("SWARM_TEST_LONG_WORK").ok()?.parse().ok()
}

#[cfg(not(debug_assertions))]
fn faster() -> Option<i32> {
    None
}

fn look_every() -> Duration {
    faster().map_or(LOOK_EVERY, |_| Duration::from_secs(1))
}

fn counts_for(passed: Duration) -> i32 {
    faster().unwrap_or_else(|| passed.min(MOST_AT_ONCE).as_secs_f64().round() as i32)
}
