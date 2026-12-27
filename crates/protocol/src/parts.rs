//! Connections and datagrams that travel through a stream in parts. The other side can
//! tell a connection that ended from one that was cut off, which a stream alone doesn't say.

use std::{io, pin::pin};

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadHalf, WriteHalf, split};

use crate::streams::Stream;

/// Also the largest that a datagram can be.
pub const LARGEST_PART: usize = u16::MAX as usize;

/// Passes a connection on in both directions, until both have ended. Fails if either was
/// cut off, and then the other one has to be too.
///
/// One that has only stopped sending may still wait for an answer. `gone` ends once nobody
/// does. The other side then hears that too, and still delivers what was sent before.
pub async fn pass_on(
    stream: Stream,
    connection: &mut (impl AsyncRead + AsyncWrite + Unpin),
    gone: impl Future<Output = ()>,
) -> io::Result<()> {
    let (mut from_stream, mut to_stream) = split(stream);
    let (mut from, mut to) = split(connection);
    let mut leaving = pin!(async move {
        let mut part = vec![0; 2 + LARGEST_PART];
        loop {
            let length = from.read(&mut part[2..]).await?;
            write_part(&mut to_stream, &mut part, length).await?;
            if length == 0 {
                return Ok(to_stream);
            }
        }
    });
    let mut arriving = pin!(async move {
        let mut part = vec![0; LARGEST_PART];
        loop {
            let length = read_part(&mut from_stream, &mut part).await?;
            if length == 0 {
                to.shutdown().await?;
                return Ok(from_stream);
            }
            to.write_all(&part[..length]).await?;
            to.flush().await?;
        }
    });
    // Whichever ends in order counts first, before what the other side does after that.
    tokio::select! {
        biased;
        left = &mut leaving => {
            let mut to_stream = left?;
            tokio::select! {
                biased;
                arrived = arriving => arrived.map(|_| ()),
                () = gone => write_part(&mut to_stream, &mut [0; 2], 0).await,
            }
        }
        arrived = &mut arriving => {
            let mut from_stream = arrived?;
            tokio::select! {
                biased;
                left = leaving => left.map(|_| ()),
                // A second end says that nobody needs the rest.
                end = from_stream.read_u16() => match end? {
                    0 => Ok(()),
                    _ => Err(io::ErrorKind::InvalidData.into()),
                },
            }
        }
    }
}

/// Sends what `part` has after its first two bytes, which are for the length.
pub async fn write_part(
    to: &mut WriteHalf<Stream>,
    part: &mut [u8],
    length: usize,
) -> io::Result<()> {
    let number = u16::try_from(length).map_err(io::Error::other)?;
    part[..2].copy_from_slice(&number.to_be_bytes());
    to.write_all(&part[..2 + length]).await?;
    to.flush().await
}

/// Returns the length. `part` has room for the largest.
pub async fn read_part(from: &mut ReadHalf<Stream>, part: &mut [u8]) -> io::Result<usize> {
    let length = from.read_u16().await?.into();
    from.read_exact(&mut part[..length]).await?;
    Ok(length)
}

#[cfg(test)]
mod tests {
    use std::{
        future::{pending, ready},
        time::Duration,
    };

    use tokio::{
        io::{DuplexStream, duplex},
        spawn,
        sync::mpsc,
        time::{sleep, timeout},
    };

    use super::*;
    use crate::streams::{End, connect, refuse};

    /// A program's side and the other one, which are connected through a stream.
    async fn connected(gone: bool) -> (DuplexStream, DuplexStream) {
        let (near, far) = duplex(1024);
        let (opener, work) = connect(near, End::Near(1, 0), refuse);
        spawn(work);
        let (accepted, mut streams) = mpsc::unbounded_channel();
        spawn(
            connect(far, End::Far(1, 0), move |stream| {
                accepted.send(stream).unwrap();
                async {}
            })
            .1,
        );
        let ((program, mut inner), (mut outer, other)) = (duplex(1000), duplex(1000));
        let stream = opener.open().await.unwrap();
        spawn(async move {
            if gone {
                pass_on(stream, &mut inner, ready(())).await.unwrap();
            } else {
                pass_on(stream, &mut inner, pending()).await.unwrap();
            }
        });
        spawn(async move {
            let stream = streams.recv().await.unwrap();
            pass_on(stream, &mut outer, pending()).await.unwrap();
        });
        (program, other)
    }

    #[tokio::test]
    async fn one_that_stopped_sending_still_gets_its_answer() {
        let (mut program, mut other) = connected(false).await;
        program.write_all(b"question").await.unwrap();
        program.shutdown().await.unwrap();
        let mut question = String::new();
        other.read_to_string(&mut question).await.unwrap();
        assert_eq!(question, "question");
        sleep(Duration::from_millis(100)).await;
        other.write_all(b"answer").await.unwrap();
        other.shutdown().await.unwrap();
        let mut answer = String::new();
        program.read_to_string(&mut answer).await.unwrap();
        assert_eq!(answer, "answer");
    }

    #[tokio::test]
    async fn one_that_is_gone_leaves_what_it_sent() {
        let (mut program, mut other) = connected(true).await;
        let sent = vec![7; 200_000];
        program.write_all(&sent).await.unwrap();
        program.shutdown().await.unwrap();
        // Slow, and never says that it is done.
        sleep(Duration::from_millis(100)).await;
        let mut received = Vec::new();
        other.read_to_end(&mut received).await.unwrap();
        assert!(received == sent);
        let freed = async { while other.write_all(&[1]).await.is_ok() {} };
        timeout(Duration::from_secs(5), freed).await.unwrap();
    }
}
