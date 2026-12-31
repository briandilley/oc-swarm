//! The network device of containers with the proxy, for programs that don't know the proxy. Only
//! something with a right that sandboxes don't have can make one. So a container with nothing but
//! our helper gets that right, joins the sandbox's network for a moment, makes the device and hands
//! it to the helper in there. That network leads nowhere else, and the worker decides about each
//! connection.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use anyhow::{Context, anyhow};
use bollard::{
    Docker as Api,
    errors::Error,
    exec::CreateExecOptions,
    models::{ContainerCreateBody, ContainerSummary, DeviceMapping, HostConfig},
    query_parameters::{
        CreateContainerOptions, InspectImageOptions, ListImagesOptions, RemoveContainerOptions,
        RemoveImageOptions,
    },
};
use sha2::{Digest, Sha256};
use swarm_protocol::{
    DEVICE_USER, PROGRAM_CONNECTIONS, READY, WAITING,
    streams::{self, End, Stream},
};
use tokio::{
    io::AsyncReadExt,
    sync::{RwLock, Semaphore, mpsc, oneshot},
    time::{Instant, sleep, timeout},
};

use super::{
    HELPER, HOST, Locks, SANDBOX, attach, confined, explain, is_missing, label, lock_of, network,
};
use crate::backend::{Failure, Io, Programs, System};

/// On the containers that only make a device, and on their image.
const DEVICE: &str = "swarm.device";
/// What those containers are called, before the ID of the one that gets the device.
const NAMED: &str = "swarm-device-";
/// Where Linux makes them.
pub const TUN: &str = "/dev/net/tun";
const MEMORY_MB: u32 = 32;
/// How many are made at the same time. After the worker restarts, every sandbox on the host needs one,
/// and a small host shouldn't have to start that many containers at once.
const AT_ONCE: usize = 8;
/// Usually half a second.
const MAKE_TIMEOUT: Duration = Duration::from_secs(30);
/// How long a sandbox that starts waits for its device. Then it goes on with only the proxy, and
/// the device may still come.
const START_TIMEOUT: Duration = Duration::from_secs(10);
const RETRY_AFTER: Duration = Duration::from_secs(60);
/// After the helper that held the device has ended. Twice as long after each time that it didn't
/// even last for `RETRY_AFTER`, because root in the sandbox can end it, and each new device takes
/// another container on the host.
const REPLACE_AFTER: Duration = Duration::from_secs(1);
/// Longer than making a device and `RETRY_AFTER` together, after which the pauses start over anyway.
const FORGET_AFTER: Duration = Duration::from_secs(600);
/// What Linux says if the file for it is there, but nothing behind it.
const NO_SUCH_DEVICE: &str = "(os error 19)";
/// For what the helper says before programs can connect.
const LONGEST_LINE: usize = 400;
/// How long it may take for that. A few sandboxes shouldn't be able to keep all places.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(10);
/// Root in a sandbox can have it say anything, also what sounds like a problem of the host.
const SAYS: &str = "something in the sandbox says";

const NO_TUN: &str = "This host's Linux hasn't loaded what makes network devices (/dev/net/tun). So \
     programs in its sandboxes only have the proxy. Those that don't know it, such as Git over SSH, \
     can't connect to anything. Run this as root on the host itself, not in a container: modprobe \
     tun. On a Synology NAS, run: insmod /lib/modules/tun.ko. If it's gone after a restart, have \
     the host do that whenever it starts. The worker tries again every minute.";
const FAILED: &str = "Programs in some sandboxes on this host only have the proxy. Those that \
     don't know it, such as Git over SSH, can't connect to anything. The worker's log says why. It \
     tries again every minute.";

/// Who runs programs in a container.
#[derive(Clone, Copy, PartialEq)]
pub enum Inside {
    User,
    Root,
    /// A script that sets up an image, as root. Docker must not start anything in there once that runs,
    /// so its device doesn't come back.
    Script,
}

pub struct Devices {
    host: String,
    programs: Programs,
    pub tun: String,
    /// Taken alone to remove the image or to make a new one.
    image: RwLock<()>,
    places: Semaphore,
    /// Held by whoever waits to make a container's device or makes it, but not while that is in use. The
    /// worker can connect again before it has given up on the connection before.
    turns: Locks,
    /// Why containers don't have one right now.
    problems: Mutex<HashMap<String, &'static str>>,
    /// By container and not by connection, because root in there can also end that one, and the next
    /// would start over.
    pauses: Mutex<HashMap<String, Pauses>>,
}

impl Devices {
    pub fn new(host: &str, programs: Programs) -> Self {
        Self {
            host: host.into(),
            programs,
            tun: TUN.into(),
            image: RwLock::default(),
            places: Semaphore::new(AT_ONCE),
            turns: Locks::default(),
            problems: Mutex::default(),
            pauses: Mutex::default(),
        }
    }

    fn problems(&self) -> MutexGuard<'_, HashMap<String, &'static str>> {
        self.problems.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn pauses(&self) -> MutexGuard<'_, HashMap<String, Pauses>> {
        self.pauses.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A container that starts gets its device at once, whatever was before. Also once it is gone.
    pub fn forget_pauses(&self, container: &str) {
        self.pauses().remove(container);
    }

    fn pause(&self, container: &str, set: impl FnOnce(&mut Pauses)) {
        let mut pauses = self.pauses();
        // Those of containers that are gone, whose connection only ended after that.
        pauses.retain(|_, pauses| {
            pauses
                .until
                .is_some_and(|until| until.elapsed() < FORGET_AFTER)
        });
        set(pauses.entry(container.into()).or_default());
    }

    /// How long a container still has to wait for its next device.
    fn left(&self, container: &str) -> Duration {
        let pauses = self.pauses();
        let until = pauses.get(container).and_then(|pauses| pauses.until);
        until.map_or(Duration::ZERO, |until| {
            until.saturating_duration_since(Instant::now())
        })
    }

    /// What an administrator should know, if any container has to do without.
    pub fn problem(&self) -> Option<String> {
        let problems = self.problems();
        problems.values().max().map(|&problem| problem.into())
    }

    /// What programs in a container that runs connect to, until this is dropped. The device comes
    /// back if it gets lost.
    pub async fn connections(
        self: &Arc<Self>,
        api: &Api,
        container: String,
        inside: Inside,
    ) -> mpsc::Receiver<Stream> {
        let (connections, first) = self.begin(api, container, inside);
        let _ = timeout(START_TIMEOUT, first).await;
        connections
    }

    /// The same before a script starts, but its device doesn't come back. Fails if Docker may still be
    /// starting something for it, because nothing may start next to the script.
    pub async fn connections_of_script(
        self: &Arc<Self>,
        api: &Api,
        container: String,
    ) -> Result<mpsc::Receiver<Stream>, Failure> {
        let (connections, first) = self.begin(api, container, Inside::Script);
        // Whoever waits for this has a limit.
        if first.await == Ok(true) {
            Ok(connections)
        } else {
            Err(Failure::Explained("Docker isn't answering.".into()))
        }
    }

    /// Also returns whether Docker has surely started all that it was asked to, once the first device was
    /// tried.
    fn begin(
        self: &Arc<Self>,
        api: &Api,
        container: String,
        inside: Inside,
    ) -> (mpsc::Receiver<Stream>, oneshot::Receiver<bool>) {
        let (programs, connections) = mpsc::channel(PROGRAM_CONNECTIONS);
        let (tried, first) = oneshot::channel();
        let container = (container, inside);
        tokio::spawn(
            self.clone()
                .keep(api.clone(), container, programs, Some(tried)),
        );
        (connections, first)
    }

    async fn keep(
        self: Arc<Self>,
        api: Api,
        (container, inside): (String, Inside),
        programs: mpsc::Sender<Stream>,
        mut tried: Option<oneshot::Sender<bool>>,
    ) {
        loop {
            let turn = tokio::select! {
                turn = lock_of(&self.turns, &container).lock_owned() => turn,
                () = programs.closed() => break,
            };
            let left = self.left(&container);
            if left >= START_TIMEOUT
                && let Some(tried) = tried.take()
            {
                let _ = tried.send(false);
            }
            tokio::select! {
                () = sleep(left) => {}
                () = programs.closed() => {}
            }
            if programs.is_closed() {
                break;
            }
            let place = self.places.acquire().await;
            if programs.is_closed() {
                break;
            }
            // To the end, so that nothing is left if nobody waits any more.
            let (mut is_clear, mut maker) = (false, None);
            let made = self.make(&api, &container, inside, &mut is_clear, &mut maker);
            let made = match timeout(MAKE_TIMEOUT, made).await {
                Ok(made) => made,
                Err(_) => {
                    // If Docker only makes it later, the next try removes it, or whoever deletes the sandbox.
                    if let Some(maker) = maker {
                        let _ = timeout(ANSWER_TIMEOUT, remove_maker(&api, &maker)).await;
                    }
                    Err(anyhow!("it took too long").into())
                }
            };
            drop(place);
            self.note(&container, made.as_ref().err());
            let helper = match made {
                // Nobody waits for it any more, and it has to go before the next one is made.
                Ok(_) if programs.is_closed() => {
                    self.pause(&container, |pauses| pauses.after(Duration::ZERO));
                    None
                }
                Ok(helper) => Some(helper),
                Err(_) => {
                    self.pause(&container, |pauses| pauses.wait(RETRY_AFTER));
                    None
                }
            };
            drop(turn);
            if let Some(tried) = tried.take() {
                let _ = tried.send(is_clear);
            }
            if let Some(helper) = helper {
                let since = Instant::now();
                let to = programs.clone();
                let end = End::Near(0, PROGRAM_CONNECTIONS);
                let (_opener, work) = streams::connect(helper, end, move |stream| {
                    let to = to.clone();
                    async move {
                        // The program hears that nobody is there if this fails.
                        let _ = to.try_send(stream);
                    }
                });
                tokio::select! {
                    () = work => {}
                    () = programs.closed() => {}
                }
                self.pause(&container, |pauses| pauses.after(since.elapsed()));
            }
            if inside == Inside::Script {
                break;
            }
        }
        self.problems().remove(&container);
    }

    /// Says so in the log when it changes.
    fn note(&self, container: &str, failure: Option<&Failure>) {
        let Some(failure) = failure else {
            if self.problems().remove(container).is_some() {
                tracing::info!(container, "made the network device after all");
            }
            return;
        };
        let error = match failure {
            Failure::Explained(problem) => problem.clone(),
            Failure::Caused(_, error) | Failure::Unexpected(error) => format!("{error:#}"),
        };
        let is_ours = !error.starts_with(SAYS);
        let problem = if is_ours && (error.contains(&self.tun) || error.contains(NO_SUCH_DEVICE)) {
            NO_TUN
        } else {
            FAILED
        };
        if self.problems().insert(container.into(), problem) != Some(problem) {
            tracing::warn!(container, error, "can't make a network device");
        }
    }

    /// Returns a connection to the helper that holds the device. `is_clear` is only true while Docker isn't
    /// starting anything for it, also if this fails or nobody waits for it any more. `maker` is the
    /// container that makes the device, once there is one.
    async fn make(
        &self,
        api: &Api,
        container: &str,
        inside: Inside,
        is_clear: &mut bool,
        maker: &mut Option<String>,
    ) -> Result<Box<dyn Io>, Failure> {
        let as_root = inside != Inside::User;
        // Programs in the sandbox can see this, but only once the helper has the place already. One
        // that is faster gets nothing, and only its own sandbox stays without a device. Root can
        // take the helper's place and get the device, which then still only leads to the worker.
        let place = network::secret();
        let wait = CreateExecOptions {
            user: match inside {
                Inside::User => Some(format!("{DEVICE_USER}:{DEVICE_USER}")),
                // Docker must not look up any user, so the helper becomes this one.
                Inside::Root => None,
                // That would be the image's own one, and the script doesn't run yet.
                Inside::Script => Some("0:0".into()),
            },
            cmd: Some(vec![HELPER.into(), "network".into(), place.clone()]),
            ..Default::default()
        };
        let mut helper = attach(api, container, inside, wait).await?;
        let said = line(&mut helper).await?;
        *is_clear = true;
        expect(&said, WAITING, as_root)?;
        let image = self.image(api).await?;
        let _stays = self.image.read().await;
        let with = self.maker(container, image, place);
        // Left if an earlier worker ended before it could start it.
        remove(api, container).await;
        let options = CreateContainerOptions {
            name: Some(name(container)),
            ..Default::default()
        };
        let made = api.create_container(Some(options), with);
        let maker = maker.insert(made.await.map_err(explain)?.id);
        let handed_over = async {
            *is_clear = false;
            let started = api.start_container(maker, None).await;
            *is_clear = matches!(
                started,
                Ok(_) | Err(Error::DockerResponseServerError { .. })
            );
            started.map_err(explain)?;
            expect(&line(&mut helper).await?, READY, as_root)
        };
        if let Err(failure) = handed_over.await {
            remove_maker(api, maker).await;
            return Err(failure);
        }
        Ok(helper)
    }

    /// The only container with a right that reaches the network, and nothing else runs in it.
    fn maker(&self, container: &str, image: String, place: String) -> ContainerCreateBody {
        ContainerCreateBody {
            image: Some(image),
            user: Some("0:0".into()),
            entrypoint: Some([HELPER, "make-network"].map(String::from).into()),
            cmd: Some(vec![place]),
            labels: Some(HashMap::from([
                (HOST.into(), self.host.clone()),
                (DEVICE.into(), "network".into()),
            ])),
            host_config: Some(HostConfig {
                network_mode: Some(format!("container:{container}")),
                cap_add: Some(vec!["NET_ADMIN".into()]),
                devices: Some(vec![DeviceMapping {
                    path_on_host: Some(self.tun.clone()),
                    path_in_container: Some(TUN.into()),
                    cgroup_permissions: Some("rw".into()),
                }]),
                // Also if this worker ends first.
                auto_remove: Some(true),
                ..confined(1000, MEMORY_MB)
            }),
            ..Default::default()
        }
    }

    /// Has nothing but this worker's helper in it. Older ones go away.
    async fn image(&self, api: &Api) -> Result<String, Failure> {
        let processor = super::processor(api).await?;
        let [helper, _] = self.programs.read(System::Linux, processor)?;
        let hash = Sha256::digest(&helper).into_iter().take(6);
        let hash: String = hash.map(|byte| format!("{byte:02x}")).collect();
        let name = self.image_name(&hash);
        let exists = async || match api.inspect_image(&name, None::<InspectImageOptions>).await {
            Ok(_) => Ok(true),
            Err(error) if is_missing(&error) => Ok(false),
            Err(error) => Err(explain(error)),
        };
        if exists().await? {
            return Ok(name);
        }
        let _only = self.image.write().await;
        // Another sandbox may have needed it at the same time.
        if !exists().await? {
            self.remove_images(api).await;
            network::make_image(api, &helper, &name, &self.host, DEVICE).await?;
        }
        Ok(name)
    }

    fn image_name(&self, hash: &str) -> String {
        format!("swarm-device:{}-{hash}", self.host.to_lowercase())
    }

    /// Once no sandbox is left that could need it.
    pub async fn clean_up(&self, api: &Api) {
        let _only = self.image.write().await;
        self.remove_images(api).await;
    }

    /// Docker keeps one that a container still uses. It goes the next time.
    async fn remove_images(&self, api: &Api) {
        let labels = vec![format!("{HOST}={}", self.host), DEVICE.into()];
        let options = ListImagesOptions {
            filters: Some(HashMap::from([("label".to_owned(), labels)])),
            ..Default::default()
        };
        let images = api.list_images(Some(options)).await.unwrap_or_default();
        // By name, because an image of somebody else can have our labels.
        let ours = self.image_name("");
        let names = images.iter().flat_map(|image| &image.repo_tags);
        for name in names.filter(|name| name.starts_with(&ours)) {
            let removed = api.remove_image(name, None::<RemoveImageOptions>, None);
            if let Err(error) = removed.await
                && !is_missing(&error)
            {
                tracing::debug!(%error, "can't remove an old image for network devices");
            }
        }
    }
}

/// When a container may get another device.
struct Pauses {
    /// How long it has to wait after this one has ended.
    next: Duration,
    until: Option<Instant>,
}

impl Default for Pauses {
    fn default() -> Self {
        Self {
            next: REPLACE_AFTER,
            until: None,
        }
    }
}

impl Pauses {
    fn wait(&mut self, pause: Duration) {
        self.until = Some(Instant::now() + pause);
    }

    fn after(&mut self, lasted: Duration) {
        if lasted >= RETRY_AFTER {
            self.next = REPLACE_AFTER;
        }
        self.wait(self.next);
        self.next = (2 * self.next).min(RETRY_AFTER);
    }
}

/// What the container that makes the device of another one is called.
fn name(container: &str) -> String {
    format!("{NAMED}{container}")
}

/// Removes the one that made a container's device, if it's still there.
pub async fn remove(api: &Api, container: &str) {
    remove_maker(api, &name(container)).await;
}

/// `maker` is its name or ID.
async fn remove_maker(api: &Api, maker: &str) {
    let options = RemoveContainerOptions {
        force: true,
        ..Default::default()
    };
    if let Err(error) = api.remove_container(maker, Some(options)).await
        && !is_missing(&error)
    {
        tracing::debug!(%error, "can't remove a container that makes a network device");
    }
}

/// Whether a container only makes a device. A sandbox's image can have any label, also ours.
pub fn is_maker(container: &ContainerSummary) -> bool {
    label(container, DEVICE).is_some() && label(container, SANDBOX).is_none()
}

/// The container whose device this one makes.
pub fn made_for(container: &ContainerSummary) -> Option<&str> {
    let names = container.names.as_ref().filter(|_| is_maker(container))?;
    let mut names = names.iter().map(|name| name.trim_start_matches('/'));
    names.find_map(|name| name.strip_prefix(NAMED))
}

/// What the helper says next.
async fn line(helper: &mut Box<dyn Io>) -> Result<String, Failure> {
    let mut line = Vec::new();
    let read = async {
        while line.len() <= LONGEST_LINE {
            match helper.read_u8().await? {
                b'\n' => break,
                byte => line.push(byte),
            }
        }
        Ok::<_, std::io::Error>(())
    };
    let read = timeout(ANSWER_TIMEOUT, read).await;
    let read = read.context("the helper for the device took too long")?;
    read.context("the helper for the device ended")?;
    Ok(String::from_utf8_lossy(&line).into_owned())
}

/// Fails with whatever else the helper said.
fn expect(line: &str, what: &str, as_root: bool) -> Result<(), Failure> {
    if line == what {
        Ok(())
    } else if as_root {
        Err(anyhow!("{SAYS}: {line:?}").into())
    } else {
        Err(anyhow!("{line}").into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Sandboxes with root have other rights, and none of those belong here.
    #[test]
    fn what_makes_a_device_has_only_the_right_for_that() {
        let devices = Devices::new("test", Programs(Vec::new()));
        let maker = devices.maker("one", "image".into(), "place".into());
        let settings = maker.host_config.unwrap();
        assert_eq!(settings.cap_add.unwrap(), ["NET_ADMIN"]);
        assert_eq!(settings.cap_drop.unwrap(), ["ALL"]);
        assert_eq!(settings.security_opt.unwrap(), ["no-new-privileges"]);
        assert_eq!(settings.devices.unwrap().len(), 1);
        assert_eq!((settings.binds, settings.mounts), (None, None));
        assert!(settings.privileged.is_none() && settings.pid_mode.is_none());
    }

    #[test]
    fn a_device_that_never_lasts_comes_back_later_each_time() {
        let devices = Devices::new("test", Programs(Vec::new()));
        // Each could be of another connection.
        let after = |lasted| {
            devices.pause("one", |pauses| pauses.after(lasted));
            devices.left("one").as_secs_f64().ceil()
        };
        let short = Duration::from_secs(59);
        for expected in [1.0, 2.0, 4.0, 8.0, 16.0, 32.0, 60.0, 60.0] {
            assert_eq!(after(short), expected);
        }
        assert_eq!(devices.left("other"), Duration::ZERO);
        // The next one worked for a while.
        assert_eq!(after(RETRY_AFTER), 1.0);
        assert_eq!(after(short), 2.0);
        devices.forget_pauses("one");
        assert_eq!(devices.left("one"), Duration::ZERO);
        assert_eq!(after(short), 1.0);
    }

    #[test]
    fn says_what_helps_if_linux_lacks_the_device() {
        let told = |error: &str| {
            let devices = Devices::new("test", Programs(Vec::new()));
            devices.note("one", Some(&anyhow!("{error}").into()));
            devices.problem().unwrap()
        };
        // From Docker if there is no such file, and from our helper if nothing is behind it.
        for error in [
            "error gathering device information while adding custom device \"/dev/net/tun\"",
            "No such device (os error 19)",
        ] {
            assert!(told(error).contains("modprobe tun"), "{error}");
        }
        assert!(told("no device came").contains("log says why"));
    }
}
