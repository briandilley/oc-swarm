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
        EndTerminals, HelperReply, HelperRequest, ListTerminals, Programs, ShowTerminal,
        StartTerminal, TerminalInput, TerminalSize, end_terminals::Which, helper_reply::Body,
        helper_request::Body as Request,
    },
};
use tokio::{
    io::{ReadHalf, WriteHalf, split},
    time::{sleep_until, timeout},
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{
    claude_sign_in::ClaudeSignIns,
    commands::LOST_HOST,
    identity::SignedIn,
    lasting::Lasting,
    logins::Tool,
    sandboxes::{Denied, Sandboxes},
};

/// For each person, with the pages they forgot in other tabs.
const MOST_VIEWS: usize = 16;
/// How long people have to come back to signing in with a tool.
const SIGN_IN_WAITS_SECONDS: u32 = 15 * 60;
/// The helper reads what is typed at once, so its host is gone or stuck after this long.
const LONGEST_WRITE: Duration = Duration::from_secs(10);

/// Of what ended when a sandbox fell asleep.
const MOST_PROGRAMS: usize = 20;
const LONGEST_PROGRAM: usize = 40;

#[derive(Clone)]
pub struct Terminals {
    sandboxes: Sandboxes,
    lasting: Lasting,
    sign_ins: ClaudeSignIns,
    views: Views,
}

/// All that pages show right now, wherever it runs.
#[derive(Clone, Default)]
pub struct Views(Arc<Mutex<HashMap<Uuid, View>>>);

/// A terminal that a page shows right now.
#[derive(Clone)]
struct View {
    by: Uuid,
    sign_in: Uuid,
    input: Arc<tokio::sync::Mutex<Input>>,
    /// For all terminals of this person, also in different sandboxes.
    shares: Arc<Mutex<Shares<Uuid>>>,
    /// Ends everything that still uses its stream.
    closed: CancellationToken,
}

struct Input {
    /// How many bytes that this page typed arrived, also through earlier views. The browser may
    /// send some twice, and an old request can arrive after a new one.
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
    pub fn new(
        sandboxes: Sandboxes,
        lasting: Lasting,
        sign_ins: ClaudeSignIns,
        views: Views,
    ) -> Self {
        Self {
            sandboxes,
            lasting,
            sign_ins,
            views,
        }
    }

    pub async fn list(&self, by: &SignedIn, sandbox: Uuid) -> sqlx::Result<Result<Body, Denied>> {
        self.ask(
            by,
            sandbox,
            Request::ListTerminals(ListTerminals::default()),
        )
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
        if let Err(denied) = self.sandboxes.wake(by, sandbox).await? {
            return Ok(Err(denied));
        }
        let id = Uuid::new_v4();
        let start = StartTerminal {
            id: id.to_string(),
            folder,
            size: Some(size),
            sign_in: by.id.to_string(),
            ..Default::default()
        };
        let started = self.ask(by, sandbox, Request::StartTerminal(start)).await?;
        Ok(started.map(|_| id))
    }

    /// Lets a tool sign its person in, unless it already does.
    pub async fn sign_in(
        &self,
        by: &SignedIn,
        sandbox: Uuid,
        tool: Tool,
        size: TerminalSize,
    ) -> sqlx::Result<Result<(), Denied>> {
        match self.sandboxes.wake(by, sandbox).await? {
            Ok(host) => {
                if let Some(reason) = self.sandboxes.hosts.refuses_sign_ins(host) {
                    return Ok(Err(Denied::Unavailable(reason)));
                }
            }
            Err(denied) => return Ok(Err(denied)),
        }
        let start = StartTerminal {
            id: tool.terminal().to_string(),
            // Not where people work, so that settings of a project don't count.
            folder: "/".into(),
            size: Some(size),
            sign_in: by.id.to_string(),
            command: tool.sign_in(),
            forgotten_after_seconds: SIGN_IN_WAITS_SECONDS,
        };
        let started = self.ask(by, sandbox, Request::StartTerminal(start)).await?;
        Ok(started.map(|_| ()))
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

    /// Ends a person's terminals on all hosts that are online, also those where they sign in to
    /// Claude. Elsewhere, they end by themselves a while after someone used them last.
    pub fn end_later(&self, owner: Uuid, which: Which) {
        let (sign_ins, also) = (self.sign_ins.clone(), which.clone());
        tokio::spawn(async move {
            if let Err(error) = sign_ins.end_all(owner, also).await {
                tracing::warn!(%error, "can't end signing in to Claude");
            }
        });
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
                sandboxes.hosts.ask(host, sandbox, owner, request)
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
        let hosts = &self.sandboxes.hosts;
        let open = async {
            let mut stream = hosts.open_sandbox(host, sandbox, by.user_id, false).await?;
            let sent = send(&mut stream, Request::ShowTerminal(show)).await;
            sent.map_err(|_| LOST_HOST)?;
            self.views.open(by.user_id, by.id, stream)
        };
        // A host that is stuck can take a while, and must not show it to them after that.
        let shown = self.lasting.while_allowed(by, sandbox, open).await;
        Ok(shown.map_err(Denied::Unavailable))
    }

    /// See [`Views::take`].
    pub async fn take(&self, by: &SignedIn, view: Uuid, typed: Typed) -> Option<u64> {
        self.views.take(by.id, view, typed).await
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
        let answer = self.sandboxes.hosts.ask(host, sandbox, by.user_id, request);
        let answer = self.lasting.while_allowed(by, sandbox, answer).await;
        Ok(answer.map_err(Denied::Unavailable))
    }
}

impl Views {
    /// Shows what comes from a stream, if this person hasn't too many already.
    pub fn open(&self, by: Uuid, sign_in: Uuid, stream: Stream) -> Result<Shown, String> {
        let (from, to) = split(stream);
        let mut views = lock(&self.0);
        let own: Vec<_> = views.values().filter(|view| view.by == by).collect();
        if own.len() >= MOST_VIEWS {
            return Err(format!(
                "You have {MOST_VIEWS} terminals open already. Close a page with one first."
            ));
        }
        let shares = own.first().map(|view| view.shares.clone());
        let id = Uuid::new_v4();
        let view = View {
            by,
            sign_in,
            input: Arc::new(tokio::sync::Mutex::new(Input { taken: 0, to })),
            shares: shares.unwrap_or_default(),
            closed: CancellationToken::new(),
        };
        views.insert(id, view.clone());
        drop(views);
        Ok(Shown {
            id,
            view,
            from,
            views: self.clone(),
        })
    }

    fn close(&self, id: Uuid) {
        if let Some(view) = lock(&self.0).remove(&id) {
            view.closed.cancel();
        }
    }

    /// Passes on what someone types in a page, each byte once and in order. Returns how many of
    /// them arrived so far, or nothing if that page doesn't show a terminal any more.
    async fn take(&self, sign_in: Uuid, id: Uuid, typed: Typed) -> Option<u64> {
        let view = lock(&self.0).get(&id)?.clone();
        if view.sign_in != sign_in {
            return None;
        }
        let mut input = view.input.lock_owned().await;
        let Typed { at, input: mut new } = typed;
        let unknown = input
            .taken
            .checked_sub(at)
            .and_then(|known| new.typed.get(usize::try_from(known).ok()?..));
        // Without what comes before them, or nothing that is new.
        new.typed = unknown.unwrap_or_default().to_vec();
        // Browsers leave in the middle of a request. It still has to be written as a whole and
        // counted, or the next one would be misread or type this again.
        let views = self.clone();
        let write = tokio::spawn(async move {
            let write = timeout(LONGEST_WRITE, streams::write(&mut input.to, &new));
            let written = tokio::select! {
                biased;
                // Whatever still waits here would keep the stream open.
                () = view.closed.cancelled() => return None,
                written = write => written,
            };
            if !matches!(written, Ok(Ok(()))) {
                // Perhaps only a part arrived, so nothing can follow it.
                views.close(id);
                return None;
            }
            input.taken += new.typed.len() as u64;
            Some(input.taken)
        });
        write.await.ok()?
    }
}

/// Dropping it closes the view.
pub struct Shown {
    pub id: Uuid,
    view: View,
    from: ReadHalf<Stream>,
    views: Views,
}

impl Shown {
    /// What the helper says next, or nothing if the connection ended.
    pub async fn next(&mut self) -> Option<Body> {
        let reply: HelperReply = tokio::select! {
            reply = streams::read(&mut self.from) => reply.ok()?,
            () = self.view.closed.cancelled() => return None,
        };
        match &reply.body {
            // Before the page hears of this view, so nobody has typed there yet.
            Some(Body::TerminalShown(shown)) => {
                self.view.input.lock().await.taken = shown.taken;
            }
            Some(Body::Stdout(bytes)) => {
                let now = Instant::now();
                let next = lock(&self.view.shares).after(&self.id, bytes.len(), now);
                sleep_until(next.into()).await;
            }
            _ => {}
        }
        reply.body
    }
}

impl Drop for Shown {
    fn drop(&mut self) {
        self.views.close(self.id);
    }
}

/// What runs in a sandbox, if nobody has typed in any terminal there for this long.
pub enum Quiet {
    No,
    /// With the names of all programs, unless its worker is too old to say.
    Yes(Option<Vec<String>>),
}

/// What programs show in a terminal doesn't count. Otherwise says why nobody knows.
pub async fn are_quiet(
    sandboxes: &Sandboxes,
    host: Uuid,
    sandbox: Uuid,
    owner: Uuid,
    seconds: u64,
) -> Result<Quiet, String> {
    let list = Request::ListTerminals(ListTerminals {
        with_programs: true,
    });
    let Body::Terminals(all) = sandboxes.hosts.ask(host, sandbox, owner, list).await? else {
        return Err(LOST_HOST.into());
    };
    if all.terminals.iter().any(|one| one.idle_seconds < seconds) {
        return Ok(Quiet::No);
    }
    // Any program in there can call itself anything.
    let clean = |name: String| -> String {
        let name = name.chars().filter(|one| !one.is_control());
        name.take(LONGEST_PROGRAM).collect()
    };
    let names = |all: Programs| -> Vec<String> {
        let names = all.names.into_iter().take(MOST_PROGRAMS).map(clean);
        names.filter(|name| !name.is_empty()).collect()
    };
    Ok(Quiet::Yes(all.programs.map(names)))
}

async fn send(stream: &mut Stream, request: Request) -> io::Result<()> {
    let body = Some(request);
    streams::write(stream, &HelperRequest { body }).await
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use swarm_protocol::streams::{End, connect, refuse};
    use tokio::{io::duplex, sync::mpsc};

    use super::*;

    const ME: Uuid = Uuid::from_u128(1);

    /// A view, and the other end of its stream, which nobody reads yet.
    async fn stalled() -> (Views, Shown, mpsc::Receiver<Stream>) {
        let (near, far) = duplex(1024);
        let (opener, work) = connect(near, End::Near(8, 0), refuse);
        tokio::spawn(work);
        let (accepted, streams) = mpsc::channel(1);
        let accept = move |stream| {
            let accepted = accepted.clone();
            async move { drop(accepted.send(stream).await) }
        };
        tokio::spawn(connect(far, End::Far(8, 0), accept).1);
        let views = Views::default();
        let shown = views.open(ME, ME, opener.open().await.unwrap()).unwrap();
        (views, shown, streams)
    }

    fn typed(at: usize, all: &[u8]) -> Typed {
        let end = (at + 40_000).min(all.len());
        Typed {
            at: at as u64,
            input: TerminalInput {
                typed: all[at..end].to_vec(),
                ..Default::default()
            },
        }
    }

    fn text() -> Vec<u8> {
        let numbers = (0..100_000).flat_map(|n| format!("{n} ").into_bytes());
        numbers.take(500_000).collect()
    }

    /// Types until the stream is full. The last request is dropped while it waits. Returns where
    /// that one started.
    async fn fill(views: &Views, shown: &Shown, all: &[u8]) -> usize {
        let mut at = 0;
        loop {
            let one = views.take(ME, shown.id, typed(at, all));
            match timeout(Duration::from_secs(1), one).await {
                Ok(taken) => at = usize::try_from(taken.unwrap()).unwrap(),
                Err(_) => return at,
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_dropped_request_types_nothing_twice() {
        let (views, shown, mut streams) = stalled().await;
        let all = text();
        let mut at = fill(&views, &shown, &all).await;
        let mut stream = streams.recv().await.unwrap();
        let length = all.len();
        let reading = tokio::spawn(async move {
            let mut seen = Vec::new();
            while seen.len() < length {
                let input: TerminalInput = streams::read(&mut stream).await.unwrap();
                seen.extend(input.typed);
            }
            seen
        });
        // The page doesn't know what became of it, and sends it again.
        while at < all.len() {
            let taken = views.take(ME, shown.id, typed(at, &all)).await;
            at = usize::try_from(taken.unwrap()).unwrap();
        }
        let seen = timeout(Duration::from_secs(5), reading).await;
        assert!(seen.unwrap().unwrap() == all);
    }

    /// Waits until the other end learns that the view is closed.
    async fn hears_the_end(streams: &mut mpsc::Receiver<Stream>) {
        let mut stream = streams.recv().await.unwrap();
        let rest = async { while streams::read::<TerminalInput>(&mut stream).await.is_ok() {} };
        timeout(Duration::from_secs(1), rest).await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn a_view_whose_host_is_stuck_closes() {
        let (views, mut shown, mut streams) = stalled().await;
        let all = text();
        let at = fill(&views, &shown, &all).await;
        // Both this one and the page hear that it is over.
        let (taken, said) = tokio::join!(views.take(ME, shown.id, typed(at, &all)), shown.next());
        assert!(taken.is_none() && said.is_none());
        assert!(lock(&views.0).is_empty());
        drop(shown);
        hears_the_end(&mut streams).await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_page_that_leaves_closes_its_view_at_once() {
        let (views, shown, mut streams) = stalled().await;
        // One write still waits here.
        fill(&views, &shown, &text()).await;
        drop(shown);
        hears_the_end(&mut streams).await;
    }
}
