//! What happens in sessions right now, for the pages that show them. Nothing in here is in
//! the database.

use std::{
    collections::HashMap,
    sync::{Mutex, MutexGuard, PoisonError},
};

use serde_json::{Value, json};
use tokio::sync::broadcast;
use uuid::Uuid;

use crate::{history::LONGEST_ID, redact::Keys};

/// How far a page may fall behind before it has to load the rest again.
const MOST_WAITING: usize = 1024;
/// Agents write one text at a time. These limits are for daemons that misbehave.
const MOST_TEXTS: usize = 8;
const LONGEST_TEXT: usize = 512 * 1024;

/// Something that just happened in a session.
#[derive(Clone)]
pub struct Update {
    /// Missing for parts of a text that is still being written.
    pub number: Option<i64>,
    pub entry: Value,
}

/// Sessions that a page shows or an agent writes in right now.
#[derive(Default)]
pub struct Live(Mutex<HashMap<Uuid, Session>>);

struct Session {
    pages: broadcast::Sender<Update>,
    /// What the agent hasn't finished writing.
    texts: Vec<Text>,
}

impl Default for Session {
    fn default() -> Self {
        Self {
            pages: broadcast::channel(MOST_WAITING).0,
            texts: Vec::new(),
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
            entry: json!({ "type": "writing", "texts": texts }),
        }
    }
}

/// One that is still being written.
struct Text {
    id: String,
    shown: String,
    /// Could be the start of a key, so nobody sees it until more arrives.
    held: String,
}

impl Text {
    fn new(id: String) -> Self {
        Self {
            id,
            shown: String::new(),
            held: String::new(),
        }
    }

    /// Returns what can be shown now.
    fn add(&mut self, more: &str, keys: &Keys) -> String {
        if self.shown.len() + more.len() > LONGEST_TEXT {
            return String::new();
        }
        self.held.push_str(more);
        let (clean, held) = keys.remove_so_far(&self.held);
        self.held = held.to_owned();
        self.shown.push_str(&clean);
        clean
    }
}

impl Live {
    /// What the agent writes in a session right now, and everything that happens after that.
    pub fn watch(&self, session: Uuid) -> (Update, broadcast::Receiver<Update>) {
        let mut live = self.lock();
        let live = live.entry(session).or_default();
        (live.writing(), live.pages.subscribe())
    }

    /// Leaves everyone who follows a session. Delete it first.
    pub fn forget(&self, session: Uuid) {
        self.lock().remove(&session);
    }

    /// Shows new entries on open pages. Save them first.
    pub fn tell(&self, session: Uuid, added: impl IntoIterator<Item = Update>) {
        for update in added {
            self.tell_one(session, update);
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
        if live.pages.send(update).is_err() && live.texts.is_empty() {
            all.remove(&session);
        }
    }

    /// Keeps what an agent is writing, for pages that open before it is finished.
    pub fn write(&self, session: Uuid, entry: &Value, keys: &Keys) {
        let text =
            |value: &Value, field: &str| value[field].as_str().unwrap_or_default().to_owned();
        let mut all = self.lock();
        let update = if entry["type"] == "writing" {
            let live = all.entry(session).or_default();
            let texts = entry["texts"].as_array().into_iter().flatten();
            let texts = texts.take(MOST_TEXTS).map(|one| {
                let id = text(one, "id").chars().take(LONGEST_ID).collect::<String>();
                let mut new = Text::new(keys.remove(&id));
                new.add(&text(one, "text"), keys);
                new
            });
            live.texts = texts.collect();
            live.writing()
        } else {
            // It may have been finished just now.
            let id = text(entry, "id");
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
        if let Some(live) = all.get(&session)
            && live.pages.send(update).is_err()
            && live.texts.is_empty()
        {
            all.remove(&session);
        }
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<Uuid, Session>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
