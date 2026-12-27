//! Connections to the helpers inside sandboxes. Nothing a helper sends is trusted:
//! each has its own connection, so a bad one only breaks its own sandbox.

use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use swarm_protocol::{
    SANDBOX_CONNECTIONS, SANDBOX_REQUESTS,
    streams::{self, CantOpen, End, Opener, Stream},
};
use tokio::{
    sync::{self, Semaphore},
    task::JoinSet,
    time::timeout,
};

use crate::{backend::Backend, keeper::describe, network::Network};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);

pub struct Links {
    network: Arc<Network>,
    links: Mutex<HashMap<String, Slot>>,
}

/// Locked while connecting, so that each sandbox gets one connection.
type Slot = Arc<sync::Mutex<Option<Link>>>;

struct Link {
    opener: Opener,
    /// Ends the connection when dropped.
    _work: JoinSet<()>,
}

impl Links {
    pub fn new(network: Arc<Network>) -> Self {
        Self {
            network,
            links: Mutex::default(),
        }
    }

    /// Opens a stream to a running sandbox's helper.
    pub async fn open(&self, id: &str, backend: &dyn Backend) -> Result<Stream, String> {
        for _ in 0..2 {
            match self.connect(id, backend).await?.open().await {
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
    pub async fn connect(&self, id: &str, backend: &dyn Backend) -> Result<Opener, String> {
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
            Ok(io) => io.map_err(|failure| describe(&failure))?,
            Err(_) => return Err("The sandbox isn't answering.".into()),
        };
        let places = Arc::new(Semaphore::new(SANDBOX_CONNECTIONS));
        let (network, id) = (self.network.clone(), Arc::<str>::from(id));
        let proxy = move |stream| {
            let (network, id) = (network.clone(), id.clone());
            // The helper should keep to this by itself, but may be hostile.
            let place = places.clone().try_acquire_owned();
            async move {
                if place.is_ok() {
                    network.serve(&id, stream).await;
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
