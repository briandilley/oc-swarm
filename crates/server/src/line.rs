//! Who waits for a place on a host, and who comes next. A prompt waits if its sandbox, or the
//! agent daemon beside it, can't run yet. Then it goes on by itself.
//!
//! Everything here is worked out again each time, from what runs and who waits. Nobody keeps a
//! place that they don't use.

use std::{
    collections::{HashMap, HashSet},
    convert::Infallible,
    time::Duration,
};

use sqlx::PgConnection;
use swarm_protocol::capacity::Need;
use tokio::time::sleep;
use uuid::Uuid;

use crate::{
    hosts::{Hosts, MACHINE, Machine, lock_host},
    limits::{AgentSize, Capacity, OwnShare},
    people::lock_owner,
    sandboxes::{need, want},
    sessions::{Sessions, needs_agent, take_back},
    stops::Because,
};

/// Some places get free with time, and nobody says so.
const LOOK_EVERY: Duration = Duration::from_secs(10);

/// Nobody wants an agent to start on something days later, and spend their money.
const MOST_HOURS: i32 = 24;

const TOO_OLD: &str = "The repository wasn't cloned, because this waited a day.";
/// Since when prompts of a session `s` wait for a place, or for an agent that can't begin with
/// them. Null if none does. An outage or a restore sets `active_at` back, but a prompt that came
/// later has only waited since then.
pub const WAITS_SINCE: &str = "coalesce(waits_since, (
        SELECT greatest(s.active_at, max(p.created_at)) FROM session_prompts p
        WHERE p.session_id = s.id AND NOT p.sent HAVING count(*) > 0))";
const NOT_READ: &str = "This waited a day and no agent could begin with it. Send it again, and add its files again \
    if it had any.";

/// Sandboxes on one machine all have the same size, so nobody goes ahead there. On another
/// machine of the same host, a smaller one may fit where the next one doesn't. After this many
/// minutes, nobody goes ahead of that one any more.
const MINUTES_TO_GO_AHEAD: i32 = 30;

/// What someone waits for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, sqlx::Type, serde::Serialize)]
#[sqlx(type_name = "text", rename_all = "lowercase")]
#[serde(rename_all = "lowercase")]
pub enum Waits {
    /// They run as many sandboxes there as they may.
    Share,
    /// The machine or its host is full.
    Room,
    /// The machine takes nothing new.
    Draining,
    /// Enough agents work in the sandbox already.
    Agents,
}

impl Waits {
    /// For the owner of a session.
    pub fn explain(self) -> String {
        let why = match self {
            Self::Share => {
                "You already run as many sandboxes on this machine as you may. Your prompt starts \
                 by itself once there is a place."
            }
            Self::Room => {
                "This machine is full right now. Your prompt starts by itself once there is room."
            }
            Self::Draining => {
                "This machine is draining, so nothing new starts there. Your prompt starts by \
                 itself once that ends."
            }
            Self::Agents => {
                "As many agents as possible already work in this sandbox. Your prompt starts by \
                 itself once one of them is done."
            }
        };
        format!("{why} To take it back, stop the session.")
    }
}

/// Why something can't run now, and what its owner reads if they don't wait for it.
#[derive(serde::Serialize)]
pub struct Full {
    #[serde(rename = "for")]
    pub waits: Waits,
    /// It fits on the machine, but its host is full.
    #[serde(skip)]
    pub whole_host: bool,
    pub reason: String,
}

/// What has to start.
pub struct Start {
    pub owner: Uuid,
    /// Nothing if its sandbox runs already.
    pub sandbox: Option<Need>,
    /// Nothing if its agent daemon runs already, or isn't needed.
    pub agent: Option<Need>,
    /// The sandbox that was there before, if one more agent goes to work in it.
    pub works_in: Option<Uuid>,
}

/// Everyone who waits on a host, and what is left once those had their turn who can start.
pub struct Line {
    capacity: Capacity,
    /// Agent daemons that are about to start.
    daemons: HashSet<Uuid>,
    /// How many agents work in each sandbox, or are about to.
    agents: HashMap<Uuid, i64>,
    /// Machines where someone waits for room, so nobody may go ahead of them.
    machines: HashSet<Uuid>,
    /// Someone has waited for so long that nobody on the whole host may go ahead of them.
    everywhere: bool,
    waiting: Vec<Waiting>,
}

pub struct Waiting {
    session: Uuid,
    owner: Uuid,
    machine: Uuid,
    sandbox: Uuid,
    /// What its owner reads now.
    before: Waits,
    /// Nothing if it can start.
    waits: Option<Waits>,
}

impl Line {
    /// Nobody can take a place until `change` ends, if the host is locked first.
    pub async fn on(change: &mut PgConnection, hosts: &Hosts, host: Uuid) -> sqlx::Result<Self> {
        #[derive(sqlx::FromRow)]
        struct Row {
            id: Uuid,
            owner_id: Uuid,
            machine_id: Uuid,
            sandbox_id: Uuid,
            runs: bool,
            cpu_millis: i32,
            memory_mb: i32,
            has_agent: bool,
            waits_for: Waits,
            long: bool,
        }
        let rows: Vec<Row> = sqlx::query_as(
            "SELECT s.id, s.owner_id, b.machine_id, b.id AS sandbox_id, wanted = 'running' AS runs,
                 b.cpu_millis, b.memory_mb, waits_for,
                 agent_id IN (SELECT id FROM active_agents) AS has_agent,
                 waits_since < now() - make_interval(mins => $2) AS long
             FROM sessions s JOIN sandboxes b ON b.id = sandbox_id
                 JOIN machines m ON m.id = b.machine_id
             WHERE host_id = $1 AND waits_since IS NOT NULL AND wanted <> 'deleted'
                 -- Without an AI connection, it couldn't use a place. It keeps its turn.
                 AND (ai_connection_id IS NOT NULL
                     OR EXISTS (SELECT 1 FROM next_models n WHERE n.session_id = s.id))
                 AND EXISTS (SELECT 1 FROM runners r
                     WHERE r.machine_id = b.machine_id AND r.user_id = s.owner_id)
                 -- After a restore, its agent may have read the prompt already.
                 AND NOT EXISTS (SELECT 1 FROM unheard_agents u WHERE u.id = s.agent_id)
             ORDER BY waits_since, s.id",
        )
        .bind(host)
        .bind(MINUTES_TO_GO_AHEAD)
        .fetch_all(&mut *change)
        .await?;
        let machines = if rows.is_empty() {
            Vec::new()
        } else {
            let query = format!("{MACHINE} WHERE host_id = $1");
            sqlx::query_as(sqlx::AssertSqlSafe(query))
                .bind(host)
                .fetch_all(&mut *change)
                .await?
        };
        let machines: HashMap<Uuid, Machine> = machines
            .into_iter()
            .map(|one: Machine| (one.id, one))
            .collect();
        let agents: Vec<(Uuid, i64)> = sqlx::query_as(
            "SELECT sandbox_id, count(*) FROM busy_sessions JOIN sandboxes b ON b.id = sandbox_id
                 JOIN machines m ON m.id = b.machine_id
             WHERE host_id = $1 GROUP BY sandbox_id",
        )
        .bind(host)
        .fetch_all(&mut *change)
        .await?;
        let daemon = AgentSize::on(&mut *change, host).await?.need();
        let mut line = Self {
            capacity: Capacity::measure(change, hosts, &[host]).await?,
            daemons: HashSet::new(),
            agents: agents.into_iter().collect(),
            machines: HashSet::new(),
            everywhere: false,
            waiting: Vec::new(),
        };
        // More than one session may wait for the same.
        let mut starting = HashSet::new();
        for row in rows {
            let Some(machine) = machines.get(&row.machine_id) else {
                continue;
            };
            let runs = row.runs || starting.contains(&row.sandbox_id);
            let start = Start {
                owner: row.owner_id,
                sandbox: (!runs).then(|| need(row.cpu_millis, row.memory_mb)),
                agent: (!row.has_agent).then_some(daemon),
                works_in: Some(row.sandbox_id),
            };
            let waits = if machine.takes_new_work() {
                match line.join(machine, &start) {
                    Ok(()) => {
                        starting.insert(row.sandbox_id);
                        None
                    }
                    Err(full) => {
                        line.everywhere |= row.long && full.whole_host;
                        Some(full.waits)
                    }
                }
            } else {
                Some(Waits::Draining)
            };
            line.waiting.push(Waiting {
                session: row.id,
                owner: row.owner_id,
                machine: row.machine_id,
                sandbox: row.sandbox_id,
                before: row.waits_for,
                waits,
            });
        }
        Ok(line)
    }

    /// Whether a session that waits here can start now. Nothing if it doesn't wait.
    pub fn turn_of(&self, session: Uuid) -> Option<Result<(), Full>> {
        let waiting = self.waiting.iter().find(|one| one.session == session)?;
        Some(match waiting.waits {
            None => Ok(()),
            Some(waits) => Err(Full {
                waits,
                whole_host: false,
                reason: waits.explain(),
            }),
        })
    }

    /// Sessions that only wait because of their owner's share, each with its owner and its machine.
    pub fn short_of_share(&self) -> impl Iterator<Item = (Uuid, Uuid, Uuid)> {
        let all = self.waiting.iter();
        all.filter(|one| one.waits == Some(Waits::Share))
            .map(|one| (one.session, one.owner, one.machine))
    }

    pub fn is_short_of_share(&self, session: Uuid) -> bool {
        self.short_of_share().any(|(one, ..)| one == session)
    }

    pub fn why_no_more(&self, machine: &Machine, person: Uuid) -> Option<String> {
        self.capacity.why_no_more(machine, person)
    }

    pub fn why_no_storage(&self, machine: &Machine, person: Uuid) -> Option<String> {
        self.capacity.why_no_storage(machine, person)
    }

    pub fn room(&self, machine: &Machine, person: Uuid) -> Option<u64> {
        self.capacity.room(machine, person)
    }

    pub fn own_share(&self, machine: &Machine, person: Uuid) -> OwnShare {
        self.capacity.own_share(machine, person)
    }

    /// Why something would have to wait behind everyone else, if so. Takes no place.
    pub fn why_full(&self, machine: &Machine, start: &Start) -> Option<Full> {
        let work = start.works_in.and_then(|sandbox| {
            let most = machine.shares.sandbox_agents?;
            let agents = self.agents.get(&sandbox).copied().unwrap_or_default();
            (agents >= most.into()).then(|| Full {
                waits: Waits::Agents,
                whole_host: false,
                reason: "As many agents as possible already work in this sandbox.".into(),
            })
        });
        if work.is_some() {
            return work;
        }
        let sandbox = start.sandbox.as_ref();
        let agent = start.agent.as_ref();
        let agent = agent.filter(|_| !self.daemons.contains(&start.owner));
        if sandbox.is_none() && agent.is_none() {
            return None;
        }
        let full = self.capacity.why_full(machine, start.owner, sandbox, agent);
        full.or_else(|| {
            let held = self.everywhere || self.machines.contains(&machine.id);
            held.then(|| Full {
                waits: Waits::Room,
                whole_host: false,
                reason: "This machine is full right now.".into(),
            })
        })
    }

    /// Takes a place behind everyone else. If there is none, says why.
    pub fn join(&mut self, machine: &Machine, start: &Start) -> Result<(), Full> {
        if let Some(full) = self.why_full(machine, start) {
            // Whoever waits for something of their own holds up nobody else.
            if full.waits == Waits::Room {
                self.machines.insert(machine.id);
            }
            return Err(full);
        }
        if let Some(sandbox) = &start.sandbox {
            self.capacity.add_sandbox(machine, start.owner, sandbox);
        }
        if let Some(agent) = &start.agent
            && self.daemons.insert(start.owner)
        {
            let direct = self.capacity.has_direct_agent(machine, start.owner);
            self.capacity.add_agent(machine.host_id, direct, agent);
        }
        if let Some(sandbox) = start.works_in {
            *self.agents.entry(sandbox).or_default() += 1;
        }
        Ok(())
    }
}

impl Sessions {
    /// Lets prompts go on while a host is connected, as soon as there is room for them.
    pub async fn let_in_always(&self, host: Uuid) -> Infallible {
        let mut changes = self.sandboxes.hosts.changes();
        let mut done = self.agents.done();
        loop {
            changes.borrow_and_update();
            done.borrow_and_update();
            if let Err(error) = self.let_in(host).await {
                tracing::warn!(%host, error = format!("{error:#}"), "can't let prompts go on yet");
            }
            tokio::select! {
                _ = changes.changed() => {}
                _ = done.changed() => {}
                () = sleep(LOOK_EVERY) => {}
            }
        }
    }

    async fn let_in(&self, host: Uuid) -> anyhow::Result<()> {
        if self.sandboxes.hosts.are_closed().await? {
            return Ok(());
        }
        self.take_old_back(host).await?;
        loop {
            // Without holding anything, because the next change may lock someone else first.
            let mut connection = self.pool.acquire().await?;
            let waits: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM sessions s JOIN agents a ON a.id = agent_id
                     WHERE host_id = $1 AND waits_since IS NOT NULL)",
            )
            .bind(host)
            .fetch_one(&mut *connection)
            .await?;
            if !waits {
                return Ok(());
            }
            let line = Line::on(&mut connection, &self.sandboxes.hosts, host).await?;
            for one in &line.waiting {
                if let Some(now) = one.waits.filter(|now| *now != one.before) {
                    sqlx::query(
                        "UPDATE sessions SET waits_for = $2
                         WHERE id = $1 AND waits_since IS NOT NULL",
                    )
                    .bind(one.session)
                    .bind(now)
                    .execute(&mut *connection)
                    .await?;
                }
            }
            drop(connection);
            let next = line.waiting.iter().find(|one| one.waits.is_none());
            let Some(next) = next else {
                return Ok(());
            };
            // Something changed in between, which has this look again.
            if !self.go_in(host, next).await? {
                return Ok(());
            }
        }
    }

    /// Returns whether it still could.
    async fn go_in(&self, host: Uuid, next: &Waiting) -> sqlx::Result<bool> {
        let mut change = self.pool.begin().await?;
        lock_owner(&mut change, next.owner).await?;
        if lock_host(&mut change, host).await?.is_none() {
            return Ok(false);
        }
        let line = Line::on(&mut change, &self.sandboxes.hosts, host).await?;
        let mut waiting = line.waiting.iter();
        if !waiting.any(|one| one.session == next.session && one.waits.is_none()) {
            return Ok(false);
        }
        // Before it counts as one that runs.
        needs_agent(&mut change, host, next.owner).await?;
        let wanted: Option<String> =
            sqlx::query_scalar("SELECT wanted FROM sandboxes WHERE id = $1 FOR NO KEY UPDATE")
                .bind(next.sandbox)
                .fetch_optional(&mut *change)
                .await?;
        match wanted.as_deref() {
            Some("running") => {}
            Some("stopped") => want(&mut change, next.sandbox, "running").await?,
            _ => return Ok(false),
        }
        let still = sqlx::query(
            "UPDATE sessions SET waits_since = NULL, waits_for = NULL, active_at = now()
             WHERE id = $1 AND waits_since IS NOT NULL",
        )
        .bind(next.session)
        .execute(&mut *change)
        .await?;
        if still.rows_affected() == 0 {
            // Its owner just took it back.
            return Ok(false);
        }
        change.commit().await?;
        self.sandboxes.hosts.sync(host);
        self.clones.look(host).await?;
        self.agents.look(host).await?;
        Ok(true)
    }

    async fn take_old_back(&self, host: Uuid) -> anyhow::Result<()> {
        let query = format!(
            "SELECT s.id, s.owner_id FROM sessions s JOIN agents a ON a.id = agent_id
             WHERE host_id = $1 AND {WAITS_SINCE} < now() - make_interval(hours => $2)"
        );
        let old: Vec<(Uuid, Uuid)> = sqlx::query_as(sqlx::AssertSqlSafe(query))
            .bind(host)
            .bind(MOST_HOURS)
            .fetch_all(&self.pool)
            .await?;
        for (session, owner) in old {
            let keys = self.agents.keys(owner).await?;
            let mut change = self.pool.begin().await?;
            let query = format!(
                "UPDATE sessions s SET waits_since = NULL, waits_for = NULL, stopped_because = $3
                 WHERE id = $1 AND {WAITS_SINCE} < now() - make_interval(hours => $2)"
            );
            let still = sqlx::query(sqlx::AssertSqlSafe(query))
                .bind(session)
                .bind(MOST_HOURS)
                .bind(Because::Waited)
                .execute(&mut *change)
                .await?;
            if still.rows_affected() == 0 {
                continue;
            }
            let dropped = take_back(&mut change, session, TOO_OLD, NOT_READ, &keys).await?;
            change.commit().await?;
            self.agents.live().tell(session, dropped);
        }
        Ok(())
    }
}
