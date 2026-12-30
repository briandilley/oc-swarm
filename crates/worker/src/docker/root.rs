//! Containers where programs run as root, so that agents can install what they need. Root in there
//! can change every file of its container, also while Docker uses it on the host. So the worker only
//! lets Docker look at the files of one that doesn't run, or whose programs all stand still.
//! See `docs/adr/0071`.

use std::{
    collections::HashMap,
    os::unix::fs::MetadataExt,
    path::Path,
    sync::{Mutex, MutexGuard, PoisonError},
};

use anyhow::Context;
use bollard::{
    Docker as Api, body_full,
    container::PathStatResponse,
    errors::Error,
    models::{ContainerSummary, SystemVersion},
    query_parameters::{InspectContainerOptions, UploadToContainerOptions},
};
use swarm_protocol::names;
use tokio::time::timeout;

use super::{ANSWER_TIMEOUT, MEASURE_TIMEOUT, add, explain, is_conflict, stat};
use crate::backend::Failure;

/// Always on a new container, or that of its image would count. Older ones have none, and run as
/// the ordinary user until someone resets them.
pub const ROOT: &str = "swarm.root";

/// All that root may do there. Package managers fail without these, apart from KILL, and nothing
/// else needs more. A test names each one too, so think of the host and of other sandboxes before
/// you add any.
pub const RIGHTS: [&str; 8] = [
    // Files of packages belong to other users.
    "CHOWN",
    // Root uses the folders that belong to them, such as those of APT.
    "DAC_OVERRIDE",
    // It changes the rights and times of their files.
    "FOWNER",
    // Otherwise, Linux takes a file's group rights away without saying so.
    "FSETID",
    // APT downloads as a user of its own, and services run as theirs.
    "SETUID",
    "SETGID",
    // Our helper ends the programs of other users with it, when it stops a command.
    "KILL",
    // Packages of Fedora set rights on files. Those have no effect in there.
    "SETFCAP",
];

/// Docker reads both on the host at each start, to look up the user.
const USERS: [&str; 2] = ["/etc/passwd", "/etc/group"];
/// Docker itself has no limit in older versions. Even with thousands of users they are smaller.
const LARGEST_USERS: i64 = 1024 * 1024;
/// These are files of the host in every container, so Docker doesn't count them as its own.
const OF_HOST: [&str; 3] = ["/etc/hosts", "/etc/hostname", "/etc/resolv.conf"];
/// What Docker sets in the mode of a file for a folder, link, pipe, device and so on.
const NOT_A_FILE: u32 = 0x8f28_0000;

/// Whether an administrator chose root also for a Docker with known holes, when the container was made.
/// Always set, or that of the image would count.
pub const ANYWAY: &str = "swarm.root.anyway";

/// The versions without known holes that fit us. Whoever raises one also changes the list of what we
/// looked at in `docs/adr/0071`. When to look again is in `docs/releasing.md`.
///
/// With an older runc, whatever Docker starts in a container that runs can be led to a file of the
/// host, and root in there could replace that. Nothing here can prevent it. See CVE-2024-21626.
const FIRST_RUNC: [u32; 3] = [1, 1, 12];
/// With an older Docker, a link that root left somewhere has it change the rights of the host's files
/// while it copies ours into the container. Nothing here can prevent that either. See CVE-2021-41089.
const OLDEST_DOCKER: [u32; 3] = [20, 10, 9];
/// Before this one, we only work around what is known, so an administrator has to choose root there.
/// It also counts for images that name a user. Docker then reads the files above for each program
/// that starts, and older versions take them into memory whatever their size.
const FIRST_DOCKER: [u32; 3] = [29, 10, 1];
/// For the owner of a sandbox that runs, if [`check`] fails for it.
pub const TOO_OLD: &str = "Docker on this host got too old for a sandbox with root, so the worker can't \
     connect to this one any more. It works again once Docker is updated there. A reset also helps, but \
     deletes everything in it.";
/// For the owner of a sandbox, if [`copy_while_paused`] couldn't let its programs go on.
pub const STANDS_STILL: &str = "Its programs stand still, because Docker didn't finish something. The \
     worker keeps trying to let them go on. If this stays, stop the sandbox and start it again.";
/// What only root could use, and Docker doesn't hide.
const ALSO_HIDDEN: [&str; 2] = [
    // Turns on messages of the host's Linux.
    "/proc/dynamic_debug",
    // How much power the processor uses, which can tell what others compute. Docker hides it since
    // 24.0.7. See GHSA-jq35-85cj-fj4p.
    "/sys/devices/virtual/powercap",
];

/// On a container whose image kept it from getting root, see [`problem_with_user`].
pub const NAMES_USER: &str = "swarm.names-user";

/// Whether everything in a container runs as root.
pub fn is_root(container: &ContainerSummary) -> bool {
    is_marked(container.labels.as_ref())
}

pub fn is_marked(labels: Option<&HashMap<String, String>>) -> bool {
    is_set(labels, ROOT)
}

fn is_set(labels: Option<&HashMap<String, String>>, name: &str) -> bool {
    labels.is_some_and(|labels| labels.get(name).is_some_and(|value| value == "1"))
}

/// Why nobody may be root in containers of this Docker, and what to do about it.
pub fn problem(docker: &SystemVersion) -> Option<String> {
    let parts = docker.components.iter().flatten();
    let runc = parts.into_iter().find(|part| part.name == "runc");
    let runc = runc.map(|part| part.version.as_str());
    let own = docker.version.as_deref();
    let (name, has, first) = if runc.and_then(numbers) < Some(FIRST_RUNC) {
        ("runc", runc, FIRST_RUNC)
    } else if own.and_then(numbers).is_some_and(|own| own < OLDEST_DOCKER) {
        ("Docker", own, OLDEST_DOCKER)
    } else {
        return None;
    };
    Some(format!(
        "Agents can't be root in containers on this host. It has {name} {}, and before {}, root in \
         a container could change files of the host. Update Docker there, best to {} or newer.",
        has.unwrap_or("in an unknown version"),
        written(first),
        written(FIRST_DOCKER),
    ))
}

/// Why someone has to choose root for this Docker, and what could happen then.
pub fn warning(docker: &SystemVersion) -> Option<String> {
    let version = docker.version.as_deref();
    if version.and_then(numbers) >= Some(FIRST_DOCKER) {
        return None;
    }
    Some(format!(
        "This host has Docker {}, which has known security holes. Depending on the version, root in a \
         container could change files of the host, use up its memory, or make its own sandbox \
         unusable until Docker restarts. The swarm avoids them where it can, \
         but only Docker {} or newer closes them. Some Linux distributions fix them without a new \
         number, which the swarm can't see.",
        version.unwrap_or("in an unknown version"),
        written(FIRST_DOCKER),
    ))
}

/// Why agents aren't root with an image that names a user, which Docker then looks up all the time.
pub fn problem_with_user(docker: &SystemVersion) -> Option<String> {
    if docker.version.as_deref().and_then(numbers) >= Some(FIRST_DOCKER) {
        return None;
    }
    Some(format!(
        "Its image names a user, and agents can then only be root with Docker {} or newer on the host.",
        written(FIRST_DOCKER)
    ))
}

/// Why a container that has root already must not start here, or run anything new.
fn refusal(docker: &SystemVersion, anyway: bool) -> Option<String> {
    if let Some(problem) = problem(docker) {
        return Some(format!(
            "{problem} This sandbox was made with root, so it only works again after that. A reset also \
             helps, but deletes everything in it."
        ));
    }
    if anyway || warning(docker).is_none() {
        return None;
    }
    Some(format!(
        "This sandbox got root because Docker on this host was new enough. Now it has Docker {}, which \
         has known security holes. The sandbox works again with Docker {} or newer. A reset also helps, \
         but deletes everything in it.",
        docker.version.as_deref().unwrap_or("in an unknown version"),
        written(FIRST_DOCKER),
    ))
}

/// Whether the worker leaves a container alone, because its Docker got too old for it.
pub fn is_refused(docker: &SystemVersion, container: &ContainerSummary) -> bool {
    let labels = container.labels.as_ref();
    is_marked(labels) && refusal(docker, is_set(labels, ANYWAY)).is_some()
}

/// Fails if this Docker is too old for a container that has root already. Asks each time, because someone
/// may have put an older one there while containers go on.
pub async fn check(api: &Api, container: &str) -> Result<(), Failure> {
    let docker = api.version().await.map_err(explain)?;
    let found = api.inspect_container(container, None::<InspectContainerOptions>);
    let labels = found
        .await
        .map_err(explain)?
        .config
        .and_then(|config| config.labels);
    let refusal = refusal(&docker, is_set(labels.as_ref(), ANYWAY));
    refusal.map_or(Ok(()), |problem| Err(Failure::Explained(problem)))
}

fn written([major, minor, patch]: [u32; 3]) -> String {
    format!("{major}.{minor}.{patch}")
}

/// The first three numbers of a version such as "1.2.5" or "1.1.12-0ubuntu1".
fn numbers(version: &str) -> Option<[u32; 3]> {
    let start = version.trim_start_matches('v');
    let end = start.find(|one: char| !one.is_ascii_digit() && one != '.');
    let mut numbers = start[..end.unwrap_or(start.len())]
        .split('.')
        .map(str::parse);
    let mut next = || numbers.next()?.ok();
    Some([next()?, next()?, next().unwrap_or(0)])
}

/// What Linux hides from a container. `usual` is Docker's own list, which counts no more once there
/// is another.
pub fn hidden_paths(usual: Option<Vec<String>>) -> Option<Vec<String>> {
    let mut paths = usual.filter(|paths| !paths.is_empty())?;
    let before = paths.len();
    for path in ALSO_HIDDEN {
        if !paths.iter().any(|one| one == path) {
            paths.push(path.into());
        }
    }
    (paths.len() > before).then_some(paths)
}

/// Copies something into a container while all programs in it stand still. Otherwise, root in there
/// could swap folders for links meanwhile, and some versions of Docker then follow those on the host.
/// See CVE-2026-42306.
///
/// Docker does one thing at a time with a container, so once it has begun to copy, they only go on
/// after that. But without an answer, nobody knows whether it has begun, and it could still do so.
/// Then they don't go on, and the next try does everything again. It comes a few seconds later, and
/// until then, the sandbox has no connection. Ending the container instead isn't better: Docker 28 can
/// lose track of one that is killed while it stands still.
///
/// Has to run to its end.
pub async fn copy_while_paused(
    api: &Api,
    container: &str,
    copy: impl Future<Output = Result<(), Error>>,
) -> Result<(), Failure> {
    match api.pause_container(container).await {
        Ok(()) => {}
        // An earlier try, or an earlier worker, couldn't undo this.
        Err(error) if is_conflict(&error) && is_paused(api, container).await? => {}
        Err(error) => return Err(explain(error)),
    }
    let copied = copy.await;
    if let Err(error) = &copied
        && !is_answer(error)
    {
        tracing::warn!(container, %error, "programs stand still until Docker says that it has copied our files");
        return copied.map_err(explain);
    }
    let goes_on = api.unpause_container(container).await;
    copied.and(goes_on).map_err(explain)
}

/// Whether Docker said that something went wrong. Otherwise, it may still be doing it.
fn is_answer(error: &Error) -> bool {
    matches!(error, Error::DockerResponseServerError { .. })
}

async fn is_paused(api: &Api, container: &str) -> Result<bool, Failure> {
    let found = api.inspect_container(container, None::<InspectContainerOptions>);
    let state = found.await.map_err(explain)?.state;
    Ok(state.and_then(|state| state.paused) == Some(true))
}

/// Which files aren't what Docker needs for a start. It gets on without one.
async fn broken(api: &Api, container: &str) -> Result<Vec<&'static str>, Error> {
    let mut broken = Vec::new();
    // Docker puts the host's files wherever these lead, which could hide what the others are.
    for path in OF_HOST {
        let found = stat(api, container, path).await?;
        if found.is_some_and(|found| !found.link_target.is_empty()) {
            broken.push(path);
        }
    }
    if !broken.is_empty() {
        return Ok(broken);
    }
    for path in USERS {
        let found = stat(api, container, path).await?;
        if found.is_some_and(|found| !is_small_file(&found)) {
            broken.push(path);
        }
    }
    Ok(broken)
}

fn is_small_file(found: &PathStatResponse) -> bool {
    found.file_mode & NOT_A_FILE == 0 && found.link_target.is_empty() && found.size <= LARGEST_USERS
}

/// Replaces those files before a container starts, if Docker can't use them. Nothing runs in it
/// yet, so they stay as they are until Docker has read them.
pub async fn repair(api: &Api, container: &str) -> Result<(), Failure> {
    let repair = async {
        // The others only show once the host's files are where they belong.
        for _ in 0..3 {
            let broken = broken(api, container).await.map_err(explain)?;
            if broken.is_empty() {
                return Ok(());
            }
            tracing::warn!(container, ?broken, "replacing files that Docker can't use");
            replace(api, container, &broken).await?;
        }
        Err(Failure::Explained(
            "Something in this sandbox replaced files that Docker needs to start it, and they \
             can't be repaired. Reset the sandbox."
                .into(),
        ))
    };
    let stuck = |_| Failure::Explained("Docker isn't answering.".into());
    timeout(ANSWER_TIMEOUT, repair).await.map_err(stuck)?
}

async fn replace(api: &Api, container: &str, broken: &[&str]) -> Result<(), Failure> {
    let mut archive = tar::Builder::new(Vec::new());
    for path in broken {
        let known = names::ROOT_FILES.iter().find(|(one, _)| one == path);
        let contents = match known {
            Some((_, complete)) => complete(&[]).context("no contents")?,
            None => Vec::new(),
        };
        add(&mut archive, &path[1..], 0, Some(&contents))?;
    }
    let into = UploadToContainerOptions {
        path: "/".into(),
        ..Default::default()
    };
    // Also replaces a folder or a link with this name.
    let archive = body_full(archive.into_inner()?.into());
    let saved = api.upload_to_container(container, Some(into), archive);
    saved.await.map_err(explain)
}

/// How large the host's own files in containers are.
#[derive(Default)]
pub struct Hidden {
    sizes: Mutex<HashMap<String, Size>>,
}

#[derive(Clone, Copy)]
struct Size {
    bytes: u64,
    /// Whether anything could change them since.
    ran: bool,
}

impl Hidden {
    fn sizes(&self) -> MutexGuard<'_, HashMap<String, Size>> {
        self.sizes.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn forget(&self, container: &str) {
        self.sizes().remove(container);
    }

    /// Where the worker can't see Docker's folder, such as on a Mac, it only learns them once the
    /// container has stopped. While that runs, it must not ask Docker about files in it.
    pub async fn bytes(&self, api: &Api, container: &str, runs: bool) -> u64 {
        let last = self.sizes().get(container).copied();
        if let Some(last) = last
            && !last.ran
            && !runs
        {
            return last.bytes;
        }
        let measure = async {
            let found = api.inspect_container(container, None::<InspectContainerOptions>);
            let found = found.await?;
            let paths = [
                found.hosts_path,
                found.hostname_path,
                found.resolv_conf_path,
            ];
            if let Some(bytes) = on_disk(&paths).await {
                return Ok(Some(bytes));
            }
            if runs {
                return Ok(None);
            }
            // Only once, because Docker has to mount its files for that, and Linux writes everything
            // to the disk when they go away again.
            let mut bytes = 0_u64;
            for path in OF_HOST {
                let found = stat(api, container, path).await?;
                bytes = bytes.saturating_add(found.map_or(0, |found| found.size.unsigned_abs()));
            }
            Ok::<_, Error>(Some(bytes))
        };
        match timeout(MEASURE_TIMEOUT, measure).await {
            Ok(Ok(Some(bytes))) => {
                let size = Size { bytes, ran: runs };
                self.sizes().insert(container.into(), size);
                return bytes;
            }
            Ok(Ok(None)) => {
                // They may grow now.
                if let Some(size) = self.sizes().get_mut(container) {
                    size.ran = true;
                }
            }
            failed => tracing::debug!(container, ?failed, "can't measure the host's files in it"),
        }
        last.map_or(0, |last| last.bytes)
    }
}

/// What files take on this computer, if all of them are here. Nobody in a container can replace
/// them, but their size can be any number without taking room.
async fn on_disk(paths: &[Option<String>]) -> Option<u64> {
    let mut bytes = 0_u64;
    for path in paths {
        let path = Path::new(path.as_deref()?);
        let found = tokio::fs::symlink_metadata(path).await.ok()?;
        bytes = bytes.saturating_add(found.blocks().saturating_mul(512));
    }
    Some(bytes)
}

#[cfg(test)]
mod tests {
    use bollard::models::SystemVersionComponents;

    use super::*;

    #[test]
    fn only_small_ordinary_files_are_for_docker() {
        let is_fine = |file_mode, size, link_target: &str| {
            is_small_file(&PathStatResponse {
                name: "passwd".into(),
                size,
                file_mode,
                modification_time: None,
                link_target: link_target.into(),
            })
        };
        assert!(is_fine(0o644, 1000, ""));
        // With the marks for other users' rights, which change nothing here.
        assert!(is_fine(
            0o600 | 1 << 23 | 1 << 22 | 1 << 20,
            LARGEST_USERS,
            ""
        ));
        assert!(!is_fine(0o644, LARGEST_USERS + 1, ""));
        assert!(!is_fine(0o644, 10, "/etc/other"));
        // A folder, a link, a device, a pipe, a socket, a terminal and something unknown, in Go's numbers.
        for bit in [31, 27, 26, 25, 24, 21, 19] {
            assert!(!is_fine(0o644 | 1 << bit, 0, ""), "{bit}");
        }
    }

    #[test]
    fn root_needs_a_docker_without_known_ways_out() {
        let docker = |runc: Option<&str>, version: &str| SystemVersion {
            version: Some(version.into()),
            components: runc.map(|version| {
                vec![SystemVersionComponents {
                    name: "runc".into(),
                    version: version.into(),
                    ..Default::default()
                }]
            }),
            ..Default::default()
        };
        for fine in [
            "1.1.12",
            "1.2.5",
            "v1.4.0",
            "1.1.12-0ubuntu3",
            "1.3.0-rc.1",
            "2.0",
        ] {
            assert_eq!(problem(&docker(Some(fine), "28.1.1")), None, "{fine}");
        }
        for old in ["1.1.11", "1.1.5+ds1", "1.0.0-rc95", "", "N/A", "1"] {
            let problem = problem(&docker(Some(old), "28.1.1")).unwrap();
            assert!(problem.contains("Update Docker"), "{problem}");
        }
        assert!(problem(&docker(None, "28.1.1")).is_some());
        let old = problem(&docker(Some("1.2.5"), "20.10.8")).unwrap();
        assert!(old.contains("has Docker 20.10.8,"), "{old}");
        assert_eq!(problem(&docker(Some("1.2.5"), "20.10.9")), None);
        for fine in ["29.10.1", "29.10.2", "30.0.0-rc.1"] {
            assert_eq!(warning(&docker(None, fine)), None, "{fine}");
            assert_eq!(problem_with_user(&docker(None, fine)), None, "{fine}");
        }
        // The last one is Debian's.
        for old in [
            "29.10.0",
            "29.9.3",
            "28.1.1",
            "20.10.21",
            "dev",
            "26.1.5+dfsg1",
        ] {
            let warning = warning(&docker(None, old)).unwrap();
            assert!(warning.contains(&format!("Docker {old},")), "{warning}");
            assert!(
                warning.contains("only Docker 29.10.1 or newer"),
                "{warning}"
            );
            assert!(problem_with_user(&docker(None, old)).is_some(), "{old}");
        }
        // Once a container has root. Without a choice, it needs one that would give it by itself.
        for (runc, version, by_itself, anyway) in [
            ("1.5.3", "29.10.1", true, true),
            ("1.5.3", "29.10.0", false, true),
            ("1.2.5", "dev", false, true),
            ("1.1.11", "29.10.1", false, false),
            ("1.2.5", "20.10.8", false, false),
        ] {
            let docker = docker(Some(runc), version);
            assert_eq!(refusal(&docker, false).is_none(), by_itself, "{version}");
            assert_eq!(refusal(&docker, true).is_none(), anyway, "{version}");
        }
    }

    #[test]
    fn hides_more_than_docker_and_never_less() {
        let docker = || Some(vec!["/proc/kcore".to_owned(), "/sys/firmware".into()]);
        let hidden = hidden_paths(docker()).unwrap();
        assert_eq!(hidden[..2], ["/proc/kcore", "/sys/firmware"]);
        assert_eq!(hidden[2..], ALSO_HIDDEN);
        // Again changes nothing, and without Docker's list, there is nothing to add to.
        assert_eq!(hidden_paths(Some(hidden)), None);
        assert_eq!(hidden_paths(None), None);
        assert_eq!(hidden_paths(Some(Vec::new())), None);
    }

    #[tokio::test]
    async fn counts_what_files_take_and_not_what_they_claim() {
        let folder = tempfile::tempdir().unwrap();
        let path = |name: &str| Some(folder.path().join(name).display().to_string());
        std::fs::write(path("hosts").unwrap(), vec![1; 1_000_000]).unwrap();
        let huge = std::fs::File::create(path("hostname").unwrap()).unwrap();
        huge.set_len(1 << 40).unwrap();
        let bytes = on_disk(&[path("hosts"), path("hostname")]).await.unwrap();
        assert!((1_000_000..2_000_000).contains(&bytes), "{bytes}");
        assert_eq!(on_disk(&[path("hosts"), path("gone")]).await, None);
        assert_eq!(on_disk(&[path("hosts"), None]).await, None);
    }
}
