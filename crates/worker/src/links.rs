//! Connections to the helpers inside sandboxes. Nothing a helper sends is trusted:
//! each has its own connection, so a bad one only breaks its own sandbox.

use std::{
    collections::{HashMap, HashSet},
    pin::Pin,
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use anyhow::Context;
use swarm_protocol::{
    AGENT_REQUESTS, GIT_AUTHOR, HOST_AGENT_REQUESTS, HOST_MODEL_REQUESTS, LOGINS, MODELS,
    PROGRAM_CONNECTIONS, SANDBOX_CONNECTIONS, SANDBOX_MODEL_REQUESTS, SANDBOX_QUESTIONS,
    SANDBOX_REQUESTS,
    streams::{self, CantOpen, End, Opener, Rests, Stream},
    v1::{Author, FolderAuthor, FromSandbox, NetworkKind},
};
use tokio::{
    sync::{self, Semaphore, mpsc, watch},
    task::JoinSet,
    time::timeout,
};

use crate::{
    agents,
    backend::{Backend, Failure, Problems},
    network::{Inside, Network, Within},
    programs::Sum,
};

pub const NOT_RUNNING: &str = "This sandbox isn't running.";

const NO_SERVER: &str =
    "This machine has no connection to the server right now. Try again shortly.";

const NO_PROXY_HERE: &str = "This sandbox connects by itself, without a proxy.";

const TOO_MANY_HERE: &str = "Too many programs in this sandbox use the server at once. Wait \
    until some are done.";
const TOO_MANY: &str = "Too many programs on this machine use the server at once. Try again \
    shortly.";

const TOO_MANY_AGENTS: &str = "Too many agents on this machine use shared models at once. Send your \
    prompt again shortly.";

const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
const PLACE_TIMEOUT: Duration = Duration::from_secs(10);

pub struct Links {
    network: Arc<Network>,
    /// The latest found running.
    running: watch::Receiver<HashMap<String, Running>>,
    links: Mutex<HashMap<String, Slot>>,
    problems: Problems,
    /// Opens streams to the server, while it is connected.
    server: Mutex<Option<Opener>>,
    /// Shared by all sandboxes, for their requests to shared models.
    models: Arc<Semaphore>,
    /// The same for all agent daemons.
    agent_models: Arc<Semaphore>,
    /// Whose name each sandbox has for commits.
    authors: Mutex<HashMap<String, Saved>>,
    /// Which network each sandbox should have.
    chosen: Mutex<HashMap<String, NetworkKind>>,
}

/// Whose name is in commits that are made in a sandbox.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Authors {
    pub usual: Option<Author>,
    /// In the folders of single sessions.
    pub folders: Vec<FolderAuthor>,
}

/// The names that a sandbox has in its files.
#[derive(Default)]
struct Saved {
    /// Missing until all of them are there, and while they change.
    authors: Option<Authors>,
    /// How many files for single folders there may be, also from tries that failed.
    files: usize,
}

/// A running sandbox as its backend describes it, whatever the server says.
#[derive(Clone)]
pub struct Running {
    pub owner: String,
    pub backend: Arc<dyn Backend>,
    /// Whether it holds an agent daemon.
    pub agent: bool,
    /// For commits in there.
    pub authors: Authors,
    /// What it really has, which can still be another one than it should have.
    pub network: NetworkKind,
    /// Whether it is a daemon that saves its logins right now, and stops after that.
    pub ending: bool,
}

/// Whether a sandbox that runs with one network has to stop, because another one was chosen.
/// Without a choice, nothing may run. Opening waits until someone stops it.
pub fn has_to_close(has: NetworkKind, chosen: NetworkKind) -> bool {
    match chosen {
        NetworkKind::Unspecified => true,
        NetworkKind::Proxy => has == NetworkKind::Normal,
        NetworkKind::Normal => false,
    }
}

/// Locked while connecting, so that each sandbox gets one connection.
type Slot = Arc<sync::Mutex<Option<Link>>>;

struct Link {
    opener: Opener,
    /// Ends the connection when dropped.
    _work: JoinSet<()>,
}

/// All that anything in a sandbox or next to an agent daemon can ask the server.
#[derive(Clone, Copy, PartialEq)]
enum Asks {
    Login,
    Model,
    ModelForAgent,
}

/// Who asks the server.
enum Asker<'a> {
    /// A sandbox, or an agent daemon.
    Sandbox(&'a str, Asks),
    /// The worker itself, for the program for agents with this checksum.
    Worker(&'a Sum),
}

impl Links {
    pub fn new(network: Arc<Network>, running: watch::Receiver<HashMap<String, Running>>) -> Self {
        Self {
            network,
            running,
            links: Mutex::default(),
            problems: Problems::default(),
            server: Mutex::default(),
            models: Arc::new(Semaphore::new(HOST_MODEL_REQUESTS)),
            agent_models: Arc::new(Semaphore::new(HOST_AGENT_REQUESTS)),
            authors: Mutex::default(),
            chosen: Mutex::default(),
        }
    }

    pub fn reach_server(&self, opener: Opener) {
        let mut server = self.server.lock().unwrap_or_else(PoisonError::into_inner);
        *server = Some(opener);
    }

    /// The answer starts with a `ProgramStart`.
    pub async fn ask_for_program(&self, sum: &Sum) -> Result<Stream, String> {
        self.ask_server(Asker::Worker(sum)).await
    }

    /// Lets a program in a sandbox, an agent daemon or the worker itself ask the server for
    /// something. The server decides.
    async fn ask_server(&self, asker: Asker<'_>) -> Result<Stream, String> {
        let server = {
            let server = self.server.lock().unwrap_or_else(PoisonError::into_inner);
            server.clone().ok_or(NO_SERVER)?
        };
        let mut stream = server.open().await.map_err(|_| NO_SERVER)?;
        let from = match asker {
            Asker::Sandbox(id, asks) => FromSandbox {
                sandbox_id: id.to_owned(),
                models: asks == Asks::Model,
                agent: asks == Asks::ModelForAgent,
                ..Default::default()
            },
            Asker::Worker(sum) => FromSandbox {
                program: sum.to_vec(),
                ..Default::default()
            },
        };
        let sent = streams::write(&mut stream, &from).await;
        sent.map(|()| stream).map_err(|_| NO_SERVER.into())
    }

    /// Whether a sandbox has this name for commits already.
    pub fn has_authors(&self, id: &str, wanted: &Authors) -> bool {
        let saved = self.authors.lock().unwrap_or_else(PoisonError::into_inner);
        saved.get(id).and_then(|saved| saved.authors.as_ref()) == Some(wanted)
    }

    /// Saves in a sandbox whose name is in commits that are made there, until that is what is wanted
    /// by then. Never call this twice at once for the same sandbox. The slower one could undo what
    /// the other has just saved.
    pub async fn write_authors(self: &Arc<Self>, id: &str) {
        let wanted = || self.running(id).map(|sandbox| sandbox.authors);
        while let Some(authors) = wanted()
            && !self.has_authors(id, &authors)
        {
            // The disk may be full, for example.
            let done = self.save_authors(id, &authors).await.map_err(Failure::from);
            self.problems
                .note(format!("saving a name for commits in sandbox {id}"), &done);
            if done.is_err() && wanted() == Some(authors) {
                return;
            }
        }
    }

    async fn save_authors(self: &Arc<Self>, id: &str, wanted: &Authors) -> anyhow::Result<()> {
        let folders = self.running(id).context(NOT_RUNNING)?.backend.folders(id);
        let path = folders.at_home(GIT_AUTHOR);
        // Git can only take what counts for one folder from a file of its own.
        let (mut all, mut others) = (String::new(), Vec::new());
        if let Some(author) = &wanted.usual {
            all = git_settings(author);
        }
        for one in &wanted.folders {
            let (Some(author), true) = (&one.author, is_folder(&one.folder)) else {
                continue;
            };
            let settings = git_settings(author);
            let known = others.iter().position(|other| *other == settings);
            let number = known.unwrap_or_else(|| {
                others.push(settings);
                others.len() - 1
            });
            let (workspace, folder) = (&folders.workspace, &one.folder);
            all += &format!(
                "[includeIf \"gitdir:{workspace}/{folder}/\"]\n\tpath = {path}-{number}\n"
            );
        }
        let saved = || self.authors.lock().unwrap_or_else(PoisonError::into_inner);
        let files = {
            let mut saved = saved();
            let saved = saved.entry(id.into()).or_default();
            saved.authors = None;
            saved.files = saved.files.max(others.len());
            saved.files
        };
        for (number, settings) in others.iter().enumerate() {
            let path = format!("{path}-{number}");
            agents::write(self, id, &path, settings.as_bytes()).await?;
        }
        match all.is_empty() {
            true => agents::remove(self, id, &path).await?,
            false => agents::write(self, id, &path, all.as_bytes()).await?,
        }
        for number in others.len()..files {
            agents::remove(self, id, &format!("{path}-{number}")).await?;
        }
        // Only now. Not if it has stopped meanwhile, because it may come back without them.
        if let Some(saved) = saved().get_mut(id) {
            *saved = Saved {
                authors: Some(wanted.clone()),
                files: others.len(),
            };
        }
        Ok(())
    }

    /// What each sandbox should have from now on. Nobody gets into one that still has more.
    pub fn set_networks(&self, chosen: HashMap<String, NetworkKind>) {
        *self.chosen.lock().unwrap_or_else(PoisonError::into_inner) = chosen;
    }

    /// Finds nothing if it has to stop because of its network, even if it hasn't yet.
    pub fn running(&self, id: &str) -> Option<Running> {
        let running = self.running.borrow().get(id).cloned()?;
        let chosen = self.chosen.lock().unwrap_or_else(PoisonError::into_inner);
        let closes = chosen
            .get(id)
            .is_some_and(|&chosen| has_to_close(running.network, chosen));
        (!closes).then_some(running)
    }

    /// All agent daemons that run.
    pub fn agents(&self) -> Vec<String> {
        let running = self.running.borrow();
        let agents = running.iter().filter(|(_, sandbox)| sandbox.agent);
        agents.map(|(id, _)| id.clone()).collect()
    }

    /// Opens a stream to one person's running sandbox, for their agent. Boxed because
    /// connecting an agent leads here again.
    pub fn open_for(
        self: Arc<Self>,
        id: String,
        owner: String,
    ) -> Pin<Box<dyn Future<Output = Result<Stream, String>> + Send>> {
        Box::pin(async move {
            match self.running(&id) {
                Some(sandbox) if sandbox.owner == owner && !sandbox.agent => self.open(&id).await,
                _ => Err(NOT_RUNNING.into()),
            }
        })
    }

    /// Opens a stream to a running sandbox's helper.
    pub async fn open(self: &Arc<Self>, id: &str) -> Result<Stream, String> {
        for _ in 0..2 {
            match self.connect(id).await?.open().await {
                Ok(stream) => return Ok(stream),
                Err(CantOpen::Busy) => {
                    return Err("This sandbox is doing too many things at once.".into());
                }
                // Its helper crashed just now.
                Err(CantOpen::Closed) => {}
            }
        }
        Err("The connection to the sandbox keeps failing.".into())
    }

    /// Connects to a running sandbox's helper, unless it already is. The sandbox can
    /// only reach the internet while connected.
    pub async fn connect(self: &Arc<Self>, id: &str) -> Result<Opener, String> {
        let running = self.running(id).ok_or(NOT_RUNNING)?;
        let connected = self.try_connect(id, running).await;
        let about = format!("connecting to sandbox {id}");
        self.problems.note(about, &connected);
        connected.map_err(|failure| failure.describe())
    }

    async fn try_connect(self: &Arc<Self>, id: &str, to: Running) -> Result<Opener, Failure> {
        let Running {
            owner,
            backend,
            agent,
            network: kind,
            ..
        } = to;
        let slot = {
            let mut links = self.links.lock().unwrap_or_else(PoisonError::into_inner);
            links.entry(id.into()).or_default().clone()
        };
        let mut link = slot.lock().await;
        if let Some(link) = &*link
            && !link.opener.is_closed()
        {
            return Ok(link.opener.clone());
        }
        let io = match timeout(CONNECT_TIMEOUT, backend.connect(id)).await {
            Ok(io) => io?,
            Err(_) => return Err(Failure::Explained("The sandbox isn't answering.".into())),
        };
        // Programs still have the proxy without this.
        let connections = if agent || kind != NetworkKind::Proxy {
            None
        } else {
            let connections = backend.connections(id).await;
            let about = format!("letting programs in sandbox {id} connect without the proxy");
            self.problems.note(about, &connections);
            connections.unwrap_or_default()
        };
        let about = Arc::<str>::from(id);
        let places = Arc::new(Semaphore::new(SANDBOX_CONNECTIONS));
        let questions = Arc::new(Semaphore::new(SANDBOX_QUESTIONS));
        let (places_here, asks) = if agent {
            (AGENT_REQUESTS, Asks::ModelForAgent)
        } else {
            (SANDBOX_MODEL_REQUESTS, Asks::Model)
        };
        let models = Arc::new(Semaphore::new(places_here));
        let rests = Arc::new(Rests::new(places_here));
        let (network, id) = (self.network.clone(), about.clone());
        // Weak, because this connection belongs to them.
        let links = Arc::downgrade(self);
        let proxy = move |stream| {
            let (network, id) = (network.clone(), id.clone());
            let links = links.clone();
            let (owner, from) = (owner.clone(), id.clone());
            let (questions, models) = (questions.clone(), models.clone());
            let rests = rests.clone();
            let inside: Inside = Box::new(move |name: &str| {
                if agent && name != MODELS {
                    let id = name.strip_suffix(agents::SUFFIX)?;
                    let opening = links.upgrade()?.open_for(id.into(), owner);
                    return Some(Box::pin(async { opening.await.map(Within::Sandbox) }));
                }
                if name == MODELS {
                    let links = links.upgrade()?;
                    return Some(Box::pin(async move {
                        // Nobody waits here, because that could take all connections of the sandbox.
                        let (all, full, too_many) = match asks {
                            Asks::ModelForAgent => {
                                (&links.agent_models, TOO_MANY_AGENTS, TOO_MANY_AGENTS)
                            }
                            _ => (&links.models, TOO_MANY_HERE, TOO_MANY),
                        };
                        let own = models.try_acquire_owned().map_err(|_| full)?;
                        let shared = all.clone().try_acquire_owned().map_err(|_| too_many)?;
                        let mut stream = links.ask_server(Asker::Sandbox(&from, asks)).await?;
                        stream.hold(own);
                        stream.hold(shared);
                        Ok(Within::Server(stream, rests))
                    }));
                }
                if name != LOGINS {
                    // A sandbox with the normal network has no use for the proxy. Refused here,
                    // before anyone looks up the name.
                    let refused = kind != NetworkKind::Proxy;
                    return refused.then(|| Box::pin(async { Err(NO_PROXY_HERE.into()) }) as _);
                }
                let links = links.upgrade()?;
                Some(Box::pin(async move {
                    let place = questions.acquire_owned().await;
                    let mut stream = links.ask_server(Asker::Sandbox(&from, Asks::Login)).await?;
                    stream.hold(place.map_err(|_| NO_SERVER)?);
                    Ok(Within::Server(stream, rests))
                }))
            });
            // The helper should keep to this by itself, but may be hostile.
            let place = places.clone().try_acquire_owned();
            async move {
                if place.is_ok() {
                    network.serve(&id, stream, Some(inside)).await;
                }
            }
        };
        let end = End::Near(SANDBOX_REQUESTS, SANDBOX_CONNECTIONS);
        let (opener, connection) = streams::connect(io, end, proxy);
        let mut work = JoinSet::new();
        work.spawn(connection);
        if let Some(connections) = connections {
            work.spawn(serve_programs(self.network.clone(), about, connections));
        }
        *link = Some(Link {
            opener: opener.clone(),
            _work: work,
        });
        Ok(opener)
    }

    /// Also if it is still connecting.
    pub fn is_connected(&self, id: &str) -> bool {
        let links = self.links.lock().unwrap_or_else(PoisonError::into_inner);
        links.get(id).is_some_and(|slot| match slot.try_lock() {
            Ok(link) => link.as_ref().is_some_and(|link| !link.opener.is_closed()),
            Err(_) => true,
        })
    }

    /// Closes connections to all other sandboxes.
    pub fn keep_only(&self, running: &HashSet<String>) {
        let mut links = self.links.lock().unwrap_or_else(PoisonError::into_inner);
        links.retain(|id, _| running.contains(id));
        let mut authors = self.authors.lock().unwrap_or_else(PoisonError::into_inner);
        authors.retain(|id, _| running.contains(id));
    }
}

/// Connects programs that don't use the proxy, until this is dropped.
pub(crate) async fn serve_programs(
    network: Arc<Network>,
    id: Arc<str>,
    mut connections: mpsc::Receiver<Stream>,
) {
    let mut serving = JoinSet::new();
    let places = Arc::new(Semaphore::new(PROGRAM_CONNECTIONS));
    loop {
        tokio::select! {
            stream = connections.recv() => {
                let Some(stream) = stream else { return };
                let (network, id, places) = (network.clone(), id.clone(), places.clone());
                serving.spawn(async move {
                    // The helper should keep to this by itself, but may be hostile. It can also
                    // know a little earlier than this side that another connection has ended.
                    if let Ok(Ok(_place)) = timeout(PLACE_TIMEOUT, places.acquire()).await {
                        // Whoever asked has left, or hears that it was cut off.
                        let _ = network.serve_program(&id, stream).await;
                    }
                });
            }
            Some(_) = serving.join_next() => {}
        }
    }
}

/// Whether the name can only be one, also in Git's settings.
fn is_folder(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|one| one.is_ascii_alphanumeric() || one == b'-')
}

/// In the form that Git reads.
fn git_settings(Author { name, email }: &Author) -> String {
    let quote = |text: &str| {
        let text: String = text.chars().filter(|one| !one.is_control()).collect();
        text.replace('\\', "\\\\").replace('"', "\\\"")
    };
    let (name, email) = (quote(name), quote(email));
    format!(
        "# Your name for commits, from OpenCode Swarm. What you set with `git config` counts \
         instead.\n[user]\n\tname = \"{name}\"\n\temail = \"{email}\"\n"
    )
}

#[cfg(test)]
mod tests {
    use swarm_protocol::v1::{self, Machine, Sandbox, Sandboxes};
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt, DuplexStream, duplex},
        net::TcpListener,
    };

    use super::*;
    use crate::backend::{About, Activity, Found, Io, Readiness, Spec};

    /// A sandbox whose helper is ours, so that it can ask for anything.
    struct Hostile(Mutex<Option<DuplexStream>>);

    #[async_trait::async_trait]
    impl Backend for Hostile {
        fn about(&self) -> About {
            unreachable!()
        }
        async fn readiness(&self) -> Readiness {
            unreachable!()
        }
        async fn list(&self) -> Result<Vec<Found>, Failure> {
            unreachable!()
        }
        async fn create(&self, _: &Spec) -> Result<(), Failure> {
            unreachable!()
        }
        async fn start(&self, _: &str, _: NetworkKind) -> Result<(), Failure> {
            unreachable!()
        }
        async fn stop(&self, _: &str) -> Result<(), Failure> {
            unreachable!()
        }
        async fn delete(&self, _: &str) -> Result<(), Failure> {
            unreachable!()
        }
        async fn connect(&self, _: &str) -> Result<Box<dyn Io>, Failure> {
            Ok(Box::new(self.0.lock().unwrap().take().unwrap()))
        }
        async fn activity(&self) -> Result<HashMap<String, Option<Activity>>, Failure> {
            unreachable!()
        }
        async fn disk_use(&self) -> Result<HashMap<String, u64>, Failure> {
            unreachable!()
        }
    }

    /// What the worker answers a helper that wants to connect to these, one after the other.
    async fn answers(kind: NetworkKind, agent: bool, wanted: &[&str]) -> Vec<String> {
        let network = Arc::new(Network::with_rule(10, |_| true));
        network.set_policies(&Sandboxes {
            sandboxes: vec![Sandbox {
                id: "one".into(),
                machine_id: "linux".into(),
                ..Default::default()
            }],
            machines: vec![Machine {
                id: "linux".into(),
                network: Some(v1::Network {
                    public: true,
                    kind: kind.into(),
                    ..Default::default()
                }),
                ..Default::default()
            }],
            ..Default::default()
        });
        let (ours, theirs) = duplex(64 * 1024);
        let running = Running {
            owner: "riley".into(),
            backend: Arc::new(Hostile(Mutex::new(Some(theirs)))),
            agent,
            authors: Authors::default(),
            network: kind,
            ending: false,
        };
        let (_running, watch) = watch::channel(HashMap::from([("one".to_owned(), running)]));
        let links = Arc::new(Links::new(network, watch));

        let mut work = JoinSet::new();
        let (server, worker) = duplex(64 * 1024);
        let answer = |mut stream: Stream| async move {
            let from: FromSandbox = streams::read(&mut stream).await.unwrap();
            let what = match (from.models, from.agent) {
                (false, false) => "a login",
                (true, false) => "models",
                (false, true) => "models of an agent",
                _ => unreachable!(),
            };
            let said = format!("{what} for {}", from.sandbox_id);
            stream.write_all(said.as_bytes()).await.unwrap();
        };
        work.spawn(streams::connect(server, End::Near(1, 1), answer).1);
        let (opener, asking) = streams::connect(worker, End::Far(1, 1), streams::refuse);
        work.spawn(asking);
        links.reach_server(opener);

        let end = End::Far(SANDBOX_REQUESTS, SANDBOX_CONNECTIONS);
        let (helper, serving) = streams::connect(ours, end, streams::refuse);
        work.spawn(serving);
        links.connect("one").await.unwrap();
        let mut all = Vec::new();
        for to in wanted {
            let mut stream = helper.open().await.unwrap();
            let head = format!("CONNECT {to} HTTP/1.1\r\n\r\n");
            stream.write_all(head.as_bytes()).await.unwrap();
            let mut said = String::new();
            let read = timeout(Duration::from_secs(20), stream.read_to_string(&mut said));
            let _ = read.await.unwrap();
            all.push(said);
        }
        all
    }

    #[tokio::test]
    async fn only_logins_and_models_are_left_with_the_normal_network() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let reached = Arc::new(Mutex::new(0));
        let count = reached.clone();
        let mut service = JoinSet::new();
        service.spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                *count.lock().unwrap() += 1;
                let _ = stream.write_all(b"reached").await;
            }
        });
        let (logins, models) = (format!("{LOGINS}:80"), format!("{MODELS}:80"));
        let (address, name) = (format!("127.0.0.1:{port}"), format!("localhost:{port}"));
        let similar = format!("{LOGINS}.test:80");
        let wanted = [
            &*logins,
            &*address,
            &*name,
            &*similar,
            "nowhere.invalid:80",
            &*models,
        ];

        let said = answers(NetworkKind::Proxy, false, &wanted).await;
        assert!(said[0].ends_with("a login for one"), "{said:?}");
        assert!(said[1].ends_with("reached") && said[2].ends_with("reached"));
        assert!(!said[3].contains("a login") && !said[4].contains(NO_PROXY_HERE));
        assert!(said[5].ends_with("models for one"), "{said:?}");
        assert_eq!(std::mem::take(&mut *reached.lock().unwrap()), 2);

        // Without a look at whether there is such a name, or the last two would say so.
        for kind in [NetworkKind::Normal, NetworkKind::Unspecified] {
            let said = answers(kind, false, &wanted).await;
            assert!(said[0].ends_with("a login for one"), "{said:?}");
            assert!(said[5].ends_with("models for one"), "{said:?}");
            for refused in &said[1..5] {
                assert!(refused.starts_with("HTTP/1.1 502"), "{refused}");
                assert!(refused.contains(NO_PROXY_HERE), "{refused}");
            }
            assert_eq!(*reached.lock().unwrap(), 0);
        }
    }

    /// What some sandboxes do doesn't keep others from shared models.
    #[tokio::test]
    async fn answers_that_nobody_reads_give_their_places_back() {
        for leaves in [true, false] {
            let (mut helpers, mut running, mut work) = (Vec::new(), HashMap::new(), JoinSet::new());
            for id in 0..=HOST_MODEL_REQUESTS / SANDBOX_MODEL_REQUESTS {
                let (ours, theirs) = duplex(64 * 1024);
                let sandbox = Running {
                    owner: format!("person-{id}"),
                    backend: Arc::new(Hostile(Mutex::new(Some(theirs)))),
                    agent: false,
                    authors: Authors::default(),
                    network: NetworkKind::Proxy,
                    ending: false,
                };
                running.insert(id.to_string(), sandbox);
                let end = End::Far(SANDBOX_REQUESTS, SANDBOX_CONNECTIONS);
                let (helper, serving) = streams::connect(ours, end, streams::refuse);
                work.spawn(serving);
                helpers.push(helper);
            }
            let (_running, watch) = watch::channel(running);
            let network = Arc::new(Network::with_rule(1000, |_| true));
            let links = Arc::new(Links::new(network, watch));

            // Goes on until the program is gone, or the server has enough.
            let (enough, until) = watch::channel(false);
            let answer = move |stream: Stream| {
                let mut until = until.clone();
                async move {
                    let (mut from, mut to) = tokio::io::split(stream);
                    let _: FromSandbox = streams::read(&mut from).await.unwrap();
                    let endless = async { while to.write_all(&[7; 4096]).await.is_ok() {} };
                    let mut rest = Vec::new();
                    tokio::select! {
                        () = endless => {}
                        _ = from.read_to_end(&mut rest) => {}
                        _ = until.wait_for(|&enough| enough) => {}
                    }
                }
            };
            let (server, worker) = duplex(64 * 1024);
            let most = HOST_MODEL_REQUESTS + 1;
            work.spawn(streams::connect(server, End::Near(1, most), answer).1);
            let (opener, asking) = streams::connect(worker, End::Far(1, most), streams::refuse);
            work.spawn(asking);
            links.reach_server(opener);

            let ask = async |helper: &Opener| {
                let mut stream = helper.open().await.unwrap();
                let head = format!("CONNECT {MODELS}:80 HTTP/1.1\r\n\r\n");
                stream.write_all(head.as_bytes()).await.unwrap();
                let mut said = [0; 12];
                stream.read_exact(&mut said).await.unwrap();
                (String::from_utf8_lossy(&said).into_owned(), stream)
            };
            for id in 0..helpers.len() {
                links.connect(&id.to_string()).await.unwrap();
            }
            let other = helpers.pop().unwrap();
            let mut stuck = Vec::new();
            for helper in &helpers {
                for _ in 0..SANDBOX_MODEL_REQUESTS {
                    let (said, stream) = ask(helper).await;
                    assert_eq!(said, "HTTP/1.1 200");
                    stuck.push(stream);
                }
            }
            assert_eq!(ask(&other).await.0, "HTTP/1.1 502");
            tokio::time::sleep(Duration::from_secs(1)).await;
            if leaves {
                for mut stream in stuck.drain(..) {
                    stream.shutdown().await.unwrap();
                }
            }
            enough.send_replace(!leaves);
            tokio::time::sleep(Duration::from_secs(4)).await;
            assert_eq!(ask(&other).await.0, "HTTP/1.1 200", "leaves: {leaves}");
            for helper in &helpers {
                assert_eq!(ask(helper).await.0, "HTTP/1.1 200", "leaves: {leaves}");
            }
        }
    }

    #[tokio::test]
    async fn agent_daemons_ask_for_models_but_not_for_logins() {
        let wanted = [format!("{MODELS}:80"), format!("{LOGINS}:80")];
        let wanted: Vec<_> = wanted.iter().map(String::as_str).collect();
        let said = answers(NetworkKind::Proxy, true, &wanted).await;
        assert!(said[0].ends_with("models of an agent for one"), "{said:?}");
        assert!(!said[1].contains("a login"), "{said:?}");
    }

    #[test]
    fn a_name_can_only_be_a_name() {
        let author = Author {
            name: "Al\"ex\\\n[core]\n\tsshCommand = id".into(),
            email: "alex@swarm.test".into(),
        };
        let settings = git_settings(&author);
        assert_eq!(settings.lines().count(), 4);
        assert!(settings.contains("\tname = \"Al\\\"ex\\\\[core]sshCommand = id\"\n"));
    }
}
