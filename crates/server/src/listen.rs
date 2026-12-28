//! Takes HTTPS and plain HTTP on the same port. If the server has a certificate for others, plain
//! HTTP only leads to HTTPS, and none of it reaches the rest of the server.

use std::{io, pin::Pin, time::Duration};

use axum_server::{accept::Accept, tls_rustls::RustlsConfig};
use swarm_protocol::fingerprint;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    time::timeout,
};
use tokio_rustls::{TlsAcceptor, server::TlsStream};
use tokio_util::either::Either;
use url::Url;

/// How long a client may take to say what it wants, and then to read the answer.
pub const PATIENCE: Duration = Duration::from_secs(10);
const LONGEST_REQUEST: usize = 16 * 1024;
/// How every HTTPS connection starts.
pub const HANDSHAKE: u8 = 22;

#[derive(Clone)]
pub struct Listener {
    tls: RustlsConfig,
    /// Where people open this server. Plain HTTP works if that has it, on this computer.
    url: Url,
    /// Missing if the certificate is from someone else.
    fingerprint: Option<String>,
}

impl Listener {
    pub fn new(tls: RustlsConfig, url: Url, fingerprint: Option<String>) -> Self {
        Self {
            tls,
            url,
            fingerprint,
        }
    }

    async fn lead_to_https(&self, stream: &mut TcpStream) -> io::Result<()> {
        let mut request = Vec::new();
        let mut part = [0; 1024];
        while !request.windows(4).any(|end| end == b"\r\n\r\n") {
            let read = stream.read(&mut part).await?;
            if read == 0 || request.len() > LONGEST_REQUEST {
                return Ok(());
            }
            request.extend_from_slice(&part[..read]);
        }
        let request = String::from_utf8_lossy(&request);
        // Always the first page. A private link that already went over the network like this
        // shouldn't seem to work.
        let host = request.lines().skip(1).find_map(|line| {
            let (name, host) = line.split_once(':')?;
            let host = name.eq_ignore_ascii_case("host").then(|| host.trim())?;
            let from = Url::parse(&format!("http://{host}")).ok()?;
            let mut to = from.join("/").ok()?;
            to.set_scheme("https").ok()?;
            // This port takes both, also if it is the usual one for plain HTTP.
            to.set_port(from.port_or_known_default()).ok()?;
            Some(to)
        });
        let to = host.unwrap_or_else(|| self.url.clone());
        let known = self.fingerprint.as_ref();
        let known = known.map(|known| format!("{}: {known}\r\n", fingerprint::HEADER));
        // Makes browsers ask for the page, whatever they sent before, and not remember it.
        let answer = format!(
            "HTTP/1.1 303 See Other\r\nLocation: {to}\r\n{}Cache-Control: no-store\r\n\
             Content-Length: 0\r\nConnection: close\r\n\r\n",
            known.unwrap_or_default()
        );
        stream.write_all(answer.as_bytes()).await?;
        stream.shutdown().await?;
        // Closing with something unread could take the answer back.
        let mut rest = stream.take(LONGEST_REQUEST as u64);
        tokio::io::copy(&mut rest, &mut tokio::io::sink()).await?;
        Ok(())
    }
}

type Accepted<S> = io::Result<(Either<TlsStream<TcpStream>, TcpStream>, S)>;

impl<S: Send + 'static> Accept<TcpStream, S> for Listener {
    type Stream = Either<TlsStream<TcpStream>, TcpStream>;
    type Service = S;
    type Future = Pin<Box<dyn Future<Output = Accepted<S>> + Send>>;

    fn accept(&self, mut stream: TcpStream, service: S) -> Self::Future {
        let this = self.clone();
        Box::pin(async move {
            stream.set_nodelay(true)?;
            let mut first = [0];
            timeout(PATIENCE, stream.peek(&mut first)).await??;
            if first[0] == HANDSHAKE {
                let tls = TlsAcceptor::from(this.tls.get_inner());
                let stream = timeout(PATIENCE, tls.accept(stream)).await??;
                Ok((Either::Left(stream), service))
            } else if this.url.scheme() == "http" {
                Ok((Either::Right(stream), service))
            } else {
                timeout(PATIENCE, this.lead_to_https(&mut stream)).await??;
                Err(io::ErrorKind::ConnectionAborted.into())
            }
        })
    }
}
