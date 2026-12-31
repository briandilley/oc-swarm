//! Removes what checks of the normal network and of programs for agents leave behind, and what ran an
//! administrator's script, also those of an earlier worker of this host. Docker can refuse that or take long, so it goes on in the
//! background until nothing is left, and no sandbox waits for it.

use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex, MutexGuard, PoisonError, Weak},
    time::Duration,
};

use bollard::{
    Docker as Api,
    errors::Error,
    models::ContainerSummary,
    query_parameters::{
        InspectNetworkOptions, ListContainersOptions, ListImagesOptions, RemoveContainerOptions,
        RemoveImageOptions,
    },
};
use futures_util::future::join_all;
use tokio::{runtime::Handle, sync::Notify, task::JoinSet, time::timeout};

use super::{
    super::{
        ANSWER_TIMEOUT, SANDBOX, device, inherits, is_missing, label,
        setup::{SETTING_UP, SETUP, left_unfinished, setting_up},
    },
    CHECK, HOST, Network, image,
};

const FIRST_PAUSE: Duration = Duration::from_secs(1);
/// Each pause is twice as long as the one before, up to this.
const LONGEST_PAUSE: Duration = Duration::from_secs(10 * 60);
/// The log says what is left once a pause gets this long. By then it took about half a minute.
const WORTH_TELLING: Duration = Duration::from_secs(30);
const REMOVE_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Default)]
pub struct Cleaning {
    /// There may be something new.
    wanted: Arc<Notify>,
    /// At most one, which ends along with the network.
    task: Mutex<JoinSet<()>>,
    /// The checks of programs and the scripts that go on right now, which can take minutes. Their
    /// containers stay.
    running: Mutex<HashSet<String>>,
}

/// Its container goes once this is dropped, whatever happened to it.
pub struct Running {
    /// What the container has to have as its `CHECK` or `SETTING_UP`.
    pub label: String,
    network: Arc<Network>,
    api: Api,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.network.cleaning.running().remove(&self.label);
        // Without a runtime, the whole worker ends, and the next one looks.
        if Handle::try_current().is_ok() {
            self.network.clean_up(&self.api);
        }
    }
}

impl Cleaning {
    fn running(&self) -> MutexGuard<'_, HashSet<String>> {
        self.running.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Network {
    /// Lets the check of a program or a script have a container for as long as this exists.
    pub fn keep(self: &Arc<Self>, api: &Api, what: &str) -> Running {
        let label = format!("{what} {}", super::secret());
        self.cleaning.running().insert(label.clone());
        Running {
            label,
            network: self.clone(),
            api: api.clone(),
        }
    }

    /// Returns at once.
    pub fn clean_up(self: &Arc<Self>, api: &Api) {
        let Cleaning { wanted, task, .. } = &self.cleaning;
        wanted.notify_one();
        let mut task = task.lock().unwrap_or_else(PoisonError::into_inner);
        if task.is_empty() {
            let (network, api, wanted) = (Arc::downgrade(self), api.clone(), wanted.clone());
            task.spawn(async move {
                loop {
                    wanted.notified().await;
                    keep_trying(|| remove_left(&network, &api), &wanted).await;
                }
            });
        }
    }

    /// Tries once. Returns what there was and how that went, so nothing only if nothing is left.
    async fn try_clean_up(&self, api: &Api) -> Vec<String> {
        let (containers, images) = {
            // No check of the network runs meanwhile, so whatever is there now was left. It has IDs
            // that nothing new ever gets, so the next check doesn't have to wait until it is gone.
            let _only = self.work.lock().await;
            match timeout(ANSWER_TIMEOUT, self.find_left(api)).await {
                Ok(Ok(found)) => found,
                Ok(Err(error)) => return vec![format!("unknown ({error})")],
                Err(_) => return vec!["unknown (Docker isn't answering)".into()],
            }
        };
        if containers.is_empty() && images.is_empty() {
            // Nobody connects a sandbox meanwhile.
            let _only = self.work.lock().await;
            return self.remove_if_unused(api).await.into_iter().collect();
        }
        let removed = containers.into_iter().map(|id| async move {
            // Only a script has one that makes its device, left if the worker ended before that could start.
            device::remove(api, &id).await;
            let options = RemoveContainerOptions {
                force: true,
                v: true,
                ..Default::default()
            };
            let removed = api.remove_container(&id, Some(options));
            try_to(format!("container {id}"), removed).await
        });
        let mut left = join_all(removed).await;
        // Without force, so Docker keeps an image that a container uses.
        let removed = images.into_iter().map(|id| async move {
            let options = RemoveImageOptions {
                // The image below it may be somebody else's.
                noprune: true,
                ..Default::default()
            };
            let removed = api.remove_image(&id, Some(options), None);
            try_to(format!("image {id}"), removed).await
        });
        left.extend(join_all(removed).await);
        // Also what is gone now, so that there is another look. Docker calls it a success too if
        // it only took the name of an image away.
        left
    }

    /// The IDs of containers, and the IDs or names of images.
    async fn find_left(&self, api: &Api) -> Result<(Vec<String>, Vec<String>), Error> {
        let labels = vec![format!("{HOST}={}", self.host), CHECK.into()];
        let labels = HashMap::from([("label".to_owned(), labels)]);
        let of_host = vec![format!("{HOST}={}", self.host)];
        let options = ListContainersOptions {
            all: true,
            filters: Some(HashMap::from([("label".to_owned(), of_host)])),
            ..Default::default()
        };
        let containers = api.list_containers(Some(options)).await?;
        // Asked after Docker, so one that began meanwhile isn't on the list.
        let running = self.cleaning.running().clone();
        let exist: HashSet<_> = containers.iter().filter_map(|one| one.id.clone()).collect();
        let is_left = |one: &ContainerSummary| {
            // Docker made it so late that nobody waited any more, and what it is for has gone since.
            if device::made_for(one).is_some_and(|other| !exist.contains(other)) {
                return true;
            }
            let labels = one.labels.as_ref();
            let check = labels.and_then(|labels| labels.get(CHECK));
            let check = check.filter(|_| is_check(one));
            let label = check.or_else(|| setting_up(one));
            label.is_some_and(|label| !running.contains(label))
        };
        let mut left = Vec::new();
        for one in containers.into_iter().filter(is_left) {
            // Somebody can have saved a script's container, and started this one from that by hand.
            let is_theirs =
                setting_up(&one).is_some() && inherits(api, &one, SETTING_UP).await? == Some(true);
            if !is_theirs {
                left.extend(one.id);
            }
        }

        // The next check takes the name away from an image, and older workers gave it no labels.
        let named = image(&self.host);
        let by_name = HashMap::from([("reference".to_owned(), vec![named.clone()])]);
        let mut images = Vec::new();
        for filters in [labels, by_name] {
            let options = ListImagesOptions {
                filters: Some(filters),
                ..Default::default()
            };
            for image in api.list_images(Some(options)).await? {
                let is_ours = |tag: &String| *tag == named || tag.starts_with("<none>");
                // Somebody made it from a sandbox or a result, whatever else it says.
                let is_theirs = [SANDBOX, SETUP].map(|label| image.labels.contains_key(label));
                if image.repo_tags.iter().all(is_ours)
                    && is_theirs == [false, false]
                    && !images.contains(&image.id)
                {
                    images.push(image.id);
                }
            }
        }
        // What Docker saved of a script after nobody waited for it any more.
        let of_scripts = vec![format!("{HOST}={}", self.host), SETUP.into()];
        let options = ListImagesOptions {
            filters: Some(HashMap::from([("label".to_owned(), of_scripts)])),
            ..Default::default()
        };
        let saved = api.list_images(Some(options)).await?;
        // Again after Docker, like above.
        let running = self.cleaning.running().clone();
        for image in saved {
            // By that name, so that it only loses this one if it has others.
            images.extend(left_unfinished(&self.host, &image.repo_tags, &running).cloned());
        }
        Ok((left, images))
    }

    /// Removes the network, which may be from a check too. Docker only has room for some. Nothing
    /// may connect to it meanwhile. Returns what is in the way, if it should go but can't.
    pub(super) async fn remove_if_unused(&self, api: &Api) -> Option<String> {
        let name = self.name();
        let what = format!("network {name}");
        let found = async {
            let found = api
                .inspect_network(&name, None::<InspectNetworkOptions>)
                .await?;
            // Docker itself would only keep it for containers that run. A sandbox that is just
            // about to start needs it too, whoever connected it.
            let options = ListContainersOptions {
                all: true,
                ..Default::default()
            };
            Ok::<_, Error>((found, api.list_containers(Some(options)).await?))
        };
        let (network, containers) = match timeout(ANSWER_TIMEOUT, found).await {
            Ok(Ok(found)) => found,
            Ok(Err(error)) if is_missing(&error) => return None,
            Ok(Err(error)) => return Some(format!("{what} ({error})")),
            Err(_) => return Some(format!("{what} (Docker isn't answering)")),
        };
        let is_ours = network.labels.unwrap_or_default().get(HOST) == Some(&self.host);
        let needs_it = |container: &ContainerSummary| {
            let settings = container.network_settings.as_ref();
            let networks = settings.and_then(|settings| settings.networks.as_ref());
            let is_connected = networks.is_some_and(|networks| {
                let mut networks = networks.iter();
                networks.any(|(used, how)| *used == name || how.network_id == network.id)
            });
            is_connected && !is_check(container)
        };
        if !is_ours || containers.iter().any(needs_it) {
            return None;
        }
        // Without a limit of our own, because Docker could then still remove it after the next
        // sandbox is connected.
        match api.remove_network(network.id.as_ref()?).await {
            Err(error) if !is_missing(&error) => Some(format!("{what} ({error})")),
            _ => None,
        }
    }
}

/// Whether a check made this container. A sandbox's image can have any label, also ours.
pub fn is_check(container: &ContainerSummary) -> bool {
    label(container, CHECK).is_some() && label(container, SANDBOX).is_none()
}

async fn remove_left(network: &Weak<Network>, api: &Api) -> Vec<String> {
    match network.upgrade() {
        Some(network) => network.try_clean_up(api).await,
        None => Vec::new(),
    }
}

/// What Docker says about removing something.
async fn try_to<T>(what: String, removed: impl Future<Output = Result<T, Error>>) -> String {
    match timeout(REMOVE_TIMEOUT, removed).await {
        Ok(Ok(_)) => format!("{what} (Docker says that it's gone)"),
        Ok(Err(error)) => format!("{what} ({error})"),
        Err(_) => format!("{what} (Docker isn't answering)"),
    }
}

/// Until a look finds nothing. Sooner again if there may be something new.
async fn keep_trying<Look>(mut look: impl FnMut() -> Look, wanted: &Notify)
where
    Look: Future<Output = Vec<String>>,
{
    let (mut pause, mut told) = (FIRST_PAUSE, false);
    loop {
        let left = look().await;
        if left.is_empty() {
            if told {
                tracing::info!("removed everything that a check with Docker left");
            }
            return;
        }
        if pause >= WORTH_TELLING && !told {
            told = true;
            let left = left.join(", ");
            tracing::warn!(
                left,
                "can't remove what a check with Docker left, but keeps trying"
            );
        }
        pause = match timeout(pause, wanted.notified()).await {
            Ok(()) => FIRST_PAUSE,
            Err(_) => LONGEST_PAUSE.min(pause * 2),
        };
    }
}

#[cfg(test)]
mod tests {
    use std::{
        future::ready,
        io::{self, Write},
        sync::MutexGuard,
    };

    use tokio::time::Instant;

    use super::*;

    #[derive(Clone, Default)]
    struct Log(Arc<Mutex<Vec<u8>>>);

    impl Log {
        fn text(&self) -> MutexGuard<'_, Vec<u8>> {
            self.0.lock().unwrap()
        }

        fn count(&self, what: &str) -> usize {
            String::from_utf8_lossy(&self.text()).matches(what).count()
        }
    }

    impl Write for Log {
        fn write(&mut self, part: &[u8]) -> io::Result<usize> {
            self.text().write(part)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[tokio::test(start_paused = true)]
    async fn tries_less_and_less_often_and_tells_once() {
        let (log, wanted) = (Log::default(), Notify::new());
        let writer = log.clone();
        let subscriber = tracing_subscriber::fmt().with_writer(move || writer.clone());
        let _log = tracing::subscriber::set_default(subscriber.finish());
        let (start, mut tries) = (Instant::now(), Vec::new());
        let look = || {
            tries.push(start.elapsed().as_secs());
            match tries.len() {
                // Another check has ended.
                13 => wanted.notify_one(),
                15 => return ready(Vec::new()),
                _ => {}
            }
            if tries.len() <= 5 {
                assert_eq!(log.count("WARN"), 0);
            }
            ready(vec!["container 5".to_owned()])
        };
        keep_trying(look, &wanted).await;
        assert_eq!(
            tries,
            [
                0, 1, 3, 7, 15, 31, 63, 127, 255, 511, 1023, 1623, 2223, 2223, 2224
            ]
        );
        assert_eq!((log.count("WARN"), log.count("container 5")), (1, 1));
        assert_eq!(log.count("removed everything"), 1);
    }
}
