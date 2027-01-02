//! Carries many streams over one connection. Each has its own flow control, so a
//! slow or busy one doesn't hold up the others. Either side can open them.

use std::{
    any::TypeId,
    collections::VecDeque,
    future::poll_fn,
    io,
    pin::Pin,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicUsize, Ordering::Relaxed},
    },
    task::{Context, Poll, ready},
};

use bytes::Bytes;
use futures_util::{SinkExt, stream};
use prost::Message;
use tokio::{
    io::{
        AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufWriter, ReadBuf, copy, join, split,
    },
    sync::{Notify, OwnedSemaphorePermit, Semaphore, mpsc, oneshot},
    task::{JoinSet, coop},
};
use tokio_util::{
    compat::{Compat, FuturesAsyncReadCompatExt, TokioAsyncReadCompatExt},
    io::{CopyToBytes, SinkWriter, StreamReader},
    sync::PollSender,
};
use yamux::{Config, Connection, Mode};

use crate::{LARGEST_MESSAGE, lists, v1::HelperReply};

/// How much one stream may receive before anyone reads it.
const WINDOW: usize = 256 * 1024;
/// Shared by streams that turn out to be fast.
const MORE: usize = 16 * 1024 * 1024;
/// How much of a tunnel may wait before its reader should pause.
const MOST_ARRIVED: usize = 4 * LARGEST_MESSAGE;
/// What each piece takes besides its bytes, or many small ones would hardly count.
const PIECE: usize = 128;

/// Closing it, or dropping it early, tells the other side.
pub struct Stream {
    inner: Compat<yamux::Stream>,
    places: Vec<OwnedSemaphorePermit>,
}

impl Stream {
    /// Gives this back once the stream is over, or in [`pass_answer_of`] already once whoever answers is done.
    pub fn hold(&mut self, place: OwnedSemaphorePermit) {
        self.places.push(place);
    }
}

impl AsyncRead for Stream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        // As Tokio's own streams do, so that other tasks get their turn.
        let pause = ready!(coop::poll_proceed(cx));
        let read = Pin::new(&mut self.inner).poll_read(cx, buffer);
        if read.is_ready() {
            pause.made_progress();
        }
        read
    }
}

impl AsyncWrite for Stream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write(cx, bytes)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

/// Opens streams on a connection.
#[derive(Clone)]
pub struct Opener {
    requests: mpsc::Sender<oneshot::Sender<yamux::Stream>>,
    places: Arc<Semaphore>,
}

#[derive(Debug, PartialEq)]
pub enum CantOpen {
    /// The most streams are open already.
    Busy,
    Closed,
}

impl Opener {
    /// The other side learns of it with the first bytes written, or once it is closed.
    pub async fn open(&self) -> Result<Stream, CantOpen> {
        let place = self.places.clone().try_acquire_owned();
        let place = place.map_err(|_| CantOpen::Busy)?;
        let (sender, opened) = oneshot::channel();
        let sent = self.requests.send(sender).await;
        sent.map_err(|_| CantOpen::Closed)?;
        let inner = opened.await.map_err(|_| CantOpen::Closed)?.compat();
        Ok(Stream {
            inner,
            places: vec![place],
        })
    }

    pub fn is_closed(&self) -> bool {
        self.requests.is_closed()
    }

    /// Waits until it is.
    pub async fn closed(&self) {
        self.requests.closed().await;
    }
}

/// One end of a connection, and how many streams it may have open at once.
pub enum End {
    /// Opens the first number and accepts the second.
    Near(usize, usize),
    /// The other end, given the same numbers.
    Far(usize, usize),
}

/// Handles every stream the other side opens. The connection works for as long as
/// the returned future runs. Dropping that also ends whatever is being handled.
pub fn connect<T, F>(
    io: T,
    end: End,
    handle: impl FnMut(Stream) -> F,
) -> (Opener, impl Future<Output = ()>)
where
    T: AsyncRead + AsyncWrite + Unpin,
    F: Future<Output = ()> + Send + 'static,
{
    let (mode, ours, all) = match end {
        End::Near(ours, theirs) => (Mode::Client, ours, ours + theirs),
        End::Far(theirs, ours) => (Mode::Server, ours, ours + theirs),
    };
    let (requests, receiver) = mpsc::channel(16);
    let opener = Opener {
        requests,
        places: Arc::new(Semaphore::new(ours)),
    };
    let connection = Connection::new(io.compat(), config(all), mode);
    (opener, work(connection, receiver, handle))
}

async fn work<T, F>(
    mut connection: Connection<Compat<T>>,
    mut requests: mpsc::Receiver<oneshot::Sender<yamux::Stream>>,
    mut handle: impl FnMut(Stream) -> F,
) where
    T: AsyncRead + AsyncWrite + Unpin,
    F: Future<Output = ()> + Send + 'static,
{
    let mut waiting = VecDeque::new();
    let mut handling = JoinSet::new();
    loop {
        let next = poll_fn(|cx| {
            while let Poll::Ready(Some(request)) = requests.poll_recv(cx) {
                waiting.push_back(request);
            }
            while !waiting.is_empty()
                && let Poll::Ready(stream) = connection.poll_new_outbound(cx)
            {
                let (Ok(stream), Some(request)) = (stream, waiting.pop_front()) else {
                    return Poll::Ready(None);
                };
                // Failing means nobody waits for it any more.
                let _ = request.send(stream);
            }
            connection.poll_next_inbound(cx)
        });
        tokio::select! {
            stream = next => {
                let Some(Ok(stream)) = stream else {
                    return;
                };
                let inner = stream.compat();
                handling.spawn(handle(Stream {
                    inner,
                    places: Vec::new(),
                }));
            }
            Some(_) = handling.join_next() => {}
        }
    }
}

/// For an end that doesn't expect any streams.
pub async fn refuse(_: Stream) {}

fn config(most: usize) -> Config {
    // Going over this ends the whole connection, and closed streams still count
    // until both sides are done with them. So leave room above our own limit.
    let streams = most * 4;
    let mut config = Config::default();
    // The library insists on this order.
    config.set_max_connection_receive_window(None);
    config.set_max_num_streams(streams);
    config.set_max_connection_receive_window(Some(streams * WINDOW + MORE));
    config
}

/// Passes on a request and its answer. Unlike when copying in both directions, everything is over
/// as soon as the answer is, even if whoever asked stays.
pub async fn pass_answer(
    asks: impl AsyncRead + AsyncWrite + Unpin,
    answers: impl AsyncRead + AsyncWrite + Unpin,
) {
    let (mut request, mut to_asker) = split(asks);
    let (mut answer, mut to_answerer) = split(answers);
    let asking = async {
        let _ = copy(&mut request, &mut to_answerer).await;
        // This is also how the other side hears that nobody waits any more.
        let _ = to_answerer.shutdown().await;
        std::future::pending::<()>().await;
    };
    tokio::select! {
        () = asking => {}
        _ = copy(&mut answer, &mut to_asker) => {
            let _ = to_asker.shutdown().await;
        }
    }
}

/// The same for an answer that comes on a stream of ours. Once whoever answers is done, everything that the
/// stream holds is given back, even if whoever asked takes nothing more. A slow one still gets the rest.
pub async fn pass_answer_of(
    asks: impl AsyncRead + AsyncWrite + Unpin,
    mut answers: Stream,
    rests: &Rests,
) {
    let (mut request, mut to_asker) = split(asks);
    let rest = {
        // All but its place on the connection, which it needs until it is dropped.
        let mut held = answers.places.split_off(answers.places.len().min(1));
        let remote = answers.inner.get_ref().remote();
        let (mut answer, mut to_answerer) = split(answers);
        let asking = async {
            let _ = copy(&mut request, &mut to_answerer).await;
            // This is also how the other side hears that nobody waits any more.
            let _ = to_answerer.shutdown().await;
            std::future::pending::<()>().await;
        };
        let answering = async {
            let mut bytes = vec![0; 8 * 1024];
            let mut is_flushed = true;
            // Since whoever answers is done.
            let mut waits: Option<(Waits, oneshot::Receiver<()>)> = None;
            loop {
                let read = tokio::select! {
                    biased;
                    read = answer.read(&mut bytes) => read,
                    // Only while nothing more is here, because each time takes a while.
                    flushed = to_asker.flush(), if !is_flushed => {
                        flushed.ok()?;
                        is_flushed = true;
                        continue;
                    }
                };
                let Ok(count @ 1..) = read else { break };
                is_flushed = false;
                let mut left = &bytes[..count];
                while !left.is_empty() {
                    let is_waiting = waits.is_some();
                    let cut_off = async {
                        match &mut waits {
                            Some((_, cut_off)) => drop(cut_off.await),
                            None => std::future::pending().await,
                        }
                    };
                    tokio::select! {
                        biased;
                        taken = to_asker.write(left) => {
                            let Ok(count @ 1..) = taken else { return None };
                            left = &left[count..];
                            if let Some((place, _)) = &waits {
                                place.moved();
                            }
                        }
                        () = cut_off => return None,
                        () = poll_fn(|cx| remote.poll_closed(cx)), if !is_waiting => {
                            held.clear();
                            waits = Some(rests.wait());
                        }
                    }
                    if waits.is_some() && remote.unread() <= WINDOW {
                        let mut rest = Vec::with_capacity(left.len() + remote.unread());
                        rest.extend(left);
                        // All of it is here already.
                        let _ = answer.read_to_end(&mut rest).await;
                        return Some((rest, waits));
                    }
                }
            }
            Some((Vec::new(), waits))
        };
        tokio::select! {
            () = asking => return,
            rest = answering => rest,
        }
    };
    // Otherwise whoever asked has left, or was cut off.
    let Some((rest, waits)) = rest else { return };
    let Some((place, cut_off)) = waits else {
        let _ = to_asker.shutdown().await;
        return;
    };
    let passing = async {
        let mut left = &rest[..];
        while !left.is_empty() {
            let count = to_asker.write(left).await?;
            if count == 0 {
                return Err(io::ErrorKind::WriteZero.into());
            }
            left = &left[count..];
            place.moved();
        }
        to_asker.shutdown().await
    };
    tokio::select! {
        _ = passing => {}
        _ = cut_off => {}
    }
}

/// The ends of answers that wait for slow programs in one sandbox. Nearly all take at most as much memory as
/// fits into a stream at first.
pub struct Rests {
    most: usize,
    /// The one that has moved last is at the end.
    waiting: Mutex<Vec<(Arc<()>, oneshot::Sender<()>)>>,
}

impl Rests {
    /// More would take too much memory of a host with many sandboxes.
    pub fn new(most: usize) -> Self {
        Self {
            most,
            waiting: Mutex::default(),
        }
    }

    /// Also hands out how it hears that it is cut off. If there are too many, that happens to the one that
    /// hasn't moved for the longest time.
    fn wait(&self) -> (Waits<'_>, oneshot::Receiver<()>) {
        let (keep, cut_off) = oneshot::channel();
        let place = Arc::new(());
        let mut waiting = self.waiting();
        if waiting.len() >= self.most {
            waiting.remove(0);
        }
        waiting.push((place.clone(), keep));
        (Waits(self, place), cut_off)
    }

    fn waiting(&self) -> MutexGuard<'_, Vec<(Arc<()>, oneshot::Sender<()>)>> {
        self.waiting.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// One of the [`Rests`], until it is dropped.
struct Waits<'a>(&'a Rests, Arc<()>);

impl Waits<'_> {
    fn moved(&self) {
        let mut waiting = self.0.waiting();
        if let Some(at) = waiting
            .iter()
            .position(|(one, _)| Arc::ptr_eq(one, &self.1))
        {
            waiting[at..].rotate_left(1);
        }
    }
}

impl Drop for Waits<'_> {
    fn drop(&mut self) {
        let mut waiting = self.0.waiting();
        waiting.retain(|(one, _)| !Arc::ptr_eq(one, &self.1));
    }
}

/// A connection whose bytes travel inside other messages.
pub struct Tunnel {
    pub arrived: Arrived,
    /// The bytes to send.
    pub leaving: mpsc::Receiver<Bytes>,
}

/// Where to put the bytes that arrive in a tunnel.
pub struct Arrived {
    pieces: mpsc::UnboundedSender<Bytes>,
    waiting: Arc<Waiting>,
}

/// What nobody has taken out yet.
#[derive(Default)]
struct Waiting {
    bytes: AtomicUsize,
    taken: Notify,
}

impl Arrived {
    /// Never waits, so that the messages around the tunnel keep flowing.
    pub fn send(&self, bytes: Bytes) {
        self.waiting.bytes.fetch_add(PIECE + bytes.len(), Relaxed);
        // Fails once the connection is ending anyway.
        let _ = self.pieces.send(bytes);
    }

    /// Whether so much waits that its reader should pause until some of it is taken. The streams may only
    /// take it once they have sent something. So only one side can pause, and the other one has to
    /// read on even while it can't send itself. Otherwise both would wait for each other.
    pub fn is_full(&self) -> bool {
        self.waiting.bytes.load(Relaxed) > MOST_ARRIVED
    }

    /// Waits until something is taken. Only for one reader at a time.
    pub async fn taken(&self) {
        self.waiting.taken.notified().await;
    }
}

impl Tunnel {
    pub fn new() -> (Self, impl AsyncRead + AsyncWrite + Unpin + Send) {
        let (pieces, mut incoming) = mpsc::unbounded_channel::<Bytes>();
        let waiting = Arc::<Waiting>::default();
        let arrived = Arrived {
            pieces,
            waiting: waiting.clone(),
        };
        let (outgoing, leaving) = mpsc::channel(4);
        let incoming = stream::poll_fn(move |cx| {
            incoming.poll_recv(cx).map(|next| {
                let bytes = next?;
                waiting.bytes.fetch_sub(PIECE + bytes.len(), Relaxed);
                waiting.taken.notify_one();
                Some(Ok::<_, io::Error>(bytes))
            })
        });
        let reader = StreamReader::new(incoming);
        let closed = |_| io::Error::from(io::ErrorKind::BrokenPipe);
        let writer = PollSender::new(outgoing).sink_map_err(closed);
        let writer = SinkWriter::new(CopyToBytes::new(writer));
        let io = BufWriter::with_capacity(64 * 1024, join(reader, writer));
        (Self { arrived, leaving }, io)
    }
}

pub async fn write<M: Message>(to: &mut (impl AsyncWrite + Unpin), message: &M) -> io::Result<()> {
    let length = u32::try_from(message.encoded_len()).map_err(io::Error::other)?;
    let mut bytes = Vec::with_capacity(4 + message.encoded_len());
    bytes.extend(length.to_be_bytes());
    message.encode(&mut bytes).map_err(io::Error::other)?;
    to.write_all(&bytes).await?;
    to.flush().await
}

/// Fails if the stream ends first, and with `InvalidData` if it has something else, or a longer list than
/// any helper sends.
pub async fn read<M: Message + Default + 'static>(
    from: &mut (impl AsyncRead + Unpin),
) -> io::Result<M> {
    let length = from.read_u32().await? as usize;
    if length > LARGEST_MESSAGE {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut bytes = vec![0; length];
    from.read_exact(&mut bytes).await?;
    // Here, so that no reader can forget it. Nothing else that comes in streams from outside has lists.
    if TypeId::of::<M>() == TypeId::of::<HelperReply>()
        && !lists::are_short(&bytes, lists::OF_A_HELPER)
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    M::decode(bytes.as_slice()).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use futures_util::{StreamExt, future::BoxFuture};
    use tokio::{
        io::duplex,
        sync::watch,
        time::{sleep, timeout},
    };

    use super::*;

    async fn echo(stream: Stream) {
        let (mut from, mut to) = split(stream);
        let _ = copy(&mut from, &mut to).await;
    }

    #[tokio::test]
    async fn a_stream_nobody_reads_does_not_block_others() {
        let (near, far) = duplex(1024);
        let (opener, work) = connect(near, End::Near(3, 0), refuse);
        tokio::spawn(work);
        tokio::spawn(connect(far, End::Far(3, 0), echo).1);

        let mut stuck = opener.open().await.unwrap();
        let fill = async { while stuck.write_all(&[1; 4096]).await.is_ok() {} };
        assert!(timeout(Duration::from_millis(300), fill).await.is_err());

        let mut other = opener.open().await.unwrap();
        for number in 0..500_u32 {
            other.write_all(&[7; 3000]).await.unwrap();
            other.write_u32(number).await.unwrap();
            other.flush().await.unwrap();
            let mut back = [0; 3000];
            other.read_exact(&mut back).await.unwrap();
            assert_eq!(other.read_u32().await.unwrap(), number);
        }
        let _third = opener.open().await.unwrap();
        assert_eq!(opener.open().await.err(), Some(CantOpen::Busy));
        drop(stuck);
        opener.open().await.unwrap();
    }

    /// As from a program that connects and leaves again. If the other side never heard of it, whoever opened
    /// it would wait for an answer for ever, and keep the only place.
    #[tokio::test]
    async fn a_stream_without_a_byte_ends_on_both_sides() {
        let (near, far) = duplex(1024);
        let (opener, work) = connect(near, End::Near(1, 0), refuse);
        tokio::spawn(work);
        let (heard, mut all_heard) = mpsc::unbounded_channel();
        let answer = move |mut stream: Stream| {
            let heard = heard.clone();
            async move {
                let mut request = Vec::new();
                stream.read_to_end(&mut request).await.unwrap();
                heard.send(request).unwrap();
                stream.write_all(b"nothing").await.unwrap();
                stream.shutdown().await.unwrap();
            }
        };
        tokio::spawn(connect(far, End::Far(1, 0), answer).1);
        for round in 0..20 {
            let mut stream = opener.open().await.unwrap();
            stream.shutdown().await.unwrap();
            let mut said = Vec::new();
            let ends = timeout(Duration::from_secs(3), stream.read_to_end(&mut said)).await;
            assert!(ends.is_ok(), "round {round}");
            assert_eq!(said, b"nothing");
            assert_eq!(all_heard.recv().await, Some(Vec::new()));
        }
    }

    /// Sends without end, and says once it can't any more.
    fn endless(ended: mpsc::UnboundedSender<()>) -> impl FnMut(Stream) -> BoxFuture<'static, ()> {
        move |mut stream| {
            let ended = ended.clone();
            Box::pin(async move {
                while stream.write_all(&[1; 4096]).await.is_ok() {}
                let _ = ended.send(());
            })
        }
    }

    #[tokio::test]
    async fn whoever_still_sends_hears_that_the_other_side_left() {
        for shuts_down_first in [false, true] {
            let (near, far) = duplex(1024);
            let (opener, work) = connect(near, End::Near(3, 0), refuse);
            tokio::spawn(work);
            let (ended, mut end) = mpsc::unbounded_channel();
            tokio::spawn(connect(far, End::Far(3, 0), endless(ended)).1);

            let mut stream = opener.open().await.unwrap();
            stream.write_all(b"!").await.unwrap();
            stream.flush().await.unwrap();
            // Until it may not send any more.
            sleep(Duration::from_millis(500)).await;
            if shuts_down_first {
                stream.shutdown().await.unwrap();
            }
            drop(stream);
            let heard = timeout(Duration::from_secs(3), end.recv()).await;
            assert!(heard.is_ok(), "shut down first: {shuts_down_first}");
        }
    }

    /// As from a program through the helper and the worker to the server.
    async fn is_free_again(says_so_first: bool) -> bool {
        let (worker, server) = duplex(1024);
        let (to_server, work) = connect(worker, End::Near(3, 0), refuse);
        tokio::spawn(work);
        let (ended, _end) = mpsc::unbounded_channel();
        tokio::spawn(connect(server, End::Far(3, 0), endless(ended)).1);

        let places = Arc::new(Semaphore::new(1));
        let (helper, worker) = duplex(1024);
        let (to_worker, work) = connect(helper, End::Near(3, 0), refuse);
        tokio::spawn(work);
        let shared = places.clone();
        let pass = move |stream| {
            let (to_server, shared) = (to_server.clone(), shared.clone());
            async move {
                let mut server = to_server.open().await.unwrap();
                server.hold(shared.try_acquire_owned().unwrap());
                pass_answer(stream, server).await;
            }
        };
        tokio::spawn(connect(worker, End::Far(3, 0), pass).1);

        let (mut program, inside) = duplex(1024);
        let stream = to_worker.open().await.unwrap();
        tokio::spawn(pass_answer(inside, stream));
        program.write_all(b"!").await.unwrap();
        program.read_u8().await.unwrap();
        // It takes nothing more, and then ends.
        sleep(Duration::from_millis(500)).await;
        assert_eq!(places.available_permits(), 0);
        if says_so_first {
            program.shutdown().await.unwrap();
            sleep(Duration::from_millis(100)).await;
        }
        drop(program);
        timeout(Duration::from_secs(3), places.acquire())
            .await
            .is_ok()
    }

    #[tokio::test]
    async fn a_place_is_free_once_the_program_left() {
        assert!(is_free_again(true).await, "it sent its end first");
        let mut stuck = 0;
        for _ in 0..20 {
            stuck += usize::from(!is_free_again(false).await);
        }
        assert_eq!(stuck, 0, "of 20 that left at once");
    }

    /// Asks through someone who passes on the answer, and hands out what the program has and the only place.
    fn asks_for(
        rests: &Arc<Rests>,
        answer: impl FnMut(Stream) -> BoxFuture<'static, ()> + Send + 'static,
    ) -> (tokio::io::DuplexStream, Arc<Semaphore>) {
        let (worker, server) = duplex(1024);
        let (to_server, work) = connect(worker, End::Near(3, 0), refuse);
        tokio::spawn(work);
        tokio::spawn(connect(server, End::Far(3, 0), answer).1);
        let (program, inside) = duplex(1024);
        let places = Arc::new(Semaphore::new(1));
        let place = places.clone().try_acquire_owned().unwrap();
        let rests = rests.clone();
        tokio::spawn(async move {
            let mut server = to_server.open().await.unwrap();
            server.write_all(b"!").await.unwrap();
            server.hold(place);
            pass_answer_of(inside, server, &rests).await;
        });
        (program, places)
    }

    fn sends(size: usize) -> impl FnMut(Stream) -> BoxFuture<'static, ()> {
        move |mut stream| {
            Box::pin(async move {
                let _ = stream.write_all(&vec![7; size]).await;
                let _ = stream.shutdown().await;
            })
        }
    }

    async fn is_free(places: &Semaphore) -> bool {
        let place = timeout(Duration::from_secs(3), places.acquire());
        place.await.is_ok()
    }

    #[tokio::test]
    async fn a_slow_program_gets_the_rest_without_a_place() {
        let rests = Arc::new(Rests::new(16));
        // The second is more than fits into a stream, so its place only comes back once some of it is taken.
        for size in [200_000, 600_000] {
            let (mut program, places) = asks_for(&rests, sends(size));
            let mut taken = vec![0; size - 200_000];
            program.read_exact(&mut taken).await.unwrap();
            assert!(is_free(&places).await, "{size}");
            let mut rest = Vec::new();
            program.read_to_end(&mut rest).await.unwrap();
            assert_eq!(taken.len() + rest.len(), size);
        }
        assert!(rests.waiting().is_empty());
    }

    #[tokio::test]
    async fn only_so_many_rests_wait() {
        let rests = Arc::new(Rests::new(16));
        let mut all = Vec::new();
        for _ in 0..16 {
            let (program, places) = asks_for(&rests, sends(200_000));
            assert!(is_free(&places).await);
            all.push(program);
        }
        // The first one goes on, so the second one has waited longest.
        all[0].read_exact(&mut [0; 5000]).await.unwrap();
        sleep(Duration::from_millis(50)).await;
        let (program, places) = asks_for(&rests, sends(200_000));
        assert!(is_free(&places).await);
        all.push(program);
        let mut lengths = Vec::new();
        for program in &mut all {
            let mut rest = Vec::new();
            program.read_to_end(&mut rest).await.unwrap();
            lengths.push(rest.len());
        }
        let cut_off = lengths.remove(1);
        assert!(cut_off < 200_000, "{cut_off}");
        assert_eq!(lengths.remove(0), 195_000);
        assert!(
            lengths.iter().all(|&length| length == 200_000),
            "{lengths:?}"
        );
    }

    /// Not even its connection takes anything then. How much still fits decides where it gets stuck.
    #[tokio::test]
    async fn an_asker_that_is_stuck_keeps_no_place() {
        for pieces in 1..=24 {
            let (worker, server) = duplex(1024);
            let (to_server, work) = connect(worker, End::Near(1, 0), refuse);
            tokio::spawn(work);
            tokio::spawn(connect(server, End::Far(1, 0), sends(pieces * 8 * 1024)).1);
            let (worker, _helper) = duplex(1024);
            let (to_helper, work) = connect(worker, End::Near(1, 0), refuse);
            tokio::spawn(work);

            let places = Arc::new(Semaphore::new(1));
            let mut server = to_server.open().await.unwrap();
            server.hold(places.clone().try_acquire_owned().unwrap());
            server.write_all(b"!").await.unwrap();
            let asks = to_helper.open().await.unwrap();
            tokio::spawn(async move { pass_answer_of(asks, server, &Rests::new(16)).await });
            assert!(is_free(&places).await, "{pieces}");
        }
    }

    /// Whoever refuses something doesn't read the rest of it, and the refusal still arrives.
    #[tokio::test]
    async fn a_refusal_arrives_while_much_is_still_sent() {
        for round in 0..50 {
            let (near, far) = duplex(64 * 1024);
            let (opener, work) = connect(near, End::Near(1, 0), refuse);
            tokio::spawn(work);
            let refuses = move |mut stream: Stream| async move {
                stream.read_u8().await.unwrap();
                if round % 2 == 0 {
                    // Until nothing more can be sent. One byte is read already.
                    let remote = stream.inner.get_ref().remote();
                    while remote.unread() < WINDOW - 1 {
                        sleep(Duration::from_millis(1)).await;
                    }
                }
                stream.write_all(b"no").await.unwrap();
                stream.shutdown().await.unwrap();
            };
            tokio::spawn(connect(far, End::Far(1, 0), refuses).1);
            let (program, mut inside) = duplex(8 * 1024);
            let mut stream = opener.open().await.unwrap();
            let passing = tokio::spawn(async move {
                let _ = tokio::io::copy_bidirectional(&mut inside, &mut stream).await;
            });
            let (mut from, mut to) = split(program);
            let sending = tokio::spawn(async move { to.write_all(&vec![1; 2_000_000]).await });
            let mut said = Vec::new();
            let hears = timeout(Duration::from_secs(3), from.read_to_end(&mut said)).await;
            assert!(hears.is_ok() && said == b"no", "{said:?}");
            // It also ends for whoever still sends.
            let ends = timeout(Duration::from_secs(3), passing).await;
            assert!(ends.is_ok(), "it still sends");
            let _ = sending.await.unwrap();
        }
    }

    /// A reset may overtake other streams, but nothing of its own.
    #[tokio::test]
    async fn a_refusal_arrives_from_behind_other_streams() {
        let ((near, to_far), (to_near, far)) = (duplex(64 * 1024), duplex(1024));
        let ((mut from_near, mut back), (mut from_far, mut on)) = (split(to_far), split(to_near));
        tokio::spawn(async move { copy(&mut from_near, &mut on).await });
        // Nothing comes back while this is closed.
        let (gate, mut is_open) = watch::channel(true);
        tokio::spawn(async move {
            let mut bytes = [0; 1024];
            while let Ok(count @ 1..) = from_far.read(&mut bytes).await {
                is_open.wait_for(|&open| open).await.unwrap();
                back.write_all(&bytes[..count]).await.unwrap();
            }
        });
        let (opener, work) = connect(near, End::Near(8, 0), refuse);
        tokio::spawn(work);
        let (refused, mut has_refused) = mpsc::unbounded_channel();
        let answers = move |mut stream: Stream| {
            let refused = refused.clone();
            async move {
                if stream.read_u8().await.unwrap() == b'm' {
                    stream.write_all(&[7; 200_000]).await.unwrap();
                    return stream.shutdown().await.unwrap();
                }
                // Until nothing more can be sent. One byte is read already.
                let remote = stream.inner.get_ref().remote();
                while remote.unread() < WINDOW - 1 {
                    sleep(Duration::from_millis(1)).await;
                }
                stream.write_all(&[b'n'; 4000]).await.unwrap();
                stream.shutdown().await.unwrap();
                drop(stream);
                refused.send(()).unwrap();
            }
        };
        tokio::spawn(connect(far, End::Far(8, 0), answers).1);
        let much = async || {
            let mut stream = opener.open().await.unwrap();
            stream.write_all(b"m").await.unwrap();
            stream.flush().await.unwrap();
            stream
        };
        let all_of = async |mut stream: Stream| {
            let mut all = Vec::new();
            stream.read_to_end(&mut all).await.unwrap();
            assert_eq!(all.len(), 200_000);
        };
        all_of(much().await).await;

        gate.send_replace(false);
        let others = [much().await, much().await, much().await, much().await];
        sleep(Duration::from_millis(50)).await;
        let (program, mut inside) = duplex(8 * 1024);
        let mut stream = opener.open().await.unwrap();
        let passing = tokio::spawn(async move {
            let _ = tokio::io::copy_bidirectional(&mut inside, &mut stream).await;
        });
        let (mut from, mut to) = split(program);
        tokio::spawn(async move { to.write_all(&vec![1; 2_000_000]).await });
        let queued = timeout(Duration::from_secs(3), has_refused.recv()).await;
        assert_eq!(queued, Ok(Some(())));
        sleep(Duration::from_millis(50)).await;
        gate.send_replace(true);

        let mut said = Vec::new();
        let hears = timeout(Duration::from_secs(3), from.read_to_end(&mut said)).await;
        assert!(hears.is_ok() && said == [b'n'; 4000], "{}", said.len());
        let ends = timeout(Duration::from_secs(3), passing).await;
        assert!(ends.is_ok(), "it still sends");
        for stream in others {
            all_of(stream).await;
        }
    }

    /// As with Tokio's own streams.
    #[tokio::test(start_paused = true)]
    async fn other_tasks_get_their_turn_while_one_reads() {
        let (near, far) = duplex(1024);
        let (opener, work) = connect(near, End::Near(1, 0), refuse);
        tokio::spawn(work);
        let (accept, mut accepted) = mpsc::unbounded_channel();
        let accept = move |stream| {
            accept.send(stream).unwrap();
            std::future::ready(())
        };
        tokio::spawn(connect(far, End::Far(1, 0), accept).1);

        let mut from = opener.open().await.unwrap();
        // Empty messages.
        from.write_all(&[0; 4 * 10_000]).await.unwrap();
        from.flush().await.unwrap();
        // Only over once nothing else goes on, so everything has arrived.
        sleep(Duration::from_secs(1)).await;
        let mut to = accepted.recv().await.unwrap();

        let other = tokio::spawn(async {});
        for _ in 0..10_000 {
            read::<HelperReply>(&mut to).await.unwrap();
        }
        assert!(other.is_finished());
    }

    /// What nobody has read takes about as much memory as it has bytes, however small its pieces are.
    #[tokio::test(start_paused = true)]
    async fn small_pieces_wait_together() {
        let (near, far) = duplex(1024);
        let (opener, work) = connect(near, End::Near(1, 0), refuse);
        tokio::spawn(work);
        let (accept, mut accepted) = mpsc::unbounded_channel();
        let accept = move |stream| {
            accept.send(stream).unwrap();
            std::future::ready(())
        };
        tokio::spawn(connect(far, End::Far(1, 0), accept).1);

        let mut from = opener.open().await.unwrap();
        let sent: Vec<u8> = (0..100_000_u32).map(|number| number as u8).collect();
        let mut left = &sent[..];
        let mut write = async |most: usize, size: usize| {
            let some;
            (some, left) = left.split_at(most);
            for piece in some.chunks(size) {
                from.write_all(piece).await.unwrap();
                from.flush().await.unwrap();
            }
            // Only over once nothing else goes on, so everything has arrived.
            sleep(Duration::from_secs(1)).await;
        };
        write(20_000, 1).await;
        let mut to = accepted.recv().await.unwrap();
        // Goes on in the middle of a piece that somebody has begun to read.
        let mut got = vec![0; 10];
        to.read_exact(&mut got).await.unwrap();
        write(20_000, 3).await;
        write(40_000, 5000).await;
        for size in [1, 5000, 4096, 1, 4095, 6807] {
            write(size, size).await;
        }

        let mut pieces = 0;
        while got.len() < sent.len() {
            let piece = to.inner.get_mut().next().await.unwrap().unwrap();
            got.extend_from_slice(piece.as_ref());
            pieces += 1;
        }
        assert!(got == sent);
        assert!(pieces < 40, "{pieces}");
    }

    #[tokio::test]
    async fn both_sides_learn_when_the_connection_or_a_stream_ends() {
        let (near, far) = duplex(1024);
        let (opener, work) = connect(near, End::Near(100, 0), refuse);
        let work = tokio::spawn(work);
        let (ended, mut endings) = mpsc::unbounded_channel();
        let (_, accepting) = connect(far, End::Far(100, 0), move |mut stream| {
            let ended = ended.clone();
            async move {
                let _ = stream.read_u8().await;
                ended.send(stream.read_u8().await.is_err()).unwrap();
                std::future::pending::<()>().await;
            }
        });
        let accepting = tokio::spawn(accepting);
        let mut first = opener.open().await.unwrap();
        first.write_u8(1).await.unwrap();
        drop(first);
        assert_eq!(endings.recv().await, Some(true));

        let mut second = opener.open().await.unwrap();
        second.write_u8(1).await.unwrap();
        accepting.abort();
        assert!(second.read_u8().await.is_err());
        work.await.unwrap();
        assert_eq!(opener.open().await.err(), Some(CantOpen::Closed));
    }

    #[tokio::test]
    async fn tunnels_carry_streams_both_ways_at_once() {
        let ((near, near_io), (far, far_io)) = (Tunnel::new(), Tunnel::new());
        for (mut from, to) in [(near.leaving, far.arrived), (far.leaving, near.arrived)] {
            tokio::spawn(async move {
                while let Some(bytes) = from.recv().await {
                    to.send(bytes);
                }
            });
        }
        let (opener, work) = connect(near_io, End::Near(8, 8), echo);
        tokio::spawn(work);
        let (other_opener, work) = connect(far_io, End::Far(8, 8), echo);
        tokio::spawn(work);
        let mut all = JoinSet::new();
        for number in 0..16_u8 {
            // Both ends open some.
            let opener = [&opener, &other_opener][usize::from(number % 2)];
            let stream = opener.open().await.unwrap();
            all.spawn(async move {
                let (mut from, mut to) = split(stream);
                let sent = vec![number; 3_000_000];
                let mut back = vec![0; sent.len()];
                let (wrote, read) = tokio::join!(to.write_all(&sent), from.read_exact(&mut back));
                wrote.unwrap();
                read.unwrap();
                assert!(sent == back);
            });
        }
        timeout(Duration::from_secs(20), all.join_all())
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn a_tunnel_says_when_too_much_waits_in_it() {
        for piece in [Bytes::new(), vec![7; 1000].into()] {
            let (Tunnel { arrived, .. }, mut io) = Tunnel::new();
            let most = MOST_ARRIVED / (PIECE + piece.len());
            for _ in 0..most {
                arrived.send(piece.clone());
            }
            assert!(!arrived.is_full());
            arrived.send(piece.clone());
            assert!(arrived.is_full());
            let nobody_reads = timeout(Duration::from_millis(100), arrived.taken()).await;
            assert!(nobody_reads.is_err());
            arrived.send(vec![7; 1000].into());
            let mut bytes = [0; 1000];
            tokio::join!(arrived.taken(), async {
                io.read_exact(&mut bytes).await.unwrap()
            });
            while arrived.is_full() {
                io.read_exact(&mut bytes).await.unwrap();
            }
        }
    }

    #[tokio::test]
    async fn oversized_messages_are_refused() {
        let mut bytes: &[u8] = &[0xff; 64];
        let result = read::<crate::v1::HelperReply>(&mut bytes).await;
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::InvalidData);
    }
}
