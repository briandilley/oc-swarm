//! What agents do in sessions that work without asking. Their daemons ask as always, and the server
//! answers at once instead of the owner. The conversation still says what ran.

use serde_json::{Value, json};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::{history::add_entry, live::Update, sessions::Answer, without_asking};

/// The same as in `agent/src/questions.ts`, which refuses such questions already. It counts like
/// JavaScript does.
const LONGEST_QUESTION: usize = 100_000;
const TOO_LONG: &str =
    "This is too long for a person to check. Put it in a file, and run that instead.";
/// How much of what subagents run a session keeps in full. Pages load all of a session at once.
const MOST_KEPT: i64 = 5_000_000;
/// How much of each it keeps after that.
const START: usize = 500;

/// Whether the server answers what the agent of a session that is locked asks. One that has to stop gets
/// no answers. A question of a kind that isn't known here may be about more than running something, so
/// only its owner can answer that. If its session can't go on without asking, this also returns what says
/// so in the conversation.
pub async fn answers(
    change: &mut PgConnection,
    session: Uuid,
    asks: &Value,
) -> sqlx::Result<(bool, Option<Update>)> {
    let (on, changed) = without_asking::check(change, session).await?;
    if !on || !asks["kind"].is_null() {
        return Ok((false, changed));
    }
    let goes_on = sqlx::query_scalar("SELECT NOT stopping FROM sessions WHERE id = $1");
    let goes_on = goes_on.bind(session).fetch_one(change).await?;
    Ok((goes_on, None))
}

/// Allows it, and says so in the conversation. Returns nothing if the daemon only asks again.
pub async fn answer(
    change: &mut PgConnection,
    session: Uuid,
    id: &str,
    mut asks: Value,
) -> sqlx::Result<Option<Update>> {
    let whole = asks.to_string();
    let fits = whole.encode_utf16().count() <= LONGEST_QUESTION;
    let (answer, reason) = if fits {
        (Answer::Once, "")
    } else {
        (Answer::Refuse, TOO_LONG)
    };
    let new = sqlx::query(
        "INSERT INTO session_questions (session_id, id, answer, reason, shown)
         VALUES ($1, $2, $3, $4, false) ON CONFLICT DO NOTHING",
    )
    .bind(session)
    .bind(id)
    .bind(answer)
    .bind(reason)
    .execute(&mut *change)
    .await?;
    if new.rows_affected() == 0 {
        return Ok(None);
    }
    let subagent = asks["subagent"] != false;
    let name = asks["name"].take();
    let mut entry = json!({ "type": "unasked", "id": id, "name": name, "subagent": subagent });
    if !subagent {
        // The conversation has all of it with the tool.
        entry["tool"] = asks["tool"].take();
    } else if fits && has_room(change, session, whole.len()).await? {
        entry["input"] = asks["input"].take();
    } else {
        let (start, length) = shortened(&asks["input"]);
        entry["start"] = start.into();
        entry["length"] = length.into();
    }
    add_entry(change, session, None, entry).await
}

/// Whether the conversation has to say what became of a question. What ran without asking has its entry
/// already, so there it only matters if it didn't run after all.
pub fn matters(shown: bool, settled: &Value) -> bool {
    shown || !matches!(settled["answer"].as_str(), Some("once" | "session"))
}

/// Says that the owner didn't answer it by itself, but chose that their agent works without asking.
pub fn note_setting(settled: &mut Value, by_setting: bool) {
    if by_setting && settled["answer"] == "once" {
        settled["bySetting"] = true.into();
    }
}

/// Counts it if it does.
async fn has_room(change: &mut PgConnection, session: Uuid, bytes: usize) -> sqlx::Result<bool> {
    let counted = sqlx::query(
        "UPDATE sessions SET unasked_bytes = unasked_bytes + $2
         WHERE id = $1 AND unasked_bytes + $2 <= $3",
    )
    .bind(session)
    .bind(i64::try_from(bytes).unwrap_or(i64::MAX / 2))
    .bind(MOST_KEPT)
    .execute(change)
    .await?;
    Ok(counted.rows_affected() == 1)
}

/// The start of a command or of any other input, and how many characters all of it has.
fn shortened(input: &Value) -> (String, usize) {
    let text = match &input["command"] {
        Value::String(command) => command.clone(),
        _ => input.to_string(),
    };
    (text.chars().take(START).collect(), text.chars().count())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shortened_command_says_how_long_it_was() {
        let command = "ä".repeat(START + 1);
        let (start, length) = shortened(&json!({ "command": command, "timeout": 1 }));
        assert_eq!((start, length), ("ä".repeat(START), START + 1));
        assert_eq!(
            shortened(&json!({ "path": "/a" })),
            (r#"{"path":"/a"}"#.into(), 13)
        );
    }

    #[test]
    fn only_what_did_not_run_matters_later() {
        for (shown, answer, expected) in [
            (true, "once", true),
            (true, "none", true),
            (false, "once", false),
            (false, "session", false),
            (false, "refuse", true),
            (false, "none", true),
        ] {
            assert_eq!(
                matters(shown, &json!({ "answer": answer })),
                expected,
                "{shown} {answer}"
            );
        }
    }
}
