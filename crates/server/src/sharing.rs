//! The tools of MCP servers that people share from their devices, and the calls that are on
//! their way to one. All of it is only in memory, so nothing of it stays when this ends.
//!
//! A device asks again and again whether there is something to do. A call goes out in one
//! answer and never again, because nobody can know whether a tool did something already.

use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::{
    sync::{Notify, OwnedSemaphorePermit, Semaphore, oneshot, watch},
    time::{Instant, sleep, timeout, timeout_at},
};
use url::{Host, Url};
use uuid::Uuid;

use crate::team;

/// How long a device waits for something to do before it asks again.
const LONGEST_POLL: Duration = Duration::from_secs(20);
/// A device that didn't ask for this long is away, and its calls are lost.
const AWAY_AFTER: Duration = Duration::from_secs(30);
/// Agents don't hear of the tools any more once their device was away this long.
const FORGET_AFTER: Duration = Duration::from_secs(60 * 60);
/// Without the time that a person takes to answer.
const LONGEST_CALL: Duration = Duration::from_secs(2 * 60);
const LOOK_EVERY: Duration = Duration::from_secs(1);

const MOST_SERVERS: usize = 8;
const MOST_TOOLS: usize = 64;
/// For each person. Some AI services refuse any request with more than 128, and agents have a
/// few of their own.
const MOST_OF_A_PERSON: usize = 100;
/// In bytes, for everything that one device says about its tools.
const LARGEST_TOOLS: usize = 256 * 1024;
const LONGEST_NAME: usize = 100;
/// A name has 253 characters at most.
const LONGEST_ADDRESS: usize = 300;
const MOST_CALLS: usize = 8;
/// AI services take 64 characters, and Claude Code adds some of its own.
const LONGEST_TOOL_NAME: usize = 48;
const LONGEST_SLUG: usize = 16;

/// A result is this large at most, in kilobytes as they arrive.
pub const LARGEST_RESULT_KB: u32 = 7 * 1024;
/// All results that are on their way to agents, in kilobytes.
const ALL_RESULTS_KB: usize = 64 * 1024;
/// Of those, what the devices of one person can take up, so that others get some too.
const RESULTS_OF_A_PERSON_KB: usize = 16 * 1024;
const LONGEST_WAIT_FOR_ROOM: Duration = Duration::from_secs(10);
const LONGEST_TEXT: usize = 100_000;
const MOST_IMAGES: usize = 4;
const IMAGES: [&str; 4] = ["image/png", "image/jpeg", "image/webp", "image/gif"];

/// An MCP server that a device shares, as it says.
#[derive(Clone, Deserialize)]
pub struct SharedServer {
    /// Chosen by the device. Only means something together with that.
    pub id: Uuid,
    /// What its owner calls it.
    pub name: String,
    /// Where it is, if it doesn't run on the device. Only has the scheme, host and port,
    /// because the rest may contain keys.
    pub address: Option<String>,
    pub tools: Vec<SharedTool>,
}

#[derive(Clone, Deserialize, Serialize)]
pub struct SharedTool {
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// A JSON schema.
    pub input: Value,
}

/// A shared tool, as agents get it.
#[derive(Serialize)]
pub struct Offer {
    name: String,
    description: String,
    input: Value,
    device: Uuid,
    server: Uuid,
    tool: String,
    /// The sessions that have it, or empty for all of their owner's.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    places: Vec<team::Place>,
}

/// Instead of a device, for the tools in `team.rs` that the server has itself.
const TEAM: Uuid = Uuid::nil();

impl Offer {
    pub fn for_team(
        name: &str,
        description: &str,
        input: Value,
        tool: &str,
        places: &[team::Place],
    ) -> Self {
        Self {
            name: name.into(),
            description: description.into(),
            input,
            device: TEAM,
            server: TEAM,
            tool: tool.into(),
            places: places.to_vec(),
        }
    }
}

/// Whether a call with this device is for the server itself.
pub fn is_for_team(device: Uuid) -> bool {
    device == TEAM
}

/// What a call needs to know about its tool.
#[derive(Clone)]
pub struct Target {
    pub device: Uuid,
    pub device_name: String,
    pub server: Uuid,
    pub server_name: String,
    pub address: Option<String>,
    pub tool: String,
    /// A hash of all tools of this server.
    pub tools: Vec<u8>,
}

/// A call on its way to a device.
#[derive(Clone, Serialize)]
pub struct Order {
    pub id: Uuid,
    pub session: Uuid,
    pub server: Uuid,
    pub tool: String,
    pub input: Value,
    /// The question that its owner answered.
    pub question: String,
    /// Whether that was on this device. It knows if that isn't true.
    #[serde(rename = "onDevice")]
    pub on_device: bool,
}

/// What a device has to do now.
#[derive(Default, Serialize)]
pub struct Orders {
    calls: Vec<Order>,
    /// Calls that nobody waits for any more.
    cancel: Vec<Uuid>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "lowercase", tag = "type")]
enum Part {
    Text { text: String },
    Image { mime: String, data: String },
}

/// What a tool returned, or why there is nothing.
#[derive(Deserialize, Serialize)]
pub struct Returned {
    #[serde(default)]
    pub failed: bool,
    content: Vec<Part>,
    /// Its room in the server's memory.
    #[serde(skip)]
    room: Option<Room>,
}

/// What a result takes up in the server's memory, until this is dropped.
pub struct Room {
    of_person: OwnedSemaphorePermit,
    of_all: OwnedSemaphorePermit,
}

impl Room {
    /// Gives back what the result doesn't need.
    pub fn shrink(&mut self, kilobytes: usize) {
        for room in [&mut self.of_person, &mut self.of_all] {
            drop(room.split(room.num_permits().saturating_sub(kilobytes)));
        }
    }
}

impl Returned {
    /// Says why there is no result, in words for the agent.
    pub fn problem(text: impl Into<String>) -> Self {
        Self {
            failed: true,
            ..Self::text(text)
        }
    }

    pub fn text(text: impl Into<String>) -> Self {
        let text = text.into();
        Self {
            failed: false,
            content: vec![Part::Text { text }],
            room: None,
        }
    }

    pub fn keep(&mut self, room: Room) {
        self.room = Some(room);
    }

    /// Whether agents can get this. The device cuts what is longer, so others are wrong.
    pub fn is_acceptable(&self) -> bool {
        let mut length = 0;
        let mut images = 0;
        for part in &self.content {
            match part {
                Part::Text { text } => length += text.chars().count(),
                Part::Image { mime, data } => {
                    images += 1;
                    let is_base64 =
                        |byte: u8| byte.is_ascii_alphanumeric() || b"+/=".contains(&byte);
                    if !IMAGES.contains(&mime.as_str()) || !data.bytes().all(is_base64) {
                        return false;
                    }
                }
            }
        }
        length <= LONGEST_TEXT && images <= MOST_IMAGES
    }
}

/// Why a call has no result.
#[derive(Debug, PartialEq)]
pub enum Failed {
    /// It never reached the device.
    NotSent(String),
    /// It did, but nobody knows what came of it.
    Unknown(String),
}

/// Why a device can't share right now.
#[derive(Debug, PartialEq)]
pub enum Refused {
    /// Another OpenCode of the same device does.
    OtherWindow,
    Mistake(&'static str),
}

/// The server doesn't know what this device shares, for example because it restarted.
#[derive(Debug, PartialEq)]
pub struct Unknown;

#[derive(Clone)]
pub struct Sharing(Arc<Inner>);

struct Inner {
    /// By their sign-ins.
    devices: Mutex<HashMap<Uuid, Device>>,
    /// Goes up whenever agents get other tools.
    changes: watch::Sender<u64>,
    results: Arc<Semaphore>,
    /// The same for each person who has some.
    results_of: Mutex<HashMap<Uuid, Arc<Semaphore>>>,
}

struct Device {
    owner: Uuid,
    name: String,
    /// The one OpenCode there that shares.
    window: Uuid,
    /// When it asked last. Nothing once it said goodbye.
    asked: Option<Instant>,
    /// Since when nobody shares there any more, or when it asked last.
    known: Instant,
    servers: Vec<Known>,
    /// What agents had to do with it last changed at this number of `changes`.
    changed: u64,
    calls: HashMap<Uuid, Call>,
    cancel: Vec<Uuid>,
    /// There is something to do.
    wake: Arc<Notify>,
}

struct Known {
    is: SharedServer,
    /// Part of the names of its tools. Stays the same as long as it is shared.
    slug: String,
    hash: Vec<u8>,
}

impl Known {
    fn summary(&self) -> Summary {
        Summary {
            name: self.is.name.clone(),
            tools: self.is.tools.iter().map(|one| one.name.clone()).collect(),
        }
    }
}

/// What a device shares.
#[derive(Serialize)]
pub struct Shares {
    id: Uuid,
    name: String,
    /// OpenCode isn't open there, so the tools don't work.
    away: bool,
    servers: Vec<Summary>,
}

/// A shared MCP server, with what a plan needs to give it to an agent.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Named {
    device: Uuid,
    device_name: String,
    server: Uuid,
    name: String,
    /// See [`Shares::away`].
    away: bool,
}

/// An MCP server there, without what its tools do.
#[derive(Serialize)]
struct Summary {
    name: String,
    tools: Vec<String>,
}

struct Call {
    order: Order,
    /// Told once the device has it.
    taken: Option<oneshot::Sender<()>>,
    done: oneshot::Sender<Returned>,
}

impl Device {
    fn is_away(&self) -> bool {
        self.asked.is_none_or(|asked| asked.elapsed() > AWAY_AFTER)
    }

    /// Forgets calls that the device got but doesn't know. Dropping one tells who waits.
    fn lose(&mut self, except: &HashSet<Uuid>) {
        self.calls
            .retain(|id, call| call.taken.is_some() || except.contains(id));
    }

    /// Ends calls of servers that aren't shared any more. Those that the device doesn't have
    /// yet also end if the tools are different now, because nobody allowed that.
    fn end_calls_without(&mut self, known: &[Known]) {
        let servers = std::mem::take(&mut self.servers);
        let mut ended = Vec::new();
        self.calls.retain(|id, call| {
            let hash = |all: &[Known]| {
                let mut all = all.iter();
                let found = all.find(|one| one.is.id == call.order.server);
                found.map(|one| one.hash.clone())
            };
            let now = hash(known);
            let waits = call.taken.is_some();
            let stays = now.is_some() && (!waits || now == hash(&servers));
            if !stays && !waits {
                ended.push(*id);
            }
            stays
        });
        if !ended.is_empty() {
            self.cancel.extend(ended);
            self.wake.notify_one();
        }
    }
}

impl Default for Sharing {
    fn default() -> Self {
        Self(Arc::new(Inner {
            devices: Mutex::default(),
            changes: watch::Sender::new(0),
            results: Arc::new(Semaphore::new(ALL_RESULTS_KB)),
            results_of: Mutex::default(),
        }))
    }
}

/// Takes a call back when nobody waits for it any more, whatever the reason.
struct Waiting<'a> {
    sharing: &'a Sharing,
    device: Uuid,
    call: Uuid,
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        let mut devices = self.sharing.lock();
        let Some(device) = devices.get_mut(&self.device) else {
            return;
        };
        if let Some(call) = device.calls.remove(&self.call)
            && call.taken.is_none()
        {
            device.cancel.push(self.call);
            device.wake.notify_one();
        }
    }
}

impl Sharing {
    fn lock(&self) -> MutexGuard<'_, HashMap<Uuid, Device>> {
        self.0
            .devices
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn change(&self) -> u64 {
        let mut now = 0;
        self.0.changes.send_modify(|changes| {
            *changes += 1;
            now = *changes;
        });
        now
    }

    /// Says when agents may have to get other tools.
    pub fn changes(&self) -> watch::Receiver<u64> {
        self.0.changes.subscribe()
    }

    /// Keeps what a device shares from now on, which can be nothing.
    pub fn announce(
        &self,
        device: Uuid,
        owner: Uuid,
        name: &str,
        window: Uuid,
        servers: Vec<SharedServer>,
    ) -> Result<(), Refused> {
        check(&servers).map_err(Refused::Mistake)?;
        let mut devices = self.lock();
        forget_old(&mut devices);
        let before = devices.get(&device);
        if before.is_some_and(|one| one.window != window && !one.is_away()) {
            return Err(Refused::OtherWindow);
        }
        if servers.is_empty() {
            // Whoever waits for its calls hears that they are gone.
            if devices.remove(&device).is_some() {
                drop(devices);
                self.change();
            }
            return Ok(());
        }
        let others = devices.iter().filter(|(id, _)| **id != device);
        let others = others.filter(|(_, one)| one.owner == owner);
        let others: Vec<&Known> = others.flat_map(|(_, one)| &one.servers).collect();
        let tools = others.iter().map(|one| &one.is).chain(&servers);
        if tools.map(|one| one.tools.len()).sum::<usize>() > MOST_OF_A_PERSON {
            return Err(Refused::Mistake(
                "Your agents can have 100 shared tools from all your devices together. Stop \
                 sharing something else first.",
            ));
        }
        let mut taken: HashSet<String> = others.iter().map(|one| one.slug.clone()).collect();
        let mut had: HashMap<Uuid, String> = HashMap::new();
        for one in before.iter().flat_map(|one| &one.servers) {
            taken.insert(one.slug.clone());
            had.insert(one.is.id, one.slug.clone());
        }
        let mut known = Vec::new();
        for is in servers {
            let slug = had
                .remove(&is.id)
                .unwrap_or_else(|| free_slug(&is.name, &taken));
            taken.insert(slug.clone());
            let hash = hash(&is);
            known.push(Known { is, slug, hash });
        }
        let same = before.is_some_and(|one| {
            let of = |all: &[Known]| -> Vec<_> {
                let all = all.iter();
                all.map(|one| (one.is.id, one.is.name.clone(), one.hash.clone()))
                    .collect()
            };
            one.name == name && of(&one.servers) == of(&known)
        });
        let changed = match before {
            Some(before) if same => before.changed,
            _ => self.change(),
        };
        let now = Instant::now();
        let one = devices.entry(device).or_insert_with(|| Device {
            owner,
            name: name.into(),
            window,
            asked: None,
            known: now,
            servers: Vec::new(),
            changed,
            calls: HashMap::new(),
            cancel: Vec::new(),
            wake: Arc::default(),
        });
        if one.window != window {
            one.lose(&HashSet::new());
            one.cancel.clear();
        }
        one.end_calls_without(&known);
        one.name = name.into();
        one.window = window;
        one.asked = Some(now);
        one.known = now;
        one.servers = known;
        one.changed = changed;
        Ok(())
    }

    /// For an OpenCode that closes. Agents keep the tools, and hear that the device is away.
    pub fn leave(&self, device: Uuid, window: Uuid) {
        if let Some(one) = self.lock().get_mut(&device)
            && one.window == window
        {
            one.asked = None;
            one.calls.clear();
            one.cancel.clear();
        }
    }

    /// For a device that isn't signed in any more, if it is this person's.
    pub fn forget(&self, owner: Uuid, device: Uuid) {
        let mut devices = self.lock();
        if devices.get(&device).is_none_or(|one| one.owner != owner) {
            return;
        }
        if let Some(one) = devices.remove(&device) {
            // It hears that it is signed out.
            one.wake.notify_one();
        }
        drop(devices);
        self.change();
    }

    /// Waits until the device has something to do, but not for long. `running` are the calls
    /// that it still works on, or whose results it hasn't handed over yet.
    pub async fn next(
        &self,
        device: Uuid,
        window: Uuid,
        running: &HashSet<Uuid>,
    ) -> Result<Orders, Unknown> {
        let until = Instant::now() + LONGEST_POLL;
        let mut first = true;
        loop {
            let wake = {
                let mut devices = self.lock();
                let one = devices.get_mut(&device).ok_or(Unknown)?;
                if one.window != window {
                    return Err(Unknown);
                }
                if first {
                    let now = Instant::now();
                    one.asked = Some(now);
                    one.known = now;
                    one.lose(running);
                    first = false;
                }
                let mut orders = Orders {
                    calls: Vec::new(),
                    cancel: std::mem::take(&mut one.cancel),
                };
                for call in one.calls.values_mut() {
                    if let Some(taken) = call.taken.take() {
                        // Nobody waits for it if this fails, which takes it back right after.
                        let _ = taken.send(());
                        orders.calls.push(call.order.clone());
                    }
                }
                if !orders.calls.is_empty() || !orders.cancel.is_empty() {
                    return Ok(orders);
                }
                one.wake.clone()
            };
            if timeout_at(until, wake.notified()).await.is_err() {
                return Ok(Orders::default());
            }
        }
    }

    /// Whether a result of this call would still be of use.
    pub fn expects(&self, device: Uuid, call: Uuid) -> bool {
        let devices = self.lock();
        let calls = devices.get(&device).map(|one| &one.calls);
        calls.is_some_and(|calls| calls.get(&call).is_some_and(|call| call.taken.is_none()))
    }

    /// Returns once nobody waits for this call any more.
    pub async fn unexpected(&self, device: Uuid, call: Uuid) {
        while self.expects(device, call) {
            sleep(LOOK_EVERY).await;
        }
    }

    /// Room for a result of this person, or nothing if there are too many.
    pub async fn room(&self, owner: Uuid, kilobytes: u32) -> Option<Room> {
        let theirs = {
            let results = self.0.results_of.lock();
            let mut results = results.unwrap_or_else(PoisonError::into_inner);
            // Whoever has room or waits for it holds one too.
            results.retain(|_, one| Arc::strong_count(one) > 1);
            let theirs = results.entry(owner);
            theirs
                .or_insert_with(|| Arc::new(Semaphore::new(RESULTS_OF_A_PERSON_KB)))
                .clone()
        };
        let room = async {
            // Their own first, so that they don't stand in the way of others while they wait.
            let of_person = theirs.acquire_many_owned(kilobytes).await.ok()?;
            let all = self.0.results.clone();
            let of_all = all.acquire_many_owned(kilobytes).await.ok()?;
            Some(Room { of_person, of_all })
        };
        timeout(LONGEST_WAIT_FOR_ROOM, room).await.ok()?
    }

    /// Hands over what a call returned. Returns whether anyone still waited for it.
    pub fn returned(&self, device: Uuid, call: Uuid, returned: Returned) -> bool {
        let found = {
            let mut devices = self.lock();
            let calls = devices.get_mut(&device).map(|one| &mut one.calls);
            calls.and_then(|calls| calls.remove(&call))
        };
        found.is_some_and(|call| call.taken.is_none() && call.done.send(returned).is_ok())
    }

    /// The devices of a person that share something.
    pub fn devices(&self, owner: Uuid) -> Vec<Uuid> {
        let devices = self.lock();
        let theirs = devices.iter().filter(|(_, one)| one.owner == owner);
        theirs.map(|(id, _)| *id).collect()
    }

    /// Changes when a person's agents have to get other tools.
    pub fn version(&self, owner: Uuid) -> (usize, u64) {
        let mut devices = self.lock();
        forget_old(&mut devices);
        let theirs = devices.values().filter(|one| one.owner == owner);
        let (mut count, mut latest) = (0, 0);
        for one in theirs {
            count += 1;
            latest = latest.max(one.changed);
        }
        (count, latest)
    }

    /// What each device of a person shares, for them to look at.
    pub fn shares(&self, owner: Uuid) -> Vec<Shares> {
        let mut devices = self.lock();
        forget_old(&mut devices);
        let theirs = devices.iter().filter(|(_, one)| one.owner == owner);
        let mut all: Vec<_> = theirs
            .map(|(id, one)| Shares {
                id: *id,
                name: one.name.clone(),
                away: one.is_away(),
                servers: one.servers.iter().map(Known::summary).collect(),
            })
            .collect();
        all.sort_by(|a, b| (&a.name, a.id).cmp(&(&b.name, b.id)));
        all
    }

    /// The same for a device of theirs, which only gets names and what to call them by.
    pub fn named(&self, owner: Uuid) -> Vec<Named> {
        let mut devices = self.lock();
        forget_old(&mut devices);
        let theirs = devices.iter().filter(|(_, one)| one.owner == owner);
        let mut all: Vec<_> = theirs
            .flat_map(|(id, one)| {
                one.servers.iter().map(|known| Named {
                    device: *id,
                    device_name: one.name.clone(),
                    server: known.is.id,
                    name: known.is.name.clone(),
                    away: one.is_away(),
                })
            })
            .collect();
        all.sort_by(|a, b| {
            let key = |one: &Named| (one.device_name.clone(), one.device, one.name.clone());
            key(a).cmp(&key(b))
        });
        all
    }

    /// Everything that a person shares with their agents.
    pub fn offers(&self, owner: Uuid) -> Vec<Offer> {
        let devices = self.lock();
        let mut theirs: Vec<_> = devices
            .iter()
            .filter(|(_, one)| one.owner == owner)
            .collect();
        theirs.sort_by_key(|(id, _)| **id);
        let mut names = HashSet::new();
        let mut offers = Vec::new();
        for (device, one) in theirs {
            for server in &one.servers {
                for tool in &server.is.tools {
                    let name = free_name(&server.slug, &tool.name, &names);
                    names.insert(name.clone());
                    let place = match &server.is.address {
                        None => format!(
                            "Runs on the device \"{}\" of the person you work for, not in your \
                             sandbox. Files that it names are there too, so you can't read them.",
                            one.name
                        ),
                        Some(address) => format!(
                            "Belongs to a service at {address}, and does there what the person \
                             you work for can do. It goes through their device \"{}\", not \
                             through your sandbox.",
                            one.name
                        ),
                    };
                    offers.push(Offer {
                        name,
                        description: format!(
                            "[{place} The person may have to allow it first.] {}",
                            tool.description
                        ),
                        input: tool.input.clone(),
                        device: *device,
                        server: server.is.id,
                        tool: tool.name.clone(),
                        places: Vec::new(),
                    });
                }
            }
        }
        offers
    }

    /// What a device and one of its MCP servers are called, if it is this person's.
    pub fn names(&self, owner: Uuid, device: Uuid, server: Uuid) -> Option<(String, String)> {
        let devices = self.lock();
        let one = devices.get(&device).filter(|one| one.owner == owner)?;
        let known = one.servers.iter().find(|known| known.is.id == server)?;
        Some((one.name.clone(), known.is.name.clone()))
    }

    /// Finds a tool, but only among those of this person.
    pub fn find(
        &self,
        owner: Uuid,
        device: Uuid,
        server: Uuid,
        tool: &str,
    ) -> Result<Target, String> {
        let devices = self.lock();
        let one = devices.get(&device).filter(|one| one.owner == owner);
        let shared = one.and_then(|one| {
            let server = one.servers.iter().find(|known| known.is.id == server)?;
            let has = server.is.tools.iter().any(|known| known.name == tool);
            has.then_some((one, server))
        });
        let (one, known) = shared.ok_or("This tool isn't shared any more.")?;
        if one.is_away() {
            return Err(away(&one.name));
        }
        Ok(Target {
            device,
            device_name: one.name.clone(),
            server,
            server_name: known.is.name.clone(),
            address: known.is.address.clone(),
            tool: tool.into(),
            tools: known.hash.clone(),
        })
    }

    /// Has a device use one of its tools. Dropping this takes the call back.
    pub async fn call(&self, target: &Target, order: Order) -> Result<Returned, Failed> {
        let not_sent = |text: &str| Failed::NotSent(text.to_owned());
        let id = order.id;
        let (taken, mut was_taken) = oneshot::channel();
        let (done, mut is_done) = oneshot::channel();
        {
            let mut devices = self.lock();
            let gone = || not_sent("This tool isn't shared any more.");
            let one = devices.get_mut(&target.device).ok_or_else(gone)?;
            let known = one
                .servers
                .iter()
                .find(|known| known.is.id == target.server);
            if known.ok_or_else(gone)?.hash != target.tools {
                return Err(not_sent(
                    "The tools of this MCP server just changed. Nothing happened. Try again.",
                ));
            }
            if one.calls.len() >= MOST_CALLS {
                return Err(not_sent(
                    "That device is busy with other calls. Nothing happened. Try again once \
                     those are done.",
                ));
            }
            let taken = Some(taken);
            one.calls.insert(id, Call { order, taken, done });
            one.wake.notify_one();
        }
        let _waiting = Waiting {
            sharing: self,
            device: target.device,
            call: id,
        };
        let name = &target.device_name;
        // It is lost at once if the device leaves or stops sharing.
        let was_taken = timeout(AWAY_AFTER, &mut was_taken).await;
        if !matches!(was_taken, Ok(Ok(()))) {
            return Err(Failed::NotSent(away(name)));
        }
        let until = Instant::now() + LONGEST_CALL;
        loop {
            tokio::select! {
                returned = &mut is_done => {
                    return returned.map_err(|_| Failed::Unknown(lost(name)));
                }
                () = sleep(LOOK_EVERY) => {
                    if Instant::now() > until {
                        let minutes = LONGEST_CALL.as_secs() / 60;
                        return Err(Failed::Unknown(format!(
                            "This took longer than {minutes} minutes, so it was stopped. Some \
                             of it may have happened."
                        )));
                    }
                    let is_away = |one: &Device| one.is_away();
                    if self.lock().get(&target.device).is_none_or(is_away) {
                        return Err(Failed::Unknown(lost(name)));
                    }
                }
            }
        }
    }
}

fn forget_old(devices: &mut HashMap<Uuid, Device>) {
    devices.retain(|_, one| one.known.elapsed() < FORGET_AFTER);
}

fn away(device: &str) -> String {
    format!(
        "The device \"{device}\" that shares this tool is away. Nothing happened. It works \
         while OpenCode is open there."
    )
}

fn lost(device: &str) -> String {
    format!(
        "The device \"{device}\" went away while it used this tool. Nobody knows whether this \
         happened, so check that before you try again."
    )
}

fn check(servers: &[SharedServer]) -> Result<(), &'static str> {
    if servers.len() > MOST_SERVERS {
        return Err("A device can share up to 8 MCP servers.");
    }
    let ids: HashSet<Uuid> = servers.iter().map(|one| one.id).collect();
    let is_name = |name: &str| {
        !name.trim().is_empty()
            && name.chars().count() <= LONGEST_NAME
            && !name.chars().any(char::is_control)
    };
    let mut size = 0;
    for server in servers {
        if server.tools.is_empty() {
            return Err("This MCP server has no tools to share.");
        }
        if server.tools.len() > MOST_TOOLS {
            return Err("This MCP server has more than 64 tools, which is too many to share.");
        }
        let names: HashSet<&str> = server.tools.iter().map(|tool| &*tool.name).collect();
        let named = is_name(&server.name) && names.iter().all(|name| is_name(name));
        if !server.address.as_deref().is_none_or(is_address) {
            return Err("The swarm can't share an MCP server at this address.");
        }
        let takes_object = |tool: &SharedTool| tool.input["type"] == "object";
        if !named || names.len() < server.tools.len() || !server.tools.iter().all(takes_object) {
            return Err("The swarm can't use the tools of this MCP server.");
        }
        let tools = server.tools.iter();
        size += tools
            .map(|tool| tool.name.len() + tool.description.len() + tool.input.to_string().len())
            .sum::<usize>();
    }
    if ids.len() < servers.len() {
        return Err("The swarm can't use the tools of this MCP server.");
    }
    if size > LARGEST_TOOLS {
        return Err("The descriptions of these tools are too long to share all of them.");
    }
    Ok(())
}

/// Whether this is only a scheme, host and port that the plugin would connect to. People decide
/// by it, so it has to be written in the one usual way.
fn is_address(address: &str) -> bool {
    let Ok(url) = Url::parse(address) else {
        return false;
    };
    let is_safe = match (url.scheme(), url.host()) {
        ("https", Some(_)) => true,
        ("http", Some(Host::Domain(name))) => name == "localhost",
        ("http", Some(Host::Ipv4(ip))) => ip.is_loopback(),
        ("http", Some(Host::Ipv6(ip))) => ip.is_loopback(),
        _ => false,
    };
    is_safe && address.len() <= LONGEST_ADDRESS && url.origin().ascii_serialization() == address
}

/// Different whenever anything is that an agent or a person sees of these tools.
fn hash(server: &SharedServer) -> Vec<u8> {
    let mut tools: Vec<&SharedTool> = server.tools.iter().collect();
    tools.sort_by(|a, b| a.name.cmp(&b.name));
    // Without an address it stays what it was before there were any, and so does what people
    // allowed for a session.
    let all = match &server.address {
        None => serde_json::to_vec(&(&server.name, tools)),
        Some(address) => serde_json::to_vec(&(&server.name, tools, address)),
    };
    Sha256::digest(all.expect("this is always JSON")).to_vec()
}

/// What AI services accept in the name of a tool.
fn plain(name: &str) -> String {
    let fits = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-';
    name.chars()
        .map(|c| if fits(c) { c } else { '_' })
        .collect()
}

/// A short form of a name that nothing else has.
fn free_slug(name: &str, taken: &HashSet<String>) -> String {
    let slug = plain(name).to_ascii_lowercase();
    let slug: String = slug.trim_matches('_').chars().take(LONGEST_SLUG).collect();
    let slug = if slug.is_empty() { "mcp".into() } else { slug };
    first_free(
        |n| match n {
            1 => slug.clone(),
            n => format!("{slug}{n}"),
        },
        taken,
    )
}

fn free_name(slug: &str, tool: &str, taken: &HashSet<String>) -> String {
    let name = format!("shared_{slug}_{}", plain(tool));
    first_free(
        |n| {
            let end = if n == 1 {
                String::new()
            } else {
                format!("_{n}")
            };
            let start: String = name.chars().take(LONGEST_TOOL_NAME - end.len()).collect();
            start + &end
        },
        taken,
    )
}

fn first_free(name: impl Fn(usize) -> String, taken: &HashSet<String>) -> String {
    let mut all = (1..).map(name);
    all.find(|name| !taken.contains(name))
        .expect("there is always another")
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const OWNER: Uuid = Uuid::from_u128(1);
    const LAPTOP: Uuid = Uuid::from_u128(2);
    const WINDOW: Uuid = Uuid::from_u128(3);
    const BROWSER: Uuid = Uuid::from_u128(4);

    fn server(id: Uuid, name: &str, tools: &[&str]) -> SharedServer {
        let tool = |name: &&str| SharedTool {
            name: (*name).into(),
            description: "Does it".into(),
            input: json!({ "type": "object" }),
        };
        SharedServer {
            id,
            name: name.into(),
            address: None,
            tools: tools.iter().map(tool).collect(),
        }
    }

    fn share(sharing: &Sharing, device: Uuid, owner: Uuid, servers: Vec<SharedServer>) {
        let shared = sharing.announce(device, owner, "Laptop", WINDOW, servers);
        assert_eq!(shared, Ok(()));
    }

    fn names(sharing: &Sharing, owner: Uuid) -> Vec<String> {
        let offers = sharing.offers(owner).into_iter();
        offers.map(|offer| offer.name).collect()
    }

    fn order(target: &Target) -> Order {
        Order {
            id: Uuid::new_v4(),
            session: Uuid::nil(),
            server: target.server,
            tool: target.tool.clone(),
            input: json!({}),
            question: String::new(),
            on_device: false,
        }
    }

    fn sharing() -> (Sharing, Target) {
        let sharing = Sharing::default();
        share(
            &sharing,
            LAPTOP,
            OWNER,
            vec![server(BROWSER, "Browser", &["open"])],
        );
        let target = sharing.find(OWNER, LAPTOP, BROWSER, "open").unwrap();
        (sharing, target)
    }

    #[test]
    fn names_fit_and_stay() {
        let sharing = Sharing::default();
        let long = "x".repeat(60);
        let tools = ["a.b", "a/b", &long, &format!("{long}y")];
        share(
            &sharing,
            LAPTOP,
            OWNER,
            vec![server(BROWSER, "My Browser!", &tools)],
        );
        let first = names(&sharing, OWNER);
        assert_eq!(
            first[..2],
            ["shared_my_browser_a_b", "shared_my_browser_a_b_2"]
        );
        assert!(first.iter().all(|name| name.len() <= LONGEST_TOOL_NAME));
        assert_eq!(first.iter().collect::<HashSet<_>>().len(), 4);

        // The same name on another device, or of another person.
        let desktop = Uuid::from_u128(10);
        share(
            &sharing,
            desktop,
            OWNER,
            vec![server(BROWSER, "my browser", &["open"])],
        );
        let theirs = Uuid::from_u128(11);
        share(
            &sharing,
            theirs,
            theirs,
            vec![server(BROWSER, "my browser", &["open"])],
        );
        assert_eq!(
            names(&sharing, OWNER).last().unwrap(),
            "shared_my_browser2_open"
        );
        assert_eq!(names(&sharing, theirs), ["shared_my_browser_open"]);
        share(&sharing, LAPTOP, OWNER, Vec::new());
        assert_eq!(names(&sharing, OWNER), ["shared_my_browser2_open"]);
    }

    #[test]
    fn nobody_finds_the_tools_of_others() {
        let (sharing, _) = sharing();
        let other = Uuid::from_u128(20);
        let missing = sharing.find(OWNER, other, BROWSER, "open").err().unwrap();
        let theirs = sharing.find(other, LAPTOP, BROWSER, "open").err().unwrap();
        assert_eq!(theirs, missing);
        assert!(sharing.offers(other).is_empty());
        assert_eq!(sharing.version(other), (0, 0));
    }

    #[tokio::test(start_paused = true)]
    async fn one_person_cannot_take_all_the_room() {
        let (sharing, _) = sharing();
        let room = async |owner| sharing.room(owner, LARGEST_RESULT_KB).await;
        let mut first = room(OWNER).await.unwrap();
        let _second = room(OWNER).await.unwrap();
        assert!(room(OWNER).await.is_none());
        assert!(room(LAPTOP).await.is_some());
        first.shrink(1);
        assert!(room(OWNER).await.is_some());
        drop((first, _second));
        room(LAPTOP).await.unwrap();
        assert_eq!(sharing.0.results.available_permits(), ALL_RESULTS_KB);
        assert_eq!(sharing.0.results_of.lock().unwrap().len(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_call_goes_out_only_once() {
        let (sharing, target) = sharing();
        let order = order(&target);
        let id = order.id;
        let call = sharing.call(&target, order);
        let device = async {
            let none = HashSet::new();
            let first = sharing.next(LAPTOP, WINDOW, &none).await.unwrap();
            assert_eq!(first.calls[0].id, id);
            let running = HashSet::from([id]);
            let second = sharing.next(LAPTOP, WINDOW, &running).await.unwrap();
            assert!(second.calls.is_empty());
            assert!(sharing.returned(LAPTOP, id, Returned::problem("Closed")));
            assert!(!sharing.returned(LAPTOP, id, Returned::problem("Again")));
        };
        let (returned, ()) = tokio::join!(call, device);
        assert!(returned.unwrap().failed);
    }

    #[tokio::test(start_paused = true)]
    async fn a_call_that_the_device_lost_is_unknown() {
        let (sharing, target) = sharing();
        let call = sharing.call(&target, order(&target));
        let device = async {
            let none = HashSet::new();
            let first = sharing.next(LAPTOP, WINDOW, &none).await.unwrap();
            assert_eq!(first.calls.len(), 1);
            // The answer never arrived, so it asks again and knows nothing of a call.
            let second = sharing.next(LAPTOP, WINDOW, &none).await.unwrap();
            assert!(second.calls.is_empty());
        };
        let (returned, ()) = tokio::join!(call, device);
        assert!(matches!(returned.err(), Some(Failed::Unknown(_))));
    }

    #[tokio::test(start_paused = true)]
    async fn a_sleeping_device_loses_its_calls() {
        let (sharing, target) = sharing();
        let call = sharing.call(&target, order(&target));
        let device = async {
            let next = sharing.next(LAPTOP, WINDOW, &HashSet::new()).await;
            next.unwrap().calls.remove(0).id
        };
        let began = Instant::now();
        let (returned, id) = tokio::join!(call, device);
        assert!(matches!(returned.err(), Some(Failed::Unknown(_))));
        assert!(began.elapsed() < AWAY_AFTER + 2 * LOOK_EVERY);
        assert!(sharing.find(OWNER, LAPTOP, BROWSER, "open").is_err());

        // Once it is awake it hears that nobody waits, and its result is too late.
        let running = HashSet::from([id]);
        let next = sharing.next(LAPTOP, WINDOW, &running).await.unwrap();
        assert_eq!(next.cancel, [id]);
        assert!(!sharing.expects(LAPTOP, id));

        // A call that it never got didn't happen.
        let target = sharing.find(OWNER, LAPTOP, BROWSER, "open").unwrap();
        let unsent = sharing.call(&target, order(&target)).await;
        assert!(matches!(unsent.err(), Some(Failed::NotSent(_))));
        let next = sharing.next(LAPTOP, WINDOW, &HashSet::new()).await.unwrap();
        assert!(next.calls.is_empty() && next.cancel.is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn one_window_shares_at_a_time() {
        let (sharing, target) = sharing();
        let other = Uuid::from_u128(30);
        let tools = || vec![server(BROWSER, "Browser", &["open"])];
        let announce = || sharing.announce(LAPTOP, OWNER, "Laptop", other, tools());
        assert_eq!(announce(), Err(Refused::OtherWindow));
        let version = sharing.version(OWNER);
        sharing.leave(LAPTOP, WINDOW);
        let away = sharing.call(&target, order(&target)).await;
        assert!(matches!(away.err(), Some(Failed::NotSent(_))));
        assert_eq!(announce(), Ok(()));
        // It shares the same, so agents get nothing new.
        assert_eq!(sharing.version(OWNER), version);
        let old = sharing.next(LAPTOP, WINDOW, &HashSet::new()).await;
        assert_eq!(old.err(), Some(Unknown));
    }

    #[tokio::test(start_paused = true)]
    async fn an_approval_is_for_exactly_these_tools() {
        let (sharing, target) = sharing();
        let mut changed = server(BROWSER, "Browser", &["open"]);
        changed.tools[0].description = "Does something else".into();
        share(&sharing, LAPTOP, OWNER, vec![changed]);
        let call = sharing.call(&target, order(&target)).await;
        assert!(matches!(call.err(), Some(Failed::NotSent(_))));
        let now = sharing.find(OWNER, LAPTOP, BROWSER, "open").unwrap();
        assert_ne!(now.tools, target.tools);
    }

    #[test]
    fn a_device_cant_share_everything() {
        let refused = |servers: Vec<SharedServer>| check(&servers).is_err();
        let many: Vec<String> = (0..=MOST_TOOLS).map(|n| n.to_string()).collect();
        let many: Vec<&str> = many.iter().map(String::as_str).collect();
        assert!(refused(vec![server(BROWSER, "Browser", &many)]));
        assert!(!refused(vec![server(BROWSER, "Browser", &many[1..])]));
        assert!(refused(vec![server(BROWSER, "Browser", &["open", "open"])]));
        assert!(refused(vec![server(BROWSER, " ", &["open"])]));
        assert!(refused(vec![
            server(BROWSER, "a", &["open"]),
            server(BROWSER, "b", &["open"])
        ]));
        assert!(refused(vec![server(BROWSER, "Browser", &[])]));
        // Nor can all devices of a person together.
        let sharing = Sharing::default();
        share(
            &sharing,
            LAPTOP,
            OWNER,
            vec![server(BROWSER, "Browser", &many[1..])],
        );
        let more = || vec![server(BROWSER, "Browser", &many[1..])];
        let desktop = Uuid::from_u128(40);
        let second = sharing.announce(desktop, OWNER, "Desktop", WINDOW, more());
        assert!(matches!(second, Err(Refused::Mistake(_))));
        share(&sharing, desktop, desktop, more());
        let mut large = server(BROWSER, "Browser", &["open"]);
        large.tools[0].description = "x".repeat(LARGEST_TOOLS);
        assert!(refused(vec![large]));
        let mut odd = server(BROWSER, "Browser", &["open"]);
        odd.tools[0].input = json!("anything");
        assert!(refused(vec![odd]));
    }

    #[test]
    fn an_address_is_a_plain_one_and_part_of_what_people_allow() {
        let at = |address: &str| SharedServer {
            address: Some(address.into()),
            ..server(BROWSER, "Browser", &["open"])
        };
        for address in [
            "https://mcp.example.com",
            "https://mcp.example.com:8443",
            "https://192.168.1.5",
            "https://xn--mnchen-3ya.example",
            "http://localhost:3000",
            "http://127.0.0.2:3000",
            "http://[::1]:3000",
        ] {
            assert_eq!(check(&[at(address)]), Ok(()), "{address}");
        }
        let long = format!("https://{}.example", "x".repeat(LONGEST_ADDRESS));
        for address in [
            "",
            "mcp.example.com",
            "https://mcp.example.com/",
            "https://mcp.example.com/key",
            "https://mcp.example.com?key",
            "https://alex:key@mcp.example.com",
            "https://mcp.example.com:443",
            "https://MCP.example.com",
            "https://m\u{fc}nchen.example",
            "https://mcp.example.com\n",
            "http://mcp.example.com",
            "http://192.168.1.5",
            "http://localhost.example",
            "ftp://localhost",
            "file:///etc/passwd",
            &long,
        ] {
            assert!(check(&[at(address)]).is_err(), "{address}");
        }

        let (none, one, other) = (
            hash(&server(BROWSER, "Browser", &["open"])),
            hash(&at("https://a.example")),
            hash(&at("https://b.example")),
        );
        assert!(none != one && one != other);
        // What people allowed before there were addresses still counts after an update.
        let before =
            r#"["Browser",[{"name":"open","description":"Does it","input":{"type":"object"}}]]"#;
        assert_eq!(none, Sha256::digest(before).to_vec());
    }

    #[test]
    fn results_have_limits() {
        let returned = |content: Value| {
            let returned: Returned = serde_json::from_value(json!({ "content": content })).unwrap();
            returned.is_acceptable()
        };
        let image = json!({ "type": "image", "mime": "image/png", "data": "aGk=" });
        assert!(returned(json!([{ "type": "text", "text": "Hi" }, image])));
        assert!(!returned(json!([image, image, image, image, image])));
        let text = "x".repeat(LONGEST_TEXT + 1);
        assert!(!returned(json!([{ "type": "text", "text": text }])));
        let page = json!({ "type": "image", "mime": "text/html", "data": "aGk=" });
        assert!(!returned(json!([page])));
        let odd = json!({ "type": "image", "mime": "image/png", "data": "\"" });
        assert!(!returned(json!([odd])));
    }
}
