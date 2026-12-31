//! The connection that Slack tells us through what happens. The server opens it, so nobody has to
//! reach the server from outside. Slack ends each after a while, and asks for the next one before.

use std::{sync::Arc, time::Duration};

use anyhow::Context;
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::{
    net::TcpStream,
    sync::mpsc,
    task::JoinSet,
    time::{Instant, interval, sleep, timeout},
};
use tokio_tungstenite::{
    Connector, MaybeTlsStream, WebSocketStream, connect_async_tls_with_config,
    tungstenite::{Message, protocol::WebSocketConfig},
};

use super::{Bot, SlackBot};
use crate::providers::public_tls;

const CONNECT_WITHIN: Duration = Duration::from_secs(20);
const ASK_EVERY: Duration = Duration::from_secs(30);
/// Something has to arrive by then, if only the answer to our own ping.
const QUIET_FOR: Duration = Duration::from_secs(90);
const FIRST_WAIT: Duration = Duration::from_secs(1);
const LONGEST_WAIT: Duration = Duration::from_secs(60);
/// How often to look whether an administrator changed something, if nobody says so.
const LOOK_EVERY: Duration = Duration::from_secs(5);
const LONGEST_MESSAGE: usize = 4 * 1024 * 1024;

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

#[derive(Deserialize)]
struct Frame {
    #[serde(rename = "type")]
    kind: String,
    envelope_id: Option<String>,
    #[serde(default)]
    payload: Value,
    #[serde(default)]
    reason: String,
}

/// What a connection says about itself.
enum News {
    /// Slack said hello.
    Ready,
    /// It ends soon, so there has to be another one.
    EndsSoon,
    /// An administrator of the app turned off Socket Mode at Slack.
    TurnedOff,
}

impl SlackBot {
    /// Stays connected for as long as there is a bot.
    pub async fn listen_always(self) {
        let mut changes = self.changed.subscribe();
        loop {
            self.presence.begins().await;
            changes.borrow_and_update();
            match self.ready_to_connect().await {
                Ok(Some(bot)) => {
                    let bot = Arc::new(bot);
                    tokio::select! {
                        () = self.listen(&bot) => {}
                        _ = changes.changed() => {}
                    }
                    self.say_state(false, None);
                }
                Ok(None) => {
                    self.say_state(false, None);
                    let _ = timeout(LOOK_EVERY, changes.changed()).await;
                }
                Err(error) => {
                    let error = format!("{error:#}");
                    tracing::warn!(error, "can't look for the bot in Slack");
                    sleep(LOOK_EVERY).await;
                }
            }
        }
    }

    /// The bot, unless it has no tokens or the server is closed after a restore. Otherwise two
    /// servers could answer.
    async fn ready_to_connect(&self) -> anyhow::Result<Option<Bot>> {
        if self.hosts().are_closed().await? {
            return Ok(None);
        }
        self.bot().await
    }

    /// Returns once the bot has to be looked at again.
    async fn listen(&self, bot: &Arc<Bot>) {
        let (says, mut hears) = mpsc::channel(8);
        // All of them end with this.
        let mut connections = JoinSet::new();
        let mut wait = FIRST_WAIT;
        let mut needs_one = true;
        loop {
            if needs_one {
                match self.open_socket(bot).await {
                    Ok(socket) => {
                        needs_one = false;
                        let (this, bot, says) = (self.clone(), bot.clone(), says.clone());
                        connections.spawn(async move { this.follow(socket, &bot, &says).await });
                    }
                    Err(problem) => {
                        self.say_state(!connections.is_empty(), Some(problem));
                        sleep(wait).await;
                        wait = (wait * 2).min(LONGEST_WAIT);
                        if !matches!(self.ready_to_connect().await, Ok(Some(_))) {
                            return;
                        }
                        continue;
                    }
                }
            }
            tokio::select! {
                Some(news) = hears.recv() => match news {
                    News::Ready => {
                        wait = FIRST_WAIT;
                        self.say_state(true, None);
                    }
                    News::EndsSoon => needs_one = true,
                    News::TurnedOff => {
                        let problem = "Socket Mode is turned off for this app at Slack. Turn it on \
                            there, under \"Socket Mode\".";
                        self.say_state(false, Some(problem.into()));
                        sleep(LONGEST_WAIT).await;
                        return;
                    }
                },
                Some(_) = connections.join_next(), if !connections.is_empty() => {
                    if connections.is_empty() {
                        self.say_state(false, None);
                        sleep(wait).await;
                        wait = (wait * 2).min(LONGEST_WAIT);
                        needs_one = true;
                    }
                }
                () = sleep(LOOK_EVERY) => {
                    if !matches!(self.ready_to_connect().await, Ok(Some(_))) {
                        return;
                    }
                }
            }
        }
    }

    /// Otherwise says what an administrator can do.
    async fn open_socket(&self, bot: &Bot) -> Result<Socket, String> {
        let slack = self.slack();
        let url = slack.open(&bot.app_token).await;
        let url = url.map_err(|failure| failure.explain())?;
        let connect = async {
            let config = WebSocketConfig::default()
                .max_message_size(Some(LONGEST_MESSAGE))
                .max_frame_size(Some(LONGEST_MESSAGE));
            let tls = Connector::Rustls(Arc::new(public_tls()?));
            let opening =
                connect_async_tls_with_config(url.as_str(), Some(config), false, Some(tls));
            let (socket, _) = timeout(CONNECT_WITHIN, opening)
                .await
                .context("it took too long")??;
            anyhow::Ok(socket)
        };
        connect.await.map_err(|error| {
            // The address has a secret in it, which none of these errors repeat.
            tracing::warn!(error = format!("{error:#}"), "can't connect to Slack");
            "The server can't open a connection to Slack. Check that it may open WebSockets to \
             slack.com."
                .into()
        })
    }

    /// Returns once the connection is over.
    async fn follow(&self, mut socket: Socket, bot: &Bot, says: &mpsc::Sender<News>) {
        let mut pings = interval(ASK_EVERY);
        let mut heard = Instant::now();
        let mut ends_soon = false;
        loop {
            let message = tokio::select! {
                message = socket.next() => message,
                _ = pings.tick() => {
                    let is_quiet = heard.elapsed() > QUIET_FOR;
                    if is_quiet || socket.send(Message::Ping(Vec::new().into())).await.is_err() {
                        return;
                    }
                    continue;
                }
            };
            heard = Instant::now();
            let text = match message {
                Some(Ok(Message::Text(text))) => text,
                Some(Ok(Message::Close(_)) | Err(_)) | None => return,
                Some(Ok(_)) => continue,
            };
            let Ok(frame) = serde_json::from_str::<Frame>(&text) else {
                tracing::warn!("Slack sent something unknown");
                continue;
            };
            match frame.kind.as_str() {
                "hello" => _ = says.send(News::Ready).await,
                "disconnect" if frame.reason == "link_disabled" => {
                    _ = says.send(News::TurnedOff).await;
                    return;
                }
                // Until it closes, more can arrive here.
                "disconnect" => {
                    // Slack may say it more than once, and one other connection is enough.
                    if !std::mem::replace(&mut ends_soon, true) {
                        _ = says.send(News::EndsSoon).await;
                    }
                }
                kind => {
                    // Slack sends it again if we say nothing.
                    if let Err(error) = self.arrived(bot, kind, &frame.payload).await {
                        let error = format!("{error:#}");
                        tracing::error!(error, "can't save what Slack sent");
                        continue;
                    }
                    let Some(id) = frame.envelope_id else {
                        continue;
                    };
                    let answer = json!({ "envelope_id": id }).to_string();
                    if socket.send(Message::text(answer)).await.is_err() {
                        return;
                    }
                }
            }
        }
    }
}
