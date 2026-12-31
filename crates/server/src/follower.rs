//! Everything that happens in a session, for a page that is open.

use std::collections::VecDeque;

use futures_util::TryStreamExt;
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::sync::broadcast::{Receiver, error::RecvError};
use uuid::Uuid;

use crate::{
    agents::Agents,
    live::{Told, line},
};

const ENTRIES_AT_ONCE: i64 = 200;
/// In bytes, and the last entry can go over it. Ordinary ones stay below it.
const MOST_AT_ONCE: usize = 32 * 1024 * 1024;

/// Someone who follows a session.
pub struct Follower {
    pool: PgPool,
    agents: Agents,
    session: Uuid,
    updates: Receiver<Told>,
    /// What was being written when the updates began. Follows what is saved.
    writing: Option<String>,
    after: i64,
    /// The database may have more, up to this number.
    until: Option<i64>,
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
            until: Some(i64::MAX),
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
            if let Some(until) = self.until {
                let mut saved = sqlx::query_as::<_, (i64, Value)>(
                    "SELECT number, entry FROM session_entries
                     WHERE session_id = $1 AND number > $2 AND number <= $3
                     ORDER BY number LIMIT $4",
                )
                .bind(self.session)
                .bind(self.after)
                .bind(until)
                .bind(ENTRIES_AT_ONCE)
                .fetch(&self.pool);
                let (mut found, mut size) = (0, 0);
                while size < MOST_AT_ONCE
                    && let Some((number, entry)) = saved.try_next().await.ok()?
                {
                    let line = line(Some(number), entry);
                    (found, size) = (found + 1, size + line.len());
                    self.after = number;
                    self.lines.push_back(line);
                }
                drop(saved);
                // Its owner may have deleted it just now.
                sqlx::query("SELECT 1 FROM sessions WHERE id = $1")
                    .bind(self.session)
                    .fetch_optional(&self.pool)
                    .await
                    .ok()??;
                if found < ENTRIES_AT_ONCE && size < MOST_AT_ONCE {
                    self.until = None;
                    if !self.ready {
                        self.ready = true;
                        self.lines.push_back(line(None, json!({ "type": "ready" })));
                    }
                    self.lines.extend(self.writing.take());
                }
                continue;
            }
            match self.updates.recv().await {
                Ok(Told { number, line }) => {
                    if let Some(number) = number {
                        if number <= self.after {
                            continue;
                        }
                        // Another one is still on its way, or this one is only in the database. What
                        // comes after it waits here, so that everything keeps its order.
                        if number > self.after + 1 || line.is_none() {
                            self.until = Some(number);
                            continue;
                        }
                        self.after = number;
                    }
                    match line {
                        Some(line) => self.lines.push_back(line.to_string()),
                        // A large part of a text that nobody has saved yet.
                        None => self.look_again(),
                    }
                }
                Err(RecvError::Lagged(_)) => self.look_again(),
                Err(RecvError::Closed) => return None,
            }
        }
    }

    /// Leaves out the updates that still wait, because they are saved, or in what is being written.
    fn look_again(&mut self) {
        let (writing, updates) = self.agents.live().watch(self.session);
        (self.writing, self.updates) = (Some(writing), updates);
        self.until = Some(i64::MAX);
    }
}
