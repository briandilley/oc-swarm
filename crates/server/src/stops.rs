//! Every change that has agents stop, and the sandboxes that the swarm stops with them.
//!
//! A session keeps `stopping` until its agent daemon confirms it. If there is more than one
//! reason, its owner reads the one that says most about what they can do next:
//!
//! - A host that ended everything itself knows best, so its reason replaces any other.
//! - Losing access doesn't replace a reason that is there already.
//! - A daemon that started again only counts if nothing else stopped the agent.
//! - Owners know that they stopped it themselves, so that adds no reason and keeps an old one.
//!   Stopping its sandbox does add one, because its other sessions stop with it. `stopped_by` says
//!   who stopped it, see [`StoppedBy`].
//! - A session without its machine has ended, which says more than any of these.
//!
//! A new prompt takes both away, because the agent goes on. [`only_owner_continues`] says who may
//! write one.

use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use crate::{
    delegations::fail_without_access, plans::sign_out_without_access, sessions::Author,
    shared_previews,
};

/// For a change of sessions `s` whose agents stop or may have stopped. Notes what ends along with
/// them, those that they wait for first. `by` is where the statement has the [`Because`].
/// Use it before anything takes the commands from the list.
pub fn note_commands(by: &str) -> String {
    let running = "(SELECT array_agg(command ORDER BY on_purpose, c.id) FROM session_commands c
         WHERE c.session_id = s.id AND (NOT on_purpose OR NOT EXISTS (
             SELECT 1 FROM agents a WHERE a.id = s.agent_id AND reported = 'stopped')))";
    format!(
        "ended_commands = coalesce({running}, ended_commands),
         ended_by = CASE WHEN {running} IS NULL THEN ended_by ELSE {by} END"
    )
}

/// Why the swarm stopped an agent or a sandbox, if its owner didn't.
#[derive(Clone, Copy, sqlx::Type)]
#[sqlx(type_name = "text", rename_all = "lowercase")]
pub enum Because {
    /// The owner may not use the machine any more.
    Access,
    /// An administrator disconnected the host.
    Revoked,
    /// The host was without the server for too long, or restarted.
    Outage,
    /// The agent daemon started again. Doesn't happen to sandboxes, like the next three.
    Restart,
    /// The same, because its memory ran out.
    Memory,
    /// The owner stopped its sandbox.
    Owner,
    /// Its sandbox crashed and can't start again.
    Sandbox,
    /// The server was restored from a backup.
    Restored,
    /// A prompt waited too long for a place. Doesn't happen to sandboxes.
    Waited,
    /// Nobody answered the agent for so long that its sandbox went to sleep. The same.
    Unanswered,
    /// Nothing was heard of the agent for so long that its sandbox went to sleep. The same.
    Silent,
    /// The plan for several agents that its session belongs to ended. The same.
    Plan,
    /// A command that it waited for ran for too long. The same, and `ended_commands` has it.
    Command,
    /// Its AI connection was disconnected or signed out. The same.
    Connection,
    /// Sandboxes directly on the host were turned off, see `direct.rs`.
    Direct,
    /// Nobody needed its daemon any more. That only ends commands that it left there on purpose, so it
    /// is never why an agent stopped.
    Unused,
}

/// Who stopped an agent, unless the swarm did.
#[derive(Clone, Copy, PartialEq, Eq, sqlx::Type)]
#[sqlx(type_name = "text", rename_all = "lowercase")]
pub enum StoppedBy {
    /// Nothing but a prompt of theirs continues it.
    Owner,
    /// Their local agent, which may continue it too.
    Agent,
}

/// Stops the sandboxes of everyone who may no longer use the machine they are on, and the
/// agents that lost their machine or sandbox. Without this, an agent would go on asking its
/// AI service while its daemon runs for another session.
/// Also has their Claude logins deleted on hosts where no machine is left to them.
/// Call this with every change that takes access away, then [`crate::hosts::Hosts::sync_all`].
/// It also runs before a host gets its list, in case two changes just missed each other.
pub async fn stop_without_access(change: &mut PgConnection) -> sqlx::Result<()> {
    let stopped: Vec<Uuid> = sqlx::query_scalar(
        // One that sleeps has stopped already, but must not wake up again.
        "UPDATE sandboxes SET wanted = 'stopped', stopped_because = $1,
             reported = CASE WHEN wanted = 'stopped' THEN reported END, problem = '',
             asleep_since = NULL, awake_until = NULL, ended_programs = NULL
         WHERE id IN (
             SELECT id FROM sandboxes s
             WHERE (wanted = 'running' OR asleep_since IS NOT NULL) AND NOT EXISTS (
                 SELECT 1 FROM runners r
                 WHERE r.machine_id = s.machine_id AND r.user_id = s.owner_id)
             ORDER BY id FOR NO KEY UPDATE)
         RETURNING id",
    )
    .bind(Because::Access)
    .fetch_all(&mut *change)
    .await?;
    // All that this changes, at once and in this order. With some of them later, this and someone
    // else could wait for each other.
    let sessions: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM sessions one
         WHERE NOT stopping AND NOT lost AND agent_id IS NOT NULL
                 AND (sandbox_id = ANY($1) AND id IN (SELECT id FROM open_sessions)
                     OR id IN (SELECT id FROM working_sessions)
                         AND (NOT EXISTS (
                                 SELECT 1 FROM runners r
                                 WHERE r.machine_id = one.machine_id AND r.user_id = one.owner_id)
                             OR NOT EXISTS (
                                 SELECT 1 FROM sandboxes b
                                 WHERE b.id = one.sandbox_id AND wanted <> 'deleted')))
             OR waits_since IS NOT NULL AND NOT EXISTS (
                 SELECT 1 FROM runners r
                 WHERE r.machine_id = one.machine_id AND r.user_id = one.owner_id)
         ORDER BY id FOR UPDATE",
    )
    .bind(&stopped)
    .fetch_all(&mut *change)
    .await?;
    let ended = note_commands("$2");
    let stop = format!(
        "UPDATE sessions s SET working = false, helping = false, stopping = true,
             stopped_because = CASE WHEN unfinished THEN coalesce(stopped_because, $2)
                 ELSE stopped_because END,
             {ended}
         FROM (
             SELECT id, id IN (SELECT id FROM unfinished_sessions) AS unfinished FROM sessions
             WHERE id = ANY($3) AND NOT stopping AND NOT lost AND agent_id IS NOT NULL
                 AND (id IN (SELECT id FROM working_sessions)
                     OR sandbox_id = ANY($1) AND id IN (SELECT id FROM open_sessions))
         ) found
         WHERE found.id = s.id",
    );
    sqlx::query(sqlx::AssertSqlSafe(stop))
        .bind(&stopped)
        .bind(Because::Access)
        .bind(&sessions)
        .execute(&mut *change)
        .await?;
    // Nothing may start by itself once they have access again.
    sqlx::query(
        "UPDATE sessions s SET waits_since = NULL, waits_for = NULL
         WHERE id = ANY($1) AND waits_since IS NOT NULL AND NOT EXISTS (
             SELECT 1 FROM runners r
             WHERE r.machine_id = s.machine_id AND r.user_id = s.owner_id)",
    )
    .bind(&sessions)
    .execute(&mut *change)
    .await?;
    fail_without_access(change).await?;
    shared_previews::end_without_access(change).await?;
    sign_out_without_access(change).await
}

/// For a host that has stopped everything itself, or is about to. Prompts that wait for a place
/// still do after an outage or a restore, because nobody has started on them. Sandboxes that
/// sleep go on sleeping then, because nothing in them was stopped.
pub async fn stop_all_on(
    change: &mut PgConnection,
    host: Uuid,
    because: Because,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE sandboxes SET wanted = 'stopped', stopped_because = $2,
             reported = CASE WHEN wanted = 'stopped' THEN reported END, problem = '',
             asleep_since = NULL, awake_until = NULL, ended_programs = NULL
         WHERE id IN (
             SELECT s.id FROM sandboxes s JOIN machines m ON m.id = machine_id
             WHERE host_id = $1
                 AND (wanted = 'running' OR asleep_since IS NOT NULL AND $2 = 'revoked')
             ORDER BY s.id FOR NO KEY UPDATE OF s)",
    )
    .bind(host)
    .bind(because)
    .execute(&mut *change)
    .await?;
    // At once, also the lost ones, whose commands go below.
    sqlx::query(
        "SELECT 1 FROM sessions WHERE agent_id IN (SELECT id FROM agents WHERE host_id = $1)
         ORDER BY id FOR UPDATE",
    )
    .bind(host)
    .execute(&mut *change)
    .await?;
    // Their agents wait for another prompt too, instead of starting again. Those that were
    // working have to hear that, and still have to say what they did in the meantime. Nobody can
    // know which commands still ran when a backup was made.
    let ended = match because {
        Because::Restored => "ended_commands = NULL, ended_by = NULL".into(),
        _ => note_commands("$2"),
    };
    let stop = format!(
        "UPDATE sessions s SET working = false, helping = false,
             stopping = stopping OR at_work,
             stopped_because = CASE WHEN unfinished THEN $2 ELSE stopped_because END,
             {ended},
             waits_since = CASE WHEN $2 IN ('outage', 'restored') THEN waits_since END,
             waits_for = CASE WHEN $2 IN ('outage', 'restored') THEN waits_for END,
             active_at = least(active_at, now() - interval '1 day')
         FROM (
             SELECT id, id IN (SELECT id FROM working_sessions) AS at_work,
                 id IN (SELECT id FROM unfinished_sessions) AS unfinished
             FROM sessions
             WHERE agent_id IN (SELECT id FROM agents WHERE host_id = $1) AND NOT lost
         ) found
         WHERE found.id = s.id"
    );
    sqlx::query(sqlx::AssertSqlSafe(stop))
        .bind(host)
        .bind(because)
        .execute(&mut *change)
        .await?;
    // Otherwise their agent daemons would start again for commands that have ended.
    sqlx::query(
        "DELETE FROM session_commands WHERE session_id IN (
             SELECT id FROM sessions
             WHERE agent_id IN (SELECT id FROM agents WHERE host_id = $1))",
    )
    .bind(host)
    .execute(change)
    .await?;
    Ok(())
}

/// For a machine that is about to be removed, whose sandboxes go with it. Also stops agents
/// that seem idle, because a command in the background may wake them.
pub async fn stop_on_machine(change: &mut PgConnection, machine: Uuid) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE sessions SET stopping = true WHERE id IN (
             SELECT id FROM sessions
             WHERE machine_id = $1 AND id IN (SELECT id FROM open_sessions)
             ORDER BY id FOR UPDATE)",
    )
    .bind(machine)
    .execute(change)
    .await?;
    Ok(())
}

/// For sandboxes that were stopped or can't run any more. Without this, their agents would wait
/// for them. Also stops agents that seem idle, see above.
pub async fn stop_in_sandboxes(
    change: &mut PgConnection,
    sandboxes: &[Uuid],
    because: Because,
) -> sqlx::Result<()> {
    let ended = note_commands("$2");
    let stop = format!(
        "UPDATE sessions s SET working = false, helping = false, stopping = true,
             stopped_because = CASE WHEN unfinished THEN coalesce(stopped_because, $2)
                 ELSE stopped_because END,
             {ended}
         FROM (
             SELECT id, id IN (SELECT id FROM unfinished_sessions) AS unfinished FROM sessions
             WHERE sandbox_id = ANY($1) AND NOT stopping AND NOT lost AND agent_id IS NOT NULL
                 AND id IN (SELECT id FROM open_sessions UNION SELECT id FROM unfinished_sessions)
             ORDER BY id FOR UPDATE
         ) found
         WHERE found.id = s.id"
    );
    sqlx::query(sqlx::AssertSqlSafe(stop))
        .bind(sandboxes)
        .bind(because)
        .execute(change)
        .await?;
    Ok(())
}

/// Notes why an agent stops, if it has something to do, and which commands end with it. Its session
/// is locked, and [`stop_one`] stops it.
pub async fn note_reason(
    change: &mut PgConnection,
    session: Uuid,
    because: Because,
) -> sqlx::Result<()> {
    let ended = note_commands("$2");
    let note = format!(
        "UPDATE sessions s SET {ended},
             stopped_because = CASE WHEN id IN (SELECT id FROM unfinished_sessions)
                     OR EXISTS (SELECT 1 FROM session_prompts p WHERE p.session_id = s.id)
                 THEN coalesce(stopped_because, $2) ELSE stopped_because END
         WHERE id = $1"
    );
    sqlx::query(sqlx::AssertSqlSafe(note))
        .bind(session)
        .bind(because)
        .execute(change)
        .await?;
    Ok(())
}

/// Notes who stops an agent, if it has something to do. Otherwise it is just done, and anyone may
/// go on with it. Its session is locked, and this comes before its prompts are taken back.
pub async fn note_who(
    change: &mut PgConnection,
    session: Uuid,
    who: StoppedBy,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE sessions s SET stopped_by = CASE WHEN stopped_by = 'owner' THEN 'owner' ELSE $2 END
         WHERE id = $1 AND (stopped_by IS NOT NULL OR waits_since IS NOT NULL OR clone = 'waiting'
             OR id IN (SELECT id FROM unfinished_sessions)
             OR EXISTS (SELECT 1 FROM session_prompts p WHERE p.session_id = s.id)
             OR EXISTS (SELECT 1 FROM session_questions q
                 WHERE q.session_id = s.id AND answer IS NULL))",
    )
    .bind(session)
    .bind(who)
    .execute(change)
    .await?;
    Ok(())
}

/// What a stop is about that got lost on its way, and that a device sends once more. Whoever had a session go on
/// since then doesn't want it stopped.
pub struct Again {
    /// The number of the last entry that the device had when someone stopped the agent.
    pub seen: i64,
    /// The prompts that this device sent before. Only the newest one that arrived matters, so it may leave out older
    /// ones.
    pub prompts: Vec<Uuid>,
}

impl Again {
    /// Whether a person, or their local agent, wrote in a session after that. It has to be locked. What the device says
    /// only counts for this session, and what makes no sense there only means that fewer prompts came before the stop.
    pub async fn is_late(
        &self,
        change: &mut PgConnection,
        owner: Uuid,
        session: Uuid,
    ) -> sqlx::Result<bool> {
        // IDs of entries sort by when their prompts arrived. Agents of a plan can't undo a stop with their messages,
        // and prompts that were taken back don't have it go on. A session can have fewer entries than the device saw
        // after a restore.
        sqlx::query_scalar(
            r#"WITH own AS (
                 SELECT coalesce(max(entry_id COLLATE "C"), '') AS newest FROM prompt_ids
                 WHERE session_id = $1 AND owner_id = $2 AND id = ANY($3)
             ), had AS (
                 SELECT CASE WHEN $4 <= coalesce(max(number), 0) THEN $4 ELSE 0 END AS seen
                 FROM session_entries WHERE session_id = $1
             )
             SELECT EXISTS (SELECT 1 FROM session_prompts, own
                     WHERE session_id = $1 AND sender IS NULL AND id COLLATE "C" > newest)
                 OR EXISTS (SELECT 1 FROM session_entries e, own, had
                     WHERE session_id = $1 AND number > seen AND entry->>'type' = 'prompt'
                         AND NOT entry ? 'message' AND (entry->>'id') COLLATE "C" > newest
                         AND NOT EXISTS (SELECT 1 FROM session_entries d
                             WHERE d.session_id = $1 AND d.number > e.number
                                 AND d.entry->>'type' = 'dropped'
                                 AND d.entry->>'id' = e.entry->>'id'))"#,
        )
        .bind(session)
        .bind(owner)
        .bind(&self.prompts)
        .bind(self.seen)
        .fetch_one(change)
        .await
    }
}

/// Whether an agent has to leave a session to its owner. That is so after they
/// stopped it, and after any interruption. What their local agent stopped, it may continue itself.
pub async fn only_owner_continues(
    change: &mut PgConnection,
    session: Uuid,
    author: &Author,
) -> sqlx::Result<bool> {
    let its_own = match author {
        Author::Owner | Author::OwnerOfBot { .. } => return Ok(false),
        Author::LocalAgent => Some(StoppedBy::Agent),
        Author::Agent(_) => None,
    };
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM sessions
             WHERE id = $1 AND (stopped_because IS NOT NULL
                 OR stopped_by IS NOT NULL AND stopped_by IS DISTINCT FROM $2))",
    )
    .bind(session)
    .bind(its_own)
    .fetch_one(change)
    .await
}

/// For the owner of a session, which is locked. Does nothing if its agent daemon can't be
/// doing anything, such as before the first prompt.
pub async fn stop_one(change: &mut PgConnection, session: Uuid) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE sessions s SET stopping = stopping OR working OR helping
             OR EXISTS (SELECT 1 FROM session_prompts p WHERE p.session_id = s.id)
             OR id IN (SELECT id FROM open_sessions)
         WHERE id = $1",
    )
    .bind(session)
    .execute(change)
    .await?;
    Ok(())
}

/// For a session that an agent daemon ended by itself when it started again. So there is
/// nothing left to stop.
pub async fn stopped_by_restart(
    pool: &PgPool,
    session: Uuid,
    out_of_memory: bool,
) -> sqlx::Result<()> {
    let because = if out_of_memory {
        Because::Memory
    } else {
        Because::Restart
    };
    sqlx::query(
        "UPDATE sessions SET working = false, helping = false, stopped_because = $2
         WHERE id = $1 AND NOT stopping AND stopped_because IS NULL",
    )
    .bind(session)
    .bind(because)
    .execute(pool)
    .await?;
    Ok(())
}

/// An agent daemon has confirmed it, and the server has everything that happened before. If the
/// agent had read a prompt but not started, nothing else says that it doesn't work any more.
pub async fn has_stopped(pool: &PgPool, session: Uuid) -> sqlx::Result<()> {
    sqlx::query("UPDATE sessions SET stopping = false, working = false WHERE id = $1")
        .bind(session)
        .execute(pool)
        .await?;
    Ok(())
}
