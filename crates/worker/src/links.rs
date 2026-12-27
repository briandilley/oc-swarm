//! Connections to the helpers inside sandboxes. Nothing a helper sends is trusted:
//! each has its own connection, so a bad one only breaks its own sandbox.

use std::{
    collections::{HashMap, HashSet},
    pin::Pin,
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use swarm_protocol::{
    SANDBOX_CONNECTIONS, SANDBOX_REQUESTS,
    streams::{self, CantOpen, End, Opener, Stream},
};
use tokio::{
    sync::{self, Semaphore, watch},
    task::JoinSet,
    time::timeout,
};

use crate::{
    agents,
    backend::{Backend, Failure, Problems},
    network::{Inside, Network},
};

pub const NOT_RUNNING: &str = "This sandbox isn't running.";

const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);

pub struct Links {
    network: Arc<Network>,
    /// The latest found running.
    running: watch::Receiver<HashMap<String, Running>>,
    links: Mutex<HashMap<String, Slot>>,
    problems: Problems,
}

/// A running sandbox as its backend describes it, whatever the server says.
#[derive(Clone)]
pub struct Running {
    pub owner: String,
    pub backend: Arc<dyn Backend>,
    /// Whether it holds an agent daemon.
    pub agent: bool,
}

/// Locked while connecting, so that each sandbox gets one connection.
type Slot = Arc<sync::Mutex<Option<Link>>>;

struct Link {
    opener: Opener,
    /// Ends the connection when dropped.
    _work: JoinSet<()>,
}

impl Links {
    pub fn new(network: Arc<Network>, running: watch::Receiver<HashMap<String, Running>>) -> Self {
        Self {
            network,
            running,
            links: Mutex::default(),
            problems: Problems::default(),
        }
    }

    pub fn running(&self, id: &str) -> Option<Running> {
        self.running.borrow().get(id).cloned()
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
        let places = Arc::new(Semaphore::new(SANDBOX_CONNECTIONS));
        let (network, id) = (self.network.clone(), Arc::<str>::from(id));
        // Weak, because this connection belongs to them.
        let links = Arc::downgrade(self);
        let proxy = move |stream| {
            let (network, id) = (network.clone(), id.clone());
            let links = links.clone();
            let inside: Option<Inside> = agent.then(|| {
                let owner = owner.clone();
                Box::new(move |name: &str| {
                    let id = name.strip_suffix(agents::SUFFIX)?;
                    Some(links.upgrade()?.open_for(id.into(), owner))
                }) as _
            });
            // The helper should keep to this by itself, but may be hostile.
            let place = places.clone().try_acquire_owned();
            async move {
                if place.is_ok() {
                    network.serve(&id, stream, inside).await;
                }
            }
        };
        let end = End::Near(SANDBOX_REQUESTS, SANDBOX_CONNECTIONS);
        let (opener, connection) = streams::connect(io, end, proxy);
        let mut work = JoinSet::new();
        work.spawn(connection);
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
    }
}
