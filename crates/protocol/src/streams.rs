//! Carries many streams over one connection. Each has its own flow control, so a
//! slow or busy one doesn't hold up the others. Either side can open them.

use std::{
    any::TypeId,
    collections::VecDeque,
    future::poll_fn,
    io,
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering::Relaxed},
    },
    task::{Context, Poll},
};

use bytes::Bytes;
use futures_util::{SinkExt, stream};
use prost::Message;
use tokio::{
    io::{
        AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufWriter, ReadBuf, copy, join, split,
    },
    sync::{Notify, OwnedSemaphorePermit, Semaphore, mpsc, oneshot},
    task::JoinSet,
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
    /// Gives this back once the stream is over.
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
        Pin::new(&mut self.inner).poll_read(cx, buffer)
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
    /// The other side learns of it with the first bytes written.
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

    use futures_util::StreamExt;
    use tokio::{
        io::duplex,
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
