//! Ports in sandboxes that their owners opened, and the connections that go through them. All of it
//! ends at once when its person may not use the sandbox any more, and when the server restarts.

use std::{
    collections::HashMap,
    convert::Infallible,
    io,
    pin::Pin,
    sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak},
    task::{Context, Poll, ready},
    time::Duration,
};

use swarm_protocol::{
    own_port,
    streams::{self, Stream},
    v1::{Connect, HelperReply, HelperRequest, helper_reply::Body, helper_request},
};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    sync::{OwnedSemaphorePermit, Semaphore},
    time::{Instant, sleep, sleep_until, timeout},
};
use tokio_util::sync::{CancellationToken, WaitForCancellationFutureOwned};
use uuid::Uuid;

use crate::{
    commands::LOST_HOST,
    hosts::NetworkKind,
    identity::SignedIn,
    lasting::Lasting,
    ports::WORKER_TOO_OLD,
    sandboxes::{Denied, Sandboxes},
};

/// For each person, with those they forgot.
const MOST_OPENED: usize = 16;
/// Half of what a sandbox and a host can work on, so that agents, terminals and files go on.
const MOST_IN_SANDBOX: usize = 64;
const MOST_ON_HOST: usize = 256;
/// For everyone together whom the owner of a sandbox shows it to, so that its owner still gets in.
const MOST_VISITING: usize = 32;
/// Pages load many things at once. What is too much at first waits for its turn.
const LONGEST_WAIT: Duration = Duration::from_secs(10);
/// A program in the sandbox answers at once or not at all, so its host is stuck after this long.
const LONGEST_CONNECT: Duration = Duration::from_secs(20);
/// How long it may take to hear that a port is closed after its sandbox is gone.
const FIND_OUT_WHY: Duration = Duration::from_secs(1);
const UNUSED_FOR: Duration = Duration::from_secs(24 * 60 * 60);
const NOTE_EVERY: Duration = Duration::from_secs(10);

#[derive(Clone)]
pub struct OpenedPorts {
    sandboxes: Sandboxes,
    lasting: Lasting,
    all: All,
    places: Places,
    /// Those that visitors have, of the ones in `places`.
    visiting: Places,
}

/// Why there is no connection.
#[derive(Debug, PartialEq)]
pub enum NoConnection {
    /// The port has to be opened again.
    Closed,
    /// In words to show the owner. It may work later.
    Problem(String),
}

impl OpenedPorts {
    pub fn new(sandboxes: Sandboxes, lasting: Lasting) -> Self {
        Self {
            sandboxes,
            lasting,
            all: All::default(),
            places: Places::default(),
            visiting: Places::default(),
        }
    }

    /// Opens whatever listens there, now or later. Returns the ID that leads to it.
    pub async fn open(
        &self,
        by: &SignedIn,
        sandbox: Uuid,
        port: u16,
    ) -> sqlx::Result<Result<Uuid, Denied>> {
        if let Err(denied) = self.sandboxes.enter(by, sandbox).await? {
            return Ok(Err(denied));
        }
        let host = match self.check(by, sandbox, port).await? {
            Ok(host) => host,
            Err(denied) => return Ok(Err(denied)),
        };
        // Looks again, because they may have lost it since.
        let lost = self.lasting.clone().sandbox_lost(by.clone(), sandbox);
        let opened = Arc::new(Opened::new(by.user_id, host, sandbox, port));
        let note = note_use(self.sandboxes.clone(), opened.clone());
        let lost = async {
            tokio::select! {
                why = lost => why,
                never = note => match never {},
            }
        };
        Ok(self.all.open(opened, lost).map_err(Denied::Unavailable))
    }

    /// The host of a running sandbox, if its owner can open this port there. That is no use of it.
    pub async fn check(
        &self,
        by: &SignedIn,
        sandbox: Uuid,
        port: u16,
    ) -> sqlx::Result<Result<Uuid, Denied>> {
        let host = match self.sandboxes.host_of_running(by, sandbox).await? {
            Ok(host) => host,
            Err(denied) => return Ok(Err(denied)),
        };
        if self.sandboxes.hosts.is_too_old_for_ports(host) {
            return Ok(Denied::unavailable(WORKER_TOO_OLD));
        }
        // The list leaves out what the helper needs. That can depend on the network, and if that
        // changes later, the helper refuses.
        if own_port(port, true).is_some() {
            let sandbox = self.sandboxes.get(by, sandbox).await?;
            let network = sandbox.and_then(|sandbox| sandbox.network);
            if let Some(problem) = own_port(port, network != Some(NetworkKind::Normal)) {
                let problem = format!("{problem} Choose another one.");
                return Ok(Err(Denied::Unavailable(problem)));
            }
        }
        Ok(Ok(host))
    }

    /// Opens a port for someone whom the owner of its sandbox shows it to, until `lost` says why not. It
    /// doesn't count as use of the sandbox. The caller has checked everything.
    pub fn open_shared(
        &self,
        visitor: &SignedIn,
        (host, owner): (Uuid, Uuid),
        (sandbox, port): (Uuid, u16),
        shared: Uuid,
        lost: impl Future<Output = Option<String>> + Send + 'static,
    ) -> Result<Uuid, Denied> {
        let opened = Opened {
            owner,
            shared: Some(shared),
            ..Opened::new(visitor.user_id, host, sandbox, port)
        };
        let opened = self.all.open(Arc::new(opened), lost);
        opened.map_err(Denied::Unavailable)
    }

    /// Cuts off everyone whom an owner showed this to.
    pub fn close_shared(&self, shared: Uuid, because: &str) {
        let all: Vec<_> = lock(&self.all.0).values().cloned().collect();
        for one in all.iter().filter(|one| one.shared == Some(shared)) {
            one.close(because);
        }
    }

    /// Cuts everything that goes through it.
    pub fn close(&self, id: Uuid) {
        if let Some(opened) = self.all.get(id) {
            opened.closed.cancel();
        }
    }

    /// Nothing if it is closed.
    pub fn get(&self, id: Uuid) -> Option<Arc<Opened>> {
        self.all.get(id)
    }

    /// Whether someone can open another one.
    pub fn has_room(&self, person: Uuid) -> bool {
        lock(&self.all.0)
            .values()
            .filter(|one| one.counts_for(person))
            .count()
            < MOST_OPENED
    }

    pub fn is_open(&self, id: Uuid) -> bool {
        self.all.get(id).is_some()
    }

    /// Whoever asks has to know that this belongs to the person who opened it.
    pub async fn connect(&self, id: Uuid) -> Result<Connection, NoConnection> {
        let opened = self.all.get(id).ok_or(NoConnection::Closed)?;
        let connect = async {
            let visiting = if opened.shared.is_some() {
                Some(self.visiting.visit(opened.sandbox).await?)
            } else {
                None
            };
            let place = self.places.take(opened.host, opened.sandbox).await?;
            let place = Place {
                _visiting: visiting,
                ..place
            };
            let reached = timeout(LONGEST_CONNECT, self.reach(&opened)).await;
            match reached.unwrap_or_else(|_| Err(LOST_HOST.into())) {
                Ok(program) => Ok(Connection::new(program?, opened.clone(), place)),
                Err(problem) => {
                    drop(place);
                    // A sandbox that stops can be quicker than whoever closes its ports.
                    sleep(FIND_OUT_WHY).await;
                    Err(problem)
                }
            }
        };
        opened.unless_closed(connect).await
    }

    /// The inner problem is about the program, and the outer one about its sandbox.
    async fn reach(&self, opened: &Opened) -> Result<Result<Stream, String>, String> {
        let hosts = &self.sandboxes.hosts;
        let open = hosts.open_port(opened.host, opened.sandbox, opened.owner);
        let mut stream = open.await?;
        let connect = Connect {
            port: opened.port.into(),
        };
        let request = HelperRequest {
            body: Some(helper_request::Body::Connect(connect)),
        };
        let answer = async {
            streams::write(&mut stream, &request).await?;
            streams::read::<HelperReply>(&mut stream).await
        };
        match answer.await.map_err(|_| LOST_HOST)?.body {
            Some(Body::Done(_)) => Ok(Ok(stream)),
            Some(Body::Problem(problem)) => Ok(Err(problem.chars().take(300).collect())),
            _ => Err(LOST_HOST.into()),
        }
    }
}

/// Tells the database now and then that someone uses it, so that the sandbox stays awake.
async fn note_use(sandboxes: Sandboxes, opened: Arc<Opened>) -> Infallible {
    loop {
        sleep(NOTE_EVERY).await;
        let used = lock(&opened.used).elapsed() < NOTE_EVERY;
        if used && let Err(error) = sandboxes.note_preview(opened.sandbox).await {
            tracing::warn!(%error, "can't note that an opened port is in use");
        }
    }
}

pub struct Opened {
    /// Who has it open.
    by: Uuid,
    /// Whose sandbox it is.
    owner: Uuid,
    /// How its owner let someone else in.
    shared: Option<Uuid>,
    host: Uuid,
    sandbox: Uuid,
    port: u16,
    used: Mutex<Instant>,
    closed: CancellationToken,
    /// Why, in words to show the owner. Set before it is closed.
    because: OnceLock<String>,
}

impl Opened {
    fn new(by: Uuid, host: Uuid, sandbox: Uuid, port: u16) -> Self {
        Self {
            by,
            owner: by,
            shared: None,
            host,
            sandbox,
            port,
            used: Mutex::new(Instant::now()),
            closed: CancellationToken::new(),
            because: OnceLock::new(),
        }
    }

    fn counts_for(&self, person: Uuid) -> bool {
        self.by == person && !self.is_closed()
    }

    pub fn is_closed(&self) -> bool {
        self.closed.is_cancelled()
    }

    /// Cuts everything that goes through it.
    pub fn close(&self, because: &str) {
        // The first reason counts.
        let _ = self.because.set(because.into());
        self.closed.cancel();
    }

    /// Returns once it is closed, and why if anyone knows.
    pub async fn closed(&self) -> Option<String> {
        self.closed.cancelled().await;
        self.because.get().cloned()
    }

    fn use_now(&self) {
        *lock(&self.used) = Instant::now();
    }

    async fn unused(&self) {
        loop {
            let until = *lock(&self.used) + UNUSED_FOR;
            if until <= Instant::now() {
                return;
            }
            sleep_until(until).await;
        }
    }

    async fn unless_closed<T>(
        &self,
        work: impl Future<Output = Result<T, String>>,
    ) -> Result<T, NoConnection> {
        tokio::select! {
            biased;
            () = self.closed.cancelled() => Err(NoConnection::Closed),
            done = work => done.map_err(NoConnection::Problem),
        }
    }
}

#[derive(Clone, Default)]
struct All(Arc<Mutex<HashMap<Uuid, Arc<Opened>>>>);

impl All {
    /// Keeps it until it is closed, nobody used it for long, or `lost` says why it has to end.
    fn open(
        &self,
        opened: Arc<Opened>,
        lost: impl Future<Output = Option<String>> + Send + 'static,
    ) -> Result<Uuid, String> {
        let id = Uuid::new_v4();
        let mut all = lock(&self.0);
        if all.values().filter(|one| one.counts_for(opened.by)).count() >= MOST_OPENED {
            return Err(format!(
                "You have {MOST_OPENED} ports open already. Close one first."
            ));
        }
        all.insert(id, opened.clone());
        drop(all);
        let all = self.clone();
        tokio::spawn(async move {
            let because = tokio::select! {
                because = lost => because,
                () = opened.unused() => Some("Nobody used it for 24 hours.".into()),
                () = opened.closed.cancelled() => None,
            };
            lock(&all.0).remove(&id);
            match because {
                Some(because) => opened.close(&because),
                None => opened.closed.cancel(),
            }
        });
        Ok(id)
    }

    fn get(&self, id: Uuid) -> Option<Arc<Opened>> {
        let found = lock(&self.0).get(&id)?.clone();
        (!found.closed.is_cancelled()).then_some(found)
    }
}

/// How many connections go to each host and each sandbox. Each place in use keeps its own count
/// alive.
#[derive(Clone, Default)]
struct Places(Arc<Mutex<HashMap<Uuid, Weak<Semaphore>>>>);

struct Place {
    _on_host: OwnedSemaphorePermit,
    _in_sandbox: OwnedSemaphorePermit,
    _visiting: Option<OwnedSemaphorePermit>,
}

impl Places {
    fn of(&self, id: Uuid, most: usize) -> Arc<Semaphore> {
        let mut all = lock(&self.0);
        if let Some(places) = all.get(&id).and_then(Weak::upgrade) {
            return places;
        }
        all.retain(|_, places| places.strong_count() > 0);
        let places = Arc::new(Semaphore::new(most));
        all.insert(id, Arc::downgrade(&places));
        places
    }

    async fn take(&self, host: Uuid, sandbox: Uuid) -> Result<Place, String> {
        // First in the sandbox. What waits there must not take a place from others on the host.
        let in_sandbox = self.of(sandbox, MOST_IN_SANDBOX);
        let on_host = self.of(host, MOST_ON_HOST);
        let until = Instant::now() + LONGEST_WAIT;
        let wait = async |places: Arc<Semaphore>, full: String| {
            let place = tokio::time::timeout_at(until, places.acquire_owned()).await;
            place.ok().and_then(Result::ok).ok_or(full)
        };
        let full = format!("This sandbox has {MOST_IN_SANDBOX} connections open already.");
        let in_sandbox = wait(in_sandbox, full).await?;
        let full = "This machine has too many connections open already.".into();
        Ok(Place {
            _on_host: wait(on_host, full).await?,
            _in_sandbox: in_sandbox,
            _visiting: None,
        })
    }

    async fn visit(&self, sandbox: Uuid) -> Result<OwnedSemaphorePermit, String> {
        let place = timeout(
            LONGEST_WAIT,
            self.of(sandbox, MOST_VISITING).acquire_owned(),
        )
        .await;
        place.ok().and_then(Result::ok).ok_or_else(|| {
            "Too many people look at this preview right now. Try again in a moment.".into()
        })
    }
}

/// A connection to a program in a sandbox. Reading and writing fail once its port is closed.
pub struct Connection {
    stream: Stream,
    port: Arc<Opened>,
    /// One for each direction, because different tasks may wait for them.
    closed: [Pin<Box<WaitForCancellationFutureOwned>>; 2],
    _place: Place,
}

const READING: usize = 0;
const WRITING: usize = 1;

impl Connection {
    fn new(stream: Stream, port: Arc<Opened>, place: Place) -> Self {
        port.use_now();
        let closed = [(); 2].map(|()| Box::pin(port.closed.clone().cancelled_owned()));
        Self {
            stream,
            port,
            closed,
            _place: place,
        }
    }

    fn check(&mut self, direction: usize, context: &mut Context) -> io::Result<()> {
        match self.closed[direction].as_mut().poll(context) {
            Poll::Ready(()) => Err(io::ErrorKind::ConnectionAborted.into()),
            Poll::Pending => Ok(()),
        }
    }
}

impl AsyncRead for Connection {
    fn poll_read(
        mut self: Pin<&mut Self>,
        context: &mut Context,
        buffer: &mut ReadBuf,
    ) -> Poll<io::Result<()>> {
        self.check(READING, context)?;
        let before = buffer.filled().len();
        ready!(Pin::new(&mut self.stream).poll_read(context, buffer))?;
        if buffer.filled().len() > before {
            self.port.use_now();
        }
        Poll::Ready(Ok(()))
    }
}

impl AsyncWrite for Connection {
    fn poll_write(
        mut self: Pin<&mut Self>,
        context: &mut Context,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        self.check(WRITING, context)?;
        let written = ready!(Pin::new(&mut self.stream).poll_write(context, bytes))?;
        self.port.use_now();
        Poll::Ready(Ok(written))
    }

    fn poll_flush(mut self: Pin<&mut Self>, context: &mut Context) -> Poll<io::Result<()>> {
        self.check(WRITING, context)?;
        Pin::new(&mut self.stream).poll_flush(context)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, context: &mut Context) -> Poll<io::Result<()>> {
        self.check(WRITING, context)?;
        Pin::new(&mut self.stream).poll_shutdown(context)
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use std::future::pending;

    use swarm_protocol::streams::{End, connect, refuse};
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt, duplex, split},
        sync::{mpsc, oneshot},
    };

    use super::*;

    const RILEY: Uuid = Uuid::from_u128(1);
    const ALEX: Uuid = Uuid::from_u128(2);
    const HOST: Uuid = Uuid::from_u128(3);
    const SANDBOX: Uuid = Uuid::from_u128(4);
    const HOUR: Duration = Duration::from_secs(60 * 60);

    fn port(by: Uuid) -> Arc<Opened> {
        Arc::new(Opened::new(by, HOST, SANDBOX, 3000))
    }

    /// A stream, and its other end in the sandbox.
    async fn stream() -> (Stream, Stream) {
        let (near, far) = duplex(1024);
        let (opener, work) = connect(near, End::Near(8, 0), refuse);
        tokio::spawn(work);
        let (accepted, mut streams) = mpsc::channel(1);
        let accept = move |stream| {
            let accepted = accepted.clone();
            async move { drop(accepted.send(stream).await) }
        };
        tokio::spawn(connect(far, End::Far(8, 0), accept).1);
        let mut near = opener.open().await.unwrap();
        // The other end only learns of it from the first bytes.
        near.write_all(b"!").await.unwrap();
        near.flush().await.unwrap();
        let mut far = streams.recv().await.unwrap();
        assert_eq!(far.read_u8().await.unwrap(), b'!');
        (near, far)
    }

    async fn connection(all: &All, id: Uuid) -> (Connection, Stream) {
        let (near, far) = stream().await;
        let place = Places::default().take(HOST, SANDBOX).await.unwrap();
        (Connection::new(near, all.get(id).unwrap(), place), far)
    }

    #[tokio::test(start_paused = true)]
    async fn losing_the_sandbox_cuts_both_directions_at_once() {
        let all = All::default();
        let (lose, lost) = oneshot::channel::<()>();
        let gone = async { lost.await.ok().map(|()| "It stopped.".into()) };
        let id = all.open(port(RILEY), gone).unwrap();
        let opened = all.get(id).unwrap();
        let (connection, mut far) = connection(&all, id).await;
        let (mut from, mut to) = split(connection);
        let reading = tokio::spawn(async move { from.read_u8().await });
        // Nobody reads this, so it waits.
        let writing = tokio::spawn(async move { to.write_all(&vec![0; 9_000_000]).await });
        sleep(Duration::from_secs(1)).await;
        assert!(!reading.is_finished() && !writing.is_finished());

        lose.send(()).unwrap();
        let over = async { (reading.await.unwrap(), writing.await.unwrap()) };
        let (read, written) = timeout(Duration::from_secs(1), over).await.unwrap();
        for error in [read.unwrap_err(), written.unwrap_err()] {
            assert_eq!(error.kind(), io::ErrorKind::ConnectionAborted);
        }
        assert!(all.get(id).is_none() && lock(&all.0).is_empty());
        assert_eq!(opened.closed().await.unwrap(), "It stopped.");
        // The program hears it too.
        let rest = async { far.read_to_end(&mut Vec::new()).await };
        let _ = timeout(Duration::from_secs(1), rest).await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn a_port_closes_after_a_day_without_use() {
        let all = All::default();
        let id = all.open(port(RILEY), pending()).unwrap();
        sleep(20 * HOUR).await;
        let (mut used, mut far) = connection(&all, id).await;
        sleep(20 * HOUR).await;
        far.write_all(b"news").await.unwrap();
        far.flush().await.unwrap();
        used.read_exact(&mut [0; 4]).await.unwrap();
        // A connection where nothing happens doesn't count.
        sleep(23 * HOUR).await;
        assert!(all.get(id).is_some());
        sleep(2 * HOUR).await;
        assert!(all.get(id).is_none());
        assert!(used.read_u8().await.is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn nobody_opens_ports_without_end() {
        let all = All::default();
        let ids: Vec<_> = (0..MOST_OPENED)
            .map(|_| all.open(port(RILEY), pending()).unwrap())
            .collect();
        assert!(all.open(port(RILEY), pending()).is_err());
        assert!(all.open(port(ALEX), pending()).is_ok());
        all.get(ids[0]).unwrap().closed.cancel();
        // At once, also before anyone cleaned up.
        assert!(all.get(ids[0]).is_none());
        sleep(Duration::from_secs(1)).await;
        assert!(all.open(port(RILEY), pending()).is_ok());
    }

    #[tokio::test(start_paused = true)]
    async fn connections_wait_for_their_turn() {
        let places = Places::default();
        let mut taken = Vec::new();
        for _ in 0..MOST_IN_SANDBOX {
            taken.push(places.take(HOST, SANDBOX).await.unwrap());
        }
        let start = Instant::now();
        let full = places.take(HOST, SANDBOX).await.err().unwrap();
        assert_eq!(full, "This sandbox has 64 connections open already.");
        assert_eq!(start.elapsed(), LONGEST_WAIT);

        let start = Instant::now();
        let free = async {
            sleep(Duration::from_secs(3)).await;
            taken.pop();
        };
        let (next, ()) = tokio::join!(places.take(HOST, SANDBOX), free);
        assert!(next.is_ok());
        assert_eq!(start.elapsed(), Duration::from_secs(3));
        taken.push(next.unwrap());

        // Other sandboxes there go on, until the host has too many.
        for n in MOST_IN_SANDBOX..MOST_ON_HOST {
            let other = Uuid::from_u128(100 + n as u128 / 64);
            taken.push(places.take(HOST, other).await.unwrap());
        }
        let full = places.take(HOST, Uuid::from_u128(5)).await.err().unwrap();
        assert!(full.starts_with("This machine has too many"), "{full}");
        let elsewhere = places.take(Uuid::from_u128(6), Uuid::from_u128(7)).await;
        taken.push(elsewhere.unwrap());

        // Nothing is counted twice or kept for ever.
        taken.clear();
        assert!(places.take(HOST, SANDBOX).await.is_ok());
        assert_eq!(lock(&places.0).len(), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn closing_ends_what_still_connects() {
        let opened = port(RILEY);
        let connect = opened.unless_closed(pending::<Result<(), String>>());
        let close = async {
            sleep(Duration::from_secs(1)).await;
            opened.closed.cancel();
        };
        let (connected, ()) = tokio::join!(connect, close);
        assert_eq!(connected, Err(NoConnection::Closed));
    }
}
