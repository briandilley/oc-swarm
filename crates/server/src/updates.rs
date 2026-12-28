//! When agent daemons change to another program. The worker does that at once when it is told to, so
//! everything about people's work is decided here.
//!
//! All sessions of a person on a host share one daemon. It changes when none of their agents works,
//! asks something or left a command running, see the view `agent_ties`. While others work, new
//! prompts to idle sessions wait for up to 10 minutes, so that a busy person's daemon changes too,
//! see the view `held_agents`.
//! If that isn't enough, they go to the old one, and it is tried again later.

use std::{convert::Infallible, time::Duration};

use sqlx::PgConnection;
use swarm_protocol::v1::{DaemonProgram, SandboxReport, sandbox_report::Status};
use tokio::time::sleep;
use uuid::Uuid;

use crate::{hosts::lock_host, sessions::Sessions};

const LOOK_EVERY: Duration = Duration::from_secs(5);
/// As much as administrators read of why a program didn't work.
const LONGEST_PROBLEM: usize = 500;

/// Daemons `a` on a host `h` that should change to `t`, and could right now. They change one after the
/// other, and if one fails, the others wait for an administrator too. So a mistake that only shows
/// with real conversations reaches one person on each host.
const DUE: &str =
    "FROM agents a JOIN hosts h ON h.id = a.host_id JOIN host_targets t ON t.id = h.id
    WHERE t.ready AND a.wanted_program IS DISTINCT FROM t.program
        AND NOT EXISTS (SELECT 1 FROM agents o WHERE o.host_id = h.id
            AND (o.failed_program = t.runs_then
                OR o.id <> a.id AND o.changing_since > now() - interval '3 minutes'))";

impl Sessions {
    /// Has the daemons on a host change while it is connected.
    pub async fn update_always(&self, host: Uuid) -> Infallible {
        let mut changes = self.sandboxes.hosts.changes();
        let mut done = self.agents.done();
        loop {
            changes.borrow_and_update();
            done.borrow_and_update();
            if let Err(error) = self.update(host).await {
                tracing::warn!(%host, %error, "can't look which agent daemons can change");
            }
            tokio::select! {
                _ = changes.changed() => {}
                _ = done.changed() => {}
                () = sleep(LOOK_EVERY) => {}
            }
        }
    }

    async fn update(&self, host: Uuid) -> sqlx::Result<()> {
        if self.sandboxes.hosts.are_closed().await? {
            return Ok(());
        }
        let query = format!("SELECT a.id {DUE} AND h.id = $1 ORDER BY a.id");
        let due: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(query))
            .bind(host)
            .fetch_all(&self.pool)
            .await?;
        let mut changed = false;
        for agent in due {
            changed |= self.change_one(host, agent).await?;
        }
        if changed {
            self.sandboxes.hosts.sync(host);
        }
        Ok(())
    }

    /// Returns whether this daemon has to change now. Otherwise some of its prompts may wait.
    async fn change_one(&self, host: Uuid, agent: Uuid) -> sqlx::Result<bool> {
        let mut change = self.pool.begin().await?;
        // In the order in which everyone locks them. A prompt that is just being sent is seen below,
        // and all others wait for this, see `Inner::deliver`.
        lock_host(&mut change, host).await?;
        for query in [
            "SELECT 1 FROM agents WHERE id = $1 FOR NO KEY UPDATE",
            "SELECT 1 FROM sessions WHERE agent_id = $1 ORDER BY id FOR UPDATE",
        ] {
            sqlx::query(query).bind(agent).execute(&mut *change).await?;
        }
        let query = format!(
            "UPDATE agents SET wanted_program = due.program, held_since = NULL,
                 changing_since = CASE WHEN reported = 'running' THEN now() END,
                 failed_program = NULL, program_problem = ''
             FROM (SELECT a.id, t.program {DUE} AND a.id = $1) due JOIN agent_ties USING (id)
             WHERE agents.id = due.id AND NOT works AND NOT waits"
        );
        let changed = sqlx::query(sqlx::AssertSqlSafe(query))
            .bind(agent)
            .execute(&mut *change)
            .await?;
        if changed.rows_affected() == 0 {
            // Waiting only helps if nothing else is in the way for longer. After an hour, it is worth
            // another try.
            let query = format!(
                "UPDATE agents SET held_since = now()
                 FROM (SELECT a.id {DUE} AND a.id = $1) due JOIN agent_ties USING (id)
                 WHERE agents.id = due.id AND works AND NOT waits
                     AND (held_since IS NULL OR held_since < now() - interval '1 hour')"
            );
            sqlx::query(sqlx::AssertSqlSafe(query))
                .bind(agent)
                .execute(&mut *change)
                .await?;
        }
        change.commit().await?;
        Ok(changed.rows_affected() > 0)
    }
}

/// Saves what a daemon runs, and how changing to another program went.
pub async fn report(
    change: &mut PgConnection,
    host: Uuid,
    agent: Uuid,
    told: &DaemonProgram,
) -> sqlx::Result<()> {
    if told.sha256.len() != 32 {
        return Ok(());
    }
    // The database can't store that character, and would refuse the whole report.
    let problem = told.problem.chars().filter(|&one| one != '\0');
    let problem: String = problem.take(LONGEST_PROBLEM).collect();
    // It answers what it was told last. Anything else is about an earlier choice.
    sqlx::query(
        "UPDATE agents a SET program = $3,
             changing_since = CASE WHEN NOT failed AND wanted IS DISTINCT FROM $3
                 THEN changing_since END,
             -- What runs now doesn't count as failed any more.
             failed_program = CASE WHEN failed THEN $4 ELSE nullif(failed_program, $3) END,
             program_problem = CASE WHEN failed THEN $6
                 WHEN failed_program = $3 THEN '' ELSE program_problem END,
             -- It goes on with what it had.
             wanted_program = CASE WHEN failed
                 THEN (SELECT sha256 FROM agent_programs WHERE sha256 = $3)
                 ELSE a.wanted_program END
         FROM (
             SELECT o.id, sum AS wanted,
                 -- A host that refuses all others goes to its own without being asked.
                 coalesce(sum = $4 AND $4 <> $3 AND (only_own_program OR program_asked = $5),
                     false) AS failed
             FROM agents o JOIN hosts h ON h.id = host_id
                 CROSS JOIN LATERAL (SELECT CASE WHEN only_own_program THEN own_program_sum
                     ELSE coalesce(o.wanted_program, own_program_sum) END AS sum) wanted
         ) told
         WHERE a.id = $1 AND host_id = $2 AND told.id = a.id
             AND (program IS DISTINCT FROM $3 OR failed_program = $3
                 OR failed AND (failed_program, program_problem) IS DISTINCT FROM ($4, $6)
                 OR changing_since IS NOT NULL AND wanted = $3)",
    )
    .bind(agent)
    .bind(host)
    .bind(&told.sha256)
    .bind(&told.failed_sha256)
    .bind(told.asked)
    .bind(problem)
    .execute(change)
    .await?;
    Ok(())
}

/// Saves whether any program can run for a daemon. Unlike above, this counts whatever the daemon
/// should run by now, because its owner can't do anything until an administrator helps.
pub async fn report_start(
    change: &mut PgConnection,
    host: Uuid,
    agent: Uuid,
    report: &SandboxReport,
    told: &DaemonProgram,
) -> sqlx::Result<()> {
    let why = match report.status() {
        // Only what runs has a workspace. So its container is fine, and the programs aren't.
        Status::Failed if !report.workspace.is_empty() => told.problem.as_str(),
        Status::Running => "",
        // Nobody has tried again since.
        _ => return Ok(()),
    };
    let why = why.chars().filter(|&one| one != '\0');
    let why: String = why.take(LONGEST_PROBLEM).collect();
    sqlx::query(
        "UPDATE agents SET cant_start = $3 WHERE id = $1 AND host_id = $2 AND cant_start <> $3",
    )
    .bind(agent)
    .bind(host)
    .bind(why)
    .execute(change)
    .await?;
    Ok(())
}
