//! The swarm's hosts, the machines they offer and which hosts are connected.

use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use ed25519_dalek::{Signature, VerifyingKey};
use sqlx::{Connection as _, PgConnection, PgExecutor, PgPool, types::Json};
use swarm_protocol::{
    ACCOUNTS, HOST_MODEL_REQUESTS, OLDEST_WORKER, ONLY_ASKS, PROTOCOL_VERSION, boot_id,
    capacity::Need,
    proof,
    streams::Opener,
    v1::{self, HostUsage, SandboxReport, SandboxReports, WorkerHello, rejected::Reason},
};
use time::OffsetDateTime;
use tokio::sync::{Semaphore, mpsc, watch};
use uuid::Uuid;

use crate::{
    access,
    audit::{Action, Entry, listed, sentences},
    backup, direct,
    identity::SignedIn,
    limits::{AgentSize, AgentSizeChange, Limits, LimitsChange, Share, Shares, SharesChange},
    live::Live,
    name::{Name, name_taken},
    programs::{PROGRAMS_SINCE, daemon_knows},
    setups,
    sleep::SleepTimes,
    stops::{Because, stop_all_on, stop_on_machine, stop_without_access},
    token::Token,
    without_asking,
};

const MOST_DISKS: usize = 32;
const MOST_BACKENDS: usize = 32;
const MOST_IMAGES: usize = 200;
const LONGEST_PROBLEM: usize = 1000;
const MOST_EARLIER_HOSTS: usize = 100;

#[derive(Clone)]
pub struct Hosts {
    pool: PgPool,
    connected: Connected,
    changed: watch::Sender<()>,
    access_changed: watch::Sender<()>,
}

#[derive(sqlx::FromRow, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Host {
    pub id: Uuid,
    pub name: String,
    pub joined: bool,
    pub platform: String,
    pub worker_version: String,
    #[serde(with = "time::serde::rfc3339::option")]
    pub last_seen_at: Option<OffsetDateTime>,
    /// Without contact, work there stops by this time.
    #[serde(with = "time::serde::rfc3339::option")]
    pub may_work_until: Option<OffsetDateTime>,
    /// "worker" or "server", if one is too old to talk to the other.
    pub needs_update: Option<String>,
    /// Whether its worker knows the normal network. Missing until it first connects.
    pub tells_networks: Option<bool>,
    /// The same for requests to model servers.
    reaches_models: Option<bool>,
    /// The same for containers where agents are root.
    tells_root: Option<bool>,
    /// The version of OpenCode that an administrator chose for it, if nobody tested that one with the
    /// swarm.
    untested_open_code: Option<String>,
    pub draining: bool,
    pub revoked: bool,
    /// Whether sandboxes may run directly on it, see `direct.rs`.
    direct: bool,
    /// Whether the server surely runs on the same computer. If not, nobody knows.
    beside_server: bool,
    pub outage_limit_seconds: i32,
    #[serde(flatten)]
    #[sqlx(flatten)]
    sleep: SleepTimes,
    #[serde(flatten)]
    #[sqlx(flatten)]
    pub limits: Limits,
    #[serde(flatten)]
    #[sqlx(flatten)]
    agents: AgentSize,
    #[sqlx(json)]
    pub backends: Vec<Backend>,
    /// What the images that it prepared take on its disk. Missing until it says so.
    setups_bytes: Option<i64>,
    #[sqlx(skip)]
    pub online: bool,
    /// Missing while it is offline, and shortly after it connects.
    #[sqlx(skip)]
    pub usage: Option<Usage>,
}

/// A way of making sandboxes that a host says it has.
#[derive(Clone, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Backend {
    pub name: String,
    label: String,
    systems: Vec<System>,
    /// Why it can't be used, in words that tell an administrator what to do.
    #[serde(default)]
    problem: String,
    /// What the host can't prevent, although it can be used.
    #[serde(default)]
    warning: String,
    /// Empty if it downloads whatever it is asked for.
    #[serde(default)]
    images: Vec<String>,
    /// Whether it uses container images. Agent daemons can run there.
    #[serde(default)]
    pub containers: bool,
    /// Why they can't run there without those, or empty if they can. Missing where they never can.
    #[serde(default)]
    agents_problem: Option<String>,
    /// The least that a sandbox can have.
    #[serde(default)]
    least_memory_mb: u32,
    #[serde(default)]
    networks: Vec<NetworkKind>,
    /// Why sandboxes can't have the normal network, in words that tell an administrator what
    /// to do.
    #[serde(default)]
    normal_network_problem: String,
    /// What it opens on this host that it usually doesn't.
    #[serde(default)]
    normal_network_warning: String,
    #[serde(default)]
    proxy_only_images: Vec<String>,
    /// Why programs in some sandboxes can only use the proxy right now.
    #[serde(default)]
    device_problem: String,
    /// Why agents can't be root in its containers, in words that tell an administrator what to do.
    #[serde(default)]
    root_problem: String,
    /// Why they only are if someone chose that for the machine, and what could happen then.
    #[serde(default)]
    root_warning: String,
    /// What all its sandboxes may take together, whatever is set here. Only for those directly on
    /// a host, where root there decides it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub most: Option<Most>,
}

#[derive(Clone, Copy, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Most {
    sandboxes: Option<u32>,
    cpu_millis: Option<u32>,
    memory_mb: Option<u32>,
}

impl From<Most> for v1::Limits {
    fn from(most: Most) -> Self {
        Self {
            sandboxes: most.sandboxes,
            cpu_millis: most.cpu_millis,
            memory_mb: most.memory_mb,
            ..Default::default()
        }
    }
}

impl From<v1::Backend> for Backend {
    fn from(told: v1::Backend) -> Self {
        let systems = System::ALL.into_iter();
        let explain = |text: &str| text.chars().take(LONGEST_PROBLEM).collect();
        let images = |all: &[String]| {
            let all = all.iter().take(MOST_IMAGES);
            all.map(|name| shorten(name)).collect()
        };
        let networks = told.networks().take(MOST_BACKENDS);
        // Nobody may take them for something safer, whatever the host calls them.
        if told.name == ACCOUNTS {
            let networks = networks.filter_map(NetworkKind::told);
            // They run on the host's own system, so it's only ever one.
            let system = match &told.systems[..] {
                [only] if only == System::MacOs.key() => System::MacOs,
                _ => System::Linux,
            };
            // Only a Mac has an answer of its own for agents. Older workers there have one for both, which
            // isn't enough for either.
            let mut problem: String = explain(&told.problem);
            let agents_problem = (system == System::MacOs).then(|| match &told.agents_problem {
                Some(agents) => explain(agents),
                None => {
                    if problem.is_empty() {
                        problem = ONE_ANSWER.into();
                    }
                    problem.clone()
                }
            });
            return Self {
                name: ACCOUNTS.into(),
                label: DIRECTLY.into(),
                systems: vec![system],
                networks: networks.filter(|one| *one == NetworkKind::Normal).collect(),
                problem,
                warning: explain(&told.warning),
                images: Vec::new(),
                containers: false,
                // Nothing keeps them to their allowed destinations on Linux.
                agents_problem,
                least_memory_mb: told.least_memory_mb,
                normal_network_problem: explain(&told.normal_network_problem),
                normal_network_warning: explain(&told.normal_network_warning),
                proxy_only_images: Vec::new(),
                device_problem: String::new(),
                root_problem: String::new(),
                root_warning: String::new(),
                most: told.most.map(|most| Most {
                    sandboxes: most.sandboxes,
                    cpu_millis: most.cpu_millis,
                    memory_mb: most.memory_mb,
                }),
            };
        }
        Self {
            name: shorten(&told.name),
            label: shorten(&told.label),
            systems: systems
                .filter(|system| told.systems.iter().any(|told| told == system.key()))
                .collect(),
            networks: networks.filter_map(NetworkKind::told).collect(),
            problem: explain(&told.problem),
            warning: explain(&told.warning),
            images: images(&told.images),
            containers: told.containers,
            agents_problem: None,
            least_memory_mb: told.least_memory_mb,
            normal_network_problem: explain(&told.normal_network_problem),
            normal_network_warning: explain(&told.normal_network_warning),
            proxy_only_images: images(&told.proxy_only_images),
            device_problem: explain(&told.device_problem),
            root_problem: explain(&told.root_problem),
            root_warning: explain(&told.root_warning),
            most: None,
        }
    }
}

impl Backend {
    /// Why neither sandboxes nor agents can run directly on a host, if so. One of them is enough to turn that on.
    pub fn refuses_direct(&self) -> Option<&str> {
        let agents_can = self.agents_problem.as_deref() == Some("");
        (!self.problem.is_empty() && !agents_can).then_some(&self.problem)
    }

    /// What a worker tells about itself, kept within reason.
    fn all(told: &[v1::Backend]) -> Json<Vec<Self>> {
        let told = told.iter().take(MOST_BACKENDS).cloned();
        Json(told.map(Self::from).collect())
    }

    /// Why a machine can't use it with this image, if it can't.
    fn refuses(&self, image: &str) -> Option<String> {
        if !self.problem.is_empty() {
            Some(self.problem.clone())
        } else if self.images.is_empty() || self.images.iter().any(|one| one == image) {
            None
        } else {
            let images = self.images.join(", ");
            Some(format!(
                "This host doesn't have that image. It has: {images}."
            ))
        }
    }

    /// Why sandboxes with this image can't have the normal network, if so.
    fn refuses_normal_network(&self, image: &str) -> Option<String> {
        if !self.networks.contains(&NetworkKind::Normal) {
            Some(if self.normal_network_problem.is_empty() {
                format!(
                    "This host can't give sandboxes the normal network with {}.",
                    self.label
                )
            } else {
                self.normal_network_problem.clone()
            })
        } else if self.proxy_only_images.iter().any(|one| one == image) {
            Some(format!(
                "The image {image} is too old for the normal network. Prepare it again on the \
                 host with swarm-worker prepare-image."
            ))
        } else {
            None
        }
    }
}

/// How busy a host says it is.
#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Usage {
    processors: u32,
    cpu_percent: f32,
    memory_bytes: u64,
    memory_used_bytes: u64,
    disks: Vec<Disk>,
}

#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct Disk {
    path: String,
    bytes: u64,
    used_bytes: u64,
}

impl From<HostUsage> for Usage {
    /// Hosts describe themselves, so keep it within reason.
    fn from(told: HostUsage) -> Self {
        let disk = |disk: swarm_protocol::v1::Disk| Disk {
            path: shorten(&disk.path),
            bytes: disk.bytes,
            used_bytes: disk.used_bytes.min(disk.bytes),
        };
        Self {
            processors: told.processors,
            cpu_percent: if told.cpu_percent.is_finite() {
                told.cpu_percent.clamp(0.0, 100.0)
            } else {
                0.0
            },
            memory_bytes: told.memory_bytes,
            memory_used_bytes: told.memory_used_bytes.min(told.memory_bytes),
            disks: told.disks.into_iter().take(MOST_DISKS).map(disk).collect(),
        }
    }
}

#[derive(sqlx::FromRow, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Machine {
    pub id: Uuid,
    pub host_id: Uuid,
    pub name: String,
    #[sqlx(try_from = "String")]
    pub system: System,
    pub draining: bool,
    /// Whether agents are root in its new containers. Virtual machines and accounts never do that.
    root: Root,
    /// Whether people can have their agents work without asking there.
    pub may_work_without_asking: bool,
    pub host_draining: bool,
    #[serde(skip)]
    #[sqlx(json)]
    pub host_backends: Vec<Backend>,
    #[serde(skip)]
    tells_networks: Option<bool>,
    /// Whether an administrator lets sandboxes run directly on its host.
    #[serde(skip)]
    pub host_direct: bool,
    /// What its host's worker speaks. Missing until it connects.
    #[serde(skip)]
    protocol: Option<i32>,
    #[serde(flatten)]
    #[sqlx(flatten)]
    pub sandboxes: SandboxSettings,
    #[serde(flatten)]
    #[sqlx(flatten)]
    pub network: NetworkSettings,
    #[serde(flatten)]
    #[sqlx(flatten)]
    pub limits: Limits,
    #[serde(flatten)]
    #[sqlx(flatten)]
    pub shares: Shares,
}

/// The first version of the protocol with networks. Workers before it always start sandboxes
/// with the proxy, but leave a container connected that has the normal network already, and
/// don't say so.
const NETWORKS_SINCE: u32 = 28;
/// The first one where people sign in to Claude and to tools in a terminal. Workers before it
/// would open an empty shell for a tool, and connect to the agent daemon itself for Claude.
const SIGN_INS_SINCE: u32 = 30;

/// The first version of the protocol whose workers can list ports, and lead to them for long.
const PORTS_SINCE: u32 = 31;
/// The first version that passes requests on to model servers.
const MODELS_SINCE: u32 = 33;

/// The first one whose agent daemons can say which sessions they have.
pub const SESSIONS_SINCE: u32 = 35;
/// The first one whose agents can use shared models.
pub const AGENT_MODELS_SINCE: u32 = 38;

/// The first one whose agent daemons can have more than one Claude plan. An older one would sign in
/// over the login that is there.
const CLAUDE_PLANS_SINCE: u32 = 39;

/// The first one whose agent daemons only offer a tool to some of their sessions.
const TEAMS_SINCE: u32 = 41;
/// Of several accounts at GitHub, for the sessions that share a sandbox.
const ACCOUNTS_AT_GITHUB_SINCE: u32 = 48;

/// The first one whose workers can make containers where agents are root.
const ROOT_SINCE: u32 = 47;

pub const NEEDS_UPDATE: &str = "This host needs an update first. Its worker is too old for the \
     normal network.";
/// What people read instead of the backend's name.
pub const DIRECTLY: &str = "Directly on the host";
const DIRECT_IS_OFF: &str = "Turn on sandboxes directly on this host first, on the host's page.";
const DIRECT_NEEDS_NORMAL: &str = "Sandboxes directly on the host always have the normal network. \
     This machine has the proxy. Choose the normal network first, or another way to make sandboxes.";
const DIRECT_HAS_NO_PROXY: &str = "Sandboxes directly on the host always have the normal network. \
     To use the proxy, choose another way to make sandboxes first.";
const TOO_OLD_TO_SIGN_IN: &str = "This host needs an update first. Its worker is too old to sign \
     in from here. Ask an administrator to update it.";

impl Machine {
    /// Whether nothing can run there until someone updates the worker.
    pub fn needs_update(&self) -> bool {
        self.network.network == Some(NetworkKind::Normal) && self.tells_networks == Some(false)
    }

    /// The same for new sandboxes, which an older worker would make without the machine's script.
    pub fn needs_update_for_script(&self) -> bool {
        let has_script = self
            .sandboxes
            .script
            .as_ref()
            .is_some_and(|one| !one.is_empty());
        let protocol = self.protocol.map(i32::cast_unsigned);
        has_script && protocol.is_some_and(|one| one < setups::SETUPS_SINCE)
    }

    /// Why its sandboxes can't have the normal network with this image, if so.
    fn refuses_normal_network(&self, backend: &Backend, image: &str) -> Option<String> {
        if self.tells_networks == Some(false) {
            return Some(NEEDS_UPDATE.into());
        }
        backend.refuses_normal_network(image)
    }
}

/// Whether agents are root in new containers.
#[derive(Clone, Copy, PartialEq, sqlx::Type, serde::Deserialize, serde::Serialize)]
#[sqlx(type_name = "text", rename_all = "lowercase")]
#[serde(rename_all = "lowercase")]
pub enum Root {
    /// Only where the host has nothing against it.
    Auto,
    /// Also where it warns about it, but never where it can't.
    On,
    Off,
}

/// How sandboxes connect.
#[derive(Clone, Copy, PartialEq, sqlx::Type, serde::Deserialize, serde::Serialize)]
#[sqlx(type_name = "text", rename_all = "lowercase")]
#[serde(rename_all = "lowercase")]
pub enum NetworkKind {
    /// Like any program on the host, but apart from other sandboxes.
    Normal,
    /// Only through the worker, which decides where to. Never to the host or private networks.
    Proxy,
}

impl NetworkKind {
    /// Returns nothing if the host left it open.
    pub fn told(kind: v1::NetworkKind) -> Option<Self> {
        match kind {
            v1::NetworkKind::Normal => Some(Self::Normal),
            v1::NetworkKind::Proxy => Some(Self::Proxy),
            v1::NetworkKind::Unspecified => None,
        }
    }
}

/// How a machine's sandboxes connect. The rest only counts with the proxy.
#[derive(Clone, PartialEq, sqlx::FromRow, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NetworkSettings {
    /// Nothing can run there until an administrator has chosen.
    pub network: Option<NetworkKind>,
    /// Anywhere on the internet, instead of only to `destinations`.
    pub public_internet: bool,
    /// Such as `example.com`, `*.example.com` or `example.com:8443`.
    pub destinations: Vec<String>,
}

impl NetworkSettings {
    /// Whether sandboxes can connect to a host with HTTPS. The worker decides this in the same way.
    fn allow(&self, host: &str) -> bool {
        let is_host = |destination: &String| {
            let name = destination.strip_suffix(":443").unwrap_or(destination);
            let above = name.strip_prefix("*.").map(|above| format!(".{above}"));
            match above {
                Some(above) => host.ends_with(&above.to_ascii_lowercase()),
                None => name.eq_ignore_ascii_case(host),
            }
        };
        match self.network {
            Some(NetworkKind::Normal) => true,
            Some(NetworkKind::Proxy) => {
                self.public_internet || self.destinations.iter().any(is_host)
            }
            None => false,
        }
    }
}

impl From<NetworkSettings> for v1::Network {
    fn from(settings: NetworkSettings) -> Self {
        let kind = match settings.network {
            Some(NetworkKind::Normal) => v1::NetworkKind::Normal,
            Some(NetworkKind::Proxy) => v1::NetworkKind::Proxy,
            None => v1::NetworkKind::Unspecified,
        };
        Self {
            public: settings.public_internet,
            destinations: settings.destinations,
            kind: kind.into(),
        }
    }
}

/// What an administrator chose. Whatever is missing stays as it is, so that the list for the
/// proxy is still there after switching away from it.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NetworkChange {
    network: NetworkKind,
    public_internet: Option<bool>,
    destinations: Option<Vec<String>>,
}

const MOST_DESTINATIONS: usize = 200;

impl NetworkChange {
    /// Sorts the destinations into a usual form, or says what is wrong with them.
    pub fn tidy(mut self) -> Result<Self, String> {
        let Some(destinations) = &mut self.destinations else {
            return Ok(self);
        };
        for destination in &mut *destinations {
            *destination = destination.trim().to_ascii_lowercase();
        }
        destinations.retain(|destination| !destination.is_empty());
        destinations.sort();
        destinations.dedup();
        if destinations.len() > MOST_DESTINATIONS {
            return Err(format!("Enter at most {MOST_DESTINATIONS} destinations."));
        }
        match destinations.iter().find(|one| !is_destination(one)) {
            Some(wrong) => Err(format!(
                "\u{201c}{wrong}\u{201d} isn't a destination. Enter a name such as example.com, \
                 *.example.com or example.com:8443."
            )),
            None => Ok(self),
        }
    }

    fn applied_to(&self, old: &NetworkSettings) -> NetworkSettings {
        let mut new = old.clone();
        new.network = Some(self.network);
        if self.network == NetworkKind::Proxy {
            new.public_internet = self.public_internet.unwrap_or(old.public_internet);
            if let Some(destinations) = &self.destinations {
                new.destinations.clone_from(destinations);
            }
        }
        new
    }
}

impl NetworkSettings {
    fn describe(&self) -> String {
        match self.network {
            None => "Not chosen".into(),
            Some(NetworkKind::Normal) => "Normal network".into(),
            Some(NetworkKind::Proxy) => {
                format!("Through the proxy ({})", self.describe_destinations())
            }
        }
    }

    fn describe_destinations(&self) -> String {
        if self.public_internet {
            "Public internet".into()
        } else {
            let listed = listed("Only", &self.destinations);
            if listed.is_empty() {
                "Nowhere".into()
            } else {
                listed
            }
        }
    }
}

fn is_destination(text: &str) -> bool {
    let (name, port) = match text.rsplit_once(':') {
        Some((name, port)) => (name, port.parse::<u16>().is_ok_and(|port| port > 0)),
        None => (text, true),
    };
    let name = name.strip_prefix("*.").unwrap_or(name);
    let part = |part: &str| {
        (1..=63).contains(&part.len())
            && part
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
            && !part.starts_with('-')
    };
    // A wildcard for a whole ending such as *.com would allow nearly anything.
    port && name.len() <= 253 && name.contains('.') && name.split('.').all(part)
}

/// How a machine makes sandboxes, and what each one may use.
#[derive(Clone, PartialEq, sqlx::FromRow, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SandboxSettings {
    /// Nothing can run there without one.
    pub backend: Option<String>,
    pub image: String,
    /// What its host does with the image first, for containers only. Empty for the image as it is. Missing
    /// if a change leaves it alone. Only for the machine's own page, because it can be long.
    #[serde(skip_serializing)]
    pub script: Option<String>,
    pub cpu_millis: i32,
    pub memory_mb: i32,
}

impl SandboxSettings {
    /// Says what is wrong with the settings, if anything. Whether the host has the
    /// backend is checked while saving.
    pub fn problem(&self) -> Option<&'static str> {
        let allowed = |c: char| c.is_ascii_alphanumeric() || "._-/:@".contains(c);
        let starts_well = self.image.starts_with(|c: char| c.is_ascii_alphanumeric());
        let named = starts_well && self.image.len() <= 255 && self.image.chars().all(allowed);
        if self.backend.is_some() && !self.is_direct() && !named {
            Some("Enter an image, such as debian:13.")
        } else if !(100..=1_024_000).contains(&self.cpu_millis) {
            Some("Choose at least 0.1 cores.")
        } else if !(64..=16_777_216).contains(&self.memory_mb) {
            Some("Choose at least 64 MB of memory.")
        } else {
            self.script.as_deref().and_then(setups::problem)
        }
    }

    /// Whether they run directly on the host, in accounts. Those have no image.
    pub fn is_direct(&self) -> bool {
        self.backend.as_deref() == Some(ACCOUNTS)
    }

    /// What a new sandbox takes.
    pub fn need(&self) -> Need {
        Need {
            cpu_millis: self.cpu_millis.unsigned_abs(),
            memory_mb: self.memory_mb.unsigned_abs(),
            new: true,
            agent: false,
        }
    }

    fn describe(&self, offered: &[Backend]) -> String {
        let Some(name) = &self.backend else {
            return "Off".into();
        };
        let backend = offered.iter().find(|backend| backend.name == *name);
        let made = match backend {
            _ if self.is_direct() => DIRECTLY.into(),
            Some(backend) => format!("{}, {}", backend.label, self.image),
            None => format!("{name}, {}", self.image),
        };
        let cpu = f64::from(self.cpu_millis) / 1000.0;
        format!("{made}, {cpu} CPU, {} MB", self.memory_mb)
    }
}

impl Hosts {
    /// Where the agent daemons of a person are, for each host that has one.
    pub async fn agents_of(&self, by: &SignedIn) -> sqlx::Result<HashMap<Uuid, String>> {
        let all = sqlx::query_as("SELECT host_id, backend FROM agents WHERE owner_id = $1");
        let all: Vec<(Uuid, String)> = all.bind(by.user_id).fetch_all(self.pool()).await?;
        Ok(all.into_iter().collect())
    }
}

impl Machine {
    pub fn takes_new_work(&self) -> bool {
        !self.draining && !self.host_draining
    }

    /// The backend for a person's agent daemon there, or why no agent of theirs can work on this machine.
    /// It works in the machine's sandboxes, whatever makes those. The daemon itself runs in a container if
    /// the host can do that, and otherwise directly on it, if an administrator has turned that on.
    ///
    /// `has` is where the daemon is already. It stays there, because its conversations do too.
    pub fn place_for_agent(&self, reader: &SignedIn, has: Option<&str>) -> Result<&str, String> {
        let place = self.place_on_host(has)?;
        if self.sandboxes.backend.is_some() {
            Ok(place)
        } else if reader.administrator {
            Err("Set up sandboxes for this machine first, on its page under Hosts.".into())
        } else {
            Err("An administrator has to set up this machine first.".into())
        }
    }

    /// Whether the daemon of somebody who has none there yet would run directly on the host.
    pub fn puts_agents_on_host(&self) -> bool {
        self.place_on_host(None)
            .is_ok_and(|place| place == ACCOUNTS)
    }

    fn place_on_host(&self, has: Option<&str>) -> Result<&str, String> {
        let mut backends = self.host_backends.iter();
        let on_host = backends.find_map(|one| one.agents_problem.as_deref());
        if has == Some(ACCOUNTS) {
            return match on_host {
                _ if !self.host_direct => Err(direct::AGENT_OFF.into()),
                Some("") => Ok(ACCOUNTS),
                Some(problem) => Err(format!("{AGENT_IS_ON_HOST} {problem}")),
                None => Err(format!(
                    "{AGENT_IS_ON_HOST} Its worker can't do that any more."
                )),
            };
        }
        let own = |one: &&Backend| self.sandboxes.backend.as_ref() == Some(&one.name);
        let mut in_containers: Vec<_> = self.host_backends.iter().collect();
        in_containers.retain(|one| one.containers);
        in_containers.sort_by_key(|one| (!own(one), &one.name));
        if let Some(one) = in_containers.iter().find(|one| one.problem.is_empty()) {
            return Ok(&one.name);
        }
        let on_host = has.is_none() && on_host == Some("");
        if on_host && self.host_direct {
            return Ok(ACCOUNTS);
        }
        let problem = in_containers.first().map_or("", |one| &one.problem);
        let space = if problem.is_empty() { "" } else { " " };
        let or_else = if on_host {
            ", or to turn on sandboxes that run directly on it"
        } else {
            ""
        };
        Err(format!(
            "Agents can't work on this machine, because its host can't run containers.{space}\
             {problem} Choose another machine, or ask an administrator to get Docker running on \
             this one's host{or_else}."
        ))
    }
}

/// Where the agent daemon of a person is on a host, if they have one.
pub async fn place_of_agent(
    from: impl PgExecutor<'_>,
    host: Uuid,
    owner: Uuid,
) -> sqlx::Result<Option<String>> {
    sqlx::query_scalar("SELECT backend FROM agents WHERE host_id = $1 AND owner_id = $2")
        .bind(host)
        .bind(owner)
        .fetch_optional(from)
        .await
}

const ONE_ANSWER: &str = "The worker on this Mac is too old to say whether sandboxes and agents can run \
     directly on it. Update it.";
const AGENT_IS_ON_HOST: &str = "Your agent on this machine runs directly on its computer.";

pub const MACHINE: &str =
    "SELECT m.id, host_id, m.name, system, m.draining, m.root, may_work_without_asking,
        h.draining AS host_draining, backend, image, script, cpu_millis, memory_mb,
        network, public_internet, destinations, h.backends AS host_backends, tells_networks,
        h.direct AS host_direct, protocol,
        m.max_running, m.max_cpu_millis, m.max_memory_mb, m.max_storage_mb,
        max_sandboxes, person_sandboxes, person_running, sandbox_agents
    FROM machines m JOIN hosts h ON h.id = host_id";

#[derive(Clone, Copy, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum System {
    Linux,
    Windows,
    MacOs,
}

impl System {
    pub const ALL: [Self; 3] = [Self::Linux, Self::Windows, Self::MacOs];

    pub fn key(self) -> &'static str {
        match self {
            Self::Linux => "linux",
            Self::Windows => "windows",
            Self::MacOs => "macos",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Linux => "Linux",
            Self::Windows => "Windows",
            Self::MacOs => "macOS",
        }
    }
}

impl TryFrom<String> for System {
    type Error = String;

    fn try_from(key: String) -> Result<Self, String> {
        Self::ALL
            .into_iter()
            .find(|system| system.key() == key)
            .ok_or_else(|| format!("unknown system {key}"))
    }
}

/// What came of a change to something that has a name.
pub enum Saved {
    Done,
    NameTaken,
    /// It can't be like that, and this says why.
    Refused(String),
    /// It doesn't exist, or no longer does.
    Missing,
}

/// The answer to a worker that wants to connect.
pub enum Admission {
    Welcome {
        id: Uuid,
        name: String,
        outage_limit_seconds: u32,
    },
    Refused {
        reason: Reason,
        /// Strangers could look up what is wrong with it.
        may_know_version: bool,
    },
}

const HOST: &str = "SELECT id, name, public_key IS NOT NULL AS joined, platform, worker_version,
    last_seen_at, may_work_until, needs_update, tells_networks, reaches_models, tells_root, draining,
    revoked, direct, beside_server, outage_limit_seconds, backends, setups_bytes, max_running, max_cpu_millis, max_memory_mb,
    max_storage_mb, agent_cpu_millis, agent_memory_mb, idle_minutes, most_awake_hours,
    (SELECT label->>'openCode' FROM agent_programs
        WHERE sha256 = wanted_program AND NOT tested AND NOT only_own_program) AS untested_open_code
    FROM hosts";

impl Hosts {
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            connected: Connected::default(),
            changed: watch::Sender::new(()),
            access_changed: watch::Sender::new(()),
        }
    }

    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    pub async fn list(&self) -> sqlx::Result<Vec<Host>> {
        let query = format!("{HOST} ORDER BY lower(name)");
        let mut hosts: Vec<Host> = sqlx::query_as(sqlx::AssertSqlSafe(query))
            .fetch_all(&self.pool)
            .await?;
        for host in &mut hosts {
            self.connected.describe(host);
        }
        Ok(hosts)
    }

    pub async fn get(&self, id: Uuid) -> sqlx::Result<Option<Host>> {
        let query = format!("{HOST} WHERE id = $1");
        let mut host: Option<Host> = sqlx::query_as(sqlx::AssertSqlSafe(query))
            .bind(id)
            .fetch_optional(&self.pool)
            .await?;
        if let Some(host) = &mut host {
            self.connected.describe(host);
        }
        Ok(host)
    }

    pub async fn machine(&self, id: Uuid) -> sqlx::Result<Option<Machine>> {
        let query = format!("{MACHINE} WHERE m.id = $1");
        sqlx::query_as(sqlx::AssertSqlSafe(query))
            .bind(id)
            .fetch_optional(&self.pool)
            .await
    }

    pub fn is_online(&self, id: Uuid) -> bool {
        self.connected.has(id)
    }

    /// All that are connected right now.
    pub fn online(&self) -> Vec<Uuid> {
        self.connected.lock().keys().copied().collect()
    }

    pub async fn machines(&self) -> sqlx::Result<Vec<Machine>> {
        let query = format!("{MACHINE} ORDER BY lower(m.name)");
        sqlx::query_as(sqlx::AssertSqlSafe(query))
            .fetch_all(&self.pool)
            .await
    }

    /// Returns the new host's ID, or nothing if the name is taken.
    pub async fn add(&self, by: &SignedIn, name: &Name) -> sqlx::Result<Option<Uuid>> {
        let mut change = self.pool.begin().await?;
        let id: Option<Uuid> = sqlx::query_scalar(
            "INSERT INTO hosts (name) VALUES ($1) ON CONFLICT DO NOTHING RETURNING id",
        )
        .bind(name.as_str())
        .fetch_optional(&mut *change)
        .await?;
        if id.is_some() {
            Entry::new(Action::HostAdded)
                .by(&by.username)
                .about(name.as_str())
                .record(&mut *change)
                .await?;
        }
        change.commit().await?;
        Ok(id)
    }

    pub async fn rename(&self, by: &SignedIn, id: Uuid, name: &Name) -> sqlx::Result<Saved> {
        let mut change = self.pool.begin().await?;
        let Some(old) = lock_host(&mut change, id).await? else {
            return Ok(Saved::Missing);
        };
        let renamed = sqlx::query("UPDATE hosts SET name = $2 WHERE id = $1")
            .bind(id)
            .bind(name.as_str())
            .execute(&mut *change)
            .await;
        if name_taken(renamed)? {
            return Ok(Saved::NameTaken);
        }
        if old != name.as_str() {
            Entry::new(Action::HostRenamed)
                .by(&by.username)
                .about(name.as_str())
                .detail(&format!("Was {old}"))
                .record(&mut *change)
                .await?;
        }
        change.commit().await?;
        Ok(Saved::Done)
    }

    /// Removes a host and its machines, and disconnects its worker.
    pub async fn remove(&self, by: &SignedIn, id: Uuid) -> sqlx::Result<()> {
        let mut change = self.pool.begin().await?;
        let Some(name) = lock_host(&mut change, id).await? else {
            return Ok(());
        };
        sqlx::query("SELECT 1 FROM machines WHERE host_id = $1 ORDER BY id FOR NO KEY UPDATE")
            .bind(id)
            .execute(&mut *change)
            .await?;
        let machines: Vec<(Uuid, String)> =
            sqlx::query_as("SELECT id, name FROM machines WHERE host_id = $1 ORDER BY lower(name)")
                .bind(id)
                .fetch_all(&mut *change)
                .await?;
        // Those that lose a login here, before their sessions, like everywhere else. The last login
        // takes its plan along, also if another host is removed at the same time.
        sqlx::query(
            "SELECT 1 FROM ai_connections WHERE id IN (
                 SELECT plan_id FROM plan_logins l JOIN agents a ON a.id = agent_id
                 WHERE host_id = $1)
             ORDER BY id FOR UPDATE",
        )
        .bind(id)
        .execute(&mut *change)
        .await?;
        let mut removed = Vec::new();
        for (machine, name) in machines {
            let users = access::holders(&mut change, machine).await?;
            removed.push(if users.is_empty() {
                name
            } else {
                format!("{name} (used by {})", users.join(", "))
            });
        }
        let sandboxes = deleted_sandboxes(&mut change, id).await?;
        let models: Vec<String> = sqlx::query_scalar(
            "SELECT name FROM model_servers WHERE host_id = $1 ORDER BY lower(name)",
        )
        .bind(id)
        .fetch_all(&mut *change)
        .await?;
        sqlx::query("DELETE FROM hosts WHERE id = $1")
            .bind(id)
            .execute(&mut *change)
            .await?;
        let detail = sentences([
            listed("Its machines", &removed),
            sandboxes,
            listed("Its model servers", &models),
        ]);
        Entry::new(Action::HostRemoved)
            .by(&by.username)
            .about(&name)
            .detail(&detail)
            .record(&mut *change)
            .await?;
        change.commit().await?;
        self.connected.disconnect(id);
        self.say_changed();
        Ok(())
    }

    /// Creates a code that lets one worker join as this host within an hour. It
    /// replaces any earlier code.
    pub async fn create_code(&self, by: &SignedIn, id: Uuid) -> sqlx::Result<Option<Token>> {
        let mut change = self.pool.begin().await?;
        let Some(name) = lock_host(&mut change, id).await? else {
            return Ok(None);
        };
        let code = Token::new();
        sqlx::query(
            "INSERT INTO host_codes VALUES ($1, $2, now() + interval '1 hour')
             ON CONFLICT (host_id) DO UPDATE
             SET token_hash = excluded.token_hash, expires_at = excluded.expires_at",
        )
        .bind(id)
        .bind(code.hash())
        .execute(&mut *change)
        .await?;
        Entry::new(Action::HostCodeCreated)
            .by(&by.username)
            .about(&name)
            .record(&mut *change)
            .await?;
        change.commit().await?;
        Ok(Some(code))
    }

    pub async fn add_machine(
        &self,
        by: &SignedIn,
        host: Uuid,
        name: &Name,
        system: System,
    ) -> sqlx::Result<Saved> {
        let mut change = self.pool.begin().await?;
        let Some(host_name) = lock_host(&mut change, host).await? else {
            return Ok(Saved::Missing);
        };
        let added = sqlx::query("INSERT INTO machines (host_id, name, system) VALUES ($1, $2, $3)")
            .bind(host)
            .bind(name.as_str())
            .bind(system.key())
            .execute(&mut *change)
            .await;
        if name_taken(added)? {
            return Ok(Saved::NameTaken);
        }
        Entry::new(Action::MachineAdded)
            .by(&by.username)
            .about(name.as_str())
            .detail(&format!("{} on {host_name}", system.label()))
            .record(&mut *change)
            .await?;
        change.commit().await?;
        Ok(Saved::Done)
    }

    pub async fn change_machine(
        &self,
        by: &SignedIn,
        id: Uuid,
        name: &Name,
        system: System,
    ) -> sqlx::Result<Saved> {
        let mut change = self.pool.begin().await?;
        let Some(old) = lock_machine(&mut change, id).await? else {
            return Ok(Saved::Missing);
        };
        if old.system != system
            && let Some(name) = &old.sandboxes.backend
            && find_backend(&old.host_backends, name, system).is_none()
        {
            return Ok(Saved::Refused(format!(
                "Its sandboxes can't run {}. Turn them off first.",
                system.label()
            )));
        }
        let changed = sqlx::query("UPDATE machines SET name = $2, system = $3 WHERE id = $1")
            .bind(id)
            .bind(name.as_str())
            .bind(system.key())
            .execute(&mut *change)
            .await;
        if name_taken(changed)? {
            return Ok(Saved::NameTaken);
        }
        if old.name != name.as_str() || old.system != system {
            Entry::new(Action::MachineChanged)
                .by(&by.username)
                .about(name.as_str())
                .detail(&format!(
                    "{}. Was {}, {}",
                    system.label(),
                    old.name,
                    old.system.label()
                ))
                .record(&mut *change)
                .await?;
        }
        change.commit().await?;
        Ok(Saved::Done)
    }

    /// Existing sandboxes keep the settings they were made with.
    pub async fn set_sandboxes(
        &self,
        by: &SignedIn,
        id: Uuid,
        settings: &SandboxSettings,
    ) -> sqlx::Result<Saved> {
        let mut change = self.pool.begin().await?;
        let Some(machine) = lock_machine(&mut change, id).await? else {
            return Ok(Saved::Missing);
        };
        let mut settings = settings.clone();
        if settings.is_direct() {
            settings.image.clear();
        }
        let offered = &machine.host_backends;
        let backend = settings.backend.as_deref();
        let backend = backend.and_then(|name| find_backend(offered, name, machine.system));
        let runs_containers = backend.is_some_and(|backend| backend.containers);
        settings.script = match (settings.script, &machine.sandboxes.script) {
            _ if settings.backend.is_some() && !runs_containers => Some(String::new()),
            (Some(script), _) => Some(setups::tidy(&script)),
            // It stays also while sandboxes are off, so that nobody has to write it again.
            (None, old) => old.clone(),
        };
        let settings = &settings;
        if machine.sandboxes == *settings {
            return Ok(Saved::Done);
        }
        if settings.is_direct() && !machine.sandboxes.is_direct() {
            if !machine.host_direct {
                return Ok(Saved::Refused(DIRECT_IS_OFF.into()));
            }
            if machine.network.network == Some(NetworkKind::Proxy) {
                return Ok(Saved::Refused(DIRECT_NEEDS_NORMAL.into()));
            }
        }
        if settings.backend.is_some() {
            let Some(backend) = backend else {
                return Ok(Saved::Refused(
                    "This host can't make sandboxes that way for this machine's system.".into(),
                ));
            };
            let old = &machine.sandboxes;
            let is_new = old.backend != settings.backend || old.image != settings.image;
            if is_new && let Some(reason) = backend.refuses(&settings.image) {
                return Ok(Saved::Refused(reason));
            }
            if is_new
                && machine.network.network == Some(NetworkKind::Normal)
                && let Some(reason) = machine.refuses_normal_network(backend, &settings.image)
            {
                return Ok(Saved::Refused(format!(
                    "This machine has the normal network. {reason}"
                )));
            }
            if settings.memory_mb.unsigned_abs() < backend.least_memory_mb {
                return Ok(Saved::Refused(format!(
                    "Each sandbox needs at least {} MB of memory with {}.",
                    backend.least_memory_mb, backend.label
                )));
            }
        }
        setups::change(&mut change, id, settings, runs_containers).await?;
        setups::forget_unused(&mut change, machine.host_id).await?;
        sqlx::query(
            "UPDATE machines SET backend = $2, image = $3, cpu_millis = $4, memory_mb = $5
             WHERE id = $1",
        )
        .bind(id)
        .bind(&settings.backend)
        .bind(&settings.image)
        .bind(settings.cpu_millis)
        .bind(settings.memory_mb)
        .execute(&mut *change)
        .await?;
        let (new, old) = (
            settings.describe(offered),
            machine.sandboxes.describe(offered),
        );
        // Not the script itself, because it may have secrets in it although it shouldn't.
        let script = machine.sandboxes.script != settings.script;
        let detail = match (new == old, script) {
            (true, _) => "Another script for its image".into(),
            (false, true) => format!("{new}, with another script. Was {old}"),
            (false, false) => format!("{new}. Was {old}"),
        };
        Entry::new(Action::MachineSandboxesChanged)
            .by(&by.username)
            .about(&machine.name)
            .detail(&detail)
            .record(&mut *change)
            .await?;
        // Bots may not work there with every setting.
        stop_without_access(&mut change).await?;
        change.commit().await?;
        // It prepares the image now, so that the first sandbox doesn't wait for it.
        self.sync(machine.host_id);
        Ok(Saved::Done)
    }

    /// The proxy also applies to sandboxes that are already running, and the normal network
    /// once they start again.
    pub async fn set_network(
        &self,
        by: &SignedIn,
        id: Uuid,
        chosen: &NetworkChange,
        live: &Live,
    ) -> sqlx::Result<Saved> {
        let mut change = self.pool.begin().await?;
        let Some(machine) = lock_machine(&mut change, id).await? else {
            return Ok(Saved::Missing);
        };
        let settings = chosen.applied_to(&machine.network);
        if machine.network == settings {
            return Ok(Saved::Done);
        }
        if settings.network == Some(NetworkKind::Proxy) && machine.sandboxes.is_direct() {
            return Ok(Saved::Refused(DIRECT_HAS_NO_PROXY.into()));
        }
        if settings.network == Some(NetworkKind::Normal) && machine.tells_networks == Some(false) {
            return Ok(Saved::Refused(NEEDS_UPDATE.into()));
        }
        if settings.network == Some(NetworkKind::Normal)
            && let Some(name) = &machine.sandboxes.backend
        {
            let backend = find_backend(&machine.host_backends, name, machine.system);
            let reason = match backend {
                Some(backend) => machine.refuses_normal_network(backend, &machine.sandboxes.image),
                None => Some("Connect this host first, to find out what it can use.".into()),
            };
            if let Some(reason) = reason {
                return Ok(Saved::Refused(reason));
            }
        }
        sqlx::query(
            "UPDATE machines SET network = $2, public_internet = $3, destinations = $4
             WHERE id = $1",
        )
        .bind(id)
        .bind(settings.network)
        .bind(settings.public_internet)
        .bind(&settings.destinations)
        .execute(&mut *change)
        .await?;
        // It can still have some from before it made its sandboxes in another way. They can't
        // have the proxy.
        let stopped = if settings.network == Some(NetworkKind::Proxy) {
            direct::stop_those_in(&mut change, id).await?
        } else {
            String::new()
        };
        Entry::new(Action::MachineNetworkChanged)
            .by(&by.username)
            .about(&machine.name)
            .detail(&sentences([
                network_change(&machine.network, &settings),
                stopped,
            ]))
            .record(&mut *change)
            .await?;
        // Bots may only work there with the proxy.
        stop_without_access(&mut change).await?;
        // Agents may reach more now than their owners have read about.
        let added = without_asking::check_all_on(&mut change, id).await?;
        change.commit().await?;
        live.tell_all(added);
        self.sync(machine.host_id);
        Ok(Saved::Done)
    }

    /// Changes only what is given. Leaves all existing sandboxes alone, also if there are more
    /// than that.
    pub async fn set_machine_limits(
        &self,
        by: &SignedIn,
        id: Uuid,
        limits: Option<LimitsChange>,
        shares: Option<SharesChange>,
    ) -> sqlx::Result<Saved> {
        let mut change = self.pool.begin().await?;
        let Some(machine) = lock_machine(&mut change, id).await? else {
            return Ok(Saved::Missing);
        };
        // Someone else may have changed the other numbers since the page showed them.
        let limits = limits.map_or(machine.limits, |new| new.onto(machine.limits));
        let shares = shares.map_or(machine.shares, |new| new.onto(machine.shares));
        if let Some(problem) = shares.person().problem() {
            return Ok(Saved::Refused(problem.into()));
        }
        if let (Some(running), Some(all)) = (limits.max_running, shares.max_sandboxes)
            && running > all
        {
            return Ok(Saved::Refused(
                "A machine can't run more sandboxes than may exist on it.".into(),
            ));
        }
        let entry = |action| Entry::new(action).by(&by.username).about(&machine.name);
        if machine.shares != shares {
            // Along with the running ones, which the database compares them to.
            sqlx::query(
                "UPDATE machines SET max_sandboxes = $2, max_running = $3, person_sandboxes = $4,
                     person_running = $5, sandbox_agents = $6 WHERE id = $1",
            )
            .bind(id)
            .bind(shares.max_sandboxes)
            .bind(limits.max_running)
            .bind(shares.person_sandboxes)
            .bind(shares.person_running)
            .bind(shares.sandbox_agents)
            .execute(&mut *change)
            .await?;
            let (new, old) = (shares.describe(), machine.shares.describe());
            entry(Action::MachineSharesChanged)
                .detail(&format!("{new}. Was {old}"))
                .record(&mut *change)
                .await?;
        }
        if machine.limits != limits {
            save_limits(&mut change, "machines", id, limits).await?;
            let (new, old) = (limits.describe(), machine.limits.describe());
            entry(Action::MachineLimitsChanged)
                .detail(&format!("{new}. Was {old}"))
                .record(&mut *change)
                .await?;
        }
        change.commit().await?;
        self.sync(machine.host_id);
        Ok(Saved::Done)
    }

    /// Gives a person more or less of a machine than everyone else, or the same again. Leaves
    /// their existing sandboxes alone.
    pub async fn set_exception(
        &self,
        by: &SignedIn,
        id: Uuid,
        person: Uuid,
        share: Option<Share>,
    ) -> sqlx::Result<Saved> {
        let mut change = self.pool.begin().await?;
        let name: Option<String> =
            sqlx::query_scalar("SELECT username FROM users WHERE id = $1 AND NOT bot FOR SHARE")
                .bind(person)
                .fetch_optional(&mut *change)
                .await?;
        let machine = lock_machine(&mut change, id).await?;
        let (Some(name), Some(machine)) = (name, machine) else {
            return Ok(Saved::Missing);
        };
        let old: Option<Share> = sqlx::query_as(
            "SELECT sandboxes, running FROM machine_exceptions
             WHERE machine_id = $1 AND user_id = $2",
        )
        .bind(id)
        .bind(person)
        .fetch_optional(&mut *change)
        .await?;
        if old == share {
            return Ok(Saved::Done);
        }
        let query = match share {
            Some(_) => {
                "INSERT INTO machine_exceptions VALUES ($1, $2, $3, $4)
                 ON CONFLICT (machine_id, user_id)
                 DO UPDATE SET sandboxes = excluded.sandboxes, running = excluded.running"
            }
            None => "DELETE FROM machine_exceptions WHERE machine_id = $1 AND user_id = $2",
        };
        let mut query = sqlx::query(query).bind(id).bind(person);
        if let Some(share) = share {
            query = query.bind(share.sandboxes).bind(share.running);
        }
        query.execute(&mut *change).await?;
        let describe = |share: Option<Share>| match share {
            Some(share) => share.describe(),
            None => format!(
                "the same as everyone, {}",
                machine.shares.person().describe()
            ),
        };
        Entry::new(Action::ExceptionChanged)
            .by(&by.username)
            .about(&name)
            .detail(&format!(
                "Machine {}: {}. Was {}",
                machine.name,
                describe(share),
                describe(old)
            ))
            .record(&mut *change)
            .await?;
        change.commit().await?;
        self.sync(machine.host_id);
        Ok(Saved::Done)
    }

    /// Leaves sandboxes that are already running alone.
    pub async fn set_host_limits(
        &self,
        by: &SignedIn,
        id: Uuid,
        limits: LimitsChange,
    ) -> sqlx::Result<()> {
        let mut change = self.pool.begin().await?;
        let Some(name) = lock_host(&mut change, id).await? else {
            return Ok(());
        };
        let old: Limits = sqlx::query_as("SELECT * FROM hosts WHERE id = $1")
            .bind(id)
            .fetch_one(&mut *change)
            .await?;
        let limits = limits.onto(old);
        if old == limits {
            return Ok(());
        }
        save_limits(&mut change, "hosts", id, limits).await?;
        Entry::new(Action::HostLimitsChanged)
            .by(&by.username)
            .about(&name)
            .detail(&format!("{}. Was {}", limits.describe(), old.describe()))
            .record(&mut *change)
            .await?;
        change.commit().await?;
        self.sync(id);
        Ok(())
    }

    /// Daemons that run get more at once, and nothing in them ends. Less memory only counts from
    /// their next start, because one that already uses more would end.
    pub async fn set_agent_size(
        &self,
        by: &SignedIn,
        id: Uuid,
        size: AgentSizeChange,
    ) -> sqlx::Result<Result<(), &'static str>> {
        let mut change = self.pool.begin().await?;
        let Some(name) = lock_host(&mut change, id).await? else {
            return Ok(Ok(()));
        };
        let old = AgentSize::on(&mut *change, id).await?;
        let size = size.onto(old);
        if old == size {
            return Ok(Ok(()));
        }
        // It says nothing about what it doesn't know, and the daemons would keep their size.
        if has_old_worker(&mut *change, id).await? {
            return Ok(Err(
                "The worker on this host can't change the size of agent daemons. Update it first.",
            ));
        }
        sqlx::query("UPDATE hosts SET agent_cpu_millis = $2, agent_memory_mb = $3 WHERE id = $1")
            .bind(id)
            .bind(size.agent_cpu_millis)
            .bind(size.agent_memory_mb)
            .execute(&mut *change)
            .await?;
        sqlx::query(
            "UPDATE agents SET cpu_millis = $2, memory_mb = greatest(memory_mb, $3)
             WHERE host_id = $1",
        )
        .bind(id)
        .bind(size.agent_cpu_millis)
        .bind(size.agent_memory_mb)
        .execute(&mut *change)
        .await?;
        Entry::new(Action::AgentSizeChanged)
            .by(&by.username)
            .about(&name)
            .detail(&format!("{}. Was {}", size.describe(), old.describe()))
            .record(&mut *change)
            .await?;
        change.commit().await?;
        self.sync(id);
        Ok(Ok(()))
    }

    pub async fn remove_machine(&self, by: &SignedIn, id: Uuid) -> sqlx::Result<()> {
        let mut change = self.pool.begin().await?;
        let Some(machine) = lock_machine(&mut change, id).await? else {
            return Ok(());
        };
        let users = access::holders(&mut change, id).await?;
        let sandboxes = deleted_sandboxes(&mut change, id).await?;
        stop_on_machine(&mut change, id).await?;
        sqlx::query("DELETE FROM machines WHERE id = $1")
            .bind(id)
            .execute(&mut *change)
            .await?;
        Entry::new(Action::MachineRemoved)
            .by(&by.username)
            .about(&machine.name)
            .detail(&sentences([listed("Used by", &users), sandboxes]))
            .record(&mut *change)
            .await?;
        stop_without_access(&mut change).await?;
        setups::forget_unused(&mut change, machine.host_id).await?;
        change.commit().await?;
        self.sync(machine.host_id);
        Ok(())
    }

    /// What a host said about each of its sandboxes, or nothing while it is offline.
    pub fn reported(&self, host: Uuid) -> Option<HashMap<Uuid, Reported>> {
        let connected = self.connected.lock();
        Some(connected.get(&host)?.sandboxes.clone())
    }

    /// What a host has that the server didn't name.
    pub fn kept(&self, host: Uuid) -> Vec<Kept> {
        let connected = self.connected.lock();
        connected
            .get(&host)
            .map_or(Vec::new(), |host| host.kept.clone())
    }

    /// Opens streams to an online host's sandboxes.
    pub fn opener(&self, host: Uuid) -> Option<Opener> {
        Some(self.connected.lock().get(&host)?.opener.clone())
    }

    /// How many requests to models an online host may still get. They never take the places that
    /// its sandboxes need.
    pub fn model_places(&self, host: Uuid) -> Option<Arc<Semaphore>> {
        Some(self.connected.lock().get(&host)?.models.clone())
    }

    /// Sends a host its list of sandboxes, because it changed.
    pub fn sync(&self, host: Uuid) {
        self.connected.sync(host);
        self.say_changed();
    }

    /// Sends every host its list again, because someone's access changed.
    pub fn sync_all(&self) {
        self.access_changed.send_replace(());
        self.connected.sync_all();
        self.say_changed();
    }

    /// The same for one host, where someone stopped a sandbox and its agents have to stop too.
    pub fn sync_stopped(&self, host: Uuid) {
        self.access_changed.send_replace(());
        self.sync(host);
    }

    /// Has everything that depends on a sandbox look again whether it is still there, before the
    /// host hears of a change.
    pub fn say_changed(&self) {
        self.changed.send_replace(());
    }

    /// Says whenever a sandbox or the access to one may have changed.
    pub fn changes(&self) -> watch::Receiver<()> {
        self.changed.subscribe()
    }

    /// Says whenever agents may have to stop, for example because someone lost access.
    pub fn access_changes(&self) -> watch::Receiver<()> {
        self.access_changed.subscribe()
    }

    /// Decides whether a worker may connect, and registers its key if it has a
    /// code. `nonce` is the one this worker was just sent.
    pub async fn admit(&self, hello: &WorkerHello, nonce: &[u8]) -> sqlx::Result<Admission> {
        let mut host = None;
        let mut may_know_version = false;
        let refused = if signature_matches(hello, nonce) {
            let mut change = self.pool.begin().await?;
            host = known_host(&mut change, &hello.public_key).await?;
            may_know_version = host.is_some() || is_code(&mut *change, &hello.code).await?;
            if hello.protocol_version == ONLY_ASKS && may_know_version {
                return Ok(Admission::Refused {
                    reason: Reason::ProtocolVersion,
                    may_know_version,
                });
            }
            let result = admit_known(&mut change, hello, host.clone()).await?;
            // Finished before recording a refusal, which needs a connection too.
            change.commit().await?;
            match result {
                Ok(welcome) => return Ok(welcome),
                Err(reason) => reason,
            }
        } else {
            Reason::BadSignature
        };
        let detail = match refused {
            Reason::ProtocolVersion => "Its worker and the server have incompatible versions",
            Reason::CodeInvalid => "The code was wrong, used or expired",
            Reason::UnknownHost => "Its key isn't registered",
            Reason::KeyRetired => "Its key was revoked or replaced",
            Reason::Removed => "An administrator removed it",
            Reason::BadSignature | Reason::Unspecified => "It couldn't prove its identity",
        };
        let entry = Entry::new(Action::HostRefused).detail(detail);
        let entry = match &host {
            Some((_, name)) => entry.about(name),
            None => entry,
        };
        entry.record_occasionally(&self.pool).await?;
        Ok(Admission::Refused {
            reason: refused,
            may_know_version,
        })
    }

    /// Marks the host online until the returned value is dropped. An earlier
    /// connection from the same host ends. The receiver gets a message whenever the
    /// host's list of sandboxes changes, and closes when it should disconnect.
    pub fn connect(
        &self,
        id: Uuid,
        protocol_version: u32,
        opener: Opener,
    ) -> (Presence, mpsc::Receiver<()>) {
        self.connected.add(id, protocol_version, opener)
    }

    /// Why nobody can sign in to Claude or a tool in a terminal there, if its worker is too old.
    pub fn refuses_sign_ins(&self, host: Uuid) -> Option<String> {
        let version = self.connected.lock().get(&host)?.protocol_version;
        (version < SIGN_INS_SINCE).then(|| TOO_OLD_TO_SIGN_IN.into())
    }

    /// Whether a person's agent daemon there knows only one Claude plan, without its ID, or the
    /// worker does, which starts signing in to them.
    pub async fn is_too_old_for_claude_plans(
        &self,
        db: impl PgExecutor<'_>,
        host: Uuid,
        person: Uuid,
    ) -> sqlx::Result<bool> {
        sqlx::query_scalar(
            "SELECT coalesce(least(protocol, daemon_protocol(id, $2)) < $3, false)
             FROM hosts WHERE id = $1",
        )
        .bind(host)
        .bind(person)
        .bind(CLAUDE_PLANS_SINCE.cast_signed())
        .fetch_one(db)
        .await
    }

    /// Whether the worker of a connected host is too old for ports of sandboxes. Then nobody asks
    /// it, because older helpers only know that they don't know the question.
    pub fn is_too_old_for_ports(&self, id: Uuid) -> bool {
        let connected = self.connected.lock();
        let connection = connected.get(&id);
        connection.is_some_and(|connection| connection.protocol_version < PORTS_SINCE)
    }

    /// Whether the worker of a connected host can't pass on requests to this server.
    pub fn is_too_old_for_models(&self, id: Uuid) -> bool {
        let connected = self.connected.lock();
        let connection = connected.get(&id);
        connection.is_some_and(|connection| connection.protocol_version < MODELS_SINCE)
    }

    /// Whether the worker of a connected host can't say which repository and session a program needs a login for.
    pub fn is_too_old_for_accounts(&self, id: Uuid) -> bool {
        let connected = self.connected.lock();
        let connection = connected.get(&id);
        connection.is_some_and(|connection| connection.protocol_version < ACCOUNTS_AT_GITHUB_SINCE)
    }

    /// Whether the machine of a sandbox lets it connect to a host, with HTTPS.
    pub async fn may_reach(&self, sandbox: Uuid, name: &str) -> sqlx::Result<bool> {
        let settings: Option<NetworkSettings> = sqlx::query_as(
            "SELECT m.network, public_internet, destinations
             FROM machines m JOIN sandboxes s ON s.machine_id = m.id WHERE s.id = $1",
        )
        .bind(sandbox)
        .fetch_optional(&self.pool)
        .await?;
        Ok(settings.is_some_and(|settings| settings.allow(name)))
    }

    /// The same for a machine that this person can use. Nothing if they can't.
    pub async fn may_reach_from(
        &self,
        person: Uuid,
        machine: Uuid,
        name: &str,
    ) -> sqlx::Result<Option<bool>> {
        let settings: Option<NetworkSettings> = sqlx::query_as(
            "SELECT m.network, public_internet, destinations
             FROM machines m JOIN runners ON machine_id = m.id WHERE m.id = $1 AND user_id = $2",
        )
        .bind(machine)
        .bind(person)
        .fetch_optional(&self.pool)
        .await?;
        Ok(settings.map(|settings| settings.allow(name)))
    }

    /// Whether a person's agents there can write to others of their plan. Older daemons would offer
    /// that to all sessions.
    pub async fn knows_teams(&self, host: Uuid, person: Uuid) -> sqlx::Result<bool> {
        let knows = daemon_knows(&self.pool, host, person, TEAMS_SINCE).await?;
        Ok(knows == Some(true))
    }

    /// Confirms that a connected host still belongs to the swarm, and returns its
    /// outage limit in seconds.
    pub async fn check_in(&self, id: Uuid, public_key: &[u8]) -> sqlx::Result<Option<u32>> {
        let limit: Option<i32> = sqlx::query_scalar(
            "UPDATE hosts SET last_seen_at = now(),
                 may_work_until = now() + make_interval(secs => outage_limit_seconds)
             WHERE id = $1 AND public_key = $2 RETURNING outage_limit_seconds",
        )
        .bind(id)
        .bind(public_key)
        .fetch_optional(&self.pool)
        .await?;
        Ok(limit.map(i32::unsigned_abs))
    }

    /// Saves what a connected host can use now.
    pub async fn offer(&self, id: Uuid, backends: &[v1::Backend]) -> sqlx::Result<()> {
        sqlx::query("UPDATE hosts SET backends = $2 WHERE id = $1")
            .bind(id)
            .bind(Backend::all(backends))
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Why a key no longer belongs to a host.
    pub async fn why_unknown(&self, public_key: &[u8]) -> sqlx::Result<Reason> {
        let mut connection = self.pool.acquire().await?;
        why_unknown(&mut connection, public_key).await
    }

    /// Whether they get no work and must keep everything, because the server was restored.
    pub async fn are_closed(&self) -> sqlx::Result<bool> {
        Ok(backup::closed_for(&self.pool).await?.is_some())
    }

    /// Which of these hosts an administrator removed. Leaves out those that the
    /// server knows nothing about, which may belong to another one.
    pub async fn removed_among(&self, ids: &[String]) -> sqlx::Result<Vec<String>> {
        let ids = ids.iter().take(MOST_EARLIER_HOSTS);
        let ids: Vec<Uuid> = ids.filter_map(|id| Uuid::parse_str(id).ok()).collect();
        sqlx::query_scalar("SELECT id::text FROM removed_hosts WHERE id = ANY($1)")
            .bind(ids)
            .fetch_all(&self.pool)
            .await
    }

    /// Withdraws a host's identity, for example because it was stolen.
    pub async fn revoke(&self, by: &SignedIn, id: Uuid) -> sqlx::Result<()> {
        let mut change = self.pool.begin().await?;
        let Some(name) = lock_host(&mut change, id).await? else {
            return Ok(());
        };
        sqlx::query("DELETE FROM host_codes WHERE host_id = $1")
            .bind(id)
            .execute(&mut *change)
            .await?;
        sqlx::query(
            "UPDATE hosts SET public_key = NULL, revoked = true, needs_update = NULL WHERE id = $1",
        )
        .bind(id)
        .execute(&mut *change)
        .await?;
        stop_all_on(&mut change, id, Because::Revoked).await?;
        Entry::new(Action::HostRevoked)
            .by(&by.username)
            .about(&name)
            .record(&mut *change)
            .await?;
        change.commit().await?;
        self.connected.disconnect(id);
        Ok(())
    }

    pub async fn set_outage_limit(
        &self,
        by: &SignedIn,
        id: Uuid,
        seconds: i32,
    ) -> sqlx::Result<()> {
        let mut change = self.pool.begin().await?;
        let host: Option<(String, i32)> =
            sqlx::query_as("SELECT name, outage_limit_seconds FROM hosts WHERE id = $1 FOR UPDATE")
                .bind(id)
                .fetch_optional(&mut *change)
                .await?;
        let Some((name, old)) = host.filter(|(_, old)| *old != seconds) else {
            return Ok(());
        };
        sqlx::query("UPDATE hosts SET outage_limit_seconds = $2 WHERE id = $1")
            .bind(id)
            .bind(seconds)
            .execute(&mut *change)
            .await?;
        Entry::new(Action::OutageLimitChanged)
            .by(&by.username)
            .about(&name)
            .detail(&format!("{seconds} seconds. Was {old} seconds"))
            .record(&mut *change)
            .await?;
        change.commit().await
    }

    /// Also ends sooner what people keep running for longer than they now may.
    pub async fn set_sleep_times(
        &self,
        by: &SignedIn,
        id: Uuid,
        times: SleepTimes,
    ) -> sqlx::Result<()> {
        let mut change = self.pool.begin().await?;
        let Some(name) = lock_host(&mut change, id).await? else {
            return Ok(());
        };
        let old: SleepTimes =
            sqlx::query_as("SELECT idle_minutes, most_awake_hours FROM hosts WHERE id = $1")
                .bind(id)
                .fetch_one(&mut *change)
                .await?;
        if old == times {
            return Ok(());
        }
        sqlx::query("UPDATE hosts SET idle_minutes = $2, most_awake_hours = $3 WHERE id = $1")
            .bind(id)
            .bind(times.idle_minutes)
            .bind(times.most_awake_hours)
            .execute(&mut *change)
            .await?;
        sqlx::query(
            "UPDATE sandboxes SET awake_until = now() + make_interval(hours => $2)
             WHERE id IN (
                 SELECT s.id FROM sandboxes s JOIN machines m ON m.id = machine_id
                 WHERE host_id = $1 AND awake_until > now() + make_interval(hours => $2)
                 ORDER BY s.id FOR NO KEY UPDATE OF s)",
        )
        .bind(id)
        .bind(times.most_awake_hours)
        .execute(&mut *change)
        .await?;
        Entry::new(Action::SleepChanged)
            .by(&by.username)
            .about(&name)
            .detail(&format!(
                "Asleep after {} minutes, kept running for up to {} hours. Was {} minutes and {} \
                 hours",
                times.idle_minutes, times.most_awake_hours, old.idle_minutes, old.most_awake_hours
            ))
            .record(&mut *change)
            .await?;
        change.commit().await
    }

    pub async fn drain_host(&self, by: &SignedIn, id: Uuid, draining: bool) -> sqlx::Result<()> {
        let mut change = self.pool.begin().await?;
        let Some(name) = lock_host(&mut change, id).await? else {
            return Ok(());
        };
        let query = "UPDATE hosts SET draining = $2 WHERE id = $1 AND draining <> $2";
        let changed = sqlx::query(query).bind(id).bind(draining);
        if changed.execute(&mut *change).await?.rows_affected() == 1 {
            let action = if draining {
                Action::HostDrained
            } else {
                Action::HostUndrained
            };
            let entry = Entry::new(action).by(&by.username).about(&name);
            entry.record(&mut *change).await?;
        }
        change.commit().await
    }

    /// Existing sandboxes stay as they are until their owner resets them.
    pub async fn set_root(&self, by: &SignedIn, id: Uuid, root: Root) -> sqlx::Result<()> {
        let mut change = self.pool.begin().await?;
        let machine = lock_machine(&mut change, id).await?;
        let Some(machine) = machine.filter(|machine| machine.root != root) else {
            return Ok(());
        };
        sqlx::query("UPDATE machines SET root = $2 WHERE id = $1")
            .bind(id)
            .bind(root)
            .execute(&mut *change)
            .await?;
        let warns = |one: &Backend| {
            machine.sandboxes.backend.as_ref() == Some(&one.name) && !one.root_warning.is_empty()
        };
        let is_warned = machine.host_backends.iter().any(warns);
        let detail = match root {
            Root::Auto => "Agents are root in new containers where the host is safe enough",
            Root::On if is_warned => {
                "Agents are root in new containers, despite the host's warning"
            }
            Root::On => "Agents are root in new containers",
            Root::Off => "Agents aren't root in new containers",
        };
        Entry::new(Action::MachineSandboxesChanged)
            .by(&by.username)
            .about(&machine.name)
            .detail(detail)
            .record(&mut *change)
            .await?;
        change.commit().await?;
        // It may count for sandboxes that aren't made yet.
        self.sync(machine.host_id);
        Ok(())
    }

    pub async fn drain_machine(&self, by: &SignedIn, id: Uuid, draining: bool) -> sqlx::Result<()> {
        let mut change = self.pool.begin().await?;
        let machine = lock_machine(&mut change, id).await?;
        let Some(machine) = machine.filter(|machine| machine.draining != draining) else {
            return Ok(());
        };
        sqlx::query("UPDATE machines SET draining = $2 WHERE id = $1")
            .bind(id)
            .bind(draining)
            .execute(&mut *change)
            .await?;
        let action = if draining {
            Action::MachineDrained
        } else {
            Action::MachineUndrained
        };
        let entry = Entry::new(action).by(&by.username).about(&machine.name);
        entry.record(&mut *change).await?;
        change.commit().await
    }
}

async fn save_limits(
    change: &mut PgConnection,
    table: &'static str,
    id: Uuid,
    limits: Limits,
) -> sqlx::Result<()> {
    let query = format!(
        "UPDATE {table} SET max_running = $2, max_cpu_millis = $3, max_memory_mb = $4,
             max_storage_mb = $5 WHERE id = $1"
    );
    sqlx::query(sqlx::AssertSqlSafe(query))
        .bind(id)
        .bind(limits.max_running)
        .bind(limits.max_cpu_millis)
        .bind(limits.max_memory_mb)
        .bind(limits.max_storage_mb)
        .execute(change)
        .await?;
    Ok(())
}

/// Counts the sandboxes that are about to disappear along with a host, a machine or
/// a person, for the audit log.
pub async fn deleted_sandboxes(change: &mut PgConnection, with: Uuid) -> sqlx::Result<String> {
    // Deleting them all at once would lock them, and their sessions, in no particular order.
    for query in [
        "SELECT 1 FROM sandboxes s JOIN machines m ON m.id = machine_id
         WHERE $1 IN (host_id, machine_id, owner_id) ORDER BY s.id FOR NO KEY UPDATE OF s",
        "SELECT 1 FROM sessions WHERE $1 IN (owner_id, machine_id)
             OR agent_id IN (SELECT id FROM agents WHERE host_id = $1)
         ORDER BY id FOR UPDATE",
    ] {
        sqlx::query(query).bind(with).execute(&mut *change).await?;
    }
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM sandboxes JOIN machines m ON m.id = machine_id
         WHERE $1 IN (host_id, machine_id, owner_id)",
    )
    .bind(with)
    .fetch_one(change)
    .await?;
    Ok(match count {
        0 => String::new(),
        1 => "1 sandbox deleted".into(),
        count => format!("{count} sandboxes deleted"),
    })
}

fn find_backend<'a>(offered: &'a [Backend], name: &str, system: System) -> Option<&'a Backend> {
    let mut offered = offered.iter();
    offered.find(|backend| backend.name == name && backend.systems.contains(&system))
}

/// Holds the row so that simultaneous changes to it wait their turn. Always comes
/// before locking anything on the host, so that two changes can't block each other.
pub async fn lock_host(change: &mut PgConnection, id: Uuid) -> sqlx::Result<Option<String>> {
    sqlx::query_scalar("SELECT name FROM hosts WHERE id = $1 FOR UPDATE")
        .bind(id)
        .fetch_optional(change)
        .await
}

/// Returns the host.
pub async fn lock_host_of_machine(
    change: &mut PgConnection,
    machine: Uuid,
) -> sqlx::Result<Option<Uuid>> {
    sqlx::query_scalar(
        "SELECT id FROM hosts WHERE id = (SELECT host_id FROM machines WHERE id = $1) FOR UPDATE",
    )
    .bind(machine)
    .fetch_optional(change)
    .await
}

/// Also holds its host.
pub async fn lock_machine(change: &mut PgConnection, id: Uuid) -> sqlx::Result<Option<Machine>> {
    lock_host_of_machine(change, id).await?;
    let query = format!("{MACHINE} WHERE m.id = $1 FOR NO KEY UPDATE OF m");
    sqlx::query_as(sqlx::AssertSqlSafe(query))
        .bind(id)
        .fetch_optional(change)
        .await
}

async fn known_host(
    change: &mut PgConnection,
    public_key: &[u8],
) -> sqlx::Result<Option<(Uuid, String)>> {
    sqlx::query_as("SELECT id, name FROM hosts WHERE public_key = $1 FOR UPDATE")
        .bind(public_key)
        .fetch_optional(change)
        .await
}

/// Whether a host's worker is older than the server, so it doesn't know everything that the
/// server does.
pub async fn has_old_worker(from: impl PgExecutor<'_>, host: Uuid) -> sqlx::Result<bool> {
    sqlx::query_scalar("SELECT needs_update IS NOT DISTINCT FROM 'worker' FROM hosts WHERE id = $1")
        .bind(host)
        .fetch_one(from)
        .await
}

/// Lets in a worker that has proved it holds its key.
async fn admit_known(
    change: &mut PgConnection,
    hello: &WorkerHello,
    host: Option<(Uuid, String)>,
) -> sqlx::Result<Result<Admission, Reason>> {
    if hello.protocol_version == ONLY_ASKS {
        return Ok(Err(Reason::CodeInvalid));
    }
    // Checked before the code, so an outdated worker doesn't use it up.
    if !(OLDEST_WORKER..=PROTOCOL_VERSION).contains(&hello.protocol_version) {
        let older = if hello.protocol_version < PROTOCOL_VERSION {
            "worker"
        } else {
            "server"
        };
        if let Some((id, _)) = host {
            sqlx::query("UPDATE hosts SET needs_update = $2, worker_version = $3 WHERE id = $1")
                .bind(id)
                .bind(older)
                .bind(shorten(&hello.worker_version))
                .execute(change)
                .await?;
        }
        return Ok(Err(Reason::ProtocolVersion));
    }
    let (id, name) = match host {
        Some(host) => host,
        None => match register(change, hello).await? {
            Ok(host) => host,
            Err(reason) => return Ok(Err(reason)),
        },
    };
    if hello.locked {
        stop_all_on(change, id, Because::Outage).await?;
    }
    let beside_server = !hello.boot_id.is_empty() && hello.boot_id == boot_id();
    let accepted: bool = sqlx::query_scalar(
        "UPDATE hosts SET beside_server = $2 WHERE id = $1 RETURNING direct_beside_server",
    )
    .bind(id)
    .bind(beside_server)
    .fetch_one(&mut *change)
    .await?;
    // The server has moved here since, or whoever turned it on was wrong.
    if beside_server && !accepted {
        let why = "The swarm's server runs on this computer too, which nobody had accepted";
        direct::turn_off(change, id, &name, None, why).await?;
    }
    // Their daemons can only delete them from now on. That is only about numbers, so a problem
    // with it doesn't turn the host away.
    let mut waiting = change.begin().await?;
    let waits = sqlx::query(
        "UPDATE deleted_sessions SET waits_since = now()
         WHERE agent_id IN (SELECT id FROM agents WHERE host_id = $1)",
    )
    .bind(id)
    .execute(&mut *waiting)
    .await;
    match waits {
        Ok(_) => waiting.commit().await?,
        Err(error) => {
            waiting.rollback().await?;
            tracing::warn!(host = %name, %error, "couldn't give deleted sessions more time");
        }
    }
    // Until the server has caught up, their daemons have to run, and no key is forgotten.
    sqlx::query(
        "UPDATE sessions SET behind = true WHERE id IN (
             SELECT id FROM sessions
             WHERE agent_id IN (SELECT id FROM agents WHERE host_id = $1)
                 AND NOT behind AND id IN (SELECT id FROM open_sessions)
             ORDER BY id FOR UPDATE)",
    )
    .bind(id)
    .execute(&mut *change)
    .await?;
    let outage_limit: i32 = sqlx::query_scalar(
        "UPDATE hosts SET platform = $2, worker_version = $3, last_seen_at = now(),
             may_work_until = now() + make_interval(secs => outage_limit_seconds),
             needs_update = CASE WHEN $5 THEN 'worker' END, backends = $4, tells_networks = $6,
             reaches_models = $7, protocol = $8, tells_root = $9,
             -- It says so again right after this, unless it is older than programs from here.
             tells_programs = false
         WHERE id = $1 RETURNING outage_limit_seconds",
    )
    .bind(id)
    .bind(shorten(&hello.platform))
    .bind(shorten(&hello.worker_version))
    .bind(Backend::all(&hello.backends))
    .bind(hello.protocol_version < PROTOCOL_VERSION)
    .bind(hello.protocol_version >= NETWORKS_SINCE)
    .bind(hello.protocol_version >= MODELS_SINCE)
    .bind(hello.protocol_version.cast_signed())
    .bind(hello.protocol_version >= ROOT_SINCE)
    .fetch_one(&mut *change)
    .await?;
    sqlx::query(
        "UPDATE agents SET missing_since = now(),
             -- Older workers only run their own, and don't say so.
             program = CASE WHEN $2 THEN program END,
             wanted_program = CASE WHEN $2 THEN wanted_program END,
             changing_since = CASE WHEN $2 THEN changing_since END,
             held_since = NULL
         WHERE host_id = $1",
    )
    .bind(id)
    .bind(hello.protocol_version >= PROGRAMS_SINCE)
    .execute(change)
    .await?;
    Ok(Ok(Admission::Welcome {
        id,
        name,
        outage_limit_seconds: outage_limit.unsigned_abs(),
    }))
}

/// Whether a host could join with it now.
async fn is_code(from: impl PgExecutor<'_>, code: &str) -> sqlx::Result<bool> {
    if code.is_empty() {
        return Ok(false);
    }
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT FROM host_codes WHERE token_hash = $1 AND expires_at > now())",
    )
    .bind(Token::received(code).hash())
    .fetch_one(from)
    .await
}

/// Uses up a code to give a host this worker's key.
async fn register(
    change: &mut PgConnection,
    hello: &WorkerHello,
) -> sqlx::Result<Result<(Uuid, String), Reason>> {
    let known_before = why_unknown(change, &hello.public_key).await?;
    if hello.code.is_empty() {
        return Ok(Err(known_before));
    }
    if known_before != Reason::UnknownHost {
        return Ok(Err(Reason::KeyRetired));
    }
    let code = Token::received(&hello.code).hash();
    // Every change holds the host's row first, so that none wait for each other.
    let host: Option<(Uuid, String)> = sqlx::query_as(
        "SELECT h.id, h.name FROM hosts h JOIN host_codes ON host_id = h.id
         WHERE token_hash = $1 FOR UPDATE OF h",
    )
    .bind(&code)
    .fetch_optional(&mut *change)
    .await?;
    let Some((id, name)) = host else {
        return Ok(Err(Reason::CodeInvalid));
    };
    let used = sqlx::query("DELETE FROM host_codes WHERE token_hash = $1 AND expires_at > now()")
        .bind(&code)
        .execute(&mut *change)
        .await?;
    if used.rows_affected() == 0 {
        return Ok(Err(Reason::CodeInvalid));
    }
    sqlx::query("UPDATE hosts SET public_key = $2, revoked = false WHERE id = $1")
        .bind(id)
        .bind(&hello.public_key)
        .execute(&mut *change)
        .await?;
    let why = "The host joined again, and may be another computer now";
    direct::turn_off(change, id, &name, None, why).await?;
    Entry::new(Action::HostJoined)
        .about(&name)
        .record(change)
        .await?;
    Ok(Ok((id, name)))
}

async fn why_unknown(change: &mut PgConnection, public_key: &[u8]) -> sqlx::Result<Reason> {
    let closed = backup::closed_for(&mut *change).await?.is_some();
    let removed: Option<bool> = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM removed_hosts WHERE id = host_id)
         FROM retired_keys WHERE public_key = $1",
    )
    .bind(public_key)
    .fetch_optional(change)
    .await?;
    Ok(match removed {
        // It would delete everything, but an older backup may still know this host.
        Some(true) if closed => Reason::UnknownHost,
        Some(true) => Reason::Removed,
        Some(false) => Reason::KeyRetired,
        None => Reason::UnknownHost,
    })
}

fn signature_matches(hello: &WorkerHello, nonce: &[u8]) -> bool {
    let key = <&[u8; 32]>::try_from(hello.public_key.as_slice())
        .ok()
        .and_then(|bytes| VerifyingKey::from_bytes(bytes).ok());
    let signature = Signature::from_slice(&hello.signature).ok();
    let (Some(key), Some(signature)) = (key, signature) else {
        return false;
    };
    key.verify_strict(&proof(nonce, &hello.public_key), &signature)
        .is_ok()
}

/// Workers describe themselves, so don't trust the length.
fn shorten(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).take(60).collect()
}

fn network_change(old: &NetworkSettings, new: &NetworkSettings) -> String {
    if old.network != new.network {
        return format!("{}. Was: {}", new.describe(), old.describe());
    }
    if old.public_internet || new.public_internet {
        let (new, old) = (new.describe_destinations(), old.describe_destinations());
        return format!("{new}. Was {old}");
    }
    let missing = |from: &NetworkSettings, all: &NetworkSettings| -> Vec<String> {
        let found = all.destinations.iter();
        let found = found.filter(|one| !from.destinations.contains(one));
        found.cloned().collect()
    };
    let changes = [
        listed("Added", &missing(old, new)),
        listed("Removed", &missing(new, old)),
    ];
    let changes: Vec<_> = changes
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect();
    changes.join(". ")
}

/// A connection that a host didn't allow.
#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Refused {
    pub destination: String,
    pub reason: String,
    pub count: u32,
    #[serde(with = "time::serde::rfc3339")]
    pub last_at: OffsetDateTime,
}

/// What a host said last about one sandbox. Kept only while the host is connected.
#[derive(Clone, Default)]
pub struct Reported {
    pub usage: Option<SandboxUsage>,
    pub refused: Vec<Refused>,
}

const MOST_REFUSED: usize = 20;

impl Reported {
    /// Keeps a misbehaving host from filling the server's memory.
    fn new(report: &SandboxReport) -> Self {
        let short = |text: &str| text.chars().take(300).collect();
        let refused = report.refused.iter().take(MOST_REFUSED).filter_map(|one| {
            Some(Refused {
                destination: short(&one.destination),
                reason: short(&one.reason),
                count: one.count,
                last_at: OffsetDateTime::from_unix_timestamp(one.last_at.try_into().ok()?).ok()?,
            })
        });
        Self {
            usage: report.usage.map(|usage| SandboxUsage {
                cpu_millis: usage.cpu_millis,
                memory_bytes: usage.memory_bytes,
                disk_bytes: usage.disk_bytes,
            }),
            refused: refused.collect(),
        }
    }
}

/// A sandbox that a host has, although the server didn't name it.
#[derive(Clone)]
pub struct Kept {
    pub id: Uuid,
    pub owner: Option<Uuid>,
    /// Missing if it holds its owner's agent daemon.
    pub machine: Option<String>,
    pub backend: String,
    pub disk_bytes: Option<u64>,
}

pub const MOST_KEPT: usize = 1000;

impl Kept {
    fn new(told: &v1::Kept) -> Option<Self> {
        let machine = Some(&told.machine_id).filter(|id| !id.is_empty());
        Some(Self {
            id: Uuid::parse_str(&told.id).ok()?,
            owner: Uuid::parse_str(&told.owner_id).ok(),
            machine: machine.map(|id| shorten(id)),
            backend: shorten(&told.backend),
            disk_bytes: told.disk_bytes,
        })
    }
}

/// What a host says one sandbox is using.
#[derive(Clone, Copy, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SandboxUsage {
    pub cpu_millis: u32,
    pub memory_bytes: u64,
    pub disk_bytes: Option<u64>,
}

struct Connection {
    /// Asks the connection to send the list of sandboxes. Dropping this ends it.
    sender: mpsc::Sender<()>,
    /// What its worker knows. It can be older than this server.
    protocol_version: u32,
    usage: Option<Usage>,
    sandboxes: HashMap<Uuid, Reported>,
    kept: Vec<Kept>,
    /// Opens streams to its sandboxes.
    opener: Opener,
    models: Arc<Semaphore>,
}

#[derive(Clone, Default)]
struct Connected(Arc<Mutex<HashMap<Uuid, Connection>>>);

impl Connected {
    fn lock(&self) -> MutexGuard<'_, HashMap<Uuid, Connection>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn has(&self, host: Uuid) -> bool {
        self.lock().contains_key(&host)
    }

    fn describe(&self, host: &mut Host) {
        if let Some(connection) = self.lock().get(&host.id) {
            host.online = true;
            host.usage = connection.usage.clone();
        }
    }

    fn sync(&self, host: Uuid) {
        if let Some(connection) = self.lock().get(&host) {
            // Full means it is about to send the list anyway.
            let _ = connection.sender.try_send(());
        }
    }

    fn sync_all(&self) {
        for connection in self.lock().values() {
            let _ = connection.sender.try_send(());
        }
    }

    fn disconnect(&self, host: Uuid) {
        self.lock().remove(&host);
    }

    fn add(
        &self,
        host: Uuid,
        protocol_version: u32,
        opener: Opener,
    ) -> (Presence, mpsc::Receiver<()>) {
        let (sender, receiver) = mpsc::channel(1);
        let presence = Presence {
            connected: self.clone(),
            host,
            sender: sender.downgrade(),
        };
        let connection = Connection {
            sender,
            protocol_version,
            usage: None,
            sandboxes: HashMap::new(),
            kept: Vec::new(),
            opener,
            models: Arc::new(Semaphore::new(HOST_MODEL_REQUESTS)),
        };
        self.lock().insert(host, connection);
        (presence, receiver)
    }
}

/// One connection from a host. A newer one may take its place.
pub struct Presence {
    connected: Connected,
    host: Uuid,
    sender: mpsc::WeakSender<()>,
}

impl Presence {
    pub fn report(&self, usage: HostUsage) {
        let mut connected = self.connected.lock();
        if let Some(current) = connected.get_mut(&self.host)
            && self.is(current)
        {
            current.usage = Some(usage.into());
        }
    }

    /// Returns whether it kept something that it didn't have before.
    pub fn report_sandboxes(&self, reports: &SandboxReports) -> bool {
        let reported = |report: &SandboxReport| {
            Some((Uuid::parse_str(&report.id).ok()?, Reported::new(report)))
        };
        let mut connected = self.connected.lock();
        if let Some(current) = connected.get_mut(&self.host)
            && self.is(current)
        {
            current.sandboxes = reports.reports.iter().filter_map(reported).collect();
            let kept = reports.kept.iter().take(MOST_KEPT).filter_map(Kept::new);
            let before = std::mem::replace(&mut current.kept, kept.collect());
            let before: HashSet<_> = before.iter().map(|kept| kept.id).collect();
            return current.kept.iter().any(|kept| !before.contains(&kept.id));
        }
        false
    }

    fn is(&self, current: &Connection) -> bool {
        let ours = self.sender.upgrade();
        ours.is_some_and(|ours| ours.same_channel(&current.sender))
    }
}

impl Drop for Presence {
    fn drop(&mut self) {
        let mut connected = self.connected.lock();
        if connected
            .get(&self.host)
            .is_some_and(|current| self.is(current))
        {
            connected.remove(&self.host);
        }
    }
}
