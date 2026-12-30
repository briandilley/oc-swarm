//! Containers where programs run as root, so that agents can install what they need. Root in there
//! can change every file of its container, also those that Docker reads outside of it. So this
//! looks at them first.

use std::{
    collections::HashMap,
    sync::{Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use anyhow::Context;
use bollard::{
    Docker as Api, body_full, container::PathStatResponse, errors::Error, exec::CreateExecOptions,
    models::ContainerSummary, query_parameters::UploadToContainerOptions,
};
use swarm_protocol::names;
use tokio::time::{Instant, sleep, timeout};

use super::{ANSWER_TIMEOUT, MEASURE_TIMEOUT, add, attach, explain, stat};
use crate::backend::{Failure, Io};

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

/// Docker reads both on the host, to look up the user of whatever starts in a container.
const USERS: [&str; 2] = ["/etc/passwd", "/etc/group"];
/// Docker itself has no limit. Even with thousands of users they are smaller.
const LARGEST_USERS: i64 = 1024 * 1024;
/// These are files of the host in every container, so Docker doesn't count them as its own.
const OF_HOST: [&str; 3] = ["/etc/hosts", "/etc/hostname", "/etc/resolv.conf"];
/// What Docker sets in the mode of a file for a folder, link, pipe, device and so on.
const NOT_A_FILE: u32 = 0x8f28_0000;

/// Less than whoever waits for the helper does. Usually it takes a tenth of a second.
const START_TIMEOUT: Duration = Duration::from_secs(15);
const START_PAUSE: Duration = Duration::from_millis(20);
/// After Docker took too long once. Twice as long after each further time.
const FIRST_PAUSE: Duration = Duration::from_secs(60);
const LONGEST_PAUSE: Duration = Duration::from_secs(16 * 60);
const FORGET_AFTER: Duration = Duration::from_secs(60 * 60);

const TOO_LATE: &str = "Docker couldn't start anything in this sandbox in time. The worker tries \
     again in a few minutes at the latest. If that doesn't help, stop the sandbox and start it \
     again.";

/// Whether everything in a container runs as root.
pub fn is_root(container: &ContainerSummary) -> bool {
    is_marked(container.labels.as_ref())
}

pub fn is_marked(labels: Option<&HashMap<String, String>>) -> bool {
    labels.is_some_and(|labels| labels.get(ROOT).is_some_and(|value| value == "1"))
}

/// Starts our helper in containers, one that blocks Docker less and less often.
#[derive(Default)]
pub struct Starts {
    /// The containers where Docker took too long, by its own ID.
    late: Mutex<HashMap<String, Late>>,
}

#[derive(Clone, Copy)]
struct Late {
    times: u32,
    last: Instant,
}

impl Late {
    fn pause(self) -> Duration {
        let more = 2_u32.saturating_pow(self.times.saturating_sub(1));
        FIRST_PAUSE.saturating_mul(more).min(LONGEST_PAUSE)
    }
}

impl Starts {
    fn late(&self) -> MutexGuard<'_, HashMap<String, Late>> {
        self.late.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn forget(&self, container: &str) {
        self.late().remove(container);
    }

    fn is_paused(&self, container: &str) -> bool {
        let mut late = self.late();
        late.retain(|_, one| one.last.elapsed() < FORGET_AFTER);
        late.get(container)
            .is_some_and(|one| one.last.elapsed() < one.pause())
    }

    fn note_late(&self, container: &str) {
        let last = Instant::now();
        let mut late = self.late();
        let one = late
            .entry(container.into())
            .or_insert(Late { times: 0, last });
        *one = Late {
            times: one.times + 1,
            last,
        };
    }

    /// Runs our helper in a container, and connects to its input and output.
    ///
    /// Someone in there can still put a pipe in place of a file between the look at it and
    /// Docker's own, and then a part of Docker waits for good. So this never waits long, and
    /// doesn't try again and again.
    pub async fn helper(
        &self,
        api: &Api,
        container: &str,
        as_root: bool,
        run: CreateExecOptions<String>,
    ) -> Result<Box<dyn Io>, Failure> {
        let late = || Failure::Explained(TOO_LATE.into());
        if as_root {
            if self.is_paused(container) {
                return Err(late());
            }
            let found = timeout(ANSWER_TIMEOUT, broken(api, container)).await;
            let found = found.map_err(|_| Failure::Explained("Docker isn't answering.".into()))?;
            if let [path, ..] = found.map_err(explain)?.as_slice() {
                return Err(Failure::Explained(format!(
                    "Something in this sandbox replaced its {path} with what Docker can't use. So \
                     nothing can start in it any more. Stop the sandbox and start it again, which \
                     makes a new file."
                )));
            }
        }
        let start = async {
            let (id, io) = attach(api, container, run).await?;
            if !as_root {
                return Ok(io);
            }
            // Docker says yes before it reads the files.
            loop {
                let started = api.inspect_exec(&id).await.map_err(explain)?;
                if started.pid.unwrap_or_default() > 0 || started.exit_code.is_some() {
                    return Ok(io);
                }
                sleep(START_PAUSE).await;
            }
        };
        timeout(START_TIMEOUT, start).await.unwrap_or_else(|_| {
            if as_root {
                tracing::warn!(container, "Docker didn't start the helper in time");
                self.note_late(container);
            }
            Err(late())
        })
    }
}

/// Which of the files that Docker reads aren't small ordinary ones. It gets on without a file.
async fn broken(api: &Api, container: &str) -> Result<Vec<&'static str>, Error> {
    let mut broken = Vec::new();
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
        let broken = broken(api, container).await.map_err(explain)?;
        if broken.is_empty() {
            return Ok(());
        }
        tracing::warn!(container, ?broken, "replacing files that Docker can't use");
        let mut archive = tar::Builder::new(Vec::new());
        for (path, complete) in names::ROOT_FILES {
            if broken.contains(&path) {
                let contents = complete(&[]).context("no contents")?;
                add(&mut archive, &path[1..], 0, Some(&contents))?;
            }
        }
        let into = UploadToContainerOptions {
            path: "/".into(),
            ..Default::default()
        };
        // Also replaces a folder or a link with this name.
        let archive = body_full(archive.into_inner()?.into());
        let saved = api.upload_to_container(container, Some(into), archive);
        saved.await.map_err(explain)
    };
    let stuck = |_| Failure::Explained("Docker isn't answering.".into());
    timeout(ANSWER_TIMEOUT, repair).await.map_err(stuck)?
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

    /// Those of one that is stopped only once. Docker has to mount its files for that, and Linux
    /// writes everything to the disk when they go away again.
    pub async fn bytes(&self, api: &Api, container: &str, runs: bool) -> u64 {
        let last = self.sizes().get(container).copied();
        if let Some(last) = last
            && !last.ran
            && !runs
        {
            return last.bytes;
        }
        let measure = async {
            let mut bytes = 0;
            for path in OF_HOST {
                let found = stat(api, container, path).await?;
                bytes += found.map_or(0, |found| found.size.unsigned_abs());
            }
            Ok::<_, Error>(bytes)
        };
        match timeout(MEASURE_TIMEOUT, measure).await {
            Ok(Ok(bytes)) => {
                let size = Size { bytes, ran: runs };
                self.sizes().insert(container.into(), size);
                bytes
            }
            failed => {
                tracing::debug!(container, ?failed, "can't measure the host's files in it");
                last.map_or(0, |last| last.bytes)
            }
        }
    }
}

#[cfg(test)]
mod tests {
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

    #[tokio::test(start_paused = true)]
    async fn waits_longer_each_time_that_docker_is_late() {
        let starts = Starts::default();
        let minute = Duration::from_secs(60);
        assert!(!starts.is_paused("one"));
        for minutes in [1, 2, 4, 8, 16, 16] {
            starts.note_late("one");
            tokio::time::advance(minutes * minute - Duration::from_secs(1)).await;
            assert!(starts.is_paused("one"), "after {minutes} minutes");
            assert!(!starts.is_paused("other"));
            tokio::time::advance(Duration::from_secs(1)).await;
            assert!(!starts.is_paused("one"), "after {minutes} minutes");
        }
        tokio::time::advance(FORGET_AFTER).await;
        assert!(!starts.is_paused("one"));
        starts.note_late("one");
        tokio::time::advance(minute).await;
        assert!(!starts.is_paused("one"));
    }
}
