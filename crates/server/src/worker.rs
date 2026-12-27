//! The server's end of each host worker's connection.

use std::time::Duration;

use anyhow::{Context, anyhow, bail};
use axum::{
    body::Bytes,
    extract::{
        State, WebSocketUpgrade,
        ws::{Message as Frame, WebSocket},
    },
    response::Response,
};
use futures_util::{Sink, SinkExt, Stream, StreamExt};
use prost::Message;
use swarm_protocol::{
    HOST_QUESTIONS, HOST_REQUESTS, LARGEST_MESSAGE, PROTOCOL_VERSION,
    streams::{self, End, Tunnel},
    v1::{
        Authorized, Challenge, Rejected, ServerMessage, Welcome, WorkerMessage, rejected::Reason,
        server_message, worker_message,
    },
};
use tokio::{
    sync::mpsc,
    time::{interval, timeout},
};

use crate::{
    agents::Agents,
    claude::ClaudePlans,
    git::GitConnections,
    hosts::{Admission, Hosts},
    repositories::Clones,
    sandboxes::Sandboxes,
};

const HELLO_TIMEOUT: Duration = Duration::from_secs(10);
/// Workers send a heartbeat every 5 seconds.
const SILENCE_TIMEOUT: Duration = Duration::from_secs(20);
const SYNC_EVERY: Duration = Duration::from_secs(10);

pub async fn connect(
    State(hosts): State<Hosts>,
    State(sandboxes): State<Sandboxes>,
    State(agents): State<Agents>,
    State(claude): State<ClaudePlans>,
    State(clones): State<Clones>,
    State(git): State<GitConnections>,
    upgrade: WebSocketUpgrade,
) -> Response {
    upgrade
        .max_message_size(LARGEST_MESSAGE)
        .max_frame_size(LARGEST_MESSAGE)
        .on_upgrade(async move |socket| {
            if let Err(error) = serve(socket, hosts, sandboxes, agents, claude, clones, git).await {
                tracing::warn!(error = format!("{error:#}"), "worker connection failed");
            }
        })
}

async fn serve(
    mut socket: WebSocket,
    hosts: Hosts,
    sandboxes: Sandboxes,
    agents: Agents,
    claude: ClaudePlans,
    clones: Clones,
    git: GitConnections,
) -> anyhow::Result<()> {
    let mut nonce = [0; 32];
    getrandom::fill(&mut nonce)?;
    let challenge = Challenge {
        protocol_version: PROTOCOL_VERSION,
        nonce: nonce.to_vec(),
    };
    send(&mut socket, server_message::Body::Challenge(challenge)).await?;
    let hello = match timeout(HELLO_TIMEOUT, receive(&mut socket)).await {
        Ok(Ok(Some(worker_message::Body::Hello(hello)))) => hello,
        // Not a worker, or one that left. Nothing to report.
        _ => return Ok(()),
    };

    let (id, host, limit) = match hosts.admit(&hello, &nonce).await? {
        Admission::Welcome {
            id,
            name,
            outage_limit_seconds,
        } => (id, name, outage_limit_seconds),
        Admission::Refused(reason) => return reject(&mut socket, reason).await,
    };
    let (tunnel, io) = Tunnel::new();
    let Tunnel {
        arrived,
        mut leaving,
    } = tunnel;
    let (opener, requests) = streams::connect(
        io,
        End::Near(HOST_REQUESTS, HOST_QUESTIONS),
        // The only thing that a host asks this way.
        move |stream| git.clone().answer(id, stream),
    );
    let (presence, mut changed) = hosts.connect(id, opener);
    let removed_host_ids = hosts.removed_among(&hello.earlier_host_ids).await?;
    let welcome = Welcome {
        host_name: host.clone(),
        host_id: id.to_string(),
        removed_host_ids,
        authorized: Some(Authorized {
            heartbeat_number: 0,
            outage_limit_seconds: limit,
        }),
    };
    send(&mut socket, server_message::Body::Welcome(welcome)).await?;
    tracing::info!(%host, "host online");

    let (mut sink, mut frames) = socket.split();
    let (answer, mut answers) = mpsc::channel(16);
    // Reading never waits for writing, or both sides could wait for each other.
    let writing = async {
        // Repeated in case the host itself changed something.
        let mut sync = interval(SYNC_EVERY);
        loop {
            let body = tokio::select! {
                biased;
                Some(authorized) = answers.recv() => server_message::Body::Authorized(authorized),
                change = changed.recv() => {
                    if change.is_none() {
                        // It connected again, or no longer belongs to the swarm.
                        let belongs = hosts.check_in(id, &hello.public_key).await?.is_some();
                        return Ok(if belongs { Ending::Closed } else { Ending::Removed });
                    }
                    server_message::Body::Sandboxes(sandboxes.wanted_on(id).await?)
                }
                _ = sync.tick() => {
                    server_message::Body::Sandboxes(sandboxes.wanted_on(id).await?)
                }
                Some(bytes) = leaving.recv() => server_message::Body::Tunnel(bytes.into()),
            };
            send(&mut sink, body).await?;
        }
    };
    let reading = async {
        loop {
            let message = timeout(SILENCE_TIMEOUT, receive(&mut frames)).await;
            match message.context("no heartbeat")?? {
                Some(worker_message::Body::Heartbeat(heartbeat)) => {
                    let Some(limit) = hosts.check_in(id, &hello.public_key).await? else {
                        return Ok(Ending::Removed);
                    };
                    if let Some(usage) = heartbeat.usage {
                        presence.report(usage);
                    }
                    let authorized = Authorized {
                        heartbeat_number: heartbeat.number,
                        outage_limit_seconds: limit,
                    };
                    let queued = answer.try_send(authorized);
                    queued.context("the worker stopped reading")?;
                }
                Some(worker_message::Body::SandboxReports(reports)) => {
                    presence.report_sandboxes(&reports);
                    sandboxes.report(id, reports).await?;
                    clones.look(id).await?;
                    agents.look(id).await?;
                }
                Some(worker_message::Body::Backends(all)) => hosts.offer(id, &all.backends).await?,
                Some(worker_message::Body::ClaudeCode(told)) => claude.report(id, &told).await?,
                // Fails once the connection is ending anyway.
                Some(worker_message::Body::Tunnel(bytes)) => drop(arrived.send(bytes.into())),
                Some(worker_message::Body::Hello(_)) => bail!("unexpected second hello"),
                None => return Ok(Ending::Closed),
            }
        }
    };
    let end: anyhow::Result<Ending> = tokio::select! {
        end = writing => end,
        end = reading => end,
        () = requests => Err(anyhow!("the worker sent something damaged")),
        never = agents.delete_late(id) => match never {},
    };
    tracing::info!(%host, "host offline");
    match end? {
        Ending::Removed => {
            let reason = hosts.why_unknown(&hello.public_key).await?;
            reject(&mut sink, reason).await
        }
        Ending::Closed => Ok(()),
    }
}

enum Ending {
    Closed,
    /// The host no longer belongs to the swarm.
    Removed,
}

async fn reject(
    socket: &mut (impl Sink<Frame, Error = axum::Error> + Unpin),
    reason: Reason,
) -> anyhow::Result<()> {
    let rejected = Rejected {
        reason: reason.into(),
        protocol_version: PROTOCOL_VERSION,
    };
    send(socket, server_message::Body::Rejected(rejected)).await
}

async fn send(
    socket: &mut (impl Sink<Frame, Error = axum::Error> + Unpin),
    body: server_message::Body,
) -> anyhow::Result<()> {
    let message = ServerMessage { body: Some(body) };
    let frame = Frame::Binary(Bytes::from(message.encode_to_vec()));
    timeout(SILENCE_TIMEOUT, socket.send(frame))
        .await
        .context("the worker stopped reading")??;
    Ok(())
}

/// Returns nothing once the connection closes.
async fn receive(
    frames: &mut (impl Stream<Item = Result<Frame, axum::Error>> + Unpin),
) -> anyhow::Result<Option<worker_message::Body>> {
    loop {
        match frames.next().await {
            Some(Ok(Frame::Binary(bytes))) => {
                // A newer worker may send messages this server doesn't know.
                if let Some(body) = WorkerMessage::decode(bytes)?.body {
                    return Ok(Some(body));
                }
            }
            Some(Ok(Frame::Ping(_) | Frame::Pong(_))) => {}
            Some(Ok(Frame::Text(_))) => bail!("unexpected text message"),
            Some(Ok(Frame::Close(_)) | Err(_)) | None => return Ok(None),
        }
    }
}
