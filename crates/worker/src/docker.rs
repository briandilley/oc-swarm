//! Makes sandboxes with Docker. Each one is a container without any privileges or any of
//! the host's files. It has no network, unless its machine has the normal one.

mod network;

pub use network::any_is_dockers;

use std::{collections::HashMap, io, path::PathBuf, sync::Arc, time::Duration};

use anyhow::{Context, anyhow};
use async_trait::async_trait;
use bollard::{
    Docker as Api, body_full,
    container::LogOutput,
    errors::Error,
    exec::{CreateExecOptions, StartExecResults},
    models::{
        ContainerCreateBody, ContainerSummary, ContainerSummaryStateEnum as State, HostConfig,
        HostConfigLogConfig,
    },
    query_parameters::{
        CreateContainerOptions, CreateImageOptions, InspectContainerOptions, InspectImageOptions,
        ListContainersOptions, RemoveContainerOptions, StatsOptions, StopContainerOptions,
        UploadToContainerOptions,
    },
};
use futures_util::{StreamExt, TryStreamExt, future::try_join_all};
use swarm_protocol::{GIT_SETTINGS, NO_PROXY, v1::NetworkKind};
use tokio::{
    sync::OnceCell,
    time::{Instant, sleep, timeout},
};
use tokio_util::io::StreamReader;

use crate::backend::{
    About, Activity, Backend, Condition, Failure, Found, HOME, Io, NormalNetwork, Programs,
    Readiness, Spec, proxy_variables,
};

const HOST: &str = "swarm.host";
const SANDBOX: &str = "swarm.sandbox";
const OWNER: &str = "swarm.owner";
const MACHINE: &str = "swarm.machine";

/// The user that everything in a sandbox runs as.
const USER: u64 = 1000;
const HELPER: &str = "/.swarm/helper";
const MOST_PROCESSES: i64 = 2048;
const STOP_SECONDS: i32 = 5;
const ANSWER_TIMEOUT: Duration = Duration::from_secs(20);
/// Docker finishes what it was asked for, even if the request was dropped.
const LEFTOVER_TIMEOUT: Duration = Duration::from_secs(10);
const LEFTOVER_PAUSE: Duration = Duration::from_millis(100);
/// Usually a few milliseconds.
const MEASURE_TIMEOUT: Duration = Duration::from_secs(10);
/// Docker itself gives up on a kill after ten seconds, but not on every one.
const STOP_TIMEOUT: Duration = Duration::from_secs(30);
const CANNOT_STOP: &str = "Docker can't stop this sandbox. The worker keeps trying. If that \
     doesn't help, an administrator has to restart the host's computer.";
/// Without any progress.
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(120);

pub struct Docker {
    api: OnceCell<Api>,
    host: String,
    programs: Programs,
    network: Arc<network::Network>,
    /// Called whenever there is a sandbox with the normal network.
    guard: Box<dyn Fn() + Send + Sync>,
    stop_timeout: Duration,
}

impl Docker {
    /// Only ever touches containers it made for this host.
    pub fn new(host: &str, helpers: Vec<PathBuf>) -> Self {
        let programs = Programs(helpers);
        Self {
            api: OnceCell::new(),
            host: host.into(),
            network: network::Network::new(host, programs.clone(), network::CHECK_EVERY),
            programs,
            guard: Box::new(|| {}),
            stop_timeout: STOP_TIMEOUT,
        }
    }

    /// `guard` has to make sure that sandboxes with the normal network don't outlive the
    /// worker for too long. Called often.
    pub fn guarded_by(mut self, guard: impl Fn() + Send + Sync + 'static) -> Self {
        self.guard = Box::new(guard);
        self
    }

    /// For tests, which can't wait an hour until it looks again whether sandboxes are kept apart.
    pub fn checking_every(mut self, time: Duration) -> Self {
        self.network = network::Network::new(&self.host, self.programs.clone(), time);
        self
    }

    /// For tests of a Docker that is stuck.
    pub fn stopping_within(mut self, time: Duration) -> Self {
        self.stop_timeout = time;
        self
    }

    /// Uses a certain Docker, instead of the one that the environment names.
    pub fn at(mut self, api: Api) -> Self {
        self.api = OnceCell::new_with(Some(api));
        self
    }

    async fn api(&self) -> Result<&Api, Failure> {
        // Follows DOCKER_HOST. Fails if Docker isn't there yet, so try again later.
        let connect = async || Api::connect_with_defaults().map_err(explain);
        self.api.get_or_try_init(connect).await
    }

    async fn containers(&self, more: Option<String>) -> Result<Vec<ContainerSummary>, Failure> {
        let list = self.sized_containers(more, false);
        match timeout(ANSWER_TIMEOUT, list).await {
            Ok(list) => list,
            Err(_) => Err(Failure::Explained("Docker isn't answering.".into())),
        }
    }

    async fn sized_containers(
        &self,
        more: Option<String>,
        size: bool,
    ) -> Result<Vec<ContainerSummary>, Failure> {
        let labels = [Some(format!("{HOST}={}", self.host)), more];
        let options = ListContainersOptions {
            all: true,
            size,
            filters: Some(HashMap::from([(
                "label".into(),
                labels.into_iter().flatten().collect(),
            )])),
            ..Default::default()
        };
        let list = self.api().await?.list_containers(Some(options));
        list.await.map_err(explain)
    }

    async fn activity_of(&self, container: &str) -> Result<Option<Activity>, Failure> {
        let options = StatsOptions {
            stream: false,
            one_shot: true,
        };
        let mut stats = Box::pin(self.api().await?.stats(container, Some(options)));
        let stats = match stats.try_next().await {
            Ok(stats) => stats,
            // Deleted just now.
            Err(Error::DockerResponseServerError {
                status_code: 404 | 409,
                ..
            }) => None,
            Err(error) => return Err(explain(error)),
        };
        Ok(stats.and_then(|stats| {
            let memory = stats.memory_stats?;
            // Named differently by the older and newer Linux limits.
            let details = memory.stats.unwrap_or_default();
            let cached = ["inactive_file", "total_inactive_file"].map(|name| details.get(name));
            let cached = cached.into_iter().flatten().next().copied();
            Some(Activity {
                cpu_time: Duration::from_nanos(stats.cpu_stats?.cpu_usage?.total_usage?),
                memory_bytes: memory.usage?.saturating_sub(cached.unwrap_or_default()),
            })
        }))
    }

    /// Docker's own ID for a sandbox. Never one that something else made.
    async fn find(&self, id: &str) -> Result<Option<String>, Failure> {
        let found = self.containers(Some(format!("{SANDBOX}={id}"))).await?;
        Ok(found.into_iter().next().and_then(|container| container.id))
    }

    async fn existing(&self, id: &str) -> Result<String, Failure> {
        let found = self.find(id).await?;
        Ok(found.with_context(|| format!("sandbox {id} doesn't exist"))?)
    }

    async fn pull_if_missing(&self, image: &str) -> Result<(), Failure> {
        let api = self.api().await?;
        match api.inspect_image(image, None::<InspectImageOptions>).await {
            Ok(_) => return Ok(()),
            Err(Error::DockerResponseServerError {
                status_code: 404, ..
            }) => {}
            Err(error) => return Err(explain(error)),
        }
        tracing::info!(image, "downloading an image");
        let options = CreateImageOptions {
            from_image: Some(image.into()),
            ..Default::default()
        };
        let mut pull = Box::pin(api.create_image(Some(options), None, None));
        let pulled = loop {
            match timeout(DOWNLOAD_TIMEOUT, pull.try_next()).await {
                Ok(Ok(Some(_))) => {}
                Ok(Ok(None)) => break Ok(()),
                Ok(Err(error)) => break Err(error),
                Err(_) => {
                    let problem = format!("The download of the image {image} got stuck.");
                    return Err(Failure::Explained(problem));
                }
            }
        };
        pulled.map_err(|error| {
            let reason = error.to_string();
            let missing = ["not found", "manifest unknown", "denied", "unauthorized"];
            let problem = if missing.iter().any(|text| reason.contains(text)) {
                format!("The image {image} doesn't exist, or needs a sign-in.")
            } else {
                format!("The image {image} couldn't be downloaded.")
            };
            Failure::Caused(problem, error.into())
        })
    }

    /// Docker doesn't count volumes as part of a container, so they would get around
    /// the storage limit.
    async fn refuse_volumes(&self, image: &str) -> Result<(), Failure> {
        let inspect = self.api().await?;
        let inspect = inspect.inspect_image(image, None::<InspectImageOptions>);
        let config = inspect.await.map_err(explain)?.config;
        let volumes = config.and_then(|config| config.volumes);
        if volumes.is_none_or(|volumes| volumes.is_empty()) {
            return Ok(());
        }
        Err(Failure::Explained(format!(
            "The image {image} keeps files in volumes, which can't be limited. Use another image."
        )))
    }

    /// Puts the helper in a container, and in a new one also the sandbox's folders.
    async fn fill(&self, container: &str, new: bool) -> Result<(), Failure> {
        let processor = processor(self.api().await?).await?;
        let [helper, search] = self.programs.read(processor)?;

        let mut archive = tar::Builder::new(Vec::new());
        add(&mut archive, ".swarm/", 0, None)?;
        add(&mut archive, &HELPER[1..], 0, Some(&helper))?;
        add(&mut archive, ".swarm/rg", 0, Some(&search))?;
        add(
            &mut archive,
            ".swarm/gitconfig",
            0,
            Some(GIT_SETTINGS.as_bytes()),
        )?;
        add(&mut archive, ".swarm/bin/", 0, None)?;
        if new {
            add(&mut archive, "workspace/", USER, None)?;
            add(&mut archive, "home/agent/", USER, None)?;
        }
        let mut link = tar::Header::new_gnu();
        link.set_entry_type(tar::EntryType::Symlink);
        link.set_size(0);
        archive.append_link(&mut link, ".swarm/bin/gh", HELPER)?;
        let archive = body_full(archive.into_inner()?.into());
        let into = UploadToContainerOptions {
            path: "/".into(),
            ..Default::default()
        };
        let api = self.api().await?;
        let uploaded = api.upload_to_container(container, Some(into), archive);
        uploaded.await.map_err(explain)
    }

    /// Sets the network of a container that doesn't run.
    async fn set_network(&self, container: &str, network: NetworkKind) -> Result<(), Failure> {
        let api = self.api().await?;
        let normal = network == NetworkKind::Normal;
        network::disconnect(api, container, normal).await?;
        if normal {
            (self.guard)();
            self.network.connect(api, container).await?;
        }
        Ok(())
    }
}

#[async_trait]
impl Backend for Docker {
    fn about(&self) -> About {
        About {
            label: "Docker",
            systems: &["linux"],
            containers: true,
            least_memory_mb: 64,
        }
    }

    async fn readiness(&self) -> Readiness {
        let containers = self.containers(None).await;
        let normal_network = match (&containers, self.api().await) {
            (Ok(containers), Ok(api)) => {
                let mut networks = containers.iter().map(network_of);
                let in_use = networks.any(|network| network == NetworkKind::Normal);
                self.network.latest(api, in_use)
            }
            _ => NormalNetwork::default(),
        };
        Readiness {
            problem: containers.as_ref().err().map(Failure::describe),
            normal_network,
            ..Default::default()
        }
    }

    fn refuses_normal_network(&self) -> Option<String> {
        self.network.refusal()
    }

    async fn list(&self) -> Result<Vec<Found>, Failure> {
        let containers = self.containers(None).await?;
        let describe = |container: ContainerSummary| {
            let network = network_of(&container);
            let mut labels = container.labels?;
            Some(Found {
                id: labels.remove(SANDBOX)?,
                owner: labels.remove(OWNER)?,
                machine: labels.remove(MACHINE)?,
                condition: match container.state? {
                    State::CREATED => Condition::Incomplete,
                    State::RUNNING | State::PAUSED | State::RESTARTING => Condition::Running,
                    _ => Condition::Stopped,
                },
                network,
                // Its files are the host's, so they don't have to be saved.
                problem: None,
            })
        };
        Ok(containers.into_iter().filter_map(describe).collect())
    }

    async fn create(&self, sandbox: &Spec) -> Result<(), Failure> {
        let image = with_tag(&sandbox.image);
        self.pull_if_missing(&image).await?;
        self.refuse_volumes(&image).await?;
        let user = format!("{USER}:{USER}");
        // Those for the proxy come with each connection too. This is for whoever runs something
        // by hand, such as signing in to Claude Code.
        let mut environment = vec![format!("{}={}", HOME.0, HOME.1)];
        if sandbox.network == NetworkKind::Proxy {
            let variables = proxy_variables().into_iter();
            environment.extend(variables.map(|(name, value)| format!("{name}={value}")));
        }
        let labels = [
            (HOST, &self.host),
            (SANDBOX, &sandbox.id),
            (OWNER, &sandbox.owner),
            (MACHINE, &sandbox.machine),
        ];
        let container = ContainerCreateBody {
            image: Some(image),
            hostname: Some("sandbox".into()),
            user: Some(user),
            working_dir: Some("/workspace".into()),
            env: Some(environment),
            entrypoint: Some(vec![HELPER.into()]),
            cmd: Some(vec!["init".into()]),
            stop_signal: Some("SIGTERM".into()),
            labels: Some(
                labels
                    .map(|(key, value)| (key.into(), value.clone()))
                    .into(),
            ),
            host_config: Some(confined(sandbox.cpu_millis, sandbox.memory_mb)),
            ..Default::default()
        };
        let options = CreateContainerOptions {
            name: Some(format!("swarm-{}", sandbox.id)),
            ..Default::default()
        };
        let api = self.api().await?;
        let give_up = Instant::now() + LEFTOVER_TIMEOUT;
        let created = loop {
            let created = api.create_container(Some(options.clone()), container.clone());
            match created.await {
                // An earlier try was canceled, and its container only appeared now.
                Err(error) if is_conflict(&error) && Instant::now() < give_up => {
                    let all = self.list().await?;
                    match all.iter().find(|found| found.id == sandbox.id) {
                        Some(found) if found.condition == Condition::Incomplete => {
                            self.delete(&sandbox.id).await?;
                        }
                        // It has files in it.
                        Some(_) => return Err(explain(error)),
                        None => sleep(LEFTOVER_PAUSE).await,
                    }
                }
                created => break created.map_err(explain)?,
            }
        };
        self.fill(&created.id, true).await?;
        self.set_network(&created.id, sandbox.network).await?;
        api.start_container(&created.id, None)
            .await
            .map_err(explain)?;
        Ok(())
    }

    async fn start(&self, id: &str, network: NetworkKind) -> Result<(), Failure> {
        let container = self.existing(id).await?;
        let api = self.api().await?;
        let found = api.inspect_container(&container, None::<InspectContainerOptions>);
        let state = found.await.map_err(explain)?.state;
        if state.and_then(|state| state.running) == Some(true) {
            return Ok(());
        }
        self.set_network(&container, network).await?;
        let started = self.api().await?.start_container(&container, None).await;
        started.map(drop).map_err(explain)
    }

    async fn stop(&self, id: &str) -> Result<(), Failure> {
        let container = self.existing(id).await?;
        let options = StopContainerOptions {
            t: Some(STOP_SECONDS),
            ..Default::default()
        };
        let api = self.api().await?;
        // Its programs have a few seconds left, but not to connect to anything.
        let closed = network::disconnect(api, &container, false);
        let closed = timeout(self.stop_timeout, closed).await;
        // Also tried if that didn't work. Docker can get stuck on a single container.
        let stopped = api.stop_container(&container, Some(options));
        let stopped = timeout(self.stop_timeout, stopped).await;
        let stuck = |_| Failure::Explained(CANNOT_STOP.into());
        stopped.map_err(stuck)?.map_err(explain)?;
        // Docker's list may only say so a moment later.
        let give_up = Instant::now() + LEFTOVER_TIMEOUT;
        let still_runs = |found: &Found| found.id == id && found.condition == Condition::Running;
        while self.list().await?.iter().any(still_runs) && Instant::now() < give_up {
            sleep(LEFTOVER_PAUSE).await;
        }
        // It has nothing to connect any more. Starting it removes what is left of its network.
        closed.unwrap_or(Ok(()))
    }

    async fn delete(&self, id: &str) -> Result<(), Failure> {
        let Some(container) = self.find(id).await? else {
            return Ok(());
        };
        let options = RemoveContainerOptions {
            force: true,
            ..Default::default()
        };
        let api = self.api().await?;
        let give_up = Instant::now() + LEFTOVER_TIMEOUT;
        loop {
            let removed = api.remove_container(&container, Some(options.clone()));
            match removed.await {
                Ok(())
                | Err(Error::DockerResponseServerError {
                    status_code: 404, ..
                }) => break,
                // It is being removed already.
                Err(error) if is_conflict(&error) && Instant::now() < give_up => {
                    sleep(LEFTOVER_PAUSE).await;
                }
                Err(error) => return Err(explain(error)),
            }
        }
        if self.containers(None).await?.is_empty() {
            self.network.remove(api).await;
        }
        Ok(())
    }

    async fn connect(&self, id: &str) -> Result<Box<dyn Io>, Failure> {
        let found = self.containers(Some(format!("{SANDBOX}={id}"))).await?;
        let normal = found.first().map(network_of) == Some(NetworkKind::Normal);
        let container = self.existing(id).await?;
        if normal {
            (self.guard)();
        }
        // The sandbox may be older than this worker, and its helper with it.
        self.fill(&container, false).await?;
        let variables = proxy_variables().into_iter().map(|(name, value)| {
            if normal {
                // Without a value, Docker takes it away. Sandboxes made for the proxy have these.
                name.into()
            } else {
                format!("{name}={value}")
            }
        });
        let mut command = vec![HELPER.to_owned(), "serve".into()];
        command.extend(normal.then(|| NO_PROXY.into()));
        let serve = CreateExecOptions {
            attach_stdin: Some(true),
            attach_stdout: Some(true),
            attach_stderr: Some(true),
            cmd: Some(command),
            env: Some(variables.collect()),
            ..Default::default()
        };
        let api = self.api().await?;
        let serve = api.create_exec(&container, serve).await.map_err(explain)?;
        let started = api.start_exec(&serve.id, None).await.map_err(explain)?;
        let StartExecResults::Attached { output, input } = started else {
            return Err(anyhow!("Docker didn't connect to the helper").into());
        };
        let id = id.to_owned();
        let output = output.filter_map(move |output| {
            let bytes = match output {
                Ok(LogOutput::StdOut { message }) => Some(Ok(message)),
                Ok(other) => {
                    tracing::debug!(sandbox = id, message = %other, "from the helper");
                    None
                }
                Err(error) => Some(Err(io::Error::other(error))),
            };
            std::future::ready(bytes)
        });
        Ok(Box::new(tokio::io::join(StreamReader::new(output), input)))
    }

    async fn activity(&self) -> Result<HashMap<String, Option<Activity>>, Failure> {
        let containers = self.containers(None).await?;
        let measure = async |container: ContainerSummary| {
            let (Some(sandbox), Some(id)) = (sandbox_id(&container), &container.id) else {
                return Ok(None);
            };
            let running = container.state == Some(State::RUNNING);
            let activity = if running {
                match timeout(MEASURE_TIMEOUT, self.activity_of(id)).await {
                    Ok(activity) => activity?,
                    // Unknown, but that says nothing about the others.
                    Err(_) => return Ok(None),
                }
            } else {
                None
            };
            Ok(Some((sandbox, activity)))
        };
        let all: Result<Vec<_>, Failure> = try_join_all(containers.into_iter().map(measure)).await;
        Ok(all?.into_iter().flatten().collect())
    }

    async fn disk_use(&self) -> Result<HashMap<String, u64>, Failure> {
        let containers = self.sized_containers(None, true).await?;
        let size = |container: ContainerSummary| {
            let bytes = container.size_rw.unwrap_or_default();
            Some((sandbox_id(&container)?, bytes.unsigned_abs()))
        };
        Ok(containers.into_iter().filter_map(size).collect())
    }
}

/// What a container can use now. Any network but Docker's empty one counts, whoever connected
/// it.
fn network_of(container: &ContainerSummary) -> NetworkKind {
    if !matches!(
        container.state,
        Some(State::RUNNING | State::PAUSED | State::RESTARTING)
    ) {
        return NetworkKind::Unspecified;
    }
    let settings = container.network_settings.as_ref();
    let networks = settings.and_then(|settings| settings.networks.as_ref());
    if networks.is_some_and(|networks| networks.keys().any(|name| name != network::EMPTY)) {
        NetworkKind::Normal
    } else {
        NetworkKind::Proxy
    }
}

/// No rights that others on the host or on its networks could notice, not even for root.
fn confined(cpu_millis: u32, memory_mb: u32) -> HostConfig {
    let memory = i64::from(memory_mb) * 1024 * 1024;
    HostConfig {
        network_mode: Some(network::EMPTY.into()),
        cap_drop: Some(vec!["ALL".into()]),
        security_opt: Some(vec!["no-new-privileges".into()]),
        nano_cpus: Some(i64::from(cpu_millis) * 1_000_000),
        memory: Some(memory),
        // The same as memory means no swap.
        memory_swap: Some(memory),
        pids_limit: Some(MOST_PROCESSES),
        // Commands send their output through the helper. This would fill the disk.
        log_config: Some(HostConfigLogConfig {
            typ: Some("none".into()),
            config: None,
        }),
        ..Default::default()
    }
}

/// The host's processor, as in the names of our programs.
async fn processor(api: &Api) -> Result<&'static str, Failure> {
    let version = api.version().await.map_err(explain)?;
    match version.arch.as_deref() {
        Some("amd64") => Ok("x86_64"),
        Some("arm64") => Ok("aarch64"),
        other => Err(anyhow!("unsupported processor {other:?}").into()),
    }
}

/// Adds a file, or a folder if there are no contents.
fn add(
    archive: &mut tar::Builder<Vec<u8>>,
    path: &str,
    owner: u64,
    contents: Option<&[u8]>,
) -> io::Result<()> {
    let mut header = tar::Header::new_gnu();
    header.set_mode(0o755);
    header.set_uid(owner);
    header.set_gid(owner);
    header.set_entry_type(match contents {
        Some(_) => tar::EntryType::Regular,
        None => tar::EntryType::Directory,
    });
    let contents = contents.unwrap_or_default();
    header.set_size(contents.len() as u64);
    archive.append_data(&mut header, path, contents)
}

fn is_conflict(error: &Error) -> bool {
    matches!(
        error,
        Error::DockerResponseServerError {
            status_code: 409,
            ..
        }
    )
}

fn sandbox_id(container: &ContainerSummary) -> Option<String> {
    container.labels.as_ref()?.get(SANDBOX).cloned()
}

/// Without a tag, Docker would download every version of an image.
fn with_tag(image: &str) -> String {
    let name = image.rsplit('/').next().unwrap_or(image);
    if name.contains([':', '@']) {
        image.into()
    } else {
        format!("{image}:latest")
    }
}

fn explain(error: Error) -> Failure {
    match &error {
        Error::DockerResponseServerError { message, .. } if message.contains("CPUs") => {
            Failure::Explained("This host has fewer processors than the machine asks for.".into())
        }
        Error::DockerResponseServerError { .. } => Failure::Unexpected(error.into()),
        Error::RequestTimeoutError => Failure::Explained("Docker isn't answering.".into()),
        _ => Failure::Caused(
            "Docker isn't running on this host, or the worker can't use it.".into(),
            error.into(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::with_tag;

    #[test]
    fn only_adds_a_missing_tag() {
        for (image, full) in [
            ("alpine", "alpine:latest"),
            ("alpine:3", "alpine:3"),
            ("localhost:5000/tools", "localhost:5000/tools:latest"),
            ("ghcr.io/a/b@sha256:12", "ghcr.io/a/b@sha256:12"),
        ] {
            assert_eq!(with_tag(image), full);
        }
    }
}
