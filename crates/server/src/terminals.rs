//! Terminals that people open in their own sandboxes. The helper in the sandbox keeps them.
//! This only passes on what is typed and shown, and never logs or stores any of it.

use std::{
    collections::HashMap,
    io,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

use futures_util::future::join_all;
use swarm_protocol::{
    shares::Shares,
    streams::{self, Stream},
    v1::{
        EndTerminals, HelperReply, HelperRequest, ListTerminals, ShowTerminal, StartTerminal,
        TerminalInput, TerminalSize, end_terminals::Which, helper_reply::Body,
        helper_request::Body as Request,
    },
};
use tokio::{
    io::{ReadHalf, WriteHalf, split},
    time::{sleep_until, timeout},
};
use uuid::Uuid;

use crate::{
    commands::LOST_HOST,
    identity::SignedIn,
    sandboxes::{Denied, Sandboxes},
};

/// For each person, with the pages they forgot in other tabs.
const MOST_VIEWS: usize = 16;
/// Longer than the helper takes to end what doesn't want to.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Clone)]
pub struct Terminals {
    sandboxes: Sandboxes,
    views: Views,
}

type Views = Arc<Mutex<HashMap<Uuid, View>>>;

/// A terminal that a page shows right now.
#[derive(Clone)]
struct View {
    by: Uuid,
    sign_in: Uuid,
    input: Arc<tokio::sync::Mutex<Input>>,
    /// For all terminals of this person, also in different sandboxes.
    shares: Arc<Mutex<Shares<Uuid>>>,
}

struct Input {
    /// How many typed bytes arrived. The browser may send some twice, and an old request can
    /// arrive after a new one.
    taken: u64,
    to: WriteHalf<Stream>,
}

/// What a page sends.
pub struct Typed {
    /// How many bytes this page typed before these.
    pub at: u64,
    pub input: TerminalInput,
}

impl Terminals {
    pub fn new(sandboxes: Sandboxes) -> Self {
        Self {
            sandboxes,
            views: Views::default(),
        }
    }

    pub async fn list(&self, by: &SignedIn, sandbox: Uuid) -> sqlx::Result<Result<Body, Denied>> {
        self.ask(by, sandbox, Request::ListTerminals(ListTerminals {}))
            .await
    }

    /// Returns the ID of the new terminal.
    pub async fn start(
        &self,
        by: &SignedIn,
        sandbox: Uuid,
        folder: String,
        size: TerminalSize,
    ) -> sqlx::Result<Result<Uuid, Denied>> {
        let id = Uuid::new_v4();
        let start = StartTerminal {
            id: id.to_string(),
            folder,
            size: Some(size),
            sign_in: by.id.to_string(),
        };
        let started = self.ask(by, sandbox, Request::StartTerminal(start)).await?;
        Ok(started.map(|_| id))
    }

    /// Ends a terminal with everything that was started there. Returns false if it did nothing,
    /// because more than the shell runs.
    pub async fn end(
        &self,
        by: &SignedIn,
        sandbox: Uuid,
        id: Uuid,
        unless_busy: bool,
    ) -> sqlx::Result<Result<bool, Denied>> {
        let end = EndTerminals {
            which: Some(Which::Id(id.to_string())),
            unless_busy,
        };
        let ended = self.ask(by, sandbox, Request::EndTerminals(end)).await?;
        Ok(ended.map(|answer| !matches!(answer, Body::TerminalBusy(_))))
    }

    /// Ends a person's terminals on all hosts that are online. Elsewhere, they end by themselves
    /// a day after someone used them last.
    pub fn end_later(&self, owner: Uuid, which: Which) {
        let sandboxes = self.sandboxes.clone();
        tokio::spawn(async move {
            let running = match sandboxes.running_of(owner).await {
                Ok(running) => running,
                Err(error) => return tracing::warn!(%error, "can't end terminals"),
            };
            join_all(running.into_iter().map(|(host, sandbox)| {
                let request = Request::EndTerminals(EndTerminals {
                    which: Some(which.clone()),
                    unless_busy: false,
                });
                ask(&sandboxes, host, sandbox, owner, request)
            }))
            .await;
        });
    }

    /// Shows a terminal until the page leaves, or until its person may not see it any more.
    pub async fn show(
        &self,
        by: &SignedIn,
        sandbox: Uuid,
        show: ShowTerminal,
    ) -> sqlx::Result<Result<Shown, Denied>> {
        let host = match self.sandboxes.host_of_running(by, sandbox).await? {
            Ok(host) => host,
            Err(denied) => return Ok(Err(denied)),
        };
        let opened = self
            .sandboxes
            .hosts
            .open_sandbox(host, sandbox, by.user_id, false);
        let mut stream = match opened.await {
            Ok(stream) => stream,
            Err(problem) => return Ok(Err(Denied::Unavailable(problem))),
        };
        if send(&mut stream, Request::ShowTerminal(show))
            .await
            .is_err()
        {
            return Ok(Denied::unavailable(LOST_HOST));
        }
        let (from, to) = split(stream);
        let mut views = lock(&self.views);
        let own: Vec<_> = views
            .values()
            .filter(|view| view.by == by.user_id)
            .collect();
        if own.len() >= MOST_VIEWS {
            return Ok(Err(Denied::Unavailable(format!(
                "You have {MOST_VIEWS} terminals open already. Close a page with one first."
            ))));
        }
        let shares = own.first().map(|view| view.shares.clone());
        let shares = shares.unwrap_or_default();
        let id = Uuid::new_v4();
        let view = View {
            by: by.user_id,
            sign_in: by.id,
            input: Arc::new(tokio::sync::Mutex::new(Input { taken: 0, to })),
            shares: shares.clone(),
        };
        views.insert(id, view);
        drop(views);
        Ok(Ok(Shown {
            view: id,
            from,
            shares,
            views: self.views.clone(),
        }))
    }

    /// Passes on what someone types in a page, each byte once and in order. Returns how many of
    /// them arrived so far, or nothing if that page doesn't show a terminal any more.
    pub async fn take(&self, by: &SignedIn, view: Uuid, typed: Typed) -> Option<u64> {
        let view = lock(&self.views).get(&view)?.clone();
        if view.sign_in != by.id {
            return None;
        }
        let mut to = view.input.lock().await;
        let Typed { at, mut input } = typed;
        let new = to
            .taken
            .checked_sub(at)
            .and_then(|known| input.typed.get(usize::try_from(known).ok()?..));
        // Without what comes before them, or nothing that is new.
        input.typed = new.unwrap_or_default().to_vec();
        let length = input.typed.len() as u64;
        // It may have been closed while this waited.
        streams::write(&mut to.to, &input).await.ok()?;
        to.taken += length;
        Some(to.taken)
    }

    async fn ask(
        &self,
        by: &SignedIn,
        sandbox: Uuid,
        request: Request,
    ) -> sqlx::Result<Result<Body, Denied>> {
        let host = match self.sandboxes.host_of_running(by, sandbox).await? {
            Ok(host) => host,
            Err(denied) => return Ok(Err(denied)),
        };
        let answer = ask(&self.sandboxes, host, sandbox, by.user_id, request).await;
        Ok(answer.map_err(Denied::Unavailable))
    }
}

/// Dropping it closes the view.
pub struct Shown {
    pub view: Uuid,
    from: ReadHalf<Stream>,
    shares: Arc<Mutex<Shares<Uuid>>>,
    views: Views,
}

impl Shown {
    /// What the helper says next, or nothing if the connection ended.
    pub async fn next(&mut self) -> Option<Body> {
        let reply: HelperReply = streams::read(&mut self.from).await.ok()?;
        if let Some(Body::Stdout(bytes)) = &reply.body {
            let next = lock(&self.shares).after(&self.view, bytes.len(), Instant::now());
            sleep_until(next.into()).await;
        }
        reply.body
    }
}

impl Drop for Shown {
    fn drop(&mut self) {
        lock(&self.views).remove(&self.view);
    }
}

async fn send(stream: &mut Stream, request: Request) -> io::Result<()> {
    let body = Some(request);
    streams::write(stream, &HelperRequest { body }).await
}

/// Asks the helper in a sandbox something that has one answer. Otherwise says why there is none,
/// in words to show the owner.
async fn ask(
    sandboxes: &Sandboxes,
    host: Uuid,
    sandbox: Uuid,
    owner: Uuid,
    request: Request,
) -> Result<Body, String> {
    let opened = sandboxes.hosts.open_sandbox(host, sandbox, owner, false);
    let mut stream = opened.await?;
    let answer = async {
        send(&mut stream, request).await?;
        streams::read::<HelperReply>(&mut stream).await
    };
    match timeout(ANSWER_TIMEOUT, answer).await {
        Ok(Ok(HelperReply {
            body: Some(Body::Problem(problem)),
        })) => Err(problem.chars().take(300).collect()),
        Ok(Ok(HelperReply { body: Some(body) })) => Ok(body),
        Ok(_) => Err(LOST_HOST.into()),
        Err(_) => Err("The sandbox isn't answering.".into()),
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
