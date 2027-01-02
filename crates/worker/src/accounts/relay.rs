//! There is one connection to each sandbox, and everything in there ends with it. So it stays open
//! here, and those who connect get one that leads through it.

use std::sync::{Arc, Mutex, PoisonError};

use swarm_protocol::{
    SANDBOX_CONNECTIONS, SANDBOX_REQUESTS,
    streams::{self, End, Opener, Stream},
};
use tokio::{
    io::{AsyncRead, AsyncWrite, copy_bidirectional, duplex},
    task::JoinSet,
};

const BUFFER: usize = 64 * 1024;
/// A new connection may come while an old one still has requests.
const MOST_REQUESTS: usize = 2 * SANDBOX_REQUESTS;

/// Ends the sandbox when dropped.
pub struct Relay {
    helper: Opener,
    workers: Workers,
    work: Mutex<JoinSet<()>>,
}

/// Leads to those who have connected. The last one that is still there answers what the sandbox asks.
type Workers = Arc<Mutex<Vec<Opener>>>;

impl Relay {
    pub fn new(helper: impl AsyncRead + AsyncWrite + Send + Unpin + 'static) -> Self {
        let workers = Workers::default();
        let asked = workers.clone();
        let end = End::Near(MOST_REQUESTS, SANDBOX_CONNECTIONS);
        let (helper, connection) = streams::connect(helper, end, move |stream| {
            let worker = {
                let workers = asked.lock().unwrap_or_else(PoisonError::into_inner);
                workers.iter().rfind(|one| !one.is_closed()).cloned()
            };
            async move {
                // Whoever asks hears that nobody answers, because this drops the stream.
                if let Some(worker) = worker {
                    pass_on(stream, &worker).await;
                }
            }
        });
        let mut work = JoinSet::new();
        work.spawn(connection);
        Self {
            helper,
            workers,
            work: Mutex::new(work),
        }
    }

    pub fn has_ended(&self) -> bool {
        self.helper.is_closed()
    }

    /// A new connection to the helper. It ends with the helper, but not the other way round.
    pub fn connect(&self) -> impl AsyncRead + AsyncWrite + Send + Unpin + 'static {
        let (near, far) = duplex(BUFFER);
        let helper = self.helper.clone();
        let end = End::Far(SANDBOX_REQUESTS, SANDBOX_CONNECTIONS);
        let (worker, connection) = streams::connect(far, end, move |stream| {
            let helper = helper.clone();
            async move { pass_on(stream, &helper).await }
        });
        {
            let mut workers = self.workers.lock().unwrap_or_else(PoisonError::into_inner);
            workers.retain(|one| !one.is_closed());
            workers.push(worker);
        }
        let helper = self.helper.clone();
        let mut work = self.work.lock().unwrap_or_else(PoisonError::into_inner);
        // Those that are over.
        while work.try_join_next().is_some() {}
        work.spawn(async move {
            tokio::select! {
                () = connection => {}
                () = helper.closed() => {}
            }
        });
        near
    }
}

/// Either side may be done with sending before the other one is.
async fn pass_on(mut from: Stream, to: &Opener) {
    if let Ok(mut to) = to.open().await {
        // Failing means that one of them has left, and then the other one hears that too.
        let _ = copy_bidirectional(&mut from, &mut to).await;
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt, DuplexStream},
        sync::mpsc,
        time::timeout,
    };

    use super::*;

    /// Takes the place of the helper. Returns what it can ask with, and what it is asked.
    fn helper(io: DuplexStream) -> (Opener, mpsc::UnboundedReceiver<Stream>, JoinSet<()>) {
        let (sender, asked) = mpsc::unbounded_channel();
        let end = End::Far(SANDBOX_REQUESTS, SANDBOX_CONNECTIONS);
        let (opener, connection) = streams::connect(io, end, move |stream| {
            let _ = sender.send(stream);
            async {}
        });
        let mut work = JoinSet::new();
        work.spawn(connection);
        (opener, asked, work)
    }

    /// Takes the place of the worker.
    fn worker(relay: &Relay) -> (Opener, mpsc::UnboundedReceiver<Stream>, JoinSet<()>) {
        let (sender, asked) = mpsc::unbounded_channel();
        let end = End::Near(SANDBOX_REQUESTS, SANDBOX_CONNECTIONS);
        let (opener, connection) = streams::connect(relay.connect(), end, move |stream| {
            let _ = sender.send(stream);
            async {}
        });
        let mut work = JoinSet::new();
        work.spawn(connection);
        (opener, asked, work)
    }

    async fn soon<T>(what: impl Future<Output = T>) -> T {
        timeout(Duration::from_secs(5), what).await.unwrap()
    }

    /// Sends a request and its answer, each until its end.
    async fn talks(opener: &Opener, asked: &mut mpsc::UnboundedReceiver<Stream>) {
        let mut asks = opener.open().await.unwrap();
        asks.write_all(b"question").await.unwrap();
        asks.shutdown().await.unwrap();
        let mut answers = soon(asked.recv()).await.unwrap();
        let mut text = String::new();
        soon(answers.read_to_string(&mut text)).await.unwrap();
        assert_eq!(text, "question");
        // The other direction still works.
        let long = vec![7; 1_000_000];
        let answer = async {
            answers.write_all(&long).await.unwrap();
            answers.shutdown().await.unwrap();
        };
        let mut heard = Vec::new();
        let (_, read) = soon(async { tokio::join!(answer, asks.read_to_end(&mut heard)) }).await;
        read.unwrap();
        assert!(heard == long);
    }

    #[tokio::test]
    async fn connections_come_and_go_and_the_sandbox_stays() {
        let (here, there) = duplex(1024);
        let relay = Relay::new(here);
        let (inside, mut asked_inside, _work) = helper(there);

        // Nobody is there to answer yet.
        let mut lost = inside.open().await.unwrap();
        lost.write_all(b"question").await.unwrap();
        assert_eq!(soon(lost.read(&mut [0])).await.unwrap_or(0), 0);

        let (first, mut asked_first, first_work) = worker(&relay);
        talks(&first, &mut asked_inside).await;
        talks(&inside, &mut asked_first).await;
        let (second, mut asked_second, _second_work) = worker(&relay);
        talks(&first, &mut asked_inside).await;
        talks(&second, &mut asked_inside).await;
        // Only the last one hears questions from inside, for as long as it is there.
        talks(&inside, &mut asked_second).await;
        assert!(asked_first.try_recv().is_err());
        let (third, _, third_work) = worker(&relay);
        talks(&third, &mut asked_inside).await;
        drop((third, third_work));
        talks(&second, &mut asked_inside).await;
        talks(&inside, &mut asked_second).await;

        let mut waits = first.open().await.unwrap();
        waits.write_u8(1).await.unwrap();
        let mut waits_inside = soon(asked_inside.recv()).await.unwrap();
        assert_eq!(waits_inside.read_u8().await.unwrap(), 1);
        drop((first, first_work));
        // So the helper can end what nobody waits for any more.
        assert!(soon(waits_inside.read_u8()).await.is_err());
        talks(&second, &mut asked_inside).await;
        assert!(!relay.has_ended());

        drop(relay);
        soon(inside.closed()).await;
        soon(second.closed()).await;
    }

    /// As from a program that connects to the helper and leaves again.
    #[tokio::test]
    async fn a_question_without_a_byte_ends_everywhere() {
        let (here, there) = duplex(1024);
        let relay = Relay::new(here);
        let (inside, mut asked_inside, _work) = helper(there);
        let (worker, mut asked, _worker_work) = worker(&relay);
        for (from, asked) in [(&inside, &mut asked), (&worker, &mut asked_inside)] {
            let mut asks = from.open().await.unwrap();
            asks.shutdown().await.unwrap();
            let mut question = soon(asked.recv()).await.unwrap();
            assert_eq!(soon(question.read(&mut [0])).await.unwrap(), 0);
            drop(question);
            assert_eq!(soon(asks.read(&mut [0])).await.unwrap(), 0);
        }
    }

    #[tokio::test]
    async fn everybody_hears_that_the_helper_has_ended() {
        let (here, there) = duplex(1024);
        let relay = Relay::new(here);
        let (inside, mut asked, work) = helper(there);
        let (first, _, _first_work) = worker(&relay);
        talks(&first, &mut asked).await;
        let mut waits = first.open().await.unwrap();
        waits.write_u8(1).await.unwrap();
        drop((inside, work, asked));
        assert!(soon(waits.read_u8()).await.is_err());
        soon(first.closed()).await;
        assert!(relay.has_ended());
        // It may only look as if it ran.
        let (late, _, _late_work) = worker(&relay);
        soon(late.closed()).await;
    }

    /// The most that a sandbox may ask at once is the same as without this.
    #[tokio::test]
    async fn a_hostile_helper_only_gets_so_many_answers() {
        let (here, there) = duplex(1024);
        let relay = Relay::new(here);
        let (sender, _asked) = mpsc::unbounded_channel();
        let end = End::Far(0, 4 * SANDBOX_CONNECTIONS);
        let (inside, connection) = streams::connect(there, end, streams::refuse);
        let mut work = JoinSet::new();
        work.spawn(connection);
        let near = End::Near(SANDBOX_REQUESTS, SANDBOX_CONNECTIONS);
        let (_worker, connection) = streams::connect(relay.connect(), near, move |stream| {
            let _ = sender.send(stream);
            async {}
        });
        work.spawn(connection);
        let mut all = Vec::new();
        for _ in 0..SANDBOX_CONNECTIONS + 20 {
            let mut stream = inside.open().await.unwrap();
            stream.write_u8(1).await.unwrap();
            all.push(stream);
        }
        let mut refused = 0;
        for stream in &mut all {
            let ended = timeout(Duration::from_millis(20), stream.read_u8()).await;
            refused += usize::from(ended.is_ok());
        }
        assert_eq!(refused, 20);
        assert!(!relay.has_ended());
    }
}
