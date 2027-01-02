//! What happens in sessions right now, for the pages that show them. Nothing in here is in
//! the database.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use serde_json::{Value, json};
use tokio::sync::broadcast;
use uuid::Uuid;

use crate::{
    history::LONGEST_ID,
    redact::{Keys, LOGIN_REMOVED, after_login},
    turns::InLine,
};

/// How far a page may fall behind before it has to load the rest again.
const MOST_WAITING: usize = 1024;
/// Whoever follows a session looks up what is larger once its turn comes. So little waits for a page
/// that stopped reading, such as on a laptop that sleeps.
const LARGEST_WAITING: usize = 16 * 1024;
/// Agents write one text at a time. These limits are for daemons that misbehave.
const MOST_TEXTS: usize = 8;
const LONGEST_TEXT: usize = 512 * 1024;

/// Something that just happened in a session.
pub struct Update {
    /// Missing for parts of a text that is still being written.
    pub number: Option<i64>,
    pub entry: Value,
}

/// The same for the pages, which share it.
#[derive(Clone)]
pub struct Told {
    pub number: Option<i64>,
    /// Missing if it is too large to wait here.
    pub line: Option<Arc<str>>,
}

impl Told {
    fn new(Update { number, entry }: Update) -> Self {
        let line = line(number, entry);
        Self {
            number,
            line: (line.len() <= LARGEST_WAITING).then(|| line.into()),
        }
    }
}

/// How pages get an entry.
pub fn line(number: Option<i64>, mut entry: Value) -> String {
    if let Some(number) = number {
        entry["number"] = number.into();
    }
    format!("{entry}\n")
}

/// What phones may want to hear of, in any session.
#[derive(Clone)]
pub enum Happened {
    /// With the ID of the question.
    Asks(String),
    /// Someone answered it, or it is of no use any more.
    Settled(String),
    Ended {
        failed: bool,
    },
    /// By its owner, who knows it.
    Stopped,
    /// The session is gone.
    Deleted,
}

impl Happened {
    fn of(entry: &Value) -> Option<Self> {
        let id = || entry["id"].as_str().unwrap_or_default().to_owned();
        match entry["type"].as_str()? {
            "asks" => Some(Self::Asks(id())),
            "settled" => Some(Self::Settled(id())),
            "ended" if entry["stopped"] == true => Some(Self::Stopped),
            "ended" => Some(Self::Ended {
                failed: entry["problem"].is_string(),
            }),
            _ => None,
        }
    }
}

pub struct Live {
    /// Sessions that a page shows or an agent writes in right now.
    sessions: Mutex<HashMap<Uuid, Session>>,
    everything: broadcast::Sender<(Uuid, Happened)>,
}

impl Default for Live {
    fn default() -> Self {
        Self {
            sessions: Mutex::default(),
            everything: broadcast::channel(MOST_WAITING).0,
        }
    }
}

struct Session {
    pages: broadcast::Sender<Told>,
    /// What the agent hasn't finished writing.
    texts: Vec<Text>,
    /// Its requests to shared models, each with its place in line, or none once it has its turn.
    requests: HashMap<Uuid, InLine>,
}

impl Default for Session {
    fn default() -> Self {
        Self {
            pages: broadcast::channel(MOST_WAITING).0,
            texts: Vec::new(),
            requests: HashMap::new(),
        }
    }
}

impl Session {
    fn writing(&self) -> Update {
        let texts = self.texts.iter();
        let texts: Vec<_> = texts
            .map(|text| json!({ "id": text.id, "text": text.shown }))
            .collect();
        Update {
            number: None,
            entry: self
                .place()
                .add_to(json!({ "type": "writing", "texts": texts }), "place"),
        }
    }

    /// Where the agent waits for a shared model. Nowhere if any of its requests doesn't have to.
    fn place(&self) -> InLine {
        self.requests.values().copied().min().unwrap_or_default()
    }

    fn is_over(&self) -> bool {
        self.texts.is_empty() && self.requests.is_empty() && self.pages.receiver_count() == 0
    }

    fn tell(&self, update: Update) {
        if self.pages.receiver_count() > 0 {
            // Fails if the last page has left since.
            let _ = self.pages.send(Told::new(update));
        }
    }
}

/// One that is still being written.
struct Text {
    id: String,
    shown: String,
    /// Could be the start of a key, so nobody sees it until more arrives.
    held: String,
    /// What follows still belongs to a login that was removed.
    in_login: bool,
}

impl Text {
    fn new(id: String) -> Self {
        Self {
            id,
            shown: String::new(),
            held: String::new(),
            in_login: false,
        }
    }

    /// Returns what can be shown now.
    fn add(&mut self, more: &str, keys: &Keys) -> String {
        if self.shown.len() + self.held.len() + more.len() > LONGEST_TEXT {
            return String::new();
        }
        let more = if self.in_login {
            after_login(more)
        } else {
            more
        };
        if more.is_empty() {
            return String::new();
        }
        self.in_login = false;
        self.held.push_str(more);
        let (mut clean, held) = keys.remove_so_far(&self.held);
        self.held = held.to_owned();
        // It can be long, so it doesn't wait here for its end.
        if keys.is_login(&self.held) {
            self.held.clear();
            self.in_login = true;
            clean.push_str(LOGIN_REMOVED);
        }
        self.shown.push_str(&clean);
        clean
    }
}

impl Live {
    /// What the agent writes in a session right now, and everything that happens after that.
    pub fn watch(&self, session: Uuid) -> (String, broadcast::Receiver<Told>) {
        let mut live = self.lock();
        let live = live.entry(session).or_default();
        let writing = live.writing();
        (line(None, writing.entry), live.pages.subscribe())
    }

    /// What happens in all sessions from now on.
    pub fn everything(&self) -> broadcast::Receiver<(Uuid, Happened)> {
        self.everything.subscribe()
    }

    /// Sessions that can't go on until it is their turn at a shared model.
    pub fn in_line(&self) -> Vec<Uuid> {
        let all = self.lock();
        let waiting = all.iter().filter(|(_, live)| live.place().place > 0);
        waiting.map(|(session, _)| *session).collect()
    }

    /// Sessions whose agent has begun to write something.
    pub fn writing(&self) -> Vec<Uuid> {
        let all = self.lock();
        let writing = all.iter().filter(|(_, live)| !live.texts.is_empty());
        writing.map(|(session, _)| *session).collect()
    }

    /// Leaves everyone who follows a session. Delete it first.
    pub fn forget(&self, session: Uuid) {
        self.lock().remove(&session);
        _ = self.everything.send((session, Happened::Deleted));
    }

    /// Shows new entries on open pages. Save them first.
    pub fn tell(&self, session: Uuid, added: impl IntoIterator<Item = Update>) {
        for update in added {
            if let Some(happened) = Happened::of(&update.entry) {
                // Nobody listens without phones and bots.
                _ = self.everything.send((session, happened));
            }
            self.tell_one(session, update);
        }
    }

    /// The same for several sessions.
    pub fn tell_all(&self, added: Vec<(Uuid, Update)>) {
        for (session, update) in added {
            self.tell(session, [update]);
        }
    }

    fn tell_one(&self, session: Uuid, update: Update) {
        let mut all = self.lock();
        let Some(live) = all.get_mut(&session) else {
            return;
        };
        // What was written until now is an entry by itself, or will never be finished.
        match update.entry["type"].as_str() {
            Some("text" | "thinking") => live.texts.retain(|text| update.entry["id"] != text.id),
            Some("started" | "ended") => live.texts.clear(),
            _ => {}
        }
        live.tell(update);
        if live.is_over() {
            all.remove(&session);
        }
    }

    /// Shows where a request of a session waits for a shared model, until this is dropped.
    pub fn request(self: &Arc<Self>, session: Uuid) -> Request {
        Request {
            live: self.clone(),
            session,
            id: Uuid::new_v4(),
        }
    }

    fn change_requests(&self, session: Uuid, change: impl FnOnce(&mut HashMap<Uuid, InLine>)) {
        let mut all = self.lock();
        let live = all.entry(session).or_default();
        let before = live.place();
        change(&mut live.requests);
        let place = live.place();
        let entry = place.add_to(json!({ "type": "line" }), "place");
        let is_new = place != before;
        if is_new {
            live.tell(Update {
                number: None,
                entry,
            });
        }
        if live.is_over() {
            all.remove(&session);
        }
    }

    /// Keeps what an agent is writing, for pages that open before it is finished.
    pub fn write(&self, session: Uuid, entry: &Value, keys: &Keys) {
        let text =
            |value: &Value, field: &str| value[field].as_str().unwrap_or_default().to_owned();
        // Cutting it first could leave a part of a key.
        let id = |value: &Value| -> String {
            let id = keys.clean_id(&text(value, "id"));
            id.chars().take(LONGEST_ID).collect()
        };
        let mut all = self.lock();
        let update = if entry["type"] == "writing" {
            let live = all.entry(session).or_default();
            let texts = entry["texts"].as_array().into_iter().flatten();
            let texts = texts.take(MOST_TEXTS).map(|one| {
                let mut new = Text::new(id(one));
                new.add(&text(one, "text"), keys);
                new
            });
            live.texts = texts.collect();
            live.writing()
        } else {
            // It may have been finished just now.
            let id = id(entry);
            let Some(live) = all.get_mut(&session) else {
                return;
            };
            let Some(found) = live.texts.iter_mut().find(|text| text.id == id) else {
                return;
            };
            let more = found.add(&text(entry, "text"), keys);
            if more.is_empty() {
                return;
            }
            Update {
                number: None,
                entry: json!({ "type": "more", "id": id, "text": more }),
            }
        };
        if let Some(live) = all.get(&session) {
            live.tell(update);
            if live.is_over() {
                all.remove(&session);
            }
        }
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<Uuid, Session>> {
        self.sessions.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// One request of a session to a shared model.
pub struct Request {
    live: Arc<Live>,
    session: Uuid,
    id: Uuid,
}

impl Request {
    pub fn is_at(&self, at: InLine) {
        self.live.change_requests(self.session, |all| {
            all.insert(self.id, at);
        });
    }
}

impl Drop for Request {
    fn drop(&mut self) {
        self.live.change_requests(self.session, |all| {
            all.remove(&self.id);
        });
    }
}

#[cfg(test)]
mod tests {
    use crate::vault::Secret;

    use super::*;

    #[test]
    fn a_session_waits_only_if_all_of_its_requests_do() {
        let live = Arc::<Live>::default();
        let session = Uuid::from_u128(1);
        let (_, mut updates) = live.watch(session);
        let entry = |line: &str| serde_json::from_str::<Value>(line).unwrap();
        let mut place = || {
            let told = updates.try_recv().ok()?;
            Some(entry(&told.line.unwrap())["place"].clone())
        };
        let at = |place| InLine {
            place,
            limited: false,
        };
        let first = live.request(session);
        first.is_at(at(3));
        assert_eq!(place(), Some(json!(3)));
        first.is_at(at(3));
        assert_eq!(place(), None);
        // Whoever comes later hears it at once.
        assert_eq!(entry(&live.watch(session).0)["place"], 3);
        let second = live.request(session);
        second.is_at(at(2));
        assert_eq!(place(), Some(json!(2)));
        second.is_at(at(0));
        assert_eq!(place(), Some(json!(0)));
        drop(second);
        assert_eq!(place(), Some(json!(3)));
        drop(first);
        assert_eq!(place(), Some(json!(0)));
        // The other one waits for the model, so that is what counts.
        let limited = InLine {
            place: 2,
            limited: true,
        };
        let [first, second] = [live.request(session), live.request(session)];
        first.is_at(limited);
        let first_in_line = entry(&live.watch(session).0);
        assert_eq!(
            (&first_in_line["place"], &first_in_line["limited"]),
            (&json!(2), &json!(true))
        );
        second.is_at(at(1));
        assert_eq!(entry(&live.watch(session).0)["limited"], Value::Null);
        drop((first, second));
        drop(updates);
        live.request(session).is_at(at(1));
        assert!(live.lock().is_empty());
    }

    #[test]
    fn a_login_disappears_while_it_is_written() {
        let mut keys = Keys::default();
        let long = format!("ghp_{}!and more", "aB3".repeat(10));
        keys.add([(Uuid::nil(), Secret::new(&long))]);
        let login = format!("ghp_{}", "aB3".repeat(1_000));
        for (text, expected) in [
            (format!("One {login}"), "One [login removed]"),
            (format!("One {login}, two"), "One [login removed], two"),
            (
                format!("{login}\n{login}!"),
                "[login removed]\n[login removed]!",
            ),
            (format!("One {long}."), "One [key removed]."),
            ("One ghp_short!".into(), "One ghp_short!"),
        ] {
            for size in [1, 2, 7, 30, 5_000] {
                let mut all = Text::new("text".into());
                let mut shown = String::new();
                for part in text.as_bytes().chunks(size) {
                    shown.push_str(&all.add(std::str::from_utf8(part).unwrap(), &keys));
                    assert!(all.held.len() <= long.len() + size, "{}", all.held.len());
                }
                assert_eq!(shown, expected, "{size}");
                assert_eq!(all.shown, expected);
            }
        }
    }

    #[test]
    fn only_small_updates_wait_for_pages() {
        let live = Live::default();
        let session = Uuid::from_u128(1);
        let (_, mut updates) = live.watch(session);
        let mut says = |length: usize| {
            let entry = json!({ "type": "text", "id": "a", "text": "a".repeat(length) });
            live.tell(
                session,
                [Update {
                    number: Some(7),
                    entry,
                }],
            );
            let told = updates.try_recv().unwrap();
            (told.number, told.line.map(|line| line.len()))
        };
        let around = says(0).1.unwrap();
        let largest = LARGEST_WAITING - around;
        assert_eq!(says(largest), (Some(7), Some(LARGEST_WAITING)));
        assert_eq!(says(largest + 1), (Some(7), None));
    }
}
