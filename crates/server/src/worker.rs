//! The server's end of each host worker's connection.

use std::time::Duration;

use anyhow::{Context, bail};
use axum::{
    body::Bytes,
    extract::{
        State, WebSocketUpgrade,
        ws::{Message as Frame, WebSocket},
    },
    response::Response,
};
use prost::Message;
use swarm_protocol::{
    LARGEST_MESSAGE, PROTOCOL_VERSION,
    v1::{
        Authorized, Challenge, Rejected, ServerMessage, Welcome, WorkerMessage, rejected::Reason,
        server_message, worker_message,
    },
};
use tokio::time::timeout;

use crate::hosts::{Admission, Hosts};

const HELLO_TIMEOUT: Duration = Duration::from_secs(10);
/// Workers send a heartbeat every 5 seconds.
const SILENCE_TIMEOUT: Duration = Duration::from_secs(20);

pub async fn connect(State(hosts): State<Hosts>, upgrade: WebSocketUpgrade) -> Response {
    upgrade
        .max_message_size(LARGEST_MESSAGE)
        .max_frame_size(LARGEST_MESSAGE)
        .on_upgrade(async move |socket| {
            if let Err(error) = serve(socket, hosts).await {
                tracing::warn!(error = format!("{error:#}"), "worker connection failed");
            }
        })
}

async fn serve(mut socket: WebSocket, hosts: Hosts) -> anyhow::Result<()> {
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
    let (presence, mut outgoing) = hosts.connect(id);
    let welcome = Welcome {
        host_name: host.clone(),
        authorized: Some(Authorized {
            heartbeat_number: 0,
            outage_limit_seconds: limit,
        }),
    };
    send(&mut socket, server_message::Body::Welcome(welcome)).await?;
    tracing::info!(%host, "host online");

    let result = async {
        loop {
            tokio::select! {
                message = outgoing.recv() => {
                    if let Some(ServerMessage { body: Some(body) }) = message {
                        send(&mut socket, body).await?;
                    } else {
                        // It connected again, or no longer belongs to the swarm.
                        if hosts.check_in(id, &hello.public_key).await?.is_none() {
                            reject(&mut socket, Reason::UnknownHost).await?;
                        }
                        return Ok(());
                    }
                }
                message = timeout(SILENCE_TIMEOUT, receive(&mut socket)) => {
                    match message.context("no heartbeat")?? {
                        Some(worker_message::Body::Heartbeat(heartbeat)) => {
                            let Some(limit) = hosts.check_in(id, &hello.public_key).await? else {
                                return reject(&mut socket, Reason::UnknownHost).await;
                            };
                            if let Some(usage) = heartbeat.usage {
                                presence.report(usage);
                            }
                            let authorized = Authorized {
                                heartbeat_number: heartbeat.number,
                                outage_limit_seconds: limit,
                            };
                            send(&mut socket, server_message::Body::Authorized(authorized)).await?;
                        }
                        Some(worker_message::Body::Hello(_)) => bail!("unexpected second hello"),
                        None => return Ok(()),
                    }
                }
            }
        }
    }
    .await;
    tracing::info!(%host, "host offline");
    result
}

async fn reject(socket: &mut WebSocket, reason: Reason) -> anyhow::Result<()> {
    let rejected = Rejected {
        reason: reason.into(),
        protocol_version: PROTOCOL_VERSION,
    };
    send(socket, server_message::Body::Rejected(rejected)).await
}

async fn send(socket: &mut WebSocket, body: server_message::Body) -> anyhow::Result<()> {
    let message = ServerMessage { body: Some(body) };
    let frame = Frame::Binary(Bytes::from(message.encode_to_vec()));
    timeout(SILENCE_TIMEOUT, socket.send(frame))
        .await
        .context("the worker stopped reading")??;
    Ok(())
}

/// Returns nothing once the connection closes.
async fn receive(socket: &mut WebSocket) -> anyhow::Result<Option<worker_message::Body>> {
    loop {
        match socket.recv().await {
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
