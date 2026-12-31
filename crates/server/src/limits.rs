//! How much of a host or a machine sandboxes may take together.

use std::collections::HashMap;

use serde::{Deserialize, Deserializer};
use sqlx::{PgConnection, PgExecutor, types::Json};
use swarm_protocol::{
    ACCOUNTS,
    capacity::{Need, Reached, Taken, Whose},
    v1,
};
use uuid::Uuid;

use crate::{
    hosts::{Backend, Hosts, Machine},
    line::{Full, Waits},
};

/// Nothing means no limit.
#[derive(Clone, Copy, Default, PartialEq, sqlx::FromRow, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Limits {
    pub max_running: Option<i32>,
    pub max_cpu_millis: Option<i32>,
    pub max_memory_mb: Option<i32>,
    pub max_storage_mb: Option<i32>,
}

/// A limit that someone changes, also to none. Without this, that would be the same as one that
/// they leave alone.
type NewLimit = Option<Option<i32>>;

fn given<'a, D: Deserializer<'a>>(from: D) -> Result<NewLimit, D::Error> {
    Option::deserialize(from).map(Some)
}

/// Only what someone changes, so that others can change the rest at the same time.
#[derive(Clone, Copy, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LimitsChange {
    #[serde(default, deserialize_with = "given")]
    max_running: NewLimit,
    #[serde(default, deserialize_with = "given")]
    max_cpu_millis: NewLimit,
    #[serde(default, deserialize_with = "given")]
    max_memory_mb: NewLimit,
    #[serde(default, deserialize_with = "given")]
    max_storage_mb: NewLimit,
}

impl LimitsChange {
    pub fn is_valid(&self) -> bool {
        let all = [
            self.max_running,
            self.max_cpu_millis,
            self.max_memory_mb,
            self.max_storage_mb,
        ];
        all.into_iter().flatten().flatten().all(|limit| limit >= 0)
    }

    pub fn onto(self, old: Limits) -> Limits {
        Limits {
            max_running: self.max_running.unwrap_or(old.max_running),
            max_cpu_millis: self.max_cpu_millis.unwrap_or(old.max_cpu_millis),
            max_memory_mb: self.max_memory_mb.unwrap_or(old.max_memory_mb),
            max_storage_mb: self.max_storage_mb.unwrap_or(old.max_storage_mb),
        }
    }
}

impl Limits {
    pub fn describe(&self) -> String {
        let cpu = |millis: i32| (f64::from(millis) / 1000.0).to_string();
        let parts = [
            self.max_running.map(|most| format!("{most} running")),
            self.max_cpu_millis.map(|most| format!("{} CPU", cpu(most))),
            self.max_memory_mb.map(|most| format!("{most} MB memory")),
            self.max_storage_mb.map(|most| format!("{most} MB storage")),
        ];
        let parts: Vec<_> = parts.into_iter().flatten().collect();
        if parts.is_empty() {
            "No limits".into()
        } else {
            parts.join(", ")
        }
    }
}

impl From<Limits> for v1::Limits {
    fn from(limits: Limits) -> Self {
        let number = |limit: Option<i32>| limit.map(i32::unsigned_abs);
        Self {
            sandboxes: None,
            running: number(limits.max_running),
            cpu_millis: number(limits.max_cpu_millis),
            memory_mb: number(limits.max_memory_mb),
            storage_mb: number(limits.max_storage_mb),
        }
    }
}

/// What the agent daemon of each person on a host may use.
#[derive(Clone, Copy, PartialEq, sqlx::FromRow, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentSize {
    pub agent_cpu_millis: i32,
    pub agent_memory_mb: i32,
}

/// Only what someone changes.
#[derive(Clone, Copy, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentSizeChange {
    agent_cpu_millis: Option<i32>,
    agent_memory_mb: Option<i32>,
}

/// A single large picture takes the daemon about 450 MB.
const LEAST_AGENT_MEMORY_MB: i32 = 1024;

impl AgentSizeChange {
    /// Says what is wrong with it, if anything.
    pub fn problem(&self) -> Option<&'static str> {
        let small = |memory: i32| memory < LEAST_AGENT_MEMORY_MB;
        if self.agent_memory_mb.is_some_and(small) {
            Some("An agent daemon needs at least 1 GB of memory.")
        } else if self.agent_cpu_millis.is_some_and(|cpu| cpu < 100) {
            Some("An agent daemon needs at least 0.1 cores.")
        } else {
            None
        }
    }

    pub fn onto(self, old: AgentSize) -> AgentSize {
        AgentSize {
            agent_cpu_millis: self.agent_cpu_millis.unwrap_or(old.agent_cpu_millis),
            agent_memory_mb: self.agent_memory_mb.unwrap_or(old.agent_memory_mb),
        }
    }
}

impl AgentSize {
    pub async fn on(from: impl PgExecutor<'_>, host: Uuid) -> sqlx::Result<Self> {
        sqlx::query_as("SELECT agent_cpu_millis, agent_memory_mb FROM hosts WHERE id = $1")
            .bind(host)
            .fetch_one(from)
            .await
    }

    pub fn need(&self) -> Need {
        Need {
            cpu_millis: self.agent_cpu_millis.unsigned_abs(),
            memory_mb: self.agent_memory_mb.unsigned_abs(),
            new: false,
            agent: true,
        }
    }

    pub fn describe(&self) -> String {
        let cpu = f64::from(self.agent_cpu_millis) / 1000.0;
        format!("{cpu} CPU, {} MB memory", self.agent_memory_mb)
    }
}

/// How many sandboxes may exist on a machine, and how it is shared.
#[derive(Clone, Copy, PartialEq, sqlx::FromRow, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Shares {
    /// For everybody together, running or not. Nothing means no limit.
    pub max_sandboxes: Option<i32>,
    /// For each person without an exception.
    pub person_sandboxes: i32,
    pub person_running: i32,
    /// How many agents may work at once in one sandbox. Nothing means no limit.
    pub sandbox_agents: Option<i32>,
}

/// Only what someone changes.
#[derive(Clone, Copy, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SharesChange {
    #[serde(default, deserialize_with = "given")]
    max_sandboxes: NewLimit,
    person_sandboxes: Option<i32>,
    person_running: Option<i32>,
    #[serde(default, deserialize_with = "given")]
    sandbox_agents: NewLimit,
}

impl SharesChange {
    /// Says what is wrong with it by itself, if anything. The result has to fit together too.
    pub fn problem(&self) -> Option<&'static str> {
        let sandboxes = [
            self.max_sandboxes.flatten(),
            self.person_sandboxes,
            self.person_running,
        ];
        if sandboxes.into_iter().flatten().any(|most| most < 0) {
            Some(NEGATIVE)
        } else if self.sandbox_agents.flatten().is_some_and(|most| most < 1) {
            Some("At least one agent has to be able to work in a sandbox.")
        } else {
            None
        }
    }

    pub fn onto(self, old: Shares) -> Shares {
        Shares {
            max_sandboxes: self.max_sandboxes.unwrap_or(old.max_sandboxes),
            person_sandboxes: self.person_sandboxes.unwrap_or(old.person_sandboxes),
            person_running: self.person_running.unwrap_or(old.person_running),
            sandbox_agents: self.sandbox_agents.unwrap_or(old.sandbox_agents),
        }
    }
}

impl Shares {
    /// What everyone gets who has no exception.
    pub fn person(&self) -> Share {
        Share {
            sandboxes: self.person_sandboxes,
            running: self.person_running,
        }
    }

    pub fn describe(&self) -> String {
        let all = match self.max_sandboxes {
            Some(most) => count(most),
            None => "Any number of sandboxes".into(),
        };
        let agents = self.sandbox_agents.map(|most| {
            let agents = if most == 1 { "agent" } else { "agents" };
            format!(". {most} {agents} at work in each sandbox")
        });
        let person = self.person().describe();
        format!("{all}. Each person: {person}{}", agents.unwrap_or_default())
    }
}

/// How many sandboxes one person may have on a machine.
#[derive(Clone, Copy, PartialEq, sqlx::FromRow, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct Share {
    /// Running or not.
    pub sandboxes: i32,
    pub running: i32,
}

pub const NEGATIVE: &str = "Limits can't be less than zero.";

impl Share {
    /// Says what is wrong with it, if anything.
    pub fn problem(&self) -> Option<&'static str> {
        if self.running < 0 {
            Some(NEGATIVE)
        } else if self.running > self.sandboxes {
            Some("A person can't run more sandboxes than they may have.")
        } else {
            None
        }
    }

    pub fn describe(&self) -> String {
        format!("{}, {} running", count(self.sandboxes), self.running)
    }
}

fn count(sandboxes: i32) -> String {
    match sandboxes {
        1 => "1 sandbox".into(),
        many => format!("{many} sandboxes"),
    }
}

impl From<Share> for v1::Limits {
    fn from(share: Share) -> Self {
        Self {
            sandboxes: Some(share.sandboxes.unsigned_abs()),
            running: Some(share.running.unsigned_abs()),
            ..Default::default()
        }
    }
}

/// What all sandboxes on a machine may take together.
pub fn of_machine(machine: &Machine) -> v1::Limits {
    v1::Limits {
        sandboxes: machine.shares.max_sandboxes.map(i32::unsigned_abs),
        ..machine.limits.into()
    }
}

/// Whose share of a machine isn't the usual one, and who has a share together.
pub struct Exceptions {
    /// The machine comes first.
    shares: HashMap<(Uuid, Uuid), Share>,
    /// A bot takes from the share of its owner. Otherwise anyone could have more with every bot.
    owners: HashMap<Uuid, Uuid>,
}

impl Exceptions {
    pub async fn on(from: &mut PgConnection, hosts: &[Uuid]) -> sqlx::Result<Self> {
        let all: Vec<(Uuid, Uuid, i32, i32)> = sqlx::query_as(
            "SELECT machine_id, user_id, sandboxes, running
             FROM machine_exceptions JOIN machines m ON m.id = machine_id
             WHERE host_id = ANY($1)",
        )
        .bind(hosts)
        .fetch_all(&mut *from)
        .await?;
        let all = all
            .into_iter()
            .map(|(machine, person, sandboxes, running)| {
                ((machine, person), Share { sandboxes, running })
            });
        let owners: Vec<(Uuid, Uuid)> =
            sqlx::query_as("SELECT id, owner_id FROM bots WHERE owner_id IS NOT NULL")
                .fetch_all(from)
                .await?;
        Ok(Self {
            shares: all.collect(),
            owners: owners.into_iter().collect(),
        })
    }

    /// Whose share someone takes from: their own, or that of a bot's owner.
    fn whose(&self, user: Uuid) -> Uuid {
        self.owners.get(&user).copied().unwrap_or(user)
    }

    /// What a person may have on a machine.
    pub fn share(&self, machine: &Machine, person: Uuid) -> Share {
        let person = self.whose(person);
        let own = self.shares.get(&(machine.id, person)).copied();
        own.unwrap_or_else(|| machine.shares.person())
    }
}

/// What a person may have on a machine, and what they have. For themselves and administrators.
#[derive(Clone, Copy, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OwnShare {
    #[serde(flatten)]
    most: Share,
    /// It isn't the same as everyone's.
    exception: bool,
    taken_sandboxes: u64,
    taken_running: u64,
    /// How many of these sandboxes their bots have.
    bot_sandboxes: u64,
}

/// What sandboxes take, for administrators.
#[derive(Clone, Copy, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TakenView {
    sandboxes: u64,
    running: u64,
    cpu_millis: u64,
    memory_mb: u64,
    /// Missing while the host is offline.
    storage_bytes: Option<u64>,
}

/// What sandboxes take on some hosts, and how much they may.
pub struct Capacity {
    hosts: HashMap<Uuid, OnHost>,
    machines: HashMap<Uuid, Taken>,
    /// What each person has on a machine. The machine comes first.
    people: HashMap<(Uuid, Uuid), Taken>,
    /// How many of these sandboxes their bots have.
    of_bots: HashMap<(Uuid, Uuid), u64>,
    exceptions: Exceptions,
}

#[derive(Default)]
struct OnHost {
    limits: v1::Limits,
    taken: Taken,
    /// The same only for sandboxes directly on it, as root there decides. The host would refuse
    /// more, and nobody should wait for that in vain.
    direct_limits: v1::Limits,
    direct_taken: Taken,
    /// Whether the agent daemon of each person runs like that too.
    agents: HashMap<Uuid, bool>,
    online: bool,
}

impl OnHost {
    /// Everything that a sandbox counts for, depending on whether it runs directly on the host.
    fn taken_by(&mut self, direct: bool) -> impl Iterator<Item = &mut Taken> {
        let direct = direct.then_some(&mut self.direct_taken);
        direct.into_iter().chain([&mut self.taken])
    }
}

impl Capacity {
    /// Nothing else can take a place on these hosts until `change` ends, if they are
    /// locked first.
    pub async fn measure(
        change: &mut PgConnection,
        connected: &Hosts,
        hosts: &[Uuid],
    ) -> sqlx::Result<Self> {
        #[derive(sqlx::FromRow)]
        struct Row {
            id: Uuid,
            machine_id: Uuid,
            host_id: Uuid,
            owner_id: Uuid,
            running: bool,
            goes: bool,
            direct: bool,
            cpu_millis: i32,
            memory_mb: i32,
        }
        #[derive(sqlx::FromRow)]
        struct HostRow {
            id: Uuid,
            #[sqlx(flatten)]
            limits: Limits,
            backends: Json<Vec<Backend>>,
        }
        let limits: Vec<HostRow> = sqlx::query_as(
            "SELECT id, max_running, max_cpu_millis, max_memory_mb, max_storage_mb, backends
             FROM hosts WHERE id = ANY($1)",
        )
        .bind(hosts)
        .fetch_all(&mut *change)
        .await?;
        let rows: Vec<Row> = sqlx::query_as(
            "SELECT s.id, machine_id, host_id, owner_id, wanted = 'running' AS running,
                 wanted = 'deleted' AS goes, s.backend = $2 AS direct,
                 s.cpu_millis, s.memory_mb
             FROM sandboxes s JOIN machines m ON m.id = machine_id WHERE host_id = ANY($1)",
        )
        .bind(hosts)
        .bind(ACCOUNTS)
        .fetch_all(&mut *change)
        .await?;
        let agents: Vec<(Uuid, Uuid, i32, i32, bool, bool)> = sqlx::query_as(
            "SELECT host_id, owner_id, cpu_millis, memory_mb, id IN (SELECT id FROM active_agents),
                 backend = $2
             FROM agents WHERE host_id = ANY($1)",
        )
        .bind(hosts)
        .bind(ACCOUNTS)
        .fetch_all(&mut *change)
        .await?;
        let exceptions = Exceptions::on(change, hosts).await?;

        let mut reported = HashMap::new();
        let mut all = Self {
            hosts: HashMap::new(),
            machines: HashMap::new(),
            people: HashMap::new(),
            of_bots: HashMap::new(),
            exceptions,
        };
        for row in limits {
            let HostRow {
                id,
                limits,
                backends,
            } = row;
            let direct = backends.iter().find(|one| one.name == ACCOUNTS);
            let direct = direct.and_then(|one| one.most);
            let from_host = connected.reported(id);
            let kept = connected.kept(id).into_iter();
            let kept = kept.filter_map(|kept| kept.disk_bytes);
            let host = OnHost {
                limits: limits.into(),
                taken: Taken {
                    storage_bytes: kept.fold(0, u64::saturating_add),
                    ..Default::default()
                },
                direct_limits: direct.map(Into::into).unwrap_or_default(),
                direct_taken: Taken::default(),
                agents: HashMap::new(),
                online: from_host.is_some(),
            };
            all.hosts.insert(id, host);
            reported.extend(from_host.unwrap_or_default());
        }
        for row in rows {
            let usage = reported.get(&row.id).and_then(|reported| reported.usage);
            // Whoever deletes one can use its place at once.
            let usage = usage.filter(|_| !row.goes);
            let storage = usage.and_then(|usage| usage.disk_bytes).unwrap_or_default();
            let host = all.hosts.get_mut(&row.host_id);
            let on_host = host.map(|host| host.taken_by(row.direct));
            let machine = all.machines.entry(row.machine_id).or_default();
            let whose = all.exceptions.whose(row.owner_id);
            let person = (row.machine_id, whose);
            if whose != row.owner_id && !row.goes {
                *all.of_bots.entry(person).or_default() += 1;
            }
            let person = all.people.entry(person).or_default();
            let on_host = on_host.into_iter().flatten();
            for taken in on_host.chain([machine, person]) {
                taken.storage_bytes = taken.storage_bytes.saturating_add(storage);
                taken.sandboxes += u64::from(!row.goes);
                if row.running {
                    taken.add(&Need {
                        cpu_millis: row.cpu_millis.unsigned_abs(),
                        memory_mb: row.memory_mb.unsigned_abs(),
                        new: false,
                        agent: false,
                    });
                }
            }
        }
        for (host, owner, cpu_millis, memory_mb, active, direct) in agents {
            if let Some(host) = all.hosts.get_mut(&host) {
                host.agents.insert(owner, direct);
                // It has one of the accounts there, also while it doesn't run.
                host.direct_taken.sandboxes += u64::from(direct);
            }
            if !active {
                continue;
            }
            let agent = Need {
                cpu_millis: cpu_millis.unsigned_abs(),
                memory_mb: memory_mb.unsigned_abs(),
                new: false,
                agent: true,
            };
            all.add_agent(host, direct, &agent);
        }
        Ok(all)
    }

    /// Leaves room for a sandbox that is about to start.
    pub fn add_sandbox(&mut self, machine: &Machine, person: Uuid, sandbox: &Need) {
        let host = self.hosts.get_mut(&machine.host_id);
        let person = self.exceptions.whose(person);
        let person = self.people.entry((machine.id, person)).or_default();
        let on_machine = self.machines.entry(machine.id).or_default();
        let on_host = host.map(|host| host.taken_by(machine.sandboxes.is_direct()));
        let on_host = on_host.into_iter().flatten();
        for taken in on_host.chain([person, on_machine]) {
            taken.add(sandbox);
        }
    }

    /// Leaves room for an agent daemon on a host. `direct` as in [`Self::has_direct_agent`].
    pub fn add_agent(&mut self, host: Uuid, direct: bool, agent: &Need) {
        let host = self.hosts.get_mut(&host);
        for taken in host.into_iter().flat_map(|host| host.taken_by(direct)) {
            taken.add(agent);
        }
    }

    /// Whether the agent daemon of a person runs directly on a machine's host, or will.
    pub fn has_direct_agent(&self, machine: &Machine, person: Uuid) -> bool {
        let host = self.hosts.get(&machine.host_id);
        let known = host.and_then(|host| host.agents.get(&person).copied());
        known.unwrap_or_else(|| machine.puts_agents_on_host())
    }

    /// Why an agent daemon doesn't fit on a host, if so. It doesn't count for any machine.
    pub fn agent_refusal(&self, host: Uuid, direct: bool, agent: &Need) -> Option<String> {
        let host = self.hosts.get(&host)?;
        let direct = direct.then_some((Whose::Direct, &host.direct_limits, &host.direct_taken));
        let all = [(Whose::Host, &host.limits, &host.taken)];
        let mut all = direct.into_iter().chain(all);
        all.find_map(|(whose, limits, taken)| Some(limits.reached(taken, agent)?.explain(whose)))
    }

    /// In words for whoever has the sandbox. Their bots take from the same share, which they may not expect.
    fn explain(&self, reached: Reached, whose: Whose, machine: &Machine, person: Uuid) -> String {
        // Only then, because the others count what runs, and these may all sleep.
        let counts_all = matches!(reached, Reached::Sandboxes);
        let why = reached.explain(whose);
        let bots = self
            .of_bots
            .get(&(machine.id, self.exceptions.whose(person)))
            .filter(|_| counts_all);
        match (whose, bots) {
            (Whose::Person, Some(1)) => format!("{why} One of them is your bots'."),
            (Whose::Person, Some(count)) => format!("{why} {count} of them are your bots'."),
            _ => why,
        }
    }

    /// Why this person can't have another sandbox on a machine, even if it doesn't run yet.
    pub fn why_no_more(&self, machine: &Machine, person: Uuid) -> Option<String> {
        let mut all = self.all_limits(machine, person);
        all.find_map(|(whose, limits, taken)| {
            Some(self.explain(limits.refuses_new(&taken)?, whose, machine, person))
        })
    }

    /// The same, but only if there is no storage left.
    pub fn why_no_storage(&self, machine: &Machine, person: Uuid) -> Option<String> {
        let mut all = self.all_limits(machine, person);
        all.find_map(|(whose, limits, taken)| {
            let storage = v1::Limits {
                storage_mb: limits.storage_mb,
                ..Default::default()
            };
            Some(storage.refuses_new(&taken)?.explain(whose))
        })
    }

    /// Why a sandbox of this person can't run on a machine now, or the agent daemon beside it.
    pub fn why_full(
        &self,
        machine: &Machine,
        person: Uuid,
        sandbox: Option<&Need>,
        agent: Option<&Need>,
    ) -> Option<Full> {
        let has_direct_agent = self.has_direct_agent(machine, person);
        let mut all = self.all_limits(machine, person);
        all.find_map(|(whose, limits, mut taken)| {
            let is_host = matches!(whose, Whose::Host);
            // The daemon counts for no machine.
            let is_direct = has_direct_agent && matches!(whose, Whose::Direct);
            let agent = agent.filter(|_| is_host || is_direct);
            let reached = match (sandbox, agent) {
                (Some(sandbox), agent) => {
                    if let Some(agent) = agent {
                        taken.add(agent);
                    }
                    limits.reached(&taken, sandbox)
                }
                (None, Some(agent)) => limits.reached(&taken, agent),
                (None, None) => None,
            };
            Some(Full {
                waits: match whose {
                    Whose::Person => Waits::Share,
                    Whose::Machine | Whose::Host | Whose::Direct => Waits::Room,
                },
                whole_host: is_host,
                reason: self.explain(reached?, whose, machine, person),
            })
        })
    }

    /// What this person may have on a machine, and has.
    pub fn own_share(&self, machine: &Machine, person: Uuid) -> OwnShare {
        let key = (machine.id, self.exceptions.whose(person));
        let taken = self.people.get(&key).copied().unwrap_or_default();
        OwnShare {
            most: self.exceptions.share(machine, person),
            exception: self.exceptions.shares.contains_key(&key),
            taken_sandboxes: taken.sandboxes,
            taken_running: taken.running,
            bot_sandboxes: self.of_bots.get(&key).copied().unwrap_or_default(),
        }
    }

    /// How many more sandboxes this person can have on a machine.
    pub fn room(&self, machine: &Machine, person: Uuid) -> Option<u64> {
        let need = machine.sandboxes.need();
        let all = self.all_limits(machine, person);
        all.filter_map(|(_, limits, taken)| limits.room(&taken, &need))
            .min()
    }

    /// All that a sandbox of this person has to fit in, and what is taken of it. Their own
    /// comes first, because they can do something about that.
    fn all_limits(
        &self,
        machine: &Machine,
        person: Uuid,
    ) -> impl Iterator<Item = (Whose, v1::Limits, Taken)> {
        let share = self.exceptions.share(machine, person);
        let key = (machine.id, self.exceptions.whose(person));
        let theirs = self.people.get(&key).copied();
        let host = self.hosts.get(&machine.host_id);
        let direct = host.filter(|_| machine.sandboxes.is_direct());
        let direct = direct.map(|host| (Whose::Direct, host.direct_limits, host.direct_taken));
        let host = host.map(|host| (Whose::Host, host.limits, host.taken));
        [
            (Whose::Person, share.into(), theirs.unwrap_or_default()),
            (
                Whose::Machine,
                of_machine(machine),
                self.on_machine(machine.id),
            ),
        ]
        .into_iter()
        .chain(direct)
        .chain(host)
    }

    fn on_machine(&self, id: Uuid) -> Taken {
        self.machines.get(&id).copied().unwrap_or_default()
    }

    pub fn machine_view(&self, machine: &Machine) -> TakenView {
        let host = self.hosts.get(&machine.host_id);
        view(
            self.on_machine(machine.id),
            host.is_some_and(|host| host.online),
        )
    }

    pub fn host_view(&self, host: Uuid) -> TakenView {
        let host = self.hosts.get(&host);
        host.map_or(view(Taken::default(), false), |host| {
            view(host.taken, host.online)
        })
    }
}

fn view(taken: Taken, online: bool) -> TakenView {
    TakenView {
        sandboxes: taken.sandboxes,
        running: taken.running,
        cpu_millis: taken.cpu_millis,
        memory_mb: taken.memory_mb,
        storage_bytes: online.then_some(taken.storage_bytes),
    }
}
