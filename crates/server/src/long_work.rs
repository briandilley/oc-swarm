//! Tells people when an agent has worked for hours without them.
//!
//! Once a minute, this adds a minute to every session whose agent is at work. What its owner writes or
//! answers starts that anew. Agents, their daemons and hosts know nothing of it. ADR 0085 says why.

use std::{convert::Infallible, sync::Arc, time::Duration};

use sqlx::{PgConnection, PgPool};
use tokio::time::{Instant, sleep};
use uuid::Uuid;

use crate::{hosts::Hosts, live::Live};

const LOOK_EVERY: Duration = Duration::from_secs(60);
/// What one look counts at most. The computer may have slept since the last one.
const MOST_AT_ONCE: Duration = Duration::from_secs(120);

#[derive(Clone)]
pub struct LongWork {
    pool: PgPool,
    hosts: Hosts,
    live: Arc<Live>,
}

/// The owner of a session did something there, so the time starts anew. Their session is locked. Never
/// call this for what an agent or the server does in their place.
pub async fn begin_anew(change: &mut PgConnection, session: Uuid) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO session_work (session_id) VALUES ($1)
         ON CONFLICT (session_id) DO UPDATE SET seconds = 0, told = 0, told_at = NULL",
    )
    .bind(session)
    .execute(change)
    .await?;
    Ok(())
}

impl LongWork {
    pub fn new(pool: PgPool, hosts: Hosts, live: Arc<Live>) -> Self {
        Self { pool, hosts, live }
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
        }
    }

    async fn look(&self, seconds: i32) -> sqlx::Result<()> {
        let online = self.hosts.online();
        if online.is_empty() || self.hosts.are_closed().await? {
            return Ok(());
        }
        // Whoever holds a row right now sets it back or deletes it. So this never waits, and nobody ever
        // waits for this for long.
        sqlx::query(
            "UPDATE session_work w SET seconds = seconds + $1,
                 told = CASE WHEN is_due THEN seconds + $1 ELSE told END,
                 told_at = CASE WHEN is_due THEN now() ELSE told_at END
             FROM (
                 SELECT session_id,
                     coalesce(seconds + $1 - told >= long_work_hours * 3600, false) AS is_due
                 FROM sessions_at_work s JOIN session_work ON session_id = s.id
                     JOIN users u ON u.id = owner_id
                 WHERE host_id = ANY($2) AND s.id <> ALL($3)
                 FOR NO KEY UPDATE OF session_work SKIP LOCKED
             ) found
             WHERE w.session_id = found.session_id",
        )
        .bind(seconds)
        .bind(online)
        .bind(self.live.in_line())
        .execute(&self.pool)
        .await?;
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
