//! Runs an administrator's script once in an image, and keeps the result as an image for sandboxes. The
//! script runs in a container with the rights of a sandbox with root and nothing from the host, see
//! ADR 0072. What the swarm needs for that is in a volume, which Docker leaves out of the result.

use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::Context;
use bollard::{
    Docker as Api, body_full,
    errors::Error,
    models::{
        ContainerConfig, ContainerCreateBody, ContainerSummary, HealthConfig, ImageConfig, Mount,
        MountType, MountVolumeOptions,
    },
    query_parameters::{
        CommitContainerOptions, CreateContainerOptions, InspectContainerOptions,
        InspectImageOptions, ListContainersOptions, ListImagesOptions, RemoveContainerOptions,
        RemoveImageOptions, StopContainerOptions, TagImageOptions, UploadToContainerOptions,
    },
};
use futures_util::TryFutureExt;
use swarm_protocol::{
    NO_PROXY, SANDBOX_CONNECTIONS, SANDBOX_REQUESTS,
    streams::{self, End, Opener},
    v1::{HelperReply, HelperRequest, NetworkKind, Run, helper_reply::Body, helper_request},
};
use tokio::{
    sync::Semaphore,
    task::JoinSet,
    time::{Instant, sleep, timeout},
};

use super::{
    ANSWER_TIMEOUT, Docker, HELPER, HOST, SANDBOX, add, attach, clear_labels, confined,
    device::Inside, explain, is_missing, label, root, with_tag,
};
use crate::{
    backend::{Failure, Order, Outcome, Prepared, Stage, clean_problem, proxy_variables},
    links,
    network::{Allowed, Network},
};

/// On the containers where a script runs, with a value that only one of them has. Their images inherit
/// it, so those get an empty one.
pub const SETTING_UP: &str = "swarm.setting-up";
/// On a result, which setup it is from.
pub const SETUP: &str = "swarm.setup";
const ASKED: &str = "swarm.setup.asked";
const SECONDS: &str = "swarm.setup.seconds";
const MISSING: &str = "swarm.setup.missing";
/// What it added to the image.
const ADDED: &str = "swarm.setup.added";
/// When it was made, in seconds since 1970.
const MADE: &str = "swarm.setup.made";
/// How a tag begins until all of an image is there. Those of results begin with a checksum.
const UNFINISHED: &str = "unfinished-";

/// In the volume, like our helper.
const SCRIPT: &str = "/.swarm/setup";
/// Without what our helper adds for commands in sandboxes, so that the script finds what the image has and
/// changes the image's own settings. A script without a `#!` line runs with `sh`.
const RUN: &str = "unset GIT_CONFIG_SYSTEM GIT_CONFIG_COUNT GIT_CONFIG_KEY_0 GIT_CONFIG_VALUE_0
exec /.swarm/setup";
/// What Docker gives containers whose image says nothing about it.
const USUAL_PATH: &str = "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";
/// Docker needs a moment to notice that a container has ended.
const NOTICE_WITHIN: Duration = Duration::from_secs(5);
/// What sessions need. The places are those of Debian, Fedora, openSUSE and Alpine.
const LOOK: &str = "command -v git >/dev/null 2>&1 || echo git
for file in /etc/ssl/certs/ca-certificates.crt /etc/pki/tls/certs/ca-bundle.crt \\
    /etc/ssl/ca-bundle.pem /etc/ssl/cert.pem; do [ -s \"$file\" ] && exit; done
echo ca-certificates";
const LONGEST_OUTPUT: usize = 16 * 1024;
const LOOK_AT_SPACE_EVERY: Duration = Duration::from_secs(10);
/// Docker copies everything that the script added.
const SAVE_TIMEOUT: Duration = Duration::from_secs(20 * 60);
const HELPER_TIMEOUT: Duration = Duration::from_secs(60);

const ENDED: &str = "The container of the script ended before the script did.";
const NO_SPACE: &str = "This host has less than 3 GB of free disk space left, so the script was \
     stopped. Make room there and run it again.";

/// What a script may use, on top of the processors and the memory that it gets.
#[derive(Clone, Copy)]
pub struct Limits {
    pub time: Duration,
    pub disk_bytes: u64,
    /// What has to stay free on the host.
    pub free_bytes: u64,
}

impl Limits {
    fn too_large(&self) -> Broken {
        let most = self.disk_bytes >> 30;
        Broken(format!(
            "The script needed more than {most} GB of disk space, so it was stopped."
        ))
    }

    /// Docker copies everything that a script added.
    fn can_save(&self, added: u64, free: Option<u64>) -> Result<(), Broken> {
        if added > self.disk_bytes {
            return Err(self.too_large());
        }
        let needed = added.saturating_add(self.free_bytes);
        if free.is_some_and(|free| free < needed) {
            let needed = needed.div_ceil(1 << 30);
            return Err(Broken(format!(
                "The script is done, but saving the result needs {needed} GB of free disk space on this \
                 host. Make room there and run it again."
            )));
        }
        Ok(())
    }
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            time: Duration::from_secs(30 * 60),
            disk_bytes: 10 << 30,
            free_bytes: 3 << 30,
        }
    }
}

/// The end of what something said.
#[derive(Default)]
struct Tail(Vec<u8>);

impl Tail {
    fn add(&mut self, bytes: &[u8]) {
        self.0.extend(bytes);
        let more = self.0.len().saturating_sub(LONGEST_OUTPUT);
        self.0.drain(..more);
    }

    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0).into_owned()
    }
}

/// A script that didn't work, which is no fault of this host.
#[derive(Debug)]
struct Broken(String);

/// Why a command has no exit code.
enum Stopped {
    /// It couldn't start.
    Problem(String),
    /// Whoever ran it is gone.
    Lost,
}

impl Docker {
    pub(super) async fn run_setup(
        &self,
        order: &Order,
        network: &Arc<Network>,
        tell: &(dyn Fn(Stage) + Send + Sync),
    ) -> Result<Outcome, Failure> {
        let since = Instant::now();
        let image = with_tag(&order.image);
        let api = self.api().await?;
        let (id, config) = self.image_for(&image, order.newest, tell).await?;
        if order.script.is_empty() && order.known.as_deref() == Some(id.as_str()) {
            return Ok(Outcome::Same);
        }
        self.refuse_volumes(&id).await?;

        let running = self.network.keep(api, SETTING_UP);
        let mut body = self.setup_body(&id, order, &running.label).await?;
        clear_labels(&mut body, &config);
        // Docker finishes this even if nobody waits any more, and then it has to go too.
        let made = tokio::spawn({
            let (network, api) = (self.network.clone(), api.clone());
            async move {
                let made = make(&api, body).await;
                network.clean_up(&api);
                made
            }
        });
        let container = made.await?.map_err(explain)?;
        let done = self.run_in(&container, order, &config, network, tell).await;
        let done = match done {
            Ok(Ok(missing)) if order.script.is_empty() => {
                let made = Prepared {
                    size_bytes: self.size_of(&id).await?,
                    id,
                    added_bytes: 0,
                    ..self.made(order, since, missing)
                };
                Ok(Outcome::Ready(made))
            }
            Ok(Ok(missing)) => {
                tell(Stage::Saving);
                let made = self.made(order, since, missing);
                let saved = self
                    .save(&container, &running.label, order, &config, made)
                    .await;
                saved.map(Outcome::Ready)
            }
            Ok(Err((Broken(problem), output))) => Ok(Outcome::Failed { problem, output }),
            Err(failure) => Err(failure),
        };
        // The same as when this is dropped, but nothing else starts before it is gone.
        if let Err(failure) = self.remove(&container).await {
            tracing::warn!(container, ?failure, "can't remove what ran a script yet");
        }
        drop(running);
        self.clean_up_if_empty().await;
        done
    }

    /// Gets the image if it is missing, or if this should be the newest one. Returns its ID and settings.
    async fn image_for(
        &self,
        image: &str,
        newest: bool,
        tell: &(dyn Fn(Stage) + Send + Sync),
    ) -> Result<(String, ImageConfig), Failure> {
        let api = self.api().await?;
        let find = async || match api.inspect_image(image, None::<InspectImageOptions>).await {
            Ok(found) => Ok(Some(found)),
            Err(error) if is_missing(&error) => Ok(None),
            Err(error) => Err(explain(error)),
        };
        let mut found = find().await?;
        if found.is_none() || newest {
            tell(Stage::Downloading);
            match self.pull(image).await {
                Ok(()) => found = find().await?,
                // It may only be on this host, or there is no internet right now.
                Err(failure) if found.is_some() => {
                    tracing::warn!(
                        image,
                        ?failure,
                        "can't get a newer image, using the one here"
                    );
                }
                Err(failure) => return Err(failure),
            }
        }
        let found = found.context("the image is gone")?;
        let id = found.id.context("an image without an ID")?;
        Ok((id, found.config.unwrap_or_default()))
    }

    /// Its first program only waits. It belongs to the image's own user, because Docker would keep any
    /// other for the result.
    async fn setup_body(
        &self,
        image: &str,
        order: &Order,
        label: &str,
    ) -> Result<ContainerCreateBody, Failure> {
        let info = self.api().await?.info().await.map_err(explain)?;
        let most = |has: Option<i64>, each: i64| {
            let has = has
                .filter(|has| *has > 0)
                .map(|has| has.saturating_mul(each));
            has.and_then(|has| u32::try_from(has).ok())
                .unwrap_or(u32::MAX)
        };
        let cpu_millis = order.cpu_millis.min(most(info.ncpu, 1000));
        let memory = info.mem_total.map(|bytes| bytes >> 20);
        let mut limits = confined(cpu_millis, order.memory_mb.min(most(memory, 1)));
        limits.cap_add = Some(root::RIGHTS.map(String::from).into());
        limits.mounts = Some(vec![Mount {
            target: Some("/.swarm".into()),
            typ: Some(MountType::VOLUME),
            volume_options: Some(MountVolumeOptions {
                // What the image has there is nothing of ours.
                no_copy: Some(true),
                ..Default::default()
            }),
            ..Default::default()
        }]);
        let labels = [
            (HOST, self.host.as_str()),
            (SETTING_UP, label),
            (root::ROOT, "1"),
        ];
        Ok(ContainerCreateBody {
            image: Some(image.into()),
            hostname: Some("sandbox".into()),
            // The image's own folder could be a link, and older versions of runc follow it on the host.
            working_dir: Some("/".into()),
            // Docker would start that of the image again and again, also next to a script that is root.
            healthcheck: Some(HealthConfig {
                test: Some(vec!["NONE".into()]),
                ..Default::default()
            }),
            entrypoint: Some([HELPER, "init"].map(String::from).into()),
            cmd: Some(Vec::new()),
            labels: Some(labels.map(|(key, value)| (key.into(), value.into())).into()),
            host_config: Some(limits),
            ..Default::default()
        })
    }

    /// Returns what the image lacks once the script is done.
    async fn run_in(
        &self,
        container: &str,
        order: &Order,
        image: &ImageConfig,
        network: &Arc<Network>,
        tell: &(dyn Fn(Stage) + Send + Sync),
    ) -> Result<Result<Vec<String>, (Broken, String)>, Failure> {
        let api = self.api().await?;
        self.fill(container, None).await?;
        if !order.script.is_empty() {
            let mut files = tar::Builder::new(Vec::new());
            add(&mut files, &SCRIPT[1..], 0, Some(order.script.as_bytes()))?;
            let into = UploadToContainerOptions {
                path: "/".into(),
                ..Default::default()
            };
            let files = body_full(files.into_inner()?.into());
            let uploaded = api.upload_to_container(container, Some(into), files);
            uploaded.await.map_err(explain)?;
        }
        root::repair(api, container).await?;
        // Nothing connects only to look what is in an image.
        let kind = match order.script.is_empty() {
            true => NetworkKind::Unspecified,
            false => order.network,
        };
        self.set_network(container, kind).await?;
        api.start_container(container, None)
            .await
            .map_err(explain)?;

        let mut work = JoinSet::new();
        let connected = self.connect_setup(container, kind, order, network, &mut work);
        let connected = timeout(HELPER_TIMEOUT, connected).await;
        let stuck = |_| Failure::Explained("Docker isn't answering.".into());
        let (helper, _allowed) = connected.map_err(stuck)??;

        let mut said = Tail::default();
        if !order.script.is_empty() {
            tell(Stage::Running);
            let limits = self.setup_limits;
            // Our helper would put its own folder first.
            let mut variables = image.env.iter().flatten();
            let path = variables
                .find_map(|one| one.strip_prefix("PATH="))
                .unwrap_or(USUAL_PATH);
            let script = run_in_folders(&helper, &["sh", "-c", RUN], Some(path), &mut said);
            let ended = tokio::select! {
                ended = timeout(limits.time, script) => match ended {
                    Ok(Ok(code)) => works(code, order.memory_mb),
                    Ok(Err(Stopped::Problem(problem))) => Err(Broken(problem)),
                    Ok(Err(Stopped::Lost)) => Err(self.why_lost(container, order.memory_mb).await?),
                    Err(_) => {
                        let minutes = limits.time.as_secs().div_ceil(60);
                        Err(Broken(format!(
                            "The script took longer than {minutes} minutes, so it was stopped."
                        )))
                    }
                },
                full = self.watch_space(container, &helper) => Err(full),
            };
            if let Err(broken) = ended {
                return Ok(Err((broken, said.text())));
            }
        }
        let mut missing = Tail::default();
        let looked = timeout(
            HELPER_TIMEOUT,
            run(&helper, &["sh", "-c", LOOK], &mut missing),
        );
        match looked.await.map_err(stuck)? {
            Ok(0) => {}
            Err(Stopped::Lost) => {
                let broken = self.why_lost(container, order.memory_mb).await?;
                return Ok(Err((broken, said.text())));
            }
            // Without a shell, nothing can tell what is there, and agents couldn't work either.
            Ok(_) | Err(Stopped::Problem(_)) => {
                let broken = "This image has no shell (sh) that works, so nothing can run in it.";
                return Ok(Err((Broken(broken.into()), said.text())));
            }
        }
        // The last look may have been a while ago, and Docker is about to copy all of it.
        if !order.script.is_empty() {
            let added = self.added_by(container).await?;
            let free = free_space(&helper).await;
            if let Err(broken) = self.setup_limits.can_save(added, free) {
                return Ok(Err((broken, said.text())));
            }
        }
        Ok(Ok(missing.text().lines().map(String::from).collect()))
    }

    /// Connects to our helper in there, which offers the proxy if the script should use that.
    async fn connect_setup(
        &self,
        container: &str,
        kind: NetworkKind,
        order: &Order,
        network: &Arc<Network>,
        work: &mut JoinSet<()>,
    ) -> Result<(Opener, Option<Allowed>), Failure> {
        let api = self.api().await?;
        let proxy = kind == NetworkKind::Proxy;
        let variables = proxy_variables().into_iter().filter(|_| proxy);
        let variables = variables.map(|(name, value)| format!("{name}={value}"));
        let mut command = vec![HELPER.to_owned(), "serve".into()];
        command.extend((!proxy).then(|| NO_PROXY.into()));
        let serve = bollard::exec::CreateExecOptions {
            cmd: Some(command),
            env: Some(variables.collect()),
            user: Some("0:0".into()),
            working_dir: Some("/".into()),
            ..Default::default()
        };
        let io = attach(api, container, Inside::Script, serve).await?;
        let id: Arc<str> = format!("setup {}", order.name).into();
        // Without this, nothing is allowed, whatever the script finds.
        let allowed = proxy.then(|| network.allow_setup(&id));
        let places = Arc::new(Semaphore::new(SANDBOX_CONNECTIONS));
        let serve = {
            let (network, id) = (network.clone(), id.clone());
            move |stream| {
                let (network, id) = (network.clone(), id.clone());
                let place = places.clone().try_acquire_owned();
                async move {
                    if place.is_ok() {
                        network.serve(&id, stream, None).await;
                    }
                }
            }
        };
        let end = End::Near(SANDBOX_REQUESTS, SANDBOX_CONNECTIONS);
        let (opener, connection) = streams::connect(io, end, serve);
        work.spawn(connection);
        if proxy {
            let connections = self.devices.connections_of_script(api, container.into());
            let connections = connections.await?;
            work.spawn(links::serve_programs(network.clone(), id, connections));
        }
        Ok((opener, allowed))
    }

    /// Why nobody answers in there any more. Fails if that has nothing to do with the script, such as while
    /// Docker starts again.
    async fn why_lost(&self, container: &str, memory_mb: u32) -> Result<Broken, Failure> {
        let api = self.api().await?;
        let since = Instant::now();
        loop {
            let found = api.inspect_container(container, None::<InspectContainerOptions>);
            let state = found.await.map_err(explain)?.state.unwrap_or_default();
            if state.oom_killed == Some(true) {
                return Ok(Broken(no_memory(memory_mb)));
            }
            if state.running != Some(true) {
                break;
            }
            // It goes on without our helper, which only root in there can have ended.
            if since.elapsed() > NOTICE_WITHIN {
                return Ok(Broken(ENDED.into()));
            }
            sleep(Duration::from_millis(200)).await;
        }
        Err(Failure::Explained(
            "The container of the script stopped, and the script didn't do that.".into(),
        ))
    }

    /// Ends once the script uses too much space.
    async fn watch_space(&self, container: &str, helper: &Opener) -> Broken {
        let limits = self.setup_limits;
        loop {
            if free_space(helper)
                .await
                .is_some_and(|free| free < limits.free_bytes)
            {
                return Broken(NO_SPACE.into());
            }
            let added = self.added_by(container).await;
            if added.is_ok_and(|added| added > limits.disk_bytes) {
                return limits.too_large();
            }
            sleep(LOOK_AT_SPACE_EVERY.min(limits.time / 4)).await;
        }
    }

    /// How many bytes a container has on top of its image.
    async fn added_by(&self, container: &str) -> Result<u64, Failure> {
        let options = InspectContainerOptions { size: true };
        let found = self
            .api()
            .await?
            .inspect_container(container, Some(options));
        let size = found.await.map_err(explain)?.size_rw;
        Ok(size.unwrap_or_default().unsigned_abs())
    }

    async fn size_of(&self, image: &str) -> Result<u64, Failure> {
        let found = self.api().await?;
        let found = found
            .inspect_image(image, None::<InspectImageOptions>)
            .await;
        let size = found.map_err(explain)?.size;
        Ok(size.unwrap_or_default().unsigned_abs())
    }

    fn made(&self, order: &Order, since: Instant, missing: Vec<String>) -> Prepared {
        Prepared {
            id: String::new(),
            name: order.name.clone(),
            asked: order.asked,
            made_at: seconds_of(SystemTime::now()),
            seconds: u32::try_from(since.elapsed().as_secs()).unwrap_or(u32::MAX),
            size_bytes: 0,
            added_bytes: 0,
            missing,
            in_use: false,
        }
    }

    /// Makes an image from what the script left. All that isn't its files comes from the image before it.
    async fn save(
        &self,
        container: &str,
        running: &str,
        order: &Order,
        before: &ImageConfig,
        mut made: Prepared,
    ) -> Result<Prepared, Failure> {
        let api = self.api().await?;
        let since = Instant::now();
        let now = StopContainerOptions {
            t: Some(0),
            ..Default::default()
        };
        api.stop_container(container, Some(now))
            .await
            .map_err(explain)?;
        // Docker reads its files on the host now, so nothing in there may change them meanwhile.
        let found = api.inspect_container(container, None::<InspectContainerOptions>);
        let state = found.await.map_err(explain)?.state;
        if state.and_then(|state| state.running) != Some(false) {
            return Err(Failure::Explained(
                "Docker can't stop the container of the script.".into(),
            ));
        }
        made.added_bytes = self.added_by(container).await?;
        let labels = [
            (HOST, self.host.clone()),
            (SETTING_UP, String::new()),
            (root::ROOT, "0".into()),
            (SETUP, order.name.clone()),
            (ASKED, made.asked.to_string()),
            (SECONDS, made.seconds.to_string()),
            (MISSING, made.missing.join(" ")),
            (ADDED, made.added_bytes.to_string()),
            (MADE, made.made_at.to_string()),
        ];
        // If Docker answers too late, the container goes while it may still copy that. So this only becomes
        // a result once Docker said that all of it is there. Until then, it goes along with `running`.
        let repo = results_name(&self.host);
        let unfinished = unfinished(running);
        let options = CommitContainerOptions {
            container: Some(container.into()),
            repo: Some(repo.clone()),
            tag: Some(unfinished.clone()),
            ..Default::default()
        };
        let config = ContainerConfig {
            // Missing would mean that of the container, which is our helper.
            entrypoint: Some(before.entrypoint.clone().unwrap_or_default()),
            cmd: before.cmd.clone(),
            // Without one, it's the same folder as that of the container.
            working_dir: before.working_dir.clone(),
            // Without one, it stays off, which is the same.
            healthcheck: before.healthcheck.clone(),
            labels: Some(labels.map(|(key, value)| (key.into(), value)).into()),
            ..Default::default()
        };
        let api = api.clone().with_timeout(SAVE_TIMEOUT);
        made.id = api
            .commit_container(options, config)
            .await
            .map_err(explain)?
            .id;
        // Nothing may fail once it has its name, because sandboxes use it from then on.
        made.size_bytes = self.size_of(&made.id).await?;
        let name = TagImageOptions {
            repo: Some(repo.clone()),
            tag: Some(tag_of(&made)),
        };
        let named = api.tag_image(&made.id, Some(name));
        named.await.map_err(explain)?;
        if let Err(error) = self.remove_name(&format!("{repo}:{unfinished}")).await {
            tracing::debug!(?error, "an image keeps a name until the next cleaning");
        }
        let seconds = u32::try_from(since.elapsed().as_secs()).unwrap_or(u32::MAX);
        made.seconds = made.seconds.saturating_add(seconds);
        Ok(made)
    }

    /// All results that this host made and still has. Images that somebody made from one have its labels
    /// too, so only the name tells which are ours.
    pub(super) async fn list_results(&self) -> Result<Vec<Prepared>, Failure> {
        let api = self.api().await?;
        self.tidied.call_once(|| self.network.clean_up(api));
        let labels = vec![format!("{HOST}={}", self.host), SETUP.into()];
        let images = ListImagesOptions {
            filters: Some(HashMap::from([("label".to_owned(), labels)])),
            ..Default::default()
        };
        let containers = ListContainersOptions {
            all: true,
            ..Default::default()
        };
        // The containers last, so that one which was just made counts.
        let list = api
            .list_images(Some(images))
            .and_then(async |images| Ok((images, api.list_containers(Some(containers)).await?)));
        let stuck = |_| Failure::Explained("Docker isn't answering.".into());
        let list = timeout(ANSWER_TIMEOUT, list).await.map_err(stuck)?;
        let (images, containers) = list.map_err(explain)?;
        let used: Vec<_> = containers
            .into_iter()
            .filter_map(|one| one.image_id)
            .collect();
        let describe = |image: bollard::models::ImageSummary| {
            let label = |key: &str| image.labels.get(key).map(String::as_str);
            let number = |key: &str| label(key).and_then(|value| value.parse().ok());
            let found = Prepared {
                name: label(SETUP)?.into(),
                asked: number(ASKED)?,
                made_at: number(MADE)?,
                seconds: number(SECONDS)
                    .and_then(|one: i64| one.try_into().ok())
                    .unwrap_or_default(),
                size_bytes: image.size.unsigned_abs(),
                added_bytes: number(ADDED).unwrap_or_default().unsigned_abs(),
                missing: label(MISSING)
                    .into_iter()
                    .flat_map(str::split_whitespace)
                    .map(String::from)
                    .collect(),
                in_use: used.contains(&image.id),
                id: image.id,
            };
            let ours = format!("{}:{}", results_name(&self.host), tag_of(&found));
            image.repo_tags.contains(&ours).then_some(found)
        };
        Ok(images.into_iter().filter_map(describe).collect())
    }

    /// Only takes our name away if it has others, or if somebody made an image from it. Docker keeps it if
    /// a container was made from it meanwhile.
    pub(super) async fn remove_image(&self, result: &Prepared) -> Result<(), Failure> {
        let ours = format!("{}:{}", results_name(&self.host), tag_of(result));
        self.remove_name(&ours).await
    }

    async fn remove_name(&self, ours: &str) -> Result<(), Failure> {
        let options = RemoveImageOptions {
            // The image below it may be somebody else's.
            noprune: true,
            ..Default::default()
        };
        match self
            .api()
            .await?
            .remove_image(ours, Some(options), None)
            .await
        {
            Ok(_) => Ok(()),
            Err(error) if is_missing(&error) => Ok(()),
            // Something uses it. The next look finds out whether that is still so.
            Err(Error::DockerResponseServerError {
                status_code: 409, ..
            }) => Ok(()),
            Err(error) => Err(explain(error)),
        }
    }
}

/// Makes a container, and once more if Docker hides too little in it. Returns its ID.
async fn make(api: &Api, mut body: ContainerCreateBody) -> Result<String, Error> {
    let container = api
        .create_container(None::<CreateContainerOptions>, body.clone())
        .await?
        .id;
    // Only Docker knows its own list, and only says it for a container.
    let found = api.inspect_container(&container, None::<InspectContainerOptions>);
    let settings = found.await?.host_config;
    let usual = settings.and_then(|settings| settings.masked_paths);
    let Some(paths) = root::hidden_paths(usual) else {
        return Ok(container);
    };
    let options = RemoveContainerOptions {
        force: true,
        v: true,
        ..Default::default()
    };
    api.remove_container(&container, Some(options)).await?;
    body.host_config.get_or_insert_default().masked_paths = Some(paths);
    let made = api.create_container(None::<CreateContainerOptions>, body);
    Ok(made.await?.id)
}

/// What the images of all results of a host are called, before their tags.
fn results_name(host: &str) -> String {
    format!("swarm-setup-{}", host.to_lowercase())
}

/// The tag of what Docker still saves, or never finished. Goes by the label of its container.
fn unfinished(running: &str) -> String {
    let secret = running.rsplit(' ').next().unwrap_or(running);
    format!("{UNFINISHED}{secret}")
}

/// Which name of an image says that it was never finished, if only these scripts still run.
pub fn left_unfinished<'a>(
    host: &str,
    names: &'a [String],
    running: &HashSet<String>,
) -> Option<&'a String> {
    let ours = format!("{}:", results_name(host));
    names.iter().find(|name| {
        let tag = name.strip_prefix(&ours);
        tag.is_some_and(|tag| {
            tag.starts_with(UNFINISHED) && !running.iter().any(|one| unfinished(one) == tag)
        })
    })
}

/// No two have the same, so none ever loses its name to a later one.
fn tag_of(result: &Prepared) -> String {
    let Prepared {
        name,
        asked,
        made_at,
        ..
    } = result;
    format!("{name}-{asked}-{made_at}")
}

fn no_memory(memory_mb: u32) -> String {
    format!("Something ended the script. Usually it needed more than its {memory_mb} MB of memory.")
}

fn seconds_of(time: SystemTime) -> i64 {
    let since = time.duration_since(UNIX_EPOCH).unwrap_or_default();
    i64::try_from(since.as_secs()).unwrap_or_default()
}

/// What a container has as its [`SETTING_UP`], if a script runs in it. A sandbox's image can have any label.
pub fn setting_up(container: &ContainerSummary) -> Option<&String> {
    label(container, SETTING_UP).filter(|_| label(container, SANDBOX).is_none())
}

fn works(code: i32, memory_mb: u32) -> Result<(), Broken> {
    match code {
        0 => Ok(()),
        137 => Err(Broken(no_memory(memory_mb))),
        code => Err(Broken(format!("The script ended with exit code {code}."))),
    }
}

/// Runs a command as root in there, and returns its exit code.
async fn run(helper: &Opener, command: &[&str], said: &mut Tail) -> Result<i32, Stopped> {
    run_in_folders(helper, command, None, said).await
}

/// The same, but it finds programs in these folders.
async fn run_in_folders(
    helper: &Opener,
    command: &[&str],
    path: Option<&str>,
    said: &mut Tail,
) -> Result<i32, Stopped> {
    let variables = [("HOME", Some("/root")), ("PATH", path)];
    let variables = variables
        .into_iter()
        .filter_map(|(name, value)| Some((name.to_owned(), value?.to_owned())));
    let run = Run {
        command: command.iter().copied().map(String::from).collect(),
        folder: "/".into(),
        environment: variables.collect(),
        ..Default::default()
    };
    let mut stream = helper.open().await.map_err(|_| Stopped::Lost)?;
    let request = HelperRequest {
        body: Some(helper_request::Body::Run(run)),
    };
    let sent = streams::write(&mut stream, &request).await;
    sent.map_err(|_| Stopped::Lost)?;
    loop {
        let reply: HelperReply = streams::read(&mut stream)
            .await
            .map_err(|_| Stopped::Lost)?;
        match reply.body {
            Some(Body::Stdout(bytes) | Body::Stderr(bytes)) => said.add(&bytes),
            Some(Body::Exit(code)) => return Ok(code),
            Some(Body::Problem(problem)) => {
                return Err(Stopped::Problem(clean_problem(&problem)));
            }
            _ => return Err(Stopped::Lost),
        }
    }
}

/// How many bytes are free where Docker keeps the files of containers. Unknown without `df`.
async fn free_space(helper: &Opener) -> Option<u64> {
    let mut said = Tail::default();
    let asked = run(helper, &["df", "-Pk", "/"], &mut said);
    let code = timeout(ANSWER_TIMEOUT, asked).await.ok()?.ok()?;
    if code != 0 {
        return None;
    }
    let text = said.text();
    let kilobytes = text.lines().nth(1)?.split_whitespace().nth(3)?;
    Some(kilobytes.parse::<u64>().ok()?.saturating_mul(1024))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_result_is_only_saved_if_there_is_room_for_it() {
        let limits = Limits::default();
        let gigabytes = |count: u64| count << 30;
        assert!(limits.can_save(gigabytes(9), Some(gigabytes(12))).is_ok());
        assert!(limits.can_save(gigabytes(9), None).is_ok());
        let Broken(problem) = limits
            .can_save(gigabytes(9), Some(gigabytes(4)))
            .unwrap_err();
        assert!(problem.contains("needs 12 GB of free"), "{problem}");
        let Broken(problem) = limits.can_save(gigabytes(11), None).unwrap_err();
        assert!(problem.contains("more than 10 GB"), "{problem}");
    }

    #[test]
    fn only_what_no_script_saves_any_more_is_unfinished() {
        let names = |names: &[&str]| {
            names
                .iter()
                .map(|one| (*one).to_owned())
                .collect::<Vec<_>>()
        };
        let running = HashSet::from([format!("{SETTING_UP} one"), "swarm.check two".into()]);
        let left = |all: &[&str]| left_unfinished("Host", &names(all), &running).cloned();
        let old = "swarm-setup-host:unfinished-old";
        assert_eq!(left(&[old]).as_deref(), Some(old));
        // Its result was named already, and only this name was left.
        assert_eq!(
            left(&["swarm-setup-host:ab-1-2", old]).as_deref(),
            Some(old)
        );
        for other in [
            "swarm-setup-host:unfinished-one",
            "swarm-setup-host:ab-1-2",
            "swarm-setup-other:unfinished-old",
            "unfinished-old:latest",
            "<none>:<none>",
        ] {
            assert_eq!(left(&[other]), None, "{other}");
        }
    }

    #[test]
    fn only_the_end_of_a_long_output_is_kept() {
        let mut tail = Tail::default();
        tail.add(&vec![b'a'; LONGEST_OUTPUT]);
        tail.add(b"the end");
        assert_eq!(tail.text().len(), LONGEST_OUTPUT);
        assert!(tail.text().ends_with("athe end"));
    }
}
