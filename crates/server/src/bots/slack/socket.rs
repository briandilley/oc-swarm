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

use super::{client::Slack, text};
use crate::{
    bots::{
        Ears,
        service::{Button, Click, Event, Login},
    },
    providers::public_tls,
};

const CONNECT_WITHIN: Duration = Duration::from_secs(20);
const ASK_EVERY: Duration = Duration::from_secs(30);
/// Something has to arrive by then, if only the answer to our own ping.
const QUIET_FOR: Duration = Duration::from_secs(90);
const FIRST_WAIT: Duration = Duration::from_secs(1);
const LONGEST_WAIT: Duration = Duration::from_secs(60);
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
    /// Only with `hello`.
    connection_info: Option<About>,
}

#[derive(Deserialize)]
struct About {
    app_id: Option<String>,
}

/// What a connection says about itself.
enum News {
    /// Slack said hello.
    Ready,
    /// It ends soon, so there has to be another one.
    EndsSoon,
    /// Someone turned off Socket Mode at Slack.
    TurnedOff,
    /// It is for another app than the bot token.
    OfAnotherApp,
}

impl Slack {
    /// Stays connected for as long as nobody ends this.
    pub async fn listen_as(&self, login: &Arc<Login>, ears: &Ears) {
        let (says, mut hears) = mpsc::channel(8);
        // All of them end with this.
        let mut connections = JoinSet::new();
        let app = match super::token(login) {
            Ok(token) => self.app_of(token).await.ok(),
            Err(_) => None,
        };
        let mut wait = FIRST_WAIT;
        let mut needs_one = true;
        loop {
            if needs_one {
                match self.open_socket(login).await {
                    Ok(socket) => {
                        needs_one = false;
                        let (login, ears, says) = (login.clone(), ears.clone(), says.clone());
                        let app = app.clone();
                        connections.spawn(async move {
                            follow(socket, &login, app.as_deref(), &ears, &says).await;
                        });
                    }
                    Err(problem) => {
                        ears.say_state(!connections.is_empty(), Some(problem));
                        sleep(wait).await;
                        wait = (wait * 2).min(LONGEST_WAIT);
                        continue;
                    }
                }
            }
            tokio::select! {
                Some(news) = hears.recv() => match news {
                    News::Ready => {
                        wait = FIRST_WAIT;
                        ears.say_state(true, None);
                    }
                    News::EndsSoon => needs_one = true,
                    News::TurnedOff | News::OfAnotherApp => {
                        let problem = if matches!(news, News::TurnedOff) {
                            "Socket Mode is turned off for this app at Slack. Turn it on there, \
                             under \"Socket Mode\"."
                        } else {
                            "The two tokens belong to different apps at Slack. Press Change tokens, \
                             and enter both of the same app."
                        };
                        ears.say_state(false, Some(problem.into()));
                        connections.abort_all();
                        sleep(LONGEST_WAIT).await;
                        needs_one = true;
                    }
                },
                Some(_) = connections.join_next(), if !connections.is_empty() => {
                    if connections.is_empty() && !needs_one {
                        ears.say_state(false, None);
                        sleep(wait).await;
                        wait = (wait * 2).min(LONGEST_WAIT);
                        needs_one = true;
                    }
                }
            }
        }
    }

    /// Otherwise says what the bot's owner can do.
    async fn open_socket(&self, login: &Login) -> Result<Socket, String> {
        let url = async { self.open(login.secrets.get(super::APP)?).await };
        let url = url.await;
        let url =
            url.map_err(|failure| format!("App-level token: {}", super::explain(&failure)))?;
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
}

/// Returns once the connection is over.
async fn follow(
    mut socket: Socket,
    login: &Login,
    app: Option<&str>,
    ears: &Ears,
    says: &mpsc::Sender<News>,
) {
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
            "hello" => {
                let here = frame.connection_info.and_then(|about| about.app_id);
                // Otherwise it would take what is for another bot.
                if app.is_some_and(|app| here.is_some_and(|here| here != app)) {
                    _ = says.send(News::OfAnotherApp).await;
                    return;
                }
                _ = says.send(News::Ready).await;
            }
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
                if let Err(error) = arrived(login, ears, kind, &frame.payload).await {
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

/// Slack sent something. Only returns an error if it has to send it again.
async fn arrived(login: &Login, ears: &Ears, kind: &str, what: &Value) -> anyhow::Result<()> {
    match kind {
        "events_api" if what["team_id"] == login.home => match written(login, &what["event"]) {
            Some(event) => ears.heard(event).await,
            None => Ok(()),
        },
        "interactive" if what["team"]["id"] == login.home => match clicked(what) {
            Some(click) => ears.heard(Event::Clicked(click)).await,
            None => Ok(()),
        },
        _ => Ok(()),
    }
}

fn written(login: &Login, event: &Value) -> Option<Event> {
    // Not in a conversation of several people that others can't see.
    let direct = match event["channel_type"].as_str()? {
        "channel" | "group" | "private_channel" => false,
        "im" => true,
        _ => return None,
    };
    // Two bots could answer each other for ever.
    let is_bot = event["bot_id"].is_string() || event["user"].is_null();
    if event["type"] != "message" || is_bot {
        return None;
    }
    let said = text::said(event).filter(|said| said.author != login.account)?;
    Some(Event::Written {
        channel: event["channel"].as_str()?.into(),
        thread: event["thread_ts"].as_str().unwrap_or(&said.at).into(),
        calls: direct || text::mentioned(&said.text).contains(&login.account),
        direct,
        said,
    })
}

fn clicked(what: &Value) -> Option<Click> {
    let mut actions = what["actions"].as_array()?.iter();
    let (button, about) = actions.find_map(|action| {
        let button = Button::of(action["action_id"].as_str()?)?;
        Some((button, action["value"].as_str()?.parse().ok()?))
    })?;
    let by = what["user"]["id"].as_str()?;
    // It ends up in a message of ours.
    if by.is_empty() || !by.bytes().all(|byte| byte.is_ascii_alphanumeric()) {
        return None;
    }
    Some(Click {
        channel: what["channel"]["id"].as_str()?.into(),
        thread: what["message"]["thread_ts"]
            .as_str()
            .unwrap_or_default()
            .into(),
        by: by.into(),
        button,
        about,
        token: None,
    })
}
