//! How much of a host or a machine sandboxes may take together.

use std::collections::HashMap;

use sqlx::PgConnection;
use swarm_protocol::{
    capacity::{Need, Taken},
    v1,
};
use uuid::Uuid;

use crate::hosts::{Hosts, Machine};

/// Nothing means no limit.
#[derive(Clone, Copy, Default, PartialEq, sqlx::FromRow, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Limits {
    pub max_running: Option<i32>,
    pub max_cpu_millis: Option<i32>,
    pub max_memory_mb: Option<i32>,
    pub max_storage_mb: Option<i32>,
}

impl Limits {
    pub fn is_valid(&self) -> bool {
        let all = [
            self.max_running,
            self.max_cpu_millis,
            self.max_memory_mb,
            self.max_storage_mb,
        ];
        all.into_iter().flatten().all(|limit| limit >= 0)
    }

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
            running: number(limits.max_running),
            cpu_millis: number(limits.max_cpu_millis),
            memory_mb: number(limits.max_memory_mb),
            storage_mb: number(limits.max_storage_mb),
        }
    }
}

/// What sandboxes take, for administrators.
#[derive(Clone, Copy, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TakenView {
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
}

#[derive(Default)]
struct OnHost {
    limits: v1::Limits,
    taken: Taken,
    online: bool,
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
            running: bool,
            goes: bool,
            cpu_millis: i32,
            memory_mb: i32,
        }
        #[derive(sqlx::FromRow)]
        struct HostRow {
            id: Uuid,
            #[sqlx(flatten)]
            limits: Limits,
        }
        let limits: Vec<HostRow> = sqlx::query_as(
            "SELECT id, max_running, max_cpu_millis, max_memory_mb, max_storage_mb
             FROM hosts WHERE id = ANY($1)",
        )
        .bind(hosts)
        .fetch_all(&mut *change)
        .await?;
        let rows: Vec<Row> = sqlx::query_as(
            "SELECT s.id, machine_id, host_id, wanted = 'running' AS running,
                 wanted = 'deleted' AS goes,
                 s.cpu_millis, s.memory_mb
             FROM sandboxes s JOIN machines m ON m.id = machine_id WHERE host_id = ANY($1)",
        )
        .bind(hosts)
        .fetch_all(&mut *change)
        .await?;
        let agents: Vec<(Uuid, i32, i32)> = sqlx::query_as(
            "SELECT host_id, cpu_millis, memory_mb FROM agents a WHERE host_id = ANY($1)
                 AND id IN (SELECT id FROM active_agents)",
        )
        .bind(hosts)
        .fetch_all(change)
        .await?;

        let mut reported = HashMap::new();
        let mut all = Self {
            hosts: HashMap::new(),
            machines: HashMap::new(),
        };
        for HostRow { id, limits } in limits {
            let from_host = connected.reported(id);
            let kept = connected.kept(id).into_iter();
            let kept = kept.filter_map(|kept| kept.disk_bytes);
            let host = OnHost {
                limits: limits.into(),
                taken: Taken {
                    storage_bytes: kept.fold(0, u64::saturating_add),
                    ..Default::default()
                },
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
            let host = host.map(|host| &mut host.taken);
            let machine = all.machines.entry(row.machine_id).or_default();
            for taken in host.into_iter().chain([machine]) {
                taken.storage_bytes = taken.storage_bytes.saturating_add(storage);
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
        for (host, cpu_millis, memory_mb) in agents {
            let agent = Need {
                cpu_millis: cpu_millis.unsigned_abs(),
                memory_mb: memory_mb.unsigned_abs(),
                new: false,
                agent: true,
            };
            all.add_agent(host, &agent);
        }
        Ok(all)
    }

    /// Leaves room for an agent daemon on a host.
    pub fn add_agent(&mut self, host: Uuid, agent: &Need) {
        if let Some(host) = self.hosts.get_mut(&host) {
            host.taken.add(agent);
        }
    }

    /// Why an agent daemon doesn't fit on a host, if so. It doesn't count for any machine.
    pub fn agent_refusal(&self, host: Uuid, agent: &Need) -> Option<String> {
        let host = self.hosts.get(&host)?;
        Some(host.limits.reached(&host.taken, agent)?.explain(true))
    }

    /// Why another sandbox doesn't fit on a machine, if so.
    pub fn refusal(&self, machine: &Machine, need: &Need) -> Option<String> {
        let limits: v1::Limits = machine.limits.into();
        let taken = self.on_machine(machine.id);
        if let Some(reached) = limits.reached(&taken, need) {
            return Some(reached.explain(false));
        }
        let host = self.hosts.get(&machine.host_id)?;
        Some(host.limits.reached(&host.taken, need)?.explain(true))
    }

    /// How many more sandboxes fit on a machine, or nothing without limits.
    pub fn room(&self, machine: &Machine) -> Option<u64> {
        let need = machine.sandboxes.need();
        let limits: v1::Limits = machine.limits.into();
        let here = limits.room(&self.on_machine(machine.id), &need);
        let host = self.hosts.get(&machine.host_id);
        let host = host.and_then(|host| host.limits.room(&host.taken, &need));
        here.into_iter().chain(host).min()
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
        running: taken.running,
        cpu_millis: taken.cpu_millis,
        memory_mb: taken.memory_mb,
        storage_bytes: online.then_some(taken.storage_bytes),
    }
}
