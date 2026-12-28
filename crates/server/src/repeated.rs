//! Logs what is tried again until it works, without filling the log.

use std::{
    collections::{HashMap, hash_map::Entry},
    time::Duration,
};

use tokio::time::Instant;

use crate::redact::Keys;

const LOG_AGAIN_AFTER: Duration = Duration::from_secs(60);

/// What was logged about one thing that keeps failing, and when.
#[derive(Default)]
pub struct Repeated(HashMap<String, Instant>);

impl Repeated {
    /// Returns what to log about it now, unless the same was logged within the last minute. So a
    /// new error is always there at once, and those that take turns don't fill the log either.
    pub fn news(&mut self, error: &anyhow::Error, now: Instant) -> Option<String> {
        self.0.retain(|_, logged| now - *logged < LOG_AGAIN_AFTER);
        // None of them should have a login in it. This is for one that does by mistake.
        let error = Keys::default().remove(&format!("{error:#}"));
        match self.0.entry(error) {
            Entry::Occupied(_) => None,
            Entry::Vacant(new) => {
                let error = new.key().clone();
                new.insert(now);
                Some(error)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use anyhow::anyhow;

    use super::*;

    #[test]
    fn an_error_is_logged_when_it_is_new_and_once_a_minute() {
        let mut repeated = Repeated::default();
        let start = Instant::now();
        let mut logged = Vec::new();
        // Every 2 seconds, as the server tries again.
        for second in (0..150).step_by(2) {
            let error = match second {
                ..10 => anyhow!("no answer"),
                10..20 if second % 4 == 0 => anyhow!("damaged"),
                _ => anyhow!("no answer"),
            };
            if let Some(error) = repeated.news(&error, start + Duration::from_secs(second)) {
                logged.push((second, error));
            }
        }
        let logged: Vec<_> = logged.iter().map(|(at, error)| (*at, &**error)).collect();
        let expected = [
            (0, "no answer"),
            (12, "damaged"),
            (60, "no answer"),
            (120, "no answer"),
        ];
        assert_eq!(logged, expected);
    }

    #[test]
    fn a_login_in_an_error_is_not_logged() {
        let login = format!("ghu_{}", "aB3".repeat(12));
        let error = anyhow!("invalid type: string \"{login}\"").context("can't read it");
        let logged = Repeated::default().news(&error, Instant::now()).unwrap();
        assert_eq!(
            logged,
            "can't read it: invalid type: string \"[login removed]\""
        );
    }
}
