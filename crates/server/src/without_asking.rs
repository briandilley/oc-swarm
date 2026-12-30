//! Whether the agent of a session asks before it runs something. Its owner decides that, after they
//! have read what it means. They read each part of that once, and not for each session. See `unasked.rs`
//! for what the server does then.

use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::PgConnection;
use swarm_protocol::ACCOUNTS;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use uuid::Uuid;

use crate::{history::add_entry, live::Update};

#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize, sqlx::Type)]
#[serde(rename_all = "lowercase")]
#[sqlx(type_name = "text", rename_all = "lowercase")]
pub enum Part {
    General,
    /// For sandboxes with the normal network.
    Network,
    /// For those directly on a host.
    Direct,
}

/// What someone reads before they turn this on.
#[derive(Clone, Copy, Serialize)]
pub struct Warning {
    part: Part,
    /// Raise it when the text says something else than before. Then everyone reads it once more. That
    /// changes nothing for sessions that already work like this.
    version: i32,
    text: &'static str,
}

const WARNINGS: [Warning; 3] = [
    Warning {
        part: Part::General,
        version: 1,
        text: "It then runs any command in its sandbox by itself, also those of its subagents. It can use \
            everything that the sandbox reaches, change or delete all files there, also those of your other \
            sessions in it, and push with your GitHub account if that is connected. It still asks before it \
            uses tools that you share from your devices.",
    },
    Warning {
        part: Part::Network,
        version: 1,
        text: "This machine uses the normal network, so the agent also reaches your home or office network.",
    },
    Warning {
        part: Part::Direct,
        version: 1,
        text: "This sandbox is directly on the computer. Less separates the agent from the rest of it.",
    },
];

/// One that someone has read, as their browser or device says.
#[derive(Deserialize)]
pub struct Read {
    part: Part,
    version: i32,
}

/// Where the agent of a session works, as far as it matters here.
#[derive(Clone, Copy, Default, sqlx::FromRow)]
pub struct Place {
    /// Whether it has the normal network, or may have it.
    normal: bool,
    /// Whether that is directly on a host.
    direct: bool,
}

impl Place {
    pub async fn of(change: &mut PgConnection, session: Uuid) -> sqlx::Result<Self> {
        // A sandbox keeps its network until it starts again, so either may count.
        let place = sqlx::query_as(
            "SELECT coalesce(b.backend = $2, false) AS direct,
                 b.id IS NOT NULL AND (b.network_unknown OR b.backend = $2
                     OR coalesce(b.network, m.network) IS NULL
                     OR b.network IS NOT DISTINCT FROM 'normal'
                     OR m.network IS NOT DISTINCT FROM 'normal') AS normal
             FROM sessions s LEFT JOIN sandboxes b ON b.id = s.sandbox_id
                 LEFT JOIN machines m ON m.id = b.machine_id
             WHERE s.id = $1",
        )
        .bind(session)
        .bind(ACCOUNTS)
        .fetch_optional(change)
        .await?;
        Ok(place.unwrap_or_default())
    }

    fn has(self, part: Part) -> bool {
        match part {
            Part::General => true,
            Part::Network => self.normal,
            Part::Direct => self.direct,
        }
    }

    /// The same in one line, for everyone who has read all of it before.
    pub fn in_short(self) -> String {
        let network = match self.normal {
            true => ", and reaches your home network",
            false => "",
        };
        let direct = match self.direct {
            true => ". Little separates it from the computer of this machine",
            false => "",
        };
        format!("It runs every command by itself{network}{direct}")
    }
}

/// Remembers what someone has read. Older versions of a text don't count. Comes after
/// `people::lock_owner`.
pub async fn remember(change: &mut PgConnection, user: Uuid, read: &[Read]) -> sqlx::Result<()> {
    let is_read = |one: &&Warning| {
        let mut read = read.iter();
        read.any(|read| read.part == one.part && read.version == one.version)
    };
    for warning in WARNINGS.iter().filter(is_read) {
        sqlx::query(
            "INSERT INTO read_warnings AS r (user_id, part, version) VALUES ($1, $2, $3)
             ON CONFLICT (user_id, part) DO UPDATE SET version = greatest(r.version, $3)",
        )
        .bind(user)
        .bind(warning.part)
        .bind(warning.version)
        .execute(&mut *change)
        .await?;
    }
    Ok(())
}

/// What someone still has to read before their agents can work like this in such a place.
pub async fn unread(
    change: &mut PgConnection,
    user: Uuid,
    place: Place,
) -> sqlx::Result<Vec<Warning>> {
    let read: Vec<(Part, i32)> =
        sqlx::query_as("SELECT part, version FROM read_warnings WHERE user_id = $1")
            .bind(user)
            .fetch_all(change)
            .await?;
    let knows = |one: &Warning| {
        let mut read = read.iter();
        read.any(|(part, version)| *part == one.part && *version >= one.version)
    };
    let missing = WARNINGS
        .into_iter()
        .filter(|one| place.has(one.part) && !knows(one));
    Ok(missing.collect())
}

/// Changes it for a session that is locked, and says so in the conversation. If it doesn't ask any more,
/// that also answers what it asks right now. Only a person can answer about shared tools and what isn't
/// known here, and an agent that has to stop gets no answers. `by` is the browser or device of its owner.
pub async fn set(
    change: &mut PgConnection,
    session: Uuid,
    on: bool,
    by: Uuid,
) -> sqlx::Result<Option<Update>> {
    if on {
        sqlx::query(
            "UPDATE session_questions q SET answer = 'once', by_setting = true
             WHERE session_id = $1 AND answer IS NULL AND device IS NULL
                 AND EXISTS (SELECT 1 FROM sessions WHERE id = $1 AND NOT stopping)
                 AND NOT EXISTS (SELECT 1 FROM session_entries e
                     WHERE e.session_id = $1 AND entry->>'type' = 'asks' AND entry->>'id' = q.id
                         AND entry->>'kind' IS NOT NULL)",
        )
        .bind(session)
        .execute(&mut *change)
        .await?;
    }
    let changed = sqlx::query(
        "UPDATE sessions SET without_asking = $2 WHERE id = $1 AND without_asking <> $2",
    )
    .bind(session)
    .bind(on)
    .execute(&mut *change)
    .await?;
    if changed.rows_affected() == 0 {
        return Ok(None);
    }
    let device: Option<String> = sqlx::query_scalar("SELECT device FROM sign_ins WHERE id = $1")
        .bind(by)
        .fetch_optional(&mut *change)
        .await?
        .flatten();
    let at = OffsetDateTime::now_utc()
        .format(&Rfc3339)
        .unwrap_or_default();
    let mut entry = json!({ "type": "without-asking", "on": on, "by": "owner", "at": at });
    if let Some(device) = device {
        entry["device"] = device.into();
    }
    add_entry(change, session, None, entry).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_short_line_has_the_facts_of_its_place() {
        let line = |normal, direct| Place { normal, direct }.in_short();
        assert_eq!(line(false, false), "It runs every command by itself");
        assert_eq!(
            line(true, false),
            "It runs every command by itself, and reaches your home network"
        );
        assert_eq!(
            line(true, true),
            "It runs every command by itself, and reaches your home network. Little separates it from the \
             computer of this machine"
        );
    }
}
