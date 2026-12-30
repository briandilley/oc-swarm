//! The server's copy of what happens in sessions, as agent daemons report it.

use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool, types::Json};
use uuid::Uuid;

use crate::{
    delegations,
    live::Update,
    prompt_files::{LISTED, Listed},
    redact::Keys,
    shared_calls,
    sleep::FALLS_ASLEEP,
    team, unasked, usage,
};

pub const LONGEST_ID: usize = 200;
const LONGEST_TITLE: usize = 200;

/// What became of something that a daemon said about questions.
#[derive(Default)]
pub struct Heard {
    pub added: Vec<Update>,
    /// The server answered it at once, so the daemon has to hear that.
    pub answered: bool,
}

/// Keeps what an agent asks, and what became of it. A daemon that restarted doesn't
/// know its questions any more, so nobody can answer them. If the session works without asking, this
/// answers at once.
///
/// The server asks about shared tools itself. A daemon can't pretend to, or answer that.
pub async fn question(pool: &PgPool, session: Uuid, mut entry: Value) -> sqlx::Result<Heard> {
    if entry["kind"] == shared_calls::KIND {
        entry["kind"] = "unknown".into();
    }
    let mut change = pool.begin().await?;
    if !lock_session(&mut change, session).await? {
        return Ok(Heard::default());
    }
    let id = entry["id"].as_str().unwrap_or_default().to_owned();
    let mut added = Vec::new();
    let (mut alone, mut answered) = (false, false);
    if entry["type"] == "asks" {
        let (answers, changed) = unasked::answers(&mut change, session, &entry).await?;
        alone = answers;
        added.extend(changed);
    }
    match entry["type"].as_str() {
        Some("asks") if id.is_empty() || id.len() > LONGEST_ID => {}
        Some("asks") if alone => {
            let new = unasked::answer(&mut change, session, &id, entry).await?;
            answered = new.is_some();
            added.extend(new);
        }
        Some("asks") => {
            let new = sqlx::query(
                "INSERT INTO session_questions (session_id, id) VALUES ($1, $2)
                 ON CONFLICT DO NOTHING",
            )
            .bind(session)
            .bind(&id)
            .execute(&mut *change)
            .await?;
            if new.rows_affected() == 1 {
                added.extend(add_entry(&mut change, session, None, entry).await?);
            }
        }
        Some("settled") => {
            let answered: Option<(bool, bool)> = sqlx::query_as(
                "DELETE FROM session_questions WHERE session_id = $1 AND id = $2 AND device IS NULL
                 RETURNING shown, by_setting",
            )
            .bind(session)
            .bind(&id)
            .fetch_optional(&mut *change)
            .await?;
            if let Some((shown, by_setting)) = answered
                && unasked::matters(shown, &entry)
            {
                unasked::note_setting(&mut entry, by_setting);
                added.extend(add_entry(&mut change, session, None, entry).await?);
            }
        }
        Some("asking") => {
            let ids = entry["ids"].as_array().into_iter().flatten();
            let ids: Vec<&str> = ids.filter_map(Value::as_str).collect();
            let gone: Vec<String> = sqlx::query_scalar(
                "DELETE FROM session_questions WHERE session_id = $1 AND NOT id = ANY($2)
                     AND device IS NULL
                 RETURNING id",
            )
            .bind(session)
            .bind(ids)
            .fetch_all(&mut *change)
            .await?;
            for id in gone {
                let entry = json!({ "type": "settled", "id": id, "answer": "none" });
                added.extend(add_entry(&mut change, session, None, entry).await?);
            }
        }
        _ => {}
    }
    usage::wait(&mut change, session).await?;
    change.commit().await?;
    Ok(Heard { added, answered })
}

/// Returns it if it was new.
pub async fn store(
    pool: &PgPool,
    session: Uuid,
    source: i64,
    mut entry: Value,
) -> sqlx::Result<Vec<Update>> {
    let mut change = pool.begin().await?;
    // The entry stays, because its number says how far the server has read.
    if entry["type"] == "title"
        && let Some(own) = delegations::title_of(&mut change, session).await?
    {
        entry["title"] = own.into();
    }
    let text = |field: &str| entry[field].as_str().unwrap_or_default();
    let kind = text("type");
    let title = (kind == "title").then(|| text("title").chars().take(LONGEST_TITLE));
    let working = match kind {
        "started" => Some(true),
        "ended" => Some(false),
        _ => None,
    };
    // What an agent did before a restore doesn't make it active now, or it would get its key without
    // its owner. That ends once they go on. Neither does a title, which is no work of the agent. It
    // may come long after the prompt that it is for, such as while the agent waits for an answer.
    let store = format!(
        "UPDATE sessions s SET active_at = CASE WHEN past OR sleeps OR $3::text IS NOT NULL
                 THEN active_at ELSE now() END,
             working = CASE WHEN (past OR sleeps) AND $2 THEN working ELSE coalesce($2, working) END,
             title = coalesce($3, title)
         FROM (
             SELECT o.id, after_restore IS NOT NULL AND NOT working AND NOT helping
                 AND active_at < now() - interval '15 minutes' AS past,
                 {FALLS_ASLEEP} AS sleeps
             FROM sessions o LEFT JOIN agents a ON a.id = agent_id WHERE o.id = $1
         ) found
         WHERE s.id = found.id RETURNING past"
    );
    let past: Option<bool> = sqlx::query_scalar(sqlx::AssertSqlSafe(store))
        .bind(session)
        .bind(working)
        .bind(title.map(String::from_iter))
        .fetch_optional(&mut *change)
        .await?;
    let Some(past) = past else {
        return Ok(Vec::new());
    };
    if kind == "prompt" {
        sqlx::query("DELETE FROM session_prompts WHERE id = $1 AND session_id = $2")
            .bind(text("id"))
            .bind(session)
            .execute(&mut *change)
            .await?;
        // The agent has something new to do, unless this is from before it had to stop, or from
        // before a restore. That it starts comes as an entry of its own, and until then it isn't
        // idle either. After a restore, this also says that nothing waits for a place or its
        // repository any more.
        sqlx::query(
            "UPDATE sessions SET clone = CASE WHEN clone IS NOT NULL THEN 'done' END,
                 stopped_because = CASE WHEN stopping THEN stopped_because END,
                 ended_commands = CASE WHEN stopping THEN ended_commands END,
                 ended_by = CASE WHEN stopping THEN ended_by END,
                 working = working OR NOT stopping AND NOT $2,
                 waits_since = CASE WHEN waits THEN waits_since END,
                 waits_for = CASE WHEN waits THEN waits_for END
             FROM (SELECT EXISTS (
                 SELECT 1 FROM session_prompts WHERE session_id = $1) AS waits) others
             WHERE id = $1",
        )
        .bind(session)
        .bind(past)
        .execute(&mut *change)
        .await?;
    }
    let prompt = (kind == "prompt").then(|| text("id").to_owned());
    let added = add_entry(&mut change, session, Some(source), entry).await?;
    if let (Some(prompt), Some(_)) = (prompt, &added) {
        // A restore may have taken this one back, although its agent had read it since the backup.
        sqlx::query(
            "DELETE FROM session_entries WHERE session_id = $1 AND source IS NULL
                 AND entry->>'id' = $2 AND entry->>'type' IN ('prompt', 'dropped')",
        )
        .bind(session)
        .bind(prompt)
        .execute(&mut *change)
        .await?;
    }
    change.commit().await?;
    Ok(added.into_iter().collect())
}

/// Ends a session whose files on the host are gone. If the agent was working, nobody
/// can know what else it did, so that stays as it is.
pub async fn lose(pool: &PgPool, session: Uuid) -> sqlx::Result<()> {
    let mut change = pool.begin().await?;
    for query in [
        "UPDATE sessions SET lost = true WHERE id = $1",
        "DELETE FROM session_prompts WHERE session_id = $1",
        "DELETE FROM session_questions WHERE session_id = $1",
        "DELETE FROM session_commands WHERE session_id = $1",
    ] {
        sqlx::query(query)
            .bind(session)
            .execute(&mut *change)
            .await?;
    }
    usage::wait(&mut change, session).await?;
    change.commit().await
}

/// Entries get their numbers one after the other while this is locked. Returns whether the
/// session still exists.
pub async fn lock_session(change: &mut PgConnection, session: Uuid) -> sqlx::Result<bool> {
    let found = sqlx::query("SELECT 1 FROM sessions WHERE id = $1 FOR UPDATE")
        .bind(session)
        .fetch_optional(change)
        .await?;
    Ok(found.is_some())
}

/// Saves an entry of a session that is locked, unless it has this one already. Show it
/// on open pages afterward.
pub async fn add_entry(
    change: &mut PgConnection,
    session: Uuid,
    source: Option<i64>,
    entry: Value,
) -> sqlx::Result<Option<Update>> {
    let number: Option<i64> = sqlx::query_scalar(
        "INSERT INTO session_entries (session_id, number, source, entry)
         SELECT $1, coalesce(max(number), 0) + 1, $2, $3 FROM session_entries
         WHERE session_id = $1
         ON CONFLICT (session_id, source) DO NOTHING RETURNING number",
    )
    .bind(session)
    .bind(source)
    .bind(&entry)
    .fetch_optional(change)
    .await?;
    Ok(number.map(|number| Update {
        number: Some(number),
        entry,
    }))
}

/// A row of `session_prompts`, with [`LISTED`].
#[derive(sqlx::FromRow)]
pub struct Unread {
    pub id: String,
    pub text: String,
    /// The task of the agent that wrote it, if one did.
    pub sender: Option<String>,
    pub files: Json<Vec<Listed>>,
}

/// Takes back prompts of a session that is locked, but keeps showing them. `problem` is empty if
/// their owner knows why.
pub async fn drop_prompts(
    change: &mut PgConnection,
    session: Uuid,
    ids: &[String],
    keys: &Keys,
    problem: &str,
) -> sqlx::Result<Vec<Update>> {
    let query = format!(
        "DELETE FROM session_prompts WHERE session_id = $1 AND id = ANY($2)
         RETURNING id, text, sender, {LISTED}"
    );
    let mut dropped: Vec<Unread> = sqlx::query_as(sqlx::AssertSqlSafe(query))
        .bind(session)
        .bind(ids)
        .fetch_all(&mut *change)
        .await?;
    // They sort by time.
    dropped.sort_by(|one, other| one.id.cmp(&other.id));
    let mut added = Vec::new();
    for one in dropped {
        let (id, files) = (one.id, one.files);
        let (text, message) = team::from_row(&id, keys.remove(&one.text), one.sender);
        let mut prompt = json!({ "type": "prompt", "id": id, "text": text });
        if let Some(message) = message {
            prompt["message"] = json!(message);
        }
        if !files.is_empty() {
            prompt["files"] = json!(files);
        }
        for entry in [
            prompt,
            match problem {
                "" => json!({ "type": "dropped", "id": id }),
                _ => json!({ "type": "dropped", "id": id, "problem": problem }),
            },
        ] {
            added.extend(add_entry(change, session, None, entry).await?);
        }
    }
    Ok(added)
}
