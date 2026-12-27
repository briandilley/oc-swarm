//! Connections to the helpers inside sandboxes. Nothing a helper sends is trusted:
//! each has its own connection, so a bad one only breaks its own sandbox.

use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use swarm_protocol::{
    SANDBOX_REQUESTS,
    streams::{CantOpen, Opener, Stream},
};
use tokio::{sync, task::JoinSet, time::timeout};

use crate::{backend::Backend, keeper::describe};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Default)]
pub struct Links(Mutex<HashMap<String, Arc<sync::Mutex<Option<Link>>>>>);

struct Link {
    opener: Opener,
    /// Ends the connection when dropped.
    _work: JoinSet<()>,
}

impl Links {
    /// Opens a stream to a running sandbox's helper, connecting first if needed.
    pub async fn open(&self, id: &str, backend: &dyn Backend) -> Result<Stream, String> {
        let link = {
            let mut links = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            links.entry(id.into()).or_default().clone()
        };
        // Others for the same sandbox wait here, so that it gets one connection.
        let mut link = link.lock().await;
        for _ in 0..2 {
            if let Some(connected) = &*link {
                match connected.opener.open().await {
                    Ok(stream) => return Ok(stream),
                    Err(CantOpen::Busy) => {
                        return Err("This sandbox is doing too many things at once.".into());
                    }
                    // It restarted, or its helper crashed.
                    Err(CantOpen::Closed) => {}
                }
            }
            let io = match timeout(CONNECT_TIMEOUT, backend.connect(id)).await {
                Ok(io) => io.map_err(|failure| describe(&failure))?,
                Err(_) => return Err("The sandbox isn't answering.".into()),
            };
            let (opener, connection) = Opener::new(io, SANDBOX_REQUESTS);
            let mut work = JoinSet::new();
            work.spawn(connection);
            let connected = Link {
                opener,
                _work: work,
            };
            *link = Some(connected);
        }
        Err("The connection to the sandbox keeps failing.".into())
    }

    /// Closes connections to all other sandboxes.
    pub fn keep_only(&self, running: &HashSet<String>) {
        let mut links = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        links.retain(|id, _| running.contains(id));
    }
}
