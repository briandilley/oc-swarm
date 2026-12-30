//! Whether the agent of a session asks before it runs something. Its owner decides that, after they
//! have read what it means. They read each part of that once, and not for each session. See `unasked.rs`
//! for what the server does then.

use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::PgConnection;
use swarm_protocol::ACCOUNTS;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use uuid::Uuid;

use crate::{
    audit::{Action, Entry},
    history::add_entry,
    hosts::{Hosts, lock_machine},
    identity::SignedIn,
    live::{Live, Update},
};

pub const TURNED_OFF: &str = "An administrator turned off working without asking on this machine.";
const UNREAD: &str = "You haven't read yet what working without asking means on this machine.";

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

/// Who or what decides whether an agent asks.
#[derive(Clone, Copy)]
pub enum By {
    /// The owner of its session, in this browser or on this device.
    Owner(Uuid),
    Swarm(Because),
}

/// Why an agent asks, although its owner didn't choose that.
#[derive(Clone, Copy, PartialEq, Debug, Serialize, sqlx::Type)]
#[serde(rename_all = "lowercase")]
#[sqlx(type_name = "text", rename_all = "lowercase")]
pub enum Because {
    /// Turned it off for its machine.
    Administrator,
    /// The owner hasn't read what it means there.
    Unread,
}

impl Because {
    pub fn explain(self) -> &'static str {
        match self {
            Self::Administrator => TURNED_OFF,
            Self::Unread => UNREAD,
        }
    }
}

/// Where the agent of a session works, as far as it matters here.
#[derive(Clone, Copy, Default, sqlx::FromRow)]
pub struct Place {
    /// Whether its machine lets agents work like this.
    pub allowed: bool,
    /// Whether it has the normal network, or may have it.
    normal: bool,
    /// Whether that is directly on a host.
    direct: bool,
}

impl Place {
    pub async fn of(change: &mut PgConnection, session: Uuid) -> sqlx::Result<Self> {
        // A sandbox keeps its network until it starts again, so either may count.
        let place = sqlx::query_as(
            "SELECT coalesce(m.may_work_without_asking, false) AS allowed,
                 coalesce(b.backend = $2, false) AS direct,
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

/// Why an agent can't go on without asking, although its owner chose that. The machine may have changed
/// since. A new version of a text doesn't count, because only new sessions need that.
async fn why_not(change: &mut PgConnection, session: Uuid) -> sqlx::Result<Option<Because>> {
    let place = Place::of(change, session).await?;
    if !place.allowed {
        return Ok(Some(Because::Administrator));
    }
    let read: Vec<Part> = sqlx::query_scalar(
        "SELECT part FROM read_warnings
         WHERE user_id = (SELECT owner_id FROM sessions WHERE id = $1)",
    )
    .bind(session)
    .fetch_all(change)
    .await?;
    let is_new = |one: &Warning| place.has(one.part) && !read.contains(&one.part);
    Ok(WARNINGS.iter().any(is_new).then_some(Because::Unread))
}

/// Has the agent of a session that is locked ask again if it has to. Returns whether it goes on without
/// that.
pub async fn check(
    change: &mut PgConnection,
    session: Uuid,
) -> sqlx::Result<(bool, Option<Update>)> {
    let on: bool = sqlx::query_scalar("SELECT without_asking FROM sessions WHERE id = $1")
        .bind(session)
        .fetch_one(&mut *change)
        .await?;
    if !on {
        return Ok((false, None));
    }
    let Some(because) = why_not(change, session).await? else {
        return Ok((true, None));
    };
    let added = set(change, session, false, By::Swarm(because)).await?;
    Ok((false, added))
}

/// The same for all sessions on a machine that was changed in this transaction, which has locked it. Show
/// what this returns on open pages afterward.
pub async fn check_all_on(
    change: &mut PgConnection,
    machine: Uuid,
) -> sqlx::Result<Vec<(Uuid, Update)>> {
    let sessions: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM sessions WHERE machine_id = $1 AND without_asking ORDER BY id FOR UPDATE",
    )
    .bind(machine)
    .fetch_all(&mut *change)
    .await?;
    let mut all = Vec::new();
    for session in sessions {
        let (_, added) = check(change, session).await?;
        all.extend(added.map(|added| (session, added)));
    }
    Ok(all)
}

/// Keeps a machine as it is until the end of the change. Comes before its sessions are locked, as when an
/// administrator changes it.
pub async fn hold_machine(change: &mut PgConnection, machine: Option<Uuid>) -> sqlx::Result<()> {
    sqlx::query("SELECT 1 FROM machines WHERE id = $1 FOR SHARE")
        .bind(machine)
        .execute(change)
        .await?;
    Ok(())
}

impl Hosts {
    /// Lets people choose that their agents work without asking there, or has all of them ask again.
    /// Turning it on once more starts nothing by itself.
    pub async fn let_work_without_asking(
        &self,
        by: &SignedIn,
        machine: Uuid,
        on: bool,
        live: &Live,
    ) -> sqlx::Result<()> {
        let mut change = self.pool().begin().await?;
        let found = lock_machine(&mut change, machine).await?;
        let Some(found) = found.filter(|found| found.may_work_without_asking != on) else {
            return Ok(());
        };
        sqlx::query("UPDATE machines SET may_work_without_asking = $2 WHERE id = $1")
            .bind(machine)
            .bind(on)
            .execute(&mut *change)
            .await?;
        let action = match on {
            true => Action::WithoutAskingOn,
            false => Action::WithoutAskingOff,
        };
        // Nothing about sessions, because administrators don't learn that there are any.
        let entry = Entry::new(action).by(&by.username).about(&found.name);
        entry.record(&mut *change).await?;
        let added = check_all_on(&mut change, machine).await?;
        change.commit().await?;
        live.tell_all(added);
        Ok(())
    }
}

/// Changes it for a session that is locked, and says so in the conversation. If it doesn't ask any more,
/// that also answers what it asks right now. Only a person can answer about shared tools and what isn't
/// known here, and an agent that has to stop gets no answers.
pub async fn set(
    change: &mut PgConnection,
    session: Uuid,
    on: bool,
    by: By,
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
    let because = match by {
        By::Owner(_) => None,
        By::Swarm(because) => Some(because),
    };
    let was: bool = sqlx::query_scalar(
        "UPDATE sessions s SET without_asking = $2, asks_because = $3
         FROM (SELECT id, without_asking AS was FROM sessions WHERE id = $1) before
         WHERE s.id = before.id RETURNING was",
    )
    .bind(session)
    .bind(on)
    .bind(because)
    .fetch_one(&mut *change)
    .await?;
    if was == on {
        return Ok(None);
    }
    let at = OffsetDateTime::now_utc()
        .format(&Rfc3339)
        .unwrap_or_default();
    let mut entry = json!({ "type": "without-asking", "on": on, "at": at });
    match by {
        By::Swarm(because) => entry["by"] = json!(because),
        By::Owner(sign_in) => {
            entry["by"] = "owner".into();
            let device: Option<Option<String>> =
                sqlx::query_scalar("SELECT device FROM sign_ins WHERE id = $1")
                    .bind(sign_in)
                    .fetch_optional(&mut *change)
                    .await?;
            if let Some(device) = device.flatten() {
                entry["device"] = device.into();
            }
        }
    }
    add_entry(change, session, None, entry).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_short_line_has_the_facts_of_its_place() {
        let line = |normal, direct| {
            Place {
                allowed: true,
                normal,
                direct,
            }
            .in_short()
        };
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
