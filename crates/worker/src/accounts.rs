//! Makes sandboxes directly on this host. Each one has an account of its own there, and shares
//! everything else with the computer. Only root can make accounts, so a small program with root rights
//! does that, see `crates/accounts/README.md`. Everything in a sandbox ends with this worker.

mod program;
mod relay;

use std::{
    collections::HashMap,
    fs, io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use anyhow::{Context, anyhow, ensure};
use async_trait::async_trait;
pub use program::SOCKET;
use program::{Account, LONGEST_LOOK, Program, Size, Stage, too_slow};
use relay::Relay;
use swarm_protocol::{
    GIT_SETTINGS, SANDBOX_CONNECTIONS, SANDBOX_REQUESTS,
    streams::{self, End},
    v1::{
        AskFolders, HelperReply, HelperRequest, Limits, NetworkKind, helper_reply, helper_request,
    },
};
use tokio::{
    sync,
    task::JoinSet,
    time::{Instant, timeout},
};

use crate::{
    backend::{
        About, Activity, Backend, Condition, Failure, Folders, Found, Io, NormalNetwork, Programs,
        Readiness, Spec, System,
    },
    links::NOT_RUNNING,
    notes::{self, Notes, made, may_have_run},
};

/// Where Linux says what each running sandbox uses.
const GROUPS: &str = "/sys/fs/cgroup/swarm.slice/swarm-sandboxes.slice";
/// The same as in a container.
const MOST_PROCESSES: u32 = 2048;
const LEAST_MEMORY_MB: u32 = 64;
/// Asking runs a program with root rights, so it isn't done at each look.
const ASK_EVERY: Duration = Duration::from_secs(60);
const LONGEST_ANSWER: Duration = Duration::from_secs(20);

const ONLY_NORMAL: &str = "Sandboxes directly on the host always have the normal network. An \
     administrator has to allow that for this machine.";
/// What owners then read.
const FILES_ARE_GONE: &str = "This sandbox's account is gone from its host, along with its files. \
     Delete the sandbox.";
const DELETING: &str =
    "Deleting this sandbox was interrupted, so files are missing. Delete it again.";

#[cfg(target_arch = "x86_64")]
const PROCESSOR: &str = "x86_64";
#[cfg(not(target_arch = "x86_64"))]
const PROCESSOR: &str = "aarch64";

/// The program knows neither hosts nor owners. So that is noted here, before it makes an account.
/// Whatever isn't noted here belongs to another host, or to somebody else on this computer.
pub struct Accounts {
    notes: Notes,
    program: Program,
    programs: Programs,
    running: Mutex<HashMap<String, Arc<Relay>>>,
    /// Locked while asking, so that only one asks.
    asked: sync::Mutex<Option<Instant>>,
    /// As of then.
    known: Mutex<HashMap<String, Account>>,
    checks: sync::Mutex<Checks>,
}

/// What all sandboxes may use together, and what an administrator should know about the accounts.
type Checked = (Limits, Option<String>);

/// Whether sandboxes could start here. Finding that out can take half a minute on a busy host, so it
/// goes on after `readiness` has answered.
#[derive(Default)]
struct Checks {
    /// At most one.
    running: JoinSet<Result<Checked, Failure>>,
    /// When the last one ended, and what it found or what is wrong.
    last: Option<(Instant, Result<Checked, String>)>,
}

impl Accounts {
    /// Only ever touches sandboxes it made for this host.
    pub fn new(folder: PathBuf, host: &str, socket: &Path, helpers: Vec<PathBuf>) -> Self {
        let notes = Notes::new(folder, host);
        if let Err(error) = notes.finish_removing() {
            tracing::warn!(%error, "can't remove what is left of old sandboxes");
        }
        Self {
            notes,
            program: Program::at(socket),
            programs: Programs(helpers),
            running: Mutex::default(),
            asked: sync::Mutex::default(),
            known: Mutex::default(),
            checks: sync::Mutex::default(),
        }
    }

    /// Nothing if it isn't running.
    fn relay(&self, id: &str) -> Option<Arc<Relay>> {
        let mut running = self.running.lock().unwrap_or_else(PoisonError::into_inner);
        running.retain(|_, one| !one.has_ended());
        running.get(id).cloned()
    }

    /// Ends its helper. Everything else in there ends soon after that.
    fn let_go(&self, id: &str) {
        let mut running = self.running.lock().unwrap_or_else(PoisonError::into_inner);
        running.remove(id);
    }

    fn known(&self) -> MutexGuard<'_, HashMap<String, Account>> {
        self.known.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn account(&self, id: &str) -> Option<Account> {
        self.known().get(id).cloned()
    }

    /// Learns about the accounts, unless that was only just done.
    async fn look(&self) -> Result<(), Failure> {
        let mut asked = self.asked.lock().await;
        if asked.is_some_and(|asked| asked.elapsed() < ASK_EVERY) {
            return Ok(());
        }
        *asked = None;
        let found = self.program.list().await?;
        *self.known() = found;
        *asked = Some(Instant::now());
        Ok(())
    }

    /// The same, after something has changed.
    async fn look_again(&self) -> Result<(), Failure> {
        *self.asked.lock().await = None;
        self.look().await
    }

    /// Whether sandboxes could start, unless that was fine only just now.
    async fn try_limits(&self) -> Result<Checked, Failure> {
        let Checks { running, last } = &mut *self.checks.lock().await;
        if running.is_empty() {
            if let Some((ended, Ok(checked))) = last
                && ended.elapsed() < ASK_EVERY
            {
                return Ok(checked.clone());
            }
            let program = self.program.clone();
            running.spawn(async move { program.check().await });
        }
        if let Ok(Some(Ok(answer))) = timeout(LONGEST_LOOK, running.join_next()).await {
            let answer = answer.map_err(|failure| failure.describe());
            *last = Some((Instant::now(), answer));
        }
        // If it still runs, what the one before said counts.
        match last {
            Some((_, answer)) => answer.clone().map_err(Failure::Explained),
            None => Err(too_slow()),
        }
    }

    /// The accounts of this host's sandboxes. If the program doesn't answer, `readiness` says that,
    /// and what it said before still counts, so that sandboxes that run stay usable.
    async fn look_or_remember(&self) -> Result<(), Failure> {
        match self.look().await {
            Err(failure) if self.known().is_empty() => Err(failure),
            _ => Ok(()),
        }
    }

    async fn run(&self, id: &str, folder: &Path) -> Result<(), Failure> {
        let made = made(folder)?;
        let account = match self.account(id) {
            Some(account) => account,
            None => {
                self.look_again().await?;
                let account = self.account(id);
                account.ok_or_else(|| Failure::Explained(FILES_ARE_GONE.into()))?
            }
        };
        if account.stage == Stage::Deleting {
            return Err(Failure::Explained(DELETING.into()));
        }
        let [helper, search] = self.programs.read(System::HOST, PROCESSOR)?;
        let size = Size {
            memory_mb: made.memory_mb,
            processes: MOST_PROCESSES,
            percent: made.cpu_millis.div_ceil(10).max(1),
        };
        let files = [helper, search, GIT_SETTINGS.into()];
        let relay = Relay::new(self.program.start(id, &size, &files).await?);
        self.check(&relay, &account).await?;
        let mut running = self.running.lock().unwrap_or_else(PoisonError::into_inner);
        running.insert(id.into(), Arc::new(relay));
        Ok(())
    }

    /// The program says that it worked just before the helper runs. So only the helper can say
    /// whether it does. Nothing else runs in there yet.
    async fn check(&self, relay: &Relay, account: &Account) -> Result<(), Failure> {
        let end = End::Near(SANDBOX_REQUESTS, SANDBOX_CONNECTIONS);
        let (opener, connection) = streams::connect(relay.connect(), end, streams::refuse);
        let ask = async {
            let mut stream = opener.open().await.ok()?;
            let ask = HelperRequest {
                body: Some(helper_request::Body::AskFolders(AskFolders {})),
            };
            streams::write(&mut stream, &ask).await.ok()?;
            streams::read::<HelperReply>(&mut stream).await.ok()?.body
        };
        let answer = tokio::select! {
            answer = timeout(LONGEST_ANSWER, ask) => answer.ok().flatten(),
            () = connection => None,
        };
        let expected = folders(account);
        match answer {
            Some(helper_reply::Body::Folders(found))
                if (&found.workspace, &found.home, &found.programs)
                    == (&expected.workspace, &expected.home, &expected.programs) =>
            {
                Ok(())
            }
            Some(other) => Err(anyhow!("a new sandbox has an unusual answer: {other:?}").into()),
            None => Err(Failure::Explained(format!(
                "This sandbox ended right after it had started. An administrator can find the \
                 reason on the host with: journalctl -u swarm-{}",
                account.number
            ))),
        }
    }
}

fn folders(account: &Account) -> Folders {
    let within = |name: &str| format!("{}/{name}", account.folder);
    Folders {
        workspace: within("workspace"),
        home: within("home"),
        programs: within("programs"),
    }
}

/// Exists for as long as anything runs in the sandbox.
fn group(number: u32) -> PathBuf {
    Path::new(GROUPS).join(format!("swarm-{number}.service"))
}

/// Nothing if it has just ended.
fn activity(group: &Path) -> anyhow::Result<Option<Activity>> {
    let read = |name: &str| match fs::read_to_string(group.join(name)) {
        Ok(text) => Ok(Some(text)),
        // The second one is what Linux says while it removes the group.
        Err(error)
            if error.kind() == io::ErrorKind::NotFound
                || error.raw_os_error() == Some(rustix::io::Errno::NODEV.raw_os_error()) =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
    };
    let (Some(cpu), Some(memory), Some(details)) = (
        read("cpu.stat")?,
        read("memory.current")?,
        read("memory.stat")?,
    ) else {
        return Ok(None);
    };
    let used = memory.trim().parse::<u64>()?;
    Ok(Some(Activity {
        cpu_time: Duration::from_micros(value(&cpu, "usage_usec")?),
        memory_bytes: used.saturating_sub(value(&details, "inactive_file")?),
    }))
}

/// Finds a line such as `usage_usec 1234`.
fn value(text: &str, name: &str) -> anyhow::Result<u64> {
    let mut lines = text.lines().filter_map(|line| line.split_once(' '));
    let found = lines.find(|(key, _)| *key == name);
    let (_, value) = found.with_context(|| format!("Linux doesn't say {name}"))?;
    Ok(value.parse()?)
}

#[async_trait]
impl Backend for Accounts {
    fn about(&self) -> About {
        About {
            label: "Directly on the host",
            systems: match System::HOST {
                System::Linux => &["linux"],
                System::MacOs => &["macos"],
            },
            containers: false,
            least_memory_mb: LEAST_MEMORY_MB,
            networks: &[NetworkKind::Normal],
        }
    }

    async fn readiness(&self) -> Readiness {
        if cfg!(not(target_os = "linux")) {
            let problem = "Sandboxes directly on the host need Linux for now.";
            return Readiness {
                problem: Some(problem.into()),
                ..Default::default()
            };
        }
        // At the same time, because each may take almost as long as this may.
        let (accounts, limits) = tokio::join!(self.look(), self.try_limits());
        let (most, used_up, problem) = match accounts.and(limits) {
            Ok((limits, used_up)) => (Some(limits), used_up, None),
            Err(failure) => (None, None, Some(failure.describe())),
        };
        Readiness {
            problem,
            warning: used_up.or_else(numbers_warning),
            most,
            normal_network: NormalNetwork::default(),
            ..Default::default()
        }
    }

    async fn list(&self) -> Result<Vec<Found>, Failure> {
        let ids = self.notes.ids()?;
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        self.look_or_remember().await?;
        let mut all = Vec::new();
        for id in ids {
            let folder = self.notes.of(&id)?;
            let made = made(&folder)?;
            let account = self.account(&id);
            let is_running = self.relay(&id).is_some();
            let condition = if is_running {
                Condition::Running
            } else if !may_have_run(&folder) {
                Condition::Incomplete
            } else if account
                .as_ref()
                .is_some_and(|one| group(one.number).exists())
            {
                // Perhaps left behind by an earlier worker.
                Condition::Stopping
            } else {
                Condition::Stopped
            };
            let problem = match account.map(|account| account.stage) {
                _ if condition == Condition::Incomplete => None,
                None => Some(FILES_ARE_GONE),
                Some(Stage::Deleting) => Some(DELETING),
                Some(_) => None,
            };
            all.push(Found {
                id,
                owner: made.owner,
                machine: made.machine,
                condition,
                network: if is_running {
                    NetworkKind::Normal
                } else {
                    NetworkKind::Unspecified
                },
                problem,
            });
        }
        Ok(all)
    }

    async fn create(&self, sandbox: &Spec) -> Result<(), Failure> {
        let refuse = |problem: String| Err(Failure::Explained(problem));
        if !sandbox.image.is_empty() {
            return refuse(format!(
                "Sandboxes directly on the host don't use images, but this machine has {}.",
                sandbox.image
            ));
        }
        if sandbox.network != NetworkKind::Normal {
            return refuse(ONLY_NORMAL.into());
        }
        if sandbox.memory_mb < LEAST_MEMORY_MB {
            return refuse(format!(
                "A sandbox directly on the host needs at least {LEAST_MEMORY_MB} MB of memory."
            ));
        }
        ensure_not_daemon(sandbox)?;
        let folder = self.notes.add(sandbox)?;
        self.program.make(&sandbox.id, &sandbox.owner).await?;
        self.look_again().await?;
        let first = notes::first_start(&folder)?;
        self.run(&sandbox.id, &folder).await?;
        first.succeeded();
        Ok(())
    }

    async fn start(&self, id: &str, network: NetworkKind) -> Result<(), Failure> {
        let folder = self.notes.existing(id)?;
        if network != NetworkKind::Normal {
            return Err(Failure::Explained(ONLY_NORMAL.into()));
        }
        if self.relay(id).is_some() {
            return Ok(());
        }
        self.run(id, &folder).await
    }

    async fn stop(&self, id: &str) -> Result<(), Failure> {
        self.notes.existing(id)?;
        self.let_go(id);
        self.program.stop(id).await
    }

    async fn delete(&self, id: &str) -> Result<(), Failure> {
        let Ok(folder) = self.notes.existing(id) else {
            return Ok(());
        };
        self.let_go(id);
        self.program.delete(id).await?;
        self.known().remove(id);
        Ok(notes::remove(&folder)?)
    }

    async fn connect(&self, id: &str) -> Result<Box<dyn Io>, Failure> {
        self.notes.existing(id)?;
        match self.relay(id) {
            Some(relay) => Ok(Box::new(relay.connect())),
            None => Err(Failure::Explained(NOT_RUNNING.into())),
        }
    }

    /// Only asked about those that have been listed.
    fn folders(&self, id: &str) -> Folders {
        self.account(id).as_ref().map(folders).unwrap_or_default()
    }

    async fn activity(&self) -> Result<HashMap<String, Option<Activity>>, Failure> {
        let mut all = HashMap::new();
        for Found { id, condition, .. } in self.list().await? {
            let account = self.account(&id);
            let running = account.filter(|_| condition == Condition::Running);
            let used = running.map(|one| activity(&group(one.number)));
            all.insert(id, used.transpose()?.flatten());
        }
        Ok(all)
    }

    async fn disk_use(&self) -> Result<HashMap<String, u64>, Failure> {
        let ids = self.notes.ids()?;
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        let mut all = self.program.measure().await?;
        all.retain(|id, _| ids.contains(id));
        Ok(all)
    }
}

/// Those come as container images, so the keeper never asks for one here.
fn ensure_not_daemon(sandbox: &Spec) -> anyhow::Result<()> {
    ensure!(
        !sandbox.daemon,
        "agent daemons can't run directly on a host"
    );
    Ok(())
}

/// The program only knows the ranges of numbers for containers that are in files.
fn numbers_warning() -> Option<String> {
    let sources = fs::read_to_string("/etc/nsswitch.conf").ok()?;
    names_subid(&sources).then(|| {
        "This host gets numbers for people's containers from a directory service (subid in \
         /etc/nsswitch.conf). Make sure that it gives out none from 70000 to 99999. Otherwise those \
         people could open files of sandboxes."
            .into()
    })
}

fn names_subid(sources: &str) -> bool {
    let mut lines = sources.lines().map(|line| line.split('#').next());
    lines.any(|line| {
        let (key, from) = line
            .and_then(|line| line.split_once(':'))
            .unwrap_or_default();
        key.trim() == "subid" && from.split_whitespace().any(|from| from != "files")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn warns_about_numbers_that_the_program_does_not_see() {
        assert!(names_subid("passwd: files\nsubid: sss\n"));
        assert!(names_subid(" subid:\tfiles sss # both"));
        for fine in [
            "",
            "passwd: files sss",
            "# subid: sss",
            "subid: files",
            "subid",
        ] {
            assert!(!names_subid(fine), "{fine}");
        }
    }

    #[test]
    fn reads_what_a_sandbox_uses() {
        let folder = tempfile::tempdir().unwrap();
        let write = |name: &str, text: &str| fs::write(folder.path().join(name), text).unwrap();
        assert!(activity(folder.path()).unwrap().is_none());
        write("cpu.stat", "usage_usec 2500000\nuser_usec 1\n");
        write("memory.current", "5000\n");
        write("memory.stat", "anon 1\nfile 3000\ninactive_file 2000\n");
        let used = activity(folder.path()).unwrap().unwrap();
        assert_eq!(used.cpu_time, Duration::from_millis(2500));
        assert_eq!(used.memory_bytes, 3000);
        write("memory.stat", "anon 1\n");
        assert!(activity(folder.path()).is_err());
    }
}
