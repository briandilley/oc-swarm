//! Reads the one file in which `gh` keeps logins, `hosts.yml`. It writes it always in the same way, and
//! anything else is refused. So a new version of `gh` that changes it is noticed by the tests.

use std::collections::HashMap;

use swarm_github::{Login, Secret};

use super::GITHUB;

/// Four spaces for each step.
const STEP: usize = 4;

/// The login in it, or nothing if `gh` has removed it. An error means that it has another form.
pub fn read(text: &str) -> Result<Option<Login>, Unclear> {
    let values = values(text).ok_or(Unclear)?;
    let get = |path: &[&str]| {
        let path: Vec<_> = path.iter().map(|part| part.to_string()).collect();
        values.get(&path).cloned()
    };
    let Some(name) = get(&[GITHUB, "user"]) else {
        return values.is_empty().then_some(None).ok_or(Unclear);
    };
    let of = |rest: &[&str]| get(&[&[GITHUB, "users", &name], rest].concat());
    if of(&[]).as_deref() == Some("{}") {
        return Ok(None);
    }
    let that_ends = |key| of(&["refreshable_oauth_token", key]);
    let (token, ends) = match of(&["oauth_token"]) {
        Some(token) => (token, None),
        None => {
            // It has to be there, or this login can't be renewed.
            that_ends("refresh_token")
                .filter(|it| is_plain(it))
                .ok_or(Unclear)?;
            let ends = that_ends("expires_at").ok_or(Unclear)?;
            (that_ends("access_token").ok_or(Unclear)?, Some(ends))
        }
    };
    if !is_plain(&token) || !is_plain(&name) {
        return Err(Unclear);
    }
    Ok(Some(Login {
        name,
        token: Secret::new(token),
        ends,
        file: Secret::new(text.into()),
    }))
}

/// `gh` renews a login by itself if it doesn't know when it ends. It has no command for that.
pub fn without_end(text: &str) -> String {
    let lines = text.split_inclusive('\n');
    lines
        .filter(|line| !line.trim_start().starts_with("expires_at:"))
        .collect()
}

/// It has another form than the keeper knows. This never says which, because it has a login in it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Unclear;

/// Every value with the names that lead to it. Nothing if a line has another form.
fn values(text: &str) -> Option<HashMap<Vec<String>, String>> {
    let mut all = HashMap::new();
    let mut path: Vec<String> = Vec::new();
    for line in text.lines() {
        let rest = line.trim_start_matches(' ');
        let spaces = line.len() - rest.len();
        if spaces % STEP != 0 || spaces / STEP > path.len() {
            return None;
        }
        path.truncate(spaces / STEP);
        let (key, value) = rest.split_once(':')?;
        path.push(without_quotes(key)?);
        if let Some(value) = value.strip_prefix(' ') {
            let is_new = all.insert(path.clone(), without_quotes(value)?).is_none();
            // Nothing can be below a value.
            path.pop();
            if !is_new {
                return None;
            }
        } else if !value.is_empty() {
            return None;
        }
    }
    Some(all)
}

/// Text that looks like a number is in quotes. Nothing here ever needs more than that.
fn without_quotes(text: &str) -> Option<String> {
    let inside = match text.strip_prefix('"') {
        Some(rest) => rest.strip_suffix('"')?,
        None => text,
    };
    let has_more = |byte| matches!(byte, b'"' | b'\'' | b'\\' | b' ' | b'#');
    (!inside.is_empty() && !inside.bytes().any(has_more)).then(|| inside.into())
}

/// Names and logins at GitHub consist of these.
fn is_plain(text: &str) -> bool {
    let plain = |byte: u8| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte);
    text.len() <= 1000 && text.bytes().all(plain)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What `gh` 2.108.0 wrote.
    const ENDS: &str = r#"github.com:
    users:
        alex:
            refreshable_oauth_token:
                access_token: gho_fake1
                refresh_token: ghr_fake1
                expires_in: "28800"
                expires_at: "2026-12-30T13:25:49.723509324Z"
                refresh_token_expires_in: "15897600"
                refresh_token_expires_at: "2027-07-02T05:25:49.723509324Z"
    git_protocol: https
    user: alex
"#;
    const NEVER_ENDS: &str = "github.com:
    users:
        alex:
            oauth_token: gho_fake4
    git_protocol: https
    oauth_token: gho_fake4
    user: alex
";
    const GONE: &str = "github.com:
    users:
        alex: {}
    git_protocol: https
    user: alex
";

    #[test]
    fn a_login_is_found() {
        let login = read(ENDS).unwrap().unwrap();
        assert_eq!(login.name, "alex");
        assert_eq!(login.token.reveal(), "gho_fake1");
        assert_eq!(login.ends.unwrap(), "2026-12-30T13:25:49.723509324Z");
        assert_eq!(login.file.reveal(), ENDS);
        let never = read(NEVER_ENDS).unwrap().unwrap();
        assert_eq!((never.token.reveal(), never.ends), ("gho_fake4", None));
        for gone in [GONE, ""] {
            assert_eq!(read(gone), Ok(None), "{gone:?}");
        }
        // A name that is only a number is in quotes.
        let number = ENDS.replace("alex", "\"123\"");
        assert_eq!(read(&number).unwrap().unwrap().name, "123");
    }

    #[test]
    fn only_its_end_is_left_out() {
        let without = without_end(ENDS);
        assert_eq!(ENDS.lines().count() - without.lines().count(), 1);
        assert!(!without.contains(" expires_at:"));
        assert!(without.contains("refresh_token_expires_at:"));
    }

    #[test]
    fn any_other_form_is_refused() {
        for (from, to) in [
            ("github.com:", "github.example:"),
            ("    users:", "  users:"),
            ("refresh_token: ghr_fake1", "refresh_token: 'ghr_fake1'"),
            ("refresh_token: ghr_fake1", "renews: ghr_fake1"),
            ("access_token: gho_fake1", "access_token: gho/fake1"),
            ("access_token: gho_fake1", "access_token: \"gho_fake1"),
            ("access_token: gho_fake1", "access_token:"),
            (" expires_at:", " ends_at:"),
            ("user: alex", "user: riley"),
            ("user: alex", "user: alex\n    user: alex"),
            ("user: alex", "- alex"),
        ] {
            let changed = ENDS.replacen(from, to, 1);
            assert_ne!(changed, ENDS, "{from}");
            assert_eq!(read(&changed), Err(Unclear), "{from} -> {to}");
        }
    }
}
