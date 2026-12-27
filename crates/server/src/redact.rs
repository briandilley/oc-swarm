//! Takes people's AI keys out of what agents say and do, before it is saved or shown. The
//! agent daemons do that too, but the server doesn't rely on them.

use serde_json::Value;

use crate::vault::Secret;

/// Services without keys accept any word, and removing that would damage ordinary texts.
const SHORTEST: usize = 8;
const REMOVED: &str = "[key removed]";

/// Everything that must not appear in one person's sessions.
#[derive(Default)]
pub struct Keys(Vec<Secret>);

impl Keys {
    pub fn add(&mut self, more: impl IntoIterator<Item = Secret>) {
        for key in more {
            let known = self.0.iter().any(|one| one.reveal() == key.reveal());
            if key.reveal().len() >= SHORTEST && !known {
                self.0.push(key);
            }
        }
        // The longest first, in case it starts with another one.
        self.0.sort_by_key(|key| usize::MAX - key.reveal().len());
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
        let keys = || self.0.iter().map(Secret::reveal);
        let mut clean = String::with_capacity(text.len());
        let mut rest = text;
        while let Some(next) = rest.chars().next() {
            if goes_on && keys().any(|key| key.len() > rest.len() && key.starts_with(rest)) {
                break;
            }
            if let Some(key) = keys().find(|key| rest.starts_with(key)) {
                clean.push_str(REMOVED);
                rest = &rest[key.len()..];
            } else {
                clean.push(next);
                rest = &rest[next.len_utf8()..];
            }
        }
        (clean, rest)
    }

    /// Cleans every text in an entry, along with a character that the database refuses.
    pub fn clean(&self, value: &mut Value) {
        let fix = |text: &str| self.remove(&text.replace('\0', "\u{fffd}"));
        match value {
            Value::String(text) => *text = fix(text),
            Value::Array(items) => items.iter_mut().for_each(|item| self.clean(item)),
            Value::Object(fields) => {
                let old = std::mem::take(fields);
                fields.extend(old.into_iter().map(|(name, mut value)| {
                    self.clean(&mut value);
                    (fix(&name), value)
                }));
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn keys(all: &[&str]) -> Keys {
        let mut keys = Keys::default();
        keys.add(all.iter().map(|key| Secret::new(key)));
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
