//! The sandboxes people have on each machine. The database says what should
//! exist. Each connected worker gets that list, makes it so and reports back.

use std::collections::{BTreeSet, HashMap, HashSet, hash_map};

use base64::{Engine, prelude::BASE64_URL_SAFE_NO_PAD};
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, PgExecutor, PgPool};
use swarm_protocol::{
    ACCOUNTS,
    capacity::Need,
    v1::{self, SandboxReports, sandbox::Wanted, sandbox_report::Status},
};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{
    access::{Access, usable_machine},
    agents,
    audit::{Action, Entry},
    background, backup, direct, git,
    hosts::{
        Hosts, Kept, MACHINE, MOST_KEPT, Machine, NetworkKind, Refused, Reported, SandboxUsage,
        has_old_worker, lock_host, lock_host_of_machine,
    },
    identity::SignedIn,
    limits::{Capacity, Exceptions, Limits, OwnShare, of_machine},
    line::{Full, Line, Start, Waits},
    name::Name,
    people::lock_owner,
    programs::Programs,
    setups::{self, SETUPS_SINCE},
    sleep::{explain_ended, explain_room},
    stops::{Because, stop_in_sandboxes, stop_without_access},
    updates,
    without_asking::Warning,
};

/// What personal sandboxes are called.
const PERSONAL: &str = "Personal sandbox";
/// And those that only their host still knew. Names aren't stored there.
pub const GIVEN_BACK: &str = "From before the restore";

#[derive(Clone)]
pub struct Sandboxes {
    pub(crate) pool: PgPool,
    pub(crate) access: Access,
    pub(crate) hosts: Hosts,
    pub(crate) programs: Programs,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Sandbox {
    id: Uuid,
    pub machine_id: Uuid,
    name: String,
    /// Whether it is where its owner's sessions on the machine work together.
    pub personal: bool,
    #[serde(with = "time::serde::rfc3339")]
    created_at: OffsetDateTime,
    state: State,
    /// Why it failed, or why deleting it takes long.
    problem: String,
    /// Why the swarm stopped it, if its owner didn't.
    stopped_because: Option<&'static str>,
    /// Whether it runs directly on its host, without a container or virtual machine.
    direct: bool,
    /// Empty if it runs directly on its host.
    image: String,
    cpu_millis: i32,
    memory_mb: i32,
    /// Missing while its host is offline, and shortly after it starts.
    usage: Option<SandboxUsage>,
    /// Connections that weren't allowed, the latest first.
    refused: Vec<Refused>,
    /// What it has, as its host said last. Missing while it doesn't run.
    pub network: Option<NetworkKind>,
    /// What it gets the next time it starts.
    machine_network: Option<NetworkKind>,
    /// Whether programs in it run as root, as its host said last. Missing until it did.
    root: Option<bool>,
    /// Why not, although agents should be root there, in its host's words.
    root_problem: String,
    /// That would be different after a reset.
    reset_changes_root: bool,
    /// Its machine's script had failed when it was made, so it has the tools from an earlier one.
    earlier_setup: bool,
    /// What ran in it before it fell asleep, in words. Only while it sleeps or wakes up.
    ended_programs: Option<String>,
    /// Why it sleeps, if that isn't only because nobody used it. As long as the same.
    pub slept_because: Option<String>,
    /// When it goes to sleep with time. Missing if it never does.
    sleeps: Option<Sleeps>,
    /// For one that only sleeps if its owner needs its place. Apart from `sleeps`, because pages from before an
    /// update, which are still open, would show that without its minutes.
    makes_room: Option<Awake>,
    /// Where commands start, and sessions work or have their folders.
    workspace: String,
}

/// When a sandbox goes to sleep.
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct Sleeps {
    /// After so long without any use.
    idle_minutes: i32,
    #[serde(flatten)]
    awake: Awake,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct Awake {
    /// How long its owner can keep it running anyway.
    most_awake_hours: i32,
    /// Until when they do, if so.
    #[serde(with = "time::serde::rfc3339::option")]
    awake_until: Option<OffsetDateTime>,
}

impl Sandbox {
    pub fn is_running(&self) -> bool {
        matches!(self.state, State::Running)
    }

    pub fn is_asleep(&self) -> bool {
        matches!(self.state, State::FallingAsleep | State::Asleep)
    }

    /// Why nothing in it can be used any more, if so.
    pub fn why_gone(&self) -> Option<&'static str> {
        let deleted = matches!(self.state, State::Deleting);
        deleted.then_some(if self.personal {
            "This sandbox was reset or deleted."
        } else {
            "This sandbox was deleted."
        })
    }
}

/// What all sandboxes on one machine are using together.
#[derive(Clone, Copy, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MachineUsage {
    sandboxes: u32,
    running: u32,
    cpu_millis: u64,
    memory_bytes: u64,
    disk_bytes: u64,
}

#[derive(Clone, Copy, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
enum State {
    Starting,
    Running,
    Stopping,
    Stopped,
    /// Nobody used it, so it stops until someone needs it.
    FallingAsleep,
    Asleep,
    Waking,
    Deleting,
    Failed,
}

#[derive(sqlx::FromRow)]
struct Row {
    id: Uuid,
    machine_id: Uuid,
    host_id: Uuid,
    owner_id: Uuid,
    name: String,
    personal: bool,
    created_at: OffsetDateTime,
    backend: String,
    image: String,
    cpu_millis: i32,
    memory_mb: i32,
    wanted: String,
    wanted_number: i64,
    reported: Option<String>,
    problem: String,
    has_run: bool,
    replaces: bool,
    root: bool,
    has_root: Option<bool>,
    root_problem: String,
    machine_gives_root: bool,
    root_anyway: bool,
    image_prevents_root: bool,
    setup: Option<Vec<u8>>,
    earlier_setup: bool,
    stopped_because: Option<Because>,
    network: Option<NetworkKind>,
    machine_network: Option<NetworkKind>,
    host_direct: bool,
    asleep_since: Option<OffsetDateTime>,
    awake_until: Option<OffsetDateTime>,
    ended_programs: Option<Vec<String>>,
    /// The title of the session that needed its place, if it sleeps because of that.
    room_for: Option<String>,
    idle_minutes: i32,
    most_awake_hours: i32,
    workspace: String,
}

/// Whether programs in new sandboxes of machine `m` on host `h` run as root. Only containers can,
/// and only if their host can do it. If that warns about it, someone has to choose it.
macro_rules! gives_root {
    () => {
        "(m.root <> 'off' AND EXISTS (
            SELECT 1 FROM jsonb_array_elements(h.backends) b
            WHERE b->>'name' = m.backend AND b->'containers' = 'true'
                AND coalesce(b->>'rootProblem', '') = ''
                AND (m.root = 'on' OR coalesce(b->>'rootWarning', '') = '')))"
    };
}

/// Whether sandbox `s` has no root because of its image, and would still have that after a reset.
macro_rules! image_prevents_root {
    () => {
        "(NOT coalesce(has_root, false) AND root_problem <> '' AND s.image = m.image)"
    };
}

const SANDBOX: &str = concat!(
    "SELECT s.*, host_id, m.network AS machine_network,
        h.direct AS host_direct, idle_minutes, most_awake_hours,
        CASE WHEN asleep_since IS NOT NULL AND slept_for IS NOT NULL
            THEN coalesce((SELECT title FROM sessions r WHERE r.id = slept_for), '') END AS room_for,
        coalesce(tells_root, false) AND ",
    gives_root!(),
    " AS machine_gives_root, m.root = 'on' AS root_anyway, ",
    image_prevents_root!(),
    " AS image_prevents_root
    FROM sandboxes s JOIN machines m ON m.id = machine_id JOIN hosts h ON h.id = host_id"
);

impl Row {
    fn describe(self, hosts: &Hosts) -> Sandbox {
        let row = self;
        let asleep = row.asleep_since.is_some();
        let state = match (row.wanted.as_str(), row.reported.as_deref()) {
            // Keeps trying, even if it fails.
            ("deleted", _) => State::Deleting,
            (_, Some("failed")) => State::Failed,
            ("running", Some("running")) => State::Running,
            ("running", _) if asleep => State::Waking,
            ("running", _) => State::Starting,
            (_, Some("stopped")) if asleep => State::Asleep,
            (_, Some("stopped")) => State::Stopped,
            _ if asleep => State::FallingAsleep,
            _ => State::Stopping,
        };
        let stopped_because = row.stopped_because.map(|reason| match reason {
            Because::Access => "It was stopped because you lost access to its machine.",
            Because::Revoked => "It was stopped because an administrator disconnected its machine.",
            Because::Outage
            | Because::Restart
            | Because::Memory
            | Because::Owner
            | Because::Sandbox
            | Because::Waited
            | Because::Unanswered
            | Because::Silent
            | Because::Plan
            | Because::Unused
            | Because::Connection
            | Because::Command => {
                "It was stopped because its machine lost contact with the server or restarted."
            }
            Because::Restored => "It was stopped because the server was restored from a backup.",
            Because::Direct => {
                "It was stopped because an administrator turned off this kind of sandbox on its \
                 machine."
            }
        });
        let reported = hosts.reported(row.host_id);
        let reported = reported.and_then(|mut all| all.remove(&row.id));
        let Reported { usage, refused } = reported.unwrap_or_default();
        let is_asleep = matches!(state, State::FallingAsleep | State::Asleep | State::Waking);
        let awake = Awake {
            most_awake_hours: row.most_awake_hours,
            awake_until: row
                .awake_until
                .filter(|until| *until > OffsetDateTime::now_utc()),
        };
        let (sleeps, makes_room) = if row.personal {
            let idle_minutes = row.idle_minutes;
            (
                Some(Sleeps {
                    idle_minutes,
                    awake,
                }),
                None,
            )
        } else {
            (None, Some(awake))
        };
        Sandbox {
            usage,
            refused,
            id: row.id,
            machine_id: row.machine_id,
            name: row.name,
            personal: row.personal,
            created_at: row.created_at,
            state,
            problem: row.problem,
            stopped_because,
            direct: row.backend == ACCOUNTS,
            image: row.image,
            cpu_millis: row.cpu_millis,
            memory_mb: row.memory_mb,
            network: row.network,
            machine_network: row.machine_network,
            root: row.has_root,
            reset_changes_root: row
                .has_root
                .is_some_and(|has| has != (row.machine_gives_root && !row.image_prevents_root)),
            root_problem: row.root_problem,
            earlier_setup: row.earlier_setup,
            ended_programs: is_asleep
                .then(|| explain_ended(row.ended_programs.as_deref()))
                .flatten(),
            slept_because: row
                .room_for
                .filter(|_| is_asleep)
                .as_deref()
                .map(explain_room),
            sleeps,
            makes_room,
            workspace: row.workspace,
        }
    }
}

#[derive(Clone, Copy, Default, sqlx::FromRow, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Networks {
    #[serde(skip)]
    machine_id: Uuid,
    /// How many sandboxes still have the normal network, although it was taken away. As their
    /// host said last, which may be long ago while it is offline.
    still_normal: i64,
    /// How many may have any network, because their host can't say or hasn't yet.
    unknown_networks: i64,
}

/// How many sandboxes differ from what their machine gives new ones. Their hosts said so, which older
/// workers never do.
#[derive(Clone, Copy, Default, sqlx::FromRow, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Roots {
    #[serde(skip)]
    machine_id: Uuid,
    /// Programs still run as root there, although new ones wouldn't have that any more.
    still_root: i64,
    /// They don't yet, although new ones would.
    not_root_yet: i64,
    /// New ones wouldn't either, because of their image.
    no_root_by_image: i64,
}

/// A personal sandbox where a session could start.
#[derive(serde::Serialize)]
pub struct Personal {
    id: Uuid,
    name: String,
    /// Whether it runs directly on the host. The machine may make new ones in another way by now.
    direct: bool,
    /// Why none can right now, if so.
    pub unavailable: Option<String>,
    /// Why one would have to wait there, if so.
    pub full: Option<Full>,
}

/// The agent that a sandbox starts for.
#[derive(Clone, Copy)]
pub enum Work {
    Nothing,
    /// That of a new session.
    New,
    /// That of this session, which may wait for it already.
    Of(Uuid),
}

/// What a new sandbox is for.
#[derive(Clone, Copy, PartialEq)]
pub enum New {
    /// One session, or whatever its owner does by hand.
    Separate,
    /// The person's sessions can work together there.
    Personal,
    /// The same, after a reset. It takes the slot and the storage of the one before it.
    Again,
}

/// Why someone can't do something with a sandbox or a machine.
pub enum Denied {
    /// It isn't theirs to use, or doesn't exist.
    Missing,
    /// It isn't possible now, and this says why.
    Unavailable(String),
    /// There is no place for it now. A prompt can wait for one.
    Full(Full),
    /// They have to read this before an agent can work without asking there.
    Unread(Vec<Warning>),
}

impl Denied {
    pub fn unavailable<T>(reason: &str) -> Result<T, Self> {
        Err(Self::Unavailable(reason.into()))
    }
}

impl Sandboxes {
    pub fn new(pool: PgPool, access: Access, hosts: Hosts) -> Self {
        Self {
            programs: Programs::new(pool.clone()),
            pool,
            access,
            hosts,
        }
    }

    /// The person's own sandboxes, on one machine or all of them, newest first. That
    /// includes machines they can't use any more.
    pub async fn list(&self, of: &SignedIn, machine: Option<Uuid>) -> sqlx::Result<Vec<Sandbox>> {
        let query = format!(
            "{SANDBOX} WHERE owner_id = $1 AND machine_id = coalesce($2, machine_id)
             ORDER BY s.created_at DESC"
        );
        let rows: Vec<Row> = sqlx::query_as(sqlx::AssertSqlSafe(query))
            .bind(of.user_id)
            .bind(machine)
            .fetch_all(&self.pool)
            .await?;
        let describe = |row: Row| row.describe(&self.hosts);
        Ok(rows.into_iter().map(describe).collect())
    }

    /// Finds one of the person's own sandboxes.
    pub async fn get(&self, of: &SignedIn, id: Uuid) -> sqlx::Result<Option<Sandbox>> {
        let query = format!("{SANDBOX} WHERE s.id = $1 AND owner_id = $2");
        let row: Option<Row> = sqlx::query_as(sqlx::AssertSqlSafe(query))
            .bind(id)
            .bind(of.user_id)
            .fetch_optional(&self.pool)
            .await?;
        Ok(row.map(|row| row.describe(&self.hosts)))
    }

    /// The person's sandboxes that should run, each with its host.
    pub async fn running_of(&self, owner: Uuid) -> sqlx::Result<Vec<(Uuid, Uuid)>> {
        sqlx::query_as(
            "SELECT host_id, s.id FROM sandboxes s JOIN machines m ON m.id = machine_id
             WHERE owner_id = $1 AND wanted = 'running'",
        )
        .bind(owner)
        .fetch_all(&self.pool)
        .await
    }

    /// What each of these machines is using. Leaves out those that are offline.
    pub async fn usage(&self, machines: &[Machine]) -> sqlx::Result<HashMap<Uuid, MachineUsage>> {
        let mut total = HashMap::new();
        let mut measured = HashMap::new();
        for machine in machines {
            if let Some(reported) = self.hosts.reported(machine.host_id) {
                total.insert(machine.id, MachineUsage::default());
                measured.extend(reported);
            }
        }
        let online: Vec<Uuid> = total.keys().copied().collect();
        let sandboxes: Vec<(Uuid, Uuid, bool)> = sqlx::query_as(
            "SELECT id, machine_id, coalesce(reported = 'running', false) FROM sandboxes
             WHERE machine_id = ANY($1)",
        )
        .bind(online)
        .fetch_all(&self.pool)
        .await?;
        for (id, machine, running) in sandboxes {
            let machine = total.entry(machine).or_default();
            machine.sandboxes += 1;
            machine.running += u32::from(running);
            if let Some(usage) = measured.get(&id).and_then(|reported| reported.usage) {
                let add = |total: &mut u64, more: u64| *total = total.saturating_add(more);
                add(&mut machine.cpu_millis, usage.cpu_millis.into());
                add(&mut machine.memory_bytes, usage.memory_bytes);
                add(
                    &mut machine.disk_bytes,
                    usage.disk_bytes.unwrap_or_default(),
                );
            }
        }
        Ok(total)
    }

    /// Where a machine and its sandboxes may not have the same network, for each of these.
    pub async fn networks(&self, machines: &[Machine]) -> sqlx::Result<HashMap<Uuid, Networks>> {
        let machines: Vec<Uuid> = machines.iter().map(|machine| machine.id).collect();
        let counted: Vec<Networks> = sqlx::query_as(
            "SELECT machine_id, count(*) FILTER (WHERE unknown) AS unknown_networks,
                 count(*) FILTER (WHERE NOT unknown AND has = 'normal'
                     AND chosen IS DISTINCT FROM 'normal') AS still_normal
             FROM (
                 SELECT machine_id, s.network AS has, m.network AS chosen,
                     -- Older workers don't say, but nothing connects from one that has stopped.
                     network_unknown OR tells_networks IS FALSE AND (has_run OR wanted = 'running')
                         AND reported IS DISTINCT FROM 'stopped' AS unknown
                 FROM sandboxes s JOIN machines m ON m.id = machine_id JOIN hosts h ON h.id = host_id
                 WHERE m.id = ANY($1)
             ) one
             GROUP BY machine_id",
        )
        .bind(machines)
        .fetch_all(&self.pool)
        .await?;
        let of = |one: Networks| (one.machine_id, one);
        Ok(counted.into_iter().map(of).collect())
    }

    pub async fn roots(&self, machines: &[Machine]) -> sqlx::Result<HashMap<Uuid, Roots>> {
        let machines: Vec<Uuid> = machines.iter().map(|machine| machine.id).collect();
        let counted: Vec<Roots> = sqlx::query_as(
            concat!(
                "SELECT machine_id,
                     count(*) FILTER (WHERE has_root AND NOT ", gives_root!(), ") AS still_root,
                     count(*) FILTER (WHERE NOT has_root AND ", gives_root!(), "
                         AND NOT ", image_prevents_root!(), ") AS not_root_yet,
                     count(*) FILTER (WHERE ", gives_root!(), "
                         AND ", image_prevents_root!(), ") AS no_root_by_image
                 FROM sandboxes s JOIN machines m ON m.id = machine_id JOIN hosts h ON h.id = host_id
                 WHERE m.id = ANY($1) AND wanted <> 'deleted'
                 GROUP BY machine_id"
            ),
        )
        .bind(machines)
        .fetch_all(&self.pool)
        .await?;
        Ok(counted
            .into_iter()
            .map(|one| (one.machine_id, one))
            .collect())
    }

    /// Returns the new sandbox's ID. The person's sessions can work together in a `personal` one.
    pub async fn create(
        &self,
        by: &SignedIn,
        machine: Uuid,
        name: &Name,
        personal: bool,
    ) -> sqlx::Result<Result<Uuid, Denied>> {
        let new = if personal {
            New::Personal
        } else {
            New::Separate
        };
        let mut change = self.pool.begin().await?;
        lock_owner(&mut change, by.user_id).await?;
        // So that nobody else can take the same place or change the machine.
        lock_host_of_machine(&mut change, machine).await?;
        let created = self
            .create_in(&mut change, by, machine, name, new, None)
            .await?;
        let (id, machine, _) = match created {
            Ok(created) => created,
            Err(denied) => return Ok(Err(denied)),
        };
        change.commit().await?;
        self.hosts.sync(machine.host_id);
        Ok(Ok(id))
    }

    /// Gives the person a personal sandbox on a machine, unless they have one. Returns its ID.
    pub async fn set_up(&self, by: &SignedIn, machine: Uuid) -> sqlx::Result<Result<Uuid, Denied>> {
        let mut change = self.pool.begin().await?;
        lock_owner(&mut change, by.user_id).await?;
        // Another request for the same waits here, and then finds what this one made.
        lock_host_of_machine(&mut change, machine).await?;
        if usable_machine(&mut *change, by.user_id, machine)
            .await?
            .is_none()
        {
            return Ok(Err(Denied::Missing));
        }
        let existing: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM sandboxes
             WHERE owner_id = $1 AND machine_id = $2 AND personal AND wanted <> 'deleted'
             ORDER BY created_at LIMIT 1",
        )
        .bind(by.user_id)
        .bind(machine)
        .fetch_optional(&mut *change)
        .await?;
        if let Some(existing) = existing {
            return Ok(Ok(existing));
        }
        let name = Name::fixed(PERSONAL);
        let created = self
            .create_in(&mut change, by, machine, &name, New::Personal, None)
            .await?;
        let (id, machine, _) = match created {
            Ok(created) => created,
            Err(denied) => return Ok(Err(denied)),
        };
        change.commit().await?;
        self.hosts.sync(machine.host_id);
        Ok(Ok(id))
    }

    /// The person's own personal sandboxes on each of these machines, the oldest first.
    pub async fn personal(
        &self,
        of: &SignedIn,
        machines: &[Machine],
    ) -> sqlx::Result<HashMap<Uuid, Vec<Personal>>> {
        let ids: Vec<Uuid> = machines.iter().map(|machine| machine.id).collect();
        let query = format!(
            "{SANDBOX} WHERE owner_id = $1 AND machine_id = ANY($2) AND personal
                 AND wanted <> 'deleted' ORDER BY s.created_at"
        );
        let rows: Vec<Row> = sqlx::query_as(sqlx::AssertSqlSafe(query))
            .bind(of.user_id)
            .bind(ids)
            .fetch_all(&self.pool)
            .await?;
        let lines = self.lines(machines).await?;
        let mut all: HashMap<Uuid, Vec<Personal>> = HashMap::new();
        for row in rows {
            let Some(machine) = machines.iter().find(|one| one.id == row.machine_id) else {
                continue;
            };
            // One that runs has its place already.
            let need = need(row.cpu_millis, row.memory_mb);
            let start = Start {
                owner: of.user_id,
                sandbox: (row.wanted != "running").then_some(need),
                agent: None,
                works_in: Some(row.id),
            };
            let line = lines.get(&machine.host_id);
            all.entry(machine.id).or_default().push(Personal {
                id: row.id,
                name: row.name,
                direct: row.backend == ACCOUNTS,
                unavailable: self
                    .why_closed(machine, Some(&row.backend))
                    .map(String::from),
                full: line.and_then(|line| line.why_full(machine, &start)),
            });
        }
        Ok(all)
    }

    /// Makes a personal sandbox ready for a new session, as part of a change that has locked
    /// the host. `agent` is as in [`Self::create_in`].
    pub async fn enter_in(
        &self,
        change: &mut PgConnection,
        by: &SignedIn,
        machine: Uuid,
        id: Uuid,
        agent: Option<Need>,
    ) -> sqlx::Result<Result<Created, Denied>> {
        let Some(machine) = usable_machine(&mut *change, by.user_id, machine).await? else {
            return Ok(Err(Denied::Missing));
        };
        let found = lock(change, by, id).await?;
        let found = found.filter(|found| found.personal && found.machine_id == machine.id);
        let Some(found) = found else {
            return Ok(Denied::unavailable(
                "Your sandbox on this machine was reset or deleted. Choose the machine again.",
            ));
        };
        // Also if it runs already, because a session is new work.
        if let Some(reason) = self.why_closed(&machine, Some(&found.backend)) {
            return Ok(Denied::unavailable(reason));
        }
        Ok(
            match self
                .set_running_in(change, by, id, true, agent, Work::New)
                .await?
            {
                Ok(_) => Ok((id, machine, None)),
                Err(Denied::Full(full)) => Ok((id, machine, Some(full.waits))),
                Err(denied) => Err(denied),
            },
        )
    }

    /// As part of a change that has locked the host. `agent` is what an agent daemon
    /// needs along with it. Tell the host afterward. If there is no place for it to run, it is
    /// there but stopped.
    pub async fn create_in(
        &self,
        change: &mut PgConnection,
        by: &SignedIn,
        machine: Uuid,
        name: &Name,
        new: New,
        agent: Option<Need>,
    ) -> sqlx::Result<Result<Created, Denied>> {
        let Some(machine) = usable_machine(&mut *change, by.user_id, machine).await? else {
            return Ok(Err(Denied::Missing));
        };
        if let Some(reason) = self.why_closed(&machine, None) {
            return Ok(Denied::unavailable(reason));
        }
        let personal = new != New::Separate;
        if personal {
            // Nobody can add another one meanwhile, because the host is locked.
            let same = sqlx::query(
                "SELECT 1 FROM sandboxes WHERE machine_id = $1 AND owner_id = $2 AND personal
                     AND wanted <> 'deleted' AND lower(name) = lower($3)",
            )
            .bind(machine.id)
            .bind(by.user_id)
            .bind(name.as_str())
            .fetch_optional(&mut *change)
            .await?;
            if same.is_some() {
                return Ok(Denied::unavailable(
                    "You already have a sandbox with this name there. Choose another one.",
                ));
            }
        }
        let mut line = Line::on(change, &self.hosts, machine.host_id).await?;
        // Whoever has too much already must still be able to reset what they have.
        if new != New::Again {
            if let Some(reason) = line.why_no_more(&machine, by.user_id) {
                return Ok(Err(Denied::Unavailable(reason)));
            }
        } else if let Some(reason) = line.why_no_storage(&machine, by.user_id)
            && has_old_worker(&mut *change, machine.host_id).await?
        {
            // It would delete the sandbox, and then refuse to make the new one.
            return Ok(Err(Denied::Unavailable(format!(
                "{reason} You can reset your sandbox once there is room, or once an \
                 administrator has updated the worker there."
            ))));
        }
        let need = need(machine.sandboxes.cpu_millis, machine.sandboxes.memory_mb);
        let start = Start {
            owner: by.user_id,
            sandbox: Some(need),
            agent,
            works_in: None,
        };
        let full = line.join(&machine, &start).err();
        let id: Option<Uuid> = sqlx::query_scalar(
            "INSERT INTO sandboxes (machine_id, owner_id, name, personal, backend, image, cpu_millis,
                 memory_mb, wanted, reported, replaces, root, setup)
             SELECT id, $2, $3, $4, backend, image, cpu_millis, memory_mb, $5,
                 -- Its host has nothing to stop.
                 CASE WHEN $5 = 'stopped' THEN $5 END, $6, root <> 'off',
                 CASE WHEN script <> '' THEN setup END
             FROM machines
             WHERE id = $1 AND backend IS NOT NULL
             RETURNING id",
        )
        .bind(machine.id)
        .bind(by.user_id)
        .bind(name.as_str())
        .bind(personal)
        .bind(if full.is_none() { "running" } else { "stopped" })
        .bind(new == New::Again)
        .fetch_optional(&mut *change)
        .await?;
        let Some(id) = id else {
            return Ok(Err(Denied::Missing));
        };
        Entry::new(Action::SandboxCreated)
            .by(&by.username)
            .detail(&format!("Machine {}", machine.name))
            .record(&mut *change)
            .await?;
        Ok(Ok((id, machine, full.map(|full| full.waits))))
    }

    /// Why nothing new can run on a machine, if so, whether or not there is room. An existing sandbox
    /// has the `backend` that it was made with.
    fn why_closed(&self, machine: &Machine, backend: Option<&str>) -> Option<&'static str> {
        let is_new = backend.is_none();
        let backend = backend.or(machine.sandboxes.backend.as_deref());
        let network = machine.network.network;
        if machine.sandboxes.backend.is_none() {
            Some(
                "An administrator has to set up this machine first. How it runs sandboxes isn't \
                 chosen yet.",
            )
        } else if let Some(reason) =
            backend.and_then(|one| direct::why_not(one, machine.host_direct, network))
        {
            Some(reason)
        } else if machine.network.network.is_none() {
            Some("An administrator has to set up this machine first. Its network isn't chosen yet.")
        } else if machine.needs_update() {
            Some(WORKER_TOO_OLD)
        } else if is_new && machine.needs_update_for_script() {
            Some(TOO_OLD_FOR_SCRIPT)
        } else if !machine.takes_new_work() {
            Some("This machine is draining, so nothing new can run there.")
        } else if !self.hosts.is_online(machine.host_id) {
            Some("This machine is offline.")
        } else {
            None
        }
    }

    /// Whether each of these machines can take a new sandbox of this person.
    pub async fn openings(
        &self,
        of: &SignedIn,
        machines: &[Machine],
    ) -> sqlx::Result<Vec<Opening>> {
        let restored = self.hosts.are_closed().await?;
        let lines = self.lines(machines).await?;
        let opening = |machine: &Machine| {
            let closed = restored.then_some(backup::CLOSED);
            let closed = closed.or_else(|| self.why_closed(machine, None));
            let closed = closed.map(String::from);
            let start = Start {
                owner: of.user_id,
                sandbox: Some(need(
                    machine.sandboxes.cpu_millis,
                    machine.sandboxes.memory_mb,
                )),
                agent: None,
                works_in: None,
            };
            let Some(line) = lines.get(&machine.host_id) else {
                return Opening::default();
            };
            let unavailable = closed.or_else(|| line.why_no_more(machine, of.user_id));
            Opening {
                room: line
                    .room(machine, of.user_id)
                    .filter(|_| unavailable.is_none()),
                full: line.why_full(machine, &start),
                share: Some(line.own_share(machine, of.user_id)),
                unavailable,
            }
        };
        Ok(machines.iter().map(opening).collect())
    }

    /// Who waits on the hosts of these machines.
    async fn lines(&self, machines: &[Machine]) -> sqlx::Result<HashMap<Uuid, Line>> {
        let mut connection = self.pool.acquire().await?;
        let mut lines = HashMap::new();
        for machine in machines {
            if let hash_map::Entry::Vacant(place) = lines.entry(machine.host_id) {
                place.insert(Line::on(&mut connection, &self.hosts, machine.host_id).await?);
            }
        }
        Ok(lines)
    }

    /// What is taken on these machines and on their hosts.
    pub async fn capacity(&self, machines: &[Machine]) -> sqlx::Result<Capacity> {
        let hosts: Vec<Uuid> = machines.iter().map(|machine| machine.host_id).collect();
        self.capacity_of(&hosts).await
    }

    pub async fn capacity_of(&self, hosts: &[Uuid]) -> sqlx::Result<Capacity> {
        let mut connection = self.pool.acquire().await?;
        Capacity::measure(&mut connection, &self.hosts, hosts).await
    }

    /// Starts or stops one of the person's own sandboxes.
    pub async fn set_running(
        &self,
        by: &SignedIn,
        id: Uuid,
        running: bool,
    ) -> sqlx::Result<Result<(), Denied>> {
        let mut change = self.pool.begin().await?;
        lock_host_of(&mut change, by, id).await?;
        let changed = self
            .set_running_in(&mut change, by, id, running, None, Work::Nothing)
            .await?;
        let host = match changed {
            Ok(host) => host,
            Err(denied) => return Ok(Err(denied)),
        };
        change.commit().await?;
        if running {
            self.hosts.sync(host);
        } else {
            self.hosts.sync_stopped(host);
        }
        Ok(Ok(()))
    }

    /// Like `create_in`, for one that exists. `work` says whether one more agent goes to work
    /// there. Returns its host.
    pub async fn set_running_in(
        &self,
        change: &mut PgConnection,
        by: &SignedIn,
        id: Uuid,
        running: bool,
        agent: Option<Need>,
        work: Work,
    ) -> sqlx::Result<Result<Uuid, Denied>> {
        let Some(found) = lock(change, by, id).await? else {
            return Ok(Err(Denied::Missing));
        };
        // It has its place already, but the agent daemon beside it may have none.
        let runs = found.wanted == "running";
        if running && runs && agent.is_none() && matches!(work, Work::Nothing) {
            return Ok(Ok(found.host_id));
        }
        if running {
            // Losing access to the machine still allows stopping and deleting.
            let machine = usable_machine(&mut *change, by.user_id, found.machine_id).await?;
            let Some(machine) = machine else {
                return Ok(Err(Denied::Missing));
            };
            if !runs {
                // Its worker would start it with that network again.
                if found.network == Some(NetworkKind::Normal) && found.tells_networks == Some(false)
                {
                    return Ok(Denied::unavailable(WORKER_TOO_OLD));
                }
                if let Some(reason) = self.why_closed(&machine, Some(&found.backend)) {
                    return Ok(Denied::unavailable(reason));
                }
            }
            let start = Start {
                owner: by.user_id,
                sandbox: (!runs).then(|| need(found.cpu_millis, found.memory_mb)),
                agent,
                works_in: (!matches!(work, Work::Nothing)).then_some(id),
            };
            let mut line = Line::on(change, &self.hosts, found.host_id).await?;
            // One that waits already is in the line, and must not take a second place there.
            let turn = match work {
                Work::Of(session) => line.turn_of(session),
                _ => None,
            };
            if let Err(full) = turn.unwrap_or_else(|| line.join(&machine, &start)) {
                return Ok(Err(Denied::Full(full)));
            }
            if runs {
                return Ok(Ok(found.host_id));
            }
        }
        want(change, id, if running { "running" } else { "stopped" }).await?;
        if !running {
            stop_in_sandboxes(change, &[id], Because::Owner).await?;
        }
        Ok(Ok(found.host_id))
    }

    /// Everything that the server knows on a host, and what is gone of the rest.
    pub async fn wanted_on(&self, host: Uuid) -> anyhow::Result<v1::Sandboxes> {
        // First, because opening the server has every host get another list.
        let closed = self.hosts.are_closed().await?;
        let mut change = self.pool.begin().await?;
        stop_without_access(&mut change).await?;
        change.commit().await?;
        // Before the sandboxes. A new network stops some of those together with the change, so a host never
        // hears of the network without that.
        let query = format!("{MACHINE} WHERE host_id = $1");
        let machines: Vec<Machine> = sqlx::query_as(sqlx::AssertSqlSafe(query))
            .bind(host)
            .fetch_all(&self.pool)
            .await?;
        let query = format!("{SANDBOX} WHERE host_id = $1 ORDER BY s.created_at");
        let rows: Vec<Row> = sqlx::query_as(sqlx::AssertSqlSafe(query))
            .bind(host)
            .fetch_all(&self.pool)
            .await?;
        let owners: BTreeSet<_> = rows
            .iter()
            .map(|row| (row.machine_id, row.owner_id))
            .collect();
        let mut authors = git::authors_on(&self.pool, host).await?;
        let mut folder_authors = git::folder_authors_on(&self.pool, host).await?;
        let waiting = waiting_for_update(&self.pool, host).await?;
        let describe = |row: Row| v1::Sandbox {
            author: authors.remove(&row.id),
            folder_authors: folder_authors.remove(&row.id).unwrap_or_default(),
            id: row.id.to_string(),
            owner_id: row.owner_id.to_string(),
            machine_id: row.machine_id.to_string(),
            wanted: match row.wanted.as_str() {
                "running"
                    if !waiting.contains_key(&row.id)
                        && direct::why_not(&row.backend, row.host_direct, row.machine_network)
                            .is_none() =>
                {
                    Wanted::Running
                }
                "deleted" => Wanted::Deleted,
                _ => Wanted::Stopped,
            }
            .into(),
            has_run: row.has_run,
            backend: row.backend,
            image: row.image,
            cpu_millis: row.cpu_millis.unsigned_abs(),
            memory_mb: row.memory_mb.unsigned_abs(),
            agent: None,
            replaces: row.replaces,
            wanted_number: Some(row.wanted_number),
            // Someone may have turned it off while there was no room to make this one.
            root: row.root && row.machine_gives_root,
            root_anyway: row.root_anyway,
            setup: row.setup,
        };
        let agents = agents::wanted_on(&self.pool, host).await?;
        let limits: Option<Limits> = sqlx::query_as("SELECT * FROM hosts WHERE id = $1")
            .bind(host)
            .fetch_optional(&self.pool)
            .await?;
        let mut connection = self.pool.acquire().await?;
        let exceptions = Exceptions::on(&mut connection, &[host]).await?;
        drop(connection);
        let earlier: Vec<(Uuid, Vec<u8>)> = sqlx::query_as(
            "SELECT machine_id, sha256 FROM earlier_setups JOIN machines m ON m.id = machine_id
             WHERE host_id = $1",
        )
        .bind(host)
        .fetch_all(&self.pool)
        .await?;
        let mut earlier: HashMap<_, _> = earlier.into_iter().collect();
        let machine = |machine: Machine| v1::Machine {
            id: machine.id.to_string(),
            limits: Some(of_machine(&machine)),
            shares: owners
                .iter()
                .filter(|(on, _)| *on == machine.id)
                .map(|(_, owner)| v1::Share {
                    owner_id: owner.to_string(),
                    limits: Some(exceptions.share(&machine, *owner).into()),
                })
                .collect(),
            network: Some(machine.network.into()),
            earlier_setup: earlier.remove(&machine.id),
        };
        let kept: Vec<Uuid> = self.hosts.kept(host).iter().map(|kept| kept.id).collect();
        let removed_ids =
            sqlx::query_scalar("SELECT id::text FROM removed_sandboxes WHERE id = ANY($1)")
                .bind(kept)
                .fetch_all(&self.pool)
                .await?;
        let mut wanted = v1::Sandboxes {
            removed_ids,
            sandboxes: rows.into_iter().map(describe).chain(agents).collect(),
            machines: machines.into_iter().map(machine).collect(),
            limits: limits.map(v1::Limits::from),
            programs: self.programs.wanted_on(host).await?,
            setups: setups::wanted_on(&self.pool, host).await?,
        };
        if closed {
            // It may be the wrong backup, and another one could still know what this one doesn't.
            wanted.removed_ids.clear();
            for sandbox in &mut wanted.sandboxes {
                sandbox.set_wanted(Wanted::Stopped);
            }
        }
        Ok(wanted)
    }

    /// Gives people what a host kept for them, for example because it is newer than the backup
    /// that this server was restored from. A host can only do that for its own machines, and
    /// for people whose ID it knows, because they had a sandbox there.
    pub async fn give_back(&self, host: Uuid) -> sqlx::Result<()> {
        for kept in self.hosts.kept(host) {
            let Some(owner) = kept.owner else { continue };
            let mut change = self.pool.begin().await?;
            lock_owner(&mut change, owner).await?;
            lock_host(&mut change, host).await?;
            let Some(machine) = kept.machine else {
                sqlx::query(
                    "INSERT INTO agents (id, host_id, owner_id, backend, cpu_millis, memory_mb,
                         outlived_restore, logins_unchecked, after_restore)
                     SELECT $1, h.id, u.id, $4, agent_cpu_millis, agent_memory_mb, true, true,
                         'sessions'
                     FROM hosts h, users u
                     WHERE h.id = $2 AND u.id = $3
                         AND NOT EXISTS (SELECT 1 FROM removed_sandboxes WHERE id = $1)
                     -- They may have a newer one here, and can only use one.
                     ON CONFLICT DO NOTHING",
                )
                .bind(kept.id)
                .bind(host)
                .bind(owner)
                .bind(kept.backend)
                .execute(&mut *change)
                .await?;
                change.commit().await?;
                continue;
            };
            // Never as the personal one, because they may have that by now. It has run, so its
            // files are lost if it is missing later. What it may use is what its machine gives.
            let given: Option<(String, String)> = sqlx::query_as(
                "INSERT INTO sandboxes (id, machine_id, owner_id, name, backend, image, cpu_millis,
                     memory_mb, wanted, has_run, network_unknown)
                 SELECT $1, m.id, u.id, $5, $6, image, cpu_millis, memory_mb, 'stopped', true, true
                 FROM machines m, users u
                 WHERE m.id::text = $2 AND host_id = $3 AND u.id = $4
                     AND NOT EXISTS (SELECT 1 FROM removed_sandboxes WHERE id = $1)
                     -- Or a host could make them up without end.
                     AND $7 > (
                         SELECT count(*) FROM sandboxes s JOIN machines o ON o.id = s.machine_id
                         WHERE o.host_id = $3 AND s.name = $5)
                 ON CONFLICT DO NOTHING
                 RETURNING (SELECT name FROM machines WHERE id = machine_id),
                     (SELECT username FROM users WHERE id = owner_id)",
            )
            .bind(kept.id)
            .bind(machine)
            .bind(host)
            .bind(owner)
            .bind(GIVEN_BACK)
            .bind(kept.backend)
            .bind(MOST_KEPT as i64)
            .fetch_optional(&mut *change)
            .await?;
            if let Some((machine, owner)) = given {
                Entry::new(Action::SandboxGivenBack)
                    .about(&owner)
                    .detail(&format!("Machine {machine}"))
                    .record(&mut *change)
                    .await?;
            }
            change.commit().await?;
        }
        self.hosts.sync(host);
        Ok(())
    }

    /// What a host keeps although nobody here owns it.
    pub async fn unowned(&self, host: Uuid) -> sqlx::Result<Unowned> {
        let mut connection = self.pool.acquire().await?;
        let kept = self.unowned_in(&mut connection, host).await?;
        let sizes = kept.iter().filter_map(|kept| kept.disk_bytes);
        Ok(Unowned {
            count: kept.len(),
            disk_bytes: sizes.fold(0, u64::saturating_add),
            mark: mark(&kept),
        })
    }

    async fn unowned_in(&self, change: &mut PgConnection, host: Uuid) -> sqlx::Result<Vec<Kept>> {
        let mut kept = self.hosts.kept(host);
        // Not those that `give_back` may only not have reached yet.
        let unowned: Vec<Uuid> = sqlx::query_scalar(
            "SELECT k.id FROM unnest($2::uuid[], $3::uuid[], $4::text[]) AS k (id, owner, machine)
             WHERE NOT EXISTS (SELECT 1 FROM removed_sandboxes WHERE id = k.id)
                 AND NOT EXISTS (SELECT 1 FROM sandboxes WHERE id = k.id)
                 AND NOT EXISTS (SELECT 1 FROM agents WHERE id = k.id)
                 AND NOT (EXISTS (SELECT 1 FROM users WHERE id = k.owner) AND CASE
                     WHEN k.machine IS NULL THEN NOT EXISTS (
                         SELECT 1 FROM agents WHERE host_id = $1 AND owner_id = k.owner)
                     ELSE EXISTS (
                         SELECT 1 FROM machines WHERE host_id = $1 AND id::text = k.machine)
                     END)",
        )
        .bind(host)
        .bind(kept.iter().map(|kept| kept.id).collect::<Vec<_>>())
        .bind(kept.iter().map(|kept| kept.owner).collect::<Vec<_>>())
        .bind(
            kept.iter()
                .map(|kept| kept.machine.clone())
                .collect::<Vec<_>>(),
        )
        .fetch_all(change)
        .await?;
        let unowned: HashSet<Uuid> = unowned.into_iter().collect();
        kept.retain(|kept| unowned.contains(&kept.id));
        Ok(kept)
    }

    /// Deletes what nobody owns on a host, if it is still what the administrator saw.
    pub async fn delete_unowned(
        &self,
        by: &SignedIn,
        host: Uuid,
        seen: &str,
    ) -> sqlx::Result<Result<(), Denied>> {
        let mut change = self.pool.begin().await?;
        let Some(name) = lock_host(&mut change, host).await? else {
            return Ok(Err(Denied::Missing));
        };
        let kept = self.unowned_in(&mut change, host).await?;
        if mark(&kept) != seen {
            return Ok(Denied::unavailable(
                "What this host keeps has changed in the meantime. Look at it again.",
            ));
        }
        let ids: Vec<Uuid> = kept.iter().map(|kept| kept.id).collect();
        sqlx::query(
            "INSERT INTO removed_sandboxes (id) SELECT unnest($1::uuid[]) ON CONFLICT DO NOTHING",
        )
        .bind(ids)
        .execute(&mut *change)
        .await?;
        Entry::new(Action::KeptDeleted)
            .by(&by.username)
            .about(&name)
            .detail(&kept.len().to_string())
            .record(&mut *change)
            .await?;
        change.commit().await?;
        self.hosts.sync(host);
        Ok(Ok(()))
    }

    /// Records what a host found. It can only speak for its own machines. What it found before it
    /// heard of the last change doesn't count: a sandbox that still ran then may be about to stop,
    /// and an agent would start to work in it. It looks again as soon as it hears of the change.
    pub async fn report(&self, host: Uuid, reports: &SandboxReports) -> sqlx::Result<()> {
        let mut reports: Vec<_> = reports.reports.iter().collect();
        // Everyone locks sandboxes in this order.
        reports.sort_by_key(|report| Uuid::parse_str(&report.id).ok());
        let mut gone = Vec::new();
        let mut failed = Vec::new();
        let mut stopped = Vec::new();
        // All at once, or people would see some sandboxes as they were before this report.
        let mut change = self.pool.begin().await?;
        lock_host(&mut change, host).await?;
        let waiting = waiting_for_update(&mut *change, host).await?;
        for report in reports {
            let Ok(id) = Uuid::parse_str(&report.id) else {
                continue;
            };
            let reported = match report.status() {
                Status::Preparing => "preparing",
                Status::Running => "running",
                Status::Stopped => "stopped",
                Status::Failed => "failed",
                Status::Gone => {
                    gone.push(id);
                    continue;
                }
                Status::Unspecified => continue,
            };
            // The database can't store that character, and would refuse the whole report.
            let short = |said: &str| -> String {
                let said = said.chars().filter(|&one| one != '\0');
                said.take(300).collect()
            };
            let mut problem = short(&report.problem);
            let mut reported = reported;
            if let Some(why) = waiting.get(&id) {
                match reported {
                    "running" => reported = "preparing",
                    "stopped" => (reported, problem) = ("failed", (*why).into()),
                    _ => {}
                }
            }
            let network = NetworkKind::told(report.network());
            let before: Option<Option<String>> = sqlx::query_scalar(
                "UPDATE sandboxes s SET reported = $3, problem = $4,
                     network = CASE WHEN known THEN $5 ELSE s.network END,
                     network_unknown = s.network_unknown AND NOT known,
                     asleep_since = CASE WHEN s.wanted <> 'running' OR $3 <> 'running'
                         THEN s.asleep_since END,
                     ended_programs = CASE WHEN s.wanted <> 'running' OR $3 <> 'running'
                         THEN s.ended_programs END,
                     has_run = s.has_run OR $3 = 'running',
                     workspace = coalesce($8, s.workspace),
                     has_root = coalesce($9, s.has_root),
                     root_problem = CASE WHEN $9 IS NULL THEN s.root_problem ELSE $10 END,
                     earlier_setup = s.earlier_setup OR $11
                 FROM (
                     SELECT m.id, tells_networks IS NOT FALSE AND NOT $6 AS known
                     FROM machines m JOIN hosts h ON h.id = host_id WHERE host_id = $2
                 ) m, sandboxes before
                 WHERE s.id = $1 AND before.id = s.id AND m.id = s.machine_id
                     AND ($7::bigint IS NULL OR s.wanted_number = $7)
                     AND ((s.reported, s.problem, s.workspace, s.has_root, s.root_problem)
                             IS DISTINCT FROM ($3, $4, coalesce($8, s.workspace),
                                 coalesce($9, s.has_root),
                                 CASE WHEN $9 IS NULL THEN s.root_problem ELSE $10 END)
                         OR $11 AND NOT s.earlier_setup
                         OR known AND (s.network IS DISTINCT FROM $5 OR s.network_unknown))
                 RETURNING before.reported",
            )
            .bind(id)
            .bind(host)
            .bind(reported)
            .bind(&problem)
            .bind(network)
            .bind(report.network_unknown)
            .bind(report.wanted_number)
            .bind(is_folder(&report.workspace).then_some(&report.workspace))
            .bind(report.root)
            .bind(short(&report.root_problem))
            .bind(report.earlier_setup)
            .fetch_optional(&mut *change)
            .await?;
            // Otherwise it may still run, while its host is too busy to say so.
            if let Some(before) = before
                && reported == "failed"
                && (report.no_place || before.as_deref() == Some("preparing"))
            {
                failed.push(id);
            }
            // Missing while it doesn't run, which changes nothing about what it ran last.
            if let Some(program) = &report.program {
                updates::report(&mut change, host, id, program).await?;
                updates::report_start(&mut change, host, id, report, program).await?;
            }
            let changed = sqlx::query(
                "UPDATE agents SET reported = $3, problem = $4 WHERE id = $1 AND host_id = $2
                     AND (reported, problem) IS DISTINCT FROM ($3, $4)",
            )
            .bind(id)
            .bind(host)
            .bind(reported)
            .bind(problem)
            .execute(&mut *change)
            .await?;
            if changed.rows_affected() > 0 && reported == "stopped" {
                stopped.push(id);
            }
        }
        // The host locks out everyone else who changes them in another order.
        stop_in_sandboxes(&mut change, &failed, Because::Sandbox).await?;
        change.commit().await?;
        for id in stopped {
            background::end_with(&self.pool, id).await?;
        }
        // Each on its own, because this also locks its sessions, which come after all sandboxes.
        for id in gone {
            sqlx::query(
                "DELETE FROM sandboxes s USING machines m
                 WHERE s.id = $1 AND m.id = machine_id AND host_id = $2 AND wanted = 'deleted'",
            )
            .bind(id)
            .bind(host)
            .execute(&self.pool)
            .await?;
        }
        Ok(())
    }
}

/// Whether a host may say that a workspace is there. Agents and pages get this path.
fn is_folder(path: &str) -> bool {
    let is_fine = |one: char| one.is_ascii_alphanumeric() || "/._-".contains(one);
    path.starts_with('/') && path.len() <= 200 && path.chars().all(is_fine)
}

/// Says nothing about whose they were.
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Unowned {
    count: usize,
    /// Of those that were measured.
    disk_bytes: u64,
    /// Another one for any others.
    mark: String,
}

/// Nobody can tell the IDs from it.
fn mark(kept: &[Kept]) -> String {
    let mut ids: Vec<[u8; 16]> = kept.iter().map(|kept| kept.id.into_bytes()).collect();
    ids.sort_unstable();
    BASE64_URL_SAFE_NO_PAD.encode(Sha256::digest(ids.concat()))
}

#[derive(sqlx::FromRow)]
struct Found {
    machine_id: Uuid,
    machine_name: String,
    host_id: Uuid,
    personal: bool,
    wanted: String,
    backend: String,
    cpu_millis: i32,
    memory_mb: i32,
    network: Option<NetworkKind>,
    tells_networks: Option<bool>,
}

/// What a stopped sandbox takes once it runs.
pub fn need(cpu_millis: i32, memory_mb: i32) -> Need {
    Need {
        cpu_millis: cpu_millis.unsigned_abs(),
        memory_mb: memory_mb.unsigned_abs(),
        new: false,
        agent: false,
    }
}

/// A new sandbox and its machine, and what it waits for if it can't run yet.
type Created = (Uuid, Machine, Option<Waits>);

/// Whether a machine can take a new sandbox.
#[derive(Default)]
pub struct Opening {
    /// Why it can't, if so.
    pub unavailable: Option<String>,
    /// Why it couldn't run yet, if so.
    pub full: Option<Full>,
    /// How many more fit, or nothing if it can't.
    pub room: Option<u64>,
    /// Always there for a machine that exists.
    pub share: Option<OwnShare>,
}

const WORKER_TOO_OLD: &str = "The worker on this host is too old for the normal network. An \
     administrator has to update it first.";
const TOO_OLD_FOR_SCRIPT: &str = "The worker on this host is too old to prepare the image of this \
     machine. An administrator has to update it first.";

/// What would run on a host with the normal network, although its worker doesn't know that. It
/// couldn't take it away again. Also those that it would make without the script of their machine. Says
/// why, for each. They go on as soon as the worker is new enough.
async fn waiting_for_update(
    from: impl PgExecutor<'_>,
    host: Uuid,
) -> sqlx::Result<HashMap<Uuid, &'static str>> {
    let waiting: Vec<(Uuid, bool)> = sqlx::query_as(
        "SELECT s.id, coalesce(tells_networks IS FALSE AND 'normal' IN (s.network, m.network), false)
         FROM sandboxes s JOIN machines m ON m.id = machine_id
             JOIN hosts h ON h.id = host_id
         WHERE host_id = $1 AND wanted = 'running'
             AND (tells_networks IS FALSE AND 'normal' IN (s.network, m.network)
                 OR s.setup IS NOT NULL AND NOT has_run AND protocol < $2)",
    )
    .bind(host)
    .bind(SETUPS_SINCE.cast_signed())
    .fetch_all(from)
    .await?;
    let why = |(id, network)| match network {
        true => (id, WORKER_TOO_OLD),
        false => (id, TOO_OLD_FOR_SCRIPT),
    };
    Ok(waiting.into_iter().map(why).collect())
}

/// Only for one of the person's own sandboxes, so that nobody waits because of another.
pub(crate) async fn lock_host_of(
    change: &mut PgConnection,
    by: &SignedIn,
    sandbox: Uuid,
) -> sqlx::Result<()> {
    sqlx::query(
        "SELECT 1 FROM hosts WHERE id = (
             SELECT host_id FROM sandboxes s JOIN machines m ON m.id = machine_id
             WHERE s.id = $1 AND owner_id = $2
         ) FOR UPDATE",
    )
    .bind(sandbox)
    .bind(by.user_id)
    .execute(change)
    .await?;
    Ok(())
}

/// Finds one of the person's own sandboxes, unless it is already being deleted.
///
/// Nobody may lock a sandbox with `FOR UPDATE` and then a session, nor a person, a machine or an
/// AI connection. A change that updates a session twice locks all of these too, because PostgreSQL
/// then checks again that they exist. By then the change holds the session, so the two would wait
/// for each other. This weaker lock doesn't get in the way of that check.
async fn lock(change: &mut PgConnection, by: &SignedIn, id: Uuid) -> sqlx::Result<Option<Found>> {
    sqlx::query_as(
        "SELECT machine_id, m.name AS machine_name, host_id, personal, wanted, s.backend,
             s.cpu_millis, s.memory_mb, s.network, tells_networks
         FROM sandboxes s JOIN machines m ON m.id = machine_id JOIN hosts h ON h.id = host_id
         WHERE s.id = $1 AND owner_id = $2 AND wanted <> 'deleted' FOR NO KEY UPDATE OF s",
    )
    .bind(id)
    .bind(by.user_id)
    .fetch_optional(change)
    .await
}

/// As part of a change that has locked the host. Returns that host, to tell it afterward, or
/// nothing if there is no such sandbox or it is already being deleted.
pub async fn delete_in(
    change: &mut PgConnection,
    by: &SignedIn,
    id: Uuid,
) -> sqlx::Result<Option<Uuid>> {
    let Some(found) = lock(change, by, id).await? else {
        return Ok(None);
    };
    want(change, id, "deleted").await?;
    Entry::new(Action::SandboxDeleted)
        .by(&by.username)
        .detail(&format!("Machine {}", found.machine_name))
        .record(change)
        .await?;
    Ok(Some(found.host_id))
}

/// One that slept and has to run is waking up until it does. If someone stops it, it isn't asleep.
/// Nothing that waited to run there starts it again, once someone has stopped it. Locks all its
/// sessions for that, because whoever stops it changes the others next.
pub async fn want(change: &mut PgConnection, id: Uuid, wanted: &str) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE sandboxes SET wanted = $2, stopped_because = NULL, reported = NULL, problem = '',
             used_at = CASE WHEN $2 = 'running' THEN now() ELSE used_at END,
             asleep_since = CASE WHEN $2 = 'running' THEN asleep_since END, awake_until = NULL,
             ended_programs = CASE WHEN $2 = 'running' THEN ended_programs END
         WHERE id = $1",
    )
    .bind(id)
    .bind(wanted)
    .execute(&mut *change)
    .await?;
    if wanted != "running" {
        sqlx::query(
            "UPDATE sessions SET waits_since = NULL, waits_for = NULL
             WHERE waits_since IS NOT NULL AND id IN (
                 SELECT id FROM sessions WHERE sandbox_id = $1 ORDER BY id FOR UPDATE)",
        )
        .bind(id)
        .execute(change)
        .await?;
    }
    Ok(())
}
