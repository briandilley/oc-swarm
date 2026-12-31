//! What every way of making sandboxes has in common. To add one, implement
//! [`Backend`] and run it through the shared tests in `tests/backends.rs`. There is only
//! one of each for a host, so a backend may keep track of what it runs.

use std::{
    collections::HashMap,
    fs,
    ops::RangeInclusive,
    path::PathBuf,
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use anyhow::Context;
use async_trait::async_trait;
use swarm_protocol::{
    PROXY_PORT, WORKSPACE,
    streams::Stream,
    v1::{Limits, NetworkKind},
};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    sync::mpsc,
};

use crate::{claude::Checked, network::Network};

#[async_trait]
pub trait Backend: Send + Sync {
    fn about(&self) -> About;

    /// Whether it can be used right now. Asked every few seconds, so this has to be
    /// quick.
    async fn readiness(&self) -> Readiness;

    /// Every sandbox this host made here, whatever state it is in.
    async fn list(&self) -> Result<Vec<Found>, Failure>;

    /// Creates a sandbox and starts it. After a failure, whatever it left behind
    /// is listed as [`Condition::Incomplete`]. One that somebody may have used never is, even
    /// if the worker or the whole computer ends at any moment.
    async fn create(&self, sandbox: &Spec) -> Result<(), Failure>;

    /// Starts a stopped sandbox with its files as they were, and with this network
    /// whatever it had before. Does nothing if it is already running.
    async fn start(&self, id: &str, network: NetworkKind) -> Result<(), Failure>;

    /// Gives a sandbox another size, if it has one of these. While it runs, it never gets less
    /// memory, because that could end what uses it. Only agent daemons change.
    async fn resize(&self, _id: &str, _cpu_millis: u32, _memory_mb: u32) -> Result<(), Failure> {
        Ok(())
    }

    /// Ends everything running in a sandbox and keeps its files. Closes its network first.
    /// Does nothing if it is already stopped. Can take minutes if there is much left to save.
    async fn stop(&self, id: &str) -> Result<(), Failure>;

    /// Removes a sandbox and its files. Does nothing if there isn't one.
    async fn delete(&self, id: &str) -> Result<(), Failure>;

    /// Starts the helper's `serve` mode in a running sandbox and connects to its
    /// input and output. Dropping the connection ends that helper.
    async fn connect(&self, id: &str) -> Result<Box<dyn Io>, Failure>;

    /// Where things are inside a sandbox. Stays the same for as long as it exists, because its
    /// sessions remember that.
    fn folders(&self, _id: &str) -> Folders {
        Folders::default()
    }

    /// What programs in a running sandbox connect to without the proxy, one stream for each
    /// connection. Until someone asks, and once this is dropped, they can't. Returns nothing if
    /// they only have the proxy.
    async fn connections(&self, _id: &str) -> Result<Option<mpsc::Receiver<Stream>>, Failure> {
        Ok(None)
    }

    /// What an agent daemon runs with, unless Node is in its image.
    async fn node(&self, _id: &str) -> Result<Option<OwnNode>, Failure> {
        Ok(None)
    }

    /// Runs a program for agent daemons once, with its own check. It gets a place like a daemon's,
    /// but an empty one without any network, and nothing of it stays, also if this is dropped. Only
    /// fails if that says nothing about the program. Only asked of what uses container images.
    async fn try_program(&self, _program: &[u8]) -> Result<Tried, Failure> {
        Err(anyhow::anyhow!("this can't run programs for agents").into())
    }

    /// Runs an administrator's script once in an image, and keeps the result for sandboxes. `tell` hears
    /// how far that is. The script only reaches the internet, through `network` if it has the proxy.
    /// Nothing of an unfinished one stays, also if this is dropped. Only fails if that says nothing about
    /// the script. Only asked of what uses container images, like the two below.
    async fn set_up(
        &self,
        _order: &Order,
        _network: &Arc<Network>,
        _tell: &(dyn Fn(Stage) + Send + Sync),
    ) -> Result<Outcome, Failure> {
        Err(anyhow::anyhow!("this can't set up images").into())
    }

    /// All results that this host still has. The first time, this also has removed what an earlier worker
    /// left in the middle of its work.
    async fn results(&self) -> Result<Vec<Prepared>, Failure> {
        Ok(Vec::new())
    }

    /// Never removes one that a sandbox was made from, and nothing that somebody else made from it.
    async fn remove_result(&self, _result: &Prepared) -> Result<(), Failure> {
        Ok(())
    }

    /// What each sandbox is doing, or nothing for those that aren't running.
    async fn activity(&self) -> Result<HashMap<String, Option<Activity>>, Failure>;

    /// How many bytes each sandbox takes on disk besides its image. Can be slow.
    async fn disk_use(&self) -> Result<HashMap<String, u64>, Failure>;

    /// Why sandboxes that have the normal network now have to lose it, if so. Only says
    /// what it knows already.
    fn refuses_normal_network(&self) -> Option<String> {
        None
    }
}

/// What administrators choose from.
pub struct About {
    pub label: &'static str,
    /// The systems that can run inside: `linux`, `windows` or `macos`.
    pub systems: &'static [&'static str],
    /// Whether it uses container images from registries.
    pub containers: bool,
    /// What an agent daemon runs on here, if one can. It only has the proxy, whatever `networks` says.
    pub agents: Option<System>,
    /// The least that a sandbox works with.
    pub least_memory_mb: u32,
    /// What it can give a sandbox, unless something on this host prevents that.
    pub networks: &'static [NetworkKind],
}

/// What administrators should know while they choose.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Readiness {
    /// Why it can't make sandboxes on this host, and what to do about that.
    pub problem: Option<String>,
    /// Why agents can't run there without container images, or empty if they can. Missing if nobody knows,
    /// which means no.
    pub agents_problem: Option<String>,
    /// What it can't prevent on this host, although it works, and what to do about that.
    pub warning: Option<String>,
    /// The images to choose from. Empty if it downloads whatever it is asked for.
    pub images: Vec<String>,
    pub normal_network: NormalNetwork,
    /// Those of the images that are too old for the normal network.
    pub proxy_only_images: Vec<String>,
    /// Why programs in some sandboxes can only use the proxy right now, although they should be
    /// able to connect without it.
    pub device_problem: Option<String>,
    /// Why programs can't run as root in its containers, and what to do about that.
    pub root_problem: Option<String>,
    /// Why someone has to choose that for this host, and what could happen then.
    pub root_warning: Option<String>,
    /// What all of its sandboxes on this host may use together, if somebody limits that here.
    pub most: Option<Limits>,
}

/// Whether sandboxes can have the normal network on this host.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NormalNetwork {
    /// Why they can't, and what to do about that.
    pub problem: Option<String>,
    /// What it opens here that it usually doesn't.
    pub warning: Option<String>,
}

impl NormalNetwork {
    pub fn problem(problem: &str) -> Self {
        Self {
            problem: Some(problem.into()),
            warning: None,
        }
    }
}

/// What the programs in a sandbox run on. In a container that is always Linux, also on a Mac.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum System {
    Linux,
    MacOs,
}

impl System {
    /// The host's own, for sandboxes that run directly on it.
    pub const HOST: Self = if cfg!(target_os = "macos") {
        Self::MacOs
    } else {
        Self::Linux
    };
}

/// The programs that every sandbox gets, one of each for each system and kind of processor.
#[derive(Clone)]
pub struct Programs(pub Vec<PathBuf>);

impl Programs {
    /// The helper, and what agents search with, because few images have that.
    pub fn read(&self, system: System, processor: &str) -> anyhow::Result<[Vec<u8>; 2]> {
        // One folder can have those for both, because a Mac may need both.
        let system = match system {
            System::Linux => "",
            System::MacOs => "macos-",
        };
        let read = |name: &str| {
            let name = format!("{name}-{system}{processor}");
            let mut paths = self.0.iter().map(|folder| folder.join(&name));
            let path = paths.find(|path| path.exists()).with_context(|| {
                format!("can't find {name}. Set SWARM_HELPER_DIR to its folder")
            })?;
            fs::read(&path).with_context(|| format!("can't read {}", path.display()))
        };
        Ok([read("swarm-helper")?, read("rg")?])
    }
}

/// Node for one agent daemon.
pub struct OwnNode {
    pub file: Checked,
    /// What Node may use for the daemon's own data. Nothing else limits it.
    pub memory_mb: u32,
}

/// What to do with an image before sandboxes are made from it, see [`crate::setups`].
#[derive(Clone, Debug)]
pub struct Order {
    /// The checksum of all that decides what comes out, as text.
    pub name: String,
    pub image: String,
    /// Empty if sandboxes use the image as it is. Then this only gets it and looks at it.
    pub script: String,
    pub network: NetworkKind,
    pub asked: i64,
    /// Whether to look for a newer image, although there is one here.
    pub newest: bool,
    /// The image that somebody looked at last.
    pub known: Option<String>,
    pub cpu_millis: u32,
    pub memory_mb: u32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Stage {
    Downloading,
    Running,
    Saving,
}

#[derive(Debug, PartialEq)]
pub enum Outcome {
    Ready(Prepared),
    /// It is still the image that is `known`.
    Same,
    /// The problem is in words for administrators. Nobody can trust the output.
    Failed {
        problem: String,
        output: String,
    },
}

/// An image that sandboxes can be made from.
#[derive(Clone, Debug, PartialEq)]
pub struct Prepared {
    /// What the backend calls it.
    pub id: String,
    pub name: String,
    pub asked: i64,
    /// In seconds since 1970.
    pub made_at: i64,
    /// How long it took.
    pub seconds: u32,
    pub size_bytes: u64,
    /// What it takes on top of the image before it.
    pub added_bytes: u64,
    /// What sessions need and it doesn't have.
    pub missing: Vec<String>,
    /// Whether a sandbox was made from it.
    pub in_use: bool,
}

/// Whose script a sandbox's image is from.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MadeFrom {
    /// Nobody's.
    Image,
    Setup,
    /// The one before, because its own had failed.
    EarlierSetup,
}

/// How a program for agent daemons did in its check.
#[derive(Debug, PartialEq)]
pub enum Tried {
    Works,
    /// The last that it said, which nobody can trust.
    Fails(String),
}

const LONGEST_TEXT: usize = 200;
const LONGEST_PROBLEM: usize = 300;
/// They change the direction of what follows.
const TURNS: [RangeInclusive<char>; 3] = [
    '\u{200e}'..='\u{200f}',
    '\u{202a}'..='\u{202e}',
    '\u{2066}'..='\u{2069}',
];

/// For a text that nobody can trust, such as from the server or a program, before people see it.
/// Leaves out what could change how the text around it looks.
pub fn clean(text: &str) -> String {
    clean_start(text, LONGEST_TEXT)
}

/// The same for what a helper says went wrong. It goes to the log, to the server and to people.
pub fn clean_problem(problem: &str) -> String {
    clean_start(problem, LONGEST_PROBLEM)
}

fn clean_start(text: &str, most: usize) -> String {
    let turns = |one: &char| TURNS.iter().any(|all| all.contains(one));
    let text = text.chars();
    let text = text.filter(|one| !one.is_control() && !turns(one));
    text.take(most).collect()
}

pub trait Io: AsyncRead + AsyncWrite + Send + Unpin {}

impl<T: AsyncRead + AsyncWrite + Send + Unpin> Io for T {}

#[derive(Clone, Copy, Debug)]
pub struct Activity {
    /// The processor time used since it started.
    pub cpu_time: Duration,
    /// Leaves out files kept in memory only to read them faster.
    pub memory_bytes: u64,
}

/// Where programs in containers and virtual machines keep their settings.
pub const HOME: (&str, &str) = ("HOME", "/home/agent");

/// What only has these three to itself, because it shares everything else with the host, has them
/// elsewhere. Its helper has to get the first two in its environment, and be in the third.
#[derive(Clone, Debug, PartialEq)]
pub struct Folders {
    pub workspace: String,
    pub home: String,
    pub programs: String,
}

impl Folders {
    pub fn at_home(&self, name: &str) -> String {
        format!("{}/{name}", self.home)
    }
}

impl Default for Folders {
    fn default() -> Self {
        Self {
            workspace: WORKSPACE.1.into(),
            home: HOME.1.into(),
            programs: "/.swarm".into(),
        }
    }
}

/// What programs in a sandbox without a network of its own find in their environment.
/// Most use the proxy then, without being told to.
pub fn proxy_variables() -> [(&'static str, String); 6] {
    let proxy = format!("http://127.0.0.1:{PROXY_PORT}");
    let local = "localhost,127.0.0.1,::1".to_owned();
    [
        ("HTTP_PROXY", proxy.clone()),
        ("http_proxy", proxy.clone()),
        ("HTTPS_PROXY", proxy.clone()),
        ("https_proxy", proxy),
        ("NO_PROXY", local.clone()),
        ("no_proxy", local),
    ]
}

/// A sandbox to create. Inside, programs run apart from other sandboxes, and can't use more than
/// this.
#[derive(Clone, Debug)]
pub struct Spec {
    pub id: String,
    pub owner: String,
    pub machine: String,
    pub image: String,
    /// 1000 is one processor.
    pub cpu_millis: u32,
    pub memory_mb: u32,
    pub network: NetworkKind,
    /// Whether it is for an agent daemon, which holds logins.
    pub daemon: bool,
    /// Whether programs run as root, if its backend can do that. Otherwise, and always for agent
    /// daemons, they run as an ordinary user.
    pub root: bool,
    /// Whether that also counts for a Docker with known holes, because an administrator chose it.
    pub root_anyway: bool,
    pub made_from: MadeFrom,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    pub id: String,
    pub owner: String,
    pub machine: String,
    pub condition: Condition,
    /// What it has now, whatever it should have. Unspecified once it has stopped.
    pub network: NetworkKind,
    /// Whether programs run as root in it, whatever they should.
    pub root: bool,
    /// Why they don't, although they should.
    pub no_root: Option<String>,
    /// Whether it was made from an earlier setup, because its own had failed.
    pub earlier_setup: bool,
    /// What its owner should know, although it can be used, such as that files are missing.
    pub problem: Option<&'static str>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Condition {
    /// Creating it was interrupted. It never ran, so nothing is lost with it.
    Incomplete,
    Running,
    /// Nothing runs in it any more, but it still saves its files. It finishes by itself.
    Stopping,
    Stopped,
}

#[derive(Debug)]
pub enum Failure {
    /// In words to show the sandbox's owner.
    Explained(String),
    /// The same, and what the worker's log should say.
    Caused(String, anyhow::Error),
    /// Only for the worker's log.
    Unexpected(anyhow::Error),
}

impl Failure {
    /// In words to show the sandbox's owner.
    pub fn describe(&self) -> String {
        match self {
            Self::Explained(problem) | Self::Caused(problem, _) => problem.clone(),
            Self::Unexpected(_) => {
                "Something went wrong on the host. Its worker's log says more.".into()
            }
        }
    }
}

/// Puts what goes wrong in the log. Says it only once for as long as it stays the same,
/// because most things are tried again every few seconds, and also when it's over.
#[derive(Default)]
pub struct Problems(Mutex<HashMap<String, String>>);

impl Problems {
    /// Returns whether that was new.
    pub fn note<T>(&self, about: String, result: &Result<T, Failure>) -> bool {
        let mut known = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let Err(failure) = result else {
            let was_known = known.remove(&about).is_some();
            if was_known {
                tracing::info!(about, "no longer a problem");
            }
            return was_known;
        };
        let problem = match failure {
            Failure::Explained(problem) => problem.clone(),
            Failure::Caused(_, error) | Failure::Unexpected(error) => format!("{error:#}"),
        };
        if known.get(&about) == Some(&problem) {
            return false;
        }
        tracing::warn!(about, problem, "something doesn't work");
        known.insert(about, problem);
        true
    }
}

impl<E: Into<anyhow::Error>> From<E> for Failure {
    fn from(error: E) -> Self {
        Self::Unexpected(error.into())
    }
}

#[cfg(test)]
mod tests {
    use anyhow::anyhow;

    use super::*;

    #[test]
    fn each_system_gets_its_own_programs() {
        let folder = tempfile::tempdir().unwrap();
        let write = |name: &str| fs::write(folder.path().join(name), name).unwrap();
        let programs = Programs(vec!["/nowhere".into(), folder.path().into()]);
        for name in ["swarm-helper-aarch64", "rg-aarch64", "rg-macos-aarch64"] {
            write(name);
        }
        let read = |system| programs.read(system, "aarch64");
        let linux = [&b"swarm-helper-aarch64"[..], b"rg-aarch64"];
        assert_eq!(read(System::Linux).unwrap(), linux);
        // Never the one for Linux instead.
        let missing = read(System::MacOs).unwrap_err().to_string();
        assert!(missing.contains("can't find swarm-helper-macos-aarch64"));
        write("swarm-helper-macos-aarch64");
        let macos = [&b"swarm-helper-macos-aarch64"[..], b"rg-macos-aarch64"];
        assert_eq!(read(System::MacOs).unwrap(), macos);
    }

    #[test]
    fn problems_are_only_said_when_they_change() {
        let problems = Problems::default();
        let note = |result| problems.note("Docker".into(), &result);
        let failure = |cause: &str| Err(Failure::Caused("It fails".into(), anyhow!("{cause}")));
        assert!(!note(Ok(())));
        assert!(note(failure("missing")));
        assert!(!note(failure("missing")));
        assert!(note(failure("refused")));
        assert!(note(Ok(())));
        assert!(note(failure("refused")));
    }
}
