//! The server's end of each host worker's connection.

use std::{
    sync::{Mutex, MutexGuard, PoisonError},
    time::Duration,
};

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
    HOST_AGENT_REQUESTS, HOST_MODEL_REQUESTS, HOST_QUESTIONS, HOST_REQUESTS, LARGEST_MESSAGE,
    PROTOCOL_VERSION, lists,
    streams::{self, End, Tunnel},
    v1::{
        Authorized, Backends, Challenge, ClaudeCode, FromSandbox, HostPrograms, HostSetups,
        Rejected, SandboxReports, ServerMessage, Welcome, WorkerMessage, rejected::Reason,
        server_message, worker_message,
    },
};
use tokio::{
    sync::{Notify, mpsc},
    time::{interval, sleep, timeout},
};
use uuid::Uuid;

use crate::{
    bots::Bots,
    database::is_away,
    git::GitConnections,
    hosts::{Admission, Hosts},
    models::Models,
    plans::Plans,
    sandboxes::Sandboxes,
    sessions::Sessions,
    settings::VERSION,
    web::{agent_requests, sandbox_models},
};

/// The first version of the protocol whose workers say every few seconds what a slow reader has taken.
const MOVES_SINCE: u32 = 49;
const HELLO_TIMEOUT: Duration = Duration::from_secs(10);
/// Workers send a heartbeat every 5 seconds.
const SILENCE_TIMEOUT: Duration = Duration::from_secs(20);
const SYNC_EVERY: Duration = Duration::from_secs(10);
/// While the database is away.
const TRY_AGAIN_AFTER: Duration = Duration::from_secs(1);

pub async fn connect(
    State(hosts): State<Hosts>,
    State(plans): State<Plans>,
    State(git): State<GitConnections>,
    State(models): State<Models>,
    State(bots): State<Bots>,
    State(sessions): State<Sessions>,
    upgrade: WebSocketUpgrade,
) -> Response {
    upgrade
        .max_message_size(LARGEST_MESSAGE)
        .max_frame_size(LARGEST_MESSAGE)
        .on_upgrade(async move |socket| {
            if let Err(error) = serve(socket, hosts, plans, git, models, bots, sessions).await {
                tracing::warn!(error = format!("{error:#}"), "worker connection failed");
            }
        })
}

async fn serve(
    mut socket: WebSocket,
    hosts: Hosts,
    plans: Plans,
    git: GitConnections,
    models: Models,
    bots: Bots,
    sessions: Sessions,
) -> anyhow::Result<()> {
    let Sessions {
        sandboxes,
        agents,
        clones,
        ..
    } = &sessions;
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
        Admission::Refused {
            reason,
            may_know_version,
        } => return reject(&mut socket, reason, may_know_version).await,
    };
    let (tunnel, io) = Tunnel::new();
    let Tunnel {
        arrived,
        mut leaving,
    } = tunnel;
    let (opener, requests) = streams::connect(
        io,
        End::Near(
            HOST_REQUESTS + HOST_MODEL_REQUESTS,
            HOST_QUESTIONS + HOST_MODEL_REQUESTS + HOST_AGENT_REQUESTS,
        ),
        {
            let sandboxes = sandboxes.clone();
            let says_what_moves = hello.protocol_version >= MOVES_SINCE;
            move |stream| {
                answer(
                    id,
                    stream,
                    git.clone(),
                    models.clone(),
                    bots.clone(),
                    sandboxes.clone(),
                    says_what_moves,
                )
            }
        },
    );
    let (presence, mut changed) = hosts.connect(id, hello.protocol_version, opener);
    // After `connect`, so that opening the server either counts here already or is heard below.
    let removed = hosts.removed_among(&hello.earlier_host_ids).await?;
    let closed = hosts.are_closed().await?;
    // It would delete their sandboxes. Once the server is open, it connects again to hear that.
    let removed_later = closed && !removed.is_empty();
    let removed_host_ids = if closed { Vec::new() } else { removed };
    let welcome = Welcome {
        host_name: host.clone(),
        host_id: id.to_string(),
        removed_host_ids,
        authorized: Some(Authorized {
            heartbeat_number: 0,
            outage_limit_seconds: limit,
        }),
        server_version: VERSION.into(),
    };
    send(&mut socket, server_message::Body::Welcome(welcome)).await?;
    tracing::info!(%host, "host online");

    let (mut sink, mut frames) = socket.split();
    let (answer, mut answers) = mpsc::channel(16);
    let (list, mut lists) = mpsc::channel(1);
    let unsaved = Unsaved::default();
    // Writing never waits for reading. Reading only waits while the streams have to send something
    // first, which a worker always reads. Neither waits for the database, which would also hold up
    // everything that people do on this host.
    let writing = async {
        loop {
            let body = tokio::select! {
                biased;
                Some(authorized) = answers.recv() => server_message::Body::Authorized(authorized),
                Some(wanted) = lists.recv() => server_message::Body::Sandboxes(wanted),
                Some(bytes) = leaving.recv() => server_message::Body::Tunnel(bytes.into()),
            };
            send(&mut sink, body).await?;
        }
    };
    let closed_now = async || hosts.are_closed().await.map_err(anyhow::Error::from);
    let listing = async {
        // Repeated in case the host itself changed something.
        let mut sync = interval(SYNC_EVERY);
        let mut missed = false;
        loop {
            tokio::select! {
                change = changed.recv() => if change.is_none() {
                    // It connected again, or no longer belongs to the swarm.
                    let belongs = hosts.check_in(id, &hello.public_key).await?.is_some();
                    return Ok(if belongs { Ending::Closed } else { Ending::Removed });
                },
                _ = sync.tick() => {}
                () = sleep(TRY_AGAIN_AFTER), if missed => {}
            }
            if removed_later && unless_away(closed_now().await)? == Some(false) {
                return Ok(Ending::Closed);
            }
            let wanted = unless_away(sandboxes.wanted_on(id).await)?;
            missed = wanted.is_none();
            if let Some(wanted) = wanted {
                list.send(wanted).await?;
            }
        }
    };
    let saving = async {
        loop {
            let Some(next) = unsaved.next() else {
                unsaved.more.notified().await;
                continue;
            };
            let saved = match &next {
                News::Heartbeat(number) => match hosts.check_in(id, &hello.public_key).await {
                    Ok(None) => return Ok(Ending::Removed),
                    // Only ever sent after the database confirmed it, because the host may work
                    // on for as long as this says.
                    Ok(Some(outage_limit_seconds)) => {
                        let authorized = Authorized {
                            heartbeat_number: *number,
                            outage_limit_seconds,
                        };
                        let queued = answer.try_send(authorized);
                        queued.context("the worker stopped reading")?;
                        Ok(())
                    }
                    Err(error) => Err(error.into()),
                },
                News::Reports(reports) => sandboxes.report(id, reports).await.map_err(Into::into),
                News::Kept => sandboxes.give_back(id).await.map_err(Into::into),
                News::Look => {
                    async {
                        // Its agent daemons may still run, but have to wait until the server is open.
                        if !hosts.are_closed().await? {
                            clones.look(id).await?;
                            agents.look(id).await?;
                        }
                        Ok(())
                    }
                    .await
                }
                News::Backends(all) => hosts.offer(id, &all.backends).await.map_err(Into::into),
                News::Claude(told) => plans.report_claude(id, told).await.map_err(Into::into),
                News::Setups(told) => hosts.report_setups(id, told).await.map_err(Into::into),
                News::Programs(told) => match sandboxes.programs.report(id, told).await {
                    Ok(changed) => {
                        if changed {
                            hosts.sync(id);
                        }
                        Ok(())
                    }
                    Err(error) => Err(error.into()),
                },
            };
            if unless_away(saved)?.is_none() {
                unsaved.keep(next);
                sleep(TRY_AGAIN_AFTER).await;
            }
        }
    };
    let reading = async {
        loop {
            let message = timeout(SILENCE_TIMEOUT, receive(&mut frames)).await;
            match message.context("no heartbeat")?? {
                Some(worker_message::Body::Heartbeat(heartbeat)) => {
                    if let Some(usage) = heartbeat.usage {
                        presence.report(usage);
                    }
                    unsaved.add(News::Heartbeat(heartbeat.number));
                }
                Some(worker_message::Body::SandboxReports(reports)) => {
                    let keeps_more = presence.report_sandboxes(&reports);
                    unsaved.add(News::Reports(reports));
                    if keeps_more {
                        unsaved.add(News::Kept);
                    }
                }
                Some(worker_message::Body::Backends(all)) => unsaved.add(News::Backends(all)),
                Some(worker_message::Body::ClaudeCode(told)) => unsaved.add(News::Claude(told)),
                Some(worker_message::Body::Programs(told)) => unsaved.add(News::Programs(told)),
                Some(worker_message::Body::Setups(told)) => unsaved.add(News::Setups(told)),
                Some(worker_message::Body::Tunnel(bytes)) => {
                    arrived.send(bytes.into());
                    // Slows a host down that takes its answers more slowly than it asks.
                    while arrived.is_full() {
                        timeout(SILENCE_TIMEOUT, arrived.taken())
                            .await
                            .context("the worker doesn't take its answers")?;
                    }
                }
                Some(worker_message::Body::Hello(_)) => bail!("unexpected second hello"),
                None => return Ok(Ending::Closed),
            }
        }
    };
    let end: anyhow::Result<Ending> = tokio::select! {
        end = writing => end,
        end = listing => end,
        end = saving => end,
        end = reading => end,
        () = requests => Err(anyhow!("the worker sent something damaged")),
        never = agents.delete_late(id) => match never {},
        never = sessions.let_in_always(id) => match never {},
        never = sessions.make_room_always(id) => match never {},
        never = sessions.update_always(id) => match never {},
        never = sandboxes.let_sleep_always(id) => match never {},
        never = sessions.end_late_always(id) => match never {},
    };
    tracing::info!(%host, "host offline");
    match end? {
        Ending::Removed => {
            let reason = hosts.why_unknown(&hello.public_key).await?;
            reject(&mut sink, reason, false).await
        }
        Ending::Closed => Ok(()),
    }
}

/// Answers a program in a sandbox, an agent daemon, or the worker itself, which only asks for
/// programs of agent daemons this way.
async fn answer(
    host: Uuid,
    mut stream: streams::Stream,
    git: GitConnections,
    models: Models,
    bots: Bots,
    sandboxes: Sandboxes,
    says_what_moves: bool,
) {
    let from = streams::read::<FromSandbox>(&mut stream);
    let Ok(Ok(from)) = timeout(HELLO_TIMEOUT, from).await else {
        return;
    };
    if !from.program.is_empty() {
        let programs = &sandboxes.programs;
        return programs.serve(host, &from.program, stream).await;
    }
    let Ok(sandbox) = Uuid::parse_str(&from.sandbox_id) else {
        return;
    };
    if from.agent {
        agent_requests::serve(models, host, sandbox, stream, says_what_moves).await;
    } else if from.models {
        let from = sandbox_models::From {
            models,
            sandboxes,
            bots,
            sandbox,
            host,
        };
        sandbox_models::serve(from, git, stream, says_what_moves).await;
    } else {
        git.answer(host, sandbox, stream).await;
    }
}

/// Something a worker said that isn't saved yet.
enum News {
    Heartbeat(u64),
    Reports(SandboxReports),
    /// It kept something that it didn't have before, which may belong to someone.
    Kept,
    /// Whether something can go on after one of these two.
    Look,
    Backends(Backends),
    Claude(ClaudeCode),
    Programs(HostPrograms),
    Setups(HostSetups),
}

/// The newest of each kind. Workers say most of it only once per connection, so it stays here while
/// the database is away.
#[derive(Default)]
struct Unsaved {
    news: Mutex<[Option<News>; 8]>,
    more: Notify,
}

impl Unsaved {
    fn all(&self) -> MutexGuard<'_, [Option<News>; 8]> {
        self.news.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn add(&self, news: News) {
        let place = news.place();
        self.all()[place] = Some(news);
        self.more.notify_one();
    }

    /// For something that couldn't be saved, unless there is something newer by now.
    fn keep(&self, news: News) {
        let place = news.place();
        self.all()[place].get_or_insert(news);
    }

    /// Heartbeats first, because the host locks itself without an answer.
    fn next(&self) -> Option<News> {
        let next = self.all().iter_mut().find_map(Option::take);
        if let Some(News::Reports(_) | News::Kept) = next {
            self.add(News::Look);
        }
        next
    }
}

impl News {
    fn place(&self) -> usize {
        match self {
            Self::Heartbeat(_) => 0,
            // Before the next report, or a busy host could put it off forever. Agents hear this way
            // that they have to stop.
            Self::Look => 1,
            Self::Reports(_) => 2,
            Self::Kept => 3,
            Self::Backends(_) => 4,
            Self::Claude(_) => 5,
            Self::Programs(_) => 6,
            Self::Setups(_) => 7,
        }
    }
}

/// Returns nothing if the database is away. Any other error ends the connection.
fn unless_away<T>(result: anyhow::Result<T>) -> anyhow::Result<Option<T>> {
    match result {
        Ok(done) => Ok(Some(done)),
        Err(error) if error.downcast_ref().is_some_and(is_away) => Ok(None),
        Err(error) => Err(error),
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
    may_know_version: bool,
) -> anyhow::Result<()> {
    let rejected = Rejected {
        reason: reason.into(),
        protocol_version: PROTOCOL_VERSION,
        server_version: match reason {
            Reason::ProtocolVersion if may_know_version => VERSION.into(),
            _ => String::new(),
        },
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
                if !lists::are_short(&bytes, lists::OF_A_WORKER) {
                    bail!("the worker named too many things at once");
                }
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
