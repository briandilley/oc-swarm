//! Everything that happens in a session, for a page that is open.

use std::collections::VecDeque;

use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::sync::broadcast::{Receiver, error::RecvError};
use uuid::Uuid;

use crate::{agents::Agents, live::Update};

const ENTRIES_AT_ONCE: i64 = 200;

/// Someone who follows a session.
pub struct Follower {
    pool: PgPool,
    agents: Agents,
    session: Uuid,
    updates: Receiver<Update>,
    /// What was being written when the updates began. Follows what is saved.
    writing: Option<Update>,
    after: i64,
    /// There may be more in the database.
    behind: bool,
    /// Has said that it is up to date.
    ready: bool,
    lines: VecDeque<String>,
}

impl Follower {
    /// Begins after an entry.
    pub fn new(pool: PgPool, agents: Agents, session: Uuid, after: i64) -> Self {
        // Before reading what is saved, so that nothing falls in between.
        let (writing, updates) = agents.live().watch(session);
        Self {
            pool,
            agents,
            session,
            updates,
            writing: Some(writing),
            after,
            behind: true,
            ready: false,
            lines: VecDeque::new(),
        }
    }

    /// The next line, or nothing if the session is gone.
    pub async fn next(mut self) -> Option<(String, Self)> {
        loop {
            if let Some(line) = self.lines.pop_front() {
                return Some((line, self));
            }
            if self.behind {
                let saved: Vec<(i64, Value)> = sqlx::query_as(
                    "SELECT number, entry FROM session_entries
                     WHERE session_id = $1 AND number > $2 ORDER BY number LIMIT $3",
                )
                .bind(self.session)
                .bind(self.after)
                .bind(ENTRIES_AT_ONCE)
                .fetch_all(&self.pool)
                .await
                .ok()?;
                // Its owner may have deleted it just now.
                sqlx::query("SELECT 1 FROM sessions WHERE id = $1")
                    .bind(self.session)
                    .fetch_optional(&self.pool)
                    .await
                    .ok()??;
                self.behind = saved.len() as i64 == ENTRIES_AT_ONCE;
                for (number, entry) in saved {
                    self.after = number;
                    self.lines.push_back(line(Some(number), entry));
                }
                if !self.behind && !self.ready {
                    self.ready = true;
                    self.lines.push_back(line(None, json!({ "type": "ready" })));
                }
                if !self.behind
                    && let Some(writing) = self.writing.take()
                {
                    self.lines.push_back(line(None, writing.entry));
                }
                continue;
            }
            match self.updates.recv().await {
                Ok(Update { number, entry }) => {
                    if let Some(number) = number {
                        if number <= self.after {
                            continue;
                        }
                        // Another one is still on its way.
                        if number > self.after + 1 {
                            self.behind = true;
                            continue;
                        }
                        self.after = number;
                    }
                    self.lines.push_back(line(number, entry));
                }
                Err(RecvError::Lagged(_)) => {
                    let (writing, updates) = self.agents.live().watch(self.session);
                    (self.writing, self.updates) = (Some(writing), updates);
                    self.behind = true;
                }
                Err(RecvError::Closed) => return None,
            }
        }
    }
}

fn line(number: Option<i64>, mut entry: Value) -> String {
    if let Some(number) = number {
        entry["number"] = number.into();
    }
    format!("{entry}\n")
}
