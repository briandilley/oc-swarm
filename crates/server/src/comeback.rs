//! Sessions that are newer than the backup that this server was restored from. Each agent daemon
//! from before the restore says once which ones it has, and the server adds those that it doesn't
//! know. They stay stopped until their owner continues them.
//!
//! A daemon belongs to one person on one host, and can only speak for that person there. It can't
//! change a session that exists here, whoever has it.

use std::collections::{HashMap, HashSet};

use serde::Deserialize;
use sqlx::{PgConnection, PgPool};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{
    hosts::{Hosts, SESSIONS_SINCE, lock_host},
    people::lock_owner,
    stops::Because,
};

/// Of one daemon, until their owner continues some. Or it could make them up without end.
const MOST_SESSIONS: usize = 1000;
const LONGEST_MODEL: usize = 200;
/// For those whose sandbox or model nobody knows any more.
const UNKNOWN_MACHINE: &str = "Unknown machine";
const UNKNOWN_MODEL: &str = "unknown";

/// All that a daemon has.
#[derive(Deserialize)]
pub struct Told {
    sessions: Vec<Session>,
}

#[derive(Deserialize)]
struct Session {
    id: Uuid,
    sandbox: Option<Uuid>,
    /// Missing if it doesn't share its sandbox.
    folder: Option<String>,
    connection: Option<Uuid>,
    /// Whether it used the Claude plan that has no ID in its daemon.
    plan: bool,
    model: Option<String>,
    /// Both in milliseconds since 1970.
    created: i64,
    updated: i64,
    /// Whether anything goes on in it right now.
    working: bool,
}

/// What became of them.
pub struct Taken {
    /// Nothing more is needed. Otherwise some wait for their sandboxes, so ask again.
    pub all: bool,
    /// There are new ones to follow.
    pub added: bool,
}

/// What the server still needs from a daemon because of a restore, if the daemon can tell.
#[derive(Clone, Copy, PartialEq, sqlx::Type)]
#[sqlx(type_name = "text", rename_all = "lowercase")]
pub enum Needs {
    /// Which sessions it has.
    Sessions,
    /// History that isn't here.
    History,
}

pub async fn needs(pool: &PgPool, agent: Uuid) -> sqlx::Result<Option<Needs>> {
    sqlx::query_scalar(
        "SELECT after_restore FROM agents JOIN unheard_agents USING (id) WHERE id = $1",
    )
    .bind(agent)
    .fetch_optional(pool)
    .await
}

/// Adds the sessions of a daemon that are missing here, and has it stop what goes on there although
/// nobody here asked for it. Its host may only give back a sandbox a moment later. While this
/// `waits`, the sessions in one that isn't here yet are left for the next time.
pub async fn take(pool: &PgPool, agent: Uuid, told: Told, waits: bool) -> sqlx::Result<Taken> {
    let mut change = pool.begin().await?;
    let found: Option<(Uuid, Uuid)> = sqlx::query_as(
        "SELECT owner_id, host_id FROM agents WHERE id = $1 AND after_restore = 'sessions'",
    )
    .bind(agent)
    .fetch_optional(&mut *change)
    .await?;
    let Some((owner, host)) = found else {
        return Ok(Taken {
            all: true,
            added: false,
        });
    };
    lock_owner(&mut change, owner).await?;
    lock_host(&mut change, host).await?;
    stop_unasked(&mut change, agent, &told.sessions).await?;
    let mut new = unknown(&mut change, agent, told.sessions).await?;
    let later = if waits {
        missing_sandboxes(&mut change, &new).await?
    } else {
        HashSet::new()
    };
    let before = new.len();
    new.retain(|one| one.sandbox.is_none_or(|sandbox| !later.contains(&sandbox)));
    let all = new.len() == before;
    let added = add(&mut change, agent, owner, host, new).await?;
    if all {
        sqlx::query(
            "UPDATE agents SET after_restore = 'history', missing_since = now() WHERE id = $1",
        )
        .bind(agent)
        .execute(&mut *change)
        .await?;
    }
    change.commit().await?;
    if added > 0 {
        tracing::info!(%agent, added, "found sessions that are newer than the restored backup");
    }
    Ok(Taken {
        all,
        added: added > 0,
    })
}

/// The server may have been opened before this daemon's host was back, so its agents never
/// stopped. Leaves out sessions where the owner has gone on since the restore. Of the others, this
/// also says when something happened last, for the order of the list.
async fn stop_unasked(
    change: &mut PgConnection,
    agent: Uuid,
    told: &[Session],
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE sessions s SET active_at = greatest(active_at, least(updated, quiet)),
             stopping = stopping OR at_work,
             stopped_because = CASE WHEN at_work THEN $5 ELSE stopped_because END
         FROM (
             SELECT o.id, updated, at_work, now() - interval '15 minutes' AS quiet
             FROM sessions o JOIN unnest($2::uuid[], $3::timestamptz[], $4::boolean[])
                 AS told (id, updated, at_work) ON told.id = o.id
             WHERE agent_id = $1 AND NOT lost AND NOT working AND NOT helping
                 AND active_at < now() - interval '15 minutes'
                 -- One that waits for a place is from the backup.
                 AND (waits_since IS NOT NULL
                     OR NOT EXISTS (SELECT 1 FROM session_prompts p WHERE p.session_id = o.id))
             ORDER BY o.id FOR UPDATE OF o
         ) found
         WHERE found.id = s.id",
    )
    .bind(agent)
    .bind(told.iter().map(|one| one.id).collect::<Vec<_>>())
    .bind(told.iter().map(|one| time(one.updated)).collect::<Vec<_>>())
    .bind(told.iter().map(|one| one.working).collect::<Vec<_>>())
    .bind(Because::Restored)
    .execute(change)
    .await?;
    Ok(())
}

/// Those that aren't here and weren't deleted here, the latest first.
async fn unknown(
    change: &mut PgConnection,
    agent: Uuid,
    mut told: Vec<Session>,
) -> sqlx::Result<Vec<Session>> {
    // An honest daemon never has a session without a folder next to others.
    let mut users: HashMap<Uuid, usize> = HashMap::new();
    for sandbox in told.iter().filter_map(|one| one.sandbox) {
        *users.entry(sandbox).or_default() += 1;
    }
    for one in &mut told {
        let shared = one.sandbox.is_some_and(|sandbox| users[&sandbox] > 1);
        let fits = match &one.folder {
            Some(folder) => *folder == one.id.to_string(),
            None => !shared,
        };
        if !fits {
            (one.sandbox, one.folder) = (None, None);
        }
    }
    let known: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM sessions WHERE id = ANY($1)
         UNION SELECT id FROM deleted_sessions WHERE id = ANY($1)",
    )
    .bind(told.iter().map(|one| one.id).collect::<Vec<_>>())
    .fetch_all(&mut *change)
    .await?;
    let mut known: HashSet<Uuid> = known.into_iter().collect();
    told.retain(|one| known.insert(one.id));
    told.sort_by_key(|one| std::cmp::Reverse(one.updated));
    let there: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM sessions WHERE agent_id = $1 AND stopped_because = $2",
    )
    .bind(agent)
    .bind(Because::Restored)
    .fetch_one(change)
    .await?;
    let room = MOST_SESSIONS.saturating_sub(usize::try_from(there).unwrap_or(MOST_SESSIONS));
    if told.len() > room {
        tracing::warn!(%agent, more = told.len() - room, "an agent daemon has too many sessions that are newer than the backup, leaving the oldest there");
        told.truncate(room);
    }
    Ok(told)
}

/// Sandboxes that nobody here knows, neither as one that is there nor as one that was removed.
async fn missing_sandboxes(
    change: &mut PgConnection,
    sessions: &[Session],
) -> sqlx::Result<HashSet<Uuid>> {
    let missing: Vec<Uuid> = sqlx::query_scalar(
        "SELECT DISTINCT wanted.id FROM unnest($1::uuid[]) AS wanted (id)
         WHERE NOT EXISTS (SELECT 1 FROM sandboxes b WHERE b.id = wanted.id)
             AND NOT EXISTS (SELECT 1 FROM removed_sandboxes r WHERE r.id = wanted.id)",
    )
    .bind(
        sessions
            .iter()
            .filter_map(|one| one.sandbox)
            .collect::<Vec<_>>(),
    )
    .fetch_all(change)
    .await?;
    Ok(missing.into_iter().collect())
}

/// Returns how many it added. Each still has to stop, because nobody here knows what it does. It
/// only gets a sandbox and an AI connection that its owner has. Without a sandbox, they can still
/// read it.
async fn add(
    change: &mut PgConnection,
    agent: Uuid,
    owner: Uuid,
    host: Uuid,
    new: Vec<Session>,
) -> sqlx::Result<u64> {
    // One list for each column.
    let (mut ids, mut sandboxes, mut folders) = (Vec::new(), Vec::new(), Vec::new());
    let (mut connections, mut plans, mut models) = (Vec::new(), Vec::new(), Vec::new());
    let (mut created, mut updated) = (Vec::new(), Vec::new());
    for one in new {
        let model = one.model.filter(|name| {
            (1..=LONGEST_MODEL).contains(&name.len())
                && name.bytes().all(|byte| byte.is_ascii_graphic())
        });
        ids.push(one.id);
        sandboxes.push(one.sandbox);
        folders.push(one.folder);
        connections.push(one.connection.filter(|_| model.is_some()));
        plans.push(one.plan && model.is_some());
        models.push(model.unwrap_or_else(|| UNKNOWN_MODEL.into()));
        created.push(time(one.created));
        updated.push(time(one.updated));
    }
    let added = sqlx::query(
        "INSERT INTO sessions (id, owner_id, agent_id, machine_id, machine_name, sandbox_id, folder,
             ai_connection_id, model, created_at, active_at, stopping, stopped_because)
         SELECT new.id, u.id, $1, b.machine_id, coalesce(b.machine_name, $12), b.id, new.folder,
             c.id,
             -- Without its name, a shared model has nothing that says which one it was.
             CASE WHEN c.id IS NULL AND new.model ~ '^[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$'
                     AND NOT EXISTS (SELECT 1 FROM known_models k
                         WHERE k.user_id = $2 AND k.model_id::text = new.model)
                 THEN $14 ELSE new.model END, greatest(new.created, u.created_at),
             -- Older than what counts as active, so that its agent gets no key for this.
             least(new.updated, now() - interval '15 minutes'), true, $13
         FROM unnest($4::uuid[], $5::uuid[], $6::text[], $7::uuid[], $8::boolean[], $9::text[],
                 $10::timestamptz[], $11::timestamptz[])
                 AS new (id, sandbox, folder, connection, plan, model, created, updated)
             JOIN users u ON u.id = $2
             LEFT JOIN (
                 SELECT s.id, s.owner_id, s.personal, machine_id, m.name AS machine_name
                 FROM sandboxes s JOIN machines m ON m.id = machine_id WHERE host_id = $3
             ) b ON b.id = new.sandbox AND b.owner_id = $2
                 -- Deleting a session without a folder deletes its whole sandbox.
                 AND NOT EXISTS (SELECT 1 FROM sessions o
                     WHERE o.sandbox_id = b.id AND (o.folder IS NULL OR new.folder IS NULL))
                 AND (new.folder IS NOT NULL OR NOT b.personal)
             -- For a plan, the daemon only knows its own login.
             LEFT JOIN plan_logins l ON l.agent_id = $1 AND NOT signing_out
                 AND CASE WHEN new.plan THEN NOT own_folder ELSE l.id = new.connection END
             LEFT JOIN ai_connections c ON c.owner_id = $2
                 AND CASE WHEN l.id IS NOT NULL THEN c.id = l.plan_id
                     ELSE NOT new.plan AND c.id = new.connection
                         AND c.provider NOT IN ('claude-plan', 'chatgpt-plan') END
                 -- One that was shared after the backup isn't here any more.
                 AND (c.provider <> 'shared' OR EXISTS (SELECT 1 FROM agent_models g
                     WHERE g.user_id = $2 AND g.model = new.model))
         ON CONFLICT DO NOTHING",
    )
    .bind(agent)
    .bind(owner)
    .bind(host)
    .bind(ids)
    .bind(sandboxes)
    .bind(folders)
    .bind(connections)
    .bind(plans)
    .bind(models)
    .bind(created)
    .bind(updated)
    .bind(UNKNOWN_MACHINE)
    .bind(Because::Restored)
    .bind(UNKNOWN_MODEL)
    .execute(change)
    .await?;
    Ok(added.rows_affected())
}

/// The clock of the host can be wrong.
fn time(milliseconds: i64) -> OffsetDateTime {
    let now = OffsetDateTime::now_utc();
    let told = OffsetDateTime::from_unix_timestamp_nanos(i128::from(milliseconds) * 1_000_000);
    told.unwrap_or(now).clamp(OffsetDateTime::UNIX_EPOCH, now)
}

/// Whether the server has everything now that it needed from a daemon because of a restore.
/// `followed` are the sessions that it asked about, and it has all of the `synced` ones.
pub async fn is_over(
    pool: &PgPool,
    agent: Uuid,
    followed: &[Uuid],
    synced: &[Uuid],
) -> sqlx::Result<bool> {
    sqlx::query(
        "UPDATE agents SET after_restore = NULL WHERE id = $1 AND after_restore = 'history'
             AND NOT EXISTS (SELECT 1 FROM sessions
                 WHERE agent_id = $1 AND NOT lost AND NOT id = ANY($3)
                     AND (stopping OR id = ANY($2)))",
    )
    .bind(agent)
    .bind(followed)
    .bind(synced)
    .execute(pool)
    .await?;
    Ok(needs(pool, agent).await?.is_none())
}

/// Why some of a person's sessions may still be missing, for each host.
pub async fn missing(pool: &PgPool, hosts: &Hosts, owner: Uuid) -> sqlx::Result<Vec<String>> {
    let waiting: Vec<(Uuid, bool, Needs, bool, Vec<String>)> = sqlx::query_as(
        "SELECT h.id, daemon_protocol(h.id, $1) >= $2 IS TRUE, after_restore,
             missing_since < now() - interval '1 minute', array_agg(m.name ORDER BY m.name)
         FROM agents a JOIN hosts h ON h.id = host_id JOIN machines m ON m.host_id = h.id
         WHERE a.owner_id = $1 AND after_restore IS NOT NULL AND EXISTS (
             SELECT 1 FROM runners r WHERE r.machine_id = m.id AND r.user_id = $1)
         GROUP BY h.id, a.id ORDER BY min(m.name), h.id",
    )
    .bind(owner)
    .bind(SESSIONS_SINCE.cast_signed())
    .fetch_all(pool)
    .await?;
    let why = |(host, tells, needs, long, machines): (Uuid, bool, Needs, bool, Vec<String>)| {
        let on = machines.join(", ");
        if !hosts.is_online(host) {
            Some(format!(
                "{on}: This is offline. They come back once it is online again."
            ))
        } else if !tells {
            Some(format!(
                "{on}: The worker on this host is too old to bring them back. Ask an administrator to \
                 update it. Nothing is deleted until then."
            ))
        } else if !long {
            None
        } else {
            let what = match needs {
                Needs::Sessions => "This couldn't say yet which sessions it has.",
                Needs::History => "This couldn't send the whole history of its sessions yet.",
            };
            Some(format!("{on}: {what} The server keeps trying."))
        }
    };
    Ok(waiting.into_iter().filter_map(why).collect())
}
