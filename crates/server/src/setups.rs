//! What administrators have done with a machine's image before sandboxes are made from it. Each host runs
//! their script once and keeps the result. See ADR 0072.

use serde::Serialize;
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, PgPool};
use swarm_protocol::v1::{HostSetups, NetworkKind, Setup, WantedSetups, setup_state::State};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{
    audit::{Action, Entry},
    backup::closed_for,
    hosts::{Hosts, SandboxSettings, lock_host, lock_machine},
    identity::SignedIn,
    sandboxes::Denied,
};

/// The first version of the protocol whose workers know scripts. Older ones would use the image as it is
/// and say nothing.
pub const SETUPS_SINCE: u32 = 47;
/// What new machines start with.
const STANDARD_IMAGE: &str = "debian:13";
const STANDARD_SCRIPT: &str = include_str!("setups/standard.sh");
const LONGEST_SCRIPT: usize = 64 * 1024;
const LONGEST_PROBLEM: usize = 500;
const LONGEST_OUTPUT: usize = 16 * 1024;
/// What an image can lack that sessions need.
const NEEDED: [&str; 2] = ["git", "ca-certificates"];

/// The same for the same backend, image and script. No name of the first two has a zero byte.
pub fn name(backend: &str, image: &str, script: &str) -> Vec<u8> {
    let parts = [backend, "\0", image, "\0", script];
    Sha256::digest(parts.concat()).to_vec()
}

/// As browsers send it, without what nobody sees.
pub fn tidy(script: &str) -> String {
    let script = script.replace("\r\n", "\n");
    match script.trim() {
        "" => String::new(),
        _ => format!("{}\n", script.trim_end()),
    }
}

/// Says what is wrong with a script, if anything. Whether it works is only known once it ran.
pub fn problem(script: &str) -> Option<&'static str> {
    if script.contains('\0') {
        Some("Leave control characters out of the script.")
    } else if script.len() > LONGEST_SCRIPT {
        Some("This script is too long. It can have up to 64 KB.")
    } else {
        None
    }
}

/// Plain text from a host, which can say anything. Keeps the end.
fn plain(text: &str, longest: usize) -> String {
    let fits = |one: &char| matches!(one, '\n' | '\t') || !one.is_control();
    let mut kept: Vec<char> = text.chars().rev().filter(fits).take(longest).collect();
    kept.reverse();
    kept.into_iter().collect()
}

/// For administrators, how new sandboxes of a machine are made.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Shown {
    script: String,
    standard: Standard,
    /// Whether another version of the swarm brought a new standard script since somebody saved this one.
    standard_changed: bool,
    /// Missing if the machine has no containers, or if its host hasn't said anything yet.
    progress: Option<Progress>,
    /// New sandboxes are made from the one before, because this one failed.
    uses_earlier: bool,
    /// Its host's worker doesn't know scripts.
    needs_update: bool,
}

#[derive(Serialize)]
struct Standard {
    image: &'static str,
    script: &'static str,
}

#[derive(sqlx::FromRow, Serialize)]
#[serde(rename_all = "camelCase")]
struct Progress {
    state: String,
    #[serde(with = "time::serde::rfc3339")]
    since: OffsetDateTime,
    problem: String,
    output: String,
    #[serde(with = "time::serde::rfc3339::option")]
    made_at: Option<OffsetDateTime>,
    seconds: Option<i32>,
    size_bytes: Option<i64>,
    missing: Option<Vec<String>>,
}

/// Notes what new sandboxes are made from, before a change that has locked the machine writes its other
/// settings. `runs_containers` says whether its new backend does that.
pub async fn change(
    change: &mut PgConnection,
    machine: Uuid,
    settings: &SandboxSettings,
    runs_containers: bool,
) -> sqlx::Result<()> {
    let script = settings.script.as_deref().unwrap_or_default();
    let backend = settings.backend.as_deref().filter(|_| runs_containers);
    let setup = backend.map(|backend| name(backend, &settings.image, script));
    // One that never worked is nothing to fall back to. Then the one before that stays.
    sqlx::query(
        "INSERT INTO earlier_setups (machine_id, sha256, backend, image, script)
         SELECT m.id, setup, backend, image, script
         FROM machines m JOIN host_setups h ON h.host_id = m.host_id AND sha256 = setup
         WHERE m.id = $1 AND made_at IS NOT NULL
         ON CONFLICT (machine_id) DO UPDATE SET sha256 = excluded.sha256,
             backend = excluded.backend, image = excluded.image, script = excluded.script",
    )
    .bind(machine)
    .execute(&mut *change)
    .await?;
    sqlx::query("DELETE FROM earlier_setups WHERE machine_id = $1 AND ($2 IS NULL OR sha256 = $2)")
        .bind(machine)
        .bind(&setup)
        .execute(&mut *change)
        .await?;
    sqlx::query(
        "UPDATE machines SET setup = $2, script = $3,
             script_standard = CASE WHEN $3 = '' THEN NULL WHEN $3 = script THEN script_standard
                 ELSE $4 END
         WHERE id = $1",
    )
    .bind(machine)
    .bind(&setup)
    .bind(script)
    .bind(Sha256::digest(STANDARD_SCRIPT).to_vec())
    .execute(&mut *change)
    .await?;
    // Those that wait for the old one get the new one instead. It may be what they wait for.
    sqlx::query(
        "UPDATE sandboxes SET image = $3, setup = CASE WHEN $4 = '' THEN NULL ELSE $2 END
         WHERE machine_id = $1 AND NOT has_run AND backend = $5",
    )
    .bind(machine)
    .bind(&setup)
    .bind(&settings.image)
    .bind(script)
    .bind(backend)
    .execute(&mut *change)
    .await?;
    Ok(())
}

/// Forgets how far a host is with what none of its machines uses any more.
pub async fn forget_unused(change: &mut PgConnection, host: Uuid) -> sqlx::Result<()> {
    sqlx::query(
        "DELETE FROM host_setups h WHERE host_id = $1 AND NOT EXISTS (
             SELECT 1 FROM machines m LEFT JOIN earlier_setups e ON e.machine_id = m.id
             WHERE m.host_id = h.host_id AND h.sha256 IN (m.setup, e.sha256))",
    )
    .bind(host)
    .execute(change)
    .await?;
    Ok(())
}

/// What a host should have ready. Returns nothing if it should keep what it has.
pub async fn wanted_on(pool: &PgPool, host: Uuid) -> sqlx::Result<Option<WantedSetups>> {
    #[derive(sqlx::FromRow)]
    struct Row {
        sha256: Vec<u8>,
        backend: String,
        image: String,
        script: String,
        proxy: bool,
        only_keep: bool,
        asked: i64,
    }
    // After a restore, nothing changes on hosts until an administrator opens the server.
    if closed_for(pool).await?.is_some() {
        return Ok(None);
    }
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT s.sha256, backend, image, script, bool_or(network = 'proxy') AS proxy,
             bool_and(only_keep) AS only_keep, coalesce(max(asked), 0) AS asked
         FROM (
             -- Nothing runs on a machine before someone has chosen its network, not even its script.
             SELECT host_id, setup AS sha256, backend, image, script, coalesce(network, 'proxy') AS network,
                 network IS NULL AS only_keep, created_at
             FROM machines WHERE setup IS NOT NULL
             UNION ALL
             SELECT host_id, e.sha256, e.backend, e.image, e.script, coalesce(network, 'proxy'), true,
                 created_at
             FROM earlier_setups e JOIN machines m ON m.id = machine_id
         ) s LEFT JOIN host_setups h ON h.host_id = s.host_id AND h.sha256 = s.sha256
         WHERE s.host_id = $1
         GROUP BY s.sha256, backend, image, script
         ORDER BY only_keep, min(created_at), s.sha256",
    )
    .bind(host)
    .fetch_all(pool)
    .await?;
    let setups = rows.into_iter().map(|row| Setup {
        sha256: row.sha256,
        backend: row.backend,
        image: row.image,
        script: row.script,
        network: if row.proxy {
            NetworkKind::Proxy.into()
        } else {
            NetworkKind::Normal.into()
        },
        asked: row.asked,
        only_keep: row.only_keep,
    });
    Ok(Some(WantedSetups {
        setups: setups.collect(),
    }))
}

impl Hosts {
    /// Saves what a host says about its setups. It can only speak for those of its own machines.
    pub async fn report_setups(&self, host: Uuid, told: &HostSetups) -> sqlx::Result<()> {
        let mut change = self.pool().begin().await?;
        lock_host(&mut change, host).await?;
        sqlx::query("UPDATE hosts SET setups_bytes = $2 WHERE id = $1")
            .bind(host)
            .bind(told.disk_bytes.min(i64::MAX as u64).cast_signed())
            .execute(&mut *change)
            .await?;
        for one in &told.states {
            let state = match one.state() {
                State::Unspecified => continue,
                State::Waiting => "waiting",
                State::Downloading => "downloading",
                State::Running => "running",
                State::Saving => "saving",
                State::Ready => "ready",
                State::Failed => "failed",
            };
            let result = one.result.as_ref();
            let made_at = result.map(|result| {
                OffsetDateTime::from_unix_timestamp(result.made_at)
                    .unwrap_or(OffsetDateTime::UNIX_EPOCH)
            });
            let missing = result.map(|result| {
                let needed = NEEDED.into_iter();
                let is_missing = |one: &&str| result.missing.iter().any(|told| told == one);
                needed.filter(is_missing).collect::<Vec<_>>()
            });
            sqlx::query(
                "INSERT INTO host_setups (host_id, sha256, state, problem, output, made_at, seconds,
                     size_bytes, missing)
                 SELECT $1, $2, $3, $4, $5, $6, $7, $8, $9
                 WHERE EXISTS (
                     SELECT 1 FROM machines m LEFT JOIN earlier_setups e ON e.machine_id = m.id
                     WHERE m.host_id = $1 AND $2 IN (m.setup, e.sha256))
                 ON CONFLICT (host_id, sha256) DO UPDATE SET state = $3, problem = $4, output = $5,
                     made_at = $6, seconds = $7, size_bytes = $8, missing = $9,
                     since = CASE WHEN host_setups.state = $3 THEN host_setups.since ELSE now() END
                     -- What it says about an earlier attempt is over.
                     WHERE host_setups.asked <= $10",
            )
            .bind(host)
            .bind(&one.sha256)
            .bind(state)
            .bind(plain(&one.problem, LONGEST_PROBLEM))
            .bind(plain(&one.output, LONGEST_OUTPUT))
            .bind(made_at)
            .bind(result.map(|result| result.seconds.min(i32::MAX as u32).cast_signed()))
            .bind(result.map(|result| result.size_bytes.min(i64::MAX as u64).cast_signed()))
            .bind(missing)
            .bind(one.asked)
            .execute(&mut *change)
            .await?;
        }
        let gone = sqlx::query(
            "DELETE FROM earlier_setups e USING machines m, host_setups h
             WHERE m.id = machine_id AND m.host_id = $1 AND h.host_id = $1 AND h.sha256 = setup
                 AND state = 'ready'",
        )
        .bind(host)
        .execute(&mut *change)
        .await?;
        forget_unused(&mut change, host).await?;
        change.commit().await?;
        if gone.rows_affected() > 0 {
            // It can delete what it kept for them.
            self.sync(host);
        }
        Ok(())
    }

    /// How new sandboxes of a machine are made.
    pub async fn setup_of(&self, machine: Uuid) -> sqlx::Result<Option<Shown>> {
        #[derive(sqlx::FromRow)]
        struct Row {
            script: String,
            script_standard: Option<Vec<u8>>,
            uses_earlier: bool,
            too_old: bool,
        }
        let row: Option<Row> = sqlx::query_as(
            "SELECT script, script_standard, protocol < $2 IS TRUE AS too_old, EXISTS (
                 SELECT 1 FROM earlier_setups e
                     JOIN host_setups h ON h.host_id = m.host_id AND h.sha256 = m.setup
                     JOIN host_setups b ON b.host_id = m.host_id AND b.sha256 = e.sha256
                 WHERE e.machine_id = m.id AND h.state = 'failed' AND h.made_at IS NULL
                     AND b.made_at IS NOT NULL) AS uses_earlier
             FROM machines m JOIN hosts h ON h.id = host_id WHERE m.id = $1",
        )
        .bind(machine)
        .bind(SETUPS_SINCE.cast_signed())
        .fetch_optional(self.pool())
        .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let progress: Option<Progress> = sqlx::query_as(
            "SELECT state, since, problem, output, made_at, seconds, size_bytes, missing
             FROM host_setups h JOIN machines m ON m.host_id = h.host_id AND setup = sha256
             WHERE m.id = $1",
        )
        .bind(machine)
        .fetch_optional(self.pool())
        .await?;
        let standard = Sha256::digest(STANDARD_SCRIPT);
        let then = row.script_standard;
        Ok(Some(Shown {
            standard_changed: row.script != STANDARD_SCRIPT
                && then.is_some_and(|then| then != standard.as_slice()),
            needs_update: row.too_old && !row.script.is_empty(),
            script: row.script,
            standard: Standard {
                image: STANDARD_IMAGE,
                script: STANDARD_SCRIPT,
            },
            progress,
            uses_earlier: row.uses_earlier,
        }))
    }

    /// Somebody saw that there is a newer standard script, and goes on with the machine's own.
    pub async fn keep_script(&self, machine: Uuid) -> sqlx::Result<()> {
        sqlx::query("UPDATE machines SET script_standard = $2 WHERE id = $1 AND script <> ''")
            .bind(machine)
            .bind(Sha256::digest(STANDARD_SCRIPT).to_vec())
            .execute(self.pool())
            .await?;
        Ok(())
    }

    /// Has the host do it again, for newer packages or because it failed. All its machines with the same
    /// setup get the new result. Until then, they go on with the one from before.
    pub async fn run_setup_again(
        &self,
        by: &SignedIn,
        machine: Uuid,
    ) -> sqlx::Result<Result<(), Denied>> {
        let mut change = self.pool().begin().await?;
        let Some(machine) = lock_machine(&mut change, machine).await? else {
            return Ok(Err(Denied::Missing));
        };
        let asked: Option<i64> = sqlx::query_scalar(
            "INSERT INTO host_setups (host_id, sha256, asked)
             SELECT host_id, setup, (extract(epoch FROM now()) * 1000)::bigint
             FROM machines WHERE id = $1 AND setup IS NOT NULL
             ON CONFLICT (host_id, sha256) DO UPDATE SET
                 asked = greatest(host_setups.asked + 1, excluded.asked), state = 'waiting',
                 since = now(), problem = '', output = ''
                 -- It is at it already, maybe because somebody else was faster.
                 WHERE host_setups.state IN ('ready', 'failed')
             RETURNING asked",
        )
        .bind(machine.id)
        .fetch_optional(&mut *change)
        .await?;
        if asked.is_some() {
            Entry::new(Action::MachineSandboxesChanged)
                .by(&by.username)
                .about(&machine.name)
                .detail("Prepares its image again")
                .record(&mut *change)
                .await?;
        }
        change.commit().await?;
        self.sync(machine.host_id);
        Ok(Ok(()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_setup_has_one_name() {
        let one = name("docker", "debian:13", "true\n");
        assert_eq!(one, name("docker", "debian:13", "true\n"));
        assert_ne!(one, name("docker", "debian:13", ""));
        assert_ne!(name("docker", "a", "b"), name("docker", "ab", ""));
    }

    #[test]
    fn only_the_end_of_a_script_is_kept_as_plain_text() {
        assert_eq!(plain("a\u{1b}[31mred\0\r\n\tb", 100), "a[31mred\n\tb");
        assert_eq!(plain("first last", 4), "last");
    }

    #[test]
    fn scripts_are_saved_as_they_run() {
        assert_eq!(tidy(" \r\n"), "");
        assert_eq!(tidy("#!/bin/sh\r\ntrue\n\n"), "#!/bin/sh\ntrue\n");
        assert_eq!(tidy(STANDARD_SCRIPT), STANDARD_SCRIPT);
        assert_eq!(problem(STANDARD_SCRIPT), None);
    }
}
