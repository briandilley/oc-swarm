//! What a program says while it is checked.

use crate::backend::clean;

/// How much of the end of what it says is kept, in bytes.
const KEPT: usize = 4 * 1024;
/// How many lines of its problems go to the log.
const LOGGED: usize = 50;

/// It can say as much as it wants, so only the end is kept.
#[derive(Default)]
pub struct Said {
    end: Vec<u8>,
    logged: usize,
}

impl Said {
    pub fn output(&mut self, part: &[u8]) {
        self.end.extend(part);
        let more = self.end.len().saturating_sub(KEPT);
        self.end.drain(..more);
    }

    pub fn problems(&mut self, part: &[u8]) {
        for line in String::from_utf8_lossy(part).lines() {
            if self.logged < LOGGED {
                self.logged += 1;
                tracing::info!(line = clean(line), "from the check of a program");
            }
        }
    }

    pub fn last_line(&self) -> String {
        let end = String::from_utf8_lossy(&self.end);
        let last = end.lines().rfind(|line| !line.trim().is_empty());
        last.unwrap_or_default().into()
    }
}
