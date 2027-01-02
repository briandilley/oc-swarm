//! Takes people's AI keys out of what agents say and do, before it is saved or shown. Also
//! everything that looks like a login at GitHub, because sandboxes can have one that the server
//! never saw. The agent daemons do that too, but the server doesn't rely on them.
//!
//! A key can be an ordinary word, because services that need none accept any. So this only changes
//! free text. The names of our own fields, types and IDs stay as they are.

use serde_json::Value;
use uuid::Uuid;

use crate::vault::Secret;

/// Services without keys accept any word, and removing that would damage ordinary texts.
const SHORTEST: usize = 8;
const REMOVED: &str = "[key removed]";
/// How GitHub begins its logins. Ordinary texts about them have less after that.
const LOGINS: [&str; 6] = ["ghu_", "ghr_", "gho_", "ghp_", "ghs_", "github_pat_"];
const SHORTEST_LOGIN: usize = 20;
pub const LOGIN_REMOVED: &str = "[login removed]";

/// What an agent daemon says has these fields, with free text or with something that never looks like
/// a key. The names in here stay. The same as in `agent/src/cleaning.ts`, without what is only in
/// answers. A field that is missing here is cleaned with its name and everything in it, which can
/// damage it but never shows a key.
const FIELDS: [&str; 41] = [
    "after",
    "answer",
    "bytes",
    "call",
    "command",
    "commands",
    "daemon",
    "failed",
    "files",
    "follows",
    "from",
    "helping",
    "id",
    "ids",
    "input",
    "kind",
    "limited",
    "limitedUntil",
    "login",
    "message",
    "models",
    "more",
    "n",
    "name",
    "onPurpose",
    "outOfMemory",
    "picture",
    "pictures",
    "problem",
    "reason",
    "result",
    "session",
    "signedIn",
    "similar",
    "stopped",
    "subagent",
    "text",
    "texts",
    "title",
    "tool",
    "type",
];
/// What `type` can be, and the tools that every agent has. Any other is cleaned like a text.
const WORDS: [&str; 35] = [
    "alive",
    "asking",
    "asks",
    "call",
    "call-over",
    "calling",
    "commands",
    "copied",
    "dropped",
    "ended",
    "helping",
    "input",
    "lost",
    "more",
    "plan",
    "prompt",
    "restarted",
    "result",
    "retry",
    "settled",
    "started",
    "synced",
    "text",
    "thinking",
    "title",
    "tool",
    "used",
    "writing",
    "edit",
    "glob",
    "grep",
    "read",
    "shell",
    "skill",
    "subagent",
];
/// Daemons put these before the IDs of texts.
const STARTS_OF_IDS: [&str; 2] = ["text-", "thinking-"];

/// Everything that must not appear in one person's sessions.
#[derive(Default)]
pub struct Keys(Vec<Known>);

struct Known {
    /// The connection that has it. Several can have the same key.
    of: Uuid,
    key: Secret,
}

/// A key as it is in a text that is JSON itself, if that is different.
fn in_json(key: &Secret) -> Option<Secret> {
    let text = Value::from(key.reveal()).to_string();
    let inside = &text[1..text.len() - 1];
    (inside != key.reveal()).then(|| Secret::new(inside))
}

impl Keys {
    pub fn add(&mut self, more: impl IntoIterator<Item = (Uuid, Secret)>) {
        for (of, key) in more {
            let mut known = self.0.iter();
            let is_known = known.any(|one| one.of == of && one.key.reveal() == key.reveal());
            if key.reveal().len() >= SHORTEST && !is_known {
                let inside = in_json(&key);
                self.0.extend(inside.map(|key| Known { of, key }));
                self.0.push(Known { of, key });
            }
        }
        // The longest first, in case it starts with another one.
        self.0
            .sort_by_key(|one| usize::MAX - one.key.reveal().len());
    }

    /// For connections that have no key any more, because their services need none. Then it was an
    /// ordinary word, or its owner doesn't mind.
    pub fn forget(&mut self, connections: &[Uuid]) {
        self.0.retain(|one| !connections.contains(&one.of));
    }

    pub fn remove(&self, text: &str) -> String {
        self.scan(text, false).0
    }

    /// For a text that goes on. Also returns the end of it if that could be the start of a
    /// key, to try again with what follows.
    pub fn remove_so_far<'a>(&self, text: &'a str) -> (String, &'a str) {
        self.scan(text, true)
    }

    fn scan<'a>(&self, text: &'a str, goes_on: bool) -> (String, &'a str) {
        let keys = || self.0.iter().map(|one| one.key.reveal());
        let mut clean = String::with_capacity(text.len());
        let mut rest = text;
        while let Some(next) = rest.chars().next() {
            let login = login(rest);
            if goes_on
                && (login == Some(rest.len())
                    || may_become_login(rest)
                    || keys().any(|key| key.len() > rest.len() && key.starts_with(rest)))
            {
                break;
            }
            let key = keys().find(|key| rest.starts_with(key)).map(str::len);
            if let Some(length) = key.max(login) {
                clean.push_str(if key >= login { REMOVED } else { LOGIN_REMOVED });
                rest = &rest[length..];
            } else {
                clean.push(next);
                rest = &rest[next.len_utf8()..];
            }
        }
        (clean, rest)
    }

    /// Whether all of this is a login, whatever follows.
    pub fn is_login(&self, text: &str) -> bool {
        // A longer key could begin with it.
        let longest = self.0.first().map_or(0, |one| one.key.reveal().len());
        text.len() >= longest && login(text) == Some(text.len())
    }

    /// The same, along with a character that the database refuses.
    fn fix(&self, text: &str) -> String {
        self.remove(&text.replace('\0', "\u{fffd}"))
    }

    /// Cleans every free text in something that an agent daemon said.
    pub fn clean(&self, value: &mut Value) {
        match value {
            Value::String(text) => *text = self.fix(text),
            Value::Array(items) => items.iter_mut().for_each(|item| self.clean(item)),
            Value::Object(fields) => {
                let old = std::mem::take(fields);
                fields.extend(old.into_iter().map(|(name, mut value)| {
                    if !FIELDS.contains(&&*name) {
                        self.clean_all(&mut value);
                        return (self.fix(&name), value);
                    }
                    match (&*name, &value) {
                        ("input", _) => self.clean_all(&mut value),
                        ("type" | "name", Value::String(word)) if WORDS.contains(&&**word) => {}
                        ("id", Value::String(id)) => value = self.clean_id(id).into(),
                        ("follows", Value::Array(ids)) => {
                            let ids = ids.iter().filter_map(Value::as_str);
                            value = ids.map(|id| self.clean_id(id)).collect();
                        }
                        _ => self.clean(&mut value),
                    }
                    (name, value)
                }));
            }
            _ => {}
        }
    }

    /// AI services choose a part of some IDs, so only the word that we put before them is certain.
    pub fn clean_id(&self, id: &str) -> String {
        let start = STARTS_OF_IDS.into_iter().find(|start| {
            let rest = id.strip_prefix(start);
            rest.is_some_and(|rest| rest.starts_with("msg_"))
        });
        let (start, rest) = id.split_at(start.map_or(0, str::len));
        start.to_owned() + &self.fix(rest)
    }

    /// For what an agent wrote. A key can also be the name of a field there, or a number.
    fn clean_all(&self, value: &mut Value) {
        match value {
            Value::String(text) => *text = self.fix(text),
            Value::Number(number) => {
                let text = number.to_string();
                let clean = self.fix(&text);
                if clean != text {
                    *value = clean.into();
                }
            }
            Value::Array(items) => items.iter_mut().for_each(|item| self.clean_all(item)),
            Value::Object(fields) => {
                let old = std::mem::take(fields);
                fields.extend(old.into_iter().map(|(name, mut value)| {
                    self.clean_all(&mut value);
                    (self.fix(&name), value)
                }));
            }
            Value::Null | Value::Bool(_) => {}
        }
    }

    /// Whether something that an agent wrote has a key or a login in it, or had one. Older agent
    /// daemons take it out and say nothing.
    pub fn has_any(&self, value: &Value) -> bool {
        let is_in = |text: &str| {
            text.contains(REMOVED) || text.contains(LOGIN_REMOVED) || self.remove(text) != text
        };
        match value {
            Value::String(text) => is_in(text),
            Value::Number(number) => is_in(&number.to_string()),
            Value::Array(items) => items.iter().any(|item| self.has_any(item)),
            Value::Object(fields) => {
                let mut fields = fields.iter();
                fields.any(|(name, value)| is_in(name) || self.has_any(value))
            }
            Value::Null | Value::Bool(_) => false,
        }
    }
}

/// How much of the text a login takes that it starts with, if it does.
fn login(text: &str) -> Option<usize> {
    let start = LOGINS.into_iter().find(|start| text.starts_with(start))?;
    let rest = secret_part(&text[start.len()..]);
    (rest >= SHORTEST_LOGIN).then_some(start.len() + rest)
}

/// Whether all of this could be the start of one, once there is more.
fn may_become_login(text: &str) -> bool {
    LOGINS
        .into_iter()
        .any(|start| match text.strip_prefix(start) {
            Some(rest) => secret_part(rest) == rest.len(),
            None => start.starts_with(text),
        })
}

/// What follows the rest of a login, if that ends in here.
pub fn after_login(text: &str) -> &str {
    &text[secret_part(text)..]
}

fn secret_part(text: &str) -> usize {
    let is_part = |one: char| one.is_ascii_alphanumeric() || "_-.".contains(one);
    text.find(|one| !is_part(one)).unwrap_or(text.len())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn keys(all: &[&str]) -> Keys {
        let mut keys = Keys::default();
        keys.add(all.iter().map(|key| (Uuid::nil(), Secret::new(key))));
        keys
    }

    #[test]
    fn keys_disappear_wherever_they_are() {
        let keys = keys(&["sk-12345", "sk-12345-long", r#"odd"\key"#, "none"]);
        let mut entry = json!({
            "type": "input", "answer": "none", "count": 3,
            "input": { "sk-12345": ["a sk-12345-long b", { "deep": "sk-1234 odd\"\\key\0" }] }
        });
        keys.clean(&mut entry);
        let expected = json!({
            "type": "input", "answer": "none", "count": 3,
            "input": {
                "[key removed]": [
                    "a [key removed] b", { "deep": "sk-1234 [key removed]\u{fffd}" }
                ]
            }
        });
        assert_eq!(entry, expected);
    }

    /// Ordinary words, which services without keys accept too.
    #[test]
    fn everything_but_free_text_stays() {
        let keys = keys(&["thinking", "commands", "sessions", "completed", "subagent"]);
        let same = [
            json!({ "type": "thinking", "id": "thinking-msg_1-0", "text": "Hm" }),
            json!({
                "type": "tool", "id": "msg_1-call_1", "name": "subagent",
                "follows": ["thinking-msg_1-0", "text-msg_1-1"]
            }),
            json!({
                "type": "commands", "daemon": "one", "outOfMemory": false,
                "commands": [{ "id": "sh_1", "command": "sleep 1", "onPurpose": true }]
            }),
            json!({ "type": "asks", "id": "per_1", "input": {}, "subagent": true }),
        ];
        for entry in same {
            let mut cleaned = entry.clone();
            keys.clean(&mut cleaned);
            assert_eq!(cleaned, entry);
        }
        // An agent chose all of an input, and nobody knows what a new field has.
        let mut entry = json!({
            "type": "sessions", "id": "thinking", "text": "It completed",
            "input": { "type": "thinking", "commands": 1 }, "newCompleted": { "commands": "thinking" },
            "sessions": 12
        });
        keys.clean(&mut entry);
        let expected = json!({
            "type": REMOVED, "id": REMOVED, "text": "It [key removed]",
            "input": { "type": REMOVED, REMOVED: 1 }, "newCompleted": { REMOVED: REMOVED },
            REMOVED: 12
        });
        assert_eq!(entry, expected);
    }

    #[test]
    fn the_agent_daemon_says_nothing_that_is_unknown_here() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../agent/src/cleaning.ts");
        let there = std::fs::read_to_string(path).unwrap();
        let (_, types) = there.split_once("const TYPES").unwrap();
        let (types, _) = types.split_once("\n}").unwrap();
        let types: Vec<_> = types.split(": true").collect();
        let is_part = |one: char| one.is_ascii_alphabetic() || one == '-';
        // The last one is what comes after them.
        for text in &types[..types.len() - 1] {
            let text = text.trim_end_matches('"');
            let name = text.rsplit(|one| !is_part(one)).next().unwrap();
            assert!(!name.is_empty() && WORDS.contains(&name), "{name}");
        }
        assert!(types.len() > 20);
    }

    #[test]
    fn keys_disappear_as_numbers_and_inside_of_json() {
        let keys = keys(&["123456789012", r#"odd"\key"#]);
        let inside = json!({ "key": r#"odd"\key"# }).to_string();
        let mut entry = json!({ "n": 123456789012_i64, "input": { "a": 123456789012_i64, "b": 12 }, "text": inside });
        assert!(keys.has_any(&entry["text"]) && keys.has_any(&entry["input"]));
        keys.clean(&mut entry);
        let expected = json!({
            "n": 123456789012_i64, "input": { "a": REMOVED, "b": 12 },
            "text": r#"{"key":"[key removed]"}"#
        });
        assert_eq!(entry, expected);
        // Also if it arrives in two parts.
        for at in 1..inside.len() {
            let (first, second) = inside.split_at(at);
            let (shown, held) = keys.remove_so_far(first);
            let (more, _) = keys.remove_so_far(&format!("{held}{second}"));
            assert_eq!(shown + &more, r#"{"key":"[key removed]"}"#);
        }
    }

    #[test]
    fn a_key_that_nobody_needs_can_stay() {
        let mut keys = Keys::default();
        let [one, other] = [1, 2].map(Uuid::from_u128);
        keys.add([one, other].map(|of| (of, Secret::new("password"))));
        // Another connection still has the same one.
        keys.forget(&[one]);
        assert_eq!(keys.remove("My password"), "My [key removed]");
        keys.forget(&[other]);
        assert_eq!(keys.remove("My password"), "My password");
    }

    #[test]
    fn finds_what_an_agent_may_not_send_elsewhere() {
        let keys = keys(&["password"]);
        for found in [
            json!("My password"),
            json!({ "password": 1 }),
            json!({ "all": [{ "deep": "password" }] }),
            json!({ "text": "It was [key removed]" }),
            json!({ "text": "It was [login removed]" }),
            json!({ "text": format!("ghp_{}", "aB3".repeat(12)) }),
        ] {
            assert!(keys.has_any(&found), "{found}");
        }
        assert!(!keys.has_any(&json!({ "text": "pass word", "all": [1, true, null] })));
    }

    #[test]
    fn logins_at_github_disappear_however_they_are_split() {
        let keys = keys(&["sk-12345"]);
        let login = format!("ghu_{}", "aB3".repeat(12));
        let new = format!("ghr_{}.{}-x_", "aB3".repeat(12), "cD4".repeat(40));
        let text =
            format!("Not ghu_ or ghu_short, but {login}, \"{new}\" and github_pat_{login} g");
        let expected = "Not ghu_ or ghu_short, but [login removed], \"[login removed]\" and \
                        [login removed] g";
        assert_eq!(keys.remove(&text), expected);
        for size in 1..text.len() {
            let (mut shown, mut held) = (String::new(), String::new());
            for part in text.as_bytes().chunks(size) {
                held.push_str(std::str::from_utf8(part).unwrap());
                let (clean, rest) = keys.remove_so_far(&held);
                shown.push_str(&clean);
                held = rest.to_owned();
            }
            // The last letter could be the start of another one.
            assert_eq!((shown + &held).as_str(), expected);
            assert_eq!(held, "g");
        }
    }

    #[test]
    fn keys_disappear_however_they_are_split() {
        let keys = keys(&["sk-12345", "sk-12345-long"]);
        let text = "Is it sk-12345, sk-12345-long or ssk-1234é? sk-123";
        let ends: Vec<_> = text.char_indices().map(|(at, _)| at).collect();
        for &first in &ends {
            for &second in ends.iter().filter(|second| **second >= first) {
                let mut shown = String::new();
                let mut held = String::new();
                for part in [&text[..first], &text[first..second], &text[second..]] {
                    held.push_str(part);
                    let (clean, rest) = keys.remove_so_far(&held);
                    shown.push_str(&clean);
                    assert!(!shown.contains("sk-12345"), "{shown}");
                    held = rest.to_owned();
                }
                let expected = "Is it [key removed], [key removed] or ssk-1234é? ";
                assert_eq!((shown.as_str(), held.as_str()), (expected, "sk-123"));
            }
        }
    }
}
