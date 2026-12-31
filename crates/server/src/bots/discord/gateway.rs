//! The connection that Discord tells us through what happens. The server opens it, so nobody has to reach the server
//! from outside. After a loss, Discord sends what we missed. If that is too long ago, we read it in the channels.
//!
//! Everything is noted as known only after it is saved, so nothing gets lost if the server stops at any time. It can
//! arrive twice because of that, and whoever saves it leaves out what is there already.

use std::{
    collections::{HashMap, HashSet},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed},
    },
    time::Duration,
};

use anyhow::{Context, anyhow};
use futures_util::{SinkExt, StreamExt, stream::FuturesUnordered};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use time::OffsetDateTime;
use tokio::{
    net::TcpStream,
    sync::mpsc,
    time::{Instant, interval, sleep, timeout},
};
use tokio_tungstenite::{
    Connector, MaybeTlsStream, WebSocketStream, connect_async_tls_with_config,
    tungstenite::{
        Message,
        protocol::{CloseFrame, WebSocketConfig},
    },
};
use url::Url;

use super::{
    NO_INTENT, by,
    client::{As, Discord, digits},
    direct, explain,
    rights::{self, Home},
    text::{self, bare, id_at, sorted, time_of},
};
use crate::{
    bots::{
        Ears, lock,
        service::{Answer, Button, Click, Event, Failure, Login, Unfit},
    },
    providers::public_tls,
};

/// What happens in the server's channels, messages there and in direct messages, and what they say.
const INTENTS: u64 = 1 | 1 << 9 | 1 << 12 | 1 << 15;
const CONNECT_WITHIN: Duration = Duration::from_secs(20);
const CLOSE_WITHIN: Duration = Duration::from_secs(2);
/// Someone who pressed a button hears after three seconds that it failed.
const TAKE_CLICK_WITHIN: Duration = Duration::from_secs(3);
/// Has all channels of a server in it.
const LONGEST_MESSAGE: usize = 64 * 1024 * 1024;
/// Of what arrived and isn't saved yet, in bytes. Discord keeps the rest until the connection is there again.
const MOST_WAITING: usize = 32 * 1024 * 1024;
const SAVE_EVERY: Duration = Duration::from_secs(5);

const FIRST_WAIT: Duration = Duration::from_secs(1);
const LONGEST_WAIT: Duration = Duration::from_secs(60);
/// Before another session begins. Discord allows 1,000 of them in a day, and resets the token after that.
const FIRST_WAIT_ANEW: Duration = Duration::from_secs(5);
const LONGEST_WAIT_ANEW: Duration = Duration::from_secs(5 * 60);
/// After that long, a session counts as one that works.
const WORKS_AFTER: Duration = Duration::from_secs(10 * 60);
/// So many of them always stay, for whatever else happens on that day.
const KEPT_SESSIONS: u64 = 50;
/// After that many tries, the address of a session may be gone.
const MOST_TRIES: u32 = 5;
/// How often to look whether the owner corrected something in Discord.
const LOOK_EVERY: Duration = Duration::from_secs(60);
/// How much less often, if there is nothing to correct.
const LOOKS_LESS: u32 = 15;
/// If this server does something wrong that only another version of it can correct.
const WRONG_FOR: Duration = Duration::from_secs(60 * 60);
const CHECK_TOKEN_EVERY: Duration = Duration::from_secs(5);
/// For how long not to ask again for a channel that Discord didn't show. It counts what it refuses.
const REFUSED_FOR: Duration = Duration::from_secs(60);

/// In milliseconds. What is read again is left out when it is saved.
const READ_BEFORE: u64 = 60 * 1_000;
/// The same for how far back to read at most. After two days, nobody gets an answer any more.
const READ_AT_MOST: u64 = 47 * 60 * 60 * 1_000;
const PAGE: usize = 100;

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

#[derive(Deserialize)]
struct Frame {
    op: u8,
    #[serde(default)]
    d: Value,
    s: Option<u64>,
    t: Option<String>,
    /// How long it was.
    #[serde(skip)]
    size: usize,
}

/// Something that happened, on its way from the connection to the database.
struct Arrived {
    number: u64,
    kind: String,
    what: Value,
    size: usize,
}

/// What both ends of that way know.
struct Way {
    gives: mpsc::UnboundedSender<Arrived>,
    /// The number of the last thing that is saved, or 0. Discord doesn't have to keep what we say that we have, so
    /// it only ever hears this one.
    saved: AtomicU64,
    /// In bytes.
    waiting: AtomicUsize,
}

/// Up to where the server knows what happened, as it is saved.
#[derive(Clone, Default, Deserialize, Serialize)]
struct Place {
    session: Option<Session>,
    /// When the last message was written that is saved, in milliseconds. Missing before the first connection.
    time: Option<u64>,
    /// Whether the channels still have to be read from there on.
    #[serde(default)]
    behind: bool,
}

#[derive(Clone, Deserialize, Serialize)]
struct Session {
    id: String,
    address: Url,
    /// Of the last thing that arrived and is saved.
    number: u64,
}

/// What stays from one connection to the next.
struct Memory<'a> {
    login: &'a Login,
    by: As<'a>,
    ears: &'a Ears,
    place: Place,
    rooms: Rooms,
    /// Up to which message each channel is read already, while the bot catches up. So another try goes on there.
    read: HashMap<String, String>,
}

/// Where people can write.
#[derive(Clone)]
struct Room {
    kind: Kind,
    /// Of a thread.
    parent: String,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Channel,
    Thread,
}

impl Room {
    /// Nothing for others, such as voice channels.
    fn of(channel: &Value) -> Option<Self> {
        let kind = match channel["type"].as_u64()? {
            0 | 5 => Kind::Channel,
            10..=12 => Kind::Thread,
            _ => return None,
        };
        let parent = channel["parent_id"].as_str().unwrap_or_default();
        Some(Self {
            kind,
            parent: parent.into(),
        })
    }
}

/// The channels of the bot's server, by ID.
#[derive(Default)]
struct Rooms {
    known: HashMap<String, Option<Room>>,
    /// Those that Discord didn't show, and since when. The bot may see them later.
    refused: HashMap<String, Instant>,
}

impl Rooms {
    fn insert(&mut self, id: &str, room: Option<Room>) {
        self.refused.remove(id);
        self.known.insert(id.into(), room);
    }

    fn refused(&mut self, id: &str) {
        self.refused
            .retain(|_, since| since.elapsed() < refused_for());
        self.refused.insert(id.into(), Instant::now());
    }

    /// Nothing if Discord has to be asked. Has nothing in it for a channel that the bot doesn't work in.
    fn get(&self, id: &str) -> Option<Option<Room>> {
        if let Some(room) = self.known.get(id) {
            return Some(room.clone());
        }
        let since = self.refused.get(id)?;
        (since.elapsed() < refused_for()).then_some(None)
    }
}

fn refused_for() -> Duration {
    look_every().min(REFUSED_FOR)
}

/// Why a connection ended.
#[derive(Debug, PartialEq)]
enum End {
    /// Another one can go on where this one was.
    Lost,
    /// The same, but this server can't keep up or can't save anything, so it shouldn't be right away.
    Unsaved,
    /// Its session is over.
    Over,
    /// Discord doesn't take the token.
    Refused,
    /// Someone turned off that the bot may read messages.
    NoIntent,
    /// Its owner has to change something at Discord first, such as adding the bot to its server again.
    Unfit,
    /// This server did something wrong, by Discord's number for that.
    Wrong(u16),
}

impl End {
    fn of(code: u16) -> Self {
        match code {
            4003 | 4007 | 4009 => Self::Over,
            4004 => Self::Refused,
            4010..=4013 => Self::Wrong(code),
            4014 => Self::NoIntent,
            _ => Self::Lost,
        }
    }
}

/// Waits longer and longer.
struct Waits {
    next: Duration,
    first: Duration,
    longest: Duration,
}

impl Waits {
    fn new(first: Duration, longest: Duration) -> Self {
        let next = Duration::ZERO;
        Self {
            next,
            first,
            longest,
        }
    }

    fn next(&mut self) -> Duration {
        let wait = self.next;
        self.next = (wait * 2).clamp(self.first, self.longest);
        wait
    }

    fn begin_again(&mut self) {
        self.next = Duration::ZERO;
    }
}

/// So that not everyone comes back at the same time. Between nothing and all of it.
fn some_of(time: Duration) -> Duration {
    let share = getrandom::u32().unwrap_or_default();
    time.mul_f64(f64::from(share) / f64::from(u32::MAX))
}

fn now() -> u64 {
    let now = OffsetDateTime::now_utc().unix_timestamp();
    u64::try_from(now).unwrap_or_default() * 1_000
}

impl Discord {
    /// Stays connected for as long as nobody ends this.
    pub async fn listen_as(&self, login: &Login, ears: &Ears) {
        let Ok(by) = by(login) else { return };
        let saved = loop {
            match ears.got_to().await {
                Ok(saved) => break saved,
                Err(error) => {
                    tracing::warn!(%error, "can't read what a bot heard last");
                    sleep(CHECK_TOKEN_EVERY).await;
                }
            }
        };
        let place = saved.and_then(|saved| serde_json::from_str(&saved).ok());
        let mut memory = Memory {
            login,
            by,
            ears,
            place: place.unwrap_or_default(),
            rooms: Rooms::default(),
            read: HashMap::new(),
        };
        let mut waits = Waits::new(FIRST_WAIT, LONGEST_WAIT);
        let mut waits_anew = Waits::new(FIRST_WAIT_ANEW, LONGEST_WAIT_ANEW);
        // What the owner should know although the bot works.
        let hint = Mutex::new(None);
        let mut looks = true;
        let mut tries = 0;
        loop {
            if let Some(refusal) = self.refusal(by.token) {
                ears.say_state(false, Some(explain(&Failure::Token(refusal.why))));
                // Whoever enters one again ends this. The same one counts too.
                while self.refusal(by.token).is_some() {
                    sleep(CHECK_TOKEN_EVERY).await;
                }
                looks = true;
            }
            if looks {
                match self.look(by.token, Some(by)).await {
                    Ok(Ok(found)) => *lock(&hint) = found.hint,
                    Ok(Err(unfit)) => {
                        ears.say_unfit(unfit);
                        sleep(look_every()).await;
                        continue;
                    }
                    Err(Failure::Token(_)) => continue,
                    Err(failure) => {
                        ears.say_state(false, Some(explain(&failure)));
                        sleep(waits.next().max(FIRST_WAIT)).await;
                        continue;
                    }
                }
                looks = false;
            }
            sleep(waits.next()).await;
            let address = match &memory.place.session {
                Some(session) => session.address.clone(),
                None => {
                    sleep(waits_anew.next()).await;
                    match self.gateway(by).await {
                        Ok(Ok(address)) => address,
                        Ok(Err(wait)) => {
                            let problem = "This bot began too many connections to Discord today. It waits, because \
                                           Discord would reset its token otherwise.";
                            ears.say_state(false, Some(problem.into()));
                            sleep(wait).await;
                            continue;
                        }
                        Err(failure) => {
                            ears.say_state(false, Some(explain(&failure)));
                            continue;
                        }
                    }
                }
            };
            let mut ready = None;
            let end = match self.open_socket(&address).await {
                Ok(socket) => self.follow(socket, &mut memory, &hint, &mut ready).await,
                Err(error) => {
                    let error = format!("{error:#}");
                    tracing::warn!(error, "can't connect to Discord");
                    let problem = "The server can't open a connection to Discord. Check that it may open \
                                   WebSockets to the subdomains of discord.gg.";
                    ears.say_state(false, Some(problem.into()));
                    End::Lost
                }
            };
            tries += 1;
            if let Some(since) = ready {
                tries = 0;
                if end != End::Unsaved || Instant::elapsed(&since) > LONGEST_WAIT {
                    waits.begin_again();
                }
                if Instant::elapsed(&since) > WORKS_AFTER {
                    waits_anew.begin_again();
                }
                ears.say_state(false, None);
            }
            if !matches!(end, End::Lost | End::Unsaved) || tries >= MOST_TRIES {
                memory.place.session = None;
                tries = 0;
                // Much can have changed until another one begins.
                looks = true;
            }
            match end {
                End::Lost | End::Unsaved | End::Unfit => {}
                // Discord wants this.
                End::Over => sleep(FIRST_WAIT + some_of(Duration::from_secs(4))).await,
                End::Refused => self.refusals.note(by.token, Some("4004")),
                // The look says where the owner can turn it on. If it finds nothing, another session waits for a
                // while anyway.
                End::NoIntent => ears.say_state(false, Some(NO_INTENT.into())),
                End::Wrong(code) => {
                    tracing::error!(code, "Discord doesn't take what this server says");
                    let problem = format!(
                        "Discord ended the connection with the number {code}. That is a mistake of the swarm. It \
                         tries again in an hour."
                    );
                    ears.say_state(false, Some(problem));
                    sleep(WRONG_FOR).await;
                }
            }
        }
    }

    /// Where to begin a session, or how long to wait before that.
    async fn gateway(&self, by: As<'_>) -> Answer<Result<Url, Duration>> {
        let answer = self.get(by, "gateway/bot").await?;
        let limit = &answer["session_start_limit"];
        if limit["remaining"]
            .as_u64()
            .is_some_and(|left| left < KEPT_SESSIONS)
        {
            let over = limit["reset_after"].as_u64().unwrap_or_default();
            let over = Duration::from_millis(over);
            return Ok(Err(over.clamp(LONGEST_WAIT, WRONG_FOR)));
        }
        let address = answer["url"].as_str().and_then(|url| self.own_gateway(url));
        address.map(Ok).ok_or(Failure::Unclear)
    }

    /// An address for connections, if it is Discord's own. The token goes there.
    fn own_gateway(&self, address: &str) -> Option<Url> {
        let mut url = Url::parse(address).ok()?;
        let host = url.host_str()?;
        let is_own = if self.is_stand_in() {
            Some(host) == self.address.host_str()
        } else {
            url.scheme() == "wss" && host.ends_with(".discord.gg") && url.port().is_none()
        };
        url.set_query(Some("v=10&encoding=json"));
        is_own.then_some(url)
    }

    async fn open_socket(&self, address: &Url) -> anyhow::Result<Socket> {
        // One that is saved could be from another version.
        let address = self.own_gateway(address.as_str());
        let address = address.context("not an address of Discord")?;
        let config = WebSocketConfig::default()
            .max_message_size(Some(LONGEST_MESSAGE))
            .max_frame_size(Some(LONGEST_MESSAGE));
        let tls = Connector::Rustls(Arc::new(public_tls()?));
        let opening =
            connect_async_tls_with_config(address.as_str(), Some(config), false, Some(tls));
        let (socket, _) = timeout(CONNECT_WITHIN, opening)
            .await
            .context("it took too long")??;
        Ok(socket)
    }

    /// Returns once the connection is over. `ready` is when it began to work, if it did.
    async fn follow(
        &self,
        mut socket: Socket,
        memory: &mut Memory<'_>,
        hint: &Mutex<Option<Unfit>>,
        ready: &mut Option<Instant>,
    ) -> End {
        let hello = timeout(CONNECT_WITHIN, next(&mut socket)).await;
        let every = match hello {
            Ok(Ok(frame)) if frame.op == 10 => frame.d["heartbeat_interval"].as_u64(),
            Ok(Err(end)) => return end,
            _ => None,
        };
        let Some(every) = every.filter(|every| *every > 0) else {
            return End::Lost;
        };
        let token = memory.by.token.reveal();
        let hello = match &memory.place.session {
            Some(session) => json!({ "op": 6, "d": {
                "token": token, "session_id": session.id, "seq": session.number,
            } }),
            None => json!({ "op": 2, "d": {
                "token": token, "intents": INTENTS,
                "properties": { "os": "linux", "browser": "swarm", "device": "swarm" },
            } }),
        };
        if socket.send(Message::text(hello.to_string())).await.is_err() {
            return End::Lost;
        }
        let number = memory.place.session.as_ref().map(|session| session.number);
        let (login, by, ears) = (memory.login, memory.by, memory.ears);
        let (gives, gets) = mpsc::unbounded_channel();
        let way = Way {
            gives,
            saved: number.unwrap_or_default().into(),
            waiting: 0.into(),
        };
        // Signs of life and clicks can't wait until something is saved.
        let end = tokio::select! {
            end = self.hear(&mut socket, Duration::from_millis(every), login, ears, &way, hint, ready) => end,
            end = self.save(memory, &way, gets) => end,
            end = self.look_again(by, ears, hint) => end,
        };
        // With another number, Discord would end the session.
        let frame = CloseFrame {
            code: 4000.into(),
            reason: "".into(),
        };
        _ = timeout(CLOSE_WITHIN, socket.close(Some(frame))).await;
        end
    }

    /// Looks while the bot is connected whether its owner changed something at Discord. If it may not read messages any
    /// more, they would only arrive empty. Only returns if the bot can't go on like this.
    async fn look_again(&self, by: As<'_>, ears: &Ears, hint: &Mutex<Option<Unfit>>) -> End {
        loop {
            // Whoever corrects something wants to see that soon.
            let is_soon = lock(hint).is_some();
            sleep(look_every() * if is_soon { 1 } else { LOOKS_LESS }).await;
            match self.look(by.token, Some(by)).await {
                Ok(Ok(found)) => {
                    *lock(hint) = found.hint.clone();
                    ears.say_hint(found.hint);
                }
                Ok(Err(_)) => return End::Unfit,
                Err(Failure::Token(_)) => return End::Refused,
                // As long as messages arrive, this doesn't matter.
                Err(_) => {}
            }
        }
    }

    /// Reads what arrives, and answers what can't wait.
    #[expect(clippy::too_many_arguments, reason = "only used once")]
    async fn hear(
        &self,
        socket: &mut Socket,
        every: Duration,
        login: &Login,
        ears: &Ears,
        way: &Way,
        hint: &Mutex<Option<Unfit>>,
        ready: &mut Option<Instant>,
    ) -> End {
        let mut clicks = FuturesUnordered::new();
        let mut beat_at = Instant::now() + some_of(every);
        let mut is_answered = true;
        loop {
            let beats = tokio::select! {
                () = tokio::time::sleep_until(beat_at) => {
                    if !std::mem::replace(&mut is_answered, false) {
                        return End::Lost;
                    }
                    beat_at = Instant::now() + every;
                    true
                }
                Some(()) = clicks.next(), if !clicks.is_empty() => false,
                frame = next(socket) => {
                    let frame = match frame {
                        Ok(frame) => frame,
                        Err(end) => return end,
                    };
                    match frame.op {
                        0 => {
                            let (Some(at), Some(kind)) = (frame.s, frame.t) else { continue };
                            if way.waiting.load(Relaxed) > MOST_WAITING {
                                tracing::warn!("more happens in Discord than the server can save");
                                return End::Unsaved;
                            }
                            if kind == "READY" || kind == "RESUMED" {
                                *ready = Some(Instant::now());
                                ears.say_state(true, None);
                                ears.say_hint(lock(hint).clone());
                            }
                            let click = clicked(login, &kind, &frame.d);
                            if let Some((click, address)) = click {
                                clicks.push(self.take(click, address, ears));
                            }
                            way.waiting.fetch_add(frame.size, Relaxed);
                            let arrived = Arrived { number: at, kind, what: frame.d, size: frame.size };
                            if way.gives.send(arrived).is_err() {
                                return End::Lost;
                            }
                        }
                        1 => {
                            // It asks for one right now.
                            is_answered = true;
                            beat_at = Instant::now();
                        }
                        7 => return End::Lost,
                        9 if frame.d == true => return End::Lost,
                        9 => return End::Over,
                        11 => is_answered = true,
                        _ => {}
                    }
                    false
                }
            };
            if beats {
                let saved = Some(way.saved.load(Relaxed)).filter(|saved| *saved > 0);
                let beat = json!({ "op": 1, "d": saved }).to_string();
                if socket.send(Message::text(beat)).await.is_err() {
                    return End::Lost;
                }
            }
        }
    }

    /// Tells Discord that a click arrived. If it doesn't take that, whoever clicked saw that it failed, so then it
    /// must not do anything.
    async fn take(&self, click: Click, address: String, ears: &Ears) {
        let answer = json!({ "type": 6 });
        let taking = self.ask_openly(&address, &answer);
        let taken = match timeout(TAKE_CLICK_WITHIN, taking).await {
            Ok(Ok(_)) => ears.heard(Event::Clicked(click)).await,
            Ok(Err(failure)) => Err(failure.into()),
            Err(_) => Err(anyhow!("it took too long")),
        };
        if let Err(error) = taken {
            let error = format!("{error:#}");
            tracing::warn!(error, "a click in Discord doesn't count");
        }
    }

    /// Saves what arrives, one after the other. Only returns if that doesn't work, or if the bot is gone.
    async fn save(
        &self,
        memory: &mut Memory<'_>,
        way: &Way,
        mut gets: mpsc::UnboundedReceiver<Arrived>,
    ) -> End {
        let mut saves = interval(SAVE_EVERY);
        let mut is_new = false;
        loop {
            tokio::select! {
                Some(Arrived { number, kind, what, size }) = gets.recv() => {
                    if kind == "GUILD_DELETE" && what["id"] == memory.by.home {
                        // Otherwise it only is away for a while.
                        if what["unavailable"] != true {
                            return End::Unfit;
                        }
                    }
                    let matters = match self.arrived(memory, number, &kind, &what).await {
                        Ok(matters) => matters,
                        // Discord sends it again.
                        Err(error) => {
                            let error = format!("{error:#}");
                            tracing::error!(error, "can't save what Discord sent");
                            return End::Unsaved;
                        }
                    };
                    if let Some(session) = &mut memory.place.session {
                        session.number = number;
                    }
                    way.saved.store(number, Relaxed);
                    way.waiting.fetch_sub(size, Relaxed);
                    is_new = !matters;
                    if matters {
                        memory.save().await;
                    }
                }
                _ = saves.tick(), if is_new => {
                    is_new = false;
                    memory.save().await;
                }
            }
        }
    }

    /// Returns whether it is something that shouldn't be asked for again.
    async fn arrived(
        &self,
        memory: &mut Memory<'_>,
        number: u64,
        kind: &str,
        what: &Value,
    ) -> anyhow::Result<bool> {
        match kind {
            "READY" => {
                let address = what["resume_gateway_url"].as_str();
                let address = address.and_then(|address| self.own_gateway(address));
                let session = what["session_id"].as_str();
                memory.place.session = session.zip(address).map(|(id, address)| Session {
                    id: id.into(),
                    address,
                    number,
                });
                // Whatever arrived since the last session is still in the channels.
                memory.place.behind = true;
                Ok(true)
            }
            "GUILD_CREATE" if what["id"] == memory.by.home && what["unavailable"] != true => {
                self.catch_up(memory, what).await?;
                Ok(true)
            }
            // The channels have it, and what people wrote there before comes first.
            "MESSAGE_CREATE" if memory.place.behind && self.is_read_later(memory, what).await? => {
                Ok(false)
            }
            "MESSAGE_CREATE" => {
                let matters = match what["guild_id"].as_str() {
                    None => self.written(memory, what, None, false).await?,
                    Some(home) if home == memory.by.home => {
                        let channel = what["channel_id"].as_str().unwrap_or_default();
                        match self.room(memory, channel).await? {
                            Some(room) => self.written(memory, what, Some(&room), false).await?,
                            None => false,
                        }
                    }
                    Some(_) => false,
                };
                if !memory.place.behind {
                    memory.knows_until(time_of(what["id"].as_str().unwrap_or_default()));
                }
                Ok(matters)
            }
            _ => Ok(false),
        }
    }

    /// Whether catching up will find this message. Nobody lists the channel of someone's very first direct message.
    async fn is_read_later(&self, memory: &Memory<'_>, message: &Value) -> anyhow::Result<bool> {
        if memory.place.time.is_none() {
            return Ok(false);
        }
        if message["guild_id"].is_string() {
            return Ok(true);
        }
        let channel = direct(message["channel_id"].as_str().unwrap_or_default());
        let known = memory.ears.conversations().await?;
        Ok(known
            .iter()
            .any(|(one, thread)| *one == channel && thread.is_none()))
    }

    /// What a channel is that something was written in.
    async fn room(&self, memory: &mut Memory<'_>, id: &str) -> Answer<Option<Room>> {
        if let Some(room) = memory.rooms.get(id) {
            return Ok(room);
        }
        let Ok(id) = digits(id) else { return Ok(None) };
        let room = match self.get(memory.by, &format!("channels/{id}")).await {
            Ok(channel) => Room::of(&channel),
            Err(Failure::Refused(_)) => {
                memory.rooms.refused(id);
                return Ok(None);
            }
            Err(failure) => return Err(failure),
        };
        memory.rooms.insert(id, room.clone());
        Ok(room)
    }

    /// Someone wrote something. Without a room, it is a direct message. Returns whether it is for the bot.
    async fn written(
        &self,
        memory: &Memory<'_>,
        message: &Value,
        room: Option<&Room>,
        may_be_old: bool,
    ) -> anyhow::Result<bool> {
        let account = memory.by.account;
        if !text::is_by_person(message) {
            return Ok(false);
        }
        let mut calls = room.is_none() || text::calls(message, account);
        let mut own_role = None;
        if text::called_roles(message).next().is_some() {
            own_role = self.own_role(memory.by).await?;
            calls |= text::called_roles(message).any(|role| own_role.as_deref() == Some(role));
        }
        let said = text::said(message, account, own_role.as_deref());
        let (Some(said), Some(channel)) = (said, message["channel_id"].as_str()) else {
            return Ok(false);
        };
        let (channel, thread) = match room {
            None => (direct(channel), said.at.clone()),
            Some(room) if room.kind == Kind::Thread => (room.parent.clone(), sorted(channel)),
            Some(_) => (channel.into(), said.at.clone()),
        };
        // Someone called the bot into this thread only later, and it read then what was there before.
        if may_be_old && !calls && memory.ears.has_later(&channel, &thread, &said.at).await? {
            return Ok(false);
        }
        let event = Event::Written {
            channel,
            thread,
            said,
            calls,
            direct: room.is_none(),
        };
        memory.ears.heard(event).await?;
        Ok(calls)
    }

    /// Reads what people wrote since the last message that is saved. `guild` has all channels of the server.
    async fn catch_up(&self, memory: &mut Memory<'_>, guild: &Value) -> anyhow::Result<()> {
        let list = |name: &str| guild[name].as_array().into_iter().flatten();
        for one in list("channels").chain(list("threads")) {
            if let Some(id) = one["id"].as_str() {
                memory.rooms.insert(id, Room::of(one));
            }
        }
        let Some(time) = memory.place.time else {
            // Nobody wrote to it before.
            memory.knows_until(now());
            memory.place.behind = false;
            return Ok(());
        };
        let after = (time.saturating_sub(READ_BEFORE)).max(now().saturating_sub(READ_AT_MOST));
        let after = sorted(&id_at(after));
        let is_new = |one: &&Value| {
            let last = one["last_message_id"].as_str();
            last.is_some_and(|last| sorted(last) > after)
        };
        let account = memory.by.account;
        let mut members = list("members");
        let own = members.find(|one| one["user"]["id"] == account);
        let own = own.and_then(|one| one["roles"].as_array()).into_iter();
        let own: Vec<String> = own
            .flatten()
            .filter_map(|role| Some(role.as_str()?.into()))
            .collect();
        let home = Home::of(guild).context("a server without roles")?;
        // Discord counts it if a bot asks for what it may not see.
        let can_read = |one: &&Value| {
            let rights = home.rights_in(one, account, &own);
            rights & (rights::VIEW | rights::READ_BEFORE) == rights::VIEW | rights::READ_BEFORE
        };
        // A thread belongs to the bot because of what someone wrote in a channel, so channels come first.
        let mut all: Vec<(String, Option<Room>)> = Vec::new();
        let channels = list("channels").filter(is_new).filter(can_read);
        // Discord only lists threads that the bot can see.
        for one in channels.chain(list("threads").filter(is_new)) {
            if let (Some(id), Some(room)) = (one["id"].as_str(), Room::of(one)) {
                all.push((id.into(), Some(room)));
            }
        }
        // Nobody lists these, or not any more.
        let active: HashSet<String> = list("threads")
            .filter_map(|one| Some(sorted(one["id"].as_str()?)))
            .collect();
        for (channel, thread) in memory.ears.conversations().await? {
            match thread {
                None => all.push((channel.trim_start_matches('@').into(), None)),
                Some(thread) if !active.contains(&thread) => {
                    let room = Room {
                        kind: Kind::Thread,
                        parent: channel,
                    };
                    all.push((bare(&thread).into(), Some(room)));
                }
                Some(_) => {}
            }
        }
        for (id, room) in all {
            self.read_after(memory, &id, room.as_ref(), &after).await?;
        }
        let last = memory.read.drain().map(|(_, last)| time_of(bare(&last)));
        let last = last.max().unwrap_or_default().max(time);
        memory.knows_until(last);
        memory.place.behind = false;
        Ok(())
    }

    /// Goes through what was written in a channel after some ID, the oldest first. However much that is, because
    /// nobody would hear that the bot left something out.
    async fn read_after(
        &self,
        memory: &mut Memory<'_>,
        channel: &str,
        room: Option<&Room>,
        after: &str,
    ) -> anyhow::Result<()> {
        let digits = digits(channel)?;
        let before = memory.read.get(channel).map(String::as_str);
        let mut after = before.unwrap_or_default().max(after).to_owned();
        loop {
            let from = bare(&after);
            let path = format!("channels/{digits}/messages?limit={PAGE}&after={from}");
            let page = match self.get(memory.by, &path).await {
                Ok(Value::Array(page)) => page,
                Ok(_) => return Err(Failure::Unclear.into()),
                // Nobody can read it any more.
                Err(Failure::Refused(_)) => return Ok(()),
                Err(failure) => return Err(failure.into()),
            };
            let count = page.len();
            let page = page.into_iter().map(|one| {
                let id = sorted(one["id"].as_str().unwrap_or_default());
                (id, one)
            });
            let mut page: Vec<(String, Value)> = page.filter(|(id, _)| *id > after).collect();
            page.sort_by(|(one, _), (other, _)| one.cmp(other));
            let Some((last, _)) = page.last() else {
                return Ok(());
            };
            after.clone_from(last);
            for (_, message) in &page {
                self.written(memory, message, room, true).await?;
            }
            memory.read.insert(channel.into(), after.clone());
            if count < PAGE {
                return Ok(());
            }
        }
    }
}

impl Memory<'_> {
    fn knows_until(&mut self, time: u64) {
        self.place.time = self.place.time.max(Some(time));
    }

    /// If this doesn't work, some of it only arrives again.
    async fn save(&self) {
        let saved = serde_json::to_string(&self.place).unwrap_or_default();
        if let Err(error) = self.ears.note_got_to(&saved).await {
            tracing::warn!(%error, "can't save what a bot heard last");
        }
    }
}

/// The next message of Discord, or why there is none.
async fn next(socket: &mut Socket) -> Result<Frame, End> {
    loop {
        match socket.next().await {
            Some(Ok(Message::Text(text))) => match serde_json::from_str::<Frame>(&text) {
                Ok(frame) => {
                    let size = text.len();
                    return Ok(Frame { size, ..frame });
                }
                Err(_) => tracing::warn!("Discord sent something unknown"),
            },
            Some(Ok(Message::Close(why))) => {
                return Err(why.map_or(End::Lost, |why| End::of(why.code.into())));
            }
            Some(Ok(_)) => {}
            Some(Err(_)) | None => return Err(End::Lost),
        }
    }
}

/// Someone pressed a button of the bot. Also returns where to tell Discord that it arrived.
fn clicked(login: &Login, kind: &str, what: &Value) -> Option<(Click, String)> {
    if kind != "INTERACTION_CREATE" || what["type"] != 3 {
        return None;
    }
    let (button, about) = what["data"]["custom_id"].as_str()?.split_once(':')?;
    let id = |value: &Value| Some(digits(value.as_str()?).ok()?.to_owned());
    let place = id(&what["channel_id"])?;
    let (channel, by) = match what["guild_id"].as_str() {
        None => (direct(&place), &what["user"]),
        Some(home) if home == login.home => {
            (id(&what["channel"]["parent_id"])?, &what["member"]["user"])
        }
        Some(_) => return None,
    };
    let secret = what["token"].as_str()?;
    let is_plain = |one: u8| one.is_ascii_alphanumeric() || b"-_.=".contains(&one);
    if !secret.bytes().all(is_plain) {
        return None;
    }
    let click = Click {
        channel,
        thread: sorted(&place),
        by: id(&by["id"])?,
        button: Button::of(button)?,
        about: about.parse().ok()?,
        token: Some(format!("{}/{secret}", id(&what["application_id"])?)),
    };
    let address = format!("interactions/{}/{secret}/callback", id(&what["id"])?);
    Some((click, address))
}

/// Tests don't wait that long.
#[cfg(debug_assertions)]
fn look_every() -> Duration {
    let seconds = std::env::var("SWARM_TEST_DISCORD_LOOKS").ok();
    let seconds = seconds.and_then(|seconds| seconds.parse().ok());
    seconds.map_or(LOOK_EVERY, Duration::from_secs)
}

#[cfg(not(debug_assertions))]
fn look_every() -> Duration {
    LOOK_EVERY
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_waits_longer_and_longer_before_another_session() {
        let mut waits = Waits::new(FIRST_WAIT_ANEW, LONGEST_WAIT_ANEW);
        let mut begun = 0;
        let mut time = Duration::ZERO;
        while time < Duration::from_secs(24 * 60 * 60) {
            time += waits.next();
            begun += 1;
        }
        assert!(begun < 300, "{begun}");
        waits.begin_again();
        assert_eq!(waits.next(), Duration::ZERO);
        assert_eq!(waits.next(), FIRST_WAIT_ANEW);
    }

    #[test]
    fn a_refused_token_isnt_tried_again() {
        assert_eq!(End::of(4004), End::Refused);
        assert_eq!(End::of(4014), End::NoIntent);
        assert_eq!(End::of(4013), End::Wrong(4013));
        for goes_on in [1000, 1006, 4000, 4008] {
            assert_eq!(End::of(goes_on), End::Lost);
        }
    }
}
