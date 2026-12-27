//! Makes sandboxes with Docker. Each one is a container without a network, any
//! privileges or any of the host's files.

use std::{
    collections::HashMap,
    io,
    path::PathBuf,
    sync::{Mutex, PoisonError},
    time::Duration,
};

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
        CreateContainerOptions, CreateImageOptions, InspectImageOptions, ListContainersOptions,
        RemoveContainerOptions, StatsOptions, StopContainerOptions, UploadToContainerOptions,
    },
};
use futures_util::{StreamExt, TryStreamExt, future::try_join_all};
use tokio::{
    sync::OnceCell,
    time::{Instant, sleep, timeout},
};
use tokio_util::io::StreamReader;

use crate::{
    backend::{
        About, Activity, Backend, Condition, Failure, Found, Io, Programs, Readiness, Spec,
        environment,
    },
    keeper::describe,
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
/// Without any progress.
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(120);

pub struct Docker {
    api: OnceCell<Api>,
    host: String,
    programs: Programs,
}

impl Docker {
    /// Only ever touches containers it made for this host.
    pub fn new(host: &str, helpers: Vec<PathBuf>) -> Self {
        Self {
            api: OnceCell::new(),
            host: host.into(),
            programs: Programs(helpers),
        }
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
            tracing::warn!(image, reason, "can't download an image");
            let missing = ["not found", "manifest unknown", "denied", "unauthorized"];
            Failure::Explained(if missing.iter().any(|text| reason.contains(text)) {
                format!("The image {image} doesn't exist, or needs a sign-in.")
            } else {
                format!("The image {image} couldn't be downloaded.")
            })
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
        let version = self.api().await?.version().await.map_err(explain)?;
        let arch = match version.arch.as_deref() {
            Some("amd64") => "x86_64",
            Some("arm64") => "aarch64",
            other => return Err(anyhow!("unsupported processor {other:?}").into()),
        };
        let [helper, search] = self.programs.read(arch)?;

        let mut archive = tar::Builder::new(Vec::new());
        let mut add = |path: &str, owner: u64, contents: Option<&[u8]>| {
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
        };
        add(".swarm/", 0, None)?;
        add(".swarm/helper", 0, Some(&helper))?;
        add(".swarm/rg", 0, Some(&search))?;
        if new {
            add("workspace/", USER, None)?;
            add("home/agent/", USER, None)?;
        }
        let archive = body_full(archive.into_inner()?.into());
        let into = UploadToContainerOptions {
            path: "/".into(),
            ..Default::default()
        };
        let api = self.api().await?;
        let uploaded = api.upload_to_container(container, Some(into), archive);
        uploaded.await.map_err(explain)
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
        let problem = self.containers(None).await.err();
        Readiness {
            problem: problem.as_ref().map(describe),
            ..Default::default()
        }
    }

    async fn list(&self) -> Result<Vec<Found>, Failure> {
        let containers = self.containers(None).await?;
        let describe = |container: ContainerSummary| {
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
        let memory = i64::from(sandbox.memory_mb) * 1024 * 1024;
        let user = format!("{USER}:{USER}");
        let limits = HostConfig {
            network_mode: Some("none".into()),
            cap_drop: Some(vec!["ALL".into()]),
            security_opt: Some(vec!["no-new-privileges".into()]),
            nano_cpus: Some(i64::from(sandbox.cpu_millis) * 1_000_000),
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
        };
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
            env: Some(
                environment()
                    .into_iter()
                    .map(|(name, value)| format!("{name}={value}"))
                    .collect(),
            ),
            entrypoint: Some(vec![HELPER.into()]),
            cmd: Some(vec!["init".into()]),
            stop_signal: Some("SIGTERM".into()),
            labels: Some(
                labels
                    .map(|(key, value)| (key.into(), value.clone()))
                    .into(),
            ),
            host_config: Some(limits),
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
        api.start_container(&created.id, None)
            .await
            .map_err(explain)?;
        Ok(())
    }

    async fn start(&self, id: &str) -> Result<(), Failure> {
        let container = self.existing(id).await?;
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
        let stopped = api.stop_container(&container, Some(options)).await;
        stopped.map(drop).map_err(explain)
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
                }) => return Ok(()),
                // It is being removed already.
                Err(error) if is_conflict(&error) && Instant::now() < give_up => {
                    sleep(LEFTOVER_PAUSE).await;
                }
                Err(error) => return Err(explain(error)),
            }
        }
    }

    async fn connect(&self, id: &str) -> Result<Box<dyn Io>, Failure> {
        let container = self.existing(id).await?;
        // The sandbox may be older than this worker, and its helper with it.
        self.fill(&container, false).await?;
        let serve = CreateExecOptions {
            attach_stdin: Some(true),
            attach_stdout: Some(true),
            attach_stderr: Some(true),
            cmd: Some(vec![HELPER, "serve"]),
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
                self.activity_of(id).await?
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
        _ => {
            // Not every time, because some hosts are without it on purpose.
            static LAST: Mutex<String> = Mutex::new(String::new());
            let mut last = LAST.lock().unwrap_or_else(PoisonError::into_inner);
            if *last != error.to_string() {
                *last = error.to_string();
                tracing::warn!(%error, "can't use Docker");
            }
            Failure::Explained(
                "Docker isn't running on this host, or the worker can't use it.".into(),
            )
        }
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
