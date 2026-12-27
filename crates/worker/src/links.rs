//! Connections to the helpers inside sandboxes. Nothing a helper sends is trusted:
//! each has its own connection, so a bad one only breaks its own sandbox.

use std::{
    collections::{HashMap, HashSet},
    pin::Pin,
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use swarm_protocol::{
    GIT_AUTHOR, LOGINS, SANDBOX_CONNECTIONS, SANDBOX_QUESTIONS, SANDBOX_REQUESTS,
    streams::{self, CantOpen, End, Opener, Stream},
    v1::{Author, FromSandbox, NetworkKind},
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

const NO_SERVER: &str =
    "This machine has no connection to the server right now. Try again shortly.";

const NO_PROXY_HERE: &str = "This sandbox connects by itself, without a proxy.";

const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);

pub struct Links {
    network: Arc<Network>,
    /// The latest found running.
    running: watch::Receiver<HashMap<String, Running>>,
    links: Mutex<HashMap<String, Slot>>,
    problems: Problems,
    /// Opens streams to the server, while it is connected.
    server: Mutex<Option<Opener>>,
    /// Whose name each sandbox got for commits.
    authors: Mutex<HashMap<String, Option<Author>>>,
}

/// A running sandbox as its backend describes it, whatever the server says.
#[derive(Clone)]
pub struct Running {
    pub owner: String,
    pub backend: Arc<dyn Backend>,
    /// Whether it holds an agent daemon.
    pub agent: bool,
    /// For commits in there.
    pub author: Option<Author>,
    /// What it really has, which can still be another one than it should have.
    pub network: NetworkKind,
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
            server: Mutex::default(),
            authors: Mutex::default(),
        }
    }

    pub fn reach_server(&self, opener: Opener) {
        let mut server = self.server.lock().unwrap_or_else(PoisonError::into_inner);
        *server = Some(opener);
    }

    /// Lets a program in a sandbox ask the server for a login. This is the only thing that
    /// sandboxes can ask it, and the server decides.
    async fn ask_server(&self, id: &str) -> Result<Stream, String> {
        let server = {
            let server = self.server.lock().unwrap_or_else(PoisonError::into_inner);
            server.clone().ok_or(NO_SERVER)?
        };
        let mut stream = server.open().await.map_err(|_| NO_SERVER)?;
        let sandbox_id = id.to_owned();
        let sent = streams::write(&mut stream, &FromSandbox { sandbox_id }).await;
        sent.map(|()| stream).map_err(|_| NO_SERVER.into())
    }

    /// Whether a sandbox has this name for commits already.
    pub fn has_author(&self, id: &str, author: &Option<Author>) -> bool {
        let authors = self.authors.lock().unwrap_or_else(PoisonError::into_inner);
        authors.get(id) == Some(author)
    }

    /// Saves in a sandbox whose name is in commits that are made there.
    pub async fn write_author(self: &Arc<Self>, id: &str, author: Option<Author>) {
        let authors = || self.authors.lock().unwrap_or_else(PoisonError::into_inner);
        // First, so that a slow sandbox isn't asked again meanwhile.
        authors().insert(id.into(), author.clone());
        let done = match &author {
            Some(author) => {
                let settings = git_settings(author);
                agents::write(self, id, GIT_AUTHOR, settings.as_bytes()).await
            }
            None => agents::remove(self, id, GIT_AUTHOR).await,
        };
        // The disk may be full, for example.
        let done = done.map_err(Failure::from);
        if done.is_err() {
            authors().remove(id);
        }
        self.problems
            .note(format!("saving a name for commits in sandbox {id}"), &done);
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
        let places = Arc::new(Semaphore::new(SANDBOX_CONNECTIONS));
        let questions = Arc::new(Semaphore::new(SANDBOX_QUESTIONS));
        let (network, id) = (self.network.clone(), Arc::<str>::from(id));
        // Weak, because this connection belongs to them.
        let links = Arc::downgrade(self);
        let proxy = move |stream| {
            let (network, id) = (network.clone(), id.clone());
            let links = links.clone();
            let (owner, from, questions) = (owner.clone(), id.clone(), questions.clone());
            let inside: Inside = Box::new(move |name: &str| {
                if agent {
                    let id = name.strip_suffix(agents::SUFFIX)?;
                    return Some(links.upgrade()?.open_for(id.into(), owner));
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
                    let mut stream = links.ask_server(&from).await?;
                    stream.hold(place.map_err(|_| NO_SERVER)?);
                    Ok(stream)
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
    use super::*;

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
