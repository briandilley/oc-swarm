//! Stops work on this host when the server hasn't confirmed it for too long.

use std::{
    path::PathBuf,
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use rustix::time::{ClockId, clock_gettime};
use serde::{Deserialize, Serialize};
use tokio::{sync::watch, time::sleep};

use crate::state;

const CHECK_EVERY: Duration = Duration::from_millis(250);

/// A point in time that changing the computer's date can't move. It keeps
/// counting while the computer sleeps, and starts over when it restarts.
#[derive(Clone, Copy, PartialEq, PartialOrd, Serialize, Deserialize)]
pub struct Moment(Duration);

impl Moment {
    pub fn now() -> Self {
        #[cfg(target_os = "linux")]
        const CLOCK: ClockId = ClockId::Boottime;
        #[cfg(not(target_os = "linux"))]
        const CLOCK: ClockId = ClockId::Monotonic;
        let time = clock_gettime(CLOCK);
        let seconds = u64::try_from(time.tv_sec).unwrap_or_default();
        let nanoseconds = u32::try_from(time.tv_nsec).unwrap_or_default();
        Self(Duration::new(seconds, nanoseconds))
    }
}

#[derive(Clone, Copy, Serialize, Deserialize)]
pub struct Authorized {
    pub asked_at: Moment,
    limit: Duration,
}

impl Authorized {
    pub fn has_ended(&self) -> bool {
        Moment::now().0.saturating_sub(self.asked_at.0) >= self.limit
    }
}

/// Keeps the last answer in a file, so that restarting the worker neither stops
/// work nor allows it for longer.
pub struct Record {
    path: PathBuf,
    /// Different each time the computer starts, which is when moments start over.
    boot: String,
}

#[derive(Serialize, Deserialize)]
struct Saved {
    boot: String,
    last: Authorized,
}

impl Record {
    /// Returns nothing if this system can't tell when it started.
    pub fn new(path: PathBuf) -> Option<Self> {
        let boot = state::boot_id()?;
        Some(Self { path, boot })
    }

    pub fn read(&self) -> Option<Authorized> {
        let saved = std::fs::read(&self.path).ok()?;
        let saved: Saved = serde_json::from_slice(&saved).ok()?;
        (saved.boot == self.boot).then_some(saved.last)
    }

    fn write(&self, last: Option<Authorized>) {
        let written = match last {
            Some(last) => {
                let boot = self.boot.clone();
                state::replace(&self.path, &Saved { boot, last })
            }
            None => state::remove(&self.path),
        };
        if let Err(error) = written {
            tracing::warn!(error = format!("{error:#}"), "can't save the last answer");
        }
    }
}

/// Locked until the server first authorizes this host, and again whenever its
/// answers stop for longer than the outage limit.
pub struct Lock {
    last: Mutex<Option<Authorized>>,
    locked: watch::Sender<bool>,
    record: Option<Record>,
}

impl Lock {
    pub fn new(record: Option<Record>) -> Arc<Self> {
        let last = record.as_ref().and_then(Record::read);
        let lock = Arc::new(Self {
            last: Mutex::new(last),
            locked: watch::Sender::new(true),
            record,
        });
        lock.is_locked();
        let checked = Arc::downgrade(&lock);
        tokio::spawn(async move {
            while let Some(lock) = checked.upgrade() {
                lock.is_locked();
                drop(lock);
                sleep(CHECK_EVERY).await;
            }
        });
        lock
    }

    pub fn watch(&self) -> watch::Receiver<bool> {
        self.locked.subscribe()
    }

    pub fn is_locked(&self) -> bool {
        self.check(&self.last.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// Records the server's answer. The time runs from when we asked, because
    /// the answer may have been delayed.
    ///
    /// Returns false and stays locked if the server wasn't `told` that this host is.
    /// It would still expect everything here to run, and start it again.
    pub fn authorized(&self, asked_at: Moment, limit: Duration, told: bool) -> bool {
        let mut last = self.last.lock().unwrap_or_else(PoisonError::into_inner);
        if !told && self.check(&last) {
            return false;
        }
        *last = Some(Authorized { asked_at, limit });
        self.save(&last);
        self.check(&last);
        true
    }

    /// Locks at once, because the server said this host no longer belongs.
    pub fn refused(&self) {
        let mut last = self.last.lock().unwrap_or_else(PoisonError::into_inner);
        *last = None;
        self.save(&last);
        self.check(&last);
    }

    fn save(&self, last: &Option<Authorized>) {
        if let Some(record) = &self.record {
            record.write(*last);
        }
    }

    fn check(&self, last: &Option<Authorized>) -> bool {
        let locked = last.as_ref().is_none_or(Authorized::has_ended);
        let changed = self.locked.send_if_modified(|current| {
            let changed = *current != locked;
            *current = locked;
            changed
        });
        match (changed, locked) {
            (true, true) => tracing::warn!("locked: no work can run until the server confirms it"),
            (true, false) => tracing::info!("unlocked"),
            _ => {}
        }
        locked
    }
}
