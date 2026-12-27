//! The worker's end of its connection to the server.

use std::{sync::Arc, time::Duration};

use anyhow::{Context, anyhow, bail};
use ed25519_dalek::Signer;
use futures_util::{SinkExt, StreamExt};
use prost::Message;
use rustls::{
    ClientConfig, RootCertStore,
    pki_types::{CertificateDer, pem::PemObject},
};
use swarm_protocol::{
    LARGEST_MESSAGE, PROTOCOL_VERSION, WORKER_PATH, proof,
    v1::{
        Heartbeat, ServerMessage, WorkerHello, WorkerMessage, rejected::Reason, server_message,
        worker_message,
    },
};
use tokio::{
    net::TcpStream,
    time::{Instant, MissedTickBehavior, interval, sleep_until, timeout},
};
use tokio_tungstenite::{
    Connector, MaybeTlsStream, WebSocketStream, connect_async_tls_with_config,
    tungstenite::{Message as Frame, protocol::WebSocketConfig},
};

use crate::state::{Settings, State};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const HEARTBEAT_EVERY: Duration = Duration::from_secs(5);
const SILENCE_TIMEOUT: Duration = Duration::from_secs(15);

pub enum Failure {
    /// The server answered, and won't let this host in.
    Rejected(&'static str),
    Lost(anyhow::Error),
}

impl<E: Into<anyhow::Error>> From<E> for Failure {
    fn from(error: E) -> Self {
        Self::Lost(error.into())
    }
}

pub struct Connection(WebSocketStream<MaybeTlsStream<TcpStream>>);

/// Connects and proves who this host is. Returns the host's name as well. The
/// code is empty unless the host is joining.
pub async fn open(state: &State, code: &str) -> Result<(Connection, String), Failure> {
    let mut url = state.settings.server.join(WORKER_PATH)?;
    let scheme = if url.scheme() == "https" { "wss" } else { "ws" };
    url.set_scheme(scheme)
        .map_err(|()| anyhow!("the server address is invalid"))?;
    let limits = WebSocketConfig::default()
        .max_message_size(Some(LARGEST_MESSAGE))
        .max_frame_size(Some(LARGEST_MESSAGE));
    let tls = Connector::Rustls(Arc::new(tls(&state.settings)?));
    let connect = connect_async_tls_with_config(url.as_str(), Some(limits), false, Some(tls));
    let (socket, _) = timeout(CONNECT_TIMEOUT, connect)
        .await
        .context("no answer")??;
    let mut connection = Connection(socket);

    let server_message::Body::Challenge(challenge) = connection.receive().await? else {
        return Err(anyhow!("this isn't an OpenCode Swarm server").into());
    };
    let public_key = state.key.verifying_key().to_bytes();
    let signature = state.key.sign(&proof(&challenge.nonce, &public_key));
    let hello = WorkerHello {
        protocol_version: PROTOCOL_VERSION,
        worker_version: env!("CARGO_PKG_VERSION").into(),
        platform: format!("{} {}", std::env::consts::OS, std::env::consts::ARCH),
        public_key: public_key.into(),
        signature: signature.to_bytes().into(),
        code: code.into(),
    };
    connection.send(worker_message::Body::Hello(hello)).await?;
    match connection.receive().await? {
        server_message::Body::Welcome(welcome) => Ok((connection, welcome.host_name)),
        server_message::Body::Rejected(rejected) => Err(Failure::Rejected(explain(
            rejected.reason(),
            rejected.protocol_version,
        ))),
        _ => Err(anyhow!("unexpected answer from the server").into()),
    }
}

impl Connection {
    /// Keeps the host online. Returns why the connection ended.
    pub async fn stay(mut self) -> anyhow::Error {
        let mut heartbeat = interval(HEARTBEAT_EVERY);
        heartbeat.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut last_heard = Instant::now();
        loop {
            let result = tokio::select! {
                _ = heartbeat.tick() => {
                    self.send(worker_message::Body::Heartbeat(Heartbeat {})).await
                }
                message = self.next() => match message {
                    Ok(_) => {
                        last_heard = Instant::now();
                        Ok(())
                    }
                    Err(error) => Err(error),
                },
                () = sleep_until(last_heard + SILENCE_TIMEOUT) => {
                    Err(anyhow!("the server stopped answering"))
                }
            };
            if let Err(error) = result {
                return error;
            }
        }
    }

    async fn send(&mut self, body: worker_message::Body) -> anyhow::Result<()> {
        let message = WorkerMessage { body: Some(body) };
        let frame = Frame::Binary(message.encode_to_vec().into());
        timeout(SILENCE_TIMEOUT, self.0.send(frame))
            .await
            .context("the server stopped reading")??;
        Ok(())
    }

    async fn receive(&mut self) -> anyhow::Result<server_message::Body> {
        timeout(CONNECT_TIMEOUT, self.next())
            .await
            .context("no answer from the server")?
    }

    async fn next(&mut self) -> anyhow::Result<server_message::Body> {
        loop {
            let frame = self.0.next().await.context("the server disconnected")??;
            match frame {
                // A newer server may send messages this worker doesn't know.
                Frame::Binary(bytes) => {
                    if let Some(body) = ServerMessage::decode(bytes)?.body {
                        return Ok(body);
                    }
                }
                Frame::Close(_) => bail!("the server disconnected"),
                _ => {}
            }
        }
    }
}

fn explain(reason: Reason, server_version: u32) -> &'static str {
    match reason {
        Reason::ProtocolVersion if server_version > PROTOCOL_VERSION => {
            "this worker is too old for the server. Update the worker"
        }
        Reason::ProtocolVersion => "the server is too old for this worker. Update the server",
        Reason::CodeInvalid => {
            "that code is wrong, used or expired. Create a new one on the host's page in web settings"
        }
        Reason::UnknownHost => {
            "the server doesn't know this host. An administrator may have removed it. \
             To join again, create a code in web settings and run: swarm-worker join <server address>"
        }
        Reason::BadSignature | Reason::Unspecified => "the server refused this host",
    }
}

fn tls(settings: &Settings) -> anyhow::Result<ClientConfig> {
    let mut roots = RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    if let Some(pem) = &settings.trusted {
        let before = roots.len();
        for certificate in CertificateDer::pem_slice_iter(pem.as_bytes()) {
            roots
                .add(certificate.context("the CA file is damaged")?)
                .context("the CA file has an unusable certificate")?;
        }
        if roots.len() == before {
            bail!("the CA file has no certificates");
        }
    }
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    Ok(ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_root_certificates(roots)
        .with_no_client_auth())
}
