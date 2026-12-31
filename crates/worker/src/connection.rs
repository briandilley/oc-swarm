//! The worker's end of its connection to the server.

use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicU64, Ordering::Relaxed},
    },
    time::Duration,
};

use anyhow::{Context, anyhow, bail};
use ed25519_dalek::Signer;
use futures_util::{Sink, SinkExt, Stream, StreamExt};
use prost::Message;
use rustls::{
    ClientConfig, RootCertStore,
    pki_types::{CertificateDer, pem::PemObject},
};
use swarm_protocol::{
    HOST_AGENT_REQUESTS, HOST_MODEL_REQUESTS, HOST_QUESTIONS, HOST_REQUESTS, LARGEST_FROM_SERVER,
    ONLY_ASKS, PROTOCOL_VERSION, WORKER_PATH, boot_id, fingerprint, proof,
    streams::{self, End, Tunnel},
    v1::{
        Authorized, Backend, Backends, Challenge, Heartbeat, OpenSandbox, Opened, Rejected,
        ServerMessage, Welcome, WorkerHello, WorkerMessage, rejected::Reason, server_message,
        worker_message,
    },
};
use swarm_worker::{keeper::Keeper, models};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, copy, split},
    net::TcpStream,
    sync::watch,
    time::{Instant, MissedTickBehavior, interval, sleep, timeout, timeout_at},
};
use tokio_tungstenite::{
    Connector, MaybeTlsStream, WebSocketStream, connect_async_tls_with_config,
    tungstenite::{self, Message as Frame, protocol::WebSocketConfig},
};

use url::Url;

use crate::{
    lock::{Lock, Moment},
    pinned::Pinned,
    state::{Settings, State},
    usage::Usage,
};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const HEARTBEAT_EVERY: Duration = Duration::from_secs(5);
const SILENCE_TIMEOUT: Duration = Duration::from_secs(15);
/// How long a program at a port may say nothing after the server has sent everything.
const LONGEST_SILENCE: Duration = Duration::from_secs(30);

/// The server finds out from the next hello.
const LOCKED: &str = "this host locked before the server answered";

pub enum Failure {
    /// The server answered, and won't let this host in.
    Rejected {
        reason: &'static str,
        /// Only if it says that because of the versions.
        server_version: Option<String>,
    },
    /// An administrator removed this host for good.
    Removed,
    Lost(anyhow::Error),
}

impl<E: Into<anyhow::Error>> From<E> for Failure {
    fn from(error: E) -> Self {
        Self::Lost(error.into())
    }
}

pub struct Connection {
    socket: Socket,
    server: Url,
}

/// Where the server is now, and its fingerprint, if it is on this computer and stopped using
/// plain HTTP. Nobody can change that answer on its way, as they could from another computer.
pub async fn moved(server: &Url) -> Option<(Url, String)> {
    if server.scheme() != "http" {
        return None;
    }
    let mut url = server.join(WORKER_PATH).ok()?;
    url.set_scheme("ws").ok()?;
    let connect = tokio_tungstenite::connect_async(url.as_str());
    let Ok(Err(tungstenite::Error::Http(answer))) = timeout(CONNECT_TIMEOUT, connect).await else {
        return None;
    };
    let known = answer.headers().get(fingerprint::HEADER)?.to_str().ok()?;
    let mut url = server.clone();
    url.set_scheme("https").ok()?;
    // It is still the same port, which was 80 if there was none.
    url.set_port(server.port_or_known_default()).ok()?;
    Some((url, fingerprint::parse(known).ok()?))
}

/// Connects to the server and returns its first message. Fails if it has another fingerprint
/// than the one that this host knows.
pub async fn greet(settings: &Settings) -> anyhow::Result<(Connection, Challenge)> {
    let mut url = settings.server.join(WORKER_PATH)?;
    let scheme = if url.scheme() == "https" { "wss" } else { "ws" };
    url.set_scheme(scheme)
        .map_err(|()| anyhow!("the server address is invalid"))?;
    let limits = WebSocketConfig::default()
        .max_message_size(Some(LARGEST_FROM_SERVER))
        .max_frame_size(Some(LARGEST_FROM_SERVER));
    let tls = Connector::Rustls(Arc::new(tls(settings)?));
    // Sends small messages at once instead of waiting to fill a packet.
    let no_delay = true;
    let connect = connect_async_tls_with_config(url.as_str(), Some(limits), no_delay, Some(tls));
    let (socket, _) = timeout(CONNECT_TIMEOUT, connect)
        .await
        .context("no answer")??;
    let mut connection = Connection {
        socket,
        server: settings.server.clone(),
    };

    match connection.receive().await? {
        server_message::Body::Challenge(challenge) => Ok((connection, challenge)),
        _ => bail!("this isn't an OpenCode Swarm server"),
    }
}

/// Which version the server has. Empty if it is from before it could say that. The code stays unused.
pub async fn server_version(settings: Settings, code: &str) -> Result<String, Failure> {
    let state = State::new(settings)?;
    let (mut connection, challenge) = greet(&state.settings).await?;
    let hello = WorkerHello {
        // Older servers refuse that before they look at the code. Any other number could use it up there.
        protocol_version: ONLY_ASKS,
        ..hello(&state, &challenge, code)
    };
    connection.send(worker_message::Body::Hello(hello)).await?;
    match connection.receive().await? {
        server_message::Body::Rejected(rejected)
            if rejected.reason() == Reason::ProtocolVersion =>
        {
            Ok(rejected.server_version)
        }
        server_message::Body::Rejected(rejected) => Err(refused(&Lock::new(None), &rejected)),
        _ => Err(anyhow!("unexpected answer from the server").into()),
    }
}

fn hello(state: &State, challenge: &Challenge, code: &str) -> WorkerHello {
    let public_key = state.key.verifying_key().to_bytes();
    let signature = state.key.sign(&proof(&challenge.nonce, &public_key));
    WorkerHello {
        protocol_version: PROTOCOL_VERSION,
        worker_version: env!("SWARM_VERSION").into(),
        platform: format!("{} {}", std::env::consts::OS, std::env::consts::ARCH),
        public_key: public_key.into(),
        signature: signature.to_bytes().into(),
        code: code.into(),
        ..Default::default()
    }
}

/// Connects and proves who this host is. The code is empty unless the host is
/// joining.
pub async fn open(
    state: &State,
    code: &str,
    lock: &Lock,
    backends: &watch::Receiver<Vec<Backend>>,
) -> Result<(Connection, Welcome), Failure> {
    let (mut connection, challenge) = greet(&state.settings).await?;
    let locked = lock.is_locked();
    let hello = WorkerHello {
        locked,
        earlier_host_ids: state.settings.earlier_host_ids.clone(),
        backends: backends.borrow().clone(),
        boot_id: boot_id(),
        ..hello(state, &challenge, code)
    };
    let asked_at = Moment::now();
    connection.send(worker_message::Body::Hello(hello)).await?;
    match connection.receive().await? {
        server_message::Body::Welcome(welcome) => {
            let authorized = welcome.authorized.as_ref();
            let authorized = authorized.context("incomplete welcome")?;
            if !lock.authorized(asked_at, limit(authorized), locked) {
                return Err(anyhow!(LOCKED).into());
            }
            Ok((connection, welcome))
        }
        server_message::Body::Rejected(rejected) => Err(refused(lock, &rejected)),
        _ => Err(anyhow!("unexpected answer from the server").into()),
    }
}

impl Connection {
    /// Keeps the host online. Returns why the connection ended. That also ends
    /// everything requested through it.
    pub async fn stay(
        self,
        lock: &Lock,
        usage: &Usage,
        keeper: &Arc<Keeper>,
        mut backends: watch::Receiver<Vec<Backend>>,
    ) -> Failure {
        let (mut sink, mut frames) = self.socket.split();
        let (tunnel, requests) = Tunnel::new();
        let Tunnel {
            arrived,
            mut leaving,
        } = tunnel;
        let unanswered = Mutex::new(VecDeque::new());
        let unanswered = || unanswered.lock().unwrap_or_else(PoisonError::into_inner);

        // Reading never waits for writing, or both sides could wait for each other.
        let writing = async {
            let mut heartbeat = interval(HEARTBEAT_EVERY);
            heartbeat.set_missed_tick_behavior(MissedTickBehavior::Delay);
            let mut number = 0;
            let mut reports = keeper.reports();
            // They may have changed since the hello.
            backends.mark_changed();
            let mut claude = keeper.claude();
            claude.mark_changed();
            let mut programs = keeper.programs().changes();
            programs.mark_changed();
            let mut setups = keeper.setups().changes();
            setups.mark_changed();
            loop {
                let body = tokio::select! {
                    biased;
                    _ = heartbeat.tick() => {
                        number += 1;
                        unanswered().push_back((number, Moment::now()));
                        let usage = usage.latest();
                        worker_message::Body::Heartbeat(Heartbeat { number, usage })
                    }
                    Ok(()) = reports.changed() => {
                        worker_message::Body::SandboxReports(reports.borrow_and_update().clone())
                    }
                    Ok(()) = backends.changed() => {
                        let backends = backends.borrow_and_update().clone();
                        worker_message::Body::Backends(Backends { backends })
                    }
                    Ok(()) = claude.changed() => {
                        worker_message::Body::ClaudeCode(claude.borrow_and_update().clone())
                    }
                    Ok(()) = programs.changed() => {
                        worker_message::Body::Programs(keeper.programs().report())
                    }
                    Ok(()) = setups.changed() => {
                        worker_message::Body::Setups(keeper.setups().report())
                    }
                    Some(bytes) = leaving.recv() => worker_message::Body::Tunnel(bytes.into()),
                };
                if let Err(error) = send(&mut sink, body).await {
                    return error.into();
                }
            }
        };
        let reading = async {
            let mut last_heard = Instant::now();
            loop {
                let message =
                    match timeout_at(last_heard + SILENCE_TIMEOUT, next(&mut frames)).await {
                        Ok(Ok(message)) => message,
                        Ok(Err(error)) => return error.into(),
                        Err(_) => return anyhow!("the server stopped answering").into(),
                    };
                match message {
                    server_message::Body::Sandboxes(list) => keeper.want(list),
                    // Fails once the connection is ending anyway.
                    server_message::Body::Tunnel(bytes) => drop(arrived.send(bytes.into())),
                    server_message::Body::Authorized(authorized) => {
                        last_heard = Instant::now();
                        let mut unanswered = unanswered();
                        while let Some((number, asked_at)) = unanswered.pop_front() {
                            if number == authorized.heartbeat_number {
                                if !lock.authorized(asked_at, limit(&authorized), false) {
                                    return anyhow!(LOCKED).into();
                                }
                                break;
                            }
                        }
                    }
                    server_message::Body::Rejected(rejected) => return refused(lock, &rejected),
                    _ => return anyhow!("unexpected message from the server").into(),
                }
            }
        };
        let relay = |stream| relay(keeper.clone(), self.server.clone(), stream);
        let end = End::Far(
            HOST_REQUESTS + HOST_MODEL_REQUESTS,
            HOST_QUESTIONS + HOST_MODEL_REQUESTS + HOST_AGENT_REQUESTS,
        );
        let (opener, relaying) = streams::connect(requests, end, relay);
        keeper.reach_server(opener);
        tokio::select! {
            failure = writing => failure,
            failure = reading => failure,
            () = relaying => anyhow!("the server sent something damaged").into(),
        }
    }

    async fn send(&mut self, body: worker_message::Body) -> anyhow::Result<()> {
        send(&mut self.socket, body).await
    }

    async fn receive(&mut self) -> anyhow::Result<server_message::Body> {
        timeout(CONNECT_TIMEOUT, next(&mut self.socket))
            .await
            .context("no answer from the server")?
    }
}

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

async fn send(
    sink: &mut (impl Sink<Frame, Error = tungstenite::Error> + Unpin),
    body: worker_message::Body,
) -> anyhow::Result<()> {
    let message = WorkerMessage { body: Some(body) };
    let frame = Frame::Binary(message.encode_to_vec().into());
    timeout(SILENCE_TIMEOUT, sink.send(frame))
        .await
        .context("the server stopped reading")??;
    Ok(())
}

async fn next(
    frames: &mut (impl Stream<Item = Result<Frame, tungstenite::Error>> + Unpin),
) -> anyhow::Result<server_message::Body> {
    loop {
        let frame = frames.next().await.context("the server disconnected")??;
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

/// Connects one request to its sandbox, or to a model server. If either end leaves, so does the
/// other. Only a program at a port may still answer after the server has sent everything.
async fn relay(keeper: Arc<Keeper>, server: Url, mut request: streams::Stream) {
    let Ok(open) = streams::read::<OpenSandbox>(&mut request).await else {
        return;
    };
    if let Some(open) = open.model_server {
        return models::serve(request, &open.address, &server).await;
    }
    let opened = async {
        let (id, owner) = (&open.sandbox_id, &open.owner_id);
        if let Some(asked) = open.claude_sign_in {
            keeper.sign_in_to_claude(id, owner, asked).await
        } else if open.agent {
            keeper.open_agent(id, owner).await
        } else {
            keeper.open(id, owner).await
        }
    };
    let opened = tokio::select! {
        opened = opened => opened,
        // The server says nothing more until it has our answer, so it gave up.
        _ = request.read_u8() => return,
    };
    let problem = opened.as_ref().err().cloned().unwrap_or_default();
    let answered = streams::write(&mut request, &Opened { problem }).await;
    let (Ok(()), Ok(sandbox)) = (answered, opened) else {
        return;
    };
    let (mut from_server, mut to_server) = split(request);
    let (mut from_sandbox, mut to_sandbox) = split(sandbox);
    let passed = AtomicU64::new(0);
    let there = async {
        let _ = copy(&mut from_server, &mut to_sandbox).await;
        if !open.port {
            return;
        }
        let _ = to_sandbox.shutdown().await;
        // The server may also have left, and a program could keep this open for ever.
        let mut before = None;
        while before != Some(passed.load(Relaxed)) {
            before = Some(passed.load(Relaxed));
            sleep(LONGEST_SILENCE).await;
        }
    };
    let back = async {
        let mut bytes = vec![0; 16 * 1024];
        while let Ok(read @ 1..) = from_sandbox.read(&mut bytes).await {
            let sent = async {
                to_server.write_all(&bytes[..read]).await?;
                to_server.flush().await
            };
            if sent.await.is_err() {
                return;
            }
            passed.fetch_add(read as u64, Relaxed);
        }
        let _ = to_server.shutdown().await;
    };
    tokio::select! {
        () = there => {}
        () = back => {}
    }
}

fn limit(authorized: &Authorized) -> Duration {
    Duration::from_secs(authorized.outage_limit_seconds.into())
}

fn refused(lock: &Lock, rejected: &Rejected) -> Failure {
    match rejected.reason() {
        Reason::Removed => {
            lock.refused();
            return Failure::Removed;
        }
        Reason::UnknownHost | Reason::KeyRetired => lock.refused(),
        // Says nothing about whether this host belongs, such as during an update.
        // The outage limit still applies.
        _ => {}
    }
    Failure::Rejected {
        reason: explain(rejected.reason(), rejected.protocol_version),
        server_version: Some(rejected.server_version.clone()).filter(|version| !version.is_empty()),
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
        Reason::Removed => "an administrator removed this host",
        Reason::KeyRetired => "this host's key was revoked. Join again with a new code",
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
    let config = ClientConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()?;
    let config = match &settings.fingerprint {
        // Called dangerous because it replaces the usual checks. This one is stricter.
        Some(known) => config
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(Pinned::new(known, provider))),
        None => config.with_root_certificates(roots),
    };
    Ok(config.with_no_client_auth())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn only_a_clear_answer_locks_at_once() {
        let lock = Lock::new(None);
        for (reason, locks) in [
            (Reason::ProtocolVersion, false),
            (Reason::BadSignature, false),
            (Reason::UnknownHost, true),
            (Reason::KeyRetired, true),
            (Reason::Removed, true),
        ] {
            lock.authorized(Moment::now(), Duration::from_secs(60), true);
            let rejected = Rejected {
                reason: reason.into(),
                protocol_version: PROTOCOL_VERSION,
                server_version: String::new(),
            };
            refused(&lock, &rejected);
            assert_eq!(lock.is_locked(), locks, "{reason:?}");
        }
    }

    #[test]
    fn says_which_side_to_update() {
        let newer = explain(Reason::ProtocolVersion, PROTOCOL_VERSION + 1);
        assert!(newer.contains("Update the worker"));
        let older = explain(Reason::ProtocolVersion, PROTOCOL_VERSION - 1);
        assert!(older.contains("Update the server"));
    }
}
