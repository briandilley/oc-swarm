//! Makes sandboxes with Docker. Each one is a container without any privileges or any of
//! the host's files. Its network leads nowhere but to our helper, unless its machine has the
//! normal one.

mod check;
mod device;
mod moves;
mod network;
mod root;
mod setup;

pub use network::any_is_dockers;
pub use setup::Limits as SetupLimits;

use std::{
    cmp::Reverse,
    collections::{HashMap, HashSet},
    io::{self, Read},
    path::PathBuf,
    sync::{self, Arc, MutexGuard, PoisonError},
    time::Duration,
};

use anyhow::{Context, anyhow, bail};
use async_trait::async_trait;
use bollard::{
    Docker as Api, body_full,
    container::{LogOutput, PathStatResponse},
    errors::Error,
    exec::{CreateExecOptions, StartExecResults},
    models::{
        ContainerCreateBody, ContainerSummary, ContainerSummaryStateEnum as State,
        ContainerUpdateBody, HostConfig, HostConfigLogConfig, ImageConfig, SystemVersion,
    },
    query_parameters::{
        ContainerArchiveInfoOptions, CreateContainerOptions, CreateImageOptions,
        DownloadFromContainerOptions, InspectContainerOptions, InspectImageOptions,
        ListContainersOptions, RemoveContainerOptions, RenameContainerOptions, StatsOptions,
        StopContainerOptions, TopOptions, UploadToContainerOptions,
    },
};
use futures_util::{StreamExt, TryStreamExt, future::try_join_all, stream};
use swarm_protocol::{GIT_SETTINGS, NO_PROXY, names, streams::Stream, v1::NetworkKind};
use tokio::{
    sync::{Mutex, OnceCell, mpsc},
    time::{Instant, sleep, timeout},
};
use tokio_util::io::StreamReader;

use self::device::Inside;
use crate::backend::{
    About, Activity, Backend, Condition, Failure, Found, HOME, Io, MadeFrom, NormalNetwork, Order,
    Outcome, Prepared, Problems, Programs, Readiness, Spec, Stage, System, Tried, proxy_variables,
};

/// How all labels of ours begin.
const OURS: &str = "swarm.";
const HOST: &str = "swarm.host";
const SANDBOX: &str = "swarm.sandbox";
const OWNER: &str = "swarm.owner";
const MACHINE: &str = "swarm.machine";
/// Whether a sandbox was made from an earlier setup than its machine's own.
const EARLIER_SETUP: &str = "swarm.earlier-setup";

/// The user that everything in a sandbox runs as, unless that is root.
const USER: u64 = 1000;
/// Agent daemons hold logins, and the host's own user 1000 could read those of a container with the
/// same number. People and services don't get this one. Docker with user namespaces only knows
/// numbers below 65536. The number belongs to the container, so older and newer workers can run both.
/// Daemons from before move when they start.
const DAEMON: u64 = 61000;
/// Node and what OpenCode uses of it expect that a user has a name.
const DAEMON_USERS: &str =
    "root:x:0:0:root:/root:/bin/sh\nagent:x:61000:61000::/home/agent:/bin/sh\n";
const HELPER: &str = "/.swarm/helper";
const MOST_PROCESSES: i64 = 2048;
const STOP_SECONDS: i32 = 5;
const ANSWER_TIMEOUT: Duration = Duration::from_secs(20);
/// Docker finishes what it was asked for, even if the request was dropped.
const LEFTOVER_TIMEOUT: Duration = Duration::from_secs(10);
const LEFTOVER_PAUSE: Duration = Duration::from_millis(100);
/// Usually a few milliseconds.
const MEASURE_TIMEOUT: Duration = Duration::from_secs(10);
const MEASURE_AT_ONCE: usize = 4;
/// Docker itself gives up on a kill after ten seconds, but not on every one.
const STOP_TIMEOUT: Duration = Duration::from_secs(30);
/// How long programs may stand still while something is copied before their owner hears of it.
const STILL_LIMIT: Duration = Duration::from_secs(30);
const CANNOT_STOP: &str = "Docker can't stop this sandbox. The worker keeps trying. If that \
     doesn't help, an administrator has to restart the host's computer.";
/// Without any progress.
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(120);

/// One for each container.
type Locks = sync::Mutex<HashMap<String, Arc<Mutex<()>>>>;

pub struct Docker {
    api: OnceCell<Api>,
    host: String,
    programs: Programs,
    /// One for each container whose user is just getting its name, held until Docker has saved that. Or
    /// whose programs stand still while Docker saves our helper in it.
    /// Docker can get stuck on a single container, and the others go on. A known limit: these are
    /// only in memory. If the worker itself ends in the middle of a save, only Docker finishing it
    /// before the next start keeps it from replacing a later change.
    naming: Locks,
    /// The containers that have this worker's helper, by Docker's own ID. Set once it is there.
    filled: sync::Mutex<HashMap<String, Arc<OnceCell<()>>>>,
    network: Arc<network::Network>,
    moves: Problems,
    devices: Arc<device::Devices>,
    hidden: Arc<root::Hidden>,
    /// Since when this worker sees that the programs of a container stand still.
    still: sync::Mutex<HashMap<String, Instant>>,
    still_limit: Duration,
    /// What Docker said last about its version and those of its parts.
    version: sync::Mutex<Option<Box<SystemVersion>>>,
    /// Called whenever there is a sandbox with the normal network.
    guard: Box<dyn Fn() + Send + Sync>,
    stop_timeout: Duration,
    check_timeout: Duration,
    setup_limits: setup::Limits,
    /// Done once this worker has looked for what an earlier one left.
    tidied: sync::Once,
}

impl Docker {
    /// Only ever touches containers it made for this host.
    pub fn new(host: &str, helpers: Vec<PathBuf>) -> Self {
        let programs = Programs(helpers);
        Self {
            api: OnceCell::new(),
            host: host.into(),
            network: network::Network::new(host, programs.clone(), network::CHECK_EVERY),
            devices: Arc::new(device::Devices::new(host, programs.clone())),
            hidden: Arc::default(),
            still: sync::Mutex::default(),
            still_limit: STILL_LIMIT,
            version: sync::Mutex::default(),
            programs,
            naming: sync::Mutex::default(),
            filled: sync::Mutex::default(),
            moves: Problems::default(),
            guard: Box::new(|| {}),
            stop_timeout: STOP_TIMEOUT,
            check_timeout: check::LONGEST,
            setup_limits: setup::Limits::default(),
            tidied: sync::Once::new(),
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

    /// For tests of a host that can't make network devices from its own file for them.
    pub fn making_devices_with(mut self, tun: &str) -> Self {
        let mut devices = device::Devices::new(&self.host, self.programs.clone());
        devices.tun = tun.into();
        self.devices = Arc::new(devices);
        self
    }

    /// For tests of a Docker that is stuck.
    pub fn stopping_within(mut self, time: Duration) -> Self {
        self.stop_timeout = time;
        self
    }

    /// For tests of a Docker that takes long to copy something.
    pub fn standing_still_within(mut self, time: Duration) -> Self {
        self.still_limit = time;
        self
    }

    /// For tests of programs that never end.
    pub fn checking_within(mut self, time: Duration) -> Self {
        self.check_timeout = time;
        self
    }

    /// For tests of scripts that never end, or that fill the disk.
    pub fn setting_up_within(mut self, limits: SetupLimits) -> Self {
        self.setup_limits = limits;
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
        let api = self.api().await?;
        let found = api.list_containers(Some(options)).await.map_err(explain)?;
        let named = found.iter().filter(|one| has_own_name(one));
        let named: HashSet<_> = named.filter_map(sandbox_id).collect();
        let mut all = Vec::new();
        for container in found {
            // Somebody can have started it by hand from an image that was made from a sandbox.
            let is_theirs = match sandbox_id(&container) {
                Some(id) if !has_own_name(&container) => {
                    let inherits = inherits(api, &container, SANDBOX).await.map_err(explain)?;
                    // Without the image, only the names are left to go by.
                    inherits.unwrap_or_else(|| named.contains(&id))
                }
                _ => false,
            };
            if !is_theirs {
                all.push(container);
            }
        }
        Ok(all)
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

    /// The containers of a sandbox, first the one that counts. The others are left from a move that
    /// was interrupted. Never one that something else made.
    async fn find_all(&self, id: &str) -> Result<Vec<ContainerSummary>, Failure> {
        let mut found = self.containers(Some(format!("{SANDBOX}={id}"))).await?;
        put_first_what_counts(&mut found);
        Ok(found)
    }

    /// Docker's own ID for a sandbox.
    async fn find(&self, id: &str) -> Result<Option<String>, Failure> {
        let found = self.find_all(id).await?;
        Ok(found.into_iter().next().and_then(|container| container.id))
    }

    /// Removes what an interrupted move left of a sandbox, and returns the container that counts.
    async fn only(&self, id: &str) -> Result<String, Failure> {
        let mut found = self.find_all(id).await?.into_iter();
        let counts = found.next();
        let counts = counts.with_context(|| format!("sandbox {id} doesn't exist"))?;
        for left in found {
            self.remove(&left.id.unwrap_or_default()).await?;
        }
        let container = counts.id.unwrap_or_default();
        let name = format!("swarm-{id}");
        let has = |one: &String| one.trim_start_matches('/') == name;
        if !counts.names.unwrap_or_default().iter().any(has) {
            // Only for people, because the labels are what counts.
            let options = RenameContainerOptions { name };
            let api = self.api().await?;
            if let Err(error) = api.rename_container(&container, options).await {
                tracing::warn!(container, %error, "can't rename a container");
            }
        }
        Ok(container)
    }

    async fn remove(&self, container: &str) -> Result<(), Failure> {
        let options = RemoveContainerOptions {
            force: true,
            // Only what ran a script has one.
            v: true,
            ..Default::default()
        };
        let api = self.api().await?;
        self.all_filled().remove(container);
        self.hidden.forget(container);
        self.devices.forget_pauses(container);
        device::remove(api, container).await;
        // Its programs may stand still for a moment, and Docker 28 can lose track of one that is killed
        // then.
        let _alone = timeout(ANSWER_TIMEOUT, self.naming_lock(container).lock_owned()).await;
        let give_up = Instant::now() + LEFTOVER_TIMEOUT;
        loop {
            let removed = api.remove_container(container, Some(options.clone()));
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

    /// Puts everything in a container that was made just now.
    async fn fill_new(&self, container: &str, sandbox: &Spec) -> Result<(), Failure> {
        self.fill(container, Some(user_of(sandbox))).await?;
        let _ = self.filled(container).set(());
        // Certainly new, because it only starts after this.
        let as_root = user_of(sandbox) == 0;
        self.name_user(container, New::Yes(as_root)).await?;
        // A script ran as root in there.
        if as_root || sandbox.made_from != MadeFrom::Image {
            root::repair(self.api().await?, container).await?;
        }
        self.set_network(container, sandbox.network).await
    }

    /// Returns whether it didn't run yet.
    async fn start_container(
        &self,
        container: &str,
        network: NetworkKind,
    ) -> Result<bool, Failure> {
        let api = self.api().await?;
        let found = api.inspect_container(container, None::<InspectContainerOptions>);
        let found = found.await.map_err(explain)?;
        if found.state.and_then(|state| state.running) == Some(true) {
            return Ok(false);
        }
        let config = found.config.unwrap_or_default();
        let mut _alone = None;
        if root::is_marked(config.labels.as_ref()) {
            root::check(api, container).await?;
            // Docker may still copy something into it from before it stopped, see `fill_running`. Until
            // it has started, nothing else begins to.
            let alone = timeout(ANSWER_TIMEOUT, self.naming_lock(container).lock_owned());
            let stuck = |_| Failure::Explained("Docker isn't answering.".into());
            _alone = Some(alone.await.map_err(stuck)?);
            // Root has a name already, and may have changed it since.
            root::repair(api, container).await?;
        } else {
            self.name_user(container, New::No).await?;
        }
        // Now, because nothing may replace its first program while that starts. Every time, so that
        // a broken file, such as after a power cut, doesn't stay.
        self.fill(container, None).await?;
        let _ = self.filled(container).set(());
        self.set_network(container, network).await?;
        self.devices.forget_pauses(container);
        let started = api.start_container(container, None).await;
        started.map(|_| true).map_err(explain)
    }

    async fn stop_container(&self, container: &str) -> Result<(), Failure> {
        let options = StopContainerOptions {
            t: Some(STOP_SECONDS),
            ..Default::default()
        };
        let stopped = self.api().await?.stop_container(container, Some(options));
        let stopped = timeout(self.stop_timeout, stopped).await;
        let stuck = |_| Failure::Explained(CANNOT_STOP.into());
        stopped.map_err(stuck)?.map_err(explain)?;
        Ok(())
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
        self.pull(image).await
    }

    /// Gets the newest one with this name.
    async fn pull(&self, image: &str) -> Result<(), Failure> {
        let api = self.api().await?;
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

    /// Returns Docker's own ID for it.
    async fn create_container(
        &self,
        sandbox: &str,
        body: &ContainerCreateBody,
    ) -> Result<String, Failure> {
        let options = CreateContainerOptions {
            name: Some(format!("swarm-{sandbox}")),
            ..Default::default()
        };
        let api = self.api().await?;
        let give_up = Instant::now() + LEFTOVER_TIMEOUT;
        loop {
            let created = api.create_container(Some(options.clone()), body.clone());
            match created.await {
                // An earlier try was canceled, and its container only appeared now.
                Err(error) if is_conflict(&error) && Instant::now() < give_up => {
                    let all = self.list().await?;
                    match all.iter().find(|found| found.id == sandbox) {
                        Some(found) if found.condition == Condition::Incomplete => {
                            self.delete(sandbox).await?;
                        }
                        // It has files in it.
                        Some(_) => return Err(explain(error)),
                        None => sleep(LEFTOVER_PAUSE).await,
                    }
                }
                created => return Ok(created.map_err(explain)?.id),
            }
        }
    }

    /// For people. What it said last also counts while it doesn't answer.
    async fn version(&self) -> Result<SystemVersion, Failure> {
        let said = self.version_now().await;
        said.or_else(|failure| self.last_version().as_deref().cloned().ok_or(failure))
    }

    /// For whatever would be dangerous with an older one, which someone may have put there since.
    async fn version_now(&self) -> Result<SystemVersion, Failure> {
        let version = self.api().await?.version().await.map_err(explain)?;
        *self.last_version() = Some(Box::new(version.clone()));
        Ok(version)
    }

    fn last_version(&self) -> sync::MutexGuard<'_, Option<Box<SystemVersion>>> {
        self.version.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Docker doesn't count volumes as part of a container, so they would get around
    /// the storage limit. Returns the settings of the image.
    async fn refuse_volumes(&self, image: &str) -> Result<ImageConfig, Failure> {
        let inspect = self.api().await?;
        let inspect = inspect.inspect_image(image, None::<InspectImageOptions>);
        let config = inspect.await.map_err(explain)?.config;
        let config = config.unwrap_or_default();
        if config.volumes.iter().all(|volumes| volumes.is_empty()) {
            return Ok(config);
        }
        Err(Failure::Explained(format!(
            "The image {image} keeps files in volumes, which can't be limited. Use another image."
        )))
    }

    /// Puts the helper in a container that runs, unless this worker already did. That container may
    /// be older than this worker, and its helper with it.
    async fn fill_running(&self, container: &str, as_root: bool) -> Result<(), Failure> {
        let filled = self.filled(container);
        if filled.initialized() {
            return Ok(());
        }
        if !as_root {
            let fill = async || {
                self.wait_for_first_program(container).await?;
                self.fill(container, None).await
            };
            return filled.get_or_try_init(fill).await.copied();
        }
        let api = self.api().await?.clone();
        self.wait_for_first_program(container).await?;
        let programs = self.programs.clone();
        let (alone, container) = (self.naming_lock(container), container.to_owned());
        // Goes on by itself if nobody waits any more. It also notes itself that it is done, so whoever comes
        // next doesn't have to do it again.
        let work = tokio::spawn(async move {
            let copy = async || {
                let archive = archive(&programs, processor(&api).await?, None)?;
                let _alone = alone.lock().await;
                root::check(&api, &container).await?;
                // Usually for a tenth of a second.
                let copy = upload(&api, &container, archive);
                root::copy_while_paused(&api, &container, copy).await
            };
            filled.get_or_try_init(copy).await.copied()
        });
        work.await.context("filling a container")?
    }

    /// Docker says that a container runs shortly before its first program does. That one is the
    /// helper, so the container would end if its file went away just then.
    async fn wait_for_first_program(&self, container: &str) -> Result<(), Failure> {
        let api = self.api().await?;
        let give_up = Instant::now() + LEFTOVER_TIMEOUT;
        while Instant::now() < give_up {
            let options = TopOptions {
                ps_args: "-eo pid,args".into(),
            };
            let list = api.top_processes(container, Some(options));
            // Docker asks the host's own `ps`, which may be missing.
            let Ok(Ok(listed)) = timeout(ANSWER_TIMEOUT, list).await else {
                break;
            };
            let mut words = listed.processes.iter().flatten().flatten();
            if words.any(|word| word.contains(HELPER)) {
                break;
            }
            sleep(LEFTOVER_PAUSE).await;
        }
        Ok(())
    }

    fn filled(&self, container: &str) -> Arc<OnceCell<()>> {
        self.all_filled()
            .entry(container.into())
            .or_default()
            .clone()
    }

    fn all_filled(&self) -> MutexGuard<'_, HashMap<String, Arc<OnceCell<()>>>> {
        self.filled.lock().unwrap_or_else(PoisonError::into_inner)
    }

    async fn fill(&self, container: &str, new_for: Option<u64>) -> Result<(), Failure> {
        let api = self.api().await?;
        let archive = archive(&self.programs, processor(api).await?, new_for)?;
        upload(api, container, archive).await.map_err(explain)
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

    /// Gives the user in a container a name, before that starts. A sandbox works without a name too, so most problems only go to the log. It must
    /// not start while Docker may still save the file, though, because that could then replace what
    /// someone changed in the sandbox since.
    async fn name_user(&self, container: &str, new: New) -> Result<(), Failure> {
        let api = self.api().await?.clone();
        let (lock, container) = (self.naming_lock(container), container.to_owned());
        let named = async {
            let alone = lock.lock_owned().await;
            // Goes on by itself if nobody waits any more, as Docker does. The next start waits for
            // the lock.
            let work = tokio::spawn(async move {
                if let Err(error) = name_user(&api, &container, new).await {
                    let error = format!("{error:#}");
                    tracing::warn!(container, error, "can't give the user in a sandbox a name");
                }
                drop(alone);
            });
            let _ = work.await;
        };
        let stuck = |_| Failure::Explained("Docker isn't answering.".into());
        timeout(ANSWER_TIMEOUT, named).await.map_err(stuck)
    }

    /// Removes what only sandboxes and scripts need, if there are none any more. Tries it again after the
    /// next one.
    async fn clean_up_if_empty(&self) {
        let (Ok(api), Ok(left)) = (self.api().await, self.containers(None).await) else {
            return;
        };
        let is_ours = |one: &ContainerSummary| network::is_check(one) || device::is_maker(one);
        if left.iter().all(is_ours) {
            self.network.remove(api).await;
            self.devices.clean_up(api).await;
        }
    }

    /// The containers with root whose programs stand still for longer than they should.
    fn stand_still(&self, containers: &[ContainerSummary]) -> HashSet<String> {
        let paused =
            |one: &&ContainerSummary| root::is_root(one) && one.state == Some(State::PAUSED);
        let paused = containers.iter().filter(paused);
        let mut paused: HashSet<_> = paused.filter_map(|one| one.id.clone()).collect();
        let mut still = self.still.lock().unwrap_or_else(PoisonError::into_inner);
        still.retain(|container, _| paused.contains(container));
        paused.retain(|container| {
            let since = still.entry(container.clone()).or_insert_with(Instant::now);
            // They also do for a moment while something is copied.
            !self.is_busy(container) || since.elapsed() >= self.still_limit
        });
        paused
    }

    /// Whether something of this worker holds that lock.
    fn is_busy(&self, container: &str) -> bool {
        let locks = self.naming.lock().unwrap_or_else(PoisonError::into_inner);
        let lock = locks.get(container);
        lock.is_some_and(|lock| lock.try_lock().is_err())
    }

    fn naming_lock(&self, container: &str) -> Arc<Mutex<()>> {
        lock_of(&self.naming, container)
    }
}

fn lock_of(all: &Locks, container: &str) -> Arc<Mutex<()>> {
    let mut locks = all.lock().unwrap_or_else(PoisonError::into_inner);
    // Whoever holds one or waits for it has it too.
    locks.retain(|_, lock| Arc::strong_count(lock) > 1);
    locks.entry(container.into()).or_default().clone()
}

#[async_trait]
impl Backend for Docker {
    fn about(&self) -> About {
        About {
            label: "Docker",
            systems: &["linux"],
            containers: true,
            agents: Some(System::Linux),
            least_memory_mb: 64,
            networks: &[NetworkKind::Proxy, NetworkKind::Normal],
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
        let version = self.version().await;
        Readiness {
            problem: containers.as_ref().err().map(Failure::describe),
            normal_network,
            device_problem: self.devices.problem(),
            root_problem: match &version {
                Ok(version) => root::problem(version),
                // Until it does, nobody can know whether that's safe.
                Err(_) => Some("Docker on this host hasn't said yet which version it is.".into()),
            },
            root_warning: version.as_ref().ok().and_then(root::warning),
            ..Default::default()
        }
    }

    fn refuses_normal_network(&self) -> Option<String> {
        self.network.refusal()
    }

    async fn list(&self) -> Result<Vec<Found>, Failure> {
        let mut containers = self.containers(None).await?;
        put_first_what_counts(&mut containers);
        let names_user =
            |container: &ContainerSummary| label(container, root::NAMES_USER).is_some();
        let no_root = match containers.iter().any(names_user) {
            true => self.version().await.ok(),
            false => None,
        };
        // Once Docker is new enough, it would be root after a reset.
        let no_root = no_root.as_ref().and_then(root::problem_with_user);
        let still = self.stand_still(&containers);
        // As the worker heard it at its last look.
        let docker = self.last_version().clone();
        let mut known = HashSet::new();
        let describe = |container: ContainerSummary| {
            let id = sandbox_id(&container)?;
            let no_root = no_root.clone().filter(|_| names_user(&container));
            let (network, root) = (network_of(&container), root::is_root(&container));
            let runs = matches!(container.state, Some(State::RUNNING | State::PAUSED));
            let docker = docker.as_ref().filter(|_| runs);
            let too_old = docker.is_some_and(|docker| root::is_refused(docker, &container));
            let stands_still = container.id.is_some_and(|own| still.contains(&own));
            let mut labels = container.labels?;
            let earlier_setup = labels.get(EARLIER_SETUP).is_some_and(|value| value == "1");
            if !known.insert(id.clone()) {
                return None;
            }
            Some(Found {
                id,
                owner: labels.remove(OWNER)?,
                machine: labels.remove(MACHINE)?,
                condition: match container.state? {
                    State::CREATED => Condition::Incomplete,
                    State::RUNNING | State::PAUSED | State::RESTARTING => Condition::Running,
                    _ => Condition::Stopped,
                },
                network,
                root,
                no_root,
                earlier_setup,
                // Its files are the host's, so they don't have to be saved.
                problem: match (too_old, stands_still) {
                    (true, _) => Some(root::TOO_OLD),
                    (false, true) => Some(root::STANDS_STILL),
                    (false, false) => None,
                },
            })
        };
        Ok(containers.into_iter().filter_map(describe).collect())
    }

    async fn create(&self, sandbox: &Spec) -> Result<(), Failure> {
        let mut sandbox = sandbox.clone();
        // Nobody else has what a script left, which goes by its ID.
        if !sandbox.image.starts_with("sha256:") {
            sandbox.image = with_tag(&sandbox.image);
            self.pull_if_missing(&sandbox.image).await?;
        }
        let image = self.refuse_volumes(&sandbox.image).await?;
        let names_user = image.user.as_ref().is_some_and(|user| !user.is_empty());
        let api = self.api().await?;
        // A sandbox without root is better than none.
        let mut held_back = false;
        if sandbox.root {
            let docker = self.version_now().await?;
            held_back = names_user && root::problem_with_user(&docker).is_some();
            // The server knows it a moment later, and then says why there is no root.
            let has_holes = !sandbox.root_anyway && root::warning(&docker).is_some();
            sandbox.root = !held_back && !has_holes && root::problem(&docker).is_none();
            // That doesn't count for such an image, see `problem_with_user`.
            sandbox.root_anyway &= !names_user;
        }
        let mut body = body(&self.host, &sandbox);
        if held_back {
            let labels = body.labels.get_or_insert_default();
            labels.insert(root::NAMES_USER.into(), "1".into());
        }
        clear_labels(&mut body, &image);
        let as_root = user_of(&sandbox) == 0;
        if as_root && !names_user {
            // Root is what's left. Docker looks up any that is named, in files that root can change,
            // for each program that starts in there.
            body.user = None;
        }
        let mut container = self.create_container(&sandbox.id, &body).await?;
        if as_root {
            // Only Docker knows its own list, and only says it for a container.
            let found = api.inspect_container(&container, None::<InspectContainerOptions>);
            let settings = found.await.map_err(explain)?.host_config;
            let usual = settings.and_then(|settings| settings.masked_paths);
            if let Some(paths) = root::hidden_paths(usual) {
                self.remove(&container).await?;
                body.host_config.get_or_insert_default().masked_paths = Some(paths);
                container = self.create_container(&sandbox.id, &body).await?;
            }
        }
        self.fill_new(&container, &sandbox).await?;
        api.start_container(&container, None)
            .await
            .map_err(explain)?;
        Ok(())
    }

    async fn start(&self, id: &str, network: NetworkKind) -> Result<(), Failure> {
        let container = self.only(id).await?;
        if !self.start_container(&container, network).await? {
            return Ok(());
        }
        let moved = self.move_daemon(id, &container).await;
        self.moves.note(format!("moving agent daemon {id}"), &moved);
        if moved.is_err() {
            // It goes on where it was, and tries again at its next start.
            let container = self.only(id).await?;
            self.start_container(&container, network).await?;
        }
        Ok(())
    }

    async fn resize(&self, id: &str, cpu_millis: u32, memory_mb: u32) -> Result<(), Failure> {
        let container = self.existing(id).await?;
        let api = self.api().await?;
        let found = api
            .inspect_container(&container, None::<InspectContainerOptions>)
            .await;
        let found = found.map_err(explain)?;
        let runs = found.state.and_then(|state| state.running) == Some(true);
        let limits = found.host_config.unwrap_or_default();
        let has = limits.memory.unwrap_or_default();
        let mut memory = memory_bytes(memory_mb);
        if runs {
            memory = memory.max(has);
        }
        let processors = nano_cpus(cpu_millis);
        if memory == has && limits.nano_cpus == Some(processors) {
            return Ok(());
        }
        let change = ContainerUpdateBody {
            nano_cpus: Some(processors),
            memory: Some(memory),
            // As in `create`.
            memory_swap: Some(memory),
            ..Default::default()
        };
        let changed = api.update_container(&container, change).await;
        changed.map_err(explain)
    }

    async fn stop(&self, id: &str) -> Result<(), Failure> {
        let container = self.existing(id).await?;
        let api = self.api().await?;
        // Its programs have a few seconds left, but not to connect to anything.
        let closed = network::disconnect(api, &container, false);
        let closed = timeout(self.stop_timeout, closed).await;
        // Also tried if that didn't work. Docker can get stuck on a single container.
        self.stop_container(&container).await?;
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
        let found = self.find_all(id).await?;
        if found.is_empty() {
            return Ok(());
        }
        // The one that counts goes last, so that no other one takes its place.
        for container in found.into_iter().rev() {
            self.remove(&container.id.unwrap_or_default()).await?;
        }
        self.clean_up_if_empty().await;
        Ok(())
    }

    async fn connect(&self, id: &str) -> Result<Box<dyn Io>, Failure> {
        let found = self.find_all(id).await?.into_iter().next();
        let found = found.with_context(|| format!("sandbox {id} doesn't exist"))?;
        let normal = network_of(&found) == NetworkKind::Normal;
        let as_root = root::is_root(&found);
        let container = found.id.unwrap_or_default();
        if normal {
            (self.guard)();
        }
        self.fill_running(&container, as_root).await?;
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
            cmd: Some(command),
            env: Some(variables.collect()),
            ..Default::default()
        };
        attach(self.api().await?, &container, inside_of(as_root), serve).await
    }

    async fn connections(&self, id: &str) -> Result<Option<mpsc::Receiver<Stream>>, Failure> {
        let found = self.find_all(id).await?.into_iter().next();
        let found = found.with_context(|| format!("sandbox {id} doesn't exist"))?;
        let as_root = root::is_root(&found);
        let container = found.id.unwrap_or_default();
        // Not while its programs stand still for that.
        self.fill_running(&container, as_root).await?;
        let connections =
            self.devices
                .connections(self.api().await?, container, inside_of(as_root));
        Ok(Some(connections.await))
    }

    async fn try_program(&self, program: &[u8]) -> Result<Tried, Failure> {
        self.check(program).await
    }

    async fn set_up(
        &self,
        order: &Order,
        network: &Arc<crate::network::Network>,
        tell: &(dyn Fn(Stage) + Send + Sync),
    ) -> Result<Outcome, Failure> {
        self.run_setup(order, network, tell).await
    }

    async fn results(&self) -> Result<Vec<Prepared>, Failure> {
        self.list_results().await
    }

    async fn remove_result(&self, result: &Prepared) -> Result<(), Failure> {
        self.remove_image(result).await
    }

    async fn activity(&self) -> Result<HashMap<String, Option<Activity>>, Failure> {
        let mut containers = self.containers(None).await?;
        put_first_what_counts(&mut containers);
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
        // The last one stays.
        Ok(all?.into_iter().flatten().rev().collect())
    }

    async fn disk_use(&self) -> Result<HashMap<String, u64>, Failure> {
        let containers = self.sized_containers(None, true).await?;
        let api = self.api().await?;
        let size = async |container: ContainerSummary| {
            let mut bytes = container.size_rw.unwrap_or_default().unsigned_abs();
            let sandbox = sandbox_id(&container)?;
            if root::is_root(&container) {
                let runs = container.state == Some(State::RUNNING);
                let id = container.id.unwrap_or_default();
                bytes = bytes.saturating_add(self.hidden.bytes(api, &id, runs).await);
            }
            Some((sandbox, bytes))
        };
        let sizes = stream::iter(containers.into_iter().map(size));
        let mut sizes = std::pin::pin!(sizes.buffer_unordered(MEASURE_AT_ONCE));
        let mut all = HashMap::new();
        while let Some(size) = sizes.next().await {
            if let Some((sandbox, bytes)) = size {
                let all: &mut u64 = all.entry(sandbox).or_default();
                *all = all.saturating_add(bytes);
            }
        }
        Ok(all)
    }
}

/// The user that everything in it runs as.
fn user_of(sandbox: &Spec) -> u64 {
    match sandbox {
        Spec { daemon: true, .. } => DAEMON,
        Spec { root: true, .. } => 0,
        _ => USER,
    }
}

/// Whether nothing ever ran in a container, and then whether everything will run as root.
#[derive(Clone, Copy)]
enum New {
    No,
    Yes(bool),
}

/// Everything about a new container but its name.
fn body(host: &str, sandbox: &Spec) -> ContainerCreateBody {
    let user = user_of(sandbox);
    // Those for the proxy come with each connection too. This is for whoever runs something
    // by hand, such as signing in to Claude Code.
    let mut environment = vec![format!("{}={}", HOME.0, HOME.1)];
    if sandbox.network == NetworkKind::Proxy {
        let variables = proxy_variables().into_iter();
        environment.extend(variables.map(|(name, value)| format!("{name}={value}")));
    }
    let labels = [
        (HOST, host),
        (SANDBOX, &sandbox.id),
        (OWNER, &sandbox.owner),
        (MACHINE, &sandbox.machine),
        // All of these always, or those of the image would count.
        (root::ROOT, if user == 0 { "1" } else { "0" }),
        (root::ANYWAY, if sandbox.root_anyway { "1" } else { "0" }),
        (
            EARLIER_SETUP,
            match sandbox.made_from {
                MadeFrom::EarlierSetup => "1",
                MadeFrom::Image | MadeFrom::Setup => "0",
            },
        ),
    ];
    let mut limits = confined(sandbox.cpu_millis, sandbox.memory_mb);
    if user == 0 {
        limits.cap_add = Some(root::RIGHTS.map(String::from).into());
    }
    ContainerCreateBody {
        image: Some(sandbox.image.clone()),
        hostname: Some("sandbox".into()),
        user: Some(format!("{user}:{user}")),
        // Root could make that one a link, and older versions of runc follow it on the host.
        working_dir: Some(if user == 0 { "/" } else { "/workspace" }.into()),
        env: Some(environment),
        entrypoint: Some(vec![HELPER.into()]),
        cmd: Some(vec!["init".into()]),
        stop_signal: Some("SIGTERM".into()),
        labels: Some(
            labels
                .map(|(key, value): (&str, &str)| (key.into(), value.into()))
                .into(),
        ),
        host_config: Some(limits),
        ..Default::default()
    }
}

/// The helper for a container, and for a new one also the folders of its user.
fn archive(
    programs: &Programs,
    processor: &'static str,
    new_for: Option<u64>,
) -> Result<Vec<u8>, Failure> {
    let [helper, search] = programs.read(System::Linux, processor)?;

    let mut archive = tar::Builder::new(Vec::new());
    add(&mut archive, ".swarm/", 0, None)?;
    add(&mut archive, &HELPER[1..], 0, Some(&helper))?;
    add(&mut archive, ".swarm/rg", 0, Some(&search))?;
    let settings = Some(GIT_SETTINGS.as_bytes());
    add(&mut archive, ".swarm/gitconfig", 0, settings)?;
    add(&mut archive, ".swarm/bin/", 0, None)?;
    if let Some(user) = new_for {
        add(&mut archive, "workspace/", user, None)?;
        add(&mut archive, "home/agent/", user, None)?;
    }
    if new_for == Some(DAEMON) {
        add(&mut archive, "etc/passwd", 0, Some(DAEMON_USERS.as_bytes()))?;
    }
    let mut link = tar::Header::new_gnu();
    link.set_entry_type(tar::EntryType::Symlink);
    link.set_size(0);
    archive.append_link(&mut link, ".swarm/bin/gh", HELPER)?;
    Ok(archive.into_inner()?)
}

/// Only `fill_running` may do this while the container runs.
async fn upload(api: &Api, container: &str, archive: Vec<u8>) -> Result<(), Error> {
    let into = UploadToContainerOptions {
        path: "/".into(),
        ..Default::default()
    };
    let archive = body_full(archive.into());
    api.upload_to_container(container, Some(into), archive)
        .await
}

/// Usually there is only one container of each sandbox. Only a move makes another, which counts once
/// it was started, because it has all files by then.
fn put_first_what_counts(containers: &mut [ContainerSummary]) {
    containers.sort_by_key(|container| {
        let never_ran = container.state == Some(State::CREATED);
        (never_ran, Reverse(container.created))
    });
}

fn inside_of(as_root: bool) -> Inside {
    match as_root {
        true => Inside::Root,
        false => Inside::User,
    }
}

/// Runs our helper in a container, and connects to its input and output.
async fn attach(
    api: &Api,
    container: &str,
    inside: Inside,
    run: CreateExecOptions<String>,
) -> Result<Box<dyn Io>, Failure> {
    match inside {
        Inside::Root => root::check(api, container).await?,
        Inside::User => {}
        // It also works with an older Docker, because nothing of the image or the script runs yet. See
        // `docs/adr/0072`.
        Inside::Script => {}
    }
    let run = CreateExecOptions {
        attach_stdin: Some(true),
        attach_stdout: Some(true),
        attach_stderr: Some(true),
        ..run
    };
    let run = api.create_exec(container, run).await.map_err(explain)?;
    let started = api.start_exec(&run.id, None).await.map_err(explain)?;
    let StartExecResults::Attached { output, input } = started else {
        return Err(anyhow!("Docker didn't connect to the helper").into());
    };
    let container = container.to_owned();
    let output = output.filter_map(move |output| {
        let bytes = match output {
            Ok(LogOutput::StdOut { message }) => Some(Ok(message)),
            Ok(other) => {
                tracing::debug!(container, message = %other, "from the helper");
                None
            }
            Err(error) => Some(Err(io::Error::other(error))),
        };
        std::future::ready(bytes)
    });
    Ok(Box::new(tokio::io::join(StreamReader::new(output), input)))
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

/// No rights that others on the host or on its networks could notice, not even for root. Agent
/// daemons, checks and what makes network devices use this too, so sandboxes with root get theirs
/// in [`body`].
fn confined(cpu_millis: u32, memory_mb: u32) -> HostConfig {
    let memory = memory_bytes(memory_mb);
    HostConfig {
        network_mode: Some(network::EMPTY.into()),
        cap_drop: Some(vec!["ALL".into()]),
        security_opt: Some(vec!["no-new-privileges".into()]),
        nano_cpus: Some(nano_cpus(cpu_millis)),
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

async fn name_user(api: &Api, container: &str, new: New) -> anyhow::Result<()> {
    let (new, as_root) = match new {
        New::No => (false, false),
        New::Yes(as_root) => (true, as_root),
    };
    let files = if as_root {
        names::ROOT_FILES
    } else {
        names::FILES
    };
    if !new && link_target(api, container, "/etc").await?.is_some() {
        bail!("/etc is a link");
    }
    let mut archive = tar::Builder::new(Vec::new());
    let mut changed = false;
    for (path, complete) in files {
        // Docker looks for all of these in the container's own files.
        let target = link_target(api, container, path).await?;
        if target.is_some() && !new {
            bail!("{path} is a link, which someone in the sandbox may have made");
        }
        let found = read_small(api, container, target.as_deref().unwrap_or(path)).await;
        let found = found.with_context(|| format!("can't read {path}"))?;
        // With the same owner and rights, so that nobody can read or change more than before.
        let (mut header, contents) = found.unwrap_or_else(|| {
            let mut header = tar::Header::new_gnu();
            header.set_mode(0o644);
            header.set_uid(0);
            header.set_gid(0);
            (header, Vec::new())
        });
        // Never a link with root in there, see `root`.
        let same = || (target.is_some() && as_root).then(|| contents.clone());
        if let Some(contents) = complete(&contents).or_else(same) {
            header.set_size(contents.len() as u64);
            archive.append_data(&mut header, &path[1..], contents.as_slice())?;
            changed = true;
        }
    }
    if changed {
        let into = UploadToContainerOptions {
            path: "/".into(),
            ..Default::default()
        };
        // Replaces a link instead of following it.
        let archive = body_full(archive.into_inner()?.into());
        // Without a time limit, because Docker could still save it after that.
        let api = api.clone().with_timeout(Duration::MAX);
        let saved = api.upload_to_container(container, Some(into), archive);
        saved.await?;
    }
    Ok(())
}

/// Where a link in a container leads, as a path in there. Nothing if it isn't a link.
async fn link_target(api: &Api, container: &str, path: &str) -> Result<Option<String>, Error> {
    let found = stat(api, container, path).await?;
    let target = found.map(|found| found.link_target);
    Ok(target.filter(|target| !target.is_empty()))
}

/// What Docker knows about a file in a container, without opening it. Nothing if it is missing.
async fn stat(api: &Api, container: &str, path: &str) -> Result<Option<PathStatResponse>, Error> {
    let options = ContainerArchiveInfoOptions { path: path.into() };
    let found = api.get_container_archive_info(container, Some(options));
    match found.await {
        Ok(found) => Ok(Some(found)),
        Err(error) if is_missing(&error) => Ok(None),
        Err(error) => Err(error),
    }
}

/// Reads a file in a container, without trusting it to be one. Nothing if it is missing.
async fn read_small(
    api: &Api,
    container: &str,
    path: &str,
) -> anyhow::Result<Option<(tar::Header, Vec<u8>)>> {
    // What an archive adds.
    const MORE: usize = 8 * 1024;
    let options = DownloadFromContainerOptions { path: path.into() };
    let mut download = Box::pin(api.download_from_container(container, Some(options)));
    let mut archive = Vec::new();
    loop {
        match download.try_next().await {
            Ok(Some(part)) => archive.extend(part),
            Ok(None) => break,
            Err(error) if is_missing(&error) => return Ok(None),
            Err(error) => return Err(error.into()),
        }
        if archive.len() > names::LARGEST + MORE {
            bail!("it is too large");
        }
    }
    let mut archive = tar::Archive::new(archive.as_slice());
    let mut file = archive.entries()?.next().context("it is gone")??;
    if file.header().entry_type() != tar::EntryType::Regular {
        bail!("it isn't a file");
    }
    let mut contents = Vec::new();
    file.read_to_end(&mut contents)?;
    Ok(Some((file.header().clone(), contents)))
}

fn is_missing(error: &Error) -> bool {
    matches!(
        error,
        Error::DockerResponseServerError {
            status_code: 404,
            ..
        }
    )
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
    label(container, SANDBOX).cloned()
}

/// What a container has as a label of ours. An empty one is none, see [`clear_labels`].
fn label<'a>(container: &'a ContainerSummary, name: &str) -> Option<&'a String> {
    let label = container.labels.as_ref()?.get(name);
    label.filter(|label| !label.is_empty())
}

/// Docker gives a container the labels of its image, and somebody may have made that from a sandbox. Then
/// ours would say something wrong about this container. Docker can't take them away, so they get empty,
/// apart from those that the container has itself.
fn clear_labels(body: &mut ContainerCreateBody, image: &ImageConfig) {
    let own = body.labels.get_or_insert_default();
    for (name, label) in image.labels.iter().flatten() {
        if name.starts_with(OURS) && !label.is_empty() {
            own.entry(name.clone()).or_default();
        }
    }
}

/// Whether a container only has a label of ours because its image has the same. We clear those, but
/// people also start containers by hand. Unknown if the image is gone.
async fn inherits(
    api: &Api,
    container: &ContainerSummary,
    name: &str,
) -> Result<Option<bool>, Error> {
    let image = container.image_id.as_deref().unwrap_or_default();
    let image = match api.inspect_image(image, None::<InspectImageOptions>).await {
        Ok(image) => image,
        Err(error) if is_missing(&error) => return Ok(None),
        Err(error) => return Err(error),
    };
    let labels = image.config.and_then(|config| config.labels);
    let inherited = labels.as_ref().and_then(|labels| labels.get(name));
    Ok(Some(inherited == label(container, name)))
}

/// Whether a container has the name that we give the one of its sandbox. A move uses another one until
/// it is done.
fn has_own_name(container: &ContainerSummary) -> bool {
    let own = sandbox_id(container).map(|id| format!("/swarm-{id}"));
    own.is_some_and(|own| container.names.iter().flatten().any(|name| *name == own))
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

fn memory_bytes(megabytes: u32) -> i64 {
    i64::from(megabytes) * 1024 * 1024
}

fn nano_cpus(millis: u32) -> i64 {
    i64::from(millis) * 1_000_000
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
    use super::{Docker, with_tag};

    #[test]
    fn only_keeps_the_locks_that_are_in_use() {
        let docker = Docker::new("test", Vec::new());
        let first = docker.naming_lock("first");
        let held = first.clone().try_lock_owned().unwrap();
        drop(first);
        drop(docker.naming_lock("second"));
        assert!(docker.naming_lock("first").try_lock().is_err());
        assert_eq!(docker.naming.lock().unwrap().len(), 1);
        drop(held);
        assert!(docker.naming_lock("third").try_lock().is_ok());
        assert_eq!(docker.naming.lock().unwrap().len(), 1);
    }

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
