//! What people choose for a session that goes on: another model, or another AI connection.
//!
//! OpenCode picks the model again for every step of a turn. So a choice waits here until the
//! agent has nothing to do and gets its next prompt. Until then, the session keeps its AI
//! connection, with everything that its agent daemon needs for that.

use serde_json::json;
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use crate::{
    agent_models,
    history::{add_entry, lock_session},
    live::Update,
    plans,
    redact::Keys,
    repositories::DISCONNECTED as NOT_CLONED,
    sandboxes::Denied,
    session::Row,
    sessions::{drop_unsent, take_back},
};

const CHOSEN_MEANWHILE: &str = "Another model was chosen for this session in the meantime. Look at \
    it, and choose again if you want a different one.";
const AT_LIMIT: &str = "This session's ChatGPT plan has reached a limit, so its model can't be \
    changed right now. Send your prompt again later.";
const IN_PLAN: &str = "This session belongs to a plan for agents that still runs, with the model \
    that you approved. End the plan first to change it.";
const AT_CLAUDE_LIMIT: &str = "This session's Claude plan has reached its limit, so it can't change \
    to another Claude plan right now. Wait until the limit ends, or choose an API key or a ChatGPT \
    plan.";
const DISCONNECTED: &str = "The AI connection that you chose for this was disconnected, so the \
    agent never read it.";

/// A model with one of the person's AI connections.
#[derive(Clone, Copy, PartialEq)]
pub struct Choice<'a> {
    pub connection: Uuid,
    pub model: &'a str,
}

/// Why no session on this machine can go on with it, if that is known.
pub async fn why_not(
    change: &mut PgConnection,
    of: Choice<'_>,
    machine: Uuid,
    host: Uuid,
) -> sqlx::Result<Option<String>> {
    if let Some(reason) = plans::why_not(change, of.connection, host).await? {
        return Ok(Some(reason));
    }
    agent_models::why_not(change, of.connection, of.model, machine).await
}

#[derive(sqlx::FromRow)]
struct Now {
    ai_connection_id: Option<Uuid>,
    model: String,
    choices: i32,
    next_connection_id: Option<Uuid>,
    next_model: Option<String>,
    busy: bool,
}

impl Now {
    fn current(&self) -> Option<Choice<'_>> {
        self.ai_connection_id.map(|connection| Choice {
            connection,
            model: &self.model,
        })
    }

    /// What its next prompt gets.
    fn latest(&self) -> Option<Choice<'_>> {
        let next = self.next_connection_id.zip(self.next_model.as_deref());
        next.map(|(connection, model)| Choice { connection, model })
            .or(self.current())
    }
}

/// Has a session go on with something else. The person and the chosen AI connection have to be
/// locked, and it has to be theirs. `seen` is how many choices a device saw. Without that, it
/// only works if the session can't go on as it is. Returns what to show on open pages.
pub async fn choose(
    change: &mut PgConnection,
    session: &Row,
    chosen: Choice<'_>,
    seen: Option<i32>,
) -> sqlx::Result<Result<Vec<Update>, Denied>> {
    // First, or this could still see a choice that was just used.
    lock_session(change, session.id).await?;
    let now: Option<Now> = sqlx::query_as(
        "SELECT s.ai_connection_id, s.model, choices, n.ai_connection_id AS next_connection_id,
             n.model AS next_model, working OR helping AS busy
         FROM sessions s LEFT JOIN next_models n ON n.session_id = s.id
         WHERE s.id = $1",
    )
    .bind(session.id)
    .fetch_optional(&mut *change)
    .await?;
    let Some(now) = now else {
        return Ok(Err(Denied::Missing));
    };
    let latest = now.latest();
    let unusable = session.unusable_plan();
    let is_stuck =
        session.model_gone || latest.is_none_or(|latest| unusable == Some(latest.connection));
    match seen {
        // Its answer got lost, or it arrived twice.
        Some(seen) if seen.checked_add(1) == Some(now.choices) && latest == Some(chosen) => {
            return Ok(Ok(Vec::new()));
        }
        // Unless it can't go on at all.
        _ if session.delegation_runs
            && !session.model_gone
            && latest.is_some_and(|one| session.signed_out_plan() != Some(one.connection)) =>
        {
            return Ok(Denied::unavailable(IN_PLAN));
        }
        Some(seen) if seen != now.choices => return Ok(Denied::unavailable(CHOSEN_MEANWHILE)),
        Some(_) if session.is_at_chatgpt_limit() => return Ok(Denied::unavailable(AT_LIMIT)),
        None if !is_stuck => {
            return Ok(Denied::unavailable("This session has an AI connection."));
        }
        _ => {}
    }
    if latest == Some(chosen) {
        return Ok(Ok(Vec::new()));
    }
    if leaves_a_claude_limit(change, session.id, &now, chosen.connection).await? {
        return Ok(Denied::unavailable(AT_CLAUDE_LIMIT));
    }
    sqlx::query("UPDATE sessions SET choices = choices + 1 WHERE id = $1")
        .bind(session.id)
        .execute(&mut *change)
        .await?;
    if now.current() == Some(chosen) {
        sqlx::query("DELETE FROM next_models WHERE session_id = $1")
            .bind(session.id)
            .execute(&mut *change)
            .await?;
        return Ok(Ok(Vec::new()));
    }
    sqlx::query(
        "INSERT INTO next_models (session_id, ai_connection_id, model) VALUES ($1, $2, $3)
         ON CONFLICT (session_id) DO UPDATE
             SET ai_connection_id = excluded.ai_connection_id, model = excluded.model",
    )
    .bind(session.id)
    .bind(chosen.connection)
    .bind(chosen.model)
    .execute(&mut *change)
    .await?;
    let current = now.ai_connection_id;
    // Nothing goes on with the one from before, so there is nothing to wait for.
    if current.is_none() || current == unusable && !now.busy {
        return Ok(Ok(change_now(change, session.id).await?));
    }
    Ok(Ok(Vec::new()))
}

/// Whether a session would get around the limit of its Claude plan with another one. That counts
/// for the plan that it has and for the one that it was about to get. What counts is the login on
/// its own host, because that is the one it uses. See ADR 0049.
async fn leaves_a_claude_limit(
    change: &mut PgConnection,
    session: Uuid,
    now: &Now,
    chosen: Uuid,
) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM usable_plans
                 WHERE plan_id IN ($1, $2) AND plan_id <> $3 AND provider = 'claude-plan'
                     AND agent_id = (SELECT agent_id FROM sessions WHERE id = $4)
                     AND limited_until IS NOT NULL)
             AND EXISTS (SELECT 1 FROM ai_connections
                 WHERE id = $3 AND provider = 'claude-plan')",
    )
    .bind(now.ai_connection_id)
    .bind(now.next_connection_id)
    .bind(chosen)
    .bind(session)
    .fetch_one(change)
    .await
}

/// The sessions in an agent daemon that wait to go on with another model, and can do so now.
const READY: &str = "SELECT s.id, n.ai_connection_id, EXISTS (SELECT 1 FROM session_entries e
             WHERE e.session_id = s.id AND source IS NOT NULL) AS begun
         FROM sessions s JOIN next_models n ON n.session_id = s.id
             JOIN active_sessions a ON a.id = s.id JOIN sandboxes b ON b.id = s.sandbox_id
         WHERE s.agent_id = $1 AND ($2::uuid IS NULL OR s.id = $2)
             AND NOT working AND NOT helping AND NOT stopping AND NOT behind
             AND waits_since IS NULL
             AND coalesce(clone, 'done') = 'done'
             AND b.wanted = 'running' AND b.reported = 'running'
             AND EXISTS (SELECT 1 FROM session_prompts p WHERE p.session_id = s.id)
             AND NOT EXISTS (SELECT 1 FROM session_prompts p WHERE p.session_id = s.id AND sent)";

/// Whether a session has a prompt that waits for its agent, to go on with another model.
pub async fn is_waiting(pool: &PgPool, session: Uuid) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM next_models n JOIN session_prompts USING (session_id)
             WHERE session_id = $1)",
    )
    .bind(session)
    .fetch_one(pool)
    .await
}

/// Changes the model of every session in an agent daemon that is about to get its next prompt.
/// `is_quiet` says whether one that has begun is known to do nothing, and won't start by itself
/// in a moment. Returns what to show on open pages of each.
pub async fn change_ready(
    pool: &PgPool,
    agent: Uuid,
    is_quiet: impl Fn(Uuid) -> bool,
) -> sqlx::Result<Vec<(Uuid, Vec<Update>)>> {
    let ready: Vec<(Uuid, Uuid, bool)> = sqlx::query_as(READY)
        .bind(agent)
        .bind(None::<Uuid>)
        .fetch_all(pool)
        .await?;
    let mut changed = Vec::new();
    for (session, connection, begun) in ready {
        if begun && !is_quiet(session) {
            continue;
        }
        let mut change = pool.begin().await?;
        // Before the session, like everywhere else. Using it locks it too, and by then someone who
        // disconnects it could wait for the session.
        sqlx::query("SELECT 1 FROM ai_connections WHERE id = $1 FOR SHARE")
            .bind(connection)
            .execute(&mut *change)
            .await?;
        lock_session(&mut change, session).await?;
        let still: Option<(Uuid, Uuid, bool)> = sqlx::query_as(READY)
            .bind(agent)
            .bind(session)
            .fetch_optional(&mut *change)
            .await?;
        // If its owner chose another one meanwhile, that isn't locked. It gets its turn soon.
        if still.is_none_or(|(_, now, _)| now != connection) {
            continue;
        }
        let added = change_now(&mut change, session).await?;
        change.commit().await?;
        changed.push((session, added));
    }
    Ok(changed)
}

/// Gives a session what was chosen for it, if anything was. Both have to be locked. Says so in its
/// history once the agent has done something there.
async fn change_now(change: &mut PgConnection, session: Uuid) -> sqlx::Result<Vec<Update>> {
    let changed: Option<(String, String, bool)> = sqlx::query_as(
        "WITH next AS (DELETE FROM next_models WHERE session_id = $1 RETURNING *)
         UPDATE sessions s SET ai_connection_id = c.id, model = next.model
         FROM next JOIN ai_connections c ON c.id = next.ai_connection_id
         WHERE s.id = $1
         RETURNING shown_model(s.owner_id, s.model), c.name, EXISTS (SELECT 1 FROM session_entries e
             WHERE e.session_id = s.id AND source IS NOT NULL)",
    )
    .bind(session)
    .fetch_optional(&mut *change)
    .await?;
    let Some((model, connection, true)) = changed else {
        return Ok(Vec::new());
    };
    let entry = json!({ "type": "model", "model": model, "connection": connection });
    let added = add_entry(change, session, None, entry).await?;
    Ok(added.into_iter().collect())
}

/// Forgets every choice of an AI connection that is about to go, or only those in one agent daemon
/// if a plan loses its login there. Prompts that waited for it are taken back, because they were
/// never meant for the one from before. So is their place in the line, if they waited for one. Both
/// the connection and the sessions have to be locked. Returns what to show on open pages of each.
pub async fn forget(
    change: &mut PgConnection,
    connection: Uuid,
    only_in: Option<Uuid>,
    keys: &Keys,
) -> sqlx::Result<Vec<(Uuid, Vec<Update>)>> {
    let sessions: Vec<Uuid> = sqlx::query_scalar(
        "DELETE FROM next_models n USING sessions s
         WHERE s.id = session_id AND n.ai_connection_id = $1
             AND ($2::uuid IS NULL OR agent_id = $2)
         RETURNING session_id",
    )
    .bind(connection)
    .bind(only_in)
    .fetch_all(&mut *change)
    .await?;
    let mut dropped = Vec::new();
    for session in sessions {
        let waits: bool =
            sqlx::query_scalar("SELECT waits_since IS NOT NULL FROM sessions WHERE id = $1")
                .bind(session)
                .fetch_one(&mut *change)
                .await?;
        let updates = if waits {
            // Or its sandbox would still start later, with nothing to do.
            take_back(change, session, NOT_CLONED, DISCONNECTED, keys).await?
        } else {
            drop_unsent(change, session, keys, DISCONNECTED).await?
        };
        dropped.push((session, updates));
    }
    Ok(dropped)
}
