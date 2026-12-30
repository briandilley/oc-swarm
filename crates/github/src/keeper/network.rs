//! The way of `gh` to GitHub. This container has no network, so `gh` asks a proxy here, and the server
//! opens the connection. What goes through is encrypted between `gh` and GitHub.

use std::{
    io,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
    time::Duration,
};

use swarm_github::{Answer, Host, answer};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt, copy_bidirectional},
    net::{TcpStream, UnixStream},
    sync::{Mutex, mpsc, oneshot},
    time::timeout,
};

/// Only `gh` can reach it.
pub const PORT: u16 = 3128;
/// The server usually has connections waiting.
const PATIENCE: Duration = Duration::from_secs(10);
const LONGEST_REQUEST: usize = 8 * 1024;

pub struct Network {
    wants: mpsc::UnboundedSender<Wanted>,
    wanted: Mutex<mpsc::UnboundedReceiver<Wanted>>,
}

struct Wanted {
    host: Host,
    server: oneshot::Sender<UnixStream>,
}

impl Network {
    pub fn new() -> Self {
        let (wants, wanted) = mpsc::unbounded_channel();
        Self {
            wants,
            wanted: Mutex::new(wanted),
        }
    }

    /// Takes one connection of `gh`, and notes if it is for GitHub's API.
    pub async fn pass_on(&self, mut gh: TcpStream, asks_api: Option<Arc<AtomicBool>>) {
        let Ok(Ok(asked)) = timeout(PATIENCE, read_request(&mut gh)).await else {
            return;
        };
        let Some(host) = host_in(&asked) else {
            let line = asked.lines().next().unwrap_or_default();
            eprintln!("gh asked for something that it can't have: {line:?}");
            let _ = gh.write_all(b"HTTP/1.1 403 Forbidden\r\n\r\n").await;
            return;
        };
        if let Some(asks_api) = asks_api.filter(|_| host == Host::Api) {
            asks_api.store(true, Relaxed);
        }
        let (server, opened) = oneshot::channel();
        let _ = self.wants.send(Wanted { host, server });
        let Ok(Ok(mut server)) = timeout(PATIENCE, opened).await else {
            eprintln!("gh can't reach GitHub, because the server didn't open a connection.");
            let _ = gh.write_all(b"HTTP/1.1 502 Bad Gateway\r\n\r\n").await;
            return;
        };
        if gh.write_all(b"HTTP/1.1 200 OK\r\n\r\n").await.is_ok() {
            let _ = copy_bidirectional(&mut gh, &mut server).await;
        }
    }

    /// Keeps a connection of the server until `gh` needs it.
    pub async fn serve(&self, mut server: UnixStream) {
        loop {
            let wanted = tokio::select! {
                wanted = async { self.wanted.lock().await.recv().await } => wanted,
                () = is_gone(&mut server) => return,
            };
            let Some(wanted) = wanted else { return };
            if wanted.server.is_closed() {
                continue;
            }
            let host = wanted.host;
            if answer(&mut server, &Answer::Wants { host }).await.is_err() {
                // Another one can still do it.
                let _ = self.wants.send(wanted);
                return;
            }
            let _ = wanted.server.send(server);
            return;
        }
    }
}

/// Waits until the other side ends the connection. It has nothing to say here, so anything else counts
/// as that too.
pub async fn is_gone(stream: &mut UnixStream) {
    let _ = stream.read_u8().await;
}

/// Everything until the empty line. After that, `gh` waits for an answer.
async fn read_request(from: &mut (impl AsyncRead + Unpin)) -> io::Result<String> {
    let mut read = Vec::new();
    while !read.ends_with(b"\r\n\r\n") {
        if read.len() == LONGEST_REQUEST {
            return Err(io::ErrorKind::InvalidData.into());
        }
        read.push(from.read_u8().await?);
    }
    String::from_utf8(read).map_err(|_| io::ErrorKind::InvalidData.into())
}

fn host_in(request: &str) -> Option<Host> {
    let line = request.lines().next()?;
    let address = line.strip_prefix("CONNECT ")?.strip_suffix(" HTTP/1.1")?;
    let name = address.strip_suffix(":443")?;
    Host::ALL.into_iter().find(|host| host.name() == name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_github_can_be_reached() {
        let asks = |line: &str| host_in(&format!("{line}\r\nHost: github.com:443\r\n\r\n"));
        assert_eq!(asks("CONNECT github.com:443 HTTP/1.1"), Some(Host::Web));
        assert_eq!(asks("CONNECT api.github.com:443 HTTP/1.1"), Some(Host::Api));
        for line in [
            "CONNECT github.com:22 HTTP/1.1",
            "CONNECT github.com HTTP/1.1",
            "CONNECT uploads.github.com:443 HTTP/1.1",
            "CONNECT github.com.example:443 HTTP/1.1",
            "CONNECT 192.168.1.1:443 HTTP/1.1",
            "GET https://github.com:443 HTTP/1.1",
            "GET http://github.com/ HTTP/1.1",
            "",
        ] {
            assert_eq!(asks(line), None, "{line}");
        }
    }

    #[tokio::test]
    async fn a_request_without_an_end_is_refused() {
        let endless = vec![b'x'; LONGEST_REQUEST + 1];
        assert!(read_request(&mut endless.as_slice()).await.is_err());
    }
}
