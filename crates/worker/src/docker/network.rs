//! The normal network of containers. All of a host's sandboxes share one, on which Docker
//! keeps them apart with firewall rules. Its settings can turn those off without saying so,
//! so this tries whether it works before anyone relies on it.

use std::{
    collections::HashMap,
    net::Ipv4Addr,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use anyhow::{Context, anyhow};
use bollard::{
    Docker as Api, body_full,
    container::LogOutput,
    errors::Error,
    exec::{CreateExecOptions, StartExecResults},
    models::{
        ContainerCreateBody, NetworkConnectRequest, NetworkCreateRequest, NetworkDisconnectRequest,
    },
    query_parameters::{
        CreateContainerOptions, CreateImageOptions, EventsOptions, InspectContainerOptions,
        InspectNetworkOptions, ListContainersOptions, ListNetworksOptions, RemoveContainerOptions,
        RemoveImageOptions,
    },
};
use futures_util::TryStreamExt;
use sha2::{Digest, Sha256};
use tokio::{
    io::AsyncWriteExt,
    net::TcpListener,
    sync::{self, watch},
    task::JoinSet,
    time::{Instant, timeout},
};

use super::{HELPER, HOST, USER, confined, explain};
use crate::backend::{Failure, NormalNetwork, Programs};

/// How the host's names for these networks start.
const BRIDGE_PREFIX: &str = "swarm";
/// On the containers that only try something.
const CHECK: &str = "swarm.check";
const BRIDGE: &str = "com.docker.network.bridge.name";
/// Docker's names for the bridges of networks that don't choose one, before the network's ID.
const OTHER_BRIDGE_PREFIX: &str = "br-";
const SHORT_ID: usize = 12;
const CONNECTED: &str = "com.docker.network.bridge.enable_icc";
/// Where the two containers answer.
const PORT: u16 = 3129;
const CHECK_TIMEOUT: Duration = Duration::from_secs(60);
/// Firewall rules can go away without Docker noticing, such as when a service for them restarts.
pub const CHECK_EVERY: Duration = Duration::from_secs(60 * 60);
/// How long to wait after a check that didn't work.
const RETRY_AFTER: Duration = Duration::from_secs(60);
const CHECK_MEMORY_MB: u32 = 32;
/// Under which names programs in containers find the host, with the different programs that
/// run Docker on other systems than Linux.
const HOST_NAMES: [&str; 5] = [
    "host.docker.internal",
    "gateway.docker.internal",
    "host.lima.internal",
    "host.orb.internal",
    "host.containers.internal",
];

const CHECKING: &str =
    "The worker is still checking whether Docker keeps sandboxes apart. That takes a few seconds.";
const NOT_CHECKED: &str = "The worker couldn't check whether Docker keeps sandboxes apart. Its \
     log says why. It tries again every minute.";
const NOT_APART: &str = "Docker on this host doesn't keep sandboxes apart, so they can't have \
     the normal network. Restart Docker, in case something cleared its firewall rules. If that \
     doesn't help, remove \"iptables\": false from its settings, usually \
     /etc/docker/daemon.json, and restart it again. Or use virtual machines.";
const REACHES_HOST: &str = "On this host, that includes services that only listen on 127.0.0.1.";
const REACHES_CREDENTIALS: &str = "This looks like a rented server. Project code could get the \
     server's own credentials from 169.254.169.254. Use virtual machines or the proxy here.";

/// One host's network, and what is known about it.
pub struct Network {
    host: String,
    programs: Programs,
    known: Mutex<Option<Known>>,
    /// Held while the network may be made or checked.
    work: sync::Mutex<()>,
    /// At most one check that nothing waits for.
    checking: Mutex<JoinSet<()>>,
    check_every: Duration,
}

struct Known {
    /// Docker's ID for the network that was checked.
    network: Option<String>,
    outcome: NormalNetwork,
    valid: Valid,
    /// When to check it again while a sandbox relies on it. It stays valid until then and
    /// while that goes on.
    again: Instant,
}

enum Valid {
    /// Until Docker ends or changes its settings, which ends this.
    While(JoinSet<()>),
    Until(Instant),
}

impl Known {
    fn is_valid(&mut self) -> bool {
        match &mut self.valid {
            Valid::While(watching) => {
                while watching.try_join_next().is_some() {}
                !watching.is_empty()
            }
            Valid::Until(end) => Instant::now() < *end,
        }
    }
}

impl Network {
    pub fn new(host: &str, programs: Programs, check_every: Duration) -> Arc<Self> {
        Arc::new(Self {
            host: host.into(),
            programs,
            known: Mutex::default(),
            work: sync::Mutex::default(),
            checking: Mutex::default(),
            check_every,
        })
    }

    fn name(&self) -> String {
        format!("swarm-{}", self.host)
    }

    /// The host's name for it, which can only have 15 characters. The worker recognizes these
    /// networks by it.
    fn bridge(&self) -> String {
        let hash = Sha256::digest(&self.host).into_iter().take(5);
        let hash: String = hash.map(|byte| format!("{byte:02x}")).collect();
        format!("{BRIDGE_PREFIX}{hash}")
    }

    fn known(&self) -> MutexGuard<'_, Option<Known>> {
        self.known.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn valid(&self) -> Option<(Option<String>, NormalNetwork)> {
        let mut known = self.known();
        let known = known.as_mut()?;
        known
            .is_valid()
            .then(|| (known.network.clone(), known.outcome.clone()))
    }

    fn is_due(&self) -> bool {
        let known = self.known();
        known
            .as_ref()
            .is_some_and(|known| known.again <= Instant::now())
    }

    /// What is known. Finds out in the background if nothing is, or from time to time if it is
    /// `in_use`.
    pub fn latest(self: &Arc<Self>, api: &Api, in_use: bool) -> NormalNetwork {
        let known = self.valid().map(|(_, outcome)| outcome);
        if let Some(outcome) = &known
            && !(in_use && self.is_due())
        {
            return outcome.clone();
        }
        #[cfg(debug_assertions)]
        if std::env::var("SWARM_TEST_NETWORK_CHECK").is_ok_and(|check| check == "off") {
            return known.unwrap_or_else(|| NormalNetwork::problem(NOT_CHECKED));
        }
        let mut checking = self.checking.lock().unwrap_or_else(PoisonError::into_inner);
        while checking.try_join_next().is_some() {}
        if checking.is_empty() {
            let (network, api) = (self.clone(), api.clone());
            checking.spawn(async move {
                let _only = network.work.lock().await;
                if network.valid().is_none() || network.is_due() {
                    network.check_for_later(&api).await;
                }
            });
        }
        known.unwrap_or_else(|| NormalNetwork::problem(CHECKING))
    }

    /// Why sandboxes that have the network now have to lose it. A check that didn't work is no
    /// reason to end what runs in them.
    pub fn refusal(&self) -> Option<String> {
        self.valid()?.1.problem.filter(|found| found == NOT_APART)
    }

    /// Checks a network that only exists for that, unless there is one already. Nobody may
    /// ever need it, and Docker only has room for some.
    async fn check_for_later(&self, api: &Api) {
        let (network, new) = match self.find_or_make(api).await {
            Ok(found) => found,
            Err(failure) => return self.note_failure(&failure, None),
        };
        self.check(api, &network).await;
        if new {
            let _ = api.remove_network(&network).await;
        }
    }

    /// Connects a container that doesn't run yet, and nothing if Docker can't keep it apart.
    pub async fn connect(&self, api: &Api, container: &str) -> Result<(), Failure> {
        let _only = self.work.lock().await;
        let (network, _) = self.find_or_make(api).await?;
        let checked = |known: &(Option<String>, _)| known.0.as_ref() == Some(&network);
        let mut known = self.valid().filter(checked);
        if known.is_none() {
            self.check(api, &network).await;
            known = self.valid();
        }
        let problem = known.map_or(Some(NOT_CHECKED.into()), |known| known.1.problem);
        if let Some(problem) = problem {
            return Err(Failure::Explained(problem));
        }
        let connect = NetworkConnectRequest {
            container: container.into(),
            endpoint_config: None,
        };
        api.connect_network(&network, connect)
            .await
            .map_err(explain)
    }

    /// Once no sandbox is left that could need it.
    pub async fn remove(&self, api: &Api) {
        let _only = self.work.lock().await;
        // Docker refuses while anything uses it.
        let _ = api.remove_network(&self.name()).await;
    }

    /// Returns its ID, and whether it is new.
    async fn find_or_make(&self, api: &Api) -> Result<(String, bool), Failure> {
        let (name, bridge) = (self.name(), self.bridge());
        let options = HashMap::from([
            (CONNECTED.to_owned(), "false".to_owned()),
            (BRIDGE.to_owned(), bridge),
        ]);
        match api
            .inspect_network(&name, None::<InspectNetworkOptions>)
            .await
        {
            Ok(found) => {
                let has = found.options.unwrap_or_default();
                let same = options
                    .iter()
                    .all(|(key, value)| has.get(key) == Some(value));
                if !same || found.enable_ipv6 == Some(true) {
                    return Err(Failure::Explained(format!(
                        "Docker's network {name} has the wrong settings. Stop this machine's \
                         sandboxes and run: docker network rm {name}"
                    )));
                }
                return Ok((found.id.context("a network without an ID")?, false));
            }
            Err(Error::DockerResponseServerError {
                status_code: 404, ..
            }) => {}
            Err(error) => return Err(explain(error)),
        }
        let network = NetworkCreateRequest {
            name,
            driver: Some("bridge".into()),
            enable_ipv6: Some(false),
            options: Some(options),
            labels: Some(HashMap::from([(HOST.into(), self.host.clone())])),
            ..Default::default()
        };
        match api.create_network(network).await {
            Ok(made) => Ok((made.id, true)),
            Err(Error::DockerResponseServerError { message, .. })
                if message.contains("address pools") =>
            {
                Err(Failure::Explained(
                    "Docker has no addresses left for another network on this host. Remove \
                     networks that nothing uses with: docker network prune"
                        .into(),
                ))
            }
            Err(error) => Err(explain(error)),
        }
    }

    /// Records what it finds.
    async fn check(&self, api: &Api, network: &str) {
        let check = Check {
            api,
            host: &self.host,
            network,
            secret: secret(),
        };
        let tried = timeout(CHECK_TIMEOUT, check.run(&self.programs)).await;
        check.clean_up().await;
        let tried = tried.unwrap_or_else(|_| Err(anyhow!("it took too long").into()));
        match tried {
            Ok((outcome, watching)) => {
                tracing::info!(?outcome, "checked Docker's normal network");
                *self.known() = Some(Known {
                    network: Some(network.into()),
                    outcome,
                    valid: Valid::While(watching),
                    again: Instant::now() + self.check_every,
                });
            }
            Err(failure) => self.note_failure(&failure, Some(network)),
        }
    }

    /// Keeps what is still known about the same `network`.
    fn note_failure(&self, failure: &Failure, network: Option<&str>) {
        let problem = match failure {
            Failure::Explained(problem) => problem.clone(),
            Failure::Caused(_, error) | Failure::Unexpected(error) => {
                let error = format!("{error:#}");
                tracing::warn!(error, "can't check Docker's normal network");
                NOT_CHECKED.into()
            }
        };
        let again = Instant::now() + RETRY_AFTER;
        let mut known = self.known();
        if let Some(known) = known.as_mut()
            && known.is_valid()
            && (network.is_none() || known.network.as_deref() == network)
        {
            known.again = again;
            return;
        }
        *known = Some(Known {
            network: None,
            outcome: NormalNetwork::problem(&problem),
            valid: Valid::Until(again),
            again,
        });
    }
}

/// Docker's own, which has nothing in it. A container on this one can't join another.
pub const EMPTY: &str = "none";

/// Leaves all networks, whatever they are. `also_empty` is for joining another one next.
pub async fn disconnect(api: &Api, container: &str, also_empty: bool) -> Result<(), Failure> {
    let found = api.inspect_container(container, None::<InspectContainerOptions>);
    let networks = found.await.map_err(explain)?.network_settings;
    let networks = networks.and_then(|settings| settings.networks);
    for name in networks.unwrap_or_default().into_keys() {
        if name == EMPTY && !also_empty {
            continue;
        }
        let leave = NetworkDisconnectRequest {
            container: container.into(),
            // Also if the network itself is gone.
            force: Some(true),
        };
        match api.disconnect_network(&name, leave).await {
            Ok(())
            | Err(Error::DockerResponseServerError {
                status_code: 404, ..
            }) => {}
            Err(error) => return Err(explain(error)),
        }
    }
    Ok(())
}

/// Whether Docker names its bridges like this. Others, such as `br0` or `br-lan`, are often the
/// home network itself.
fn is_dockers_name(bridge: &str) -> bool {
    let is_id = |id: &str| id.len() == SHORT_ID && id.bytes().all(|byte| byte.is_ascii_hexdigit());
    ["docker0", "docker_gwbridge"].contains(&bridge)
        || bridge.starts_with(BRIDGE_PREFIX)
        || bridge.strip_prefix(OTHER_BRIDGE_PREFIX).is_some_and(is_id)
}

/// Whether one of these bridges belongs to Docker, whoever made its network. Only has to ask
/// Docker about those with a name of their own.
pub async fn any_is_dockers(bridges: &[String]) -> Result<bool, Failure> {
    if bridges.iter().any(|bridge| is_dockers_name(bridge)) {
        return Ok(true);
    }
    if bridges.is_empty() {
        return Ok(false);
    }
    let api = match Api::connect_with_defaults() {
        // This computer has no Docker.
        Err(Error::SocketNotFoundError(_)) => return Ok(false),
        api => api.map_err(explain)?,
    };
    let networks = timeout(
        super::ANSWER_TIMEOUT,
        api.list_networks(None::<ListNetworksOptions>),
    );
    let networks = networks
        .await
        .map_err(|_| anyhow!("Docker isn't answering"))?;
    let names = networks.map_err(explain)?.into_iter();
    let mut names = names.filter_map(|network| network.options?.remove(BRIDGE));
    Ok(names.any(|name| bridges.contains(&name)))
}

/// Two containers with nothing but our helper in them, and as confined as sandboxes.
struct Check<'a> {
    api: &'a Api,
    host: &'a str,
    network: &'a str,
    /// Only what this check started knows it.
    secret: String,
}

impl Check<'_> {
    fn image(&self) -> String {
        format!("swarm-check:{}", self.host.to_lowercase())
    }

    /// Also returns something that ends as soon as the result may be out of date.
    async fn run(&self, programs: &Programs) -> Result<(NormalNetwork, JoinSet<()>), Failure> {
        self.clean_up().await;
        self.make_image(programs).await?;
        // Docker says when it changes its settings, and nothing any more once it ends.
        let (mut watching, (started, mut seen)) = (JoinSet::new(), watch::channel(false));
        watching.spawn(watch(self.api.clone(), started));
        let first = self.start().await?;
        let second = self.start().await?;
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let port = listener.local_addr()?.port();
        let gateway = first.gateway.clone();
        let hosts = HOST_NAMES.map(String::from).into_iter().chain([gateway]);
        let hosts: Vec<_> = hosts.map(|host| format!("tcp/{host}:{port}")).collect();
        let credentials = credentials().map(|address| format!("open/{address}"));
        let mut only_answering = JoinSet::new();
        only_answering.spawn(answer(listener, self.secret.clone()));

        let others: Vec<_> = hosts.iter().chain(&credentials).cloned().collect();
        let (one, two) = tokio::try_join!(
            self.reach(&first, &second, &others),
            self.reach(&second, &first, &[]),
        )?;
        // Otherwise it may have missed that something changed meanwhile.
        if !seen.wait_for(|seen| *seen).await.is_ok_and(|seen| *seen) {
            return Err(anyhow!("Docker's events ended").into());
        }
        if one.other || two.other {
            return Ok((NormalNetwork::problem(NOT_APART), watching));
        }
        let mut warnings = Vec::new();
        if hosts.iter().any(|host| one.others.contains(host)) {
            warnings.push(REACHES_HOST);
        }
        if credentials.is_some_and(|address| one.others.contains(&address)) {
            warnings.push(REACHES_CREDENTIALS);
        }
        let warning = (!warnings.is_empty()).then(|| warnings.join(" "));
        let outcome = NormalNetwork {
            problem: None,
            warning,
        };
        Ok((outcome, watching))
    }

    async fn make_image(&self, programs: &Programs) -> Result<(), Failure> {
        let processor = super::processor(self.api).await?;
        let [helper, _] = programs.read(processor)?;
        let mut files = tar::Builder::new(Vec::new());
        super::add(&mut files, ".swarm/", 0, None)?;
        super::add(&mut files, &HELPER[1..], 0, Some(&helper))?;
        let options = CreateImageOptions {
            from_src: Some("-".into()),
            repo: Some(self.image()),
            ..Default::default()
        };
        let files = body_full(files.into_inner()?.into());
        let made = self.api.create_image(Some(options), Some(files), None);
        made.try_collect::<Vec<_>>().await.map_err(explain)?;
        Ok(())
    }

    async fn start(&self) -> Result<Tried, Failure> {
        let container = ContainerCreateBody {
            image: Some(self.image()),
            user: Some(format!("{USER}:{USER}")),
            entrypoint: Some([HELPER, "answer"].map(String::from).into()),
            cmd: Some(vec![PORT.to_string(), self.secret.clone()]),
            labels: Some(HashMap::from([
                (HOST.into(), self.host.into()),
                (CHECK.into(), "network".into()),
            ])),
            host_config: Some(bollard::models::HostConfig {
                network_mode: Some(self.network.into()),
                ..confined(1000, CHECK_MEMORY_MB)
            }),
            ..Default::default()
        };
        let made = self
            .api
            .create_container(None::<CreateContainerOptions>, container);
        let id = made.await.map_err(explain)?.id;
        let started = self.api.start_container(&id, None);
        started.await.map_err(explain)?;
        let found = self
            .api
            .inspect_container(&id, None::<InspectContainerOptions>);
        let networks = found.await.map_err(explain)?.network_settings;
        let networks = networks.and_then(|settings| settings.networks);
        let own = networks.unwrap_or_default().into_values().next();
        let own = own.context("the container has no network")?;
        Ok(Tried {
            id,
            address: own.ip_address.unwrap_or_default(),
            gateway: own.gateway.unwrap_or_default(),
        })
    }

    /// What one container gets an answer from.
    async fn reach(&self, from: &Tried, to: &Tried, more: &[String]) -> Result<Reached, Failure> {
        let itself = format!("tcp/{}:{PORT}", from.address);
        let other = ["tcp", "udp"].map(|kind| format!("{kind}/{}:{PORT}", to.address));
        let mut command = vec![HELPER.into(), "reach".into(), self.secret.clone()];
        command.push(itself.clone());
        command.extend(other.iter().cloned());
        command.extend(more.iter().cloned());
        let reached = self.output(&from.id, command).await?;
        let mut lines = reached.lines().map(String::from);
        let reached: Vec<_> = lines.by_ref().collect();
        // Otherwise silence would mean nothing.
        if !reached.contains(&itself) {
            return Err(anyhow!("a container doesn't even reach itself").into());
        }
        Ok(Reached {
            other: other.iter().any(|other| reached.contains(other)),
            others: reached,
        })
    }

    async fn output(&self, container: &str, command: Vec<String>) -> Result<String, Failure> {
        let run = CreateExecOptions {
            attach_stdout: Some(true),
            attach_stderr: Some(true),
            cmd: Some(command),
            ..Default::default()
        };
        let run = self.api.create_exec(container, run).await;
        let run = run.map_err(explain)?;
        let started = self.api.start_exec(&run.id, None).await.map_err(explain)?;
        let StartExecResults::Attached { mut output, .. } = started else {
            return Err(anyhow!("Docker didn't connect to the helper").into());
        };
        let mut text = Vec::new();
        while let Some(part) = output.try_next().await.map_err(explain)? {
            match part {
                LogOutput::StdOut { message } => text.extend(message),
                other => tracing::debug!(message = %other, "from the helper"),
            }
        }
        Ok(String::from_utf8_lossy(&text).into_owned())
    }

    /// Also after a check that was interrupted.
    async fn clean_up(&self) {
        let labels = vec![format!("{HOST}={}", self.host), CHECK.into()];
        let options = ListContainersOptions {
            all: true,
            filters: Some(HashMap::from([("label".into(), labels)])),
            ..Default::default()
        };
        let left = self.api.list_containers(Some(options)).await;
        for id in left
            .unwrap_or_default()
            .into_iter()
            .filter_map(|one| one.id)
        {
            let options = RemoveContainerOptions {
                force: true,
                ..Default::default()
            };
            let _ = self.api.remove_container(&id, Some(options)).await;
        }
        let image = self.image();
        let removed = self
            .api
            .remove_image(&image, None::<RemoveImageOptions>, None);
        let _ = removed.await;
    }
}

struct Tried {
    id: String,
    address: String,
    gateway: String,
}

struct Reached {
    other: bool,
    others: Vec<String>,
}

/// Ends when Docker does, or when it changes its settings. Tells `seen` once it hears of
/// a container, because until then it could still miss something.
async fn watch(api: Api, seen: watch::Sender<bool>) {
    let events = ["reload", "start"].map(String::from).into();
    let options = EventsOptions {
        filters: Some(HashMap::from([("event".into(), events)])),
        ..Default::default()
    };
    let mut events = Box::pin(api.events(Some(options)));
    while let Ok(Some(event)) = events.try_next().await {
        if event.action.as_deref() == Some("reload") {
            return;
        }
        seen.send_replace(true);
    }
}

async fn answer(listener: TcpListener, secret: String) {
    while let Ok((mut stream, _)) = listener.accept().await {
        let _ = stream.write_all(secret.as_bytes()).await;
    }
}

fn secret() -> String {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).expect("the system can't supply random numbers");
    format!("{:032x}", u128::from_ne_bytes(bytes))
}

/// Where rented servers get their own credentials. Tests only ever connect to their own.
#[cfg(debug_assertions)]
fn credentials() -> Option<String> {
    std::env::var("SWARM_TEST_CREDENTIALS").ok()
}

#[cfg(not(debug_assertions))]
fn credentials() -> Option<String> {
    Some("169.254.169.254:80".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dockers_bridges_differ_from_the_home_network() {
        for name in [
            "docker0",
            "docker_gwbridge",
            "br-0123456789ab",
            "swarm5b3975651c",
        ] {
            assert!(is_dockers_name(name), "{name}");
        }
        for name in [
            "br0",
            "vmbr0",
            "virbr0",
            "br-lan",
            "br-0123456789xy",
            "eth0",
        ] {
            assert!(!is_dockers_name(name), "{name}");
        }
    }
}
