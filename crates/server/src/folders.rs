//! Deletes the folders that sessions leave in sandboxes they shared. That waits until the
//! sandbox runs, and until the agent daemon has ended everything that could still write there.

use std::{
    collections::HashSet,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use anyhow::{Context, anyhow, bail};
use sqlx::{PgConnection, PgPool};
use swarm_protocol::{
    streams,
    v1::{End, HelperReply, HelperRequest, Remove, helper_reply, helper_request::Body},
};
use tokio::time::{sleep, timeout};
use uuid::Uuid;

use crate::{commands::short, hosts::Hosts};

/// Some have hundreds of thousands of files.
const TIME_LIMIT: Duration = Duration::from_secs(10 * 60);
const TRY_AGAIN_AFTER: Duration = Duration::from_secs(60);

#[derive(Clone)]
pub struct Folders(Arc<Inner>);

struct Inner {
    pool: PgPool,
    hosts: Hosts,
    /// The sessions whose folders go right now, or failed to just before.
    busy: Mutex<HashSet<Uuid>>,
}

#[derive(sqlx::FromRow)]
struct Left {
    session_id: Uuid,
    sandbox_id: Uuid,
    owner_id: Uuid,
}

/// Remembers the folder of a session as part of the change that deletes it.
pub async fn leave(change: &mut PgConnection, sandbox: Uuid, session: Uuid) -> sqlx::Result<()> {
    sqlx::query("INSERT INTO left_folders (sandbox_id, session_id) VALUES ($1, $2)")
        .bind(sandbox)
        .bind(session)
        .execute(change)
        .await?;
    Ok(())
}

impl Folders {
    pub fn new(pool: PgPool, hosts: Hosts) -> Self {
        Self(Arc::new(Inner {
            pool,
            hosts,
            busy: Mutex::default(),
        }))
    }

    /// Starts on everything that can go from this host by now.
    pub async fn look(&self, host: Uuid) -> sqlx::Result<()> {
        let left: Vec<Left> = sqlx::query_as(
            "SELECT session_id, sandbox_id, owner_id
             FROM left_folders l JOIN sandboxes b ON b.id = sandbox_id
                 JOIN machines m ON m.id = b.machine_id
             WHERE host_id = $1 AND wanted = 'running' AND reported = 'running'
                 AND NOT EXISTS (SELECT 1 FROM deleted_sessions d WHERE d.id = session_id)",
        )
        .bind(host)
        .fetch_all(&self.0.pool)
        .await?;
        for left in left {
            if !self.0.busy().insert(left.session_id) {
                continue;
            }
            let inner = self.0.clone();
            tokio::spawn(async move {
                if let Err(error) = inner.delete(host, &left).await {
                    let error = format!("{error:#}");
                    tracing::warn!(sandbox = %left.sandbox_id, error, "can't delete a folder yet");
                    sleep(TRY_AGAIN_AFTER).await;
                }
                inner.busy().remove(&left.session_id);
            });
        }
        Ok(())
    }
}

impl Inner {
    fn busy(&self) -> MutexGuard<'_, HashSet<Uuid>> {
        self.busy.lock().unwrap_or_else(PoisonError::into_inner)
    }

    async fn delete(&self, host: Uuid, left: &Left) -> anyhow::Result<()> {
        let name = left.session_id.to_string();
        // A clone may still be ending. The agent daemon doesn't know about those.
        let groups = vec![name.clone()];
        self.ask(host, left, Body::End(End { groups })).await?;
        let remove = Remove {
            path: name,
            recursive: true,
            may_be_missing: true,
        };
        self.ask(host, left, Body::Remove(remove)).await?;
        sqlx::query("DELETE FROM left_folders WHERE session_id = $1")
            .bind(left.session_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    async fn ask(&self, host: Uuid, left: &Left, body: Body) -> anyhow::Result<()> {
        let opened = self
            .hosts
            .open_sandbox(host, left.sandbox_id, left.owner_id, false);
        let mut stream = opened.await.map_err(anyhow::Error::msg)?;
        let answer = async {
            streams::write(&mut stream, &HelperRequest { body: Some(body) }).await?;
            streams::read::<HelperReply>(&mut stream).await
        };
        let answer = timeout(TIME_LIMIT, answer)
            .await
            .context("it took too long")??;
        match answer.body {
            Some(helper_reply::Body::Done(_)) => Ok(()),
            Some(helper_reply::Body::Problem(problem)) => bail!(short(&problem)),
            _ => Err(anyhow!("the helper answered something else")),
        }
    }
}
