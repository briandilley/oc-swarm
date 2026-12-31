//! Stands in for Discord, written from its documentation, with the web requests, the gateway and the host for files.
//! It keeps what the bot posts, and refuses what Discord would refuse. One bot has an app there.

use std::{
    collections::{BTreeMap, HashMap},
    sync::{Arc, Mutex, MutexGuard},
    time::{SystemTime, UNIX_EPOCH},
};

use axum::{
    Json, Router,
    body::Bytes,
    extract::{
        Path, Query, State,
        ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade},
    },
    http::{HeaderMap, Method, StatusCode},
    response::{IntoResponse, Response},
    routing::{any, get},
};
use serde_json::{Value, json};
use tokio::{
    net::TcpListener,
    sync::mpsc,
    task::JoinSet,
    time::{Duration, Instant, sleep},
};

/// The setting that has a build for tests use this as Discord.
pub const SETTING: &str = "SWARM_TEST_DISCORD";
pub const TOKEN: &str = "MTAw.planted.discord-bot-token";
pub const SECOND_TOKEN: &str = "MTAw.planted.another-bot-token";
pub const BOT: &str = "100000000000000001";
pub const APP: &str = "100000000000000002";
/// Also the role that everyone has.
pub const HOME: &str = "200000000000000001";
pub const RILEY: &str = "300000000000000001";
pub const ALEX: &str = "300000000000000002";
/// Hasn't accepted the rules of the server yet.
pub const PENDING: &str = "300000000000000003";
/// Isn't in the server.
pub const STRANGER: &str = "300000000000000004";
/// Of the server in Discord, who may do everything there.
const OWNER: &str = "300000000000000005";
pub const GENERAL: &str = "400000000000000001";
pub const OTHERS: &str = "400000000000000002";
pub const FORUM: &str = "400000000000000003";
pub const VOICE: &str = "400000000000000004";
/// The bot can't see it.
pub const HIDDEN: &str = "400000000000000005";
/// Only Riley and the bot read this.
pub const DIRECT: &str = "500000000000000001";
pub const TEAM: &str = "600000000000000001";
pub const SUPPORT: &str = "600000000000000002";
/// The one that Discord made for the bot.
pub const OWN_ROLE: &str = "600000000000000003";
pub const VIEW: u64 = 1 << 10;
pub const SEND: u64 = 1 << 11;
pub const SEND_IN_THREADS: u64 = 1 << 38;
const NEEDED: u64 = 309_237_746_688;
const FIRST_MOMENT: u64 = 1_420_070_400_000;
/// How a message of the bot begins that isn't an answer.
const SMALL: &str = "-# ";

struct Session {
    /// All that happened since it began.
    events: Vec<(String, Value)>,
    socket: Option<mpsc::UnboundedSender<Sent>>,
}

enum Sent {
    Frame(Value),
    /// Ends the connection with this number.
    Close(u16),
}

/// A click that the bot has to take soon.
struct Click {
    token: String,
    pressed: Instant,
    is_taken: bool,
}

#[derive(Default)]
struct Kept {
    address: String,
    channels: BTreeMap<String, Value>,
    /// By channel and ID, so they are in order.
    messages: BTreeMap<(String, String), Value>,
    members: BTreeMap<String, Value>,
    roles: Vec<Value>,
    /// Its servers, with their names and what it may do there.
    homes: Vec<(String, String, u64)>,
    clock: u64,
    sessions: BTreeMap<String, Session>,
    /// How many sessions began, and how many went on.
    began: usize,
    resumed: usize,
    /// How often the bot asked for anything, and how often that was refused in a way that Discord counts.
    asked: usize,
    counted: usize,
    /// Whether the app may read messages.
    reads: bool,
    is_public: bool,
    endpoint: Option<String>,
    /// How many sessions can still begin today.
    left: u64,
    revoked: Vec<String>,
    nonces: HashMap<String, String>,
    clicks: HashMap<String, Click>,
    /// Someone clicked, but Discord says that it is too late.
    late_clicks: bool,
    /// What only one person saw.
    whispers: Vec<String>,
    /// Whom the messages of the bot called.
    called: Vec<String>,
    files: HashMap<String, String>,
    /// The only addresses of files that work, which change with each time that someone asks for the message.
    signs: HashMap<String, String>,
    asked_for_files: usize,
    changes: usize,
    held: Option<&'static str>,
    broken: Option<&'static str>,
    /// For this many of the next posts, and whether they still arrive.
    unclear: (usize, bool),
    /// How many of the next posts are too many.
    busy: usize,
    disliked: Option<&'static str>,
    /// Channels and threads that the bot can't see right now.
    hidden: Vec<String>,
}

#[derive(Clone)]
pub struct Discord {
    kept: Arc<Mutex<Kept>>,
    pub address: String,
    _tasks: Arc<JoinSet<()>>,
}

type Shared = State<Arc<Mutex<Kept>>>;

fn sorted(id: &str) -> String {
    format!("{id:0>20}")
}

fn user(id: &str) -> Value {
    let name = match id {
        RILEY => "Riley",
        ALEX => "Alex",
        BOT => "Fern",
        PENDING => "Pending",
        _ => "Stranger",
    };
    json!({ "id": id, "username": name.to_lowercase(), "global_name": name, "bot": id == BOT })
}

pub fn rule(id: &str, is_person: bool, allow: u64, deny: u64) -> Value {
    json!({
        "id": id, "type": u8::from(is_person),
        "allow": allow.to_string(), "deny": deny.to_string(),
    })
}

impl Discord {
    pub async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let role = |id: &str, name: &str, rights: u64| {
            json!({
                "id": id, "name": name, "permissions": rights.to_string(), "managed": false,
                "position": 1,
            })
        };
        let mut own = role(OWN_ROLE, "Fern", NEEDED);
        own["managed"] = true.into();
        own["tags"] = json!({ "bot_id": BOT });
        let member = |id: &str| {
            let roles = if id == BOT {
                vec![OWN_ROLE]
            } else {
                Vec::new()
            };
            json!({ "user": user(id), "nick": null, "roles": roles, "pending": id == PENDING })
        };
        let channel = |id: &str, name: &str, kind: u64| {
            json!({
                "id": id, "name": name, "type": kind, "guild_id": HOME, "last_message_id": null,
                "permission_overwrites": [], "position": 1, "parent_id": null,
            })
        };
        let mut hidden = channel(HIDDEN, "hidden", 0);
        hidden["permission_overwrites"] = json!([rule(HOME, false, 0, VIEW)]);
        let direct = json!({
            "id": DIRECT, "type": 1, "last_message_id": null, "recipients": [user(RILEY)],
        });
        let channels = [
            channel(GENERAL, "general", 0),
            channel(OTHERS, "others", 0),
            channel(FORUM, "forum", 15),
            channel(VOICE, "voice", 2),
            hidden,
            direct,
        ];
        let named = |one: Value| (one["id"].as_str().unwrap().to_owned(), one);
        let kept = Arc::new(Mutex::new(Kept {
            address: address.clone(),
            channels: channels.map(named).into(),
            members: [RILEY, ALEX, PENDING, BOT]
                .map(|id| (id.to_owned(), member(id)))
                .into(),
            roles: vec![
                role(HOME, "@everyone", VIEW | SEND | SEND_IN_THREADS),
                role(TEAM, "Team", 0),
                role(SUPPORT, "Support", 0),
                own,
            ],
            homes: vec![(HOME.into(), "Example".into(), NEEDED)],
            reads: true,
            left: 1_000,
            ..Kept::default()
        }));
        let app = Router::new()
            .route("/api/v10/{*path}", any(answer))
            .route("/files/{sign}/{name}", get(file))
            .route("/", get(connect))
            .with_state(kept.clone());
        let mut tasks = JoinSet::new();
        tasks.spawn(async { axum::serve(listener, app).await.unwrap() });
        Self {
            kept,
            address: format!("http://{address}/api/v10/"),
            _tasks: Arc::new(tasks),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Kept> {
        self.kept.lock().unwrap()
    }

    /// Someone writes something in a channel, a thread or a direct message. Returns its ID.
    pub fn write(&self, by: &str, channel: &str, text: &str) -> String {
        self.write_with(by, channel, text, json!({}))
    }

    /// The same with more, such as files.
    pub fn write_with(&self, by: &str, channel: &str, text: &str, more: Value) -> String {
        let mut kept = self.lock();
        let id = kept.new_id();
        let mut mentions: Vec<Value> = Vec::new();
        for (who, _) in kept.members.iter() {
            if text.contains(&format!("<@{who}>")) {
                mentions.push(user(who));
            }
        }
        let mut roles = kept.roles.iter().map(|role| role["id"].as_str().unwrap());
        let roles: Vec<&str> = roles
            .by_ref()
            .filter(|id| text.contains(&format!("<@&{id}>")))
            .collect();
        let mut message = json!({
            "id": id, "channel_id": channel, "type": 0, "content": text, "author": user(by),
            "mentions": mentions, "mention_roles": roles, "attachments": [],
            "mention_everyone": text.contains("@everyone"),
        });
        for (name, value) in more.as_object().unwrap() {
            message[name] = value.clone();
        }
        kept.keep(channel, message);
        // Writing opens it again.
        let thread = kept.channels.get_mut(channel).unwrap();
        if thread["thread_metadata"].is_object() {
            thread["thread_metadata"]["archived"] = false.into();
        }
        drop(kept);
        self.tell(channel, &id);
        id
    }

    /// Discord says that something was written, which it may do more than once.
    pub fn tell(&self, channel: &str, message: &str) {
        let mut kept = self.lock();
        let mut event = kept.messages[&(channel.to_owned(), sorted(message))].clone();
        if kept.channels[channel]["type"] != 1 {
            event["guild_id"] = HOME.into();
        }
        kept.happens("MESSAGE_CREATE", &event);
    }

    /// Someone makes a thread that doesn't begin with a message of the channel.
    pub fn make_thread(&self, channel: &str, name: &str) -> String {
        let mut kept = self.lock();
        let id = kept.new_id();
        kept.make_thread(channel, &id, name);
        id
    }

    /// The same that only people see who are in it, and the bot because someone called it there.
    pub fn make_private_thread(&self, channel: &str, name: &str) -> String {
        let id = self.make_thread(channel, name);
        let mut kept = self.lock();
        kept.channels.get_mut(&id).unwrap()["type"] = 12.into();
        id
    }

    /// Something happens that this one wouldn't do by itself, such as in another server.
    pub fn happens(&self, kind: &str, what: &Value) {
        self.lock().happens(kind, what);
    }

    /// The same from a message.
    pub fn make_thread_from(&self, message: &str, channel: &str) {
        self.lock().make_thread(channel, message, "Thread");
    }

    pub fn message(&self, channel: &str, id: &str) -> Value {
        self.lock().messages[&(channel.to_owned(), sorted(id))].clone()
    }

    /// Someone who may do that writes in a locked thread, which stays as it is.
    pub fn write_locked(&self, by: &str, thread: &str, text: &str) {
        let before = self.lock().channels[thread]["thread_metadata"].clone();
        self.write(by, thread, text);
        let mut kept = self.lock();
        kept.channels.get_mut(thread).unwrap()["thread_metadata"] = before;
    }

    pub fn thread_name(&self, thread: &str) -> String {
        let kept = self.lock();
        kept.channels[thread]["name"].as_str().unwrap().into()
    }

    pub fn archive(&self, thread: &str, is_locked: bool) {
        let mut kept = self.lock();
        let thread = kept.channels.get_mut(thread).unwrap();
        thread["thread_metadata"] = json!({ "archived": true, "locked": is_locked });
    }

    pub fn is_archived(&self, thread: &str) -> bool {
        self.lock().channels[thread]["thread_metadata"]["archived"] == true
    }

    /// Someone uploads a file. Returns it as messages have it.
    pub fn upload(&self, name: &str, contents: &str) -> Value {
        let mut kept = self.lock();
        let id = kept.new_id();
        kept.files.insert(name.into(), contents.into());
        json!({ "id": id, "filename": name, "size": contents.len(), "url": "" })
    }

    pub fn asked_for_files(&self) -> usize {
        self.lock().asked_for_files
    }

    /// Someone presses a button of a message that the bot wrote.
    pub fn press(&self, by: &str, message: &Value, label: &str) {
        let rows = message["components"].as_array().unwrap().iter();
        let mut buttons = rows.flat_map(|row| row["components"].as_array().unwrap());
        let button = buttons.find(|one| one["label"] == label);
        let button = button.unwrap_or_else(|| panic!("no {label}: {message}"));
        let channel = message["channel_id"].as_str().unwrap();
        self.press_in(by, channel, button["custom_id"].as_str().unwrap());
    }

    pub fn press_in(&self, by: &str, channel: &str, button: &str) {
        let mut kept = self.lock();
        let id = kept.new_id();
        let token = format!("click-{id}");
        let click = Click {
            token: token.clone(),
            pressed: Instant::now(),
            is_taken: false,
        };
        kept.clicks.insert(id.clone(), click);
        let place = kept.channels[channel].clone();
        let mut event = json!({
            "id": id, "application_id": APP, "type": 3, "token": token, "channel_id": channel,
            "channel": place, "data": { "component_type": 2, "custom_id": button },
        });
        if place["type"] == 1 {
            event["user"] = user(by);
        } else {
            event["guild_id"] = HOME.into();
            event["member"] = json!({ "user": user(by) });
        }
        kept.happens("INTERACTION_CREATE", &event);
    }

    /// Whether Discord says that each click comes too late.
    pub fn be_late(&self, is_late: bool) {
        self.lock().late_clicks = is_late;
    }

    pub async fn wait_for_whisper(&self, says: &str) {
        self.wait_for(&format!("{says:?} for one person"), |discord| {
            let kept = discord.lock();
            kept.whispers
                .iter()
                .any(|one| one.contains(says))
                .then_some(())
        })
        .await;
    }

    /// Whom the messages of the bot called.
    pub fn called(&self) -> Vec<String> {
        self.lock().called.clone()
    }

    pub fn give_role(&self, who: &str, role: &str) {
        let mut kept = self.lock();
        let member = kept.members.get_mut(who).unwrap();
        member["roles"].as_array_mut().unwrap().push(role.into());
    }

    pub fn take_role(&self, who: &str, role: &str) {
        let mut kept = self.lock();
        let member = kept.members.get_mut(who).unwrap();
        let roles = member["roles"].as_array_mut().unwrap();
        roles.retain(|one| one != role);
    }

    pub fn leave(&self, who: &str) {
        self.lock().members.remove(who);
    }

    /// What a channel changes about what people may do.
    pub fn set_rules(&self, channel: &str, rules: Value) {
        let mut kept = self.lock();
        kept.channels.get_mut(channel).unwrap()["permission_overwrites"] = rules;
    }

    /// Shows the bot nothing of these channels and threads any more.
    pub fn hide(&self, channels: &[&str]) {
        self.lock().hidden = channels.iter().map(|id| (*id).to_owned()).collect();
    }

    /// The servers that the bot is in, with what it may do there.
    pub fn set_homes(&self, homes: &[(&str, &str, u64)]) {
        let one = |(id, name, rights): &(&str, &str, u64)| {
            ((*id).to_owned(), (*name).to_owned(), *rights)
        };
        self.lock().homes = homes.iter().map(one).collect();
    }

    pub const fn needed() -> u64 {
        NEEDED
    }

    pub fn set_reads(&self, reads: bool) {
        self.lock().reads = reads;
    }

    pub fn set_public(&self, is_public: bool) {
        self.lock().is_public = is_public;
    }

    pub fn set_endpoint(&self, endpoint: Option<&str>) {
        self.lock().endpoint = endpoint.map(str::to_owned);
    }

    pub fn set_left(&self, left: u64) {
        self.lock().left = left;
    }

    /// Takes this token no more, or again.
    pub fn revoke(&self, token: &str, is_revoked: bool) {
        let mut kept = self.lock();
        kept.revoked.retain(|one| one != token);
        if is_revoked {
            kept.revoked.push(token.into());
        }
    }

    /// Ends all connections with this number. Their sessions can go on.
    pub fn disconnect(&self, code: u16) {
        for session in self.lock().sessions.values_mut() {
            if let Some(socket) = session.socket.take() {
                _ = socket.send(Sent::Close(code));
            }
        }
    }

    /// The same, but nothing can go on where it was.
    pub fn forget(&self) {
        self.disconnect(4000);
        self.lock().sessions.clear();
    }

    pub fn is_connected(&self) -> bool {
        let kept = self.lock();
        let mut sessions = kept.sessions.values();
        sessions.any(|one| {
            one.socket
                .as_ref()
                .is_some_and(|socket| !socket.is_closed())
        })
    }

    pub async fn wait_until_connected(&self) {
        self.wait_for("a connection", |discord| {
            discord.is_connected().then_some(())
        })
        .await;
    }

    /// How many sessions began, and how many went on.
    pub fn sessions(&self) -> (usize, usize) {
        let kept = self.lock();
        (kept.began, kept.resumed)
    }

    /// How often anything was asked, also for a connection.
    pub fn asked(&self) -> usize {
        self.lock().asked
    }

    /// How often Discord refused something in a way that it counts.
    pub fn counted(&self) -> usize {
        self.lock().counted
    }

    /// How often the bot changed a message.
    pub fn changes(&self) -> usize {
        self.lock().changes
    }

    pub fn be_busy(&self, posts: usize) {
        self.lock().busy = posts;
    }

    /// Lets everyone wait who asks for something with this in its method and path, until it is `None`.
    pub fn hold(&self, path: Option<&'static str>) {
        self.lock().held = path;
    }

    /// Has a problem of its own with everyone who does that.
    pub fn break_down(&self, path: Option<&'static str>) {
        self.lock().broken = path;
    }

    /// Has a problem with the next posts. They may be there anyway.
    pub fn be_unclear(&self, posts: usize, arrive: bool) {
        self.lock().unclear = (posts, arrive);
    }

    pub fn still_unclear(&self) -> usize {
        self.lock().unclear.0
    }

    /// Refuses messages with this in them.
    pub fn dislike(&self, what: Option<&'static str>) {
        self.lock().disliked = what;
    }

    /// What the bot wrote in a thread or a direct message, the oldest first.
    pub fn posts(&self, channel: &str) -> Vec<Value> {
        let kept = self.lock();
        let all = kept.messages.iter();
        let all = all.filter(|((place, _), one)| place == channel && one["author"]["id"] == BOT);
        all.map(|(_, one)| one.clone()).collect()
    }

    fn texts(&self, channel: &str) -> impl Iterator<Item = String> {
        let posts = self.posts(channel).into_iter();
        posts.map(|one| one["content"].as_str().unwrap().to_owned())
    }

    /// What the agents of a thread answered, without the lines that the server adds.
    pub fn answers(&self, channel: &str) -> Vec<String> {
        let answers = self.texts(channel).filter(|text| !text.starts_with(SMALL));
        let answers = answers.map(|text| match text.split_once("\n-# ") {
            Some((answer, _)) => answer.to_owned(),
            None => text,
        });
        answers.collect()
    }

    /// What the messages say that are about the work.
    pub fn states(&self, channel: &str) -> Vec<String> {
        let states = self.texts(channel);
        states.filter(|text| text.starts_with(SMALL)).collect()
    }

    /// Waits until the last message about the work says this.
    pub async fn wait_for_state(&self, channel: &str, says: &str) -> Value {
        let what = format!("{says:?} in {channel}");
        self.wait_for(&what, |discord| {
            let mut posts = discord.posts(channel).into_iter();
            let last = posts.rfind(|one| one["content"].as_str().unwrap().starts_with(SMALL))?;
            last["content"].as_str()?.contains(says).then_some(last)
        })
        .await
    }

    pub async fn wait_for<T>(&self, what: &str, found: impl Fn(&Self) -> Option<T>) -> T {
        let late = Instant::now() + Duration::from_secs(90);
        loop {
            if let Some(found) = found(self) {
                return found;
            }
            if Instant::now() > late {
                let kept = self.lock();
                panic!("{what} didn't come. Discord has {:#?}", kept.messages);
            }
            sleep(Duration::from_millis(50)).await;
        }
    }
}

impl Kept {
    fn new_id(&mut self) -> String {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        let now = u64::try_from(now.as_millis()).unwrap() - FIRST_MOMENT;
        // Never the same one again, and never an earlier one.
        self.clock = (now << 22).max(self.clock + 1);
        self.clock.to_string()
    }

    fn keep(&mut self, channel: &str, message: Value) {
        let id = message["id"].as_str().unwrap().to_owned();
        self.messages.insert((channel.into(), sorted(&id)), message);
        self.channels.get_mut(channel).unwrap()["last_message_id"] = id.into();
    }

    fn make_thread(&mut self, channel: &str, id: &str, name: &str) -> Value {
        let thread = json!({
            "id": id, "name": name, "type": 11, "guild_id": HOME, "parent_id": channel,
            "last_message_id": null, "thread_metadata": { "archived": false, "locked": false },
        });
        self.channels.insert(id.into(), thread.clone());
        self.happens("THREAD_CREATE", &thread);
        thread
    }

    /// Every session hears of it, also later.
    fn happens(&mut self, kind: &str, what: &Value) {
        for session in self.sessions.values_mut() {
            session.happens(kind, what.clone());
        }
    }

    /// Everything about the server, for a session that begins.
    fn home(&self) -> Value {
        let is_thread = |one: &&Value| one["thread_metadata"].is_object();
        let of_home = self.channels.values().filter(|one| one["type"] != 1);
        let (threads, channels): (Vec<_>, Vec<_>) = of_home.partition(is_thread);
        let threads = threads.into_iter();
        let threads = threads.filter(|one| one["thread_metadata"]["archived"] != true);
        json!({
            "id": HOME, "name": "Example", "owner_id": OWNER, "roles": self.roles,
            "channels": channels, "threads": threads.collect::<Vec<_>>(),
            "members": [self.members[BOT]], "member_count": self.members.len(),
        })
    }

    fn is_hidden(&self, channel: &Value) -> bool {
        channel["id"] == HIDDEN || self.hidden.iter().any(|id| channel["id"] == **id)
    }

    /// As the bot reads it.
    fn shown(&mut self, message: &Value) -> Value {
        let mut message = message.clone();
        if !self.reads && message["author"]["id"] != BOT {
            message["content"] = "".into();
        }
        let sign = |kept: &mut Self, file: &mut Value| {
            let name = file["filename"].as_str().unwrap().to_owned();
            let sign = kept.new_id();
            file["url"] = format!("http://{}/files/{sign}/{name}", kept.address).into();
            kept.signs.insert(name, sign);
        };
        for file in message["attachments"].as_array_mut().into_iter().flatten() {
            sign(self, file);
        }
        let passed_on = message["message_snapshots"].as_array_mut();
        for one in passed_on.into_iter().flatten() {
            let files = one["message"]["attachments"].as_array_mut();
            files
                .into_iter()
                .flatten()
                .for_each(|file| sign(self, file));
        }
        message
    }
}

impl Session {
    fn happens(&mut self, kind: &str, what: Value) {
        self.events.push((kind.into(), what));
        self.send(self.events.len());
    }

    /// Sends one of them, counted from 1.
    fn send(&self, number: usize) {
        let (kind, what) = &self.events[number - 1];
        let frame = json!({ "op": 0, "s": number, "t": kind, "d": what });
        if let Some(socket) = &self.socket {
            _ = socket.send(Sent::Frame(frame));
        }
    }
}

/// What Discord says when it refuses something, with its own number.
fn refuse(status: u16, code: u32) -> Response {
    let answer = json!({ "code": code, "message": "No" });
    (StatusCode::from_u16(status).unwrap(), Json(answer)).into_response()
}

async fn file(
    State(kept): Shared,
    Path((sign, name)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<String, StatusCode> {
    assert!(
        !headers.contains_key("authorization"),
        "no token belongs there"
    );
    if name.starts_with("broken") {
        return Err(StatusCode::BAD_GATEWAY);
    }
    let mut kept = kept.lock().unwrap();
    kept.asked_for_files += 1;
    if kept.signs.get(&name) != Some(&sign) {
        return Err(StatusCode::NOT_FOUND);
    }
    kept.files.get(&name).cloned().ok_or(StatusCode::NOT_FOUND)
}

/// The fields of a message, and its file if it has one.
fn read_message(headers: &HeaderMap, body: &Bytes) -> (Value, Option<Value>) {
    let kind = headers["content-type"].to_str().unwrap();
    if kind == "application/json" {
        return (serde_json::from_slice(body).unwrap(), None);
    }
    let border = kind.strip_prefix("multipart/form-data; boundary=").unwrap();
    let body = std::str::from_utf8(body).unwrap();
    assert!(body.ends_with(&format!("\r\n--{border}--\r\n")));
    let (mut fields, mut file) = (None, None);
    for part in body.split(&format!("--{border}\r\n")).skip(1) {
        let (about, rest) = part.split_once("\r\n\r\n").unwrap();
        let contents = rest.split(&format!("\r\n--{border}--")).next().unwrap();
        let contents = contents.strip_suffix("\r\n").unwrap_or(contents);
        if about.contains("name=\"payload_json\"") {
            fields = Some(serde_json::from_str(contents).unwrap());
        } else {
            assert!(about.contains("name=\"files[0]\""), "{about}");
            let name = about.split("filename=\"").nth(1).unwrap();
            let name = name.split('"').next().unwrap();
            file = Some(json!({ "filename": name, "contents": contents }));
        }
    }
    (fields.unwrap(), file)
}

/// Whom a message calls. Discord calls everyone in a text, unless the message says whom it may call.
fn check(message: &Value) -> Vec<String> {
    let text = message["content"].as_str().unwrap();
    assert!(text.chars().count() <= 2_000, "too long: {text}");
    assert!(!text.trim().is_empty(), "empty");
    let may = &message["allowed_mentions"];
    assert_eq!(may["parse"], json!([]), "it could call someone: {message}");
    let people = may["users"].as_array().into_iter().flatten();
    let people = people.map(|id| id.as_str().unwrap().to_owned());
    let people = people.filter(|id| text.contains(&format!("<@{id}>")));
    let rows = message["components"].as_array().into_iter().flatten();
    for button in rows.flat_map(|row| row["components"].as_array().unwrap()) {
        assert!(button["custom_id"].as_str().unwrap().len() <= 100);
    }
    people.collect()
}

async fn answer(
    State(shared): Shared,
    method: Method,
    Path(path): Path<String>,
    Query(fields): Query<HashMap<String, String>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let agent = headers["user-agent"].to_str().unwrap();
    assert!(agent.starts_with("DiscordBot ("), "{agent}");
    let asked = format!("{method} {path}");
    while (shared.lock().unwrap().held).is_some_and(|held| asked.contains(held)) {
        sleep(Duration::from_millis(50)).await;
    }
    let mut kept = shared.lock().unwrap();
    let kept = &mut *kept;
    let parts: Vec<&str> = path.split('/').collect();
    let parts = parts.as_slice();
    if (kept.broken).is_some_and(|broken| path.contains(broken)) {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    }
    // These two need no token.
    match parts {
        ["interactions", id, token, "callback"] => {
            assert!(!headers.contains_key("authorization"));
            let is_late = kept.late_clicks;
            let click = kept.clicks.get_mut(*id).unwrap();
            assert_eq!(click.token, *token);
            if is_late || click.pressed.elapsed() > Duration::from_secs(3) {
                return refuse(404, 10062);
            }
            if std::mem::replace(&mut click.is_taken, true) {
                return refuse(400, 40060);
            }
            let answer: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(answer, json!({ "type": 6 }));
            return StatusCode::NO_CONTENT.into_response();
        }
        ["webhooks", app, token] => {
            assert!(!headers.contains_key("authorization") && *app == APP);
            let is_known = |one: &Click| one.token == *token && one.is_taken;
            assert!(kept.clicks.values().any(is_known), "answers no click");
            let (message, _) = read_message(&headers, &body);
            assert!(check(&message).is_empty());
            assert_eq!(message["flags"].as_u64().unwrap() & 64, 64, "others see it");
            let text = message["content"].as_str().unwrap().to_owned();
            kept.whispers.push(text);
            return Json(json!({ "id": kept.new_id() })).into_response();
        }
        _ => {}
    }
    kept.asked += 1;
    let token = headers["authorization"].to_str().unwrap();
    let token = token.strip_prefix("Bot ").unwrap();
    let is_known = [TOKEN, SECOND_TOKEN].contains(&token);
    if !is_known || kept.revoked.iter().any(|one| one == token) {
        kept.counted += 1;
        return refuse(401, 0);
    }
    let get = method == Method::GET;
    let field = |name: &str| fields.get(name).cloned().unwrap_or_default();
    // What the bot can't see.
    if let ["channels", id, ..] = parts {
        match kept.channels.get(*id) {
            None => return refuse(404, 10003),
            Some(channel) if kept.is_hidden(channel) => {
                kept.counted += 1;
                return refuse(403, 50001);
            }
            Some(_) => {}
        }
    }
    let answer = match parts {
        ["users", "@me"] if get => user(BOT),
        ["applications", "@me"] if get => json!({
            "id": APP, "name": "Fern", "bot_public": kept.is_public,
            "flags": if kept.reads { 1 << 19 } else { 0 },
            "interactions_endpoint_url": kept.endpoint,
        }),
        ["users", "@me", "guilds"] if get => {
            let homes = kept.homes.iter();
            let homes = homes.map(|(id, name, rights)| {
                json!({ "id": id, "name": name, "permissions": rights.to_string() })
            });
            homes.collect()
        }
        ["users", id] if get => user(id),
        ["gateway", "bot"] if get => json!({
            "url": format!("ws://{}", kept.address), "shards": 1,
            "session_start_limit": {
                "total": 1000, "remaining": kept.left, "reset_after": 60_000, "max_concurrency": 1,
            },
        }),
        ["guilds", HOME] if get => {
            let mut home = kept.home();
            home["features"] = json!([]);
            home["approximate_member_count"] = 1_200.into();
            home
        }
        ["guilds", HOME, "channels"] if get => {
            let channels = kept.home()["channels"].take();
            // Without those that it can't see.
            let all = channels.as_array().unwrap().iter();
            all.filter(|one| !kept.is_hidden(one)).cloned().collect()
        }
        ["guilds", HOME, "roles"] if get => json!(kept.roles),
        ["guilds", HOME, "roles", "member-counts"] if get => {
            json!({ TEAM: 12, SUPPORT: 1, OWN_ROLE: 1 })
        }
        ["guilds", HOME, "members", "search"] if get => {
            let query = field("query").to_lowercase();
            let found = kept.members.values().filter(|one| {
                let name = one["user"]["username"].as_str().unwrap();
                !query.is_empty() && name.starts_with(&query)
            });
            found.cloned().collect()
        }
        ["guilds", HOME, "members", id] if get => match kept.members.get(*id) {
            Some(member) => member.clone(),
            None => return refuse(404, 10007),
        },
        ["channels", id] if get => kept.channels[*id].clone(),
        ["channels", id] if method == Method::PATCH => {
            let change: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(change, json!({ "archived": false }));
            let thread = kept.channels.get_mut(*id).unwrap();
            if thread["thread_metadata"]["locked"] == true {
                kept.counted += 1;
                return refuse(403, 50013);
            }
            thread["thread_metadata"]["archived"] = false.into();
            thread.clone()
        }
        ["channels", id, "messages"] if get => {
            let count: usize = field("limit").parse().unwrap();
            assert!((1..=100).contains(&count));
            let of = |((place, _), _): &(&(String, String), &Value)| place == id;
            let all = kept.messages.iter().filter(of);
            let mut all: Vec<(String, Value)> = all
                .map(|((_, at), one)| (at.clone(), one.clone()))
                .collect();
            if fields.contains_key("after") {
                let after = sorted(&field("after"));
                all.retain(|(at, _)| *at > after);
                all.truncate(count);
            } else {
                let before = fields.get("before").map(|before| sorted(before));
                all.retain(|(at, _)| before.as_ref().is_none_or(|before| at < before));
                all.drain(..all.len().saturating_sub(count));
            }
            // The newest first, whatever was asked for.
            let all = all.iter().rev().map(|(_, one)| kept.shown(one));
            all.collect()
        }
        ["channels", channel, "messages", id] if get => {
            let key = ((*channel).to_owned(), sorted(id));
            match kept.messages.get(&key).cloned() {
                Some(message) => kept.shown(&message),
                None => return refuse(404, 10008),
            }
        }
        ["channels", channel, "messages", id, "threads"] if method == Method::POST => {
            let new: Value = serde_json::from_slice(&body).unwrap();
            let name = new["name"].as_str().unwrap();
            assert!((1..=100).contains(&name.chars().count()), "{name:?}");
            if kept.channels.contains_key(*id) {
                return refuse(400, 160004);
            }
            if !kept
                .messages
                .contains_key(&((*channel).to_owned(), sorted(id)))
            {
                return refuse(404, 10008);
            }
            kept.make_thread(channel, id, name)
        }
        ["channels", channel, "messages"] if method == Method::POST => {
            return post(kept, channel, &headers, &body);
        }
        ["channels", channel, "messages", id] if method == Method::PATCH => {
            let (change, _) = read_message(&headers, &body);
            let called = check(&change);
            kept.called.extend(called);
            if kept.channels[*channel]["thread_metadata"]["archived"] == true {
                return refuse(400, 50083);
            }
            kept.changes += 1;
            let key = ((*channel).to_owned(), sorted(id));
            let Some(message) = kept.messages.get_mut(&key) else {
                return refuse(404, 10008);
            };
            assert_eq!(message["author"]["id"], BOT, "only its own");
            message["content"] = change["content"].clone();
            // What isn't there stays.
            if change["components"].is_array() {
                message["components"] = change["components"].clone();
            }
            message.clone()
        }
        _ => panic!("nobody asks Discord for {method} {path}"),
    };
    Json(answer).into_response()
}

fn post(kept: &mut Kept, channel: &str, headers: &HeaderMap, body: &Bytes) -> Response {
    if kept.busy > 0 {
        kept.busy -= 1;
        kept.counted += 1;
        let limits = [("retry-after", "1"), ("x-ratelimit-scope", "user")];
        return (StatusCode::TOO_MANY_REQUESTS, limits).into_response();
    }
    let has_problem = StatusCode::INTERNAL_SERVER_ERROR.into_response();
    if kept.unclear.0 > 0 && !kept.unclear.1 {
        kept.unclear.0 -= 1;
        return has_problem;
    }
    let (message, file) = read_message(headers, body);
    let called = check(&message);
    let text = message["content"].as_str().unwrap();
    if (kept.disliked).is_some_and(|what| text.contains(what)) {
        return refuse(400, 200000);
    }
    assert_eq!(message["flags"].as_u64().unwrap() & 4, 4, "it shows links");
    if kept.channels[channel]["thread_metadata"]["locked"] == true {
        return refuse(400, 160005);
    }
    let nonce = message["nonce"].as_str().unwrap().to_owned();
    assert!(nonce.len() <= 25 && message["enforce_nonce"] == true);
    if let Some(id) = kept.nonces.get(&nonce) {
        let before = &kept.messages[&(channel.to_owned(), sorted(id))];
        return Json(before.clone()).into_response();
    }
    let id = kept.new_id();
    kept.nonces.insert(nonce, id.clone());
    kept.called.extend(called);
    let mut new = json!({
        "id": id, "channel_id": channel, "type": 0, "content": text, "author": user(BOT),
        "components": message["components"], "mentions": [], "mention_roles": [],
        "attachments": [], "file": file,
    });
    if new["components"].is_null() {
        new["components"] = json!([]);
    }
    kept.keep(channel, new.clone());
    if kept.channels[channel]["thread_metadata"].is_object() {
        let thread = kept.channels.get_mut(channel).unwrap();
        thread["thread_metadata"]["archived"] = false.into();
    }
    // The bot hears itself too.
    let mut event = new.clone();
    if kept.channels[channel]["type"] != 1 {
        event["guild_id"] = HOME.into();
    }
    kept.happens("MESSAGE_CREATE", &event);
    if kept.unclear.0 > 0 {
        kept.unclear.0 -= 1;
        return has_problem;
    }
    Json(new).into_response()
}

async fn connect(
    State(kept): Shared,
    Query(fields): Query<HashMap<String, String>>,
    socket: WebSocketUpgrade,
) -> Response {
    assert_eq!((&*fields["v"], &*fields["encoding"]), ("10", "json"));
    socket.on_upgrade(move |socket| async move {
        _ = serve(socket, kept).await;
    })
}

async fn close(socket: &mut WebSocket, code: u16) -> Option<()> {
    let why = CloseFrame {
        code,
        reason: "".into(),
    };
    socket.send(Message::Close(Some(why))).await.ok()
}

/// Ends with the connection.
async fn serve(mut socket: WebSocket, kept: Arc<Mutex<Kept>>) -> Option<()> {
    let hello = json!({ "op": 10, "d": { "heartbeat_interval": 1_000 } });
    socket.send(Message::text(hello.to_string())).await.ok()?;
    let (sends, mut sent) = mpsc::unbounded_channel();
    loop {
        let heard = tokio::select! {
            next = sent.recv() => {
                match next? {
                    Sent::Frame(frame) => socket.send(Message::text(frame.to_string())).await.ok()?,
                    Sent::Close(code) => return close(&mut socket, code).await,
                }
                continue;
            }
            heard = socket.recv() => heard?.ok()?,
        };
        let heard: Value = match heard {
            Message::Text(text) => serde_json::from_str(&text).unwrap(),
            Message::Close(why) => {
                // With these, nothing could go on.
                assert!(why.is_none_or(|why| ![1000, 1001].contains(&why.code)));
                return None;
            }
            _ => continue,
        };
        let about = &heard["d"];
        let code = {
            let mut kept = kept.lock().unwrap();
            let kept = &mut *kept;
            let token = about["token"].as_str().unwrap_or_default();
            let is_revoked = kept.revoked.iter().any(|one| one == token);
            let is_sign_in = heard["op"] == 2 || heard["op"] == 6;
            if is_sign_in {
                kept.asked += 1;
            }
            match heard["op"].as_u64().unwrap() {
                1 => {
                    _ = sends.send(Sent::Frame(json!({ "op": 11 })));
                    None
                }
                _ if is_revoked => Some(4004),
                2 => {
                    kept.began += 1;
                    let intents = about["intents"].as_u64().unwrap();
                    assert_eq!(intents, 1 | 1 << 9 | 1 << 12 | 1 << 15);
                    if kept.reads {
                        let id = format!("session-{}", kept.new_id());
                        let mut session = Session {
                            events: Vec::new(),
                            socket: Some(sends.clone()),
                        };
                        let address = format!("ws://{}", kept.address);
                        session.happens(
                            "READY",
                            json!({ "session_id": id, "resume_gateway_url": address }),
                        );
                        session.happens("GUILD_CREATE", kept.home());
                        kept.sessions.insert(id, session);
                        None
                    } else {
                        Some(4014)
                    }
                }
                6 => {
                    let id = about["session_id"].as_str().unwrap();
                    match kept.sessions.get_mut(id) {
                        Some(session) => {
                            kept.resumed += 1;
                            session.socket = Some(sends.clone());
                            let from = usize::try_from(about["seq"].as_u64().unwrap()).unwrap();
                            for number in from + 1..=session.events.len() {
                                session.send(number);
                            }
                            session.happens("RESUMED", json!({}));
                        }
                        None => _ = sends.send(Sent::Frame(json!({ "op": 9, "d": false }))),
                    }
                    None
                }
                other => panic!("nobody says {other} to Discord"),
            }
        };
        if let Some(code) = code {
            return close(&mut socket, code).await;
        }
    }
}
