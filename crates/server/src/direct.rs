//! Sandboxes in accounts directly on a host, without a container or virtual machine.
//!
//! They are off until an administrator turns them on for a host, because they keep less apart than
//! all others. Everything that has one run checks [`why_not`], or that its machine may have them.
//!
//! On the server's own computer, whoever breaks out of an account is next to the server's data. So
//! an administrator has to accept that too. The server only knows for sure that a host is its own
//! computer, never that it isn't: it may run in a virtual machine there. So they always have to say
//! where it runs, and are refused if that is surely wrong.

use sqlx::{PgConnection, types::Json};
use swarm_protocol::ACCOUNTS;
use uuid::Uuid;

use crate::{
    audit::{Action, Entry, sentences},
    hosts::{Backend, Hosts, NetworkKind, Saved, lock_host},
    identity::SignedIn,
    stops::{Because, stop_in_sandboxes},
};

/// What an administrator says about where the swarm's server runs.
#[derive(Clone, Copy, PartialEq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ServerIs {
    /// On this host, or they aren't sure. They accept what that means.
    Here,
    Elsewhere,
}

const NOT_OFFERED: &str = "This host can't run sandboxes directly on it. Connect it first, with a \
     new worker on a computer with Linux.";
const SERVER_IS_HERE: &str = "The swarm's server runs on this computer too. Turn this on again, \
     and read what that means.";
pub const OFF: &str = "An administrator has turned off sandboxes that run directly on the \
     computer of this machine.";
pub const AGENT_OFF: &str = "Your agent on this machine runs directly on its computer, and an \
     administrator has turned that off.";
const ONLY_PROXY: &str = "This sandbox runs directly on the computer of its machine, where it \
     always has the normal network. The machine only allows the proxy now.";

/// Why a sandbox that was made like this can't run, if so.
pub fn why_not(backend: &str, on: bool, network: Option<NetworkKind>) -> Option<&'static str> {
    if backend != ACCOUNTS {
        None
    } else if !on {
        Some(OFF)
    } else if network == Some(NetworkKind::Proxy) {
        Some(ONLY_PROXY)
    } else {
        None
    }
}

impl Hosts {
    /// Lets machines on this host have such sandboxes. That starts nothing by itself.
    pub async fn allow_direct(
        &self,
        by: &SignedIn,
        id: Uuid,
        server: ServerIs,
    ) -> sqlx::Result<Saved> {
        #[derive(sqlx::FromRow)]
        struct Row {
            name: String,
            direct: bool,
            direct_beside_server: bool,
            beside_server: bool,
            backends: Json<Vec<Backend>>,
        }
        let mut change = self.pool().begin().await?;
        let host: Option<Row> = sqlx::query_as(
            "SELECT name, direct, direct_beside_server, beside_server, backends
             FROM hosts WHERE id = $1 FOR UPDATE",
        )
        .bind(id)
        .fetch_optional(&mut *change)
        .await?;
        let Some(host) = host else {
            return Ok(Saved::Missing);
        };
        let accepted = server == ServerIs::Here;
        if host.beside_server && !accepted {
            return Ok(Saved::Refused(SERVER_IS_HERE.into()));
        }
        if host.direct && host.direct_beside_server == accepted {
            return Ok(Saved::Done);
        }
        let Some(offered) = host.backends.iter().find(|one| one.name == ACCOUNTS) else {
            return Ok(Saved::Refused(NOT_OFFERED.into()));
        };
        if let Some(problem) = offered.refuses_direct() {
            return Ok(Saved::Refused(problem.into()));
        }
        sqlx::query("UPDATE hosts SET direct = true, direct_beside_server = $2 WHERE id = $1")
            .bind(id)
            .bind(accepted)
            .execute(&mut *change)
            .await?;
        let detail = match (host.beside_server, accepted) {
            (true, _) => "The swarm's server runs on this computer too, which they accepted",
            (false, true) => "The swarm's server may run on this computer too, which they accepted",
            (false, false) => "They said that the swarm's server runs on another computer",
        };
        Entry::new(Action::DirectAllowed)
            .by(&by.username)
            .about(&host.name)
            .detail(detail)
            .record(&mut *change)
            .await?;
        change.commit().await?;
        self.say_changed();
        Ok(Saved::Done)
    }

    /// Also stops all that run. Their files stay, and people can still delete them.
    pub async fn stop_direct(&self, by: &SignedIn, id: Uuid) -> sqlx::Result<()> {
        let mut change = self.pool().begin().await?;
        let Some(name) = lock_host(&mut change, id).await? else {
            return Ok(());
        };
        if !turn_off(&mut change, id, &name, Some(by), "").await? {
            return Ok(());
        }
        change.commit().await?;
        self.sync_stopped(id);
        Ok(())
    }
}

/// As part of a change that has locked the host. Without an administrator, `why` says what
/// happened. Returns whether it was on.
pub async fn turn_off(
    change: &mut PgConnection,
    host: Uuid,
    name: &str,
    by: Option<&SignedIn>,
    why: &str,
) -> sqlx::Result<bool> {
    let was_on = sqlx::query(
        "UPDATE hosts SET direct = false, direct_beside_server = false WHERE id = $1 AND direct",
    )
    .bind(host)
    .execute(&mut *change)
    .await?;
    if was_on.rows_affected() == 0 {
        return Ok(false);
    }
    let stopped = stop_those_in(change, host).await?;
    let detail = sentences([why.into(), stopped]);
    let entry = Entry::new(Action::DirectStopped)
        .about(name)
        .detail(&detail);
    match by {
        Some(by) => entry.by(&by.username),
        None => entry,
    }
    .record(change)
    .await?;
    Ok(true)
}

/// Stops all such sandboxes of a host or a machine, as part of a change that has locked the host.
/// Says how many ran, for the audit log.
pub async fn stop_those_in(change: &mut PgConnection, place: Uuid) -> sqlx::Result<String> {
    // One that sleeps has stopped already, but must not wake up again.
    let stopped: Vec<(Uuid, bool)> = sqlx::query_as(
        "UPDATE sandboxes s SET wanted = 'stopped', stopped_because = $3,
             reported = CASE WHEN ran THEN NULL ELSE reported END, problem = '',
             asleep_since = NULL, awake_until = NULL, ended_programs = NULL
         FROM (
             SELECT b.id, wanted = 'running' AS ran
             FROM sandboxes b JOIN machines m ON m.id = machine_id
             WHERE $1 IN (host_id, m.id) AND b.backend = $2
                 AND (wanted = 'running' OR asleep_since IS NOT NULL)
             ORDER BY b.id FOR NO KEY UPDATE OF b
         ) found
         WHERE found.id = s.id
         RETURNING s.id, ran",
    )
    .bind(place)
    .bind(ACCOUNTS)
    .bind(Because::Direct)
    .fetch_all(&mut *change)
    .await?;
    let ids: Vec<Uuid> = stopped.iter().map(|(id, _)| *id).collect();
    // At once, also those that wait, which change below. Nobody can start one meanwhile. If an agent itself
    // runs like that, it stops too, whatever its sandboxes are. All agents in one are its owner's.
    let with_agents: Vec<Option<Uuid>> = sqlx::query_scalar(
        "SELECT CASE WHEN s.agent_id IN (SELECT id FROM agents WHERE host_id = $1 AND backend = $2)
             THEN b.id END
         FROM sessions s JOIN sandboxes b ON b.id = sandbox_id JOIN machines m ON m.id = b.machine_id
         WHERE $1 IN (host_id, m.id) AND (
             s.agent_id IN (SELECT id FROM agents WHERE host_id = $1 AND backend = $2)
             OR b.backend = $2 AND (b.id = ANY($3) OR waits_since IS NOT NULL))
         ORDER BY s.id FOR UPDATE OF s",
    )
    .bind(place)
    .bind(ACCOUNTS)
    .bind(&ids)
    .fetch_all(&mut *change)
    .await?;
    let ids: Vec<Uuid> = with_agents.into_iter().flatten().chain(ids).collect();
    stop_in_sandboxes(change, &ids, Because::Direct).await?;
    // Nothing may start by itself once they are on again.
    sqlx::query(
        "UPDATE sessions SET waits_since = NULL, waits_for = NULL,
             stopped_because = coalesce(stopped_because, $3)
         WHERE id IN (
             SELECT s.id FROM sessions s JOIN sandboxes b ON b.id = sandbox_id
                 JOIN machines m ON m.id = b.machine_id
             WHERE $1 IN (host_id, m.id) AND waits_since IS NOT NULL AND (b.backend = $2
                 OR s.agent_id IN (SELECT id FROM agents WHERE host_id = $1 AND backend = $2)))",
    )
    .bind(place)
    .bind(ACCOUNTS)
    .bind(Because::Direct)
    .execute(&mut *change)
    .await?;
    Ok(match stopped.iter().filter(|(_, ran)| *ran).count() {
        0 => String::new(),
        1 => "1 sandbox stopped".into(),
        count => format!("{count} sandboxes stopped"),
    })
}
