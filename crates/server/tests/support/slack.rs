//! Stands in for Slack, written from its documentation. It keeps what bots post, checks what Slack would refuse,
//! and sends what people do through a WebSocket. Two bots have an app there.

use std::{
    collections::{BTreeMap, HashMap},
    sync::{Arc, Mutex, MutexGuard},
};

use axum::{
    Json, Router,
    extract::{
        Path, Query, State,
        ws::{Message, WebSocket, WebSocketUpgrade},
    },
    http::{HeaderMap, StatusCode},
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

/// The setting that has a build for tests use this as Slack.
pub const SETTING: &str = "SWARM_TEST_SLACK";
pub const APP_TOKEN: &str = "xapp-1-planted-app-token";
pub const BOT_TOKEN: &str = "xoxb-planted-bot-token";
pub const SECOND_APP_TOKEN: &str = "xapp-2-planted-app-token";
pub const SECOND_BOT_TOKEN: &str = "xoxb-planted-second-token";
/// Of another workspace, and of a person.
pub const OTHER_TOKEN: &str = "xoxb-other-workspace";
pub const PERSONS_TOKEN: &str = "xoxb-of-a-person";
pub const BOT: &str = "UBOT";
pub const SECOND: &str = "USECOND";
pub const RILEY: &str = "URILEY";
pub const ALEX: &str = "UALEX";
pub const GUEST: &str = "UGUEST";
/// From another workspace.
pub const STRANGER: &str = "USTRANGER";
pub const GENERAL: &str = "CGENERAL";
pub const OTHERS: &str = "COTHERS";
/// Only Riley and the first bot read this.
pub const DIRECT: &str = "DRILEY";
const TEAM: &str = "TSWARM";
/// The tokens of each bot.
const APPS: [(&str, &str, &str); 2] = [
    (APP_TOKEN, BOT_TOKEN, BOT),
    (SECOND_APP_TOKEN, SECOND_BOT_TOKEN, SECOND),
];

#[derive(Default)]
struct Kept {
    address: String,
    members: HashMap<String, Vec<String>>,
    shared: Vec<String>,
    /// By channel and time, so they are in order.
    messages: BTreeMap<(String, String), Value>,
    /// How often each was changed.
    changes: usize,
    clock: u64,
    /// Of each bot.
    sockets: HashMap<String, Vec<mpsc::UnboundedSender<Value>>>,
    /// Which envelopes the server said it has.
    acknowledged: Vec<String>,
    opened: usize,
    /// How many of the next posts Slack is too busy for.
    busy: usize,
    /// Answers to this wait.
    held: Option<&'static str>,
    /// Whoever asks for this only hears that Slack has a problem.
    broken: Option<&'static str>,
    /// The same for this many of the next posts, and whether they still arrive.
    unclear: (usize, bool),
    /// It refuses new messages with this in them.
    disliked: Option<&'static str>,
    /// Whether it takes no bot token any more.
    is_revoked: bool,
    /// Which people are guests, besides those who always are.
    guests: Vec<String>,
    /// What only one person saw, and who.
    whispers: Vec<(String, String)>,
    /// What people uploaded, by name.
    files: HashMap<String, String>,
    /// How often the bot asked for one.
    asked_for_files: usize,
    /// Each person that someone asked about, every time.
    asked_about: Vec<String>,
}

#[derive(Clone)]
pub struct Slack {
    /// Which of the bots everything here is about.
    bot: &'static str,
    kept: Arc<Mutex<Kept>>,
    pub address: String,
    _tasks: Arc<JoinSet<()>>,
}

type Shared = State<Arc<Mutex<Kept>>>;

impl Slack {
    pub async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let members = |all: &[&str]| all.iter().map(|one| (*one).into()).collect();
        let kept = Arc::new(Mutex::new(Kept {
            address: address.clone(),
            members: HashMap::from([
                (GENERAL.into(), members(&[BOT, RILEY, ALEX])),
                (OTHERS.into(), members(&[BOT, RILEY, ALEX])),
                (DIRECT.into(), members(&[BOT, RILEY])),
            ]),
            ..Kept::default()
        }));
        let app = Router::new()
            .route("/api/{method}", any(answer))
            .route("/files/{name}", get(file))
            .route("/socket/{bot}", get(connect))
            .with_state(kept.clone());
        let mut tasks = JoinSet::new();
        tasks.spawn(async { axum::serve(listener, app).await.unwrap() });
        Self {
            bot: BOT,
            kept,
            address: format!("http://{address}/api/"),
            _tasks: Arc::new(tasks),
        }
    }

    /// The same Slack, for the other bot.
    pub fn second(&self) -> Self {
        Self {
            bot: SECOND,
            ..self.clone()
        }
    }

    fn lock(&self) -> MutexGuard<'_, Kept> {
        self.kept.lock().unwrap()
    }

    /// Someone writes something. Returns its time.
    pub fn write(&self, by: &str, channel: &str, thread: Option<&str>, text: &str) -> String {
        self.attach(by, channel, thread, text, &[])
    }

    /// The same with files.
    pub fn attach(
        &self,
        by: &str,
        channel: &str,
        thread: Option<&str>,
        text: &str,
        files: &[Value],
    ) -> String {
        let mut kept = self.lock();
        let at = kept.now();
        let mut message = json!({ "type": "message", "user": by, "text": text, "ts": at });
        if let Some(thread) = thread {
            message["thread_ts"] = thread.into();
        }
        if !files.is_empty() {
            message["subtype"] = "file_share".into();
            message["files"] = files.into();
        }
        let key = (channel.to_owned(), at.clone());
        kept.messages.insert(key, message);
        drop(kept);
        self.tell(channel, &at);
        at
    }

    /// Someone uploads a file. Returns it as messages have it.
    pub fn upload(&self, name: &str, contents: &str) -> Value {
        let mut kept = self.lock();
        let address = format!("http://{}/files/{name}", kept.address);
        kept.files.insert(name.into(), contents.into());
        json!({
            "id": "F1", "name": name, "mode": "hosted", "size": contents.len(),
            "url_private_download": address,
        })
    }

    /// How often the bot asked for a file.
    pub fn asked_for_files(&self) -> usize {
        self.lock().asked_for_files
    }

    /// Slack says that something was written, which it may do more than once.
    pub fn tell(&self, channel: &str, at: &str) {
        let key = (channel.to_owned(), at.to_owned());
        let mut event = self.lock().messages[&key].clone();
        event["channel"] = channel.into();
        let is_direct = channel.starts_with('D');
        event["channel_type"] = if is_direct { "im" } else { "channel" }.into();
        self.happens(event);
    }

    /// Every bot in the channel hears of it.
    fn happens(&self, event: Value) {
        let members = self.lock().members[event["channel"].as_str().unwrap()].clone();
        for (_, _, bot) in APPS {
            if members.iter().any(|one| one == bot) {
                let payload = json!({ "team_id": TEAM, "event": event });
                self.send(bot, "events_api", payload);
            }
        }
    }

    fn send(&self, bot: &str, kind: &str, payload: Value) {
        let mut kept = self.lock();
        let id = format!("envelope-{}", kept.now());
        let envelope = json!({ "envelope_id": id, "type": kind, "payload": payload });
        // Any of them may get it.
        let sockets = kept.sockets.entry(bot.into()).or_default();
        sockets.retain(|socket| !socket.is_closed());
        let socket = sockets.last().expect("the server isn't connected");
        socket.send(envelope).unwrap();
    }

    /// Someone presses the button of a message.
    pub fn press(&self, by: &str, channel: &str, message: &Value) {
        let buttons = message["blocks"].as_array().unwrap().iter();
        let button = buttons.filter_map(|block| block["elements"].get(0));
        let button = button.clone().find(|one| one["type"] == "button");
        let button = button.unwrap_or_else(|| panic!("no button: {message}"));
        self.press_as(by, channel, button);
    }

    /// The same for one of several buttons.
    pub fn choose(&self, by: &str, channel: &str, message: &Value, label: &str) {
        let blocks = message["blocks"].as_array().unwrap().iter();
        let mut elements = blocks
            .filter_map(|block| block["elements"].as_array())
            .flatten();
        let button = elements.find(|one| one["type"] == "button" && one["text"]["text"] == label);
        let button = button.unwrap_or_else(|| panic!("no {label}: {message}"));
        self.press_in(by, channel, &message["thread_ts"], button);
    }

    /// Waits until only this person read something with these words.
    pub async fn wait_for_whisper(&self, to: &str, says: &str) {
        self.wait_for(&format!("{says:?} for {to}"), |slack| {
            let kept = slack.lock();
            let mut all = kept.whispers.iter();
            all.any(|(who, text)| who == to && text.contains(says))
                .then_some(())
        })
        .await;
    }

    /// In some other message.
    pub fn press_as(&self, by: &str, channel: &str, button: &Value) {
        self.press_in(by, channel, &json!("1600000000.000001"), button);
    }

    fn press_in(&self, by: &str, channel: &str, thread: &Value, button: &Value) {
        let payload = json!({
            "type": "block_actions", "team": { "id": TEAM }, "user": { "id": by },
            "channel": { "id": channel }, "actions": [button],
            "message": { "thread_ts": thread },
        });
        self.send(self.bot, "interactive", payload);
    }

    pub fn join(&self, who: &str, channel: &str) {
        let mut kept = self.lock();
        kept.members.get_mut(channel).unwrap().push(who.to_owned());
    }

    pub fn leave(&self, who: &str, channel: &str) {
        let mut kept = self.lock();
        let members = kept.members.get_mut(channel).unwrap();
        members.retain(|one| one != who);
    }

    /// Someone in the workspace becomes a guest there.
    pub fn restrict(&self, who: &str) {
        self.lock().guests.push(who.into());
    }

    pub fn share(&self, channel: &str) {
        self.lock().shared.push(channel.into());
    }

    /// What the next posts get instead of an answer.
    pub fn be_busy(&self, posts: usize) {
        self.lock().busy = posts;
    }

    /// Lets everyone who asks for this wait until it is `None`.
    pub fn hold(&self, method: Option<&'static str>) {
        self.lock().held = method;
    }

    /// Has a problem of its own with everyone who asks for this, until it is `None`.
    pub fn break_down(&self, method: Option<&'static str>) {
        self.lock().broken = method;
    }

    /// Has a problem with the next posts. They may be there anyway.
    pub fn be_unclear(&self, posts: usize, arrive: bool) {
        self.lock().unclear = (posts, arrive);
    }

    /// How many of those are still to come.
    pub fn still_unclear(&self) -> usize {
        self.lock().unclear.0
    }

    /// Refuses new messages with this in them, until it is `None`.
    pub fn dislike(&self, what: Option<&'static str>) {
        self.lock().disliked = what;
    }

    pub fn revoke(&self, is_revoked: bool) {
        self.lock().is_revoked = is_revoked;
    }

    /// So many that nobody asks for them one by one.
    pub fn crowd(&self, channel: &str) {
        let mut kept = self.lock();
        let members = kept.members.get_mut(channel).unwrap();
        members.extend((0..30).map(|number| format!("U{number:03}")));
    }

    /// Ends every connection, after it asks for the next one like Slack does.
    pub async fn renew(&self) {
        let before = self.opened();
        for socket in &self.lock().sockets[self.bot] {
            _ = socket.send(json!({ "type": "disconnect", "reason": "refresh_requested" }));
        }
        self.wait_until_connected(before + 1).await;
        let mut kept = self.lock();
        let sockets = kept.sockets.get_mut(self.bot).unwrap();
        // The others close.
        *sockets = Vec::from_iter(sockets.pop());
    }

    /// Whether the server holds a connection for this bot right now.
    pub fn is_connected(&self) -> bool {
        let kept = self.lock();
        let mut sockets = kept.sockets.get(self.bot).into_iter().flatten();
        sockets.any(|socket| !socket.is_closed())
    }

    pub fn opened(&self) -> usize {
        self.lock().opened
    }

    pub async fn wait_until_connected(&self, times: usize) {
        self.wait_for("a connection", |slack| {
            (slack.opened() >= times).then_some(())
        })
        .await;
    }

    pub fn asked_about(&self) -> Vec<String> {
        self.lock().asked_about.clone()
    }

    pub fn acknowledged(&self) -> usize {
        self.lock().acknowledged.len()
    }

    /// What this bot wrote in a thread, the oldest first.
    pub fn posts(&self, channel: &str, thread: &str) -> Vec<Value> {
        let kept = self.lock();
        let all = kept.messages.iter();
        let all = all.filter(|((where_to, _), one)| {
            where_to == channel && one["thread_ts"] == thread && one["user"] == self.bot
        });
        all.map(|(_, one)| one.clone()).collect()
    }

    /// What the agents of a thread answered.
    pub fn answers(&self, channel: &str, thread: &str) -> Vec<String> {
        let posts = self.posts(channel, thread).into_iter();
        posts
            .filter_map(|one| Some(one["blocks"][0]["text"].as_str()?.to_owned()))
            .collect()
    }

    /// What the messages say that are about the work.
    pub fn states(&self, channel: &str, thread: &str) -> Vec<String> {
        let posts = self.posts(channel, thread).into_iter();
        let states = posts.filter(|one| one["blocks"][0]["block_id"] == "swarm-status");
        states
            .map(|one| one["text"].as_str().unwrap().to_owned())
            .collect()
    }

    /// Waits until the last message about the work says this.
    pub async fn wait_for_state(&self, channel: &str, thread: &str, says: &str) -> Value {
        let what = format!("{says:?} in {thread}");
        self.wait_for(&what, |slack| {
            let posts = slack.posts(channel, thread).into_iter();
            let mut states = posts.filter(|one| one["blocks"][0]["block_id"] == "swarm-status");
            let last = states.next_back()?;
            last["text"].as_str()?.contains(says).then_some(last)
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
                panic!("{what} didn't come. Slack has {:#?}", kept.messages);
            }
            sleep(Duration::from_millis(50)).await;
        }
    }

    pub fn has(&self, text: &str) -> bool {
        let kept = self.lock();
        kept.messages
            .values()
            .any(|one| one.to_string().contains(text))
    }
}

impl Kept {
    fn now(&mut self) -> String {
        self.clock += 1;
        format!("1700000000.{:06}", self.clock)
    }

    fn channel(&self, id: &str, bot: &str) -> Value {
        let name = id.trim_start_matches('C').to_lowercase();
        let is_member = self.members[id].iter().any(|one| one == bot);
        json!({
            "id": id, "name": name, "is_member": is_member, "is_archived": false,
            "is_ext_shared": self.shared.iter().any(|one| one == id),
        })
    }

    fn user(&self, id: &str) -> Value {
        let is_bot = id == BOT || id == SECOND;
        let is_guest = id == GUEST || self.guests.iter().any(|one| one == id);
        json!({
            "id": id, "team_id": if id == STRANGER { "TOTHER" } else { TEAM },
            "name": id.to_lowercase(), "is_bot": is_bot,
            "is_restricted": is_guest,
            "profile": { "display_name": id.trim_start_matches('U'), "real_name": "" },
        })
    }
}

async fn file(
    State(kept): Shared,
    Path(name): Path<String>,
    headers: HeaderMap,
) -> Result<String, StatusCode> {
    if headers["authorization"] != format!("Bearer {BOT_TOKEN}") {
        return Err(StatusCode::FORBIDDEN);
    }
    if name.starts_with("broken") {
        return Err(StatusCode::BAD_GATEWAY);
    }
    let mut kept = kept.lock().unwrap();
    kept.asked_for_files += 1;
    kept.files.get(&name).cloned().ok_or(StatusCode::NOT_FOUND)
}

async fn answer(
    State(kept): Shared,
    Path(method): Path<String>,
    Query(mut fields): Query<HashMap<String, String>>,
    headers: HeaderMap,
    body: String,
) -> Response {
    let token = headers["authorization"].to_str().unwrap();
    let token = token.strip_prefix("Bearer ").unwrap();
    let body: Value = serde_json::from_str(&body).unwrap_or_default();
    while kept.lock().unwrap().held == Some(&*method) {
        sleep(Duration::from_millis(50)).await;
    }
    let mut kept = kept.lock().unwrap();
    let refuse = |why: &str| Json(json!({ "ok": false, "error": why })).into_response();
    let is_app = method == "apps.connections.open";
    let mut apps = APPS.into_iter();
    let bot = match apps.find(|(app, bot, _)| token == if is_app { *app } else { *bot }) {
        Some((_, _, bot)) => bot,
        None if !is_app && [OTHER_TOKEN, PERSONS_TOKEN].contains(&token) => BOT,
        None => return refuse("invalid_auth"),
    };
    if !is_app && kept.is_revoked {
        return refuse("token_revoked");
    }
    let has_problem = StatusCode::INTERNAL_SERVER_ERROR;
    if kept.broken == Some(&*method) {
        return has_problem.into_response();
    }
    let mut field = |name: &str| fields.remove(name).unwrap_or_default();
    let (channel, now) = (field("channel"), kept.now());
    let mut answer = match method.as_str() {
        "apps.connections.open" => json!({ "url": format!("ws://{}/socket/{bot}", kept.address) }),
        "auth.test" => {
            let team = if token == OTHER_TOKEN { "TOTHER" } else { TEAM };
            let mut answer = json!({ "team_id": team, "team": "Example", "user_id": bot });
            if token != PERSONS_TOKEN {
                answer["bot_id"] = format!("B{bot}").into();
            }
            answer
        }
        "bots.info" => {
            assert_eq!(field("bot"), format!("B{bot}"));
            json!({ "bot": { "id": format!("B{bot}"), "app_id": format!("A{bot}") } })
        }
        "users.conversations" => {
            let mut all: Vec<&String> = kept.members.keys().collect();
            all.retain(|id| id.starts_with('C'));
            all.sort();
            let all = all.into_iter().map(|id| kept.channel(id, bot));
            let all: Vec<Value> = all.collect();
            json!({ "channels": all })
        }
        "conversations.info" if !kept.members.contains_key(&channel) => {
            return refuse("channel_not_found");
        }
        "conversations.info" => json!({ "channel": kept.channel(&channel, bot) }),
        // In pages, like for a channel with many.
        "conversations.members" => {
            let all = &kept.members[&channel];
            let from: usize = field("cursor").parse().unwrap_or(0);
            let next = (from + 2 < all.len()).then(|| (from + 2).to_string());
            let page: Vec<_> = all.iter().skip(from).take(2).collect();
            json!({
                "members": page,
                "response_metadata": { "next_cursor": next.unwrap_or_default() },
            })
        }
        "users.list" => {
            let mut all: Vec<&String> = kept.members.values().flatten().collect();
            all.sort();
            all.dedup();
            let all: Vec<_> = all.into_iter().map(|id| kept.user(id)).collect();
            json!({ "members": all })
        }
        "users.info" => {
            let id = field("user");
            kept.asked_about.push(id.clone());
            if id.starts_with("UNOBODY") {
                return refuse("user_not_found");
            }
            json!({ "user": kept.user(&id) })
        }
        "conversations.replies" => {
            let thread = field("ts");
            let all = kept.messages.iter();
            let all = all.filter(|((where_to, at), one)| {
                *where_to == channel && (*at == thread || one["thread_ts"] == thread.as_str())
            });
            let all: Vec<_> = all.map(|(_, one)| one).collect();
            json!({ "messages": all })
        }
        "chat.getPermalink" => {
            let (channel, message) = (field("channel"), field("message_ts").replace('.', ""));
            json!({ "permalink": format!("https://swarm-test.slack.com/archives/{channel}/p{message}") })
        }
        "chat.postEphemeral" => {
            let text = |name: &str| body[name].as_str().unwrap().to_owned();
            let whisper = (text("user"), text("text"));
            assert!(!text("thread_ts").is_empty());
            kept.whispers.push(whisper);
            json!({ "message_ts": now })
        }
        "chat.postMessage" if kept.busy > 0 => {
            kept.busy -= 1;
            return (StatusCode::TOO_MANY_REQUESTS, [("retry-after", "1")]).into_response();
        }
        "chat.postMessage"
            if kept
                .disliked
                .is_some_and(|what| body["blocks"].to_string().contains(what)) =>
        {
            return refuse("invalid_blocks");
        }
        "chat.postMessage" if kept.unclear.0 > 0 && !kept.unclear.1 => {
            kept.unclear.0 -= 1;
            return has_problem.into_response();
        }
        "chat.postMessage" | "chat.update" => {
            check(&body);
            let is_new = method == "chat.postMessage";
            let at = if is_new {
                now
            } else {
                body["ts"].as_str().unwrap().to_owned()
            };
            let key = (body["channel"].as_str().unwrap().to_owned(), at.clone());
            if is_new {
                assert_eq!(body["unfurl_links"], false);
                let message = json!({
                    "type": "message", "user": bot, "bot_id": format!("B{bot}"), "ts": at,
                    "thread_ts": body["thread_ts"], "text": body["text"], "blocks": body["blocks"],
                });
                kept.messages.insert(key, message);
                if kept.unclear.0 > 0 {
                    kept.unclear.0 -= 1;
                    return has_problem.into_response();
                }
            } else {
                kept.changes += 1;
                let message = kept.messages.get_mut(&key).unwrap();
                assert_eq!(message["user"], bot, "only its own");
                message["text"] = body["text"].clone();
                message["blocks"] = body["blocks"].clone();
            }
            json!({ "ts": at })
        }
        other => panic!("nobody asks Slack for {other}"),
    };
    answer["ok"] = true.into();
    Json(answer).into_response()
}

/// Slack refuses more than this.
fn check(message: &Value) {
    let blocks = message["blocks"].as_array().unwrap();
    assert!(!message["text"].as_str().unwrap().is_empty(), "{message}");
    let text = blocks.iter().filter(|block| block["type"] == "markdown");
    let length = text.map(|block| block["text"].as_str().unwrap().chars().count());
    assert!(length.sum::<usize>() <= 12_000);
    for block in blocks.iter().filter(|block| block["type"] == "section") {
        let text = block["text"]["text"].as_str().unwrap();
        assert!((1..=3000).contains(&text.chars().count()), "{text}");
    }
}

async fn connect(
    State(kept): Shared,
    Path(bot): Path<String>,
    socket: WebSocketUpgrade,
) -> Response {
    socket.on_upgrade(move |socket| serve(socket, kept, bot))
}

async fn serve(mut socket: WebSocket, kept: Arc<Mutex<Kept>>, bot: String) {
    let (sends, mut sent) = mpsc::unbounded_channel();
    let about = json!({ "app_id": format!("A{bot}") });
    let hello = json!({ "type": "hello", "num_connections": 1, "connection_info": about });
    if socket.send(Message::text(hello.to_string())).await.is_err() {
        return;
    }
    {
        let mut kept = kept.lock().unwrap();
        kept.sockets.entry(bot).or_default().push(sends);
        kept.opened += 1;
    }
    loop {
        tokio::select! {
            next = sent.recv() => {
                let Some(next) = next else { return };
                if socket.send(Message::text(next.to_string())).await.is_err() {
                    return;
                }
            }
            heard = socket.recv() => match heard {
                Some(Ok(Message::Text(text))) => {
                    let heard: Value = serde_json::from_str(&text).unwrap();
                    let id = heard["envelope_id"].as_str().unwrap().to_owned();
                    kept.lock().unwrap().acknowledged.push(id);
                }
                Some(Ok(_)) => {}
                None | Some(Err(_)) => return,
            },
        }
    }
}
