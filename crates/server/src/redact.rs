//! Takes people's AI keys out of what agents say and do, before it is saved or shown. Also
//! everything that looks like a login at GitHub, because sandboxes can have one that the server
//! never saw. The agent daemons do that too, but the server doesn't rely on them.

use serde_json::Value;

use crate::vault::Secret;

/// Services without keys accept any word, and removing that would damage ordinary texts.
const SHORTEST: usize = 8;
const REMOVED: &str = "[key removed]";
/// How GitHub begins its logins. Ordinary texts about them have less after that.
const LOGINS: [&str; 6] = ["ghu_", "ghr_", "gho_", "ghp_", "ghs_", "github_pat_"];
const SHORTEST_LOGIN: usize = 20;
const LOGIN_REMOVED: &str = "[login removed]";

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
